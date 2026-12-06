use super::*;
use iced_x86::FlowControl;

fn rip_lea(ins: &Instruction, dest: Register) -> Option<usize> {
    (ins.mnemonic() == Mnemonic::Lea
        && ins.op0_register() == dest
        && ins.is_ip_rel_memory_operand())
    .then(|| ins.ip_rel_memory_address() as usize)
}

fn field_move(
    ins: &Instruction,
    kind: OpKind,
    value: Register,
    base: Register,
    offset: u64,
) -> bool {
    if ins.mnemonic() != Mnemonic::Mov
        || ins.memory_base() != base
        || ins.memory_index() != Register::None
        || ins.memory_displacement64() != offset
    {
        return false;
    }
    match kind {
        OpKind::Memory => ins.op0_kind() == OpKind::Memory && ins.op1_register() == value,
        OpKind::Register => ins.op1_kind() == OpKind::Memory && ins.op0_register() == value,
        _ => false,
    }
}

pub(super) fn analyze(pe: &Pe, native: &Value, thread_import: &Value) -> Vec<Value> {
    use Register::{RAX, RCX, RDX};
    let mut result = Vec::new();
    for row in native["codeAddressReferences"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let Some(site) = row["siteRva"].as_u64().map(|n| n as usize) else {
            continue;
        };
        let Some((start, end)) = pe.owner(site) else {
            continue;
        };
        let code: Vec<_> = pe.decode(start, end).collect();
        let Some(index) = code.iter().position(|ins| ins.ip() as usize == site) else {
            continue;
        };
        let Some(destination) = rip_lea(&code[index], RAX) else {
            continue;
        };
        let Some(store) = code
            .get(index + 1)
            .filter(|i| field_move(i, OpKind::Memory, RAX, RCX, 8))
        else {
            continue;
        };
        let Some(registration) = code
            .iter()
            .skip(index + 2)
            .take(8)
            .find(|ins| ins.flow_control() != FlowControl::Next)
            .filter(|i| i.is_call_near())
        else {
            continue;
        };
        // Require the three-instruction adapter which reads the same callback slot
        // and tail-dispatches with the context pointer stored in the object.
        let mut info = InstructionInfoFactory::new();
        let mut adapter = None;
        for ins in code[..index].iter().rev().take(24) {
            if ins.flow_control() != FlowControl::Next {
                break;
            }
            let writes_rdx = info.info(ins).used_registers().iter().any(|r| {
                r.register().full_register() == RDX
                    && matches!(
                        r.access(),
                        OpAccess::Write
                            | OpAccess::ReadWrite
                            | OpAccess::CondWrite
                            | OpAccess::ReadCondWrite
                    )
            });
            if writes_rdx {
                adapter = rip_lea(ins, RDX).map(|address| (ins.ip(), address));
                break;
            }
        }
        let Some((adapter_reference, adapter)) = adapter else {
            continue;
        };
        let thunk: Vec<_> = pe.decode(adapter, adapter + 10).take(3).collect();
        let [load, context, jump] = thunk.as_slice() else {
            continue;
        };
        if !field_move(load, OpKind::Register, RAX, RCX, 8)
            || !field_move(context, OpKind::Register, RCX, RCX, 0)
            || jump.mnemonic() != Mnemonic::Jmp
            || jump.op0_kind() != OpKind::Register
            || jump.op0_register() != RAX
        {
            continue;
        }
        // Correlate the registration routine with a direct call to a function
        // that calls the CreateThread import. Keep the candidate chain distinct
        // from verified object identity or thread reachability.
        let registration_target = registration.near_branch_target() as usize;
        let thread_sites: Set<_> = thread_import["directSites"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["functionRva"].as_u64())
            .collect();
        let thread_calls: Vec<_> = pe
            .functions
            .iter()
            .filter(|(&start, _)| pe.primary(start) == registration_target)
            .flat_map(|(&start, &(end, _))| pe.decode(start, end))
            .filter(|ins| ins.is_call_near() && thread_sites.contains(&ins.near_branch_target()))
            .map(|ins| json!({"siteRva":ins.ip(),"calleeRva":ins.near_branch_target()}))
            .collect();
        result.push(json!({
            "status":"dispatch-candidate","workerRva":destination,"workerReferenceRva":site,
            "callbackStoreRva":store.ip(),"callbackFieldOffset":8,
            "adapterReferenceRva":adapter_reference,"adapterRva":adapter,"indirectJumpRva":jump.ip(),
            "registrationCallRva":registration.ip(),"registrationTargetRva":registration_target,
            "threadCreationWrapperCalls":thread_calls,
            "open":"Prove object and argument identity across the registration and thread wrappers."
        }));
    }
    result
}

