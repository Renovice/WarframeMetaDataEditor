use super::*;

fn array(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn rows(value: &Value) -> impl Iterator<Item = (&str, &Value)> {
    value
        .as_object()
        .into_iter()
        .flat_map(|map| map.iter().map(|(key, value)| (key.as_str(), value)))
}

type Sites = Map<String, Value>;

fn site(sites: &mut Sites, kind: &str, address: &Value, evidence: Value) {
    if let Some(address) = address.as_u64() {
        sites.insert(format!("{kind}:{address:#x}"), evidence);
    }
}

fn endpoint_inventory(native: &Value, review: Option<&Value>) -> Value {
    let mut paths = Map::<String, Vec<Value>>::new();
    let mut add = |path: &str, kind: &str, source: &Value| {
        let path = path.split(['?', '#']).next().unwrap_or(path);
        let path = path.strip_prefix("/api/").unwrap_or(path);
        paths
            .entry(path.into())
            .or_default()
            .push(json!({"kind":kind,"source":source}));
    };
    let encoded = &native["encodedRoutes"];
    for (kind, evidence) in [
        ("native-decoded", &encoded["paths"]),
        (
            "native-assembled-candidate",
            &encoded["assembledPathCandidates"],
        ),
        (
            "native-flow-decoded",
            &encoded["controlFlowRecovery"]["pathCandidates"],
        ),
    ] {
        for (path, sources) in rows(evidence) {
            add(path, kind, sources);
        }
    }
    for row in review
        .into_iter()
        .flat_map(|r| array(&r["endpointLiterals"]))
    {
        if let Some(path) = row["literal"].as_str() {
            add(path, "installed-file-literal", row);
        }
    }
    for row in array(&native["queuedMethodTrace"]["calls"]) {
        for path in array(&row["decodedQueuePaths"]).filter_map(Value::as_str) {
            add(path, "queue-argument", row);
        }
        for lead in array(&row["decoderLeads"]) {
            if let Some(path) = lead["path"].as_str() {
                add(
                    path,
                    "decoder-in-producer",
                    &json!({
                        "decoderCallRva":lead["decoderCallRva"],"submitRva":row["submitRva"],
                        "producerRva":row["producerRva"]
                    }),
                );
            }
        }
        if let Some(path) = row["referenceCountPathCandidate"]["path"].as_str() {
            add(path, "queue-candidate", row);
        }
        if let Some(path) = row["virtualUrlWriterCandidate"]["path"].as_str() {
            add(path, "virtual-url-writer-candidate", row);
        }
        if let Some(path) = row["receiverWriteCandidate"]["path"].as_str() {
            add(path, "receiver-write-candidate", row);
        }
        if let Some(path) = row["helperPathLead"]["path"].as_str() {
            add(path, "gameplay-shared-builder", row);
        }
        for path in array(&row["composedPathLead"]["paths"]).filter_map(Value::as_str) {
            add(path, "gameplay-composed-path", row);
        }
    }
    for row in array(&native["cbcRouteArguments"]) {
        if let Some(path) = row["path"].as_str() {
            add(path, "decoded-native-queue-argument", row);
        }
    }
    for row in array(&native["submissionInventory"]["queueIngress"]["bodylessReferences"]) {
        if let Some(path) = row["helperPathLead"]["path"].as_str() {
            add(path, "bodyless-shared-builder", row);
        }
        if let Some(path) = row["literalPathLead"]["path"].as_str() {
            add(path, "bodyless-plain-path", row);
        }
        for (field, kind) in [("queuePathEvidence", "bodyless-queue-argument"),
            ("queuePathCandidate", "bodyless-queue-candidate"),
            ("virtualPathCandidate", "bodyless-virtual-builder")] {
            if let Some(path) = row[field]["relativePath"].as_str() {
                add(path, kind, &row[field]);
            }
        }
        for candidate in array(&row["queuePathAlternatives"]["paths"]) {
            if let Some(path) = candidate["relativePath"].as_str() {
                add(path, "bodyless-branch-candidate", candidate);
            }
        }
    }
    json!({"distinctPathKeys":paths.len(),"paths":paths,"apiPrefixGrouped":true})
}

fn request_site_checklist(native: &Value) -> Value {
    let trace = &native["queuedMethodTrace"];
    let mut groups = Map::<String, Vec<&Value>>::new();
    for row in array(&trace["calls"]) {
        let group = if array(&row["decodedQueuePaths"]).next().is_some() {
            if array(&row["pathnameEvidence"]["blockers"]).next().is_some() {
                "pathname-boundary-open"
            } else if array(&row["possibleMethods"]).count() != 1 {
                "method-open"
            } else {
                "method-and-relative-path-recovered"
            }
        } else if row["referenceCountPathCandidate"].is_object() || row["virtualUrlWriterCandidate"].is_object()
            || row["receiverWriteCandidate"].is_object() || row["helperPathLead"].is_object()
            || row["composedPathLead"].is_object() {
            "candidate-path"
        } else if array(&row["decoderLeads"]).next().is_some() {
            "decoder-lead-unbound"
        } else {
            "path-unrecovered"
        };
        groups.entry(group.into()).or_default().push(row);
    }
    let counts: Map<_, _> = groups.iter().map(|(key, rows)| (key, rows.len())).collect();
    let mut by_producer = Map::<u64, Vec<u64>>::new();
    for row in groups
        .get("path-unrecovered")
        .into_iter()
        .chain(groups.get("decoder-lead-unbound"))
        .flatten()
    {
        if let (Some(producer), Some(submit)) =
            (row["producerRva"].as_u64(), row["submitRva"].as_u64())
        {
            by_producer.entry(producer).or_default().push(submit);
        }
    }
    let mut ranked: Vec<_> = by_producer.into_iter().collect();
    ranked.sort_by_key(|(producer, submits)| (std::cmp::Reverse(submits.len()), *producer));
    let missing_by_producer: Vec<_> = ranked.into_iter().map(|(producer, submits)|
        json!({"producerRva":producer,"count":submits.len(),"submitRvas":submits})).collect();
    json!({
        "scope":"direct calls to the reviewed gameplay request bridge",
        "traceStatus":trace["status"],"bridgeRva":trace["bridgeRva"],
        "clientCoverage":"incomplete","counts":counts,"groups":groups,"missingPathsByProducer":missing_by_producer
    })
}

fn coverage_progress(native: &Value, checklist: &Value, transport_sites: usize) -> Value {
    let submission = &native["submissionInventory"];
    let queue = &submission["queueIngress"];
    let bodyless = queue["bodylessReferences"].as_array().map(|references| {
        let mut reviewed_path_leads = 0;
        let mut bound_paths = 0;
        let mut conditional_paths = 0;
        let mut unbound_decoder_leads = 0;
        let mut runtime_url_sources = 0;
        let mut no_path_lead = 0;
        for row in references {
            if row["queuePathEvidence"]["delimiterAtDecoder"] == true {
                bound_paths += 1;
            } else if row["helperPathLead"].is_object() || row["literalPathLead"].is_object() {
                reviewed_path_leads += 1;
            } else if row["queuePathEvidence"].is_object() || row["queuePathCandidate"].is_object()
                || row["virtualPathCandidate"].is_object() || row["queuePathAlternatives"].is_object() {
                conditional_paths += 1;
            } else if array(&row["decoderLeads"]).next().is_some() {
                unbound_decoder_leads += 1;
            } else if !row["urlSource"].is_null() {
                runtime_url_sources += 1;
            } else {
                no_path_lead += 1;
            }
        }
        json!({"directTransfers":references.len(),"reviewedPathLeads":reviewed_path_leads,
            "boundRelativePaths":bound_paths,"conditionalPathCandidates":conditional_paths,
            "runtimeUrlSources":runtime_url_sources,
            "unboundDecoderLeads":unbound_decoder_leads,"noPathLead":no_path_lead})
    });
    let commands = &queue["lotusWebCommandWriters"];
    let command_progress = commands["sameRangeDecoderLeadsByWriterRva"].as_object().map(|writers| {
        let distinct_paths: Set<_> = writers.values().flat_map(array)
            .filter_map(|row| row["path"].as_str()).collect();
        json!({"candidateInstallations":commands["installations"].as_array().map(Vec::len),
            "candidateWriters":writers.len(),
            "writersWithDecoderLeads":writers.values().filter(|v| array(v).next().is_some()).count(),
            "distinctPathLeads":distinct_paths.len()})
    });
    json!({
        "wholeClient":{"status":"incomplete","endpointDenominator":null,"percentage":null},
        "transportBoundary":{"recordedSites":transport_sites,"status":"incomplete",
            "nativeLoaderStatus":submission["dynamicLoaderFlow"]["status"],
            "delayImportResolverStatus":submission["delayImportResolver"]["status"],
            "winHttpCacheFlowStatus":submission["winHttpCacheFlow"]["status"],
            "gameplaySubmissionStatus":submission["gameplaySubmission"]["status"]},
        "families":{
            "directGameplayBridge":{
                "traceStatus":checklist["traceStatus"],
                "sites":native["queuedMethodTrace"]["calls"].as_array().map(Vec::len),
                "dispositions":checklist["counts"]
            },
            "bodylessQueue":bodyless,
            "lotusWebCommand":command_progress,
            "luaWebBindings":queue["reviewedLuaWebBindings"].as_array().map(|bindings| {
                json!({"reviewedNativeWrappers":bindings.len(),"luaCallSites":null})
            })
        }
    })
}

fn service_prefix_matches(tables: &Value, prefix: &str) -> bool {
    let bases: Vec<_> = array(tables)
        .flat_map(|table| array(&table["entries"]))
        .collect();
    !bases.is_empty() && bases.iter().all(|entry| {
        entry["baseUrl"].as_str().is_some_and(|url| {
            url.split_once("://").and_then(|(_, rest)| rest.split_once('/'))
                .is_some_and(|(host, path)| !host.is_empty() && path == prefix)
        })
    })
}

fn compare_route(path: String, row: &Value, method_evidence: &Value, routes: &Map<&str, &Value>) -> Value {
    let fallback = format!("ALL {path}");
    let methods: Vec<_> = array(&row["possibleMethods"]).filter_map(Value::as_str).map(|method| {
        let key = format!("{method} {path}");
        let registration = routes.get(key.as_str()).or_else(|| routes.get(fallback.as_str()));
        json!({"method":method,"literalRegistration":registration})
    }).collect();
    let registered = methods.iter().filter(|method| !method["literalRegistration"].is_null()).count();
    let registration_state = match (registered, methods.len()) {
        (_, 0) => "method-unresolved",
        (0, _) => "no-candidate-method-registered",
        (matched, total) if matched == total => "all-candidate-methods-registered",
        _ => "some-candidate-methods-registered",
    };
    json!({"submitRva":row["submitRva"],"stockPath":path,
        "reviewedCaller":row["reviewedCaller"],"nativeMethodWhenBodyPreserved":method_evidence,
        "methodState":row["methodState"],"methods":methods,
        "literalRegistrationState":registration_state})
}

fn reviewed_route_comparison(native: &Value, routes: &Map<&str, &Value>) -> Value {
    let flow = &native["submissionInventory"]["gameplayServiceFlow"];
    let mut cases = Vec::new();
    if flow["status"] == "recorded-gameplay-service-flow"
        && service_prefix_matches(&flow["serviceBase"]["tables"], "api/")
    {
        for row in array(&flow["cases"]) {
            if let Some(path) = row["relativePath"].as_str() {
                cases.push(compare_route(format!("/api/{path}"), row, &row["nativeMethodWhenBodyPreserved"], routes));
            }
        }
    }
    for row in array(&native["queuedMethodTrace"]["calls"]) {
        let lead = &row["composedPathLead"];
        if service_prefix_matches(&lead["stockServiceBaseTables"], "stats/") {
            for path in array(&lead["paths"]).filter_map(Value::as_str) {
                cases.push(compare_route(format!("/stats/{path}"), row, &lead["nativeMethodWhenBodyPreserved"], routes));
            }
        }
    }
    let queue = &native["submissionInventory"]["queueIngress"];
    if let Some(method) = queue["bodylessMethod"]["nativeMethod"].as_str() {
        for row in array(&queue["bodylessReferences"]) {
            for (field, prefix, path_state) in [
                ("reviewedServicePath", "api/", "bound-to-bodyless-queue"),
                ("virtualPathCandidate", "stats/", "virtual-receiver-unresolved"),
            ] {
                let path = &row[field];
                if service_prefix_matches(&path["baseTables"], prefix) {
                    if let Some(relative) = path["relativePath"].as_str() {
                        let method_row = json!({"submitRva":row["siteRva"],"possibleMethods":[method],
                            "methodState":"reviewed-native-bodyless-setup"});
                        let mut case = compare_route(format!("/{prefix}{relative}"), &method_row, &Value::Null, routes);
                        case["pathState"] = json!(path_state);
                        cases.push(case);
                    }
                }
            }
        }
    }
    if cases.is_empty() {
        return json!({"status":"service-prefix-unverified"});
    }
    json!({"status":"scoped-comparison","scope":"reviewed stock service cases against literal OpenWF registrations",
        "caseCount":cases.len(),"cases":cases})
}

pub(super) fn build(
    native: &Value,
    coverage: &Value,
    review: Option<&Value>,
    coverage_hash: &str,
) -> Value {
    let mut transports = Sites::new();
    if native["status"] == "located" {
        site(
            &mut transports,
            "bootstrapper-http-boundary",
            &native["boundaryRva"],
            json!({
                "source":"validated-bootstrapper-signature","rva":native["boundaryRva"],"methodState":"unresolved","pathState":"unresolved"
            }),
        );
    }
    for (name, import) in rows(&native["transportImports"]) {
        for call in array(&import["directSites"]) {
            let method = &call["literalVerbArgument"];
            site(
                &mut transports,
                name,
                &call["siteRva"],
                json!({
                    "source":"decoded-import-reference","import":name,"rva":call["siteRva"],
                    "functionRva":call["functionRva"],"transfer":call["transfer"],"literalMethod":method,
                    "methodState":if method.is_null() { "unresolved-at-this-site" } else { "literal-argument" },
                    "pathState":"unresolved"
                }),
            );
        }
    }

    let mut edges = Sites::new();
    for layer in array(&native["directCallLayers"]).chain(array(&native["importDirectCallLayers"]))
    {
        for edge in array(layer) {
            site(
                &mut edges,
                "direct-call",
                &edge["siteRva"],
                json!({
                    "source":if edge["transfer"] == "leaf-tail-jump" { "decoded-leaf-tail-jump" } else { "decoded-direct-call" },"rva":edge["siteRva"],"callerRva":edge["callerRva"],"calleeRva":edge["calleeRva"]
                }),
            );
        }
    }
    for reference in array(&native["codeAddressReferences"]) {
        site(
            &mut edges,
            "code-address-reference",
            &reference["siteRva"],
            json!({
                "source":"decoded-function-address-reference","rva":reference["siteRva"],
                "functionRva":reference["functionRva"],"addressTakenRva":reference["referencedFunctionRva"],
                "dispatchState":"unresolved"
            }),
        );
    }
    for (function, refs) in rows(&native["addressTaken"]) {
        for reference in array(refs) {
            site(
                &mut edges,
                "data-address-reference",
                reference,
                json!({
                    "source":"function-pointer-in-data","rva":reference,"addressTakenRvaHex":function,
                    "dispatchState":"unresolved"
                }),
            );
        }
    }
    let encoded = &native["encodedRoutes"];
    let flow = &encoded["controlFlowRecovery"];
    let mut constructors = Sites::new();
    for (path, records) in rows(&encoded["paths"]) {
        for record in array(records) {
            site(
                &mut constructors,
                "decoder-call",
                &record["callRva"],
                json!({
                    "source":"local-decoder-argument-trace","rva":record["callRva"],"functionRva":record["functionRva"],
                    "literalPath":path,"methodState":"unresolved","transportLink":"unresolved"
                }),
            );
        }
    }
    for (path, records) in rows(&flow["pathCandidates"]) {
        for record in array(records) {
            site(
                &mut constructors,
                "decoder-call",
                record,
                json!({
                    "source":"control-flow-decoder-trace","rva":record,"literalPath":path,
                    "methodState":"unresolved","transportLink":"unresolved"
                }),
            );
        }
    }
    for (path, records) in rows(&encoded["assembledPathCandidates"]) {
        for record in array(records) {
            if let Some(address) = record.as_u64() {
                let key = format!("assembly:{address:#x}");
                let row = constructors.entry(key).or_insert_with(|| {
                    json!({
                        "source":"assembled-path-candidates","rva":record,"pathCandidates":[],
                        "methodState":"unresolved","transportLink":"unresolved"
                    })
                });
                if let Some(paths) = row["pathCandidates"].as_array_mut() {
                    paths.push(json!(path));
                }
            }
        }
    }

    let inventory = endpoint_inventory(native, review);
    let mut observed = Map::new();
    let mut observed_without_offline_path = Map::<&str, Vec<&str>>::new();
    let route_index: Map<_, _> = array(&coverage["routes"])
        .filter_map(|row| Some((row["methodPath"].as_str()?, row)))
        .collect();
    let route_comparison = reviewed_route_comparison(native, &route_index);
    let reviewed_stock_paths: Set<_> = array(&route_comparison["cases"])
        .filter(|case| case["pathState"] != "virtual-receiver-unresolved")
        .filter_map(|case| case["stockPath"].as_str()).collect();
    for row in array(&coverage["observedHistory"]).filter_map(Value::as_str) {
        let Some((method, path)) = row.split_once(' ') else {
            continue;
        };
        let literal = path.strip_prefix("/api/").unwrap_or(path);
        let inventory_key = literal.split(['?', '#']).next().unwrap_or(literal);
        let offline_sources = &inventory["paths"][inventory_key];
        let reviewed_stock_path = reviewed_stock_paths.contains(path);
        if offline_sources.is_null() && !reviewed_stock_path {
            observed_without_offline_path.entry(path).or_default().push(method);
        }
        let contains = |object: &Value| object.get(path).is_some() || object.get(literal).is_some();
        let fallback = format!("ALL {path}");
        observed.insert(row, json!({
            "source":"historical-openwf-logs","method":method,"effectivePath":path,
            "serverLiteralRegistration":route_index.get(row).or_else(|| route_index.get(fallback.as_str())),
            "nativePathLiteral":contains(&encoded["paths"]) || contains(&flow["pathCandidates"]),
            "nativePathAssemblyCandidate":contains(&encoded["assembledPathCandidates"]),
            "reviewedStockPath":reviewed_stock_path,
            "nativeDecodedQueueArgument":array(&native["cbcRouteArguments"]).any(|r| r["path"] == literal || r["path"] == path),
            "offlinePathEvidenceKinds":array(offline_sources).filter_map(|source| source["kind"].as_str()).collect::<Set<_>>(),
            "clientBuildAttribution":"unverified", "nativeMethodBinding":"unresolved"
        }));
    }

    let checklist = request_site_checklist(native);
    let progress = coverage_progress(native, &checklist, transports.len());
    json!({
        "schemaVersion":1,"status":"incomplete",
        "scope":"Windows x64 gameplay HTTP routes served by OpenWF",
        "inputs":{
            "executableSha256":native["executableSha256"],"serverRouteAndObservationReportSha256":coverage_hash,
            "localRewriteInputs":native["localRewriteInputs"],
            "packagesSha256":review.map(|r| &r["packagesSha256"]),
            "luaTocSha256":review.map(|r| &r["luaTocSha256"]),
            "luaCacheSha256":review.map(|r| &r["luaCacheSha256"])
        },
        "counts":{"transportSites":transports.len(),"edgeSites":edges.len(),
            "constructorSites":constructors.len(),"observedMethodPaths":observed.len()},
        "submissionInventory":native["submissionInventory"],"luaEntryInventory":{"scannedBodies":review.map(|r| &r["luaBodies"]),"pathLiteralCount":review.and_then(|r| r["endpointLiterals"].as_array()).map(Vec::len),"nativeCommandTokenCount":coverage["nativeCommands"].as_object().map(|m| m.len()),"nativeBindingState":"unresolved"},"transportSites":transports,"edgeSites":edges,"constructorSites":constructors,"virtualTableInstallations":native["virtualTableInstallations"],
        "callbackDispatchCandidates":native["callbackDispatchCandidates"],"cacheFetchDispatch":native["cacheFetchDispatch"],
        "requestProducerCandidates":native["requestProducerCandidates"],
        "cbcRouteArguments":native["cbcRouteArguments"],
        "queuedMethodTrace":native["queuedMethodTrace"],
        "requestSiteChecklist":checklist,
        "coverageProgress":progress,
        "reviewedRouteComparison":route_comparison,
        "endpointInventory":inventory,
        "curlConfigurationCandidates":native["curlConfigurationCandidates"],
        "unresolvedConstructorSites":flow["unresolvedSites"],
        "constructorCallerWorklist":flow["callerWorklist"],
        "observedMethodPaths":observed,
        "historicalOfflinePathGaps":{
            "scope":"historical paths without matching offline path evidence; build and origin are unverified",
            "distinctPaths":observed_without_offline_path.len(),
            "methodsByPath":observed_without_offline_path
        },
        "openProofObligations":[
            "Pin loaded modules, runtime service inputs and bootstrapper.",
            "Close indirect dispatch and scan remaining transports.",
            "Resolve method, service and path together at reachable transport sites.",
            "Attribute historical observations to a build and request origin.",
            "Independently verify the reachable request graph and recompute its route set."
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coverage_progress_keeps_family_leads_out_of_the_client_denominator() {
        let native = json!({"submissionInventory":{"queueIngress":{
            "bodylessReferences":[
                {"helperPathLead":{"path":"a.php"},"decoderLeads":[{"path":"a.php"}]},
                {"decoderLeads":[{"path":"a.php"}]}, {},
                {"queuePathAlternatives":{"paths":[{"relativePath":"b.php"},{"relativePath":"c.php"}]}}
            ],
            "lotusWebCommandWriters":{
                "installations":[{}, {}, {}],
                "sameRangeDecoderLeadsByWriterRva":{"1":[{"path":"a.php"}],
                    "2":[{"path":"a.php"}],"3":[]}
            }
        }}});
        let progress = coverage_progress(&native, &Value::Null, 3);
        assert_eq!(progress["wholeClient"]["endpointDenominator"], Value::Null);
        assert_eq!(progress["families"]["bodylessQueue"], json!({"directTransfers":4,
            "reviewedPathLeads":1,"boundRelativePaths":0,"conditionalPathCandidates":1,
            "runtimeUrlSources":0,"unboundDecoderLeads":1,"noPathLead":1}));
        assert_eq!(progress["families"]["lotusWebCommand"], json!({"candidateInstallations":3,
            "candidateWriters":3,"writersWithDecoderLeads":2,"distinctPathLeads":1}));
        assert_eq!(progress["families"]["luaWebBindings"], Value::Null);
    }

    #[test]
    fn path_and_log_method_cannot_close_a_request() {
        let native = json!({"executableSha256":"same","encodedRoutes":{"paths":{
            "test.php":[{"callRva":10},{"callRva":20}]
        }},"queuedMethodTrace":{"calls":[{
            "possibleMethods":["GET","POST"],
            "composedPathLead":{
                "paths":["weekly.php"],"stockServiceBaseTables":[{"entries":[{"baseUrl":"https://example.test/stats/"}]}]
            }
        }]}});
        let coverage = json!({
            "observedHistory":["POST /api/test.php","POST /stats/weekly.php","POST /api/weekly.php"],
            "routes":[{"methodPath":"ALL /api/test.php"},{"methodPath":"POST /stats/weekly.php"}]
        });
        let ledger = build(&native, &coverage, None, "hash");
        assert_eq!(ledger["status"], "incomplete");
        assert_eq!(ledger["counts"]["constructorSites"], 2);
        let row = &ledger["observedMethodPaths"]["POST /api/test.php"];
        assert_eq!(row["nativePathLiteral"], true);
        assert_eq!(
            row["serverLiteralRegistration"]["methodPath"],
            "ALL /api/test.php"
        );
        assert_eq!(row["nativeMethodBinding"], "unresolved");
        let row = &ledger["observedMethodPaths"]["POST /stats/weekly.php"];
        assert_eq!(row["reviewedStockPath"], true);
        assert_eq!(row["nativeMethodBinding"], "unresolved");
        assert_eq!(ledger["historicalOfflinePathGaps"]["methodsByPath"], json!({}));
        assert_eq!(
            ledger["observedMethodPaths"]["POST /api/weekly.php"]["reviewedStockPath"],
            false
        );
        assert_eq!(
            ledger["reviewedRouteComparison"]["cases"][0]["literalRegistrationState"],
            "some-candidate-methods-registered"
        );
    }
}
