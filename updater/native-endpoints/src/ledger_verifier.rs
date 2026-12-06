use super::*;

fn member_rows<'a>(object: &'a Value, key: &str) -> Result<&'a serde_json::Map<String, Value>> {
    object[key]
        .as_object()
        .ok_or_else(|| format!("Missing ledger group {key}").into())
}

fn rva(row: &Value, key: &str) -> Result<usize> {
    row[key]
        .as_u64()
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| format!("Missing or invalid address {key}").into())
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn check_binary(pe: &Pe, file: &[u8], coverage: &[u8], report: &Value) -> Result<Value> {
    let ledger = &report["requestLedger"];
    let inputs = &ledger["inputs"];
    if inputs["executableSha256"] != sha(file)
        || report["executableSha256"] != inputs["executableSha256"]
    {
        return Err("Executable hash differs from the ledger".into());
    }
    if inputs["serverRouteAndObservationReportSha256"] != sha(coverage) {
        return Err("Server route and observation input differs from the ledger".into());
    }
    if ledger["schemaVersion"] != 1 || ledger["status"] != "incomplete" {
        return Err("Unsupported ledger schema or certification claim".into());
    }

    let transports = member_rows(ledger, "transportSites")?;
    let edges = member_rows(ledger, "edgeSites")?;
    let constructors = member_rows(ledger, "constructorSites")?;
    let observed = member_rows(ledger, "observedMethodPaths")?;
    for (group, actual) in [
        ("transportSites", transports.len()),
        ("edgeSites", edges.len()),
        ("constructorSites", constructors.len()),
        ("observedMethodPaths", observed.len()),
    ] {
        if ledger["counts"][group] != actual {
            return Err(format!("Ledger count disagrees for {group}").into());
        }
    }

    let imports = transport_imports(pe);
    for (id, row) in transports {
        let address = rva(row, "rva")?;
        let source = row["source"].as_str().unwrap_or_default();
        let valid = match source {
            "validated-bootstrapper-signature" => {
                let (base, _, bytes) = pe.sections[".text"];
                let anchor = Regex::new(r"(?s-u)\x48\x8d\x53\x18\xe8....\x48\x8d\x8b")?;
                let mut hits = anchor.find_iter(bytes);
                hits.next().is_some_and(|m| {
                    let site = base + m.start() + 4;
                    address == rva(report, "boundaryRva").unwrap_or_default()
                        && pe.functions.contains_key(&address)
                        && pe.at(site).is_some_and(|i| {
                            i.is_call_near() && i.near_branch_target() as usize == address
                        })
                }) && hits.next().is_none()
            }
            "decoded-import-reference" => row["import"].as_str().is_some_and(|name| {
                imports[name]["directSites"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|call| {
                        call["siteRva"] == address
                            && call["functionRva"] == row["functionRva"]
                            && call["literalVerbArgument"] == row["literalMethod"]
                            && call["transfer"] == row["transfer"]
                    })
            }),
            _ => false,
        };
        if !valid {
            return Err(format!("Invalid transport evidence at {id}").into());
        }
    }
    for (id, row) in edges {
        let address = rva(row, "rva")?;
        let valid = match row["source"].as_str().unwrap_or_default() {
            "decoded-direct-call" => {
                let callee = rva(row, "calleeRva")?;
                let caller = rva(row, "callerRva")?;
                pe.at(address).is_some_and(|ins| {
                    ins.is_call_near() && ins.near_branch_target() as usize == callee
                }) && pe
                    .owner(address)
                    .is_some_and(|(start, _)| pe.primary(start) == caller)
            }
            "decoded-leaf-tail-jump" => {
                let start = rva(row, "callerRva")?;
                let callee = rva(row, "calleeRva")?;
                start.checked_add(3) == Some(address) && leaf_tail_target(pe, start) == Some(callee)
            }
            "decoded-function-address-reference" => {
                let callee = rva(row, "addressTakenRva")?;
                let caller = rva(row, "functionRva")?;
                pe.at(address).is_some_and(|ins| {
                    ins.mnemonic() == Mnemonic::Lea
                        && ins.is_ip_rel_memory_operand()
                        && ins.ip_rel_memory_address() as usize == callee
                }) && pe
                    .owner(address)
                    .is_some_and(|(start, _)| pe.primary(start) == caller)
            }
            "function-pointer-in-data" => {
                let target = row["addressTakenRvaHex"]
                    .as_str()
                    .and_then(|s| s.strip_prefix("0x"))
                    .and_then(|s| usize::from_str_radix(s, 16).ok());
                target.is_some_and(|rva| {
                    pe.base.checked_add(rva).is_some_and(|ptr| {
                        pe.bytes(address, 8) == Some(ptr.to_le_bytes().as_slice())
                    })
                })
            }
            _ => false,
        };
        if !valid {
            return Err(format!("Invalid call or pointer evidence at {id}").into());
        }
    }
    let cache_dispatch = &ledger["cacheFetchDispatch"];
    if cache_dispatch["status"] == "reviewed-conditional-edge" {
        let call = rva(cache_dispatch, "callRva")?;
        let worker = rva(cache_dispatch, "workerRva")?;
        let offset = rva(cache_dispatch, "slotOffset")?;
        let is_virtual_call = |site| {
            pe.at(site).is_some_and(|ins| {
                ins.mnemonic() == Mnemonic::Call
                    && ins.op0_kind() == OpKind::Memory
                    && ins.memory_base() == Register::RAX
                    && ins.memory_index() == Register::None
                    && ins.memory_displacement64() == offset as u64
            })
        };
        if !is_virtual_call(call)
            || !pe
                .owner(call)
                .is_some_and(|(start, _)| pe.primary(start) == worker)
        {
            return Err("Invalid cache worker indirect call".into());
        }
        let fallback = &cache_dispatch["fallbackChain"];
        let fallback_calls = fallback["calls"]
            .as_array()
            .ok_or("Missing cache fallback sites")?;
        if !fallback_calls.iter().all(|site| {
            site.as_u64()
                .is_some_and(|site| is_virtual_call(site as usize))
        }) {
            return Err("Invalid cache fallback call".into());
        }
        let base_tables = fallback["baseTables"]
            .as_array()
            .ok_or("Missing cache fallback tables")?;
        for edge in [cache_dispatch, &cache_dispatch["zeroSelector"]]
            .into_iter()
            .chain(base_tables)
        {
            let slot = rva(edge, "tableRva")?
                .checked_add(offset)
                .ok_or("Invalid cache worker table slot")?;
            let target = rva(edge, "targetRva")?;
            if !pe
                .base
                .checked_add(target)
                .is_some_and(|address| pe.bytes(slot, 8) == Some(address.to_le_bytes().as_slice()))
            {
                return Err("Invalid cache worker dispatch target".into());
            }
        }
    }

    if cache_dispatch["status"] == "reviewed-conditional-edge" {
        for name in ["fileOpen", "fileRead"] {
            let evidence = &cache_dispatch["zeroSelector"][name];
            let helper = rva(evidence, "helperRva")?;
            let iat = rva(evidence, "iatRva")?;
            let call = rva(evidence, "callRva")?;
            if !pe.at(call).is_some_and(|ins| {
                ins.mnemonic() == Mnemonic::Call
                    && ins.is_ip_rel_memory_operand()
                    && ins.ip_rel_memory_address() as usize == iat
            }) || !pe
                .owner(call)
                .is_some_and(|(start, _)| pe.primary(start) == helper)
            {
                return Err("Invalid local cache file I/O evidence".into());
            }
        }
    }

    if cache_dispatch["status"] == "reviewed-conditional-edge" {
        let handlers = &cache_dispatch["fallbackChain"]["baseHandlers"];
        let reader = &handlers["bundleReader"];
        let table = rva(reader, "tableRva")?;
        let calls = reader["calls"]
            .as_array()
            .ok_or("Missing cache reader dispatch sites")?;
        for edge in calls {
            let call = rva(edge, "callRva")?;
            let offset = rva(edge, "slotOffset")?;
            let target = rva(edge, "targetRva")?;
            if !pe.at(call).is_some_and(|ins| {
                ins.mnemonic() == Mnemonic::Call
                    && ins.op0_kind() == OpKind::Memory
                    && ins.memory_base() == Register::R10
                    && ins.memory_index() == Register::None
                    && ins.memory_displacement64() == offset as u64
            }) || !pe.base.checked_add(target).is_some_and(|address| {
                table
                    .checked_add(offset)
                    .is_some_and(|slot| pe.bytes(slot, 8) == Some(address.to_le_bytes().as_slice()))
            }) {
                return Err("Invalid cache reader dispatch target".into());
            }
        }

        for object in [&reader["returnedObject"], &reader["storageDispatch"]] {
            let table = rva(object, "tableRva")?;
            let targets = object["targets"]
                .as_array()
                .ok_or("Missing returned cache object targets")?;
            for entry in targets {
                let offset = rva(entry, "slotOffset")?;
                let target = rva(entry, "targetRva")?;
                let address = pe
                    .base
                    .checked_add(target)
                    .ok_or("Invalid cache object target")?;
                let slot = table
                    .checked_add(offset)
                    .ok_or("Invalid cache object slot")?;
                if pe.bytes(slot, 8) != Some(address.to_le_bytes().as_slice()) {
                    return Err("Invalid returned cache object target".into());
                }
                let calls = entry["callRvas"]
                    .as_array()
                    .ok_or("Missing returned cache object calls")?;
                if !calls.iter().all(|call| {
                    call.as_u64()
                        .and_then(|call| pe.at(call as usize))
                        .is_some_and(|ins| {
                            ins.mnemonic() == Mnemonic::Call
                                && ins.op0_kind() == OpKind::Memory
                                && ins.memory_base() == Register::RAX
                                && ins.memory_index() == Register::None
                                && ins.memory_displacement64() == offset as u64
                        })
                }) {
                    return Err("Invalid returned cache object dispatch".into());
                }
            }
        }

        let writes = &reader["storageDispatch"]["writes"];
        let header = &writes["archiveHeader"];
        let edges = header["edges"]
            .as_array()
            .ok_or("Missing cache archive write edges")?;
        for edge in edges {
            let call = rva(edge, "callRva")?;
            let target = rva(edge, "targetRva")?;
            if !pe.at(call).is_some_and(|ins| {
                ins.is_call_near() && ins.near_branch_target() as usize == target
            }) {
                return Err("Invalid cache archive write edge".into());
            }
        }
        let call = rva(&header["import"], "callRva")?;
        let iat = rva(&header["import"], "iatRva")?;
        if !pe.at(call).is_some_and(|ins| {
            ins.mnemonic() == Mnemonic::Call
                && ins.is_ip_rel_memory_operand()
                && ins.ip_rel_memory_address() as usize == iat
        }) {
            return Err("Invalid cache archive WriteFile import evidence".into());
        }
        let payload = &writes["payload"];
        let descriptor = rva(payload, "jobDescriptorRva")?;
        let callback = rva(payload, "compressionEntryRva")?;
        let load = rva(payload, "jobDescriptorLoadRva")?;
        let data_matches = pe.base.checked_add(callback).is_some_and(|address| {
            pe.bytes(descriptor + 16, 8) == Some(address.to_le_bytes().as_slice())
        });
        if !data_matches
            || !pe.at(load).is_some_and(|ins| {
                ins.mnemonic() == Mnemonic::Lea
                    && ins.is_ip_rel_memory_operand()
                    && ins.ip_rel_memory_address() as usize == descriptor
            })
        {
            return Err("Invalid cache compression job evidence".into());
        }

        let queue = &handlers["queued"];
        let callback = &queue["completionCallback"];
        let registration_slot = rva(callback, "registrationTableRva")?
            .checked_add(rva(callback, "registrationSlotOffset")?)
            .ok_or("Invalid completion registration slot")?;
        let registration = rva(callback, "registrationRva")?;
        if !pe.base.checked_add(registration).is_some_and(|address| {
            pe.bytes(registration_slot, 8) == Some(address.to_le_bytes().as_slice())
        }) {
            return Err("Invalid cache completion registration target".into());
        }
        let call = rva(callback, "callRva")?;
        let load = rva(callback, "callbackLoadRva")?;
        let offset = rva(callback, "callbackFieldOffset")?;
        if !pe.at(call).is_some_and(|ins| {
            ins.mnemonic() == Mnemonic::Call
                && ins.op0_kind() == OpKind::Register
                && ins.op0_register() == Register::R10
        }) || !pe.at(load).is_some_and(|ins| {
            ins.mnemonic() == Mnemonic::Mov
                && ins.op0_register() == Register::R10
                && ins.op1_kind() == OpKind::Memory
                && ins.memory_base() == Register::RBX
                && ins.memory_displacement64() == offset as u64
        }) {
            return Err("Invalid cache completion callback evidence".into());
        }
        let call = rva(queue, "enqueueCallRva")?;
        let target = rva(queue, "enqueueTargetRva")?;
        if !pe
            .at(call)
            .is_some_and(|ins| ins.is_call_near() && ins.near_branch_target() as usize == target)
        {
            return Err("Invalid cache enqueue edge".into());
        }
        let consumer = rva(queue, "consumerTargetRva")?;
        let queue_offset = rva(queue, "managerQueueOffset")?;
        let calls = queue["consumerCalls"]
            .as_array()
            .ok_or("Missing cache queue consumer sites")?;
        for site in calls {
            let field = rva(site, "queueAddressRva")?;
            let call = rva(site, "callRva")?;
            if !pe.at(field).is_some_and(|ins| {
                ins.mnemonic() == Mnemonic::Lea
                    && ins.memory_displacement64() == queue_offset as u64
            }) || !pe.at(call).is_some_and(|ins| {
                ins.is_call_near() && ins.near_branch_target() as usize == consumer
            }) {
                return Err("Invalid cache queue consumer evidence".into());
            }
        }
    }

    let decoder_helpers: Set<_> = report["encodedRoutes"]["decoderRvas"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .map(|v| v as usize)
        .collect();
    for (id, row) in constructors {
        let address = rva(row, "rva")?;
        if !pe.at(address).is_some_and(|ins| {
            ins.is_call_near() && decoder_helpers.contains(&(ins.near_branch_target() as usize))
        }) {
            return Err(format!("Constructor does not call a decoder at {id}").into());
        }
    }
    Ok(json!({
        "status":"recorded-sites-verified","scope":"executable and observation hashes; recorded native instruction sites",
        "checkedTransportSites":transports.len(),"checkedEdgeSites":edges.len(),
        "checkedConstructorSites":constructors.len(),"coverageCertification":"incomplete"
    }))
}

pub(super) fn check_lua_inputs(executable: &Path, report: &Value) -> Result<Value> {
    let inputs = &report["requestLedger"]["inputs"];
    let cache_dir = executable
        .parent()
        .ok_or("Missing executable directory")?
        .join("Cache.Windows");
    let mut checked = Vec::new();
    for (name, pin) in [
        ("B.Font.toc", "luaTocSha256"),
        ("B.Font.cache", "luaCacheSha256"),
    ] {
        if let Some(expected) = inputs[pin].as_str() {
            let path = cache_dir.join(name);
            if sha(&fs::read(path)?) != expected {
                return Err(format!("Lua cache input differs from ledger: {name}").into());
            }
            checked.push(name);
        }
    }
    Ok(json!(checked))
}