pub(super) fn curl_configuration_candidates(pe: &Pe, boundary: usize) -> Value {
    use Register::{EDX, RDX};
    // Public libcurl option numbers. Require a URL and a method-selecting option
    // reaching the same callee in the validated HTTP boundary.
    const OPTIONS: &[(u64, &str)] = &[
        (10002, "CURLOPT_URL"),
        (10015, "CURLOPT_POSTFIELDS"),
        (10036, "CURLOPT_CUSTOMREQUEST"),
        (44, "CURLOPT_NOBODY"),
        (46, "CURLOPT_UPLOAD"),
        (47, "CURLOPT_POST"),
        (80, "CURLOPT_HTTPGET"),
    ];
    let mut groups = Map::<usize, Vec<Value>>::new();
    let mut info = InstructionInfoFactory::new();
    for (&start, &(end, _)) in &pe.functions {
        if pe.primary(start) != boundary {
            continue;
        }
        let mut option = None;
        for ins in pe.decode(start, end) {
            if ins.is_call_near() {
                if let Some((number, write)) = option {
                    if let Some((_, name)) = OPTIONS.iter().find(|(value, _)| *value == number) {
                        groups.entry(ins.near_branch_target() as usize).or_default().push(json!({
                            "option":name, "optionNumber":number,"optionWriteRva":write,"callRva":ins.ip()
                        }));
                    }
                }
                option = None;
                continue;
            }
            if ins.flow_control() != FlowControl::Next {
                option = None;
                continue;
            }
            let writes = info.info(&ins).used_registers().iter().any(|r| {
                r.register().full_register() == RDX
                    && matches!(
                        r.access(),
                        OpAccess::Write
                            | OpAccess::ReadWrite
                            | OpAccess::CondWrite
                            | OpAccess::ReadCondWrite
                    )
            });
            if writes {
                option = if ins.mnemonic() == Mnemonic::Mov && ins.op0_register() == EDX {
                    immediate(&ins, 1).map(|value| (value, ins.ip()))
                } else {
                    None
                };
            }
        }
    }
    let candidates: Vec<_> = groups.into_iter().filter(|(_, calls)|
        calls.iter().any(|row| row["optionNumber"] == 10002) &&
        calls.iter().any(|row| row["optionNumber"] != 10002))
        .map(|(callee,calls)| json!({"status":"libcurl-option-pattern","calleeRva":callee,"calls":calls}))
        .collect();
    json!(candidates)
}

