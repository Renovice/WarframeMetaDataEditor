use super::*;
use iced_x86::FlowControl;
use std::collections::VecDeque;

pub(super) const MATCHING_SERVICE_CALLBACK: usize = 0x2788a10;
pub(super) const DOJO_URL_BUILDER: usize = 0xebe3f0;
const DOJO_URL_SLOT: usize = 0x22e0158;

pub(super) fn reviewed_dojo_url_writer(pe: &Pe) -> bool {
    let target = (pe.base as u64 + DOJO_URL_BUILDER as u64).to_le_bytes();
    pe.bytes(DOJO_URL_SLOT, 8) == Some(&target)
        && [(0xebe5e5, 0x1176a90), (0xebe61b, 0x764a60), (0xebe626, 0x909920)]
            .iter()
            .all(|&(site, callee)| pe.at(site).is_some_and(|ins| {
                ins.is_call_near() && ins.near_branch_target() == callee
            }))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RouteBinding {
    pub(super) decoders: Set<usize>,
    pub(super) path: String,
    pub(super) callback_writes: Map<usize, Set<usize>>,
    pub(super) virtual_url_calls: Set<usize>,
    pub(super) receiver_field_writes: Set<usize>,
    pub(super) temporary_writes: Set<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct State {
    routes: Map<(Register, i64), RouteBinding>,
    regs: Map<Register, Operand>,
    stack: Map<(Register, i64), u8>,
    pointer_spills: Map<(Register, i64), Operand>,
    object_args: Map<Register, i64>,
    control_block_candidates: Map<Register, Set<usize>>,
}

impl State {
    fn intersect(&mut self, other: &Self) -> bool {
        let count = self.regs.len()
            + self.stack.len()
            + self.routes.len()
            + self.pointer_spills.len()
            + self.object_args.len()
            + self.control_block_candidates.len();
        self.regs
            .retain(|key, value| other.regs.get(key) == Some(value));
        self.stack
            .retain(|key, value| other.stack.get(key) == Some(value));
        self.pointer_spills
            .retain(|key, value| other.pointer_spills.get(key) == Some(value));
        let mut added_provenance = false;
        self.routes.retain(|key, binding| {
            let Some(incoming) = other.routes.get(key).filter(|incoming| {
                incoming.path == binding.path
            }) else {
                return false;
            };
            let before = binding.decoders.len();
            binding.decoders.extend(&incoming.decoders);
            added_provenance |= before != binding.decoders.len();
            for (&write, loads) in &incoming.callback_writes {
                let known_loads = binding.callback_writes.entry(write).or_default();
                let before = known_loads.len();
                known_loads.extend(loads);
                added_provenance |= before != known_loads.len();
            }
            let before = binding.virtual_url_calls.len();
            binding.virtual_url_calls.extend(&incoming.virtual_url_calls);
            added_provenance |= before != binding.virtual_url_calls.len();
            let before = binding.receiver_field_writes.len();
            binding.receiver_field_writes.extend(&incoming.receiver_field_writes);
            added_provenance |= before != binding.receiver_field_writes.len();
            let before = binding.temporary_writes.len();
            binding.temporary_writes.extend(&incoming.temporary_writes);
            added_provenance |= before != binding.temporary_writes.len();
            true
        });
        self.object_args.retain(|r, offset| other.object_args.get(r) == Some(offset));
        self.control_block_candidates.retain(|r, loads| {
            let Some(incoming) = other.control_block_candidates.get(r) else {
                return false;
            };
            let before = loads.len();
            loads.extend(incoming);
            added_provenance |= before != loads.len();
            true
        });
        added_provenance || count
            != self.regs.len()
                + self.stack.len()
                + self.routes.len()
                + self.pointer_spills.len()
                + self.object_args.len()
                + self.control_block_candidates.len()
    }

    // An image base alone says nothing about an indexed write's final address.
    fn write_within_image(&self, pe: &Pe, ins: &Instruction) -> bool {
        if ins.memory_index() != Register::None || ins.segment_prefix() != Register::None {
            return false;
        }
        let address = if ins.is_ip_rel_memory_operand() {
            Some(ins.ip_rel_memory_address() as usize)
        } else if let Some(Operand::Image(base)) = self.regs.get(&ins.memory_base()) {
            base.checked_add_signed(ins.memory_displacement64() as isize)
        } else {
            None
        };
        let width = ins.memory_size().size();
        width > 0 && address.is_some_and(|rva| pe.bytes(rva, width).is_some())
    }

    fn transfer(
        &mut self,
        pe: &Pe,
        ins: &Instruction,
        delta: Option<i64>,
        entry_stack: Option<(usize, i64)>,
        info: &mut InstructionInfoFactory,
    ) {
        use Mnemonic::*;
        use Register::*;
        if matches!(
            ins.flow_control(),
            FlowControl::Call | FlowControl::IndirectCall
        ) {
            // Calls can write through arguments that point into the caller's stack.
            if [RCX, RDX, R8, R9]
                .iter()
                .any(|r| matches!(self.regs.get(r), Some(Operand::Stack(..))))
            {
                self.stack.clear();
                self.pointer_spills.clear();
            } else {
                self.stack
                    .retain(|&(base, offset), _| base != RSP || !(0..32).contains(&offset));
                self.pointer_spills
                    .retain(|&(base, off), _| base != RSP || off >= 32 || off <= -8);
            }
            self.regs.retain(|r, _| {
                ![RAX, RCX, RDX, R8, R9, R10, R11].contains(r) && !(XMM0..=XMM5).contains(r)
            });
            return;
        }
        let stack_slot = |ins: &Instruction| self.stack_memory(ins, delta);
        let memory_destination = stack_slot(ins);
        let operand_info = info.info(ins);
        let writes = |access| {
            matches!(
                access,
                OpAccess::Write
                    | OpAccess::ReadWrite
                    | OpAccess::CondWrite
                    | OpAccess::ReadCondWrite
            )
        };
        let destination =
            (ins.op_count() > 0 && writes(operand_info.op0_access())).then(|| ins.op0_kind());
        let size = match destination {
            Some(OpKind::Register) => ins.op0_register().size(),
            Some(OpKind::Memory) => ins.memory_size().size(),
            _ => 0,
        };
        let value = if ins.op_count() != 2 || size == 0 {
            Option::None
        } else {
            match (ins.mnemonic(), ins.op1_kind()) {
                (Lea, OpKind::Memory) if ins.is_ip_rel_memory_operand() => {
                    Some(Operand::Image(ins.ip_rel_memory_address() as usize))
                }
                (Lea, OpKind::Memory) => stack_slot(ins).map(|(r, off)| Operand::Stack(r, off)),
                (Mov, OpKind::Register)
                    if ins.op0_register() == R11 && ins.op1_register() == RSP =>
                {
                    entry_stack
                        .filter(|(ip, _)| *ip == ins.ip() as usize)
                        .map(|(_, distance)| Operand::Stack(RSP, distance))
                }
                (Mov | Movaps | Movups | Movdqa | Movdqu, OpKind::Register) => {
                    self.regs.get(&ins.op1_register().full_register()).cloned()
                }
                (Mov | Movzx | Movaps | Movups | Movdqa | Movdqu, OpKind::Memory) => {
                    let len = ins.memory_size().size();
                    let pointer = (ins.mnemonic() == Mov && len == 8)
                        .then(|| {
                            stack_slot(ins).and_then(|pos| self.pointer_spills.get(&pos).cloned())
                        })
                        .flatten();
                    let bytes = if ins.is_ip_rel_memory_operand() {
                        pe.bytes(ins.ip_rel_memory_address() as usize, len)
                            .map(<[u8]>::to_vec)
                    } else {
                        stack_slot(ins).and_then(|(base, off)| {
                            (0..len)
                                .map(|n| self.stack.get(&(base, off + n as i64)).copied())
                                .collect()
                        })
                    };
                    pointer.or_else(|| {
                        bytes.map(|mut bytes| {
                            if ins.mnemonic() == Movzx {
                                bytes.resize(size, 0);
                            }
                            Operand::Bytes(bytes)
                        })
                    })
                }
                (Mov, _) => immediate(ins, 1)
                    .map(|v| Operand::Bytes(v.to_le_bytes()[..size.min(8)].to_vec())),
                (Xor | Xorps | Pxor, OpKind::Register)
                    if ins.op0_register() == ins.op1_register() =>
                {
                    Some(Operand::Bytes(vec![0; size]))
                }
                (Xor, _) => immediate(ins, 1).and_then(|key| {
                    let Operand::Bytes(old) = self.regs.get(&ins.op0_register().full_register())?
                    else {
                        return Option::None;
                    };
                    let key = key.to_le_bytes();
                    if old.len() < size || size > 8 {
                        return Option::None;
                    }
                    Some(Operand::Bytes(
                        old.iter()
                            .enumerate()
                            .map(|(i, b)| if i < size { b ^ key[i] } else { *b })
                            .collect(),
                    ))
                }),
                _ => Option::None,
            }
        };
        for written in operand_info
            .used_registers()
            .iter()
            .filter(|r| writes(r.access()))
        {
            let register = written.register().full_register();
            self.regs.remove(&register);
            if register == RSP && !matches!(ins.mnemonic(), Push | Pop | Sub | Add) {
                self.stack.clear();
                self.pointer_spills.clear();
            }
        }
        match destination {
            Some(OpKind::Register) => {
                let reg = ins.op0_register();
                if let Some(value) = value {
                    if let Operand::Bytes(mut bytes) = value {
                        bytes.truncate(if ins.mnemonic() == Xor {
                            bytes.len()
                        } else {
                            size
                        });
                        if reg.is_gpr32() {
                            bytes.resize(8, 0);
                        }
                        if !reg.is_gpr8() || ![AH, BH, CH, DH].contains(&reg) {
                            self.regs.insert(reg.full_register(), Operand::Bytes(bytes));
                        }
                    } else if size == 8 {
                        self.regs.insert(reg, value);
                    }
                }
            }
            Some(OpKind::Memory) => {
                if let Some((base, off)) = memory_destination {
                    self.pointer_spills.retain(|&(r, start), _| {
                        r != base || off >= start + 8 || off + size as i64 <= start
                    });
                    for i in 0..size {
                        self.stack.remove(&(base, off + i as i64));
                    }
                    match value {
                        Some(Operand::Bytes(bytes)) => {
                            for (i, byte) in bytes.into_iter().take(size).enumerate() {
                                self.stack.insert((base, off + i as i64), byte);
                            }
                        }
                        Some(pointer @ (Operand::Stack(..) | Operand::Image(_))) if size == 8 => {
                            self.pointer_spills.insert((base, off), pointer);
                        }
                        _ => {}
                    }
                } else if !self.write_within_image(pe, ins) {
                    self.stack.clear();
                    self.pointer_spills.clear();
                }
            }
            _ => {}
        }
    }

    fn decoded(&self, pe: &Pe) -> Option<Vec<u8>> {
        let key: Vec<_> = (32..40)
            .map(|off| self.stack.get(&(Register::RSP, off)).copied())
            .collect::<Option<_>>()?;
        let Operand::Bytes(length) = self.regs.get(&Register::R8)? else {
            return None;
        };
        if length.len() > 8 {
            return None;
        }
        let mut len = [0; 8];
        len[..length.len()].copy_from_slice(length);
        let len = u64::from_le_bytes(len) as usize;
        if !(1..=4096).contains(&len) {
            return None;
        }
        let data = match *self.regs.get(&Register::RDX)? {
            Operand::Stack(base, off) => (0..len)
                .map(|i| self.stack.get(&(base, off + i as i64)).copied())
                .collect::<Option<Vec<_>>>()?,
            Operand::Image(rva) => pe.bytes(rva, len)?.to_vec(),
            Operand::Bytes(_) => return None,
        };
        Some(
            data.into_iter()
                .enumerate()
                .map(|(i, b)| b ^ key[i % 8])
                .collect(),
        )
    }
}

// Evaluate only direct control flow inside the unwind-owned function and its fragments.
// An indirect jump or an out-of-range branch leaves the function unresolved.
pub(super) fn analyze(
    pe: &Pe,
    entry: usize,
    fragments: &[(usize, usize)],
    sites: &Set<usize>,
) -> Map<usize, Vec<u8>> {
    flow(pe, entry, fragments, &Map::new(), false, false)
        .iter()
        .filter_map(|(site, state)| {
            if sites.contains(site) {
                state.decoded(pe).map(|bytes| (*site, bytes))
            } else {
                None
            }
        })
        .collect()
}

fn flow(
    pe: &Pe,
    entry: usize,
    fragments: &[(usize, usize)],
    decoded_routes: &Map<usize, String>,
    track_routes: bool,
    reference_count_candidates: bool,
) -> Map<usize, State> {
    let code: Map<_, _> = fragments
        .iter()
        .flat_map(|&(start, end)| pe.decode(start, end))
        .map(|ins| (ins.ip() as usize, ins))
        .collect();
    let delta = stack_frame_offset(pe, entry);
    let entry_stack = entry_stack_alias(pe, entry);
    let mut initial = State::default();
    if reference_count_candidates {
        initial.object_args.insert(Register::RCX, 0);
    }
    let mut states = Map::from([(entry, initial)]);
    let mut work = VecDeque::from([entry]);
    let mut info = InstructionInfoFactory::new();
    let mut iterations = 0;
    while let Some(pc) = work.pop_front() {
        iterations += 1;
        if iterations > 100_000 {
            return Map::new();
        }
        let Some(ins) = code.get(&pc) else {
            return Map::new();
        };
        let next = ins.next_ip() as usize;
        let branch = ins.near_branch_target() as usize;
        let successors = match ins.flow_control() {
            FlowControl::Return | FlowControl::Interrupt | FlowControl::Exception => continue,
            FlowControl::IndirectBranch => return Map::new(),
            FlowControl::UnconditionalBranch if !code.contains_key(&branch) => continue, // tail call
            FlowControl::UnconditionalBranch => vec![branch],
            FlowControl::ConditionalBranch => vec![next, branch],
            _ => vec![next],
        };
        let mut state = states[&pc].clone();
        if track_routes {
            state.trace_url(
                pe,
                ins,
                delta,
                entry_stack,
                &mut info,
                decoded_routes,
                reference_count_candidates,
            );
        } else {
            state.transfer(pe, ins, delta, entry_stack, &mut info);
        }
        for successor in successors {
            match states.entry(successor) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(state.clone());
                    work.push_back(successor);
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    if slot.get_mut().intersect(&state) {
                        work.push_back(successor);
                    }
                }
            }
        }
    }
    states
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_increment_requires_the_complete_write_inside_the_image() {
        let bytes = [0u8; 12];
        let pe = Pe {
            sections: Map::from([(".data".into(), (0x1000, 0, bytes.as_slice()))]),
            base: 0,
            import_directory: 0,
            delay_import_directory: (0, 0),
            functions: Map::new(),
        };
        let mut state = State::default();
        state.regs.insert(Register::RAX, Operand::Image(0x1000));
        let check = |code: &[u8]| {
            state.write_within_image(&pe, &Decoder::new(64, code, DecoderOptions::NONE).decode())
        };
        assert!(check(&[0xff, 0x40, 8]));
        assert!(!check(&[0xff, 0x40, 9]));
        assert!(!check(&[0xff, 0x44, 0x08, 8]));
        assert!(!check(&[0xff, 0x41, 8]));
    }

    #[test]
    fn branch_join_drops_conflicting_route_bindings() {
        let local = (Register::RSP, 40);
        let mut left = State::default();
        left.routes.insert(local, RouteBinding { decoders: Set::from([10]), path: "one.php".into(), ..Default::default() });
        let mut right = left.clone();
        assert!(!left.intersect(&right));
        right.routes.insert(local, RouteBinding { decoders: Set::from([20]), path: "two.php".into(), ..Default::default() });
        assert!(left.intersect(&right));
        assert!(left.routes.is_empty());
    }

    #[test]
    fn branch_join_retains_callback_writes_for_the_same_route() {
        let local = (Register::RSP, 40);
        let mut left = State::default();
        left.routes.insert(local, RouteBinding {
            decoders: Set::from([10]),
            path: "one.php".into(),
            callback_writes: Map::from([(30, Set::from([20]))]),
            virtual_url_calls: Set::from([14]),
            ..Default::default()
        });
        let mut right = left.clone();
        right.routes.get_mut(&local).unwrap().decoders = Set::from([11]);
        right.routes.get_mut(&local).unwrap().callback_writes =
            Map::from([(30, Set::from([25])), (40, Set::from([35]))]);
        right.routes.get_mut(&local).unwrap().virtual_url_calls.insert(15);
        assert!(left.intersect(&right));
        assert_eq!(left.routes[&local].decoders, Set::from([10, 11]));
        assert_eq!(left.routes[&local].callback_writes,
            Map::from([(30, Set::from([20, 25])), (40, Set::from([35]))]));
        assert_eq!(left.routes[&local].virtual_url_calls, Set::from([14, 15]));
        assert!(!left.intersect(&right));
    }

    #[test]
    fn receiver_field_addresses_survive_nonvolatile_registers_at_a_call() {
        let mut state = State::default();
        state.object_args.insert(Register::RCX, 0);
        let mut info = InstructionInfoFactory::new();
        let mut code = Decoder::new(64, &[
            0x48, 0x8d, 0x99, 0x58, 0x02, 0x00, 0x00, // lea rbx, [rcx+0x258]
            0xe8, 0, 0, 0, 0, // call
            0x48, 0x89, 0xd8, // mov rax, rbx
        ], DecoderOptions::NONE);
        for _ in 0..3 {
            state.trace_object_provenance(&code.decode(), &mut info);
        }
        assert_eq!(state.object_args.get(&Register::RCX), None);
        assert_eq!(state.object_args.get(&Register::RAX), Some(&0x258));
    }

    #[test]
    fn number_append_preserves_the_destination_and_ignores_stale_argument_registers() {
        let pe = Pe {
            sections: Map::new(),
            base: 0,
            import_directory: 0,
            delay_import_directory: (0, 0),
            functions: Map::new(),
        };
        let mut state = State::default();
        let url = (Register::RSP, 0x50);
        let other_string = (Register::RSP, 0x70);
        state.routes.insert(url, RouteBinding { decoders: Set::from([10]), path: "one.php".into(), ..Default::default() });
        state.routes.insert(other_string, RouteBinding { decoders: Set::from([20]), path: "two.php".into(), ..Default::default() });
        state.regs.insert(Register::RCX, Operand::Stack(url.0, url.1));
        state.regs.insert(Register::R8, Operand::Stack(other_string.0, other_string.1));
        let call = Decoder::with_ip(64, &[0xe8, 0, 0, 0, 0], 0x90991b, DecoderOptions::NONE).decode();
        state.trace_url(&pe, &call, None, None, &mut InstructionInfoFactory::new(), &Map::new(), false);
        assert_eq!(state.routes.len(), 2);
        assert_eq!(state.pointer(Register::RAX), Some(url));
        assert_eq!(state.pointer(Register::R8), None);
    }

    #[test]
    fn callback_capture_requires_the_table_and_the_matching_saved_pointer() {
        let start = 0x1000;
        let bytes = [
            0x49, 0x8b, 0x45, 0x10, // mov rax, [r13+0x10]
            0x48, 0x89, 0x44, 0x24, 0x58, // mov [rsp+0x58], rax
            0xff, 0x40, 0x08, // inc dword [rax+8]
        ];
        let pe = Pe {
            sections: Map::from([(".text".into(), (start, 0, bytes.as_slice()))]),
            base: 0,
            import_directory: 0,
            delay_import_directory: (0, 0),
            functions: Map::from([(start, (start + bytes.len(), 0))]),
        };
        let increment = pe.at(start + 9).unwrap();
        let mut state = State::default();
        state.regs.insert(Register::R9, Operand::Stack(Register::RSP, 0x50));
        let mut info = InstructionInfoFactory::new();
        assert_eq!(state.callback_capture_load(&pe, &increment, None, &mut info), None);
        state.pointer_spills.insert((Register::RSP, 0x50), Operand::Image(0x2020208));
        assert_eq!(state.callback_capture_load(&pe, &increment, None, &mut info), Some(start));
        state.regs.insert(Register::R9, Operand::Stack(Register::RSP, 0x58));
        state.pointer_spills.insert((Register::RSP, 0x58), Operand::Image(0x2020208));
        assert_eq!(state.callback_capture_load(&pe, &increment, None, &mut info), None);
    }

    #[test]
    fn scalar_serializer_preserves_the_read_only_input_binding() {
        let pe = Pe {
            sections: Map::new(),
            base: 0,
            import_directory: 0,
            delay_import_directory: (0, 0),
            functions: Map::new(),
        };
        let writer = (Register::RSP, 0x50);
        let input = (Register::RSP, 0x70);
        let mut state = State::default();
        state.routes.insert(writer, RouteBinding { decoders: Set::from([10]), path: "one.php".into(), ..Default::default() });
        state.routes.insert(input, RouteBinding { decoders: Set::from([20]), path: "two.php".into(), ..Default::default() });
        state.regs.insert(Register::RCX, Operand::Stack(writer.0, writer.1));
        state.regs.insert(Register::RDX, Operand::Stack(input.0, input.1));
        let call = Decoder::with_ip(64, &[0xe8, 0, 0, 0, 0], 0x95288b, DecoderOptions::NONE).decode();
        state.trace_url(&pe, &call, None, None, &mut InstructionInfoFactory::new(), &Map::new(), false);
        assert!(!state.routes.contains_key(&writer));
        assert_eq!(state.routes[&input].path, "two.php");
    }

    #[test]
    fn reloaded_stack_pointer_is_lost_after_partial_overwrite() {
        let pe = Pe {
            sections: Map::new(),
            base: 0,
            import_directory: 0,
            delay_import_directory: (0, 0),
            functions: Map::new(),
        };
        let mut state = State::default();
        let mut info = InstructionInfoFactory::new();
        let bytes = [
            0x48, 0x8d, 0x5c, 0x24, 0x50, // lea rbx, [rsp+0x50]
            0x48, 0x89, 0x5c, 0x24, 0x30, // mov [rsp+0x30], rbx
            0x48, 0x8b, 0x4c, 0x24, 0x30, // mov rcx, [rsp+0x30]
            0xc6, 0x44, 0x24, 0x31, 0x00, // mov byte ptr [rsp+0x31], 0
            0x48, 0x8b, 0x4c, 0x24, 0x30, // mov rcx, [rsp+0x30]
        ];
        let mut decoder = Decoder::new(64, &bytes, DecoderOptions::NONE);
        for _ in 0..3 {
            state.transfer(&pe, &decoder.decode(), None, None, &mut info);
        }
        assert_eq!(state.pointer(Register::RCX), Some((Register::RSP, 0x50)));
        for _ in 0..2 {
            state.transfer(&pe, &decoder.decode(), None, None, &mut info);
        }
        assert_eq!(state.pointer(Register::RCX), None);
    }

    #[test]
    fn joins_keep_only_agreeing_bytes() {
        let mut left = State::default();
        left.stack.insert((Register::RSP, 40), 0xaa);
        left.stack.insert((Register::RSP, 41), 0xbb);
        left.regs.insert(Register::R8, Operand::Bytes(vec![2]));
        let mut right = left.clone();
        right.stack.insert((Register::RSP, 41), 0xcc);
        assert!(left.intersect(&right));
        assert_eq!(left.stack.get(&(Register::RSP, 40)), Some(&0xaa));
        assert!(!left.stack.contains_key(&(Register::RSP, 41)));
        assert_eq!(left.regs.get(&Register::R8), Some(&Operand::Bytes(vec![2])));
    }
}

