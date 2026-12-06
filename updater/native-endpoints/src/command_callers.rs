use super::{fs, json, read_json, Digest, Map, Path, Result, Set, Sha256, Value};
use std::ffi::OsString;

const U44_NAME_SEED: u32 = 0x768e5ed0;

fn name_hash(name: &str) -> u32 {
    let hash = name.bytes().fold(U44_NAME_SEED, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
    });
    (!hash).rotate_left(17)
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (prefix, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(prefix)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(*self.take(1)?.first()?)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn varint(&mut self) -> Option<usize> {
        let mut value = 0u32;
        for shift in (0..32).step_by(7) {
            let byte = self.byte()?;
            if shift == 28 && byte > 15 {
                return None;
            }
            value |= u32::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value as usize);
            }
        }
        None
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        let size = self.varint()?;
        self.take(size)
    }
}

// Structured constants in a DE 09 03 container. Each set belongs to one
// prototype. Name constants show references, while the opcode dataflow
// still determines whether a call uses the command as its receiver.
fn prototype_names(data: &[u8], wanted: &Set<u32>) -> Option<Vec<(usize, Set<u32>)>> {
    let mut body = Bytes(data.strip_prefix(b"\x09\x03")?);
    let mut strings = Vec::new();
    for _ in 0..body.varint()? {
        let value = body.string()?;
        strings.push(std::str::from_utf8(value).ok().map(name_hash));
    }
    if body.byte()? != 0 {
        loop {
            body.varint()?;
            if body.byte()? == 0 {
                break;
            }
        }
    }

    let prototypes = body.varint()?;
    let mut hits = Vec::new();
    for index in 0..prototypes {
        body.take(5)?;
        body.string()?;
        let code_words = body.varint()?;
        body.take(code_words.checked_mul(4)?)?;
        let mut names = Set::new();
        for _ in 0..body.varint()? {
            let hash = match body.byte()? {
                0 => None,
                1 => Some(body.u32()?),
                3 => body
                    .varint()?
                    .checked_sub(1)
                    .and_then(|i| strings.get(i))
                    .copied()
                    .flatten(),
                tag @ (2 | 4 | 7) => {
                    body.take(match tag {
                        2 => 8,
                        4 => 4,
                        _ => 16,
                    })?;
                    None
                }
                5 => {
                    for _ in 0..body.varint()? {
                        body.varint()?;
                    }
                    None
                }
                6 => {
                    body.varint()?;
                    None
                }
                8 => {
                    for _ in 0..body.varint()? {
                        body.varint()?;
                        body.take(4)?;
                    }
                    None
                }
                9 => {
                    body.byte()?;
                    body.varint()?;
                    None
                }
                _ => return None,
            };
            if let Some(hash) = hash.filter(|hash| wanted.contains(hash)) {
                names.insert(hash);
            }
        }
        for _ in 0..body.varint()? {
            body.varint()?;
        }
        body.varint()?; // Defined line
        body.varint()?; // Source name
        if body.byte()? != 0 {
            let shift = body.byte()? & 0x3f;
            let absolute_lines = code_words
                .checked_sub(1)?
                .checked_shr(u32::from(shift))
                .unwrap_or(0)
                + 1;
            body.take(code_words)?;
            body.take(absolute_lines.checked_mul(4)?)?;
        }
        if body.byte()? != 0 {
            for _ in 0..body.varint()? {
                body.varint()?;
                body.varint()?;
                body.varint()?;
                body.byte()?;
            }
            for _ in 0..body.varint()? {
                body.varint()?;
            }
        }
        if !names.is_empty() {
            hits.push((index, names));
        }
    }
    let root = body.varint()?;
    (root < prototypes).then_some(hits)
}