pub(super) fn producer_candidates(
    pe: &Pe,
    native: &Value,
    incoming: &Map<usize, Vec<usize>>,
) -> Vec<Value> {
    use Register::{RAX, RCX, RDX};
    let mut literals = Map::<usize, Set<&str>>::new();
    if let Some(paths) = native["encodedRoutes"]["paths"].as_object() {
        for (path, records) in paths {
            for row in records.as_array().into_iter().flatten() {
                if let Some(function) = row["functionRva"].as_u64() {
                    literals
                        .entry(pe.primary(function as usize))
                        .or_default()
                        .insert(path);
                }
            }
        }
    }
    let mut candidates = Vec::new();
    for dispatch in native["callbackDispatchCandidates"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let Some(reference) = dispatch["workerReferenceRva"].as_u64() else {
            continue;
        };
        let Some((init, _)) = pe.owner(reference as usize) else {
            continue;
        };
        let init = pe.primary(init);
        for &site in incoming.get(&init).into_iter().flatten() {
            let Some(call) = pe
                .at(site)
                .filter(|i| i.is_call_near() && i.near_branch_target() as usize == init)
            else {
                continue;
            };
            let (start, end) = pe.owner(site).unwrap();
            let bridge = pe.primary(start);
            let mut manager_arg = false;
            let mut manager_return_live = true;
            let mut request_arg = false;
            let mut info = InstructionInfoFactory::new();
            for ins in pe.decode(call.next_ip() as usize, end).take(16) {
                if ins.is_call_near() {
                    if manager_arg && request_arg {
                        let producers: Vec<_> = incoming
                            .get(&bridge)
                            .into_iter()
                            .flatten()
                            .filter_map(|&site| {
                                let call = pe.at(site)?;
                                if !call.is_call_near()
                                    || call.near_branch_target() as usize != bridge
                                {
                                    return None;
                                }
                                let producer = pe.primary(pe.owner(site)?.0);
                                Some(json!({
                                    "callRva":site,"producerRva":producer,
                                    "encodedPathsInProducer":literals.get(&producer)
                                }))
                            })
                            .collect();
                        candidates.push(json!({
                            "status":"manager-forwarding-candidate","initializerRva":init,
                            "initializerCallRva":site,"bridgeRva":bridge,"forwardCallRva":ins.ip(),
                            "forwardTargetRva":ins.near_branch_target(),"directProducers":producers
                        }));
                    }
                    break;
                }
                if ins.flow_control() != FlowControl::Next {
                    break;
                }
                for written in info.info(&ins).used_registers().iter().filter(|r| {
                    matches!(
                        r.access(),
                        OpAccess::Write
                            | OpAccess::ReadWrite
                            | OpAccess::CondWrite
                            | OpAccess::ReadCondWrite
                    )
                }) {
                    match written.register().full_register() {
                        RCX => {
                            manager_arg = ins.mnemonic() == Mnemonic::Mov
                                && ins.op0_register() == RCX
                                && ins.op1_register() == RAX
                                && manager_return_live
                        }
                        RDX => {
                            request_arg = ins.mnemonic() == Mnemonic::Mov
                                && ins.op0_register() == RDX
                                && ins.op1_kind() == OpKind::Register
                        }
                        RAX => manager_return_live = false,
                        _ => {}
                    }
                }
            }
        }
    }
    candidates
}

