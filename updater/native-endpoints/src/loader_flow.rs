use super::*;
use iced_x86::FlowControl;
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    Address(usize),
    Number(u64),
    EntryArgument(Register),
    ImportResult(usize),
    GlobalSlot(usize),
}

type Registers = Map<Register, Origin>;

fn transfer(
    ins: &Instruction,
    registers: &mut Registers,
    imports: &Map<usize, &str>,
    info: &mut InstructionInfoFactory,
) {
    let dest = if ins.op0_kind() == OpKind::Register {
        ins.op0_register()
    } else {
        Register::None
    };
    let source = match ins.mnemonic() {
        Mnemonic::Lea if ins.is_ip_rel_memory_operand() => {
            Some(Origin::Address(ins.ip_rel_memory_address() as usize))
        }
        Mnemonic::Mov if ins.op1_kind() == OpKind::Register => {
            registers.get(&ins.op1_register()).copied()
        }
        Mnemonic::Mov if dest.is_gpr64() && ins.is_ip_rel_memory_operand() => {
            Some(Origin::GlobalSlot(ins.ip_rel_memory_address() as usize))
        }
        Mnemonic::Mov => immediate(ins, 1).map(Origin::Number),
        _ => None,
    };
    for r in info.info(ins).used_registers() {
        if matches!(
            r.access(),
            OpAccess::Write | OpAccess::ReadWrite | OpAccess::CondWrite | OpAccess::ReadCondWrite
        ) {
            registers.remove(&r.register().full_register());
        }
    }
    if let Some(origin) =
        source.filter(|o| dest.is_gpr64() || (dest.is_gpr32() && matches!(o, Origin::Number(_))))
    {
        registers.insert(dest.full_register(), origin);
    }
    if matches!(
        ins.flow_control(),
        FlowControl::Call | FlowControl::IndirectCall
    ) {
        for r in [
            Register::RAX,
            Register::RCX,
            Register::RDX,
            Register::R8,
            Register::R9,
            Register::R10,
            Register::R11,
        ] {
            registers.remove(&r);
        }
        if ins.is_ip_rel_memory_operand()
            && imports.contains_key(&(ins.ip_rel_memory_address() as usize))
        {
            registers.insert(Register::RAX, Origin::ImportResult(ins.ip() as usize));
        }
    }
}

fn states(code: &[Instruction], entry: u64, imports: &Map<usize, &str>) -> Vec<Option<Registers>> {
    let indices: Map<_, _> = code
        .iter()
        .enumerate()
        .map(|(i, ins)| (ins.ip(), i))
        .collect();
    let mut before = vec![None; code.len()];
    let Some(&entry) = indices.get(&entry) else {
        return before;
    };
    let mut queue = VecDeque::from([entry]);
    before[entry] = Some(
        [Register::RCX, Register::RDX, Register::R8, Register::R9]
            .into_iter()
            .map(|r| (r, Origin::EntryArgument(r)))
            .collect(),
    );
    let mut info = InstructionInfoFactory::new();
    while let Some(i) = queue.pop_front() {
        let ins = &code[i];
        let mut after = before[i].as_ref().unwrap().clone();
        transfer(ins, &mut after, imports, &mut info);
        let flow = ins.flow_control();
        let next = matches!(
            flow,
            FlowControl::Next
                | FlowControl::Call
                | FlowControl::IndirectCall
                | FlowControl::ConditionalBranch
        )
        .then(|| indices.get(&ins.next_ip()))
        .flatten();
        let branch = matches!(
            flow,
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch
        )
        .then(|| indices.get(&ins.near_branch_target()))
        .flatten();
        for &successor in next.into_iter().chain(branch) {
            if let Some(old) = &mut before[successor] {
                let count = old.len();
                old.retain(|r, origin| after.get(r) == Some(origin));
                if old.len() == count {
                    continue;
                }
            } else {
                before[successor] = Some(after.clone());
            }
            queue.push_back(successor);
        }
    }
    before
}

fn literal(pe: &Pe, origin: Option<&Origin>, wide: bool) -> Option<String> {
    let Origin::Address(rva) = *origin? else {
        return None;
    };
    if !wide {
        return pe
            .c_string(rva)
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic() || b == b' '))
            .map(str::to_owned);
    }
    let mut units = Vec::new();
    for offset in (0..512).step_by(2) {
        let unit = u16_at(pe.bytes(rva + offset, 2)?, 0)? as u16;
        if unit == 0 {
            return (!units.is_empty())
                .then(|| String::from_utf16(&units).ok())
                .flatten();
        }
        if unit < 0x20 {
            return None;
        }
        units.push(unit);
    }
    None
}

