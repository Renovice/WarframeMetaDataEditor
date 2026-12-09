# Current-client pre-launch review

SUPPORTED. On executable 2026.10.28.09.54 the scan decoded 468,773 package types and read 5,481 B.Font Lua bodies. The scan found 54 quest-key candidates, 47 own ChainStages fields, 12 own PrereqQuest fields and eight own PrereqScript bindings. The five distinct script paths resolved to current cache bodies. Tau Prologue A, B and C all reference CheckPrerequisites, with distinct bound metadata. Source evidence is in updater/runs/20261202-194820-e74b5477f645ff52/prelaunch-review.json.

SUPPORTED. Scanning the executable and package definitions alone yielded zero PHP literals; adding the Lua bodies yielded eight. Three basenames match static apiRouter paths. Method, host and actual activity are unproven from these literals.

SUPPORTED. Preview created 99 vendor manifests and 23,550 admitted items. The active snapshot comparison showed zero vendor changes, one added item and five changed items. Validator reported zero errors and warnings. Release build and all 12 existing self-tests passed. In a disposable server directory apply rejected a changed target, accepted the matching target, and rollback restored the prior SHA-256.

INCONCLUSIVE. This run measures one installed build. It does not establish Tau release coverage, actual player eligibility, or whether server-only endpoints and rewards can be recovered. The server already has a login catch-up mechanism in questService.ts. A local prerequisite alone does not establish that DE delivers the quest via that mechanism.

SUPPORTED. Seven current quest keys produced direct-delivery options after excluding scripted and rank requirements in the target or its decoded ancestors. Separate reviewed previews for Jade Shadows Part 2 and the Dragon Quest used runs 20261202-195305-e74b5477f645ff52 and 20261202-195501-e74b5477f645ff52. audit-reviewed-quest-delivery.mjs passed five cases on each with disposable MongoDB, including quest completion response, repeated eligible login, ineligible login, owned key and pending inbox. The first experiment revealed a redundant attempted grant for Jade: its normal completion reward already delivers that key. The server now lets normal reward acquisition produce the single client delta in that case. No live account tested.

SUPPORTED. A current-game rescan against a disposable server with a modified Deimos Conservation vendor produced both sides of the diff and retained the selected custom price 1234567. The updater Release build, 12 self-tests, server typecheck and npm run verify passed. No Tau release build tested.

SUPPORTED. The December 2 current-build scan at updater/runs/20261202-200326-e74b5477f645ff52/endpoint-coverage.json found 243 registered method/path pairs across api.ts and arbiter.ts, 53 with historical request lines. All parsed historical pairs matched those routers. Eight literal PHP names appeared across 5,481 Lua modules; three distinct names matched four server method/path pairs. The executable contained 44 SWIG command names; nine registered method/path pairs had exact command-stem name candidates, with no full native command-name token matched in Lua. INCONCLUSIVE for full endpoint coverage: POST /api/heartbeat.php appeared on 184 historical log lines despite neither a matching PHP literal nor a matching native command name. Existing logs are local traffic evidence, not a build-specific list of all requests. Current configuration contained zero activated updater quest rules, alongside four hand-written login catch-up rules.

SUPPORTED. Automatic login/completion rules are proposed only for newly discovered eligible quest keys. Current-build prelaunch scan 20261202-200846-e74b5477f645ff52 found no new keys relative to the embedded baseline. A synthetic new-build regression test covers first discovery, existing keys, unsupported script gates, repeated scans, explicit removal and preservation of the active dictionary for accurate diffing.
December 3. Same-build scan 20261203-080056-e74b5477f645ff52 compared against the December 2 coverage report. All 44 native command names and the Lua endpoint literal rows were unchanged. No new quest deliveries were proposed. Release build clean; 14/14 self-tests, including simulated native command addition/removal and missing baseline coverage.

SUPPORTED. December 3 run 20261203-081308-e74b5477f645ff52 found one validated bootstrapper HTTP boundary signature, one direct caller and a code address reference to the caller. Chained x64 unwind data identifies the parent function of the signature site. The native map includes 355 referenced diagnostic strings, of which 120 had no current server route-name match. The text Updating session (heartbeat) has a decoded code reference. Its correspondence to POST /api/heartbeat.php remains INCONCLUSIVE. A same-build repeat yielded zero diagnostic changes. Tests covered reference log rotation, new and removed native diagnostic text and incomplete native analysis. No game launch or client modification.

## Rust endpoint scanner port

SUPPORTED. The updater Release build and publish bundle run openwf-native-endpoints.exe. Scan 20261203-142625-e74b5477f645ff52 matched every field of the saved 20261203-082646-e74b5477f645ff52 report apart from the comparison itself. Comparing those runs reported no added or removed encoded paths or diagnostics. Both recovered 239 paths and 355 diagnostic strings. An offline run on executable 2026.08.19.11.06 recovered 237 paths, matching the prior count. All 14 updater self-tests passed.

INCONCLUSIVE. The scanner still inventories a bounded set of native constructors. Heartbeat has historical traffic and diagnostic evidence. Its native URL construction and client-side method remain unresolved.

## Native transport and observed route coverage

SUPPORTED. Run 20261203-143122-e74b5477f645ff52 identifies one direct WinHttpOpenRequest import call at RVA 0x49ff09. Its verb argument references the UTF-16 GET literal. One direct WinHttpSendRequest site also resolves. The WinHTTP call passes a separately constructed path, so this evidence does not establish a method for the 239 encoded route strings. The transport inventory is limited to direct references through the selected Windows HTTP imports.

SUPPORTED. The Rust report matches 49 of 53 historical method/path pairs to encoded client path literals. Four have no encoded path match, including heartbeat. The private bootstrapper explicitly constructs /api/logout.php in main.cpp, so its appearance in OpenWF logs is not sufficient evidence for a stock native logout constructor. All historical methods retain their log provenance.