pub(super) fn reviewed_cache_fetch_dispatch(native: &Value) -> Value {
    // The reviewed object, thread context and array layout must be re-established
    // for other builds. A matching indirect-call opcode alone is insufficient.
    if native["executableSha256"] != super::method_trace::REVIEWED_EXE {
        return json!({"status":"unreviewed-build"});
    }
    let installed = native["virtualTableInstallations"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|row| row["storeRva"] == 0xe2e39au64 && row["targetRva"] == 0x131e0f0u64);
    if !installed {
        return json!({"status":"missing-table-installation"});
    }
    let storage_writes = json!({
        "archiveHeader":{
            "state":"local-file-write",
            "edges":[
                {"callRva":0x7c564eu64,"targetRva":0x16fe000u64},
                {"callRva":0x16fe497u64,"targetRva":0x16a0060u64},
                {"callRva":0x16a020bu64,"targetRva":0x189eed0u64},
                {"callRva":0x189ef13u64,"targetRva":0x15fc160u64}
            ],
            "import":{"name":"WriteFile","callRva":0x15fc19du64,"iatRva":0x1ff5580u64}
        },
        "payload":{
            "state":"compression-identified-writer-unresolved",
            "jobName":"CompressWriteOpJob",
            "jobDescriptorRva":0x270a7e8u64,
            "jobDescriptorLoadRva":0x111d724u64,
            "jobDispatchCallRva":0x8f4133u64,
            "compressionEntryRva":0x18fe530u64,
            "compressionCallRva":0x18fe588u64,
            "compressionTargetRva":0x17626b0u64
        }
    });
    let storage_dispatch = json!({
        "entryRva":0x5d11d0u64,"tableRva":0x201a5a0u64,
        "storageConstructorRva":0xeddf0u64,"tableStoreRva":0xede22u64,
        "factoryRva":0x72bb50u64,"readerStorageStoreRva":0x1162e3u64,
        "targets":[
            {"slotOffset":0xd8,"targetRva":0x15ce940u64,"role":"capacity-check","callRvas":[0x5d137bu64,0x5d13b6u64,0x5d13ebu64]},
            {"slotOffset":0xb0,"targetRva":0x7c5500u64,"role":"queue-completed-entry","callRvas":[0x5d1405u64]},
            {"slotOffset":0xb8,"targetRva":0x174870u64,"role":"retire-cache-results","callRvas":[0x1068453u64]}
        ],
        "workerRva":0x9531b0u64,
        "knownLocalFileCalls":[0x17ed479u64,0x17ed6c4u64],
        "writes":storage_writes
    });
    json!({
        "status":"reviewed-conditional-edge",
        "workerRva":0x1001520u64,
        "callRva":0x10015f3u64,
        "targetRva":0x131e0f0u64,
        "tableRva":0x2012d80u64,
        "slotOffset":8,
        "condition":{"recordSelectorOffset":0x410,"selector":"nonzero"},
        "zeroSelector":{
            "tableRva":0x2012d70u64,
            "targetRva":0xe5b740u64,
            "directOperation":"local-file-read",
            "fileOpen":{"name":"CreateFileW","helperRva":0x6c8c20u64,"callRva":0x6c8cb3u64,"iatRva":0x1ff5308u64},
            "fileRead":{"name":"ReadFile","helperRva":0x100c900u64,"callRva":0x100c91eu64,"iatRva":0x1ff5568u64}
        },
        "fallbackChain":{
            "nextReceiverOffset":0x10,
            "slotOffset":8,
            "calls":[0xe5b8b4u64,0x131e146u64,0x131e4e7u64],
            "constructor":{"nextLoadRva":0xe2e30eu64,"localStoreRva":0xe2e322u64,"httpStoreRva":0xe2e368u64,"recordStride":0x420},
            "baseTables":[{"tableRva":0x2012d50u64,"targetRva":0xc693d0u64},{"tableRva":0x2012d60u64,"targetRva":0x4a0720u64}],
            "baseHandlerCoverage":"partial",
            "baseHandlers":{
                "bundleReader":{
                    "entryRva":0xc693d0u64,"dispatchRva":0x1803af0u64,
                    "receiverInitializerRva":0x1160b3u64,"receiverAccessorRva":0x5638e0u64,
                    "receiverGlobalRva":0x2890290u64,"tableRva":0x2012870u64,
                    "calls":[
                        {"callRva":0x1803b5cu64,"slotOffset":0x38,"targetRva":0x10c98a0u64},
                        {"callRva":0x1803b77u64,"slotOffset":0x18,"targetRva":0xca72b0u64}
                    ],
                    "returnedObject":{
                        "producerRva":0xca72b0u64,"tableRva":0x20127b8u64,
                        "objectTableStoreRva":0x1638d92u64,"resultRva":0xca740au64,
                        "targets":[
                            {"slotOffset":0x40,"targetRva":0x5b4290u64,"callRvas":[0x1803bbfu64,0x1803c4eu64,0x1803ce0u64]},
                            {"slotOffset":0x88,"targetRva":0x155e290u64,"callRvas":[0x1803bb3u64,0x1803c42u64,0x1803cd4u64]},
                            {"slotOffset":0x90,"targetRva":0x53e180u64,"callRvas":[0x1803b91u64,0x1803c20u64,0x1803cafu64]},
                            {"slotOffset":0x98,"targetRva":0xbf4f10u64,"callRvas":[0x1803b9cu64,0x1803c2bu64,0x1803cbau64]}
                        ],
                        "releaseContinuationRva":0x5d11d0u64
                    },
                    "storageDispatch": storage_dispatch,
                    "downstreamCoverage":"partial"
                },
                "queued":{
                    "entryRva":0x4a0720u64,"managerQueueOffset":0xd0,
                    "enqueueCallRva":0x4a0785u64,"enqueueTargetRva":0xffcf0u64,
                    "itemStoreRva":0xffda4u64,"consumerCoverage":"partial",
                    "consumerCalls":[
                        {"queueAddressRva":0xbcfebu64,"counterStoreRva":0xbd047u64,"callRva":0xbd07au64},
                        {"queueAddressRva":0x2ab020u64,"counterStoreRva":0x2ab099u64,"callRva":0x2ab122u64}
                    ],
                    "consumerTargetRva":0x1803af0u64,
                    "completionCallback":{
                        "callRva":0xbd0efu64,"callbackLoadRva":0xbd085u64,
                        "callbackFieldOffset":0xc8,"contextFieldOffset":0xd0,
                        "registrationRva":0x1103940u64,"callbackStoreRva":0x1103a30u64,
                        "contextStoreRva":0x1103a3fu64,
                        "registrationTableRva":0x2012d90u64,"registrationSlotOffset":0x88,
                        "targetState":"caller-supplied"
                    }
                }
            }
        },
        "evidence":{
            "arrayFieldAddressRva":0x55a1c5u64,
            "arrayElementLoadRva":0x55a4b0u64,
            "constructorCallRva":0x55a4c6u64,
            "receiverStoreRva":0xe2e3c5u64,
            "contextManagerStoreRva":0x55a5b8u64,
            "contextCallbackStoreRva":0x55a5cau64,
            "contextIndexStoreRva":0x55a5d4u64,
            "workerStartRva":0x55a5e2u64,
            "threadEntryRegistrationRva":0xd0ca25u64,
            "threadEntryTailJumpRva":0xe62310u64,
            "workerArrayIndexRva":0x1001550u64,
            "workerReceiverLoadRva":0x10015edu64
        }
    })
}

