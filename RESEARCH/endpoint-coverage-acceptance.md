# When the offline updater may claim all gameplay API endpoints are accounted for

## Claim

For one identified Windows client build, in the declared configuration, every HTTP request the client can send to the gameplay API has a method and route covered by the published client inventory. The inventory is derived before launch from installed files. A separate result states whether the configured OpenWF server registers a matching handler for every route.

Count an endpoint by logical service, HTTP method and effective route pattern. Preserve path case, mount prefixes, encoding and any query discriminator used for routing. Different item IDs may share one pattern only with evidence that they occupy a parameter of the same route. Multiple call sites may use one endpoint. An endpoint existing on the server says nothing about whether the client calls it.

## Evidence required for a pass

| Gate | Required evidence | Blocks a pass |
| --- | --- | --- |
| 1. Pin the inputs | Record hashes of the executable, relevant DLLs, bootstrapper if active, script/cache indexes and bodies, configuration, and scanner version. Specify supported modes, service selection, and whether the claim covers requests before or after rewriting. Account for all modules or scripts the configuration can load, including deferred loads. | A missing body, unknown plugin or downloaded code can affect request generation and its behavior has no proven bound. |
| 2. Establish the complete submission boundary | Inventory every network mechanism available to reachable client code. Show how each can carry gameplay requests or prove why it cannot. Cover native libraries, dynamically resolved imports, indirect calls, callbacks, queued workers, script-to-native bridges and alternate transports. Link exclusions such as launcher updates or asset downloads to evidence for their destination and purpose. | One known HTTP bridge, lists of route strings, or counts of imports alone cannot establish this boundary. Any unclassified mechanism that could send a gameplay request keeps the gate open. |
| 3. Account for every producer | Starting from every in-scope send boundary, trace backward across functions, queue entries and modules. Record callers, indirect targets, producers and the evidence for each edge. At branches retain every feasible alternative. Document the reason for pruning an unreachable edge. A sound overapproximation is acceptable for discovery. | An unresolved edge, alias, callback or queue writer that could introduce a different method, service or route. |
| 4. Resolve the request that is actually sent | For each reachable producer, bind service selection, method and effective path together at submission. Follow decoding, formatting, mutations, body-dependent methods, redirects and rewriting where applicable. Record branch conditions to avoid inventing combinations. Preserve input provenance for dynamic parameters. | A nearby literal, a candidate based on reference counts, a possible method paired by guesswork, or an unconstrained external value that can choose a new route. A wildcard covering arbitrary paths cannot close this gap. |
| 5. Reconcile every site with the inventory | Every in-scope send alternative points to an inventory entry. Every entry claimed as a real endpoint has evidence of a feasible producer and input condition. Duplicate callers link to the same entry. Keep conservative candidates separately. | An uncovered send alternative blocks completeness. An unproven candidate blocks a claim that the inventory is exact if included as a real endpoint. |
| 6. Verify independently and offline | Deliver a machine-readable ledger keyed by input hashes, module and code location or script prototype. An independently implemented check must validate the boundary enumeration and graph evidence against the pinned files, recompute the endpoint set, and produce the same result. Test that removing a boundary, omitting a branch, or changing a relevant input invalidates the certificate. | Replaying the same incomplete list, comparing against existing server routes, or seeing no missing routes during play cannot establish completeness. |

## Decision rule

**PASS** requires all six gates, zero unaccounted send alternatives, and zero unresolved inputs or edges that could add a route. An unresolved detail may remain only with evidence that every possible value yields the same already-accounted-for endpoint set. A build may have a complete symbolic route inventory even when individual resource IDs vary.

**INCONCLUSIVE** applies whenever a gate lacks evidence. If server-delivered configuration, code or redirects can independently introduce arbitrary endpoints, a complete inventory for unrestricted operation cannot be established from the installation alone. Specify the narrower configuration for which the inputs can be bounded, or report the dependency as open.

**REFUTED** applies to a particular inventory when a reproducible in-scope request falls outside it. A new build or changed configuration invalidates the prior certificate until the gates pass again. Neither a percentage of known callers nor a confidence estimate substitutes for this decision.

## Separate OpenWF compatibility result

Compare the certified inventory against the effective server router after mounting and rewriting. Check method, route parameters, route order, and any dispatch discriminator. Report matched handler, missing handler, or ambiguous match for each entry. A generic fallback or 404 handler does not count. Registration coverage establishes dispatch only. Response format, authorization, inventory mutations and quest behavior require separate functional checks. This comparison can also run on a partial inventory if its result explicitly says so.

## Where the current evidence stops

The reviewed native scan examined 229 direct callers of one submission function. Five had traced paths and one of those also had a definite method. The additional 131 candidate sites depend on an unresolved alias question. Resolving that question advances gates 3 and 4 for this function. It cannot establish gate 2 for the client. The current whole-client verdict is **INCONCLUSIVE**.

Baseline evidence is in updater/runs/20261204-013432-e74b5477f645ff52/native-endpoint-map.json. The reference-count experiment is recorded in RESEARCH/findings.md.