// MSVC often saves the entry stack pointer in R11 before allocating the frame.
// Recognize the leading copy and a fixed allocation in its validated unwind prologue.
fn entry_stack_alias(pe: &Pe, entry: usize) -> Option<(usize, i64)> {
    let unwind = pe.functions.get(&entry)?.1;
    let length = *pe.bytes(unwind, 2)?.get(1)? as usize;
    let mut prologue = pe.decode(entry, entry + length);
    let first = prologue.next()?;
    if first.mnemonic() != Mnemonic::Mov
        || first.op0_register() != Register::R11
        || first.op1_register() != Register::RSP
    {
        return None;
    }
    let mut distance = 0;
    for ins in prologue {
        if ins.flow_control() != FlowControl::Next {
            return None;
        }
        if ins.mnemonic() == Mnemonic::Push {
            distance += 8;
        } else if ins.op0_register() == Register::RSP {
            if ins.mnemonic() != Mnemonic::Sub {
                return None;
            }
            distance += immediate(&ins, 1)? as i64;
        }
    }
    (distance > 0).then_some((entry, distance))
}

impl State {
    fn pointer(&self, reg: Register) -> Option<(Register, i64)> {
        if let Some(Operand::Stack(base, off)) = self.regs.get(&reg) {
            Some((*base, *off))
        } else {
            None
        }
    }

