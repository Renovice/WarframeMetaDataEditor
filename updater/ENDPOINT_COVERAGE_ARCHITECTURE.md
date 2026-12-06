# Endpoint coverage certification for the OpenWF updater

## Decision

Certify a pinned client build by tracing every in-scope HTTP request backward from its transport boundary. Use the existing Rust scanner and Lua tracer to produce an inventory and evidence, then check it with a separate Rust verifier. A certificate requires a closed request graph and a resolved method and route for every reachable request case.

## Scope

The first target is the installed Windows x64 client and the gameplay service surface that OpenWF handles. Pin the executable, loaded game code and modules, Lua cache, client configuration, bootstrapper build, and the inputs that affect service selection. Use the original game request before the bootstrapper rewrites it as client-side evidence. Record the effective destination after rewriting so the verifier can check the corresponding OpenWF route. Attribute requests created by the bootstrapper to that component.

Define a route as an HTTP method and logical service path. Preserve path case and delimiters unless the router's behavior justifies normalization. Exclude query values from route identity while accounting for query selectors that choose a different server operation. Record a path template as complete only when its fixed segments and variable domains are established. CDN assets, launcher traffic, platform SDK calls and the OpenWF administrative UI are outside the first gameplay certificate. An exclusion requires evidence that a path belongs outside the scope. Any reachability or configuration assumption belongs in the certificate. If a legal input can supply arbitrary API URLs, publish the input source and request constraints. Exact endpoint enumeration remains open for that input.

## What must be proven

| Check | Evidence needed |
|---|---|
| Transport boundary | Enumerate the request sinks reachable from pinned code, including imports, indirect calls, registered callbacks, native Lua bindings and any separate HTTP transport. Track unresolved dispatch, dynamically loaded code and undecoded reachable code explicitly. |
| Request construction | For each reachable sink and call context, resolve the method, service and path or a fully specified template. Follow relevant branches, table lookups, string decoders and concatenation. Any excluded branch needs evidence of unreachability or out-of-scope behavior. |
| Reconciliation | Account for every scoped observed client request in the inventory or by source attribution. An observed request missing from the static inventory invalidates closure. Gameplay exercises serve as checks against the model and can reveal omitted transports. |
| Server support | Check each proven method and effective path against OpenWF dispatch, including route mounts and patterns. A matching route establishes dispatch coverage. Request and response semantics, progression and inventory effects need separate compatibility checks. |

The denominator is the set of reachable method and route pairs produced by the closed request graph. First close every reachable request case, then deduplicate the resulting pairs. Counts of server routes, strings, recognized decoder calls and observed traffic are supporting measurements. Until the graph is closed, report counts and unresolved sites without a total-coverage percentage. A finite, fully resolved inventory can be certified even when some routes still need an OpenWF handler.

## Implementation order

1. **Build the request ledger.** Extend the updater's Rust report so each sink, indirect edge and constructor has a stable record, an evidence location in the pinned build and a status. Start at the bootstrapper's validated game HTTP boundary and Windows HTTP imports. Follow dynamic imports, virtual dispatch, callback registration and other send paths that the build exposes. Use stock Lua and the Rust tracer to connect script calls to native bindings. Track bootstrapper-created requests at their construction sites.
2. **Trace backward from the sinks.** Reuse the encoded-string extractor and direct-branch value tracer. Extend them where the ledger shows missing evidence. Follow arguments through wrappers, callback targets and string builders. Preserve the method, service and path together across branches so one branch's method cannot be paired with another branch's path. Preserve unresolved input provenance. Treat offsets as build-specific evidence.
   Use REA with seeded functions to inspect the caller groups Rust surfaces. Record the producer, competing writes or resets, and the consuming call together. The reviewed WinHTTP record is one example. It links the asset-cache URL record to the connection and request handles while preserving runtime configuration and unenumerated path values as open.
3. **Check the ledger independently.** Verify pinned hashes, instruction sites, direct and resolved indirect edges, covered successors, string decoding and method/path evidence. Recompute the route set from the request cases. Reject a certificate with an uncovered reachable edge, an unresolved request field, an unchecked exclusion, or an observed in-scope contradiction. Keep activation separate from certification so an incomplete endpoint inventory can still accompany a catalog preview.
4. **Compare builds.** Preserve the previous report. A new build needs a fresh boundary and input check. Reuse an individual trace only when the verifier confirms its code, data dependencies and dispatch context are unchanged. Report new routes and unresolved cases before launch. Fold later local runtime observations into the same report. Prefer existing server logs and the existing bootstrapper request boundary for targeted runtime tracing.

## Acceptance checks

- The verifier reproduces the route set from the pinned input and closes every reachable request case in scope. The inventory and OpenWF dispatch coverage each name their denominator.
- A deliberately hidden route, changed method, unresolved indirect edge and unbounded URL input each expose an incomplete or stale certificate. A changed client hash invalidates the previous build's certificate.
- The verifier explains the dynamic leaderboard paths and distinguishes the native updateSession.php constructor from the historically observed heartbeat.php request. Any claimed recovery of the latter includes its own constructor and method evidence.
- Two scans of identical inputs yield the same proof status and route inventory. Historical or unattributed requests retain their provenance.

## Current evidence

**SUPPORTED.** The current Rust preview recovered 239 encoded paths and three additional call-site candidates, one of which adds the logout.php literal to the evidence. The latest constructor pass classified 35 of 42 previously unresolved decoder calls. The stock client diagnostic Updating session (heartbeat) leads to a call containing updateSession.php.

**REFUTED.** The session heartbeat diagnostic by itself establishes a native constructor for the separately observed POST /api/heartbeat.php. The 53 historical method/path pairs also cannot supply a denominator for client reachability.

**INCONCLUSIVE.** Seven decoder calls remain automatically unresolved. Indirect transport and dispatch closure, the native heartbeat.php constructor, and complete client-side method and path coverage still require evidence. The current build therefore has an inventory with open proof obligations.

Evidence is in the updater run 20261203-144609-e74b5477f645ff52 and the component's prelaunch review findings.
