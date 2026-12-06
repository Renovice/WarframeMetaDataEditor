use super::*;
use blowfish::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
use blowfish::Blowfish;
use iced_x86::FlowControl;

struct DecoderInputs {
    key: [u8; 16],
    iv: [u8; 8],
}

fn rip_lea(ins: &Instruction, dest: Register) -> Option<usize> {
    (ins.mnemonic() == Mnemonic::Lea
        && ins.op0_register() == dest
        && ins.is_ip_rel_memory_operand())
    .then(|| ins.ip_rel_memory_address() as usize)
}

// Confirm the helper obtains a Blowfish-CBC descriptor and places adjacent
// RIP-relative addresses in the key and IV arguments of its initializer.
fn inspect_decoder(pe: &Pe, callee: usize) -> Option<DecoderInputs> {
    let end = pe.functions.get(&callee)?.0.min(callee + 0x120);
    let code: Vec<_> = pe.decode(callee, end).collect();
    let returns_dest = code.windows(2).any(|p| {
        p[0].mnemonic() == Mnemonic::Mov
            && p[0].op0_register() == Register::RSI
            && p[0].op1_register() == Register::RCX
            && p[1].flow_control() == FlowControl::Next
    }) && code.iter().rev().take(8).any(|i| {
        i.mnemonic() == Mnemonic::Mov
            && i.op0_register() == Register::RAX
            && i.op1_register() == Register::RSI
    });
    let has_fixed_length = code.iter().any(|i| {
        i.mnemonic() == Mnemonic::Mov
            && i.op0_kind() == OpKind::Memory
            && i.memory_base() == Register::RSP
            && i.memory_displacement64() == 0x20
            && immediate(i, 1) == Some(128)
    });
    if !returns_dest || !has_fixed_length {
        return None;
    }
    let mut have_cipher = false;
    for (index, ins) in code.iter().enumerate() {
        if ins.is_call_near() {
            let target = ins.near_branch_target() as usize;
            let mut getter = pe.decode(target, target + 8);
            if let Some(descriptor) = getter.next().and_then(|ins| rip_lea(&ins, Register::RAX)) {
                if getter.next().is_some_and(|i| i.mnemonic() == Mnemonic::Ret)
                    && pe.bytes(descriptor, 16).is_some_and(|data| {
                        [0, 4, 8, 12].map(|off| u32_at(data, off))
                            == [Some(91), Some(8), Some(16), Some(8)]
                    })
                {
                    have_cipher = true;
                }
            }
        }
        if !have_cipher {
            continue;
        }
        let Some(key) = rip_lea(ins, Register::R9) else {
            continue;
        };
        let iv = rip_lea(code.get(index + 1)?, Register::RAX)?;
        let arguments = code.get(index + 2..index + 6)?;
        let iv_store = arguments.iter().position(|i| {
            i.mnemonic() == Mnemonic::Mov
                && i.op0_kind() == OpKind::Memory
                && i.memory_base() == Register::RSP
                && i.memory_displacement64() == 0x20
                && i.op1_register() == Register::RAX
        })?;
        if !arguments
            .get(iv_store + 1)
            .is_some_and(Instruction::is_call_near)
        {
            continue;
        }
        return Some(DecoderInputs {
            key: pe.bytes(key, 16)?.try_into().ok()?,
            iv: pe.bytes(iv, 8)?.try_into().ok()?,
        });
    }
    None
}

fn decode(pe: &Pe, rva: usize, inputs: &DecoderInputs) -> Option<Vec<u8>> {
    let cipher: Blowfish = Blowfish::new_from_slice(&inputs.key).ok()?;
    // The helper passes a fixed 128-byte input length to the decoder.
    let mut previous = inputs.iv;
    let mut plaintext = Vec::with_capacity(128);
    for encrypted in pe.bytes(rva, 128)?.chunks_exact(8) {
        let mut block = GenericArray::clone_from_slice(encrypted);
        cipher.decrypt_block(&mut block);
        plaintext.extend(block.iter().zip(previous).map(|(byte, iv)| byte ^ iv));
        previous.copy_from_slice(encrypted);
    }
    plaintext.truncate(plaintext.iter().position(|&b| b == 0)?);
    Some(plaintext)
}

fn argument(code: &[Instruction], register: Register) -> Option<&Instruction> {
    let mut info = InstructionInfoFactory::new();
    for ins in code.iter().rev().take(12) {
        if ins.flow_control() != FlowControl::Next {
            break;
        }
        if info.info(ins).used_registers().iter().any(|r| {
            r.register().full_register() == register
                && matches!(
                    r.access(),
                    OpAccess::Write
                        | OpAccess::ReadWrite
                        | OpAccess::CondWrite
                        | OpAccess::ReadCondWrite
                )
        }) {
            return Some(ins);
        }
    }
    None
}

