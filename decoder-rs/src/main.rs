//! Offline Rust decoder for Warframe Cache.Windows *.toc and v46 Packages.bin.dec.
//! Replaces cache_toc.py, pkg_decode_v46.py, and export_packages_full.py with a fast
//! native binary that locates v46 payload buffers structurally across game updates.

use clap::{Parser, Subcommand};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

#[derive(Parser, Debug)]
#[command(name = "renovice-pkg-decode")]
struct Cli {
    #[command(subcommand)]
    cmd: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Inspect a Warframe Cache.Windows *.toc index
    Toc {
        path: PathBuf,
        #[arg(long)]
        filter: Option<String>,
    },
    /// Decode a v46 Packages.bin.dec and print stats (or a specific type's effective metadata)
    Decode {
        path: PathBuf,
        #[arg(long)]
        r#type: Option<String>,
    },
    /// Export packages_owntext.jsonl and packages_effective.jsonl from Packages.bin.dec
    Export {
        path: PathBuf,
        #[arg(long)]
        owntext: PathBuf,
        #[arg(long)]
        effective: PathBuf,
    },
}

fn u32_le(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

fn i32_le(d: &[u8], o: usize) -> i32 {
    i32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

fn i64_le(d: &[u8], o: usize) -> i64 {
    i64::from_le_bytes([
        d[o],
        d[o + 1],
        d[o + 2],
        d[o + 3],
        d[o + 4],
        d[o + 5],
        d[o + 6],
        d[o + 7],
    ])
}

fn uleb(buf: &[u8], mut o: usize) -> Result<(usize, usize), String> {
    let mut r: usize = 0;
    let mut sh: u32 = 0;
    loop {
        if o >= buf.len() {
            return Err("ULEB128 truncated".to_string());
        }
        let b = buf[o];
        o += 1;
        r |= ((b & 0x7f) as usize) << sh;
        if (b & 0x80) == 0 {
            return Ok((r, o));
        }
        sh += 7;
        if sh >= 64 {
            return Err("ULEB128 overflow".to_string());
        }
    }
}

struct BitReader<'a> {
    buf: &'a [u8],
    pos: usize,
    bit: u8,
    cur: u8,
}

impl<'a> BitReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self {
            buf,
            pos: 0,
            bit: 0,
            cur: buf.first().copied().unwrap_or(0),
        }
    }

    fn read(&mut self) -> u8 {
        let v = (self.cur >> self.bit) & 1;
        self.bit += 1;
        if self.bit > 7 {
            self.bit -= 8;
            self.pos += 1;
            self.cur = self.buf.get(self.pos).copied().unwrap_or(0);
        }
        v
    }
}

// ---------------- Cache.Windows *.toc ----------------

struct TocEntry {
    path: String,
    offset: i64,
    comp_len: i32,
    decomp_len: i32,
}

