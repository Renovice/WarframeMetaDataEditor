mod callback_dispatch;
mod cbc_routes;
mod command_callers;
mod constructor_flow;
mod ledger_verifier;
mod loader_flow;
mod method_trace;
mod request_ledger;
mod rewrite_archive;
use iced_x86::{
    Decoder, DecoderOptions, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind,
    Register,
};
use regex::bytes::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap as Map, BTreeSet as Set};
use std::{env, fs, path::Path};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn read<const N: usize>(data: &[u8], pos: usize) -> Option<[u8; N]> {
    data.get(pos..pos.checked_add(N)?)?.try_into().ok()
}
fn u16_at(data: &[u8], pos: usize) -> Option<usize> {
    Some(u16::from_le_bytes(read(data, pos)?) as usize)
}
fn u32_at(data: &[u8], pos: usize) -> Option<usize> {
    Some(u32::from_le_bytes(read(data, pos)?) as usize)
}
fn target(code: &[u8], base: usize, displacement: usize) -> Option<usize> {
    (base + displacement + 4)
        .checked_add_signed(i32::from_le_bytes(read(code, displacement)?) as isize)
}

struct Pe<'a> {
    sections: Map<&'a str, (usize, usize, &'a [u8])>,
    base: usize,
    import_directory: usize,
    delay_import_directory: (usize, usize),
    functions: Map<usize, (usize, usize)>,
}

impl<'a> Pe<'a> {
    fn parse(file: &'a [u8]) -> Option<Self> {
        let header = u32_at(file, 0x3c)?;
        let optional = header + 24;
        if file.get(..2)? != b"MZ"
            || file.get(header..header + 4)? != b"PE\0\0"
            || u16_at(file, header + 4)? != 0x8664
            || u16_at(file, optional)? != 0x20b
        {
            return None;
        }
        let base = u64::from_le_bytes(read(file, optional + 24)?) as usize;
        let section_table = optional + u16_at(file, header + 20)?;
        let mut sections = Map::new();
        for index in 0..u16_at(file, header + 6)? {
            let at = section_table + index * 40;
            let name = std::str::from_utf8(file.get(at..at + 8)?)
                .ok()?
                .trim_end_matches('\0');
            let offset = u32_at(file, at + 20)?;
            let length = u32_at(file, at + 16)?;
            sections.insert(
                name,
                (
                    u32_at(file, at + 12)?,
                    u32_at(file, at + 8)?,
                    file.get(offset..offset + length)?,
                ),
            );
        }
        let &(text, _, code) = sections.get(".text")?;
        let &(_, size, pdata) = sections.get(".pdata")?;
        let functions = pdata
            .get(..size.min(pdata.len()))?
            .chunks_exact(12)
            .filter_map(|row| {
                let (start, end, unwind) = (u32_at(row, 0)?, u32_at(row, 4)?, u32_at(row, 8)?);
                (text <= start && start < end && end <= text + code.len())
                    .then_some((start, (end, unwind)))
            })
            .collect();
        Some(Self {
            sections,
            base,
            import_directory: u32_at(file, optional + 120)?,
            delay_import_directory: if u32_at(file, optional + 108)? > 13 {
                (u32_at(file, optional + 216)?, u32_at(file, optional + 220)?)
            } else {
                (0, 0)
            },
            functions,
        })
    }

    fn bytes(&self, rva: usize, size: usize) -> Option<&'a [u8]> {
        self.sections.values().find_map(|&(base, _, bytes)| {
            let offset = rva.checked_sub(base)?;
            bytes.get(offset..offset.checked_add(size)?)
        })
    }

    fn c_string(&self, rva: usize) -> Option<&'a str> {
        self.sections.values().find_map(|&(base, _, section)| {
            let tail = section.get(rva.checked_sub(base)?..)?;
            let end = tail.iter().take(256).position(|&b| b == 0)?;
            std::str::from_utf8(&tail[..end]).ok()
        })
    }

    fn owner(&self, site: usize) -> Option<(usize, usize)> {
        let (&start, &(end, _)) = self.functions.range(..=site).next_back()?;
        (site < end).then_some((start, end))
    }

    fn primary(&self, mut start: usize) -> usize {
        let mut visited = Set::new();
        while visited.insert(start) {
            let Some(&(_, unwind)) = self.functions.get(&start) else {
                break;
            };
            let Some(header) = self.bytes(unwind, 4) else {
                break;
            };
            if header[0] & 0x20 == 0 {
                break;
            }
            let trailer = unwind + 4 + 2 * ((header[2] as usize + 1) & !1);
            let Some(row) = self.bytes(trailer, 12) else {
                break;
            };
            let parent = u32_at(row, 0).unwrap();
            if self.functions.get(&parent).copied() != u32_at(row, 4).zip(u32_at(row, 8)) {
                break;
            }
            start = parent;
        }
        start
    }

    fn decode(&self, start: usize, end: usize) -> impl Iterator<Item = Instruction> + 'a {
        Decoder::with_ip(
            64,
            self.bytes(start, end - start).unwrap_or_default(),
            start as u64,
            DecoderOptions::NONE,
        )
        .into_iter()
        .take_while(|ins| !ins.is_invalid())
    }

    fn at(&self, site: usize) -> Option<Instruction> {
        let (start, end) = self.owner(site)?;
        self.decode(start, end)
            .find(|ins| ins.ip() as usize >= site)
            .filter(|ins| ins.ip() as usize == site)
    }
}