pub(super) fn reviewed_winhttp_cache_flow(pe: &Pe, native: &Value) -> Value {
    if native["executableSha256"] != super::method_trace::REVIEWED_EXE {
        return json!({"status":"unreviewed-build"});
    }

    let configuration_imports = scan_imports(pe, false, &["WinHttpCrackUrl", "WinHttpConnect"]);
    let transport_imports = &native["transportImports"];
    let imports = [
        ("WinHttpCrackUrl", &configuration_imports, 0x1750990),
        ("WinHttpConnect", &configuration_imports, 0x202b66),
        ("WinHttpOpenRequest", transport_imports, 0x49ff09),
        ("WinHttpSendRequest", transport_imports, 0x11b62d5),
    ];
    let unique_sites = imports.iter().all(|&(name, inventory, site)| {
        inventory[name]["directSites"]
            .as_array()
            .is_some_and(|rows| rows.len() == 1 && rows[0]["siteRva"] == site)
    });
    let call_edges = [
        (0x11a35a5, 0x18f0d20),
        (0x144a020, 0x4446b0),
        (0x131e21b, 0x60f670),
        (0x131e339, 0x14739c0),
        (0x14739ed, 0x202a40),
        (0x131e36b, 0x115bba0),
        (0x115bbdd, 0x11dc380),
        (0x115bbf8, 0x3f38c0),
    ];
    let calls_match = call_edges.iter().all(|&(site, target)| {
        pe.at(site)
            .is_some_and(|ins| ins.is_call_near() && ins.near_branch_target() as usize == target)
    });
    let field_evidence = [
        (0x17509dd, &b"\x48\x8d\x4b\x10"[..]),
        (0x1750ab6, &b"\x48\x8d\x8b\x10\x03\x00\x00"[..]),
        (0x1750b39, &b"\x66\x89\x83\x14\x04\x00\x00"[..]),
        (0x131e1a8, &b"\x80\xb8\x19\x04\x00\x00\x00"[..]),
        (0x131e2f0, &b"\x41\x0f\xb7\x91\x14\x04\x00\x00"[..]),
        (0x131e31e, &b"\x49\x83\xc1\x10"[..]),
        (0x131e341, &b"\x48\x89\x46\x38"[..]),
        (0x11a36a8, &b"\x49\x8b\x16"[..]),
    ];
    let fields_match = field_evidence
        .iter()
        .all(|&(site, bytes)| pe.at(site).is_some() && pe.bytes(site, bytes.len()) == Some(bytes));
    let host_choices = [
        (0x18f0d65, 0x2009db8, "https://content.warframe.com"),
        (0x18f0d90, 0x2013020, "https://content-test.warframe.com"),
        (0x18f0dbb, 0x2013048, "https://content-dev.warframe.com"),
    ];
    let names_match = host_choices.iter().all(|&(site, address, name)| {
        pe.c_string(address) == Some(name)
            && pe.at(site).is_some_and(|ins| {
                ins.mnemonic() == Mnemonic::Lea && ins.ip_rel_memory_address() == address as u64
            })
    });
    if !unique_sites
        || !calls_match
        || !fields_match
        || !names_match
        || pe.c_string(0x2012e78) != Some("/origin/%08X")
        || native["cacheFetchDispatch"]["status"] != "reviewed-conditional-edge"
        || transport_imports["WinHttpOpenRequest"]["directSites"][0]["literalVerbArgument"] != "GET"
    {
        return json!({"status":"reviewed-evidence-unavailable"});
    }

    json!({
        "status":"recorded-cache-request-flow",
        "scope":"reviewed cache receiver path to the recorded WinHTTP import sites",
        "classification":"asset-cache",
        "method":"GET",
        "source":{
            "selectionRva":0x11a3560,
            "configuredListRva":0x2890338,
            "modeSelectorRva":0x18f0d20,
            "modeSelectedUrls":host_choices.iter().map(|(site, address, url)|
                json!({"referenceRva":site,"stringRva":address,"url":url})).collect::<Vec<_>>(),
            "modeSelectionCondition":"runtime selection may override the supplied list",
            "effectiveUrlState":"depends-on-cache-source-configuration"
        },
        "urlRecord":{"parserRva":0x17508c0,"stride":0x420,"hostOffset":0x10,
            "portOffset":0x414,"basePathOffset":0x310,"schemeSelectorOffset":0x410},
        "path":{"optionalOriginFormat":"/origin/%08X","recordFlagOffset":0x419,
            "assetPathBuilderRva":0x60f670,"assetValuesState":"not-enumerated"},
        "imports":imports.iter().map(|(name, inventory, site)|
            json!({"name":name,"siteRva":site,"iatRva":inventory[name]["iatRva"]})).collect::<Vec<_>>(),
        "callEdges":call_edges.iter().map(|(site, target)|
            json!({"siteRva":site,"targetRva":target})).collect::<Vec<_>>(),
        "fieldInstructionRvas":field_evidence.iter().map(|(site, _)| site).collect::<Vec<_>>(),
        "unresolved":["active source configuration", "asset key domains", "other indirect transport reachability"]
    })
}