fn parse_toc(path: &Path) -> Result<(u32, Vec<TocEntry>), String> {
    let data = fs::read(path).map_err(|e| format!("read {}: {}", path.display(), e))?;
    if data.len() < 8 {
        return Err("TOC too small".to_string());
    }
    let magic = u32_le(&data, 0);
    let ver = u32_le(&data, 4);
    if magic != 0x1867C64E {
        return Err(format!("bad TOC magic {:#x}", magic));
    }
    let n = (data.len() - 8) / 96;
    let mut dir_names: Vec<String> = vec![String::new()];
    let mut dir_parents: Vec<i32> = vec![0];
    let mut raw: Vec<(i64, i32, i32, i32, String)> = Vec::with_capacity(n);

    for i in 0..n {
        let b = 8 + i * 96;
        let off = i64_le(&data, b);
        let comp = i32_le(&data, b + 16);
        let dec = i32_le(&data, b + 20);
        let par = i32_le(&data, b + 28);
        let name_slice = &data[b + 32..b + 96];
        let nul = name_slice.iter().position(|&c| c == 0).unwrap_or(name_slice.len());
        let name = String::from_utf8_lossy(&name_slice[..nul]).into_owned();
        if off == -1 {
            dir_names.push(name.clone());
            dir_parents.push(par);
        }
        raw.push((off, comp, dec, par, name));
    }

    let nd = dir_names.len();
    let mut dpaths: Vec<Option<String>> = vec![None; nd];
    dpaths[0] = Some(String::new());
    for k in 1..nd {
        if dpaths[k].is_some() {
            continue;
        }
        let mut stack = Vec::new();
        let mut cur = k;
        while dpaths[cur].is_none() {
            let p = dir_parents[cur];
            if p < 0 || (p as usize) >= nd || (p as usize) == cur {
                dpaths[cur] = Some(format!("/{}", dir_names[cur]));
                break;
            }
            if let Some(ref pp) = dpaths[p as usize] {
                dpaths[cur] = Some(format!("{}/{}", pp, dir_names[cur]));
                break;
            }
            stack.push(cur);
            cur = p as usize;
        }
        while let Some(j) = stack.pop() {
            let p = dir_parents[j] as usize;
            let parent_path = dpaths[p].as_deref().unwrap_or("");
            dpaths[j] = Some(format!("{}/{}", parent_path, dir_names[j]));
        }
    }

    let mut files = Vec::new();
    for (off, comp, dec, par, name) in raw {
        if off >= 0 && par >= 0 && (par as usize) < nd {
            let parent_path = dpaths[par as usize].as_deref().unwrap_or("");
            files.push(TocEntry {
                path: format!("{}/{}", parent_path, name),
                offset: off,
                comp_len: comp,
                decomp_len: dec,
            });
        }
    }
    Ok((ver, files))
}

// ---------------- v46 Packages.bin.dec ----------------

struct Layout {
    cf_off: usize,
    cs_off: usize,
    cz_off: usize,
    cz_len: usize,
    dict_size: usize,
    entity_count: usize,
    table_off: usize,
}

fn find_dir_block(d: &[u8], from: usize, max_scan: usize) -> Option<usize> {
    for g in 0..=max_scan {
        let p = from + g;
        if p + 8 > d.len() {
            break;
        }
        let dl = u32_le(d, p) as usize;
        if dl < 1 || dl > 1024 || p + 4 + dl > d.len() {
            continue;
        }
        if d[p + 4] != b'/' {
            continue;
        }
        if d[p + 4..p + 4 + dl].iter().all(|&b| (0x20..=0x7e).contains(&b)) {
            return Some(p);
        }
    }
    None
}

