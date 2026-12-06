use super::*;
use iced_x86::FlowControl;

pub(super) const REVIEWED_EXE: &str =
    "da606ad07156e6b921250b49d0fee7ebcf834571410647c805fc9aaed176c19c";
const REVIEWED_BRIDGE: u64 = 0x1688580;

// Verified for the reviewed request path: the fifth bridge argument is copied
// to the worker request flags. A caller passes it at [rsp+0x20].
fn literal_flags(pe: &Pe, call: usize, branch_entries: &Set<usize>) -> Option<(u32, u64)> {
    let (start, _) = pe.owner(call)?;
    let instructions: Vec<_> = pe.decode(start, call).collect();
    for ins in instructions.iter().rev().take(32) {
        if ins.flow_control() != FlowControl::Next
            || branch_entries.contains(&(ins.next_ip() as usize))
        {
            break;
        }
        if ins.op_count() == 0
            || ins.op0_kind() != OpKind::Memory
            || ins.memory_base() != Register::RSP
            || ins.memory_index() != Register::None
        {
            continue;
        }
        let offset = ins.memory_displacement64();
        let size = ins.memory_size().size() as u64;
        if offset < 0x24 && offset.saturating_add(size) > 0x20 {
            // Partial or computed stores leave the complete flag word unresolved.
            if ins.mnemonic() == Mnemonic::Mov && offset == 0x20 && size >= 4 {
                return Some((immediate(ins, 1)? as u32, ins.ip()));
            }
            return None;
        }
    }
    None
}

fn method_options(flags: Option<u32>) -> &'static [&'static str] {
    if flags.is_some_and(|bits| bits & 4 != 0) {
        &["POST"]
    } else {
        &["GET", "POST"]
    }
}

fn pathname_evidence(native: &Value, site: usize, path: &str, needs_alias_proof: bool) -> Value {
    let sealed = native["encodedRoutes"]["paths"][path]
        .as_array()
        .into_iter()
        .flatten()
        .any(|row| {
            row["callRva"].as_u64() == Some(site as u64)
                && matches!(row["routeTerminator"].as_str(), Some("?") | Some("#"))
        });
    let mut blockers = Vec::new();
    if needs_alias_proof {
        blockers.push("reference-count-write-alias");
    }
    if !sealed {
        blockers.push("path-boundary-unproven");
    }
    json!({"decoderCallRva":site,"relativePath":path,"blockers":blockers,
        "delimiterAtDecoder":sealed,"scope":"decoded relative path at queue argument"})
}
fn binding_pathname_evidence(native: &Value, binding: &constructor_flow::RouteBinding) -> Value {
    let first = *binding.decoders.first().unwrap();
    let mut evidence = pathname_evidence(native, first, &binding.path, !binding.callback_writes.is_empty());
    if binding.decoders.len() > 1 {
        evidence["decoderCallRvas"] = json!(binding.decoders);
        if evidence["delimiterAtDecoder"] == true && binding.decoders.iter().any(|&site| {
            pathname_evidence(native, site, &binding.path, false)["delimiterAtDecoder"] != true
        }) {
            evidence["delimiterAtDecoder"] = json!(false);
            evidence["blockers"].as_array_mut().unwrap().push(json!("path-boundary-unproven"));
        }
    }
    if !binding.virtual_url_calls.is_empty() {
        evidence["blockers"].as_array_mut().unwrap().push(json!("virtual-url-writer-runtime-target"));
    }
    if !binding.receiver_field_writes.is_empty() {
        evidence["blockers"].as_array_mut().unwrap().push(json!("receiver-field-write-alias"));
    }
    if !binding.temporary_writes.is_empty() {
        evidence["blockers"].as_array_mut().unwrap().push(json!("temporary-buffer-write-alias"));
    }
    evidence
}