pub(super) fn run(args: &[OsString]) -> Result<()> {
    let [native_path, coverage_path, bodies_path, output_path] = args else {
        return Err("Usage: openwf-native-endpoints lua-command-callers NATIVE_MAP COVERAGE LUA_BODIES OUTPUT".into());
    };
    let native = read_json(Path::new(native_path))?;
    let coverage = read_json(Path::new(coverage_path))?;
    if native["executableSha256"] != super::method_trace::REVIEWED_EXE
        || coverage["executableSha256"] != native["executableSha256"]
    {
        return Err(
            "Lua name seed and executable identity require the pinned client and matching coverage"
                .into(),
        );
    }
    let writers =
        &native["requestLedger"]["submissionInventory"]["queueIngress"]["lotusWebCommandWriters"];
    let dispatches = writers["dispatchEvidenceByInstallation"]
        .as_array()
        .ok_or("Missing command installations")?;
    let mut descriptors = Map::<u32, Set<(u64, u64)>>::new();
    for row in dispatches {
        let writer = row["writerRva"].as_u64().ok_or("Missing writer address")?;
        for factory in row["factoryCandidates"].as_array().into_iter().flatten() {
            for descriptor in factory["descriptors"].as_array().into_iter().flatten() {
                let hash = u32::from_str_radix(
                    descriptor["typeHash"].as_str().ok_or("Missing type hash")?,
                    16,
                )?;
                let rva = descriptor["descriptorRva"]
                    .as_u64()
                    .ok_or("Missing descriptor address")?;
                descriptors.entry(hash).or_default().insert((rva, writer));
            }
        }
    }
    if descriptors.is_empty() {
        return Err("No factory descriptors in the coverage report".into());
    }
    let names = coverage["nativeCommands"]
        .as_object()
        .ok_or("Missing native command names")?;
    let mut labels = Map::<u32, Vec<&str>>::new();
    for name in names.keys() {
        labels
            .entry(name_hash(name))
            .or_default()
            .push(name.as_str());
    }
    // This factory is exposed without the Command suffix used by the
    // executable's SWIG string inventory. Verified in ApartmentCustomization.
    let apartment = "SetApartmentCustomization";
    labels
        .entry(name_hash(apartment))
        .or_default()
        .push(apartment);
    let execute = name_hash("Execute");
    let mut wanted: Set<_> = descriptors.keys().copied().collect();
    wanted.insert(execute);
    let archive = fs::read(bodies_path)?;
    let mut input = Bytes(&archive);
    let mut body_count = 0;
    let mut failed = Vec::new();
    let mut references = Map::<u32, Vec<Value>>::new();
    while !input.0.is_empty() {
        let path_size = input.u32().ok_or("Missing archive path length")? as usize;
        let size = input.u32().ok_or("Missing archive body length")? as usize;
        let path = std::str::from_utf8(input.take(path_size).ok_or("Truncated archive path")?)?;
        let body = input.take(size).ok_or("Truncated archive body")?;
        body_count += 1;
        let Some(prototypes) = prototype_names(body, &wanted) else {
            failed.push(path);
            continue;
        };
        for (prototype, hits) in prototypes {
            for hash in hits.iter().filter(|hash| descriptors.contains_key(hash)) {
                references.entry(*hash).or_default().push(json!({
                    "path":path, "prototype":prototype, "hasExecuteInPrototype":hits.contains(&execute)
                }));
            }
        }
    }
    let rows: Vec<_> = descriptors
        .iter()
        .map(|(hash, sites)| {
            let paths: Set<_> = sites
                .iter()
                .flat_map(|(_, writer)| {
                    writers["outputPathEvidenceByWriterRva"][writer.to_string()]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|row| row["path"].as_str())
                })
                .collect();
            json!({"typeHash":format!("{hash:08x}"),"descriptorAndWriterRvas":sites,
            "candidateNames":labels.get(hash),"paths":paths,"luaReferences":references.get(hash)})
        })
        .collect();
    let report = json!({"executableSha256":native["executableSha256"],"inputBodiesSha256":format!("{:x}", Sha256::digest(&archive)),
        "luaBodies":body_count,"unparsedLuaBodies":failed,"scope":"typed command name constants; same-prototype Execute is a caller lead",
        "rows":rows});
    fs::write(output_path, serde_json::to_vec_pretty(&report)?)?;
    Ok(())
}