    fn stack_memory(&self, ins: &Instruction, delta: Option<i64>) -> Option<(Register, i64)> {
        if ins.memory_index() != Register::None {
            return None;
        }
        self.pointer(ins.memory_base())
            .map(|(base, offset)| (base, offset + ins.memory_displacement64() as i64))
            .or_else(|| slot(ins, delta))
    }

    fn callback_capture_load(
        &self,
        pe: &Pe,
        increment: &Instruction,
        delta: Option<i64>,
        info: &mut InstructionInfoFactory,
    ) -> Option<usize> {
        let (_, end) = pe.owner(increment.ip() as usize)?;
        let bodyless_submit = pe.decode(increment.next_ip() as usize, end).take(16)
            .find(|ins| ins.flow_control() != FlowControl::Next)
            .is_some_and(|ins| ins.is_call_near() && ins.near_branch_target() == 0x2bd4a0);
        let callback_register = if bodyless_submit { Register::RDX } else { Register::R9 };
        let callback = self.pointer(callback_register)?;
        if self.pointer_spills.get(&callback) != Some(&Operand::Image(0x2020208)) {
            return None;
        }
        let counted = increment.memory_base();
        let (start, _) = pe.owner(increment.ip() as usize)?;
        let preceding: Vec<_> = pe.decode(start, increment.ip() as usize).collect();
        let mut captured = false;
        for ins in preceding.iter().rev().take(16) {
            if ins.flow_control() != FlowControl::Next {
                break;
            }
            if ins.mnemonic() == Mnemonic::Mov && ins.op0_kind() == OpKind::Memory
                && self.stack_memory(ins, delta) == Some((callback.0, callback.1 + 8))
            {
                if captured || ins.op1_register() != counted {
                    return None;
                }
                captured = true;
            }
            if info.info(ins).used_registers().iter().any(|reg| {
                reg.register().full_register() == counted
                    && matches!(reg.access(), OpAccess::Write | OpAccess::ReadWrite
                        | OpAccess::CondWrite | OpAccess::ReadCondWrite)
            }) {
                return (captured && ins.mnemonic() == Mnemonic::Mov
                    && ins.op0_register() == counted && ins.op1_kind() == OpKind::Memory
                    && !ins.is_ip_rel_memory_operand() && ins.memory_index() == Register::None
                    && !matches!(ins.memory_base(), Register::RSP | Register::RBP)
                    && matches!(ins.memory_displacement64(), 8 | 0x10))
                    .then_some(ins.ip() as usize);
            }
        }
        None
    }