fn local_destination(ins: &Instruction) -> Option<(Register, u64)> {
    if ins.mnemonic() != Mnemonic::Lea
        || ins.op0_register() != Register::RCX
        || ins.memory_index() != Register::None
        || !matches!(ins.memory_base(), Register::RBP | Register::RSP)
    {
        return None;
    }
    Some((ins.memory_base(), ins.memory_displacement64()))
}

fn destination_through_decoder(code: &[Instruction], decoder: usize) -> Option<(Register, u64)> {
    let mut prefix = code;
    for _ in 0..8 {
        let ins = argument(prefix, Register::RCX)?;
        if let Some(local) = local_destination(ins) {
            return Some(local);
        }
        if ins.mnemonic() != Mnemonic::Mov
            || ins.op0_register() != Register::RCX
            || ins.op1_register() != Register::RAX
        {
            return None;
        }
        let index = prefix.iter().rposition(|i| i.ip() == ins.ip())?;
        let prior = prefix.get(index.checked_sub(1)?)?;
        if !prior.is_call_near() || prior.near_branch_target() as usize != decoder {
            return None;
        }
        prefix = &prefix[..index - 1];
    }
    None
}
pub(super) fn reviewed_service_base_tables(pe: &Pe, field_offset: usize) -> Option<Value> {
    let inputs = inspect_decoder(pe, 0x3004f0)?;
    let url = Regex::new(r"(?i-u)\Ahttps?://[a-z0-9._:-]+(?:/[a-z0-9._/-]*)?\z").ok()?;
    // The getter selects a field within a fixed-size record.

    let tables = [("primary", 0x1028, 3), ("alternate", 0x1934, 4)]
        .into_iter()
        .map(|(role, start, count)| {
            let entries: Vec<_> = (0..count)
                .map(|index| {
                    let record = start + 0x304 * index;
                    let address = record + field_offset;
                    let decoded = decode(pe, address, &inputs)
                        .filter(|text| url.is_match(text))
                        .and_then(|text| String::from_utf8(text).ok());
                    json!({"recordRva":record,"encodedBaseRva":address,"baseUrl":decoded})
                })
                .collect();
            json!({"role":role,"tableRva":start,"entries":entries})
        })
        .collect::<Vec<_>>();
    Some(json!(tables))
}

pub(super) fn analyze(pe: &Pe, producers: &Value) -> Result<Vec<Value>> {
    let path_pattern = Regex::new(r"(?i-u)\A[a-z0-9_./-]+\.php(?:[?#][ -~]*)?\z")?;
    let mut results = Vec::new();
    let mut helpers = Map::new();
    let mut visited = Set::new();
    for bridge in producers.as_array().into_iter().flatten() {
        for producer in bridge["directProducers"].as_array().into_iter().flatten() {
            let Some(submit) = producer["callRva"].as_u64().map(|n| n as usize) else {
                continue;
            };
            if !visited.insert(submit) {
                continue;
            }
            let Some((start, _)) = pe.owner(submit) else {
                continue;
            };
            let code: Vec<_> = pe.decode(start, submit).collect();
            let Some(submit_arg) = argument(&code, Register::RCX).and_then(local_destination)
            else {
                continue;
            };
            for (index, ins) in code.iter().enumerate().rev().take(100) {
                if !matches!(
                    ins.flow_control(),
                    FlowControl::Next | FlowControl::Call | FlowControl::IndirectCall
                ) {
                    break;
                }
                if !ins.is_call_near() {
                    continue;
                }
                let callee = ins.near_branch_target() as usize;
                if destination_through_decoder(&code[..index], callee) != Some(submit_arg) {
                    continue;
                }
                let Some(ciphertext) =
                    argument(&code[..index], Register::RDX).and_then(|i| rip_lea(i, Register::RDX))
                else {
                    continue;
                };
                let Some(inputs) = helpers
                    .entry(callee)
                    .or_insert_with(|| inspect_decoder(pe, callee))
                    .as_ref()
                else {
                    continue;
                };
                let Some(decoded) =
                    decode(pe, ciphertext, inputs).filter(|bytes| path_pattern.is_match(bytes))
                else {
                    continue;
                };
                let path = decoded
                    .split(|&byte| matches!(byte, b'?' | b'#'))
                    .next()
                    .unwrap();
                results.push(json!({
                    "path":std::str::from_utf8(path)?,"decoderRva":callee,"decoderCallRva":ins.ip(),
                    "ciphertextRva":ciphertext,"submitRva":submit,"functionRva":pe.primary(start),
                    "argumentEvidence":"same-stack-local","methodState":"unresolved"
                }));
                break;
            }
        }
    }
    Ok(results)
}