fn slot_readers(pe: &Pe, slots: &Set<usize>) -> Map<usize, Vec<u64>> {
    let (base, _, code) = pe.sections[".text"];
    let mut owners = Set::new();
    for (offset, candidate) in code.windows(6).enumerate() {
        let displacement = match candidate {
            [0xff, 0x15 | 0x25, ..] => 2,
            [0x48 | 0x4c, 0x8b, modrm, ..] if modrm & 0xc7 == 0x05 => 3,
            _ => continue,
        };
        let Some(slot) = target(code, base, offset + displacement) else {
            continue;
        };
        if slots.contains(&slot)
            && pe.at(base + offset).is_some_and(|ins| {
                ins.is_ip_rel_memory_operand() && ins.ip_rel_memory_address() == slot as u64
            })
        {
            owners.insert(pe.owner(base + offset).unwrap().0);
        }
    }

    let mut readers = Map::<usize, Vec<u64>>::new();
    for start in owners {
        let code: Vec<_> = pe.decode(start, pe.functions[&start].0).collect();
        let before = states(&code, start as u64, &Map::new());
        for (ins, registers) in code.iter().zip(&before) {
            let Some(registers) = registers else { continue };
            if !matches!(
                ins.flow_control(),
                FlowControl::IndirectCall | FlowControl::IndirectBranch
            ) {
                continue;
            }
            let slot = if ins.is_ip_rel_memory_operand() {
                Some(ins.ip_rel_memory_address() as usize)
            } else if ins.op0_kind() == OpKind::Register {
                match registers.get(&ins.op0_register()) {
                    Some(Origin::GlobalSlot(slot)) => Some(*slot),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(slot) = slot.filter(|s| slots.contains(s)) {
                readers.entry(slot).or_default().push(ins.ip());
            }
        }
    }
    readers
}

fn function_fragments(pe: &Pe, owners: &Set<usize>) -> Map<usize, Vec<(usize, usize)>> {
    let mut fragments = Map::<usize, Vec<_>>::new();
    for (&start, &(end, _)) in &pe.functions {
        let owner = pe.primary(start);
        if owners.contains(&owner) {
            fragments.entry(owner).or_default().push((start, end));
        }
    }
    fragments
}

fn caller_arguments(
    pe: &Pe,
    incoming: &Map<usize, Vec<usize>>,
    parameters: &Map<usize, (usize, Register)>,
) -> Map<usize, Vec<Value>> {
    let mut scans = Map::<usize, Vec<_>>::new();
    for (&resolver, &(callee, register)) in parameters {
        for &caller in incoming.get(&callee).into_iter().flatten() {
            if pe
                .at(caller)
                .is_some_and(|ins| ins.is_call_near() && ins.near_branch_target() == callee as u64)
            {
                let start = pe.primary(pe.owner(caller).unwrap().0);
                scans
                    .entry(start)
                    .or_default()
                    .push((resolver, caller, register));
            }
        }
    }
    let owners = scans.keys().copied().collect();
    let mut results = Map::<usize, Vec<Value>>::new();
    for (entry, fragments) in function_fragments(pe, &owners) {
        let code: Vec<_> = fragments
            .into_iter()
            .flat_map(|(start, end)| pe.decode(start, end))
            .collect();
        let before = states(&code, entry as u64, &Map::new());
        let states: Map<_, _> = code
            .iter()
            .map(|ins| ins.ip() as usize)
            .zip(before.iter())
            .collect();
        for &(resolver, caller, register) in &scans[&entry] {
            let origin = states
                .get(&caller)
                .and_then(|state| state.as_ref()?.get(&register));
            let ordinal = match origin {
                Some(Origin::Number(n)) if (1..=0xffff).contains(n) => Some(*n),
                _ => None,
            };
            results.entry(resolver).or_default().push(json!({
                "callerRva":caller,"export":literal(pe, origin, false),"ordinal":ordinal
            }));
        }
    }
    results
}

pub(super) fn analyze(pe: &Pe, frontier: &Value, incoming: &Map<usize, Vec<usize>>) -> Value {
    let mut imports = Map::new();
    let mut calls = Map::new();
    let mut functions = Set::new();
    for (name, row) in frontier.as_object().into_iter().flatten() {
        let Some(api) = name.strip_prefix("kernel32.dll!") else {
            continue;
        };
        let Some(iat) = row["iatRva"].as_u64() else {
            continue;
        };
        imports.insert(iat as usize, api);
        for site in row["directSites"].as_array().into_iter().flatten() {
            let Some(rva) = site["siteRva"].as_u64().map(|v| v as usize) else {
                continue;
            };
            if let Some((start, _)) = pe.owner(rva) {
                calls.insert(rva, json!({"api":api,"status":"arguments-unresolved"}));
                functions.insert(pe.primary(start));
            }
        }
    }

    let mut uses = Map::<usize, Vec<Value>>::new();
    let mut parameters = Map::new();
    for (entry, fragments) in function_fragments(pe, &functions) {
        let code: Vec<_> = fragments
            .into_iter()
            .flat_map(|(start, end)| pe.decode(start, end))
            .collect();
        let before = states(&code, entry as u64, &imports);
        for (ins, registers) in code
            .iter()
            .zip(before.iter())
            .filter_map(|(i, r)| Some((i, r.as_ref()?)))
        {
            let site = ins.ip() as usize;
            if let Some(row) = calls.get_mut(&site) {
                let api = row["api"].as_str().unwrap();
                if api == "GetProcAddress" {
                    let argument = registers.get(&Register::RDX);
                    let symbol = literal(pe, argument, false);
                    let ordinal = match argument {
                        Some(Origin::Number(n)) if (1..=0xffff).contains(n) => Some(*n),
                        _ => None,
                    };
                    if let Some(Origin::EntryArgument(register)) = argument {
                        parameters.insert(site, (entry, *register));
                    }
                    let handle = match registers.get(&Register::RCX) {
                        Some(Origin::ImportResult(source)) => Some(*source),
                        _ => None,
                    };
                    let status = if symbol.is_some() || ordinal.is_some() {
                        "export-argument-recovered"
                    } else {
                        "arguments-unresolved"
                    };
                    *row = json!({"api":api,"status":status,"export":symbol,"ordinal":ordinal,"moduleHandleSourceRva":handle});
                } else {
                    let name = literal(pe, registers.get(&Register::RCX), api.ends_with('W'));
                    let status = if name.is_some() {
                        "module-argument-recovered"
                    } else {
                        "arguments-unresolved"
                    };
                    *row = json!({"api":api,"status":status,"moduleArgument":name});
                }
            }
            if matches!(
                ins.flow_control(),
                FlowControl::IndirectCall | FlowControl::IndirectBranch
            ) {
                if ins.op0_kind() == OpKind::Register {
                    match registers.get(&ins.op0_register()) {
                        Some(Origin::ImportResult(source)) => uses
                            .entry(*source)
                            .or_default()
                            .push(json!({"siteRva":site,"kind":"register-transfer"})),
                        _ => {}
                    }
                }
            }
            if matches!(ins.mnemonic(), Mnemonic::Mov | Mnemonic::Xchg)
                && ins.op0_kind() == OpKind::Memory
                && ins.op1_register().is_gpr64()
            {
                if let Some(Origin::ImportResult(source)) = registers.get(&ins.op1_register()) {
                    uses.entry(*source).or_default().push(json!({
                        "siteRva":site,"kind":"pointer-store",
                        "globalSlotRva":ins.is_ip_rel_memory_operand().then(|| ins.ip_rel_memory_address())
                    }));
                }
            }
        }
    }
    let mut resolved_exports = 0;
    let slots = uses
        .iter()
        .filter(|(site, _)| calls[site]["api"] == "GetProcAddress")
        .flat_map(|(_, rows)| rows)
        .filter_map(|row| row["globalSlotRva"].as_u64().map(|slot| slot as usize))
        .collect();
    let slot_calls = slot_readers(pe, &slots);
    let callers = caller_arguments(pe, incoming, &parameters);
    let modules: Map<_, _> = calls
        .iter()
        .filter_map(|(&site, row)| Some((site as u64, row["moduleArgument"].as_str()?.to_owned())))
        .collect();
    for (&site, call) in &mut calls {
        if call["api"] != "GetProcAddress" {
            continue;
        }
        if let Some(module) = call["moduleHandleSourceRva"]
            .as_u64()
            .and_then(|rva| modules.get(&rva))
        {
            call["moduleArgument"] = json!(module);
        }
        if call["status"] == "export-argument-recovered" {
            resolved_exports += 1;
        }
        if let Some(items) = uses.get_mut(&site) {
            for item in items.iter_mut() {
                if let Some(slot) = item["globalSlotRva"].as_u64() {
                    item["slotTransferCandidates"] = json!(slot_calls
                        .get(&(slot as usize))
                        .cloned()
                        .unwrap_or_default());
                }
            }
            call["returnUses"] = json!(items);
        }
        if let Some((function, register)) = parameters.get(&site) {
            call["exportInput"] = json!({"wrapperRva":function,"register":format!("{register:?}"),
                "directCallerCandidates":callers.get(&site).cloned().unwrap_or_default()});
        }
    }
    json!({"scope":"direct loader imports and register flow across direct edges of unwind-linked functions; global-slot links are candidates",
        "status":"partial","recoveredExportArguments":resolved_exports,"sites":calls})
}

pub(super) fn reviewed_delay_resolver(pe: &Pe, report: &Value) -> Value {
    if report["executableSha256"] != method_trace::REVIEWED_EXE {
        return json!({"status":"unreviewed-build"});
    }
    // The delay-load helper derives its index from the incoming IAT slot,
    // then reads the matching name or ordinal from the descriptor lookup table.
    let evidence = [
        (0x1fae882, &b"\x8b\x56\x0c"[..]),
        (0x1fae885, &b"\x4d\x03\xf0"[..]),
        (0x1fae888, &b"\x8b\x4e\x10"[..]),
        (0x1fae88b, &b"\x49\x03\xd0"[..]),
        (0x1fae892, &b"\x49\x03\xc8"[..]),
        (0x1fae906, &b"\x4c\x2b\xe2"[..]),
        (0x1fae909, &b"\x49\xc1\xfc\x03"[..]),
        (0x1fae920, &b"\x42\x8b\x04\xe1"[..]),
        (0x1fae934, &b"\x42\x0f\xb7\x04\xe1"[..]),
        (0x1faea68, &b"\x48\x8b\x55\xd8"[..]),
    ];
    let inventory = &report["submissionInventory"];
    let iat = inventory["ordinaryImportFrontier"]["kernel32.dll!GetProcAddress"]["iatRva"].as_u64();
    if !evidence
        .iter()
        .all(|(site, bytes)| pe.at(*site).is_some() && pe.bytes(*site, bytes.len()) == Some(*bytes))
        || !pe.at(0x1faea6f).is_some_and(|ins| {
            ins.flow_control() == FlowControl::IndirectCall
                && ins.is_ip_rel_memory_operand()
                && Some(ins.ip_rel_memory_address()) == iat
        })
        || inventory["delayImports"]["status"] != "parsed"
    {
        return json!({"status":"reviewed-evidence-unavailable"});
    }
    json!({"status":"descriptor-driven-export", "siteRva":0x1faea6fu64,
        "helperRva":0x1fae844u64,"descriptorTableRva":inventory["delayImports"]["directoryRva"],
        "instructionRvas":evidence.iter().map(|(site, _)| site).collect::<Vec<_>>(),
        "scope":"export source identified; delay thunk reachability and alternate callback results remain open"})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8]) -> Vec<Instruction> {
        Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE)
            .into_iter()
            .collect()
    }

    #[test]
    fn unrelated_stores_preserve_resolver_arguments() {
        let code = decode(&[
            0x48, 0x8d, 0x15, 0xd3, 0x9f, 0x6b, 0x00, // lea rdx, [rip+...]
            0x48, 0x89, 0xb4, 0x24, 0x00, 0x02, 0x00, 0x00, // mov [rsp+0x200], rsi
            0x48, 0x8b, 0xcf, // mov rcx, rdi
            0xff, 0x15, 0xaa, 0xad, 0x20, 0x00, // call [rip+...]
        ]);
        let before = states(&code, 0x1000, &Map::new());
        assert!(matches!(
            before[3].as_ref().unwrap().get(&Register::RDX),
            Some(Origin::Address(_))
        ));
    }

    #[test]
    fn branch_join_drops_conflicting_origins() {
        let code = decode(&[
            0xba, 0x01, 0x00, 0x00, 0x00, // mov edx, 1
            0x74, 0x05, // je join
            0xba, 0x02, 0x00, 0x00, 0x00, // mov edx, 2
            0xff, 0xd0, // join: call rax
        ]);
        let before = states(&code, 0x1000, &Map::new());
        assert!(!before[3].as_ref().unwrap().contains_key(&Register::RDX));
    }
}