    fn trace_url(
        &mut self,
        pe: &Pe,
        ins: &Instruction,
        delta: Option<i64>,
        entry_stack: Option<(usize, i64)>,
        info: &mut InstructionInfoFactory,
        decoded_routes: &Map<usize, String>,
        reference_count_candidates: bool,
    ) {
        use Register::{R8, R9, RAX, RCX, RDX};
        let callback_loads = (reference_count_candidates
            && ins.mnemonic() == Mnemonic::Inc
            && ins.op0_kind() == OpKind::Memory
            && ins.memory_size().size() == 4
            && ins.memory_index() == Register::None
            && ins.memory_displacement64() == 8)
            .then(|| {
                self.control_block_candidates.get(&ins.memory_base()).cloned().or_else(|| {
                    self.callback_capture_load(pe, ins, delta, info).map(|load| Set::from([load]))
                })
            })
            .flatten();
        let is_entry_receiver = self.object_args.get(&RCX) == Some(&0);
        // The reviewed decoration producers write serializer state and cached
        // transform data on the receiver. Keep aliasing open in this pass.
        let displacement = self.object_args.get(&ins.memory_base())
            .and_then(|offset| offset.checked_add(ins.memory_displacement64() as i64));
        let width = ins.memory_size().size();
        let decoration_receiver_write = reference_count_candidates
            && matches!(ins.mnemonic(), Mnemonic::Mov | Mnemonic::Movsd | Mnemonic::Movss)
            && ins.op0_kind() == OpKind::Memory && ins.memory_index() == Register::None
            && displacement.is_some_and(|displacement| {
                (displacement == 0xca5 && width == 1)
                || (0x800 <= displacement && displacement.saturating_add(width as i64) <= 0x84c
                    && pe.owner(ins.ip() as usize).is_some_and(|(start, _)| {
                        matches!(pe.primary(start), 0xab5e60 | 0x150f0a0 | 0x1857ca0)
                    }))
            });
        let callback_clear = reference_count_candidates
            && ins.mnemonic() == Mnemonic::Mov && ins.op0_kind() == OpKind::Memory
            && ins.memory_index() == Register::None && width == 8
            && displacement.is_some_and(|displacement| matches!(
                (ins.ip() as usize, displacement),
                (0x8b8249, 51600) | (0xca1e17, 600) | (0x124e56a, 624)
                    | (0x14dc4fd, 51064) | (0x187100f, 51040)
            ));
        let reviewed_receiver_store = reference_count_candidates
            && ins.op0_kind() == OpKind::Memory && ins.memory_index() == Register::None
            && matches!(
                (ins.ip() as usize, ins.memory_displacement64(), ins.mnemonic(), width),
                (0xef770 | 0x12ecffc, 721, Mnemonic::Mov, 1)
                    | (0x83ffa4, 3056, Mnemonic::Inc, 2)
                    | (0x83ffe0, 0x10, Mnemonic::Mov, 1)
                    | (0x83ffeb, 0x12, Mnemonic::Mov, 1)
                    | (0x840043 | 0x840086, 3008, Mnemonic::Mov, 1)
                    | (0x840055, 3000, Mnemonic::Add, 8)
                    | (0x84007a, 3000, Mnemonic::Mov, 8)
                    | (0x84009d, 3000, Mnemonic::Sub, 8)
                    | (0x8d6cd7, 54736, Mnemonic::Mov, 8)
                    | (0x8d6cec, 54728, Mnemonic::Mov, 8)
                    | (0x17d5d25, 82096, Mnemonic::Mov, 1)
                    | (0x29a2be, 58760, Mnemonic::Movsd, 8)
                    | (0x29a2d1, 58768, Mnemonic::Mov, 4)
                    | (0x17a7f1e | 0x18093d0, 82240, Mnemonic::Mov, 1)
            );
        let reviewed_temporary_store = reference_count_candidates && ins.op0_kind() == OpKind::Memory
            && ((ins.mnemonic() == Mnemonic::Mov && width == 4
                && ins.memory_base() == RAX && ins.memory_index() == R9
                && matches!(ins.ip(), 0x7032c3 | 0xc843e3))
                || (ins.mnemonic() == Mnemonic::Mov && width == 1 && ins.memory_index() == Register::None
                    && matches!((ins.ip(), ins.memory_displacement64()),
                        (0xecad28, 0) | (0xecad2b, 15)))
                || matches!((ins.ip(), ins.mnemonic(), width),
                    (0xeb6d71, Mnemonic::Dec, 4)
                        | (0xeb6d74 | 0x118a973, Mnemonic::Add, 4)
                        | (0x118a8e3, Mnemonic::Movsd, 8)
                        | (0x118a8e8, Mnemonic::Mov, 4)
                        | (0x118a8ed, Mnemonic::Mov, 8)));
        let new_decoration_node_store = matches!(ins.ip(), 0x149f584 | 0x149f587 | 0x149f58b | 0x149f58f)
            && pe.at(0x149f572).is_some_and(|call| call.is_call_near() && call.near_branch_target() == 0x298cf0)
            && pe.bytes(0x149f562, 5) == Some(b"\xb9\x38\x00\x00\x00")
            && pe.bytes(0x149f577, 30) == Some(b"\x4c\x8d\x44\x24\x38\x49\x8b\xce\x48\x8d\x54\x24\x48\x48\x89\x00\x48\x89\x40\x08\x48\x89\x40\x10\x66\xc7\x40\x18\x01\x01");
        if reference_count_candidates {
            self.trace_object_provenance(ins, info);
        }
        if matches!(
            ins.flow_control(),
            FlowControl::Call | FlowControl::IndirectCall
        ) {
            let dest = self.pointer(RCX);
            let target = ins.near_branch_target() as usize;
            // This preserves the URL only if the receiver dispatches to the
            // reviewed JsonProcLevelHelper builder. Keep that assumption on the binding.
            let dojo_url = if reference_count_candidates
                && ins.flow_control() == FlowControl::IndirectCall
                && ins.op0_kind() == OpKind::Memory
                && ins.memory_base() == RAX
                && ins.memory_index() == Register::None
                && ins.memory_displacement64() == 0xf8
                && (is_entry_receiver || matches!(ins.ip(), 0x63850f | 0xbba7af | 0xec2cd8))
                && reviewed_dojo_url_writer(pe)
            {
                self.pointer(RDX)
            } else {
                None
            };
            // Reviewed string append helpers on the pinned build. These preserve
            // the prefix of the destination passed in RCX and return that object.
            let single_pointer_append = ins.is_call_near()
                && matches!(target, 0x909920 | 0xfb2250 | 0x188ef60 | 0x14e6770 | 0x100c320);
            // These scalar serializers read RDX's value and write through RCX.
            let scalar_serializer =
                ins.is_call_near() && matches!(target, 0x208d00 | 0x2da900 | 0x952890);
            let prefix_preserving = ins.is_call_near()
                && (single_pointer_append || matches!(target, 0x764a60 | 0x1176a90 | 0x970ac0 | 0x15224d0));
            let returns_destination =
                prefix_preserving || (ins.is_call_near() && matches!(target, 0x3004f0 | 0xc322f0));
            for arg in [RCX, RDX, R8, R9] {
                // These formatters have no pointer arguments other than the destination.
                if single_pointer_append || (arg == RCX && prefix_preserving)
                    || (arg != RCX && scalar_serializer)
                    // This helper appends metadata to the string passed in RDX.
                    || (arg == RDX && ins.is_call_near() && target == 0x2b7460)
                {
                    continue;
                }
                if let Some((r, off)) = self.pointer(arg) {
                    if arg == RDX && dojo_url == Some((r, off)) {
                        if let Some(binding) = self.routes.get_mut(&(r, off)) {
                            binding.virtual_url_calls.insert(ins.ip() as usize);
                        }
                    } else {
                        self.routes.remove(&(r, off));
                    }
                }
            }
            if let (Some(dest), Some(path)) = (dest, decoded_routes.get(&(ins.ip() as usize))) {
                self.routes.insert(dest, RouteBinding {
                    decoders: Set::from([ins.ip() as usize]),
                    path: path.clone(),
                    ..Default::default()
                });
            }
            self.transfer(pe, ins, delta, entry_stack, info);
            if let Some((reg, off)) = dest.filter(|_| returns_destination) {
                self.regs.insert(RAX, Operand::Stack(reg, off));
            }
            return;
        }
        let writes_memory = ins.op_count() > 0
            && ins.op0_kind() == OpKind::Memory
            && matches!(
                info.info(ins).op0_access(),
                OpAccess::Write
                    | OpAccess::ReadWrite
                    | OpAccess::CondWrite
                    | OpAccess::ReadCondWrite
            );
        if writes_memory {
            let slot = self.stack_memory(ins, delta);
            if let Some((r, off)) = slot {
                self.routes.retain(|&(base, start), _| {
                    base == r
                        && (off >= start + 32 || off + ins.memory_size().size() as i64 <= start)
                });
            } else if !new_decoration_node_store && !self.write_within_image(pe, ins) {
                if let Some(loads) = callback_loads {
                    for binding in self.routes.values_mut() {
                        binding.callback_writes.entry(ins.ip() as usize).or_default().extend(&loads);
                    }
                } else if decoration_receiver_write || callback_clear || reviewed_receiver_store {
                    for binding in self.routes.values_mut() {
                        binding.receiver_field_writes.insert(ins.ip() as usize);
                    }
                } else if reviewed_temporary_store {
                    for binding in self.routes.values_mut() {
                        binding.temporary_writes.insert(ins.ip() as usize);
                    }
                } else {
                    self.routes.clear();
                }
            }
        }
        self.transfer(pe, ins, delta, entry_stack, info);
    }
}