fn compare(report: &Value, previous: Option<&Value>) -> Value {
    let Some(previous) = previous else {
        return json!({"status":"no-native-reference"});
    };
    let mut diff = json!({"status":"compared","referenceExecutableSha256":previous["executableSha256"]});
    let inventory = |row: &Value| -> Option<Map<String, Set<String>>> {
        Some(row["requestLedger"]["endpointInventory"]["paths"].as_object()?.iter()
            .map(|(path, rows)| {
                let kinds = rows.as_array().into_iter().flatten()
                    .filter_map(|row| row["kind"].as_str().map(str::to_owned))
                    .collect();
                (path.clone(), kinds)
            }).collect())
    };
    if let (Some(before), Some(after)) = (inventory(previous), inventory(report)) {
        let added: Map<_, _> = after.iter().filter(|(path, _)| !before.contains_key(*path)).collect();
        let removed: Map<_, _> = before.iter().filter(|(path, _)| !after.contains_key(*path)).collect();
        let changed: Map<_, _> = after.iter().filter_map(|(path, kinds)| {
            let old = before.get(path)?;
            (old != kinds).then(|| (path, json!({"before":old,"after":kinds})))
        }).collect();
        diff["offlinePathCandidateChanges"] = json!({
            "scope":"observed inventory keys and evidence kinds; coverage may differ between scans",
            "added":added,"removed":removed,"evidenceKindChanges":changed
        });
    }
    if report["status"] != "located" || previous["status"] != "located" {
        diff["status"] = json!("incomplete-native-analysis");
        return diff;
    }
    let keys = |obj: &Value| -> Set<String> {
        obj.as_object()
            .into_iter()
            .flat_map(|map| map.keys().cloned())
            .collect()
    };
    let before = keys(&previous["diagnosticCandidates"]);
    let after = keys(&report["diagnosticCandidates"]);
    diff["addedDiagnostics"] = json!(after.difference(&before).collect::<Vec<_>>());
    diff["removedDiagnostics"] = json!(before.difference(&after).collect::<Vec<_>>());
    if [previous, report]
        .iter()
        .all(|row| row["encodedRoutes"]["status"] == "scanned")
    {
        let before = keys(&previous["encodedRoutes"]["paths"]);
        let after = keys(&report["encodedRoutes"]["paths"]);
        diff["addedEncodedPaths"] = json!(after.difference(&before).collect::<Vec<_>>());
        diff["removedEncodedPaths"] = json!(before.difference(&after).collect::<Vec<_>>());
    }
    if [previous, report]
        .iter()
        .all(|row| row["encodedRoutes"]["controlFlowRecovery"]["pathCandidates"].is_object())
    {
        let before = keys(&previous["encodedRoutes"]["controlFlowRecovery"]["pathCandidates"]);
        let after = keys(&report["encodedRoutes"]["controlFlowRecovery"]["pathCandidates"]);
        diff["addedControlFlowPaths"] = json!(after.difference(&before).collect::<Vec<_>>());
        diff["removedControlFlowPaths"] = json!(before.difference(&after).collect::<Vec<_>>());
    }
    if let (Some(before), Some(after)) = (
        previous["cbcRouteArguments"].as_array(),
        report["cbcRouteArguments"].as_array(),
    ) {
        let keys = |rows: &[Value]| -> Set<String> {
            rows.iter()
                .filter_map(|row| row["path"].as_str().map(str::to_owned))
                .collect()
        };
        let (before, after) = (keys(before), keys(after));
        diff["addedCbcRouteArguments"] = json!(after.difference(&before).collect::<Vec<_>>());
        diff["removedCbcRouteArguments"] = json!(before.difference(&after).collect::<Vec<_>>());
    }
    diff
}

fn read_json(path: &Path) -> Result<Value> {
    let bytes = fs::read(path)?;
    Ok(serde_json::from_slice(
        bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
    )?)
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "lua-command-callers") {
        return command_callers::run(&args[1..]);
    }
    if args.first().is_some_and(|arg| arg == "verify-ledger") {
        if args.len() != 4 {
            return Err("Usage: openwf-native-endpoints verify-ledger EXE REPORT COVERAGE".into());
        }
        let file = fs::read(&args[1])?;
        let pe = Pe::parse(&file).ok_or("Unsupported or malformed x64 PE")?;
        let report = read_json(Path::new(&args[2]))?;
        let coverage = fs::read(&args[3])?;
        let mut check = ledger_verifier::check_binary(&pe, &file, &coverage, &report)?;
        check["checkedLuaFiles"] = ledger_verifier::check_lua_inputs(Path::new(&args[1]), &report)?;
        let replay = replay_ledger(&pe, &file, Path::new(&args[1]), Path::new(&args[3]), &coverage)?;
        if replay["requestLedger"] != report["requestLedger"] {
            return Err("Ledger differs from a fresh scan of the pinned inputs".into());
        }
        println!("{}", serde_json::to_string_pretty(&check)?);
        return Ok(());
    }
    if args.len() != 3 && (args.len() != 5 || args[3] != "--previous") {
        return Err(
            "Usage: openwf-native-endpoints EXE OUTPUT COVERAGE [--previous REPORT]".into(),
        );
    }
    let file = fs::read(&args[0])?;
    let pe = Pe::parse(&file).ok_or("Unsupported or malformed x64 PE")?;
    let coverage_path = Path::new(&args[2]);
    let coverage_bytes = fs::read(coverage_path)?;
    let mut report = replay_ledger(&pe, &file, Path::new(&args[0]), coverage_path, &coverage_bytes)?;
    let previous = args
        .get(4)
        .map(Path::new)
        .filter(|p| p.is_file())
        .map(read_json)
        .transpose()?;
    report["comparison"] = compare(&report, previous.as_ref());
    report["ledgerVerification"] =
        ledger_verifier::check_binary(&pe, &file, &coverage_bytes, &report)?;
    let mut bytes = serde_json::to_vec_pretty(&report)?;
    bytes.push(b'\n');
    fs::write(&args[1], bytes)?;
    Ok(())
}