pub(super) fn analyze(pe: &Pe, native: &Value) -> Value {
    // The branch interpretation is reviewed on this binary. Future builds
    // must re-establish field propagation and the method rule before reuse.
    if native["executableSha256"] != REVIEWED_EXE {
        return json!({"status":"method-rule-unverified-for-build"});
    }
    let Some(bridge) = native["requestProducerCandidates"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["bridgeRva"] == REVIEWED_BRIDGE && row["forwardTargetRva"] == 0xf9f0b0u64)
    else {
        return json!({"status":"reviewed-bridge-unavailable"});
    };
    // Gate on instruction boundaries at all direct branches into the window,
    // including other unwind fragments of the same producer.
    let producer_owners: Set<_> = bridge["directProducers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["producerRva"].as_u64())
        .map(|r| r as usize)
        .collect();
    let mut branch_entries = Set::new();
    for (&start, &(end, _)) in &pe.functions {
        if !producer_owners.contains(&pe.primary(start)) {
            continue;
        }
        branch_entries.insert(start);
        for ins in pe.decode(start, end) {
            if matches!(
                ins.flow_control(),
                FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch
            ) {
                branch_entries.insert(ins.near_branch_target() as usize);
            }
        }
    }
    let mut grouped = Map::<usize, Set<usize>>::new();
    for row in bridge["directProducers"].as_array().into_iter().flatten() {
        if let (Some(function), Some(site)) = (row["producerRva"].as_u64(), row["callRva"].as_u64())
        {
            grouped
                .entry(function as usize)
                .or_default()
                .insert(site as usize);
        }
    }
    let mut fragments = Map::<usize, Vec<(usize, usize)>>::new();
    for (&start, &(end, _)) in &pe.functions {
        let owner = pe.primary(start);
        if grouped.contains_key(&owner) {
            fragments.entry(owner).or_default().push((start, end));
        }
    }
    let mut decoded = Map::new();
    for (path, records) in native["encodedRoutes"]["paths"]
        .as_object()
        .into_iter()
        .flatten()
    {
        for row in records.as_array().into_iter().flatten() {
            if let Some(site) = row["callRva"].as_u64() {
                decoded.insert(site as usize, path.clone());
            }
        }
    }
    for (path, records) in native["encodedRoutes"]["controlFlowRecovery"]["pathCandidates"]
        .as_object()
        .into_iter()
        .flatten()
    {
        for site in records
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
        {
            decoded.insert(site as usize, path.clone());
        }
    }
    let mut bindings = Map::new();
    let mut candidate_bindings = Map::new();
    for (entry, sites) in grouped {
        if let Some(spans) = fragments.get(&entry) {
            bindings.extend(constructor_flow::queued_routes(
                pe, entry, spans, &sites, &decoded, false, Register::RCX,
            ));
            candidate_bindings.extend(constructor_flow::queued_routes(
                pe, entry, spans, &sites, &decoded, true, Register::RCX,
            ));
        }
    }
    candidate_bindings.retain(|site, _| !bindings.contains_key(site));
    let mut paired = 0usize;
    let mut unresolved_pairs = Vec::new();
    let mut resolved = 0usize;
    let mut flags_resolved = 0usize;
    let mut calls = Vec::new();
    for producer in bridge["directProducers"].as_array().into_iter().flatten() {
        let Some(call) = producer["callRva"].as_u64() else {
            continue;
        };
        let flags = literal_flags(pe, call as usize, &branch_entries).or_else(|| {
            let (long_body_branch, inline_body_branch, flags_store) = match call {
                0x15a8b0 => (0x15a7de, 0x15a7eb, 0x15a87b),
                0xe2bbc2 => (0xe2bb01, 0xe2bb0e, 0xe2bb8d),
                _ => return None,
            };
            // Both reviewed incoming branches clear EBX. Calls between
            // that join and the flag store preserve this nonvolatile register.
            (pe.bytes(long_body_branch, 5) == Some(b"\xbb\x00\x00\x00\x00")
                && pe.bytes(inline_body_branch, 2) == Some(b"\x33\xdb")
                && pe.bytes(flags_store, 4) == Some(b"\x89\x5c\x24\x20"))
                .then_some((0, flags_store as u64))
        });
        let methods = method_options(flags.map(|(value, _)| value));
        if flags.is_some() {
            flags_resolved += 1;
        }
        if methods.len() == 1 {
            resolved += 1;
        }
        let mut paths: Vec<_> = native["cbcRouteArguments"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["submitRva"] == call)
            .filter_map(|row| row["path"].as_str())
            .collect();
        let xor_binding = bindings.get(&(call as usize));
        let candidate_binding = candidate_bindings.get(&(call as usize));
        let binding_candidate = candidate_binding.map(|binding| {
                let writes: Vec<_> = binding.callback_writes.iter().map(|(write, loads)| {
                    json!({"writeRva":write,"pointerLoadRvas":loads})
                }).collect();
                json!({"decoderCallRva":binding.decoders.first(),"decoderCallRvas":binding.decoders,"path":binding.path,
                    "unresolvedCallbackWrites":writes,"temporaryBufferWriteRvas":binding.temporary_writes})
            });
        let (reference_count_candidate, virtual_writer_candidate, receiver_write_candidate) = match candidate_binding {
            Some(binding) if !binding.virtual_url_calls.is_empty() => {
                let mut candidate = binding_candidate.unwrap();
                candidate["virtualCallRvas"] = json!(binding.virtual_url_calls);
                candidate["candidateTargetRva"] = json!(constructor_flow::DOJO_URL_BUILDER);
                if !binding.receiver_field_writes.is_empty() {
                    candidate["receiverFieldWriteRvas"] = json!(binding.receiver_field_writes);
                }
                (None, Some(candidate), None)
            }
            Some(binding) if !binding.receiver_field_writes.is_empty() => {
                let mut candidate = binding_candidate.unwrap();
                candidate["receiverFieldWriteRvas"] = json!(binding.receiver_field_writes);
                (None, None, Some(candidate))
            }
            _ => (binding_candidate, None, None),
        };
        let pathname = xor_binding.or(candidate_binding)
            .map(|binding| binding_pathname_evidence(native, binding));
        if let Some(binding) = xor_binding {
            let path = &binding.path;
            if !paths.contains(&path.as_str()) {
                paths.push(path);
            }
        }
        if paths.len() == 1 && methods.len() == 1 {
            paired += 1;
        } else {
            unresolved_pairs.push(call);
        }
        let mut decoder_leads = Vec::new();
        if paths.is_empty() && candidate_binding.is_none() {
            if let Some(spans) = producer["producerRva"]
                .as_u64()
                .and_then(|entry| fragments.get(&(entry as usize)))
            {
                for &(start, end) in spans {
                    for instruction in pe.decode(start, end).filter(|ins| ins.ip() < call) {
                        let site = instruction.ip() as usize;
                        if instruction.is_call_near()
                            && instruction.near_branch_target() == 0x764a60
                        {
                            if let Some(path) = decoded.get(&site) {
                                decoder_leads.push((site, path.clone()));
                            }
                        }
                    }
                }
            }
        }
        let matching_slots = if decoder_leads.is_empty() {
            Map::new()
        } else {
            let entry = producer["producerRva"].as_u64().unwrap() as usize;
            constructor_flow::url_lead_diagnostics(
                pe,
                entry,
                &fragments[&entry],
                &decoder_leads.iter().cloned().collect(),
                call as usize,
            )
        };
        let decoder_leads: Vec<_> = decoder_leads
            .into_iter()
            .map(|(site, path)| {
                json!({"decoderCallRva":site,"path":path,
                "sameStackArgument":matching_slots.contains_key(&site),
                "bindingLossSites":matching_slots.get(&site)})
            })
            .collect();
        // The bridge receives URL in RCX and body in RDX. Its enqueue call
        // moves those values to RDX and R8 respectively.
        let helper_path = [
            (0x15a8b0, 0x15a822, 0x15a814, 0x15a899, 0x50),
            (0xe2bbc2, 0xe2bb79, 0xe2bb6c, 0xe2bbab, 0x48),
        ].into_iter().find_map(|(submit, builder, output, input, slot)| {
            if call != submit
                || !pe.at(builder).is_some_and(|ins| ins.is_call_near() && ins.near_branch_target() == 0xa979d0)
                || pe.bytes(output, 5) != Some(&[0x48, 0x8d, 0x54, 0x24, slot])
                || pe.bytes(input, 5) != Some(&[0x48, 0x8d, 0x4c, 0x24, slot])
                || ![0xa97ab5, 0xa97b5a].iter().all(|site| {
                    native["encodedRoutes"]["paths"]["trading.php"].as_array().into_iter().flatten()
                        .any(|row| row["callRva"] == *site && row["routeTerminator"] == "?")
                })
            {
                return None;
            }
            Some(json!({"path":"trading.php","builderCallRva":builder,"bridgeUrlLoadRva":input,
                "scope":"reviewed shared builder branches; complete URL and method unresolved"}))
        }).or_else(|| {
            let (path, decoder, copy, source_displacement) = match call {
                0x12bc1e9 => ("steamPacks.php", 0x12bc116, 0x12bc1c8, 0xa0),
                0x8a9243 => ("authorizeNewHwid.php", 0x8a91d4, 0x8a9225, 0x80),
                _ => return None,
            };
            if !calls_target(pe, decoder, 0x764a60)
                || !calls_target(pe, copy, 0x1424a40)
                || pe.bytes(copy - 0x2a, 4) != Some(&[0x48, 0x8d, 0x55, source_displacement])
                || pe.bytes(copy - 0xe, 4) != Some(&[0x80, 0x7d, source_displacement + 15, 0xff])
                || pe.bytes(copy - 5, 5) != Some(&[0x48, 0x0f, 0x44, 0x55, source_displacement])
                || pe.bytes(copy - 0x22, 5) != Some(b"\x48\x8d\x4c\x24\x38")
                || pe.bytes(call as usize - 5, 5) != Some(b"\x48\x8d\x4c\x24\x38")
            {
                return None;
            }
            let evidence = pathname_evidence(native, decoder, path, true);
            evidence["delimiterAtDecoder"].as_bool().filter(|known| *known)?;
            let service_tables = (call == 0x12bc1e9
                && calls_target(pe, 0x12bc0c6, 0x128bb70)
                && calls_target(pe, 0x12bc0d2, 0x3004f0)
                && pe.bytes(0x12bc0ce, 4) == Some(b"\x48\x8d\x4d\xa0")
                && pe.bytes(0x128bba1, 6) == Some(b"\x48\x05\x04\x01\x00\x00"))
                .then(|| cbc_routes::reviewed_service_base_tables(pe, 0x104)).flatten();
            Some(json!({"path":path,"decoderCallRva":decoder,"stringCopyCallRva":copy,
                "bridgeUrlLoadRva":call - 5,"stockServiceBaseTables":service_tables,
                "blockers":evidence["blockers"],
                "scope":"reviewed inline or heap string copied to the bridge URL argument"}))
        });
        let composed_paths = if call == 0x695505
            && [(0x6951ec, 0x2351e1c, "Weekly"), (0x69525c, 0x2351e38, "Archived")]
                .iter().all(|&(site, address, text)| {
                    pe.c_string(address) == Some(text) && pe.at(site).is_some_and(|ins| {
                        ins.mnemonic() == Mnemonic::Lea && ins.op0_register() == Register::RBX
                            && ins.is_ip_rel_memory_operand() && ins.ip_rel_memory_address() == address as u64
                    })
                })
            && [(0x6952c3, 0x764a60), (0x6952d9, 0x1176a90), (0x69530f, 0x764a60)]
                .iter().all(|&(site, destination)| pe.at(site).is_some_and(|ins| {
                    ins.is_call_near() && ins.near_branch_target() == destination
                }))
            && pe.bytes(0x695286, 4) == Some(b"\x48\x8d\x4d\xe0")
            && pe.bytes(0x6954ef, 4) == Some(b"\x48\x8d\x4d\xe0")
        {
            let service_tables = pe.at(0x69527e)
                .filter(|ins| ins.is_call_near() && ins.near_branch_target() == 0xf7a750)
                .filter(|_| pe.bytes(0xf7a781, 6) == Some(b"\x48\x05\x84\x00\x00\x00"))
                .filter(|_| pe.at(0x69528a).is_some_and(|ins| {
                    ins.is_call_near() && ins.near_branch_target() == 0x3004f0
                }))
                .and_then(|_| cbc_routes::reviewed_service_base_tables(pe, 0x84));
            let body = (pe.bytes(0x695346, 6) == Some(b"\x33\xd2\x48\x8d\x4d\x00")
                && pe.bytes(0x6954bd, 4) == Some(b"\x48\x8d\x4d\x00")
                && pe.bytes(0x6954e3, 7) == Some(b"\x48\x8d\x95\x30\x04\x00\x00")
                && calls_target(pe, 0x69534c, 0xad9840)
                && calls_target(pe, 0x6954c1, 0x42ff10)
                && reviewed_body_header(pe))
                .then(|| json!({"writerInitCallRva":0x69534c,"writerCallRva":0x6954c1,
                    "bodyArgumentRva":0x6954e3,"writerOutputOffset":0x430}));
            json!({
                "paths":["leaderboardWeekly.php","leaderboardArchived.php"],
                "prefixDecoderRva":0x6952c3, "variantAppendRva":0x6952d9,
                "suffixDecoderRva":0x69530f, "bridgeUrlLoadRva":0x6954ef,
                "serviceGetterCallRva": service_tables.as_ref().map(|_| 0x69527e),
                "stockServiceBaseTables":service_tables,
                "bodyWriter":body,
                "nativeMethodWhenBodyPreserved": (body.is_some() && reviewed_post_transport(pe))
                    .then(native_method_when_body_preserved),
                "scope":"reviewed branches of pinned producer; active service and live method unresolved"
            })
        } else {
            Value::Null
        };
        calls.push(json!({
            "decoderLeads":decoder_leads,"pathnameEvidence":pathname,"submitRva":call, "producerRva":producer["producerRva"],
            "requestFlags":flags.map(|(value, _)| value),"flagsWriteRva":flags.map(|(_, site)|site),
            "nativeMethodWhenBodyEmpty":(flags.is_some_and(|(value, _)| value & 4 == 0)).then_some("GET"),
            "nativeMethodWhenBodyNonempty":"POST",
            "possibleMethods":methods,"decodedQueuePaths":paths,"xorArgumentDecoderCallRva":xor_binding.and_then(|binding| binding.decoders.first()),"referenceCountPathCandidate":reference_count_candidate,
            "virtualUrlWriterCandidate":virtual_writer_candidate,
            "receiverWriteCandidate":receiver_write_candidate,
            "helperPathLead":helper_path,
            "composedPathLead":composed_paths,
            "methodState":if methods.len() == 1 { "post-configuration-on-send" } else { "payload-emptiness-unresolved" }
        }));
    }
    json!({
        "status":"reviewed-build","bridgeRva":REVIEWED_BRIDGE,"examined":calls.len(),
        "literalFlagsResolved":flags_resolved,"singleMethodOnSend":resolved,"calls":calls,
        "flowBoundXorPaths":bindings.len(),
        "additionalReferenceCountCandidates":calls.iter().filter(|row| row["referenceCountPathCandidate"].is_object()).count(),
        "virtualUrlWriterCandidates":calls.iter().filter(|row| row["virtualUrlWriterCandidate"].is_object()).count(),
        "receiverWriteCandidates":calls.iter().filter(|row| row["receiverWriteCandidate"].is_object()).count(),
        "reviewedDojoUrlWriter":constructor_flow::reviewed_dojo_url_writer(pe).then(|| json!({
            "registeredType":"JsonProcLevelHelper","factoryThunkRva":0x1bbd140,
            "constructorRva":0x207bc0,"vtableRva":0x22e0060,"virtualSlotOffset":0xf8,
            "targetRva":constructor_flow::DOJO_URL_BUILDER,
            "appendCallRvas":[0xebe5e5,0xebe61b,0xebe626],
            "scope":"observed append behavior of the registered implementation; receiver dispatch remains open"
        })),
        "pairedSites":paired,"unresolvedPairSites":unresolved_pairs,
        "reviewedMatchingServiceCallback":reviewed_matching_service_callback(pe),
        "ruleEvidence":{"forwardCallRva":0x16885cdu64,"flagsStoreRva":0xf9f1dbu64,
            "selectorStoreRva":0xf9f19du64,"workerSendCallRva":0x178c19au64,
            "selectorTestRva":0x22d424u64,"flagsTestRva":0x22d466u64,
            "postFieldsCallRva":0x22d612u64,"httpGetCallRva":0x22d628u64}
    })
}

fn reviewed_matching_service_callback(pe: &Pe) -> Option<Value> {
    let global = constructor_flow::MATCHING_SERVICE_CALLBACK;
    let sentinel = 0x27093a8;
    let initial = (pe.base as u64 + sentinel as u64).to_le_bytes();
    let writes = [0xac2d21, 0xac2d6a, 0xac2d91, 0xd61ac1, 0xd61b08, 0x1fd4735];
    if pe.bytes(global, 8)? != initial
        || !calls_target(pe, 0xac2cb8, 0xc1db30)
        || pe.bytes(0xac2cbd, 3)? != b"\x48\x8b\xd8"
        || pe.bytes(0xac2cd1, 7)? != b"\xc7\x40\x08\x01\x00\x00\x00"
        || !writes.iter().all(|&site| {
            pe.at(site).is_some_and(|ins| {
                ins.mnemonic() == Mnemonic::Mov && ins.op0_kind() == OpKind::Memory
                    && ins.is_ip_rel_memory_operand() && ins.ip_rel_memory_address() == global as u64
            })
        })
    {
        return None;
    }
    Some(json!({"globalRva":global,"initialSentinelRva":sentinel,
        "reviewedDirectWrites":writes,"allocatorRva":0xc1db30,"allocatorCallRva":0xac2cb8,
        "allocatedControlBlockStoreRva":0xac2d91,
        "scope":"reviewed direct writers publish the static sentinel or a pooled control block; indirect writes remain open"}))
}

pub(super) fn queue_ingress_inventory(
    pe: &Pe,
    native: &Value,
    incoming: &Map<usize, Vec<usize>>,
) -> Value {
    let calls_target = |site, target| {
        pe.at(site)
            .is_some_and(|ins| ins.is_call_near() && ins.near_branch_target() == target)
    };
    if !calls_target(0x2bd4dc, 0x19e9a30) || !calls_target(0x2bd596, 0x111bbd0) {
        return json!({"status":"reviewed-queue-layout-unavailable"});
    }
    let mut decoded = Map::<usize, Vec<Value>>::new();
    for (path, records) in native["encodedRoutes"]["paths"]
        .as_object()
        .into_iter()
        .flatten()
    {
        for row in records.as_array().into_iter().flatten() {
            if let Some(site) = row["callRva"].as_u64() {
                if let Some((owner, _)) = pe.owner(site as usize) {
                    decoded
                        .entry(pe.primary(owner))
                        .or_default()
                        .push(json!({"path":path,"decoderCallRva":site}));
                }
            }
        }
    }
    let references = |target| -> Vec<Value> {
        incoming.get(&target).into_iter().flatten().copied().collect::<Set<_>>()
            .into_iter().filter_map(|site| {
                let ins = pe.at(site)?;
                if ins.near_branch_target() as usize != target {
                    return None;
                }
                let transfer = match ins.flow_control() {
                    FlowControl::Call => "call",
                    FlowControl::UnconditionalBranch => "jump",
                    _ => return None,
                };
                let (owner, _) = pe.owner(site)?;
                let producer = pe.primary(owner);
                let leads: Vec<_> = decoded.get(&producer).into_iter().flatten()
                    .filter(|lead| lead["decoderCallRva"].as_u64().is_some_and(|rva| rva < site as u64))
                    .collect();
                Some(json!({"siteRva":site,"producerRva":producer,"transfer":transfer,"decoderLeads":leads}))
            }).collect()
    };
    let mut bodyless = references(0x2bd4a0);
    if native["executableSha256"] == REVIEWED_EXE {
        let recovered = &native["encodedRoutes"]["controlFlowRecovery"]["pathCandidates"];
        for row in &mut bodyless {
            let Some(producer) = row["producerRva"].as_u64() else { continue };
            let Some(submit) = row["siteRva"].as_u64() else { continue };
            let leads = row["decoderLeads"].as_array_mut().unwrap();
            for (path, sites) in recovered.as_object().into_iter().flatten() {
                for site in sites.as_array().into_iter().flatten().filter_map(Value::as_u64) {
                    if site < submit && pe.owner(site as usize).is_some_and(|(entry, _)| pe.primary(entry) == producer as usize)
                        && !leads.iter().any(|lead| lead["decoderCallRva"] == site && lead["path"] == path.as_str())
                    {
                        leads.push(json!({"path":path,"decoderCallRva":site,"source":"control-flow-decoder-recovery"}));
                    }
                }
            }
        }
        bind_bodyless_urls(pe, native, &mut bodyless);
        for row in &mut bodyless {
            reviewed_bodyless_alternatives(pe, native, row);
        }
        for (site, callback_load) in [(0xe61c8e, 0xe61c83), (0xe61d55, 0xe61d4a)] {
            let Some(row) = bodyless.iter_mut().find(|row| row["siteRva"] == site) else {
                continue;
            };
            if !pe.at(callback_load).is_some_and(|ins| {
                ins.mnemonic() == Mnemonic::Lea && ins.is_ip_rel_memory_operand()
                    && ins.ip_rel_memory_address() == 0x1256d20
            }) {
                continue;
            }
            if site == 0xe61c8e
                && calls_target(0xe61b8b, 0x3004f0)
                && calls_target(0xe61bcf, 0x764a60)
                && pe.bytes(0xe61b87, 4) == Some(b"\x48\x8d\x4d\xe7")
                && pe.bytes(0xe61c78, 4) == Some(b"\x48\x8d\x4d\xe7")
                && native["encodedRoutes"]["paths"]["getGuildDojo.php"].as_array()
                    .into_iter().flatten().any(|entry| {
                        entry["callRva"] == 0xe61bcf && entry["routeTerminator"] == "?"
                    })
            {
                row["helperPathLead"] = json!({"path":"getGuildDojo.php",
                    "decoderCallRva":0xe61bcf,"baseDecoderCallRva":0xe61b8b,
                    "responseCallbackRva":0x1256d20,"scope":"reviewed stack URL construction"});
            } else if site == 0xe61d55
                && pe.bytes(0xe61d3c, 7) == Some(b"\x48\x8d\x8f\xf8\x2e\x00\x00")
                && calls_target(0xe61d1a, 0x181e1c0)
                && pe.bytes(0xe61d1f, 4) == Some(b"\x84\xc0\x74\x6b")
            {
                row["decoderLeads"] = json!([]);
                row.as_object_mut().unwrap().remove("queuePathEvidence");
                row.as_object_mut().unwrap().remove("queuePathCandidate");
                row["urlSource"] = json!({"kind":"stored-railjack-dojo-url",
                    "receiverOffset":0x2ef8,"responseCallbackRva":0x1256d20,
                    "prefixCheckRva":0x181e1c0,"prefixTableOffset":0x4a8,
                    "status":"destination-unresolved"});
            }
        }
    }
    if native["executableSha256"] == REVIEWED_EXE
        && pe.c_string(0x23222b8) == Some("ContentURL")
        && pe.at(0x1256dc8).is_some_and(|ins| {
            ins.is_ip_rel_memory_operand() && ins.ip_rel_memory_address() == 0x23222b8
        })
        && calls_target(0x1256deb, 0x908b60)
    {
        if let Some(row) = bodyless.iter_mut().find(|row| row["siteRva"] == 0x147ca67) {
            row["urlSource"] = json!({"kind":"railjack-dojo-content-url-argument",
                "status":"destination-unresolved","responseField":"ContentURL",
                "responseReceiverRva":0x1256d20,"rmiRegistrationRva":0x75724a});
        }
    }
    // These routes are appended as plain strings to service-provided bases.
    // The full URL and its service classification remain separate evidence.
    for (submit, literal_ref, literal_rva, literal) in [
        (0x1a962f, 0x1a954e, 0x2328ed0, "setDojoURL?level="),
        (0x1354c2d, 0x1354b7d, 0x23a0748, "hubInstances?level="),
        (0x169b7bc, 0x169b356, 0x2328c90, "hub?accountId="),
    ] {
        if pe.c_string(literal_rva) == Some(literal)
            && pe.at(literal_ref).is_some_and(|ins| {
                ins.is_ip_rel_memory_operand() && ins.ip_rel_memory_address() == literal_rva as u64
            })
        {
            if let Some(row) = bodyless.iter_mut().find(|row| row["siteRva"] == submit) {
                let (path, _) = literal.split_once('?').unwrap();
                row["literalPathLead"] = json!({"path":path,"literalReferenceRva":literal_ref,
                    "literalRva":literal_rva,"scope":"reviewed request construction"});
            }
        }
    }
    let trading_decoders = [0xa97ab5, 0xa97b5a];
    let trading_path = &native["encodedRoutes"]["paths"]["trading.php"];
    if trading_decoders.iter().all(|site| {
        trading_path
            .as_array()
            .into_iter()
            .flatten()
            .any(|row| row["callRva"] == *site && row["routeTerminator"] == "?")
    }) {
        for (submit, builder_call) in [
            (0xf2f26f, 0xf2f235),
            (0x155fa07, 0x155f9ce),
            (0x176d053, 0x176d019),
            (0x17efd26, 0x17efca3),
        ] {
            if calls_target(builder_call, 0xa979d0) {
                if let Some(row) = bodyless.iter_mut().find(|row| row["siteRva"] == submit) {
                    row["helperPathLead"] = json!({"path":"trading.php","builderCallRva":builder_call,
                        "decoderCallRvas":trading_decoders,"scope":"reviewed shared URL builder"});
                }
            }
        }
    }
    // This leaf adapter has no unwind record. Verify its argument shuffle
    // and tail jump before attributing the transfer to it.
    let adapter = 0x8b9320;
    let tail = 0x8b932c;
    if pe.bytes(adapter, 12) == Some(b"\x49\x8b\xc0\x48\x8b\xca\x48\x8b\xd0\x45\x33\xc0")
        && pe.decode(tail, tail + 5).next().is_some_and(|ins| {
            ins.flow_control() == FlowControl::UnconditionalBranch
                && ins.near_branch_target() == 0x2bd4a0
        })
    {
        let pointer = (pe.base as u64 + adapter as u64).to_le_bytes();
        let data_references: Vec<_> = [0x20f9450, 0x2119488, 0x2119940]
            .into_iter()
            .filter(|&slot| pe.bytes(slot, pointer.len()) == Some(pointer.as_slice()))
            .collect();
        let mut row = json!({"siteRva":tail,"producerRva":adapter,"transfer":"jump",
            "decoderLeads":[],"dataReferenceRvas":data_references,
            "urlSource":"incoming-adapter-argument"});
        let wrapper = 0x19609d0;
        let binding_row = 0x2079ad0;
        let binding_hash: u64 = 0x7f3696c5;
        let wrapper_address = (pe.base as u64 + wrapper as u64).to_le_bytes();
        if native["executableSha256"] == REVIEWED_EXE
            && data_references.len() == 3
            && pe.bytes(binding_row, 8) == Some(binding_hash.to_le_bytes().as_slice())
            && pe.bytes(binding_row + 8, 8) == Some(wrapper_address.as_slice())
            && calls_target(0x1960a0b, 0x12363e0)
            && pe.bytes(0x1960a10, 9) == Some(b"\x4c\x8d\x45\xe0\xba\x02\x00\x00\x00")
            && calls_target(0x1960a1f, 0xe69c0)
            && pe.bytes(0x1960ac6, 20)
                == Some(b"\x48\x8b\x07\x4c\x8d\x45\xc8\x48\x8d\x55\xe0\x48\x8b\xcf\xff\x90\x00\x02\x00\x00")
        {
            row["reviewedLuaBinding"] = json!({
                "status":"url-values-unresolved",
                "binding":"gPlayerProfileMgr:SignUp",
                "bindingHash":"7f3696c5",
                "bindingRowRva":binding_row,
                "wrapperRva":wrapper,
                "dispatchRva":0x1960ad4,
                "vtableSlotOffset":0x200,
                "urlSource":"lua-stack-argument",
                "urlStackIndex":2,
                "urlReaderCallRva":0x1960a1f,
            });
        }
        bodyless.push(row);
        bodyless.sort_by_key(|row| row["siteRva"].as_u64());
    }
    let insertions = references(0x111bbd0);
    let mut lua_web_bindings = Vec::new();
    if native["executableSha256"] == REVIEWED_EXE {
        let binding_matches = |row, key: u64, wrapper: usize| {
            let address = (pe.base as u64 + wrapper as u64).to_le_bytes();
            pe.bytes(row, 8) == Some(key.to_le_bytes().as_slice())
                && pe.bytes(row + 8, 8) == Some(address.as_slice())
        };
        if binding_matches(0x209b4e0, 0xc93bae78, 0x1977a60)
            && pe.bytes(0x1977a93, 9) == Some(b"\x4c\x8d\x45\xe0\xba\x01\x00\x00\x00")
            && calls_target(0x1977a9f, 0xe69c0)
            && pe.bytes(0x1977b4d, 4) == Some(b"\x48\x8d\x4d\xe0")
            && calls_target(0x1977b51, 0x2bd4a0)
        {
            lua_web_bindings.push(json!({"binding":"Engine.WebGet","bindingHash":"c93bae78",
                "wrapperRva":0x1977a60,"submitCallRva":0x1977b51,"ingressRva":0x2bd4a0,
                "urlStackIndex":1,"urlReaderCallRva":0x1977a9f}));
        }
        if binding_matches(0x209b4f0, 0x6b6eafef, 0x1978660)
            && pe.bytes(0x197869e, 9) == Some(b"\x4c\x8d\x45\xe0\xba\x01\x00\x00\x00")
            && pe.bytes(0x19786af, 9) == Some(b"\x4c\x8d\x45\xd0\xba\x02\x00\x00\x00")
            && calls_target(0x19786aa, 0xe69c0)
            && calls_target(0x19786bb, 0xe69c0)
            && pe.bytes(0x1978769, 8) == Some(b"\x48\x8d\x55\xd0\x48\x8d\x4d\xe0")
            && calls_target(0x1978771, 0x798af0)
            && calls_target(0x798b31, 0xf9f0b0)
        {
            lua_web_bindings.push(json!({"binding":"Engine.WebPost","bindingHash":"6b6eafef",
                "wrapperRva":0x1978660,"submitCallRva":0x1978771,"ingressRva":0x798af0,
                "urlStackIndex":1,"urlReaderCallRva":0x19786aa,
                "bodyStackIndex":2,"bodyReaderCallRva":0x19786bb}));
        }
    }
    let lotus_dispatch = reviewed_lotus_web_command_dispatch(pe, native);
    if native["executableSha256"] == REVIEWED_EXE {
        for row in &mut bodyless {
            match row["siteRva"].as_u64() {
                Some(0x17fa0c1) if lotus_dispatch.is_some() => {
                    row["urlSource"] = json!({"kind":"lotus-web-command-virtual-writer",
                        "dispatchRva":0x17f9f96,"virtualSlotOffset":0x20,
                        "status":"receiver-and-path-unresolved"});
                }
                Some(0x1977b51) if lua_web_bindings.iter().any(|binding| binding["binding"] == "Engine.WebGet") => {
                    row["urlSource"] = json!({"kind":"lua-stack-argument","binding":"Engine.WebGet",
                        "urlStackIndex":1,"status":"url-values-unresolved"});
                }
                Some(0x17bdbef) => {
                    let stats = reviewed_stats_service(pe, native);
                    if stats["status"] == "reviewed-builder" {
                        row["virtualPathCandidate"] = stats;
                    }
                }
                Some(0x8eb7cd) if row["queuePathEvidence"]["relativePath"] == "deleteSession.php"
                    && row["queuePathEvidence"]["delimiterAtDecoder"] == true
                    && calls_target(0x8eb70a, 0x1741f50)
                    && calls_target(0x8eb717, 0x3004f0)
                    && pe.bytes(0x8eb70f, 8) == Some(b"\x48\x8b\xd0\x48\x8d\x4c\x24\x60")
                    && pe.bytes(0x8eb7c8, 5) == Some(b"\x48\x8d\x4c\x24\x60") =>
                {
                    if let Some(tables) = cbc_routes::reviewed_service_base_tables(pe, 4) {
                        row["reviewedServicePath"] = json!({"relativePath":"deleteSession.php",
                            "baseTables":tables,"getterCallRva":0x8eb70a,"decoderCallRva":0x8eb717});
                    }
                }
                _ => {}
            }
        }
    }
    let mut additional_ingresses = Vec::new();
    for (entry, insert, manager_call) in [
        (0xeaa700, 0xeaa7f9, 0xeaa73c),
        (0x10dd7a0, 0x10dd8c3, 0x10dd7e1),
        (0x5cbe90, 0x6aefac, 0x5cbec1),
    ] {
        if calls_target(insert, 0x111bbd0) && calls_target(manager_call, 0x19e9a30) {
            let native_method = match entry {
                0xeaa700 if calls_target(0xeaa7b4, 0xd76d00)
                    && pe.bytes(0xeaa7b0, 4) == Some(b"\x48\x8d\x4e\x18")
                    && pe.bytes(0xeaa7b9, 14) == Some(b"\x45\x33\xff\x48\x8d\x9e\x80\x00\x00\x00\x44\x89\x7e\x28") =>
                    Some((0xeaa7b4, 0xeaa7c3)),
                0x10dd7a0 if calls_target(0x10dd859, 0xd76d00)
                    && pe.bytes(0x10dd855, 4) == Some(b"\x48\x8d\x4e\x18")
                    && pe.bytes(0x10dd85e, 11) == Some(b"\x45\x33\xe4\x48\x8d\x5e\x68\x44\x89\x66\x28") =>
                    Some((0x10dd859, 0x10dd865)),
                _ => None,
            }.filter(|_| reviewed_bodyless_method(pe, native).is_some())
                .map(|(copy, selector)| json!({"method":"GET","urlCopyCallRva":copy,
                    "selectorStoreRva":selector,"httpGetOptionCallRva":0x22d628}));
            let requests = match entry {
                0xeaa700 if native_method.is_some() => reviewed_configured_gets(pe),
                0x5cbe90 => reviewed_twitch_fulfillment(pe).into_iter().collect(),
                _ => Vec::new(),
            };
            additional_ingresses.push(json!({"entryRva":entry,"queueInsertCallRva":insert,
                "managerCallRva":manager_call,"references":references(entry),
                "nativeMethodEvidence":native_method,"reviewedRequests":requests}));
        }
    }
    let shutdown_marker = (calls_target(0x125341d, 0x111bbd0)
        && pe.bytes(0x1253406, 8) == Some(b"\x48\x8d\x4d\x38\x48\x8d\x75\x18")
        && pe.bytes(0x1253413, 5) == Some(b"\x48\x89\x74\x24\x40")
        && pe.bytes(0x178c0b1, 4) == Some(b"\x4c\x8d\x7e\x18")
        && pe.bytes(0x178c134, 9) == Some(b"\x49\x3b\xdf\x0f\x84\x99\x01\x00\x00"))
    .then(|| {
        json!({"queueInsertCallRva":0x125341d,"markerOffset":0x18,
            "workerCompareRva":0x178c134,"classification":"worker-stop-marker"})
    });
    let twitch_url = "https://api.twitch.tv/helix/entitlements/drops?fulfillment_status=FULFILLED";
    let external_source = (calls_target(0x161d19, 0x5cbe90)
        && calls_target(0x5cbedb, 0x6aee50)
        && pe.c_string(0x2352090) == Some(twitch_url)
        && pe.at(0x161cbc).is_some_and(|ins| {
            ins.is_ip_rel_memory_operand() && ins.ip_rel_memory_address() == 0x2352090
        }))
    .then(|| {
        json!({"siteRva":0x161d19,"url":twitch_url,"service":"twitch",
            "scope":"observed literal URL at reviewed producer"})
    });
    let twitch_drops_prefix = "https://api.twitch.tv/helix/entitlements/drops?user_id=";
    let twitch_drops = (calls_target(0x1600ff8, 0x1176a90)
        && calls_target(0x1601012, 0x970ac0)
        && calls_target(0x160106d, 0x764a60)
        && calls_target(0x16010ab, 0x10dd7a0)
        && pe.c_string(0x2351fe8) == Some(twitch_drops_prefix)
        && pe.at(0x1600fe5).is_some_and(|ins| {
            ins.is_ip_rel_memory_operand() && ins.ip_rel_memory_address() == 0x2351fe8
        })
        && pe.bytes(0x1600ff0, 4) == Some(b"\x48\x8d\x4d\xe0")
        && pe.bytes(0x1601091, 4) == Some(b"\x48\x8d\x4d\xe0"))
        .then(|| json!({"siteRva":0x16010ab,"ingressRva":0x10dd7a0,"urlPrefix":twitch_drops_prefix,
            "service":"twitch","scope":"literal prefix on the submitted URL object; runtime query values open"}));
    let with_leads = bodyless
        .iter()
        .filter(|row| {
            row["decoderLeads"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty())
        })
        .count();
    json!({"status":"reviewed-layout","bodylessIngressRva":0x2bd4a0,"queueInsertRva":0x111bbd0,
        "queueInsertionReferences":insertions,"bodylessReferences":bodyless,
        "bodylessMethod":reviewed_bodyless_method(pe, native),
        "reviewedLuaWebBindings":lua_web_bindings,
        "lotusWebCommandWriters":reviewed_web_command_writers(pe, native, incoming),
        "reviewedLotusWebCommandDispatch":lotus_dispatch,
        "additionalIngresses":additional_ingresses,"reviewedExternalSource":external_source,
        "reviewedTwitchDropsSource":twitch_drops,
        "reviewedQueueControlSignal":shutdown_marker,
        "bodylessReferenceCount":bodyless.len(),"bodylessReferencesWithLeads":with_leads,
        "bodylessReferencesWithReviewedPathLeads":bodyless.iter().filter(|row| row["literalPathLead"].is_object() || row["helperPathLead"].is_object()).count(),
        "decoderLeadScope":"earlier decode in the same primary function; argument binding unresolved"})
}

fn decoded_local_append(pe: &Pe, site: usize) -> Option<String> {
    if !calls_target(pe, site, 0x764a60) {
        return None;
    }
    let (start, _) = pe.owner(site)?;
    let instructions: Vec<_> = pe.decode(start, site).collect();
    let history = &instructions[instructions.len().saturating_sub(48)..];
    let bytes = recover(pe, history, site, stack_frame_offset(pe, start),
        &mut InstructionInfoFactory::new()).ok()?;
    String::from_utf8(bytes).ok()
}

fn reviewed_configured_gets(pe: &Pe) -> Vec<Value> {
    if pe.bytes(0xb37bf0, 6) != Some(b"\x8b\x81\xb0\x04\x00\x00")
        || pe.bytes(0xb37bfc, 7) != Some(b"\x48\x8b\x89\xa8\x04\x00\x00")
        || pe.bytes(0xb37c0d, 14) != Some(b"\x73\x08\x48\x03\xd2\x48\x8d\x04\xd1\xc3\x48\x8b\xc1\xc3")
    {
        return Vec::new();
    }

    let cases = [
        ("worldState.php", 0x139486c, 0x13948a5, 0x13948e7, 0x13948be, 0x139492f, 0x1394919,
            b"\x48\x8d\x4d\x17"),
        ("getGuildAds.php", 0x1e3f60, 0x1e3f99, 0x1e3fce, 0x1e3fca, 0x1e4048, 0x1e4032,
            b"\x48\x8d\x4d\xe7"),
    ];
    cases.into_iter().filter_map(|(path, selector, copy, decode, decode_arg, submit, submit_arg, slot)| {
        let base = selector + 11;
        if !calls_target(pe, selector, 0x172ffb0)
            || pe.bytes(selector + 5, 6) != Some(b"\x48\x8b\xcb\x0f\xb6\x10")
            || !calls_target(pe, base, 0xb37bf0)
            || !calls_target(pe, copy, 0x1176a90)
            || pe.bytes(copy - slot.len(), slot.len()) != Some(slot.as_slice())
            || !calls_target(pe, submit, 0xeaa700)
            || pe.bytes(submit_arg, slot.len()) != Some(slot.as_slice())
            || pe.bytes(decode_arg, slot.len()) != Some(slot.as_slice())
        {
            return None;
        }
        let text = decoded_local_append(pe, decode)?;
        if text.split('?').next() != Some(path) {
            return None;
        }
        let suffix = if path == "worldState.php" {
            if !calls_target(pe, 0x13948f0, 0x5e7f30)
                || !calls_target(pe, 0x13948fb, 0xdcac60)
                || !calls_target(pe, 0xdcac9a, 0x1176a90)
                || pe.bytes(0x13948f5, 6) != Some(b"\x48\x8d\x4d\x17\x8b\x10")
                || pe.bytes(0x5e7f30, 6) != Some(b"\x8b\x05\x4a\x65\x2a\x02")
            {
                return None;
            }
            let language_initializer = (calls_target(pe, 0x157aa58, 0x1425cd0)
                && calls_target(pe, 0x157aa72, 0x0d4320)
                && pe.bytes(0xd434f, 6) == Some(b"\x89\x0d\x2b\xa1\x7b\x02"))
                .then(|| json!({"symbolizeCallRva":0x157aa58,"initializerCallRva":0x157aa72,
                    "globalStoreRva":0xd434f}));
            json!({"kind":"interned-config-value","globalRva":0x288e480,"appendCallRva":0x13948fb,
                "languageInitializer":language_initializer})
        } else {
            let query = decoded_local_append(pe, 0x1e4008)?;
            if pe.bytes(0x1e3fd3, 5) != Some(b"\x45\x84\xff\x74\x41")
                || pe.bytes(0x1e4004, 4) != Some(slot.as_slice())
                || pe.bytes(0x1e400d, 7) != Some(b"\x41\x8b\xd7\x48\x8d\x4d\xe7")
                || !calls_target(pe, 0x1e4014, 0x188ef60)
            {
                return None;
            }
            json!({"kind":"optional-numeric-filter","queryPrefix":query,
                "branchRva":0x1e3fd6,"argumentIndex":4,"appendCallRva":0x1e4014})
        };
        Some(json!({"method":"GET","relativePath":path,"decodedAppend":text,"submitRva":submit,
            "baseSource":{"kind":"GameConfig string array","pointerOffset":0x4a8,"byteCountOffset":0x4b0,
                "entrySize":16,"selectorCallRva":selector,"lookupCallRva":base,"appendCallRva":copy,
                "outOfRangeFallbackIndex":0,"runtimeValues":"unresolved"},
            "decoderCallRva":decode,"suffix":suffix,"scope":"reviewed native URL argument before runtime rewrites"}))
    }).collect()
}

fn reviewed_twitch_fulfillment(pe: &Pe) -> Option<Value> {
    let url = "https://api.twitch.tv/helix/entitlements/drops?fulfillment_status=FULFILLED";
    let calls = [(0x161c74, 0x86b390), (0x86b4b5, 0x161ecd0), (0x161c9f, 0x43d0b0),
        (0x161ca8, 0xa996c0), (0xa9971c, 0x161ecd0), (0x161ccf, 0x1176a90),
        (0x161d19, 0x5cbe90), (0x5cbedb, 0x6aee50), (0x6aef44, 0xd76d00),
        (0x22d612, 0x1dd4890)];
    let windows: &[(usize, &[u8])] = &[
        (0x161ca4, b"\x48\x8d\x4d\xf0"),
        (0xa99713, b"\xb2\x7d\x48\x8d\x8b\x28\x04\x00\x00"),
        (0x161cdb, b"\xc7\x44\x24\x20\x03\x00\x00\x00"),
        (0x161cf7, b"\x48\x8d\x95\x18\x04\x00\x00\x48\x8d\x4d\xd0"),
        (0x6aef39, b"\xc7\x43\x28\x02\x00\x00\x00\x48\x8d\x4b\x50"),
        (0x22d464, b"\x74\x0b"),
    ];
    (pe.c_string(0x2352090) == Some(url)
        && calls.iter().all(|&(site, target)| calls_target(pe, site, target))
        && windows.iter().all(|&(site, bytes)| pe.bytes(site, bytes.len()) == Some(bytes)))
        .then(|| json!({"url":url,"submitRva":0x161d19,"selector":2,"bridgeFlags":3,
            "bodyFieldOffset":0x428,"serializerFinalizerCallRva":0x161ca8,"closingBraceAppendCallRva":0xa9971c,
            "queueBodyCopyCallRva":0x6aef44,"nativeMethod":"POST","postFieldsOptionCallRva":0x22d612,
            "scope":"successful native serialization and HTTP setup with its nonempty JSON body"}))
}

fn bind_bodyless_urls(pe: &Pe, native: &Value, bodyless: &mut [Value]) {
    let producers: Set<_> = bodyless.iter().filter_map(|row| row["producerRva"].as_u64())
        .map(|rva| rva as usize).collect();
    let mut fragments = Map::<usize, Vec<(usize, usize)>>::new();
    for (&start, &(end, _)) in &pe.functions {
        let producer = pe.primary(start);
        if producers.contains(&producer) {
            fragments.entry(producer).or_default().push((start, end));
        }
    }
    for row in bodyless {
        let producer = row["producerRva"].as_u64().unwrap() as usize;
        let site = row["siteRva"].as_u64().unwrap() as usize;
        // The ingress copies its first argument (RCX) into request+0x18.
        let decoders: Map<_, _> = row["decoderLeads"].as_array().into_iter().flatten()
            .filter_map(|lead| Some((lead["decoderCallRva"].as_u64()? as usize, lead["path"].as_str()?.to_owned())))
            .collect();
        let Some(spans) = fragments.get(&producer).filter(|_| !decoders.is_empty()) else {
            continue;
        };
        let sites = Set::from([site]);
        let strict = constructor_flow::queued_routes(pe, producer, spans, &sites, &decoders, false, Register::RCX);
        if let Some(binding) = strict.get(&site) {
            row["queuePathEvidence"] = binding_pathname_evidence(native, binding);
        } else {
            let candidates = constructor_flow::queued_routes(pe, producer, spans, &sites, &decoders, true, Register::RCX);
            if let Some(binding) = candidates.get(&site) {
                let mut candidate = binding_pathname_evidence(native, binding);
                candidate["callbackWrites"] = json!(binding.callback_writes);
                candidate["receiverWrites"] = json!(binding.receiver_field_writes);
                candidate["temporaryBufferWrites"] = json!(binding.temporary_writes);
                candidate["virtualUrlCalls"] = json!(binding.virtual_url_calls);
                row["queuePathCandidate"] = candidate;
            } else if let Some(copy) = bodyless_copied_url(pe, native, producer, site, spans, &decoders) {
                row["queuePathCandidate"] = copy;
            } else {
                let diagnostics = constructor_flow::url_lead_diagnostics(pe, producer, spans, &decoders, site);
                for lead in row["decoderLeads"].as_array_mut().unwrap() {
                    if let Some(decoder) = lead["decoderCallRva"].as_u64() {
                        lead["sameStackArgument"] = json!(diagnostics.contains_key(&(decoder as usize)));
                        lead["bindingLossSites"] = json!(diagnostics.get(&(decoder as usize)));
                    }
                }
            }
        }
    }
}

fn bodyless_copied_url(
    pe: &Pe,
    native: &Value,
    producer: usize,
    submit: usize,
    spans: &[(usize, usize)],
    decoders: &Map<usize, String>,
) -> Option<Value> {
    let (copy, source_load, source_disp, destination_load, destination_bytes): (usize, usize, u8, usize, &[u8]) =
        match submit {
            0xfe375 => (0xfe365, 0xfe33e, 0x17, 0xfe346, b"\x48\x8d\x4d\x37"),
            0x27d365 => (0x27d355, 0x27d32e, 0x17, 0x27d336, b"\x48\x8d\x4d\x37"),
            0x52d0f3 => (0x52d0e2, 0x52d0ba, 0xb7, 0x52d0c2, b"\x48\x8d\x4c\x24\x38"),
            0x90a715 => (0x90a705, 0x90a6de, 0x17, 0x90a6e6, b"\x48\x8d\x4d\x37"),
            0x12b12f1 => (0x12b12e1, 0x12b12ba, 0x07, 0x12b12c2, b"\x48\x8d\x4d\xf7"),
            _ => return None,
        };
    if !calls_target(pe, copy, 0x1424a40)
        || !calls_target(pe, submit, 0x2bd4a0)
        || pe.bytes(source_load, 4) != Some(&[0x48, 0x8d, 0x55, source_disp])
        || pe.bytes(copy - 13, 4) != Some(&[0x80, 0x7d, source_disp.wrapping_add(15), 0xff])
        || pe.bytes(copy - 5, 5) != Some(&[0x48, 0x0f, 0x44, 0x55, source_disp])
        || pe.bytes(destination_load, destination_bytes.len()) != Some(destination_bytes)
        || pe.bytes(submit - destination_bytes.len(), destination_bytes.len()) != Some(destination_bytes)
    {
        return None;
    }
    let checkpoint = source_load + 4;
    let bindings = constructor_flow::queued_routes(pe, producer, spans, &Set::from([checkpoint]),
        decoders, true, Register::RDX);
    let binding = bindings.get(&checkpoint)?;
    let mut evidence = binding_pathname_evidence(native, binding);
    evidence["blockers"].as_array_mut()?.push(json!("copy-window-callback-write-alias"));
    evidence["copySourceLoadRva"] = json!(source_load);
    evidence["stringCopyCallRva"] = json!(copy);
    Some(evidence)
}

fn reviewed_bodyless_alternatives(pe: &Pe, native: &Value, row: &mut Value) {
    let Some(site) = row["siteRva"].as_u64().map(|value| value as usize) else { return };
    match site {
        0x43235e if calls_target(pe, 0x43230d, 0x12878b0)
            && pe.bytes(0x432317, 7) == Some(b"\x74\x05\x48\x8b\xcf\xeb\x1b")
            && pe.bytes(0x432328, 6) == Some(b"\xff\x90\xf8\x00\x00\x00")
            && pe.bytes(0x432335, 4) == Some(b"\x48\x8d\x4d\xd0") =>
        {
            row["urlSource"] = json!({"kind":"caller-url-or-generated-dojo-url","urlArgumentIndex":2,
                "selectorCallRva":0x43230d,"virtualUrlWriterCallRva":0x432328});
            let mut candidate = pathname_evidence(native, 0x432302, "getGuildDojo.php", true);
            candidate["blockers"].as_array_mut().unwrap().extend([
                json!("caller-url-selected-on-alternate-branch"), json!("virtual-url-writer-runtime-target")
            ]);
            row["queuePathCandidate"] = candidate;
        }
        0x99589a if calls_target(pe, 0x995862, 0x12878b0)
            && pe.bytes(0x99586a, 4) == Some(b"\x84\xc0\x74\x6b")
            && pe.bytes(0x995875, 3) == Some(b"\x48\x8b\xcf") =>
        {
            row["urlSource"] = json!({"kind":"caller-supplied-dojo-url","urlArgumentIndex":3,
                "selectorCallRva":0x995862,"status":"url-values-unresolved"});
            row["excludedDecoderLeads"] = std::mem::replace(&mut row["decoderLeads"], json!([]));
        }
        0xfaba37 if calls_target(pe, 0xfab908, 0x12878b0)
            && calls_target(pe, 0xfab924, 0x16fd1d0)
            && calls_target(pe, 0xfab955, 0x1176a90) =>
        {
            row["urlSource"] = json!({"kind":"caller-supplied-dojo-url-with-appended-query","urlArgumentIndex":4,
                "selectorCallRva":0xfab908,"priorUrlResetCallRva":0xfab924,
                "callerUrlAppendCallRva":0xfab955,"status":"url-values-unresolved"});
            row["excludedDecoderLeads"] = std::mem::replace(&mut row["decoderLeads"], json!([]));
        }
        0xade21f if calls_target(pe, 0xade0b2, 0x1741f50)
            && calls_target(pe, 0xade0be, 0x3004f0)
            && calls_target(pe, 0xade10b, 0x764a60)
            && pe.bytes(0xade0ba, 4) == Some(b"\x48\x8d\x4d\xf0")
            && pe.bytes(0xade209, 4) == Some(b"\x48\x8d\x4d\xf0")
            && pe.bytes(0xade211, 3) == Some(b"\xff\x40\x08") =>
        {
            let mut candidate = pathname_evidence(native, 0xade10b, "verifyForceJoinSession.php", true);
            candidate["baseDecoderCallRva"] = json!(0xade0be);
            candidate["callbackWrites"] = json!(Map::from([(0xade211, [0xade205])]));
            row["queuePathCandidate"] = candidate;
        }
        0x901d21 if calls_target(pe, 0x901c52, 0x764a60)
            && calls_target(pe, 0x901d7e, 0x16fd1d0)
            && calls_target(pe, 0x901d99, 0x3004f0)
            && calls_target(pe, 0x901ddd, 0x764a60)
            && pe.bytes(0x901d7a, 4) == Some(b"\x48\x8d\x4d\xe7")
            && pe.bytes(0x901d95, 4) == Some(b"\x48\x8d\x4d\xe7")
            && pe.bytes(0x901d0b, 4) == Some(b"\x48\x8d\x4d\xe7")
            && pe.at(0x901cf0).is_some_and(|ins| ins.mnemonic() == Mnemonic::Je
                && ins.near_branch_target() == 0x901d56)
            && pe.at(0x901e2f).is_some_and(|ins| ins.is_jmp_short_or_near()
                && ins.near_branch_target() == 0x901cf2) =>
        {
            let candidates = [
                pathname_evidence(native, 0x901c52, "getNewRewardSeed.php", true),
                pathname_evidence(native, 0x901ddd, "deleteSession.php", true),
            ];
            if candidates.iter().all(|candidate| candidate["delimiterAtDecoder"] == true) {
                row["queuePathAlternatives"] = json!({
                    "paths":candidates,"selectorRva":0x901cf0,"alternateResetCallRva":0x901d7e,
                    "alternateJoinRva":0x901e2f,"scope":"reviewed branches reuse the same queue URL slot"
                });
            }
        }
        _ => {}
    }
}

fn reviewed_bodyless_method(pe: &Pe, native: &Value) -> Option<Value> {
    (native["executableSha256"] == REVIEWED_EXE
        && calls_target(pe, 0x2bd554, 0xd76d00)
        && pe.bytes(0x2bd559, 3) == Some(b"\x45\x33\xff")
        && pe.bytes(0x2bd560, 4) == Some(b"\x44\x89\x7e\x28")
        && calls_target(pe, 0x2bd596, 0x111bbd0)
        && calls_target(pe, 0x178c19a, 0x22d2c0)
        && pe.bytes(0x22d424, 5) == Some(b"\x41\x83\x7e\x10\x00")
        && pe.at(0x22d441).is_some_and(|ins| ins.mnemonic() == Mnemonic::Je
            && ins.near_branch_target() == 0x22d619)
        && pe.bytes(0x22d61d, 11) == Some(b"\xba\x50\x00\x00\x00\x41\xb8\x01\x00\x00\x00")
        && calls_target(pe, 0x22d628, 0x1dd4890))
        .then(|| json!({"nativeMethod":"GET","selectorStoreRva":0x2bd560,
            "selectorBranchRva":0x22d441,"httpGetOptionCallRva":0x22d628,
            "urlCopyCallRva":0x2bd554,"scope":"reviewed native HTTP setup on send"}))
}

fn reviewed_lotus_web_command_dispatch(pe: &Pe, native: &Value) -> Option<Value> {
    (native["executableSha256"] == REVIEWED_EXE
        && pe.bytes(0x17f9f96, 3) == Some(b"\xff\x50\x20")
        && pe.bytes(0x17fa03a, 5) == Some(b"\x48\x8d\x4c\x24\x48")
        && pe.bytes(0x17fa0bc, 5) == Some(b"\x48\x8d\x4c\x24\x48")
        && calls_target(pe, 0x17fa03f, REVIEWED_BRIDGE)
        && calls_target(pe, 0x17fa0c1, 0x2bd4a0))
        .then(|| json!({"producerRva":0x17f9ee0,"virtualUrlWriterCallRva":0x17f9f96,
            "virtualSlotOffset":0x20,"bodyCapableSubmitRva":0x17fa03f,"bodylessSubmitRva":0x17fa0c1,
            "scope":"both submits consume the virtual writer's URL object; concrete receiver and path closure remain open"}))
}

fn reviewed_web_command_writers(pe: &Pe, native: &Value, incoming: &Map<usize, Vec<usize>>) -> Value {
    if native["executableSha256"] != REVIEWED_EXE {
        return json!({"status":"unreviewed-build"});
    }
    let constructor = 0x156a2d0;
    let mut installations = Vec::new();
    let mut writers = Map::<usize, Vec<Value>>::new();
    let mut dispatches = Vec::new();
    let body_flow = reviewed_command_body_flow(pe, native);
    let factory_rows = command_factory_rows(pe);
    let (rdata, _, bytes) = pe.sections[".rdata"];
    for &site in incoming.get(&constructor).into_iter().flatten() {
        let Some(call) = pe.at(site).filter(|ins| {
            ins.is_call_near() && ins.near_branch_target() == constructor as u64
        }) else {
            continue;
        };
        let Some((start, end)) = pe.owner(site) else { continue };
        let code: Vec<_> = pe.decode(call.next_ip() as usize, end.min(site + 72)).collect();
        for (index, load) in code.iter().enumerate() {
            if load.mnemonic() != Mnemonic::Lea || !load.is_ip_rel_memory_operand() {
                continue;
            }
            let table = load.ip_rel_memory_address() as usize;
            let Some(offset) = table.checked_sub(rdata) else { continue };
            let Some(pointer) = bytes.get(offset + 0x20..offset + 0x28) else { continue };
            let pointer = u64::from_le_bytes(pointer.try_into().unwrap()) as usize;
            let Some(writer) = pointer.checked_sub(pe.base).filter(|rva| pe.functions.contains_key(rva))
            else { continue };
            if let Some(store) = code[index + 1..].iter().take(5).find(|ins| {
                ins.mnemonic() == Mnemonic::Mov && ins.op0_kind() == OpKind::Memory
                    && ins.memory_index() == Register::None && ins.memory_displacement64() == 0
                    && ins.memory_base() != Register::None && !ins.is_ip_rel_memory_operand()
                    && ins.op1_kind() == OpKind::Register && ins.op1_register() == load.op0_register()
            }) {
                writers.entry(writer).or_default();
                installations.push(json!({"constructorCallRva":site,"tableLoadRva":load.ip(),
                    "tableStoreRva":store.ip(),"vtableRva":table,"writerRva":writer}));
                let receiver_copy = command_receiver_copy(
                    pe, start, site, &code, store, store.memory_base(),
                );
                let factory_candidates: Vec<_> = incoming.get(&start).into_iter().flatten()
                    .filter(|&&call| calls_target(pe, call, start as u64))
                    .filter_map(|&call| {
                        let (fragment, _) = pe.owner(call)?;
                        let factory = pe.primary(fragment);
                        let descriptors = factory_rows.get(&factory)?;
                        Some(json!({"factoryRva":factory,"constructorCallRva":call,
                            "descriptors":descriptors}))
                    })
                    .collect();
                let body = command_predicate(pe, table, 0x08);
                let force_post = command_predicate(pe, table, 0x10);
                let validation = command_predicate(pe, table, 0x30);
                let serializer = command_slot_target(pe, table, 0x28)
                    .filter(|target| pe.functions.contains_key(target));
                let method = match (body["constant"].as_bool(), force_post["constant"].as_bool()) {
                    (Some(false), _) => "GET-via-bodyless-ingress",
                    (Some(true), Some(true)) => "POST-force-flag",
                    (Some(true), Some(false)) if body_flow.is_some() && serializer.is_some() =>
                        "POST-when-finalized-body-reaches-HTTP-setup",
                    (Some(true), _) => "body-capable-method-needs-body-or-flag",
                    _ => "body-selector-unresolved",
                };
                dispatches.push(json!({"constructorCallRva":site,"tableStoreRva":store.ip(),
                    "vtableRva":table,"writerRva":writer,"sameReceiverStore":receiver_copy.is_some(),
                    "receiverCopyRva":receiver_copy,"constructorRva":start,
                    "factoryCandidates":factory_candidates,
                    "bodySelector":body,"forcePostSelector":force_post,"validationSelector":validation,
                    "bodySerializerRva":serializer,
                    "methodEvidence":method,"runtimeReachability":"unverified"}));
            }
        }
    }
    for (path, records) in native["encodedRoutes"]["paths"].as_object().into_iter().flatten() {
        for row in records.as_array().into_iter().flatten() {
            if let Some(site) = row["callRva"].as_u64() {
                if let Some(leads) = pe.owner(site as usize).and_then(|(start, _)| writers.get_mut(&start)) {
                    leads.push(json!({"path":path,"decoderCallRva":site}));
                }
            }
        }
    }
    let output_paths: Map<_, _> = writers.iter().map(|(&writer, leads)| {
        let paths: Vec<_> = leads.iter().filter_map(|row| {
            let decoder = row["decoderCallRva"].as_u64()? as usize;
            let (getter, base) = command_url_output(pe, writer, decoder)?;
            let path = row["path"].as_str()?;
            let record = native["encodedRoutes"]["paths"][path].as_array()?.iter()
                .find(|record| record["callRva"] == decoder)?;
            Some(json!({"path":path,"decoderCallRva":decoder,"baseGetterCallRva":getter,
                "baseDecodeCallRva":base,"routeTerminator":record["routeTerminator"],
                "scope":"decoder writes directly into the Execute URL output argument"}))
        }).collect();
        (writer, paths)
    }).collect();
    json!({"status":"candidate-writers","baseConstructorRva":constructor,"urlWriterSlotOffset":0x20,
        "installations":installations,"sameRangeDecoderLeadsByWriterRva":writers,
        "outputPathEvidenceByWriterRva":output_paths,"dispatchEvidenceByInstallation":dispatches,
        "bodyFlowEvidence":body_flow,
        "scope":"direct base constructor transfers and nearby table stores; complete receiver and URL flow unverified"})
}

// The reviewed SellCommand and SendEmailItemCommand descriptors have the
// factory at +0x10 and the same virtual callback thunk at +0x18.
fn command_factory_rows(pe: &Pe) -> Map<usize, Vec<Value>> {
    let Some(&(base, _, bytes)) = pe.sections.get(".data") else {
        return Map::new();
    };
    let callback = (pe.base + 0x19d26f0).to_le_bytes();
    let mut factories = Map::<usize, Vec<Value>>::new();
    for (index, row) in bytes.windows(32).step_by(8).enumerate() {
        if row[24..32] != callback {
            continue;
        }
        let pointer = usize::from_le_bytes(row[16..24].try_into().unwrap());
        let Some(factory) = pointer.checked_sub(pe.base)
            .filter(|rva| pe.functions.contains_key(rva))
        else {
            continue;
        };
        let descriptor = base + index * 8;
        let hash = u32::from_le_bytes(row[..4].try_into().unwrap());
        factories.entry(factory).or_default().push(json!({
            "descriptorRva":descriptor, "typeHash":format!("{hash:08x}"),
            "factoryPointerRva":descriptor + 0x10, "callbackThunkRva":0x19d26f0
        }));
    }
    factories
}

fn register_copy(ins: &Instruction, dest: Register, source: Register) -> bool {
    ins.mnemonic() == Mnemonic::Mov && ins.op0_kind() == OpKind::Register
        && ins.op1_kind() == OpKind::Register && ins.op0_register() == dest
        && ins.op1_register() == source
}

fn writes_register(ins: &Instruction, register: Register, info: &mut InstructionInfoFactory) -> bool {
    info.info(ins).used_registers().iter().any(|used| {
        used.register().full_register() == register
            && matches!(used.access(), OpAccess::Write | OpAccess::CondWrite
                | OpAccess::ReadWrite | OpAccess::ReadCondWrite)
    })
}

fn command_slot_target(pe: &Pe, table: usize, slot: usize) -> Option<usize> {
    pe.bytes(table + slot, 8)
        .and_then(|bytes| usize::from_le_bytes(bytes.try_into().ok()?).checked_sub(pe.base))
}

fn command_predicate(pe: &Pe, table: usize, slot: usize) -> Value {
    let Some(target) = command_slot_target(pe, table, slot) else {
        return Value::Null;
    };
    let constant = match pe.bytes(target, 3) {
        Some(b"\xb0\x01\xc3") => Some(true),
        Some(b"\x32\xc0\xc3" | b"\x33\xc0\xc3" | b"\xb0\x00\xc3") => Some(false),
        _ => None,
    };
    json!({"slotOffset":slot,"targetRva":target,"constant":constant})
}

fn reviewed_command_body_flow(pe: &Pe, native: &Value) -> Option<Value> {
    if reviewed_lotus_web_command_dispatch(pe, native).is_none()
        || !reviewed_body_header(pe)
        || !reviewed_post_transport(pe)
        || !calls_target(pe, 0x17f9fb7, 0xf2c780)
        || !calls_target(pe, 0x17f9fc3, 0xad9840)
        || !calls_target(pe, 0x17f9fdb, 0x42ff10)
        || !calls_target(pe, 0x16885cd, 0xf9f0b0)
    {
        return None;
    }

    // RBP = RSP + 0x100 after the prologue. The finalizer writes at
    // writer + 0x430, which is the same address as the submitted RBP + 0x3a0.
    let windows: &[(usize, &[u8])] = &[
        (0x17f9ee6, b"\x48\x8d\xac\x24\xf0\xfb\xff\xff\x48\x81\xec\x10\x05\x00\x00"),
        (0x17f9faa, b"\x48\x8d\x4c\x24\x70"),
        (0x17f9fbc, b"\x33\xd2\x48\x8d\x4c\x24\x70"),
        (0x17f9fc8, b"\x48\x8b\x07\x48\x8d\x54\x24\x70\x48\x8b\xcf\xff\x50\x28\x48\x8d\x4c\x24\x70"),
        (0x430588, b"\x49\x8d\x95\x30\x04\x00\x00"),
        (0x17fa011, b"\x48\x8d\x95\xa0\x03\x00\x00"),
        (0x16885a1, b"\x48\x8b\xea"),
        (0x16885bf, b"\x4c\x8b\xc5"),
        (0x22d466, b"\x41\xf6\x46\x48\x04\x0f\x84\xa8\x01\x00\x00"),
    ];
    windows.iter().all(|&(site, bytes)| pe.bytes(site, bytes.len()) == Some(bytes))
        .then(|| json!({
            "serializerSlotOffset":0x28, "serializerCallRva":0x17f9fd3,
            "writerInitializerCallRva":0x17f9fc3, "initializedHeaderLength":"key-size + 9",
            "writerFinalizerCallRva":0x17f9fdb, "writerBodyFieldOffset":0x430,
            "bridgeSubmitRva":0x17fa03f, "bridgeEnqueueCallRva":0x16885cd,
            "whenBodyPreserved":native_method_when_body_preserved(),
            "whenBodyEmptyAndForcePostClear":{"method":"GET","emptyBodyFlagBranchRva":0x22d466,
                "getOptionCallRva":0x22d628},
            "scope":"pinned native flow with a successfully finalized nonempty body at setup"
        }))
}

fn command_receiver_copy(
    pe: &Pe,
    start: usize,
    call: usize,
    after: &[Instruction],
    store: &Instruction,
    receiver: Register,
) -> Option<u64> {
    use Register::RCX;
    if !matches!(receiver, Register::RBX | Register::RBP | Register::RSI | Register::RDI
        | Register::R12 | Register::R13 | Register::R14 | Register::R15)
    {
        return None;
    }
    let mut info = InstructionInfoFactory::new();
    let before: Vec<_> = pe.decode(start, call).collect();
    if !before.iter().all(|ins| ins.flow_control() == FlowControl::Next)
        || !after.iter().take_while(|ins| ins.ip() < store.ip()).all(|ins| {
            ins.flow_control() == FlowControl::Next && !writes_register(ins, receiver, &mut info)
        })
    {
        return None;
    }
    let copy = before.iter().rev().find(|ins| {
        writes_register(ins, RCX, &mut info) || writes_register(ins, receiver, &mut info)
    })?;
    (register_copy(copy, RCX, receiver) || register_copy(copy, receiver, RCX)).then(|| copy.ip())
}

// Follow the incoming output pointer across the straight-line service base
// setup and decoder. Later query appends are outside this evidence.
fn command_url_output(pe: &Pe, writer: usize, decoder: usize) -> Option<(usize, usize)> {
    use Register::{RAX, RCX, RDX};
    let (owner, _) = pe.owner(decoder)?;
    if owner != writer || !calls_target(pe, decoder, 0x764a60) {
        return None;
    }
    let mut aliases = Set::from([RDX]);
    let mut info = InstructionInfoFactory::new();
    let mut getter = None;
    let mut base = None;
    for ins in pe.decode(writer, decoder) {
        match ins.flow_control() {
            FlowControl::Call | FlowControl::IndirectCall => {
                let target = ins.near_branch_target();
                match target {
                    0x1d1b30 if ins.ip() == 0x178c6fc => {}
                    0 if ins.ip() == 0x178c713 && pe.bytes(0x178c704, 18)
                        == Some(b"\x48\x8b\xc8\x48\x8b\x10\x4c\x8b\x8a\xb8\x00\x00\x00\x33\xd2\x41\xff\xd1") => {}
                    0x1741f50 if getter.is_none() && pe.bytes(ins.next_ip() as usize, 3)
                        == Some(b"\x48\x8b\xd0") => getter = Some(ins.ip() as usize),
                    0x3004f0 if getter.is_some() && base.is_none() && aliases.contains(&RCX) => {
                        base = Some(ins.ip() as usize);
                    }
                    _ => return None,
                }
                aliases.retain(|register| !matches!(register, Register::RAX | Register::RCX
                    | Register::RDX | Register::R8 | Register::R9 | Register::R10 | Register::R11));
                if target == 0x3004f0 {
                    aliases.insert(RAX);
                }
            }
            FlowControl::Next => {
                let copy = ins.op_count() == 2 && ins.op0_register().size() == 8
                    && aliases.contains(&ins.op1_register())
                    && register_copy(&ins, ins.op0_register(), ins.op1_register());
                aliases.retain(|&register| !writes_register(&ins, register, &mut info));
                if copy {
                    aliases.insert(ins.op0_register());
                }
            }
            _ => return None,
        }
    }
    if aliases.contains(&RCX) { getter.zip(base) } else { None }
}

pub(super) fn reviewed_stats_service(pe: &Pe, native: &Value) -> Value {
    if native["executableSha256"] != REVIEWED_EXE {
        return json!({"status":"unreviewed-build"});
    }
    if !calls_target(pe, 0x13ed66f, 0xf7a750)
        || !calls_target(pe, 0x13ed67a, 0x3004f0)
        || !calls_target(pe, 0x13ed6b3, 0x764a60)
        || !calls_target(pe, 0x17bdbef, 0x2bd4a0)
        || !native["encodedRoutes"]["paths"]["view.php"].as_array().into_iter().flatten()
            .any(|row| row["callRva"] == 0x13ed6b3 && row["routeTerminator"] == "?")
    {
        return json!({"status":"reviewed-builder-evidence-unavailable"});
    }
    let field_offset = 0x84;
    let Some(tables) = cbc_routes::reviewed_service_base_tables(pe, field_offset) else {
        return json!({"status":"decoder-unavailable"});
    };
    json!({"status":"reviewed-builder","builderRva":0x13ed610,
        "serviceGetterRva":0xf7a750,"recordFieldOffset":field_offset,"baseTables":tables,
        "relativePath":"view.php","decoderCallRva":0x13ed6b3,"candidateSubmitRva":0x17bdbef,
        "scope":"observed virtual implementation; runtime receiver and selected service open"})
}

pub(super) fn reviewed_dns_transfer(pe: &Pe, native: &Value) -> Value {
    if native["executableSha256"] != REVIEWED_EXE {
        return json!({"status":"unreviewed-build"});
    }
    let diagnostic = b"Failed to encode DoH packet [%d]";
    let calls = [
        (0x1e0ae5e, 0x1e0b9f0),
        (0x1e0aeb5, 0x1e0b9f0),
        (0x1e0bae4, 0x1dd4890),
    ];
    let matches = calls.iter().all(|&(site, target)| {
        pe.at(site)
            .is_some_and(|ins| ins.is_call_near() && ins.near_branch_target() == target)
    });
    if !matches
        || pe.bytes(0x24a8890, diagnostic.len()) != Some(diagnostic)
        || !pe.at(0x1e0ba4b).is_some_and(|ins| {
            ins.is_ip_rel_memory_operand() && ins.ip_rel_memory_address() == 0x24a8890
        })
        || pe.bytes(0x1e0bad0, 5) != Some(b"\xba\x12\x27\x00\x00")
    {
        return json!({"status":"evidence-unavailable"});
    }
    json!({"status":"classified","purpose":"dns-over-https","urlOptionCallRva":0x1e0bae4,
        "resolverUrlFieldOffset":0x868,"queryCallRvas":[0x1e0ae5e,0x1e0aeb5],
        "scope":"reviewed direct resolver calls"})
}

pub(super) fn reviewed_irc_socket(pe: &Pe, native: &Value) -> Option<Value> {
    let send_site = 0x19ff30;
    let send = &native["submissionInventory"]["ordinaryImportFrontier"]["ws2_32.dll!#19"];
    if native["executableSha256"] != REVIEWED_EXE
        || !send["directSites"].as_array()?.iter().any(|row| row["siteRva"] == send_site)
        || pe.c_string(0x20e5fc0) != Some("Irc")
        || pe.c_string(0x20e5fc8) != Some("/Lotus/Language/Menu/Chat_ConnectingError")
        || !pe.at(0x1212da0).is_some_and(|ins| {
            ins.is_ip_rel_memory_operand() && ins.ip_rel_memory_address() == 0x20e5fc0
        })
        || !calls_target(pe, 0x1212dc7, 0xd2ea20)
        || !calls_target(pe, 0x1212ec9, 0xd0c910)
        || pe.bytes(0x1212eb0, 11)
            != Some(b"\x48\x8d\x05\xc9\xae\xf8\xfe\x48\x89\x42\x08")
        || pe.bytes(0x19fb08, 7) != Some(b"\x49\x8d\x9f\xa0\x00\x00\x00")
        || pe.bytes(0x19fe70, 7) != Some(b"\x49\x8b\x97\xa8\x00\x00\x00")
        || pe.bytes(0x19fee0, 4) != Some(b"\x48\x8d\x58\x18")
        || pe.bytes(0x19ff26, 10) != Some(b"\x49\x8b\x4f\x78\x45\x33\xc9\x44\x8b\xc7")
    {
        return None;
    }

    Some(json!({
        "classification":"irc-chat","workerRva":0x19dd80,"initializerRva":0x1212cc0,
        "workerName":"Irc","workerNameReferenceRva":0x1212da0,
        "workerRegistrationRva":0x1212eb7,"threadStartCallRva":0x1212ec9,
        "outboundQueueOffset":0xa0,"queueNodeStringOffset":0x18,
        "socketOffset":0x78,"winsockSendRva":send_site,"secureSendDispatchRva":0x19ff21,
        "scope":"observed IRC worker setup and outgoing queue; runtime server selection and other socket users remain open"
    }))
}

pub(super) fn reviewed_gameplay_service_flow(pe: &Pe, native: &Value) -> Value {
    if native["executableSha256"] != REVIEWED_EXE {
        return json!({"status":"unreviewed-build"});
    }
    let getter = 0x1741f50;
    let decoder = 0x3004f0;
    let is_call = |site, callee| calls_target(pe, site, callee);
    if !is_call(0x1741f65, 0x19d9920)
        || !is_call(0x22d3ea, 0x1dd4890)
        || pe.bytes(0x22d3e5, 5) != Some(b"\xba\x12\x27\x00\x00")
        || native["submissionInventory"]["gameplaySubmission"]["status"]
            != "recorded-gameplay-submission"
    {
        return json!({"status":"reviewed-transport-evidence-unavailable"});
    }
    let Some(tables) = cbc_routes::reviewed_service_base_tables(pe, 4) else {
        return json!({"status":"reviewed-decoder-evidence-unavailable"});
    };
    let lua_wrapper = 0x19ab620;
    let lua_binding_record = 0x2096a00;
    let lua_wrapper_address = (pe.base as u64 + lua_wrapper as u64).to_le_bytes();
    let lua_binding = (pe.bytes(lua_binding_record, 8) == Some(&0xc6458bf3u64.to_le_bytes())
        && pe.bytes(lua_binding_record + 8, 8) == Some(lua_wrapper_address.as_slice())
        && is_call(0x19ab661, getter)
        && pe.bytes(0x19ab666, 8) == Some(b"\x48\x8b\xd0\x48\x8d\x4c\x24\x30")
        && is_call(0x19ab66e, decoder)
        && pe.bytes(0x19ab673, 10)
            == Some(b"\x48\x8d\x54\x24\x30\x48\x8d\x4c\x24\x20")
        && is_call(0x19ab67d, 0xd4a7a0)
        && pe.bytes(0x19ab69d, 5) == Some(b"\x48\x8d\x54\x24\x20")
        && is_call(0x19ab6a5, 0x18b4280))
    .then(|| {
        json!({"bindingHash":"c6458bf3","bindingRowRva":lua_binding_record,
            "wrapperRva":lua_wrapper,"getterCallRva":0x19ab661,
            "decoderCallRva":0x19ab66e,"pushStringCallRva":0x19ab6a5,
            "result":"serviceBase","activeBaseState":"runtime-selection-and-bootstrapper-inputs-open"})
    });
    let stack_lea = |site, register| {
        let ins = pe.at(site)?;
        (ins.mnemonic() == Mnemonic::Lea
            && ins.op0_register() == register
            && matches!(ins.memory_base(), Register::RSP | Register::RBP)
            && ins.memory_index() == Register::None)
            .then(|| (ins.memory_base(), ins.memory_displacement64()))
    };
    let reviewed = [
        (0x48fd65, 0x48fd72, 0x48fe7d, "nemesis.php"),
        (0x4b2f4e, 0x4b2f5b, 0x4b2f9b, "heartbeat.php"),
        (0xb419a5, 0xb419b2, 0xb41a9a, "removeIgnoredUser.php"),
        (0x119f142, 0x119f14f, 0x119f25b, "updateMOTD.php"),
        (0x18b6abe, 0x18b6acb, 0x18b6b90, "removeFriend.php"),
    ];
    let mut cases = Vec::new();
    let mut unavailable = Vec::new();
    let reviewed_header = reviewed_body_header(pe);
    let reviewed_post_transport = reviewed_post_transport(pe);
    for (base, append, submit, path) in reviewed {
        let method_row = native["queuedMethodTrace"]["calls"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["submitRva"] == submit && row["decodedQueuePaths"] == json!([path]));
        let stack_argument = stack_lea(append - 5, Register::RCX);
        if let Some(method) = method_row.filter(|_| {
            is_call(base, getter)
                && pe.bytes(base + 5, 3) == Some(b"\x48\x8b\xd0")
                && is_call(append, decoder)
                && is_call(submit, REVIEWED_BRIDGE)
                && stack_argument.is_some()
                && stack_argument == stack_lea(submit - 5, Register::RCX)
        }) {
            let writer_sites = match submit {
                0x4b2f9b => Some((0x4b2efb, 0x4b2f2c, 0x4b2f8f)),
                0xb41a9a => Some((0xb41a3d, 0xb41a6f, 0xb41a8d)),
                0x119f25b => Some((0x119f1f7, 0x119f238, 0x119f24f)),
                0x18b6b90 => Some((0x18b6a76, 0x18b6a9f, 0x18b6b84)),
                _ => None,
            };
            let writer = writer_sites.and_then(|(init, call, load)| {
                let (base, writer) = stack_lea(call - 4, Register::RCX)
                    .or_else(|| stack_lea(call - 5, Register::RCX))?;
                let (body_base, body) = stack_lea(load, Register::RDX)?;
                let delta = if base == body_base {
                    0
                } else {
                    let frame = stack_frame_offset(pe, method["producerRva"].as_u64()? as usize)?;
                    if base == Register::RBP {
                        frame
                    } else {
                        -frame
                    }
                };
                if !is_call(call, 0x42ff10) || (writer as i64) + delta + 0x430 != body as i64 {
                    return None;
                }
                let mut evidence = json!({"writerCallRva":call,"writerRva":0x42ff10,
                    "bodyArgumentRva":load,"writerOutputOffset":0x430,
                    "payloadLengthState":"unresolved"});
                if reviewed_header && is_call(init, 0xad9840)
                    && (stack_lea(init - 4, Register::RCX) == Some((base, writer))
                        || stack_lea(init - 5, Register::RCX) == Some((base, writer)))
                {
                    evidence["initialHeader"] = json!({"writerInitCallRva":init,
                        "sizeFormula":"key-size-plus-9","lengthSetCallRva":0x10877a7,
                        "finalOutputStoreRva":0x774624});
                }
                Some(evidence)
            });
            let mut case = json!({"relativePath":path,"producerRva":method["producerRva"],
                "baseGetterCallRva":base,"baseDecodeAppendCallRva":append,"submitRva":submit,
                "urlStackOffset":stack_argument.map(|(_, offset)| offset),
                "bodyWriter":writer,"possibleMethods":method["possibleMethods"],
                "methodState":method["methodState"],"authorityState":"selected-service-base-at-runtime"});
            if reviewed_post_transport && case["bodyWriter"]["initialHeader"].is_object() {
                case["nativeMethodWhenBodyPreserved"] = native_method_when_body_preserved();
            }
            let applet_method = (pe.base as u64 + 0x1133cf0).to_le_bytes();
            if submit == 0x119f25b
                && pe.c_string(0x228bb30) == Some("DedicatedServerApplet")
                && pe.bytes(0x90f42, 7) == Some(b"\x48\x8d\x0d\xb7\xff\xb1\x01")
                && is_call(0x90f6e, 0x10e9170)
                && pe.bytes(0x1bb0f44, 10)
                    == Some(b"\x48\x8d\x05\x85\xae\x6d\x00\x48\x89\x03")
                && pe.bytes(0x228be90, 8) == Some(applet_method.as_slice())
                && is_call(0x11341e2, 0x119ef70)
            {
                case["reviewedCaller"] = json!({"type":"/Lotus/Types/Game/DedicatedServerApplet",
                    "methodRva":0x1133cf0,"producerCallRva":0x11341e2,
                    "scope":"reviewed caller; full reachability unresolved"});
            }
            cases.push(case);
        } else {
            unavailable.push(submit);
        }
    }
    json!({
        "status":"recorded-gameplay-service-flow",
        "scope":"reviewed direct native producers before bootstrapper rewriting",
        "serviceBase":{"getterRva":getter,"initializerRva":0x19d9920,
            "selectorStringRva":0x2709558,"recordStride":0x304,"recordDataOffset":4,
            "alternateSelectorOffset":0x4a0,"tables":tables},
        "reviewedLuaBaseBinding":lua_binding,
        "requestView":{"setupRva":0x22d2c0,"urlOffset":0,"bodyOffset":0x38,
            "urlOption":10002,"urlOptionCallRva":0x22d3ea},
        "cases":cases,"unavailableReviewedSites":unavailable,
        "activeBaseState":"runtime-selection-and-bootstrapper-inputs-open"
    })
}

fn calls_target(pe: &Pe, site: usize, target: u64) -> bool {
    pe.at(site).is_some_and(|ins| ins.is_call_near() && ins.near_branch_target() == target)
}

fn reviewed_body_header(pe: &Pe) -> bool {
    calls_target(pe, 0xad98aa, 0x1087650)
        && pe.bytes(0x108778c, 5) == Some(b"\x49\x8d\x5c\x24\x09")
        && calls_target(pe, 0x10877a7, 0x6d2a10)
        && calls_target(pe, 0x43058f, 0x774310)
        && pe.bytes(0x774624, 4) == Some(b"\x41\x0f\x11\x06")
}

fn reviewed_post_transport(pe: &Pe) -> bool {
    calls_target(pe, 0x774559, 0x1cb3d10)
        && calls_target(pe, 0x77457a, 0x1cb3b00)
        && pe.bytes(0x7745ad, 3) == Some(b"\x48\x2b\xf7")
        && calls_target(pe, 0x7745b7, 0x6d2a10)
        && pe.bytes(0xf9f19d, 7) == Some(b"\xc7\x43\x28\x01\x00\x00\x00")
        && calls_target(pe, 0xf9f1a8, 0xd76d00)
        && calls_target(pe, 0x178c19a, 0x22d2c0)
        && pe.bytes(0x22d424, 5) == Some(b"\x41\x83\x7e\x10\x00")
        && pe.bytes(0x22d464, 2) == Some(b"\x74\x0b")
        && calls_target(pe, 0x22d612, 0x1dd4890)
}

fn native_method_when_body_preserved() -> Value {
    json!({"method":"POST",
        "condition":"successful serialization preserves its initialized nonempty header through HTTP setup",
        "finalLengthSetRva":0x7745b7,"queueBodyCopyRva":0xf9f1a8,
        "postFieldsOptionCallRva":0x22d612})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delimiter_evidence_is_site_specific_and_cannot_clear_an_alias() {
        let native =
            json!({"encodedRoutes":{"paths":{"a.php":[{"callRva":3,"routeTerminator":"?"}]}}});
        assert_eq!(
            pathname_evidence(&native, 3, "a.php", true)["blockers"],
            json!(["reference-count-write-alias"])
        );
        assert_eq!(
            pathname_evidence(&native, 4, "a.php", false)["blockers"],
            json!(["path-boundary-unproven"])
        );
    }
    #[test]
    fn a_joined_path_requires_a_delimiter_at_every_decoder() {
        let native = json!({"encodedRoutes":{"paths":{"a.php":[
            {"callRva":3,"routeTerminator":"?"},
            {"callRva":4}
        ]}}});
        let binding = constructor_flow::RouteBinding {
            decoders: Set::from([3, 4]),
            path: "a.php".into(),
            ..Default::default()
        };
        let evidence = binding_pathname_evidence(&native, &binding);
        assert_eq!(evidence["decoderCallRvas"], json!([3, 4]));
        assert_eq!(evidence["blockers"], json!(["path-boundary-unproven"]));
        assert_eq!(evidence["delimiterAtDecoder"], false);
    }

    #[test]
    fn only_a_known_force_bit_proves_one_method() {
        assert_eq!(method_options(Some(4)), ["POST"]);
        assert_eq!(method_options(Some(6)), ["POST"]);
        assert_eq!(method_options(Some(2)), ["GET", "POST"]);
        assert_eq!(method_options(None), ["GET", "POST"]);
    }
}