pub(super) fn url_lead_diagnostics(
    pe: &Pe,
    entry: usize,
    fragments: &[(usize, usize)],
    decoders: &Map<usize, String>,
    submit: usize,
) -> Map<usize, Vec<Value>> {
    let states = flow(pe, entry, fragments, decoders, true, true);
    let Some(slot) = states
        .get(&submit)
        .and_then(|state| state.pointer(Register::RCX))
    else {
        return Map::new();
    };
    let mut leads: Map<_, Vec<_>> = decoders
        .keys()
        .copied()
        .filter(|site| {
            states
                .get(site)
                .and_then(|state| state.pointer(Register::RCX))
                == Some(slot)
        })
        .map(|site| (site, Vec::new()))
        .collect();
    if leads.is_empty() {
        return leads;
    }

    let mut incoming = Map::<usize, Vec<usize>>::new();
    for pc in states.keys().copied() {
        let Some(ins) = pe.at(pc) else { continue };
        let branch = ins.near_branch_target() as usize;
        if matches!(ins.flow_control(), FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch) {
            incoming.entry(branch).or_default().push(pc);
        }
        if matches!(ins.flow_control(),
            FlowControl::Next | FlowControl::Call | FlowControl::IndirectCall | FlowControl::ConditionalBranch)
        {
            incoming.entry(ins.next_ip() as usize).or_default().push(pc);
        }
    }
    let mut ancestors = Set::new();
    let mut pending = vec![submit];
    while let Some(pc) = pending.pop() {
        if ancestors.insert(pc) {
            pending.extend(incoming.get(&pc).into_iter().flatten().copied());
        }
    }

    let delta = stack_frame_offset(pe, entry);
    let entry_stack = entry_stack_alias(pe, entry);
    let mut info = InstructionInfoFactory::new();
    for pc in ancestors.iter().copied().filter(|&pc| pc != submit) {
        let (Some(state), Some(ins)) = (states.get(&pc), pe.at(pc)) else { continue };
        let Some(binding) = state.routes.get(&slot) else { continue };
        let mut after = state.clone();
        after.trace_url(pe, &ins, delta, entry_stack, &mut info, decoders, true);
        for decoder in &binding.decoders {
            let Some(losses) = leads.get_mut(decoder) else { continue };
            if after.routes.get(&slot).is_none_or(|value| !value.decoders.contains(decoder)) {
                losses.push(json!({"rva":pc,"reason":"instruction-invalidates-binding",
                    "directCalleeRva":ins.is_call_near().then(|| ins.near_branch_target())}));
                continue;
            }
            for successor in [ins.next_ip() as usize, ins.near_branch_target() as usize] {
                if ancestors.contains(&successor) && incoming[&successor].contains(&pc)
                    && states[&successor].routes.get(&slot).is_none_or(|value| !value.decoders.contains(decoder))
                {
                    losses.push(json!({"rva":successor,"incomingRva":pc,"reason":"branch-join-loses-binding"}));
                }
            }
        }
    }
    leads
}