fn replay_ledger(
    pe: &Pe,
    file: &[u8],
    executable_path: &Path,
    coverage_path: &Path,
    coverage_bytes: &[u8],
) -> Result<Value> {
    let coverage: Value = serde_json::from_slice(
        coverage_bytes
            .strip_prefix(b"\xef\xbb\xbf")
            .unwrap_or(&coverage_bytes),
    )?;
    let review_path = coverage_path.with_file_name("prelaunch-review.json");
    let review = review_path
        .is_file()
        .then(|| read_json(&review_path))
        .transpose()?;
    let routes: Vec<_> = coverage["routes"]
        .as_array()
        .ok_or("Missing coverage routes")?
        .iter()
        .filter_map(|r| r["methodPath"].as_str())
        .collect();
    let executable_sha256 = format!("{:x}", Sha256::digest(file));
    let mut report = inventory(pe, &routes, &executable_sha256)?;
    let mut rewrite_inputs = Vec::new();
    let mut hotfix_archive = json!({"status": "absent"});
    let mut builtin_archive = json!({"status": "unreviewed-bootstrapper"});
    let install_dir = executable_path.parent().ok_or("Missing executable directory")?;
    for name in ["WTSAPI32.dll", "version.dll", "OpenWF/Hotfix.owf", "OpenWF/Client Config.json"] {
        let path = install_dir.join(name);
        let record = match fs::read(&path) {
            Ok(bytes) => {
                let sha256 = format!("{:x}", Sha256::digest(&bytes));
                if name == "OpenWF/Hotfix.owf" {
                    hotfix_archive = rewrite_archive::hotfix(&bytes);
                }
                if name == "WTSAPI32.dll"
                    && sha256 == "2cb8933d028a97f5a3419472d1c29d4c4c192f6e4d62ca42ccc4398f76592b45"
                {
                    builtin_archive = rewrite_archive::reviewed_builtin(&bytes);
                }
                json!({
                    "name": name, "status": "present", "size": bytes.len(), "sha256": sha256
                })
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound =>
                json!({"name": name, "status": "absent"}),
            Err(error) => return Err(format!("Cannot fingerprint {}: {error}", path.display()).into()),
        };
        rewrite_inputs.push(record);
    }
    report["localRewriteInputs"] = json!(rewrite_inputs);
    report["submissionInventory"]["bootstrapperHotfixArchive"] = hotfix_archive;
    report["submissionInventory"]["bootstrapperBuiltinArchive"] = builtin_archive;
    // Modern bootstrapper game_http_request_caller signature from main.cpp.
    let hook_signature = Regex::new(r"(?s-u)\x48\x8d\x53\x18\xe8....\x48\x8d\x8b")?;
    let hook_candidates: Vec<_> = pe.sections.get(".text").into_iter()
        .flat_map(|(base, _, code)| hook_signature.find_iter(code).filter_map(move |hit| {
            let rva = base + hit.start();
            Some(json!({"callRva": rva + 4, "targetRva": target(hit.as_bytes(), rva, 5)?}))
        }))
        .collect();
    report["submissionInventory"]["bootstrapperHookCandidates"] = json!(hook_candidates);
    report["observedRouteCoverage"] = observed_route_coverage(&report, &coverage);
    report["submissionInventory"]["delayImportResolver"] =
        loader_flow::reviewed_delay_resolver(pe, &report);
    report["queuedMethodTrace"] = method_trace::analyze(pe, &report);
    report["submissionInventory"]["gameplaySubmission"] =
        callback_dispatch::reviewed_gameplay_submission(pe, &report);
    report["submissionInventory"]["dnsOverHttpsTransfer"] = method_trace::reviewed_dns_transfer(pe, &report);
    if let Some(irc) = method_trace::reviewed_irc_socket(pe, &report) {
        report["submissionInventory"]["ircSocketFlow"] = irc;
    }
    report["submissionInventory"]["statsServiceFlow"] = method_trace::reviewed_stats_service(pe, &report);
    report["submissionInventory"]["gameplayServiceFlow"] =
        method_trace::reviewed_gameplay_service_flow(pe, &report);
    report["cacheFetchDispatch"] = callback_dispatch::reviewed_cache_fetch_dispatch(&report);
    report["submissionInventory"]["winHttpCacheFlow"] =
        callback_dispatch::reviewed_winhttp_cache_flow(pe, &report);
    report["requestLedger"] = request_ledger::build(
        &report,
        &coverage,
        review.as_ref(),
        &format!("{:x}", Sha256::digest(&coverage_bytes)),
    );
    Ok(report)
}

fn leaf_tail_target(pe: &Pe, start: usize) -> Option<usize> {
    let code = pe.bytes(start, 8)?;
    // A leaf ABI adapter dereferences the first argument and jumps to an
    // unwind-backed function. Trap padding bounds the standalone adapter.
    if !code.starts_with(&[0x48, 0x8b, 0x09, 0xe9])
        || pe.bytes(start.checked_sub(1)?, 1) != Some(&[0xcc])
        || pe.bytes(start + 8, 1) != Some(&[0xcc])
    {
        return None;
    }
    target(code, start, 4).filter(|rva| pe.functions.contains_key(rva))
}

fn incoming_call_layers(
    pe: &Pe,
    incoming: &Map<usize, Vec<usize>>,
    roots: Set<usize>,
) -> (Vec<Vec<Value>>, Set<usize>) {
    let mut frontier = roots;
    let mut visited = frontier.clone();
    let mut layers = Vec::new();
    for _ in 0..4 {
        let mut rows = Vec::new();
        let mut next = Set::new();
        for callee in frontier {
            for &site in incoming.get(&callee).into_iter().flatten() {
                if leaf_tail_target(pe, site) == Some(callee) {
                    rows.push(json!({"callerRva":site,"siteRva":site+3,"calleeRva":callee,"transfer":"leaf-tail-jump"}));
                    if visited.insert(site) {
                        next.insert(site);
                    }
                    continue;
                }
                if !pe.at(site).is_some_and(|ins| {
                    ins.is_call_near() && ins.near_branch_target() as usize == callee
                }) {
                    continue;
                }
                let start = pe.owner(site).unwrap().0;
                let caller = pe.primary(start);
                rows.push(json!({"callerRva":caller,"unwindEntryRva":start,"siteRva":site,"calleeRva":callee}));
                if visited.insert(caller) {
                    next.insert(caller);
                }
            }
        }
        layers.push(rows);
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    (layers, visited)
}

fn inventory(pe: &Pe, routes: &[&str], executable_sha256: &str) -> Result<Value> {
    let (base, _, code) = pe.sections[".text"];
    let mut incoming = Map::<usize, Vec<usize>>::new();
    let mut leaf_adapters = Map::new();
    for (offset, _) in code
        .windows(4)
        .enumerate()
        .filter(|(_, bytes)| *bytes == [0x48, 0x8b, 0x09, 0xe9])
    {
        let start = base + offset;
        if let Some(callee) = leaf_tail_target(pe, start) {
            leaf_adapters.insert(start, callee);
        }
    }
    for (offset, _) in code.iter().enumerate().filter(|(_, b)| **b == 0xe8) {
        if let Some(callee) =
            target(code, base, offset + 1).filter(|r| pe.functions.contains_key(r))
        {
            incoming.entry(callee).or_default().push(base + offset);
        }
    }
    let mut encoded = encoded_routes(pe, &incoming)?;
    encoded["controlFlowRecovery"] = recover_unresolved(pe, &encoded, &incoming)?;
    let mut matches = Map::<&str, Vec<&str>>::new();
    let mut stems = Map::<String, Vec<&str>>::new();
    let paths = encoded["paths"].as_object();
    for &route in routes {
        let Some((_, path)) = route.split_once(' ') else {
            continue;
        };
        let stem = path
            .rsplit('/')
            .next()
            .unwrap_or(path)
            .trim_end_matches(".php");
        if stem.len() >= 4 {
            stems
                .entry(stem.to_ascii_lowercase())
                .or_default()
                .push(route);
        }
        for literal in Set::from([path, path.strip_prefix("/api/").unwrap_or(path)]) {
            if paths.is_some_and(|p| p.contains_key(literal)) {
                matches.entry(literal).or_default().push(route);
            }
        }
    }
    let unmatched: Vec<_> = paths
        .into_iter()
        .flat_map(|p| p.keys())
        .filter(|p| !matches.contains_key(p.as_str()))
        .collect();
    let anchors: Vec<_> = Regex::new(r"(?s-u)\x48\x8d\x53\x18\xe8....\x48\x8d\x8b")?
        .find_iter(code)
        .collect();
    let mut report = json!({"coverage":"bounded direct calls; indirect calls and other HTTP transports unresolved",
        "executableSha256":executable_sha256,
        "encodedRoutes": encoded.clone(), "signatureMatches": anchors.len(), "serverMatchesForEncodedPaths":matches,
        "encodedPathsWithoutApiRouteMatch":unmatched});
    let mut imports = transport_imports(pe);
    let frontier = import_frontier(pe);
    report["submissionInventory"] = json!({
        "dynamicLoaderFlow": loader_flow::analyze(pe, &frontier, &incoming),
        "ordinaryImportFrontier": frontier,
        "delayImports": delay_imports(pe),
        "dynamicLoaderState": "unresolved",
        "scope": "installed main executable; decoded direct IAT transfers and RIP-relative references"
    });
    let thread_import = imports
        .as_object_mut()
        .and_then(|map| map.remove("CreateThread"))
        .unwrap_or(Value::Null);
    let import_roots: Set<_> = imports
        .as_object()
        .into_iter()
        .flat_map(|map| map.values())
        .filter_map(|row| row["directSites"].as_array())
        .flatten()
        .filter_map(|row| row["functionRva"].as_u64().map(|rva| rva as usize))
        .collect();
    report["transportImports"] = imports;
    report["threadCreationImport"] = thread_import.clone();
    let [anchor] = anchors.as_slice() else {
        report["status"] = json!("missing-or-ambiguous-boundary");
        return Ok(report);
    };
    let site = base + anchor.start() + 4;
    let boundary = target(code, base, anchor.start() + 5).unwrap();
    if !pe.functions.contains_key(&boundary) {
        report["status"] = json!("boundary-outside-known-function-starts");
        return Ok(report);
    }
    if !pe
        .at(site)
        .is_some_and(|i| i.is_call_near() && i.near_branch_target() as usize == boundary)
    {
        report["status"] = json!("signature-call-failed-instruction-validation");
        return Ok(report);
    }
    let (layers, mut visited) = incoming_call_layers(pe, &incoming, Set::from([boundary]));
    let mut import_incoming = Map::new();
    for (adapter, callee) in &leaf_adapters {
        import_incoming
            .entry(*callee)
            .or_insert_with(Vec::new)
            .push(*adapter);
    }
    for (offset, _) in code.iter().enumerate().filter(|(_, b)| **b == 0xe8) {
        if let Some(callee) =
            target(code, base, offset + 1).filter(|rva| leaf_adapters.contains_key(rva))
        {
            import_incoming
                .entry(callee)
                .or_insert_with(Vec::new)
                .push(base + offset);
        }
    }
    // Borrow ordinary call lists through the common map for this traversal.
    for (callee, sites) in import_incoming {
        incoming.entry(callee).or_default().extend(sites);
    }
    let (import_layers, import_visited) = incoming_call_layers(pe, &incoming, import_roots);
    for (adapter, callee) in leaf_adapters {
        incoming.remove(&adapter);
        if let Some(sites) = incoming.get_mut(&callee) {
            sites.retain(|site| *site != adapter);
        }
    }
    visited.extend(import_visited);
    report["importDirectCallLayers"] = json!(import_layers);
    let mut address_taken = Map::new();
    for &rva in &visited {
        let needle = (pe.base + rva).to_le_bytes();
        let refs: Vec<_> = [".data", ".rdata"]
            .into_iter()
            .filter_map(|s| pe.sections.get(s))
            .flat_map(|&(base, _, data)| {
                data.windows(8)
                    .enumerate()
                    .filter(|(_, data)| *data == needle)
                    .map(move |(offset, _)| base + offset)
            })
            .collect();
        if !refs.is_empty() {
            address_taken.insert(format!("{rva:#x}"), refs);
        }
    }

    let (rdata, _, data) = pe.sections.get(".rdata").ok_or("Missing .rdata")?;
    // Only consider a first virtual slot when code explicitly installs the preceding table address.
    let first_slot_tables: Set<_> = address_taken
        .values()
        .flatten()
        .filter_map(|&slot| {
            let table = slot.checked_sub(8)?;
            let previous = u64::from_le_bytes(read(data, table.checked_sub(*rdata)?)?);
            let entry = (previous as usize).checked_sub(pe.base)?;
            pe.functions.contains_key(&entry).then_some(table)
        })
        .collect();
    let token = Regex::new(r"[A-Za-z][A-Za-z0-9_]*")?;
    let mut labels = Map::new();
    for m in Regex::new(r"[ -~]{4,}[\r\n]*\x00")?.find_iter(data) {
        let label =
            std::str::from_utf8(&m.as_bytes()[..m.len() - 1])?.trim_end_matches(['\r', '\n']);
        if label.len() > 160 || !label.contains(char::is_whitespace) {
            continue;
        }
        let words: Set<_> = token
            .find_iter(label.as_bytes())
            .map(|w| String::from_utf8_lossy(w.as_bytes()).to_ascii_lowercase())
            .collect();
        let matching: Set<_> = words
            .iter()
            .filter_map(|w| stems.get(w))
            .flatten()
            .copied()
            .collect();
        if !matching.is_empty()
            || ["http", "https", "request", "endpoint", "heartbeat"]
                .iter()
                .any(|w| words.contains(*w))
        {
            labels.insert(rdata + m.start(), (label, matching));
        }
    }
    let mut paths_by_function = Map::<usize, Set<&str>>::new();
    if let Some(paths) = encoded["paths"].as_object() {
        for (path, records) in paths {
            for row in records.as_array().into_iter().flatten() {
                if let Some(function) = row["functionRva"].as_u64() {
                    paths_by_function
                        .entry(pe.primary(function as usize))
                        .or_default()
                        .insert(path);
                }
            }
        }
    }
    let mut diagnostic_callees = Map::<&str, Vec<Value>>::new();
    let mut diagnostics = Map::new();
    let mut code_refs = Vec::new();
    let mut virtual_installations = Vec::new();
    for m in
        Regex::new(r"(?s-u)[\x48\x4c]\x8d[\x05\x0d\x15\x1d\x25\x2d\x35\x3d]....")?.find_iter(code)
    {
        let site = base + m.start();
        let Some(dest) = target(code, base, m.start() + 3) else {
            continue;
        };
        if !visited.contains(&dest)
            && !labels.contains_key(&dest)
            && !first_slot_tables.contains(&dest)
        {
            continue;
        }
        if !pe
            .at(site)
            .is_some_and(|ins| ins.mnemonic() == Mnemonic::Lea && ins.is_ip_rel_memory_operand())
        {
            continue;
        }
        let function = pe.primary(pe.owner(site).unwrap().0);
        if visited.contains(&dest) {
            code_refs
                .push(json!({"functionRva":function,"siteRva":site,"referencedFunctionRva":dest}));
        }
        if first_slot_tables.contains(&dest) {
            let Some(lea) = pe.at(site) else { continue };
            let store = lea.next_ip() as usize;
            if pe.at(store).is_some_and(|ins| {
                ins.mnemonic() == Mnemonic::Mov
                    && ins.op0_kind() == OpKind::Memory
                    && ins.memory_base().is_gpr64()
                    && ins.memory_index() == Register::None
                    && ins.memory_displacement64() == 0
                    && ins.op1_kind() == OpKind::Register
                    && ins.op1_register() == lea.op0_register()
            }) {
                let slot = dest + 8;
                let entry = u64::from_le_bytes(pe.bytes(slot, 8).unwrap().try_into().unwrap());
                virtual_installations.push(json!({
                    "loadRva":site,"storeRva":store,"functionRva":function,
                    "tableRva":dest,"slotRva":slot,"targetRva":entry as usize - pe.base,
                    "dispatchState":"receiver-unresolved"
                }));
            }
        }
        if let Some((label, routes)) = labels.get(&dest) {
            let (_, end) = pe.owner(site).unwrap();
            for ins in pe.decode(site, end.min(site + 128)).skip(1) {
                if ins.is_call_near() {
                    let callee = ins.near_branch_target() as usize;
                    if let Some(paths) = paths_by_function.get(&callee) {
                        diagnostic_callees.entry(label).or_default().push(json!({
                            "diagnosticRva":site,"callRva":ins.ip(),"calleeRva":callee,"encodedPaths":paths
                        }));
                    }
                } else if ins.flow_control() != iced_x86::FlowControl::Next {
                    break;
                }
            }
            let item = diagnostics
                .entry(label)
                .or_insert_with(|| json!({"candidateRoutes":routes,"references":[]}));
            item["references"]
                .as_array_mut()
                .unwrap()
                .push(json!({"functionRva":function,"siteRva":site}));
        }
    }
    report["status"] = json!("located");
    report["virtualTableInstallations"] = json!(virtual_installations);
    report["addressTaken"] = json!(address_taken);
    report["codeAddressReferences"] = json!(code_refs);
    report["diagnosticCandidates"] = json!(diagnostics);
    report["diagnosticDirectCalleePaths"] = json!(diagnostic_callees);
    report["boundaryRva"] = json!(boundary);
    report["directCallLayers"] = json!(layers);
    if let Some(boundary) = report["boundaryRva"].as_u64() {
        report["curlConfigurationCandidates"] =
            callback_dispatch::curl_configuration_candidates(pe, boundary as usize);
    }
    report["callbackDispatchCandidates"] =
        json!(callback_dispatch::analyze(pe, &report, &thread_import));
    report["requestProducerCandidates"] = json!(callback_dispatch::producer_candidates(
        pe, &report, &incoming
    ));
    report["submissionInventory"]["queueIngress"] = method_trace::queue_ingress_inventory(pe, &report, &incoming);
    report["cbcRouteArguments"] = json!(cbc_routes::analyze(
        pe,
        &report["requestProducerCandidates"]
    )?);
    Ok(report)
}

fn stack_frame_offset(pe: &Pe, start: usize) -> Option<i64> {
    use Mnemonic::*;
    use Register::*;
    let start = pe.primary(start);
    let unwind = pe.functions.get(&start)?.1;
    let length = *pe.bytes(unwind, 2)?.get(1)? as usize;
    let (mut rsp, mut rbp, mut eax) = (0, Option::<i64>::None, Option::<i64>::None);
    for ins in pe.decode(start, start + length) {
        match (ins.mnemonic(), ins.op0_register()) {
            (Push, _) => rsp -= 8,
            (Lea, RBP) if ins.memory_base() == RSP && ins.memory_index() == Register::None => {
                rbp = Some(rsp + ins.memory_displacement64() as i64);
            }
            (Mov, RBP) if ins.op1_register() == RSP => rbp = Some(rsp),
            (Mov, EAX) => eax = immediate(&ins, 1).map(|v| v as i64),
            (Sub, RSP) => {
                rsp -= immediate(&ins, 1).map(|v| v as i64).or_else(|| {
                    if ins.op1_register() == RAX {
                        eax
                    } else {
                        Option::None
                    }
                })?
            }
            _ => {}
        }
    }
    Some(rbp? - rsp)
}

fn immediate(ins: &Instruction, operand: u32) -> Option<u64> {
    ins.try_immediate(operand).ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Operand {
    Bytes(Vec<u8>),
    Stack(Register, i64),
    Image(usize),
}

fn slot(ins: &Instruction, delta: Option<i64>) -> Option<(Register, i64)> {
    if ins.memory_index() != Register::None {
        return None;
    }
    let offset = ins.memory_displacement64() as i64;
    match (ins.memory_base(), delta) {
        (Register::RBP, Some(delta)) => Some((Register::RSP, offset + delta)),
        (base @ (Register::RSP | Register::RBP), _) => Some((base, offset)),
        _ => None,
    }
}

fn recover(
    pe: &Pe,
    history: &[Instruction],
    site: usize,
    delta: Option<i64>,
    info: &mut InstructionInfoFactory,
) -> std::result::Result<Vec<u8>, &'static str> {
    use iced_x86::FlowControl;
    use Mnemonic::*;
    use Register::{R10, R11, R8, R9, RAX, RCX, RDX, RSP, XMM0, XMM5};
    let mut regs = Map::<Register, Operand>::new();
    let mut stack = Map::<(Register, i64), Operand>::new();
    for ins in history {
        match ins.flow_control() {
            FlowControl::ConditionalBranch if ins.near_branch_target() as usize > site => continue,
            FlowControl::ConditionalBranch
            | FlowControl::UnconditionalBranch
            | FlowControl::IndirectBranch
            | FlowControl::Return => {
                regs.clear();
                stack.clear();
                continue;
            }
            FlowControl::Call | FlowControl::IndirectCall => {
                regs.retain(|r, _| {
                    ![RAX, RCX, RDX, R8, R9, R10, R11].contains(r) && !(XMM0..=XMM5).contains(r)
                });
                continue;
            }
            _ => {}
        }
        if matches!(ins.mnemonic(), Push | Pop) {
            regs.clear();
            stack.clear();
            continue;
        }
        if ins.op_count() == 0
            || !matches!(
                info.info(ins).op0_access(),
                OpAccess::Write
                    | OpAccess::ReadWrite
                    | OpAccess::CondWrite
                    | OpAccess::ReadCondWrite
            )
        {
            continue;
        }
        let value = if ins.op_count() == 2
            && matches!(
                ins.mnemonic(),
                Mov | Movaps | Movups | Movdqa | Movdqu | Lea
            ) {
            match (ins.mnemonic(), ins.op1_kind()) {
                (Lea, OpKind::Memory) if ins.is_ip_rel_memory_operand() => {
                    Some(Operand::Image(ins.ip_rel_memory_address() as usize))
                }
                (Lea, OpKind::Memory) => slot(ins, delta).map(|(r, off)| Operand::Stack(r, off)),
                (_, OpKind::Register) => regs.get(&ins.op1_register().full_register()).cloned(),
                (_, OpKind::Memory) if ins.is_ip_rel_memory_operand() => pe
                    .bytes(
                        ins.ip_rel_memory_address() as usize,
                        ins.memory_size().size(),
                    )
                    .map(|b| Operand::Bytes(b.to_vec())),
                (_, OpKind::Memory) => slot(ins, delta).and_then(|pos| stack.get(&pos).cloned()),
                _ => immediate(ins, 1).map(|v| {
                    let size = if ins.op0_kind() == OpKind::Register {
                        ins.op0_register().size()
                    } else {
                        ins.memory_size().size()
                    };
                    Operand::Bytes(v.to_le_bytes()[..size.min(8)].to_vec())
                }),
            }
        } else {
            None
        };
        match ins.op0_kind() {
            OpKind::Register => {
                let reg = ins.op0_register().full_register();
                regs.remove(&reg);
                if let Some(value) = value {
                    regs.insert(reg, value);
                }
            }
            OpKind::Memory => {
                if let Some(pos) = slot(ins, delta) {
                    stack.remove(&pos);
                    if let Some(value) = value {
                        stack.insert(pos, value);
                    }
                }
            }
            _ => {}
        }
    }
    let (Some(Operand::Bytes(key)), Some(Operand::Bytes(length)), Some(buffer)) =
        (stack.get(&(RSP, 32)), regs.get(&R8), regs.get(&RDX))
    else {
        return Err("unresolvedArguments");
    };
    if key.len() != 8 || length.len() > 8 {
        return Err("unresolvedArguments");
    }
    let mut len = [0; 8];
    len[..length.len()].copy_from_slice(length);
    let len = u64::from_le_bytes(len) as usize;
    if !(1..=4096).contains(&len) {
        return Err("unresolvedArguments");
    }
    let mut data = match *buffer {
        Operand::Image(rva) => pe.bytes(rva, len).ok_or("unresolvedBuffer")?.to_vec(),
        Operand::Stack(base, offset) => {
            let mut data = Vec::new();
            while data.len() < len {
                let Some(Operand::Bytes(block)) = stack.get(&(base, offset + data.len() as i64))
                else {
                    return Err("unresolvedBuffer");
                };
                if block.is_empty() {
                    return Err("unresolvedBuffer");
                }
                data.extend(block);
            }
            data
        }
        Operand::Bytes(_) => return Err("unresolvedArguments"),
    };
    data.truncate(len);
    for (index, byte) in data.iter_mut().enumerate() {
        *byte ^= key[index % 8];
    }
    while data.last() == Some(&0) {
        data.pop();
    }
    Ok(data)
}

fn encoded_routes(pe: &Pe, incoming: &Map<usize, Vec<usize>>) -> Result<Value> {
    const LOOP: &[u8] = &[
        0xf3, 0x0f, 0x6f, 0x04, 0x28, 0x48, 0x8d, 0x40, 0x10, 0x0f, 0x57, 0xc1, 0xf3, 0x0f, 0x7f,
        0x40, 0xf0, 0x48, 0x83, 0xee, 0x01, 0x75, 0xe9,
    ];
    let (base, _, code) = pe.sections[".text"];
    let helpers: Set<_> = code
        .windows(LOOP.len())
        .enumerate()
        .filter(|(_, b)| *b == LOOP)
        .filter_map(|(off, _)| pe.owner(base + off).map(|p| p.0))
        .collect();
    if helpers.is_empty() {
        return Ok(json!({"status":"decoder-signature-missing"}));
    }
    let mut groups = Map::<(usize, usize), Set<usize>>::new();
    let mut unresolved = Map::<&str, Vec<usize>>::new();
    for &site in helpers.iter().filter_map(|h| incoming.get(h)).flatten() {
        if let Some(span) = pe.owner(site) {
            groups.entry(span).or_default().insert(site);
        } else {
            unresolved
                .entry("unvalidatedInstruction")
                .or_default()
                .push(site);
        }
    }

    let route = Regex::new(r"(?i-u)\A[a-z0-9_./-]+\.php(?:[?#][ -~]*)?\z")?;
    let word = Regex::new(r"\A[A-Za-z][A-Za-z0-9_]+\z")?;
    let token = Regex::new(r"\A[A-Za-z0-9_]+\z")?;
    let mut paths = Map::<String, Vec<Value>>::new();
    let mut outcomes = Map::<&str, usize>::new();
    let mut info = InstructionInfoFactory::new();
    let mut suffixes = Vec::new();
    let mut assembled = Map::<String, Set<usize>>::new();

    for ((start, end), mut pending) in groups {
        let delta = stack_frame_offset(pe, start);
        let mut history: Vec<Instruction> = Vec::with_capacity(49);
        let mut loads = Map::<Register, Vec<(usize, String)>>::new();
        let mut previous_word = None;
        for ins in pe.decode(start, end.min(pending.last().unwrap() + 5)) {
            let site = ins.ip() as usize;
            if ins.mnemonic() == Mnemonic::Lea && ins.is_ip_rel_memory_operand() {
                let rva = ins.ip_rel_memory_address() as usize;
                if let Some(raw) = pe
                    .bytes(rva, 80)
                    .and_then(|b| b.split(|&v| v == 0).next())
                    .filter(|b| token.is_match(b))
                {
                    loads
                        .entry(ins.op0_register())
                        .or_default()
                        .push((site, String::from_utf8_lossy(raw).into_owned()));
                }
            }
            if ins.is_call_near()
                && helpers.contains(&(ins.near_branch_target() as usize))
                && pending.remove(&site)
            {
                let found = recover(pe, &history, site, delta, &mut info);
                let mut next_word = None;
                let outcome = match found {
                    Ok(bytes) if matches!(bytes.as_slice(), b".php" | b".php?") => {
                        suffixes.push(site);
                        if let Some((prefix_site, prefix)) = previous_word.take() {
                            for source in history
                                .iter()
                                .filter(|i| {
                                    i.ip() as usize > prefix_site
                                        && i.mnemonic() == Mnemonic::Mov
                                        && i.op0_register() == Register::RDX
                                        && i.op1_kind() == OpKind::Register
                                })
                                .map(|i| i.op1_register())
                            {
                                for (reference, middle) in loads.get(&source).into_iter().flatten()
                                {
                                    if *reference < prefix_site {
                                        assembled
                                            .entry(format!("{prefix}{middle}.php"))
                                            .or_default()
                                            .insert(site);
                                    }
                                }
                            }
                        }
                        "suffix"
                    }
                    Ok(bytes) if route.is_match(&bytes) => {
                        let path = bytes.split(|&b| b == b'?' || b == b'#').next().unwrap();
                        paths
                            .entry(String::from_utf8_lossy(path).into_owned())
                            .or_default()
                            .push(json!({"callRva":site,"functionRva":start,"routeTerminator":bytes.get(path.len()).map(|b| char::from(*b))}));
                        "route"
                    }
                    Ok(bytes) if word.is_match(&bytes) => {
                        next_word = Some((site, String::from_utf8_lossy(&bytes).into_owned()));
                        "word"
                    }
                    Ok(bytes)
                        if !bytes.is_empty()
                            && bytes.iter().all(|b| matches!(b, b' '..=b'~' | 9 | 10 | 13)) =>
                    {
                        "otherDecodedText"
                    }
                    Ok(_) => "unclassifiedBytes",
                    Err(reason) => reason,
                };
                previous_word = next_word;
                *outcomes.entry(outcome).or_default() += 1;
                if outcome.starts_with("unresolved") || outcome == "unclassifiedBytes" {
                    unresolved.entry(outcome).or_default().push(site);
                }
            }
            history.push(ins);
            if history.len() > 48 {
                history.remove(0);
            }
        }
        if !pending.is_empty() {
            unresolved
                .entry("unvalidatedInstruction")
                .or_default()
                .extend(pending);
        }
    }
    outcomes.insert(
        "unvalidatedInstruction",
        unresolved.get("unvalidatedInstruction").map_or(0, Vec::len),
    );
    Ok(
        json!({"status":"scanned","decoderRvas":helpers,"callOutcomes":outcomes,"paths":paths,
        "assembledPathCandidates":assembled,"dynamicSuffixCallRvas":suffixes,"unresolvedCallRvas":unresolved}),
    )
}

fn transport_imports(pe: &Pe) -> Value {
    scan_imports(
        pe,
        false,
        &[
            "CreateThread",
            "WinHttpOpenRequest",
            "WinHttpSendRequest",
            "HttpOpenRequestA",
            "HttpOpenRequestW",
            "HttpSendRequestA",
            "HttpSendRequestW",
        ],
    )
}

fn import_frontier(pe: &Pe) -> Value {
    scan_imports(pe, true, &[])
}

fn delay_imports(pe: &Pe) -> Value {
    let (rva, size) = pe.delay_import_directory;
    let mut modules = Vec::new();
    let mut unresolved = Vec::new();
    let mut terminated = false;
    if let Some(directory) = pe.bytes(rva, size) {
        for (index, row) in directory.chunks_exact(32).enumerate() {
            if row.iter().all(|&b| b == 0) {
                terminated = true;
                break;
            }
            let descriptor = rva + index * 32;
            let module = pe.c_string(u32_at(row, 4).unwrap());
            let iat = u32_at(row, 12).unwrap();
            let lookup = u32_at(row, 16).unwrap();
            let parsed = module.and_then(|module| {
                if u32_at(row, 0) != Some(1) || iat == 0 || lookup == 0 {
                    return None;
                }
                let mut symbols = Vec::new();
                for index in 0..65536 {
                    let entry = u64::from_le_bytes(pe.bytes(lookup + index * 8, 8)?.try_into().ok()?);
                    if entry == 0 {
                        return Some(json!({
                            "module":module,"descriptorRva":descriptor,"iatRva":iat,"symbols":symbols
                        }));
                    }
                    let symbol = if entry >> 63 == 1 {
                        format!("#{}", entry as u16)
                    } else {
                        let name_rva = u32::try_from(entry).ok()? as usize;
                        pe.c_string(name_rva + 2)?.to_owned()
                    };
                    symbols.push(symbol);
                }
                None
            });
            match parsed {
                Some(row) => modules.push(row),
                None => unresolved.push(descriptor),
            }
        }
    }
    let status = match (rva, size, terminated && unresolved.is_empty()) {
        (0, 0, _) => "absent",
        (_, _, true) => "parsed",
        _ => "incomplete",
    };
    json!({"status":status,"directoryRva":rva,"directorySize":size,"modules":modules,"unresolvedDescriptorRvas":unresolved})
}

fn scan_imports(pe: &Pe, frontier: bool, direct: &[&str]) -> Value {
    let loader = [
        "LoadLibraryA",
        "LoadLibraryW",
        "LoadLibraryExA",
        "LoadLibraryExW",
        "GetProcAddress",
        "GetModuleHandleA",
        "GetModuleHandleW",
    ];
    let mut imports = Map::new();
    if pe.import_directory == 0 {
        return json!(imports);
    }
    for descriptor in (pe.import_directory..).step_by(20).take(4096) {
        let Some(row) = pe.bytes(descriptor, 20) else {
            break;
        };
        let original = u32_at(row, 0).unwrap();
        let first = u32_at(row, 16).unwrap();
        if first == 0 {
            break;
        }
        let module_rva = u32_at(row, 12).unwrap();
        let module = pe.c_string(module_rva).unwrap_or_default();
        let sockets = frontier && module.eq_ignore_ascii_case("ws2_32.dll");
        let lookup = if original == 0 { first } else { original };
        for index in 0..65536 {
            let Some(entry) = pe.bytes(lookup + index * 8, 8) else {
                break;
            };
            let name = u64::from_le_bytes(entry.try_into().unwrap());
            if name == 0 {
                break;
            }
            let api = if sockets && name >> 63 == 1 {
                Some(format!("#{}", name as u16))
            } else if name <= u32::MAX as u64 {
                let name_rva = name as usize + 2;
                if sockets {
                    pe.c_string(name_rva).map(str::to_owned)
                } else {
                    let desired = if frontier { &loader[..] } else { direct };
                    desired
                        .iter()
                        .find(|api| {
                            pe.bytes(name_rva, api.len() + 1).is_some_and(|b| {
                                b.ends_with(&[0]) && &b[..api.len()] == api.as_bytes()
                            })
                        })
                        .map(|name| (*name).to_owned())
                }
            } else {
                None
            };
            if let Some(api) = api {
                imports.insert(first + index * 8, (module, api, Vec::new(), Vec::new()));
            }
        }
    }

    let (base, _, code) = pe.sections[".text"];
    for (offset, candidate) in code.windows(6).enumerate() {
        let direct_transfer = candidate[0] == 0xff && matches!(candidate[1], 0x15 | 0x25);
        let reference = frontier
            && matches!(candidate[0], 0x48 | 0x4c)
            && matches!(candidate[1], 0x8b | 0x8d)
            && candidate[2] & 0xc7 == 0x05;
        if !direct_transfer && !reference {
            continue;
        }
        let Some(rva) = target(code, base, offset + if direct_transfer { 2 } else { 3 }) else {
            continue;
        };
        let Some((_, name, sites, references)) = imports.get_mut(&rva) else {
            continue;
        };
        let site = base + offset;
        if let Some(ins) = pe.at(site).filter(|ins| {
            ins.is_ip_rel_memory_operand()
                && ins.ip_rel_memory_address() as usize == rva
                && if direct_transfer {
                    matches!(ins.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
                } else {
                    matches!(ins.mnemonic(), Mnemonic::Mov | Mnemonic::Lea)
                }
        }) {
            let function = pe.primary(pe.owner(site).unwrap().0);
            if !direct_transfer {
                references.push(json!({"siteRva":site,"functionRva":function,"operation":if ins.mnemonic() == Mnemonic::Lea { "address" } else { "load" }}));
                continue;
            }
            let verb = match name.as_str() {
                "WinHttpOpenRequest" | "HttpOpenRequestW" => api_request_verb(pe, site, true),
                "HttpOpenRequestA" => api_request_verb(pe, site, false),
                _ => None,
            };
            sites.push(
                json!({"siteRva":site,"functionRva":function,"literalVerbArgument":verb,
                "transfer":if ins.mnemonic() == Mnemonic::Call {"call"} else {"jump"}}),
            );
        }
    }
    let report: Map<_, _> = imports
        .into_iter()
        .map(|(rva, (module, name, sites, references))| {
            let key = if frontier {
                format!("{}!{name}", module.to_ascii_lowercase())
            } else {
                name
            };
            let mut row = json!({"iatRva":rva,"directSites":sites});
            if frontier {
                row["addressReferences"] = json!(references);
            }
            (key, row)
        })
        .collect();
    json!(report)
}

fn observed_route_coverage(report: &Value, coverage: &Value) -> Value {
    let mut paths = Set::new();
    for row in coverage["observedHistory"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if let Some((method, path)) = row.split_once(' ') {
            paths.insert((method, path));
        }
    }
    let (mut recovered, mut unresolved) = (Vec::new(), Vec::new());
    for (method, path) in paths {
        let literal = path.strip_prefix("/api/").unwrap_or(path);
        let encoded = &report["encodedRoutes"]["paths"];
        let assembled = &report["encodedRoutes"]["assembledPathCandidates"];
        let row = json!({"observedMethod":method,"path":path});
        if !encoded[literal].is_null() || !encoded[path].is_null() {
            recovered.push(row);
        } else {
            let mut row = row;
            row["assembledCandidate"] =
                json!(!assembled[literal].is_null() || !assembled[path].is_null());
            let by_flow = &report["encodedRoutes"]["controlFlowRecovery"]["pathCandidates"];
            row["controlFlowPathCandidate"] =
                json!(!by_flow[literal].is_null() || !by_flow[path].is_null());
            unresolved.push(row);
        }
    }
    json!({"encodedLiteralMatches":recovered,"unresolvedNativePaths":unresolved,
        "methodSource":"historical HTTP requests", "completeClientRouteInventory":false})
}

fn api_request_verb(pe: &Pe, site: usize, wide: bool) -> Option<&'static str> {
    use iced_x86::FlowControl;
    let (start, _) = pe.owner(site)?;
    let instructions: Vec<_> = pe.decode(start, site).collect();
    let mut info = InstructionInfoFactory::new();
    for ins in instructions.iter().rev().take(32) {
        if ins.flow_control() != FlowControl::Next {
            break;
        }
        let writes_rdx = info.info(ins).used_registers().iter().any(|r| {
            r.register().full_register() == Register::RDX
                && matches!(
                    r.access(),
                    OpAccess::Write
                        | OpAccess::ReadWrite
                        | OpAccess::CondWrite
                        | OpAccess::ReadCondWrite
                )
        });
        if !writes_rdx {
            continue;
        }
        if ins.mnemonic() != Mnemonic::Lea
            || ins.op0_register() != Register::RDX
            || !ins.is_ip_rel_memory_operand()
        {
            break;
        }
        let address = ins.ip_rel_memory_address() as usize;
        for verb in [
            "GET", "POST", "HEAD", "PUT", "DELETE", "PATCH", "OPTIONS", "CONNECT", "TRACE",
        ] {
            let bytes = if wide {
                verb.encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>()
            } else {
                verb.bytes().chain([0]).collect()
            };
            if pe.bytes(address, bytes.len()) == Some(bytes.as_slice()) {
                return Some(verb);
            }
        }
        break;
    }
    None
}

fn recover_unresolved(
    pe: &Pe,
    encoded: &Value,
    incoming: &Map<usize, Vec<usize>>,
) -> Result<Value> {
    let mut sites = Map::<usize, Set<usize>>::new();
    if let Some(unresolved) = encoded["unresolvedCallRvas"].as_object() {
        for site in unresolved
            .values()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(Value::as_u64)
        {
            let site = site as usize;
            if let Some((start, _)) = pe.owner(site) {
                sites.entry(pe.primary(start)).or_default().insert(site);
            }
        }
    }
    let mut fragments = Map::<usize, Vec<(usize, usize)>>::new();
    for (&start, &(end, _)) in &pe.functions {
        let primary = pe.primary(start);
        if sites.contains_key(&primary) {
            fragments.entry(primary).or_default().push((start, end));
        }
    }
    let pattern = Regex::new(r"(?i-u)\A[a-z0-9_./-]+\.php(?:[?#][ -~]*)?\z")?;
    let tested: usize = sites.values().map(Set::len).sum();
    let mut paths = Map::<String, Vec<usize>>::new();
    let mut fragments_recovered = Vec::new();
    let mut other_text = Vec::new();
    let mut still_unresolved = Vec::new();
    let mut caller_worklist = Map::new();
    for (entry, sites) in sites {
        let found = constructor_flow::analyze(pe, entry, &fragments[&entry], &sites);
        let unresolved_in_function: Vec<_> = sites
            .iter()
            .filter(|site| !found.contains_key(site))
            .copied()
            .collect();
        if !unresolved_in_function.is_empty() {
            let callers: Vec<_> = incoming
                .get(&entry)
                .into_iter()
                .flatten()
                .filter_map(|&site| {
                    let ins = pe.at(site)?;
                    if !ins.is_call_near() || ins.near_branch_target() as usize != entry {
                        return None;
                    }
                    Some(json!({"callRva":site,"functionRva":pe.primary(pe.owner(site)?.0)}))
                })
                .collect();
            caller_worklist.insert(
                format!("{entry:#x}"),
                json!({"unresolvedCallRvas":unresolved_in_function,"directCallers":callers}),
            );
        }
        for site in sites {
            let Some(bytes) = found.get(&site) else {
                still_unresolved.push(site);
                continue;
            };
            let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
            if matches!(bytes, b".php" | b".php?") {
                fragments_recovered.push(site);
            } else if pattern.is_match(bytes) {
                let path = bytes.split(|&v| v == b'?' || v == b'#').next().unwrap();
                paths
                    .entry(std::str::from_utf8(path)?.into())
                    .or_default()
                    .push(site);
            } else if !bytes.is_empty()
                && bytes.iter().all(|b| matches!(b, b' '..=b'~' | 9 | 10 | 13))
            {
                other_text.push(site);
            } else {
                still_unresolved.push(site);
            }
        }
    }
    Ok(
        json!({"examined":tested,"pathCandidates":paths,"suffixSites":fragments_recovered,
        "otherTextSites":other_text,"unresolvedSites":still_unresolved,"callerWorklist":caller_worklist}),
    )
}
