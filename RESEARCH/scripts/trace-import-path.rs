use iced_x86::{Decoder, DecoderOptions, FlowControl, Mnemonic};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::{env, fs, io};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() < 12 {
        return Err("Usage: trace-import-path EXE TEXT_OFFSET TEXT_RVA TEXT_SIZE PDATA_OFFSET PDATA_SIZE RDATA_OFFSET RDATA_RVA RDATA_SIZE ROOT_RVA MAX_DEPTH IMPORT_RVA... (hex except MAX_DEPTH)".into());
    }
    let hex = |i: usize| usize::from_str_radix(args[i].trim_start_matches("0x"), 16);
    let bytes = fs::read(&args[0])?;
    let (text_offset, text_rva, text_size) = (hex(1)?, hex(2)?, hex(3)?);
    let (pdata_offset, pdata_size, root) = (hex(4)?, hex(5)?, hex(9)?);
    let depth_limit = args[10].parse::<usize>()?;
    let imports = (11..args.len())
        .map(hex)
        .collect::<Result<BTreeSet<_>, _>>()?;
    let section = |offset: usize, size: usize| {
        offset
            .checked_add(size)
            .and_then(|end| bytes.get(offset..end))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid section range"))
    };
    let text = section(text_offset, text_size)?;
    let (rdata_offset, rdata_rva, rdata_size) = (hex(6)?, hex(7)?, hex(8)?);
    let rdata = section(rdata_offset, rdata_size)?;
    let functions: BTreeMap<_, _> = section(pdata_offset, pdata_size)?
        .chunks_exact(12)
        .filter_map(|row| {
            let start = u32::from_le_bytes(row[..4].try_into().unwrap()) as usize;
            let end = u32::from_le_bytes(row[4..8].try_into().unwrap()) as usize;
            (start >= text_rva && end > start && end - text_rva <= text.len()).then_some((
                start,
                (
                    end,
                    u32::from_le_bytes(row[8..].try_into().unwrap()) as usize,
                ),
            ))
        })
        .collect();

    let mut groups = BTreeMap::<usize, Vec<(usize, usize)>>::new();
    for (&start, &(end, _)) in &functions {
        let mut primary = start;
        let mut chain = BTreeSet::new();
        while chain.insert(primary) {
            let Some((_, unwind)) = functions.get(&primary) else {
                break;
            };
            let Some(offset) = unwind.checked_sub(rdata_rva) else {
                break;
            };
            let Some(header) = rdata.get(offset..offset + 4) else {
                break;
            };
            if header[0] & 0x20 == 0 {
                break;
            }
            let trailer = offset + 4 + 2 * ((header[2] as usize + 1) & !1);
            let Some(row) = rdata.get(trailer..trailer + 12) else {
                break;
            };
            let parent = u32::from_le_bytes(row[..4].try_into().unwrap()) as usize;
            let parent_end = u32::from_le_bytes(row[4..8].try_into().unwrap()) as usize;
            let parent_unwind = u32::from_le_bytes(row[8..].try_into().unwrap()) as usize;
            if functions.get(&parent) != Some(&(parent_end, parent_unwind)) {
                break;
            }
            primary = parent;
        }
        groups.entry(primary).or_default().push((start, end));
    }

    let mut queue = VecDeque::from([(root, Vec::<(usize, usize, usize)>::new())]);
    let mut visited = BTreeSet::from([root]);
    let mut reported = BTreeSet::new();
    while let Some((entry, path)) = queue.pop_front() {
        for &(start, end) in groups.get(&entry).into_iter().flatten() {
            let code = &text[start - text_rva..end - text_rva];
            for ins in Decoder::with_ip(64, code, start as u64, DecoderOptions::NONE) {
                if ins.is_invalid() {
                    break;
                }
                if matches!(ins.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
                    && ins.is_ip_rel_memory_operand()
                {
                    let import = ins.ip_rel_memory_address() as usize;
                    if imports.contains(&import) && reported.insert(ins.ip()) {
                        for (function, site, target) in &path {
                            println!("{function:#x} at {site:#x} -> {target:#x}");
                        }
                        println!("{entry:#x} at {:#x} -> import {import:#x}\n", ins.ip());
                    }
                }
                if path.len() < depth_limit
                    && matches!(
                        ins.flow_control(),
                        FlowControl::Call | FlowControl::UnconditionalBranch
                    )
                {
                    let target = ins.near_branch_target() as usize;
                    if functions.contains_key(&target) && visited.insert(target) {
                        let mut next = path.clone();
                        next.push((entry, ins.ip() as usize, target));
                        queue.push_back((target, next));
                    }
                }
            }
        }
    }
    eprintln!(
        "{} functions examined, {} matching import sites",
        visited.len(),
        reported.len()
    );
    Ok(())
}