pub(super) fn queued_routes(
    pe: &Pe,
    entry: usize,
    fragments: &[(usize, usize)],
    submits: &Set<usize>,
    decoded_routes: &Map<usize, String>,
    reference_count_candidates: bool,
    url_register: Register,
) -> Map<usize, RouteBinding> {
    flow(
        pe,
        entry,
        fragments,
        decoded_routes,
        true,
        reference_count_candidates,
    )
    .iter()
    .filter_map(|(pc, state)| {
        if !submits.contains(pc) {
            return None;
        }
        let object = state.pointer(url_register)?;
        Some((*pc, state.routes.get(&object)?.clone()))
    })
    .collect()
}

impl State {
    fn trace_object_provenance(&mut self, ins: &Instruction, info: &mut InstructionInfoFactory) {
        use Register::*;
        if matches!(
            ins.flow_control(),
            FlowControl::Call | FlowControl::IndirectCall
        ) {
            let volatile = [RAX, RCX, RDX, R8, R9, R10, R11];
            self.object_args.retain(|r, _| !volatile.contains(r));
            self.control_block_candidates
                .retain(|r, _| !volatile.contains(r));
            return;
        }
        let register = ins.op0_register();
        let copy = ins.mnemonic() == Mnemonic::Mov
            && ins.op0_kind() == OpKind::Register
            && register.is_gpr64();
        let object = if copy && ins.op1_kind() == OpKind::Register {
            self.object_args.get(&ins.op1_register()).copied()
        } else if ins.mnemonic() == Mnemonic::Lea && register.is_gpr64()
            && ins.memory_index() == Register::None
        {
            self.object_args.get(&ins.memory_base())
                .and_then(|offset| offset.checked_add(ins.memory_displacement64() as i64))
        } else {
            Option::None
        };
        let control = if copy && ins.op1_kind() == OpKind::Register {
            self.control_block_candidates.get(&ins.op1_register()).cloned()
        } else if copy && ins.op1_kind() == OpKind::Memory
            && (ins.is_ip_rel_memory_operand()
                && ins.ip_rel_memory_address() == MATCHING_SERVICE_CALLBACK as u64
                || ins.memory_index() == Register::None
                    && ins.memory_displacement64() == 0x10
                    && self.object_args.get(&ins.memory_base()) == Some(&0))
        {
            Some(Set::from([ins.ip() as usize]))
        } else {
            Option::None
        };
        for written in info.info(ins).used_registers().iter().filter(|r| {
            matches!(
                r.access(),
                OpAccess::Write
                    | OpAccess::ReadWrite
                    | OpAccess::CondWrite
                    | OpAccess::ReadCondWrite
            )
        }) {
            let reg = written.register().full_register();
            self.object_args.remove(&reg);
            self.control_block_candidates.remove(&reg);
        }
        if let Some(offset) = object {
            self.object_args.insert(register, offset);
        }
        if let Some(loads) = control {
            self.control_block_candidates.insert(register, loads);
        }
    }
}