INCONCLUSIVE. No exhaustive route table has been identified. The report still has 42 unresolved encoded constructor calls alongside dynamic path assembly and indirect transport paths. Heartbeat's native method and path pairing is unproven independently of the server logs.

## Native constructor control flow

SUPPORTED. The previous scan dropped constants at branches and limited tracing to 48 preceding instructions. The Rust fallback follows direct branches and chained unwind fragments, retaining only values that agree at joins. Run 20261203-143716-e74b5477f645ff52 examined all 42 previous unresolved decoder calls and classified 33. Thirty recovered printable non-route text and three yielded path candidates. Add and remove friend were already in the encoded map. The new logout.php candidate is at RVA 0x1401c4a. An independent objdump check traced xmm6 from RVA 0x2119eb0 to the decoder buffer and applying the immediate key at RVA 0x1401c24 produced logout.php?. The stock client contains that literal in native request-building code. Actual use of that path and the method at this site remain INCONCLUSIVE. The original 239-path scan and diagnostics retained parity. Release build clean, 14 updater tests and one Rust join test passed.

INCONCLUSIVE. Nine constructor calls remain unresolved. Some take data from caller registers, others depend on calls or indirect branches. Heartbeat was absent from the recovered paths. The current pass models local native control flow. It leaves interprocedural value flow and other transports open.

## Saved stack pointers and heartbeat diagnostic

SUPPORTED. Run 20261203-144609-e74b5477f645ff52 recognizes the MSVC prologue that saves the entry stack pointer in R11. Two decoder calls then resolve as printable strings. The updater now classifies 35 of the 42 original misses. Seven remain in its worklist, across three containing functions with one decoded direct caller apiece. The prior 239 encoded paths and three control-flow path candidates are unchanged.

REFUTED. The diagnostic Updating session (heartbeat) is insufficient to identify heartbeat.php. Its next session-request call at RVA 0xeff3c targets RVA 0x3dfeb0, which constructs updateSession.php? at RVA 0x3e0004. Independent objdump and XOR of the referenced constants reproduce the path. Do not equate this message with the separately observed POST /api/heartbeat.php. Its native constructor remains INCONCLUSIVE.

SUPPORTED, manual evidence. Two residual wrappers receive caller-built byte arrays. Disassembly at RVA 0x1422ecb passes a buffer whose first ten bytes decode to Ignoring followed by a colon and space. At RVA 0x142302e the caller materializes the first byte as 0xe6 and the wrapper XORs it with 0xec for a newline. At RVA 0x141e07f the source SIMD blocks decode to a printable IRC diagnostic. These are research findings outside the updater's 35 automatic classifications. The remaining coverage work includes byte-at-a-time helper summaries, indirect call targets and request sinks outside the current inventory.

Verification. Release build clean, 14 updater self-tests and the Rust join test passed. The full preview scan preserved all previous path evidence and recorded the diagnostic-to-callee result.

## Request ledger implementation

SUPPORTED. Run 20261203-145057-e74b5477f645ff52 produced a deterministic ledger with 3 discovered transport sites, 2 call or address-reference sites, 355 constructor evidence sites, and 53 historical method/path pairs. The ledger pins the executable, B.Font cache and TOC, Packages.bin and the server route and observation report. A repeat Rust scan against the same inputs produced an identical ledger. The existing map still has seven unresolved decoder calls. Heartbeat has historical traffic while logout has both historical traffic and native path evidence. Neither observation establishes its native method binding.

INCONCLUSIVE. This first ledger records the evidence available from current analyses. Discovery of indirect transports and loaded modules, closing each method and path at its sink and independent checking are still open. Release build clean, 14 updater tests and both Rust tests passed. The full offline scan had zero validation errors or warnings.

## Request ledger evidence verifier

SUPPORTED. Run 20261203-145401-e74b5477f645ff52 checked 355 constructor call instructions, two edge records and three transport records against the executable. The separate verify-ledger command checked the B.Font hashes and reproduced the ledger. Negative checks rejected a modified constructor address, an invented path at a valid call site, and the August executable in place of the pinned October executable. Release build clean, 14 updater tests and both Rust tests passed. The full offline scan had zero validation errors or warnings.

INCONCLUSIVE. Recorded-site validation is separate from route completeness. The replay uses the same Rust extractor. Unseen indirect edges, runtime inputs, and the native heartbeat.php method/path binding remain open. No certificate was issued.

## HTTP worker registration and libcurl configuration

SUPPORTED. Run 20261203-145737-e74b5477f645ff52 ties the HTTP worker address at RVA 0x178be60 to a store at 0x19e9bdd in a callback object at offset +8. The adapter at 0x587fd0 reads that same offset and tail-jumps through it. The registration call at 0x19e9beb leads through 0xd0c910 and 0x1c13610 to a decoded CreateThread import site at 0x1c13680. The scanner follows chained Windows unwind fragments to find the registration routine's call at 0xd0ca25. The report retains this as a candidate chain because context object identity and thread-start argument flow still require validation.

SUPPORTED. The shared HTTP boundary calls the same configuration function at 0x1dd4890 with URL option 10002, POSTFIELDS option 10015 and HTTPGET option 80. The constants match the local libcurl header and each is traced from an EDX assignment in the same straight-line instruction span. They mark a URL and method-selection boundary. They do not prove the verb of any individual endpoint.

INCONCLUSIVE. The scanner still needs request object provenance and method/path pairing through the asynchronous worker. No new endpoint is claimed. Release build clean, 14 updater tests and both Rust tests passed. The full offline scan had zero validation issues and verify-ledger reproduced the added evidence.