pub(super) fn reviewed_gameplay_submission(pe: &Pe, native: &Value) -> Value {
    if native["executableSha256"] != super::method_trace::REVIEWED_EXE {
        return json!({"status":"unreviewed-build"});
    }
    let edges = [
        (0x178c19a, 0x22d2c0),
        (0x22d771, 0xef5ab0),
        (0xef5d4d, 0x1dd1460),
        (0x1dd159f, 0x1dd5b00),
    ];
    let validated = edges.iter().all(|&(site, target)| {
        pe.at(site)
            .is_some_and(|ins| ins.is_call_near() && ins.near_branch_target() as usize == target)
    });
    let diagnostic = b"easy handle already used in multi handle\0";
    if !validated
        || native["boundaryRva"] != 0x22d2c0u64
        || pe.bytes(0x24a2548, diagnostic.len()) != Some(diagnostic)
    {
        return json!({"status":"reviewed-transfer-evidence-missing"});
    }
    json!({
        "status":"recorded-gameplay-submission",
        "transport":"embedded-libcurl",
        "setupRva":0x22d2c0u64,
        "performEntryRva":0x1dd1460u64,
        "multiPerformRva":0x1dd5b00u64,
        "evidence":[
            {"siteRva":edges[0].0,"targetRva":edges[0].1},
            {"siteRva":edges[1].0,"targetRva":edges[1].1},
            {"siteRva":edges[2].0,"targetRva":edges[2].1},
            {"siteRva":edges[3].0,"targetRva":edges[3].1}
        ]
    })
}