fn find_com_size(d: &[u8], cz_off: usize, cz_len: usize) -> Option<(usize, usize, usize)> {
    for off in 0..cz_off.saturating_sub(7) {
        let len = u32_le(d, off) as usize;
        let buf_end = off.checked_add(4)?.checked_add(len)?;
        if buf_end > cz_off || cz_off - buf_end > 8192 || len < 8 {
            continue;
        }
        let dict_size = u32_le(d, off + 4) as usize;
        if dict_size == 0 || dict_size >= cz_len {
            continue;
        }
        let frames = cz_len - dict_size;
        let mut sum = 0usize;
        let mut q = off + 8;
        let end = off + 4 + len;
        let mut cnt = 0usize;
        let mut ok = true;
        while q < end {
            match uleb(d, q) {
                Ok((v, nq)) if nq <= end => {
                    sum = sum.saturating_add(v);
                    q = nq;
                    cnt += 1;
                    if sum > frames {
                        ok = false;
                        break;
                    }
                }
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && q == end && sum == frames {
            return Some((off, dict_size, cnt));
        }
    }
    None
}

fn find_com_flags(d: &[u8], cs_off: usize, entity_count: usize, text_count: usize) -> Option<usize> {
    let min = (entity_count + text_count + 7) / 8;
    for len in min..=min + 8 {
        for gap in 0..=8192 {
            let need = gap + 4 + len;
            if need > cs_off {
                break;
            }
            let off = cs_off - need;
            if u32_le(d, off) as usize == len {
                return Some(off);
            }
        }
    }
    None
}

fn locate_layout(d: &[u8]) -> Result<Layout, String> {
    if d.len() < 8192 || u32_le(d, 16) != 20 || u32_le(d, 24) != 1 {
        return Err("Not a v46 Packages.bin.dec (header field mismatch)".to_string());
    }
    for i in 2048..d.len().saturating_sub(8) {
        if d[i] != 0x37 || d[i + 1] != 0xA4 || d[i + 2] != 0x30 || d[i + 3] != 0xEC {
            continue;
        }
        let cz_off = i - 4;
        let cz_len = u32_le(d, cz_off) as usize;
        let entity_off = i.saturating_add(cz_len);
        if cz_len < 4096 || entity_off + 8 > d.len() {
            continue;
        }
        let ec = u32_le(d, entity_off) as usize;
        if ec == 0 || ec > 10_000_000 {
            continue;
        }
        let Some(table_off) = find_dir_block(d, entity_off + 4, 64) else {
            continue;
        };
        let Some((cs_off, dict_size, text_count)) = find_com_size(d, cz_off, cz_len) else {
            continue;
        };
        let Some(cf_off) = find_com_flags(d, cs_off, ec, text_count) else {
            continue;
        };
        return Ok(Layout {
            cf_off,
            cs_off,
            cz_off,
            cz_len,
            dict_size,
            entity_count: ec,
            table_off,
        });
    }
    Err("Could not locate Packages.bin payload buffers".to_string())
}

struct DecodedEntity {
    path: String,
    parent: String,
    own_text: Option<String>,
}

struct DecodeStats {
    entities: usize,
    text: usize,
    compressed: usize,
    raw: usize,
    no_text: usize,
    aligned: bool,
}

fn decode_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

fn decode_packages(d: &[u8]) -> Result<(Vec<DecodedEntity>, DecodeStats), String> {
    let layout = locate_layout(d)?;
    let cf_len = u32_le(d, layout.cf_off) as usize;
    let com_flags = &d[layout.cf_off + 4..layout.cf_off + 4 + cf_len];
    let cs_len = u32_le(d, layout.cs_off) as usize;
    let com_size = &d[layout.cs_off + 4..layout.cs_off + 4 + cs_len];
    let cz_start = layout.cz_off + 4;
    let dict_bytes = &d[cz_start..cz_start + layout.dict_size];
    let frames = &d[cz_start + layout.dict_size..cz_start + layout.cz_len];

    let mut dctx = zstd_safe::DCtx::create();
    dctx.set_parameter(zstd_safe::DParameter::Format(
        zstd_safe::FrameFormat::Magicless,
    ))
    .map_err(|c| format!("ZSTD set_parameter failed: {:?}", c))?;
    let ddict = zstd_safe::DDict::create(dict_bytes);

    let mut flags = BitReader::new(com_flags);
    let mut size_pos = 4usize;
    let mut frame_pos = 0usize;
    let mut o = layout.table_off;
    let mut entities = Vec::with_capacity(layout.entity_count);
    let mut seen = 0usize;
    let mut n_text = 0usize;
    let mut n_comp = 0usize;
    let mut n_raw = 0usize;
    let mut n_notext = 0usize;
    let mut out_buf: Vec<u8> = Vec::with_capacity(65536);

    while seen < layout.entity_count && o < d.len() {
        let dir_len = u32_le(d, o) as usize;
        o += 4;
        let directory = decode_latin1(&d[o..o + dir_len]);
        o += dir_len + 1; // +1 for 0x01 dir-block marker
        let type_count = u32_le(d, o) as usize;
        o += 4;
        for _ in 0..type_count {
            let name_len = u32_le(d, o) as usize;
            o += 4;
            let name = decode_latin1(&d[o..o + name_len]);
            o += name_len + 3; // +3 flag bytes
            let base_len = u32_le(d, o) as usize;
            o += 4;
            let base = decode_latin1(&d[o..o + base_len]);
            o += base_len;

            let full = format!("{}{}", directory, name);
            let parent = if base.starts_with('/') {
                base
            } else if !base.is_empty() {
                format!("{}{}", directory, base)
            } else {
                String::new()
            };

            let has_text = flags.read();
            let own_text = if has_text != 0 {
                n_text += 1;
                let (size, next_sp) = uleb(com_size, size_pos)?;
                size_pos = next_sp;
                let frame = &frames[frame_pos..frame_pos + size];
                frame_pos += size;
                let is_comp = flags.read();
                if is_comp != 0 {
                    n_comp += 1;
                    let (declen, fo) = uleb(frame, 0)?;
                    out_buf.resize(declen, 0);
                    let written = dctx
                        .decompress_using_ddict(&mut out_buf[..declen], &frame[fo..], &ddict)
                        .map_err(|c| format!("ZSTD decompress failed for {}: {:?}", full, c))?;
                    Some(decode_latin1(&out_buf[..written]))
                } else {
                    n_raw += 1;
                    Some(decode_latin1(frame))
                }
            } else {
                n_notext += 1;
                None
            };

            entities.push(DecodedEntity {
                path: full,
                parent,
                own_text,
            });
            seen += 1;
            if seen >= layout.entity_count {
                break;
            }
        }
    }

    Ok((
        entities,
        DecodeStats {
            entities: seen,
            text: n_text,
            compressed: n_comp,
            raw: n_raw,
            no_text: n_notext,
            aligned: frame_pos == frames.len(),
        },
    ))
}

fn top_fields(text: &str) -> Map<String, Value> {
    let mut fields = Map::new();
    let mut depth: i32 = 0;
    for raw_line in text.split('\n') {
        let s = raw_line.trim_end_matches('\r');
        if depth == 0 {
            if let Some((k, v)) = s.split_once('=') {
                if !k.is_empty()
                    && (k.as_bytes()[0].is_ascii_alphabetic() || k.as_bytes()[0] == b'_')
                    && k.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':')
                    && !fields.contains_key(k)
                {
                    fields.insert(k.to_string(), Value::String(v.to_string()));
                }
            }
        }
        for b in s.bytes() {
            if b == b'{' {
                depth += 1;
            } else if b == b'}' {
                depth = (depth - 1).max(0);
            }
        }
    }
    fields
}

fn compose_effective(
    idx: usize,
    entities: &[DecodedEntity],
    by_path: &HashMap<&str, usize>,
    own_fields: &[Map<String, Value>],
    cache: &mut Vec<Option<Map<String, Value>>>,
    visiting: &mut HashSet<usize>,
) -> Map<String, Value> {
    if let Some(ref cached) = cache[idx] {
        return cached.clone();
    }
    if !visiting.insert(idx) {
        return Map::new();
    }
    let mut eff = if let Some(&pidx) = by_path.get(entities[idx].parent.as_str()) {
        compose_effective(pidx, entities, by_path, own_fields, cache, visiting)
    } else {
        Map::new()
    };
    for (k, v) in &own_fields[idx] {
        eff.insert(k.clone(), v.clone());
    }
    visiting.remove(&idx);
    cache[idx] = Some(eff.clone());
    eff
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.cmd {
        Command::Toc { path, filter } => {
            let (ver, files) = parse_toc(&path)?;
            let lotus = files.iter().filter(|e| e.path.starts_with("/Lotus/")).count();
            println!(
                "TOC: {} | version={} files={} /Lotus={}",
                path.display(),
                ver,
                files.len(),
                lotus
            );
            if let Some(sub) = filter {
                let hits: Vec<&TocEntry> = files.iter().filter(|e| e.path.contains(&sub)).collect();
                println!("matches for '{}': {}", sub, hits.len());
                for e in hits.iter().take(25) {
                    println!("  {}  off={} comp={} decomp={}", e.path, e.offset, e.comp_len, e.decomp_len);
                }
            }
        }
        Command::Decode { path, r#type } => {
            let data = fs::read(&path).map_err(|e| format!("read {}: {}", path.display(), e))?;
            let (entities, stats) = decode_packages(&data)?;
            println!(
                "entities={} text={} compressed={} raw={} no_text={} aligned={}",
                stats.entities, stats.text, stats.compressed, stats.raw, stats.no_text, stats.aligned
            );
            if !stats.aligned {
                return Err("frame misalignment!".to_string());
            }
            if let Some(target) = r#type {
                let by_path: HashMap<&str, usize> = entities
                    .iter()
                    .enumerate()
                    .map(|(i, e)| (e.path.as_str(), i))
                    .collect();
                let Some(&idx) = by_path.get(target.as_str()) else {
                    return Err(format!("type not found: {}", target));
                };
                let own_fields: Vec<Map<String, Value>> = entities
                    .iter()
                    .map(|e| e.own_text.as_deref().map(top_fields).unwrap_or_default())
                    .collect();
                let mut cache = vec![None; entities.len()];
                let mut visiting = HashSet::new();
                let eff = compose_effective(idx, &entities, &by_path, &own_fields, &mut cache, &mut visiting);
                println!("{}", serde_json::to_string_pretty(&eff).unwrap());
            }
        }
        Command::Export {
            path,
            owntext,
            effective,
        } => {
            let data = fs::read(&path).map_err(|e| format!("read {}: {}", path.display(), e))?;
            let (entities, stats) = decode_packages(&data)?;
            println!(
                "decoded: entities={} text={} compressed={} raw={} no_text={} aligned={}",
                stats.entities, stats.text, stats.compressed, stats.raw, stats.no_text, stats.aligned
            );
            if !stats.aligned {
                return Err("frame misalignment!".to_string());
            }
            let mut own_w = BufWriter::new(
                File::create(&owntext).map_err(|e| format!("create {}: {}", owntext.display(), e))?,
            );
            let mut n_own = 0usize;
            for e in &entities {
                if let Some(ref txt) = e.own_text {
                    let row = json!({"path": e.path, "parent": e.parent, "ownText": txt});
                    writeln!(own_w, "{}", row).map_err(|err| err.to_string())?;
                    n_own += 1;
                }
            }
            own_w.flush().map_err(|e| e.to_string())?;
            println!("wrote {} own-text entities -> {}", n_own, owntext.display());

            let by_path: HashMap<&str, usize> = entities
                .iter()
                .enumerate()
                .map(|(i, e)| (e.path.as_str(), i))
                .collect();
            let own_fields: Vec<Map<String, Value>> = entities
                .iter()
                .map(|e| e.own_text.as_deref().map(top_fields).unwrap_or_default())
                .collect();
            let mut cache = vec![None; entities.len()];
            let mut visiting = HashSet::new();

            let mut eff_w = BufWriter::new(
                File::create(&effective)
                    .map_err(|e| format!("create {}: {}", effective.display(), e))?,
            );
            let mut n_eff = 0usize;
            for i in 0..entities.len() {
                let eff = compose_effective(i, &entities, &by_path, &own_fields, &mut cache, &mut visiting);
                if !eff.is_empty() {
                    let row = json!({"path": entities[i].path, "fields": eff});
                    writeln!(eff_w, "{}", row).map_err(|err| err.to_string())?;
                    n_eff += 1;
                }
            }
            eff_w.flush().map_err(|e| e.to_string())?;
            println!("wrote {} composed-effective entities -> {}", n_eff, effective.display());
        }
    }
    Ok(())
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("Error: {}", e);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_uleb_and_bits() {
        assert_eq!(uleb(&[0x00], 0).unwrap(), (0, 1));
        assert_eq!(uleb(&[0x7f], 0).unwrap(), (127, 1));
        assert_eq!(uleb(&[0x80, 0x01], 0).unwrap(), (128, 2));
        let mut br = BitReader::new(&[0b1010_0101]);
        let bits: Vec<u8> = (0..8).map(|_| br.read()).collect();
        assert_eq!(bits, vec![1, 0, 1, 0, 0, 1, 0, 1]);
    }

    #[test]
    fn test_top_fields_nested_braces() {
        let txt = "A=1\nBlock={\n  Inner=2\n}\nB=3\nA=999\n";
        let f = top_fields(txt);
        assert_eq!(f.get("A").and_then(|v| v.as_str()), Some("1"));
        assert_eq!(f.get("B").and_then(|v| v.as_str()), Some("3"));
        assert!(!f.contains_key("Inner"));
    }
}
