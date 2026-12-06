# Native gameplay HTTP path

Names here describe observed roles on executable SHA-256 da606ad07156e6b921250b49d0fee7ebcf834571410647c805fc9aaed176c19c. RVAs are build-specific. Keep names and verified facts in a provider-neutral map so Lua bindings and the endpoint scanner can refer to the same functions.

| RVA | Working name | Evidence |
| --- | --- | --- |
| 0x1741f50 | getGameplayServiceBase | Returns the base passed to the URL decoder. |
| 0x3004f0 | appendDecodedServiceBase | Writes the selected service prefix to the caller's URL object. |
| 0x764a60 | appendDecodedRoute | Appends encoded route text. |
| 0x1688580 | submitGameplayRequest | Forwards the request to 0xf9f0b0. |
| 0x17ba9e0 | submitAlternateGameplayRequest | Forwards to 0x238240. Verified producers include modular gameplay operations such as mission inventory update. |
| 0xf9f0b0 | enqueueGameplayRequest | Copies URL and body, stores flags and selector, and queues the record. |
| 0x238240 | enqueueAlternateGameplayRequest | Same URL, body, flags and selector offsets. Callback at +0x80 instead of +0x68. |
| 0x111bbd0 | pushRequestPointer | Both enqueue functions pass receiver+0x38 and the address of their request pointer. |
| 0x178be60 | drainReviewedGameplayQueue | Pops from the reviewed queue and passes request+0x18 to HTTP setup. |
| 0x22d2c0 | configureGameplayHttpTransfer | Uses URL option 10002 and configures GET or POST before transfer. |

## Coverage

SUPPORTED. Both ingress functions use the same insertion helper and record URL at +0x18, body at +0x50, flags at +0x60 and selector at +0xf8.

INCONCLUSIVE. Shared helper and member offsets do not prove queue-instance identity. The alternate receiver still needs to be linked to its drain worker. The complete set of gameplay mechanisms also remains open.

The Lua decompiler and native backend can run under one command and share this naming map. A pinned build can reuse saved decompilation evidence. A changed native binary still needs an analysis engine or a separately implemented native analysis pass, with build-specific facts revalidated.

Four REA/Ghidra decompilations and the name-only reconstruction are under artifacts/rea-gameplay-http-2026-12-04. The .c file is analysis pseudocode.

## Shared manager and worker

SUPPORTED. Both bridges call 0x19e9a30 and pass its returned manager to the enqueue function. The getter selects one of two cached manager slots using flags bit 0. On manager creation it captures the same manager pointer and worker routine 0x178be60 for the worker launcher. Both enqueue functions push to manager+0x38. This resolves convergence onto the same worker implementation for both bridges, with up to two manager instances. The worker passes the URL-bearing view at request+0x18 to 0x22d2c0. This result is scoped to the two verified ingress paths.
Installed IDA Pro 9.3 loaded Hex-Rays x64 in direct headless mode. The full PE auto-analysis did not produce pseudocode within the focused run and was stopped. No local REA IDA MCP registration was available. REA used the existing seeded Ghidra project for the actual exports.

## IDA provider configuration

REA now has a user-scoped IDA registration at %LOCALAPPDATA%/Renovice/rea-ida/ida-mcp.json. The isolated headless bridge is pinned to the upstream revision documented in REA's provider guide. New sessions use IDA by default. Local smoke test decompiled Windows where.exe at VA 0x140001300 as wmainCRTStartup through the IDA adapter. No IDA GUI database is required.
Follow-up. REA headless IDA also successfully decompiled Warframe VA 0x140238240. See artifacts/rea-gameplay-http-2026-12-04/alternate-queue-ida.json. Cold analysis of the executable takes several minutes in this mode.

## Four producers without a decoder lead in the prior report

| Submit RVA | Working interpretation | Evidence and remaining gap |
| --- | --- | --- |
| 0x15a8b0 | Submit trading request with revision | 0xa979d0 supplies the URL. The direct decode in this function appends "&revision=", which explains why a pathname-only filter returned nothing. |
| 0xe2bbc2 | Submit trading request with serialized payload | Calls the same helper with the stack object later passed to the queue. |
| 0x695505 | Submit leaderboard request | The producer appends "leaderboard", a selected suffix, then ".php?". Observed suffix assignments are Weekly and Archived. |
| 0x17fa03f | Submit request with virtual URL builder | Virtual slot +0x20 writes the URL stack object at 0x17f9f96. Caller wrapper obtains the receiver via 0x138e3b0. Concrete implementations remain open. |

The two leading branches of helper 0xa979d0 append "trading.php?". These observations concern construction before submission. The inventory already contains trading.php, leaderboardWeekly.php and leaderboardArchived.php. These traces add producer evidence to three sites and identify the remaining virtual producer. They do not establish whole-client coverage.
The fourth producer is reached from wrapper RVA 0x1b0f000. A table record at RVA 0x220bce0 contains numeric key 0xb28160ad and the wrapper at +8. The wrapper obtains a runtime receiver from 0x138e3b0, which decodes a tagged field and can return different object locations. The table record links an entry into the wrapper but does not bind the returned receiver or its URL-building method.
REA/IDA evidence for all four producers is stored in producer-*-ida.json under artifacts/rea-gameplay-http-2026-12-04. The first request including initialization took approximately 284 seconds. Three following decompilations took 0.46, 0.28 and 0.24 seconds. The session closed successfully.

## Additional queue ingress found through the virtual URL producer

SUPPORTED. The producer at 0x17f9ee0 has a second branch at 0x17fa0c1 that passes the same virtually written URL to enqueue routine 0x2bd4a0. This routine uses the shared manager getter 0x19e9a30, copies URL into request+0x18, writes selector 0 at +0x28 and submits at 0x2bd596 via 0x111bbd0. A separate whole-image instruction operand search identified 87 references to 0x2bd4a0 and seven to the shared queue insertion routine. See artifacts/rea-gameplay-http-2026-12-04/shared-queue-entry-references.txt. The queue insertion is a better search boundary than one of the producer bridges. References still require classification and URL data-flow checks.
Offline scanner reconciled at 87 direct transfers (86 calls and one verified leaf tail jump). 75 transfers have decoder leads for 62 distinct pathname strings. Twelve have no in-function lead. Adapter RVA 0x8b9320 forwards its incoming second argument as URL, clears flags, and tail-jumps at 0x8b932c. Its three absolute data references at 0x20f9450, 0x2119488 and 0x2119940 are verified pointer values. Their dispatch targets and upstream URL inputs remain unresolved. The packaged scanner output is queue-ingress-offline.json. Nine tests passed and release build was clean.

## Bodyless request follow-up

Seven of the 12 previously blank bodyless transfers now have reviewed pathname leads in the updater. Four use the trading URL builder at 0xa979d0, with decoder evidence for trading.php. Three append plain string pathnames setDojoURL, hubInstances and hub to service-provided bases. Those three names were absent from the previous 250-key inventory. The rebuilt report contains 253 pathname keys. Host and method classification remain open for the new entries.

The five remaining sites have these upstream gaps.

| Submit RVA | URL source examined |
| --- | --- |
| 0x8b932c | Incoming argument through leaf adapter. Three data pointers are known; no straightforward RTTI locator was recovered in the preceding table window. |
| 0x147ca67 | Incoming second argument is retained in RBP and submitted. The same value is copied into receiver+0x2ef8. The producer's address is stored at 0x75724a and passed as a callback at 0x1256e99. |
| 0x17bdbef | Stats producer uses virtual slot +0xd0 to write the local URL before submission. |
| 0x17fa0c1 | Shares the virtual URL writer at RVA 0x17f9f96 with the body-capable branch at RVA 0x17fa03f. |
| 0x1977b51 | Helper 0xe69c0 receives the URL output slot in R8 with selector 1. Its nested inputs need resolving. |

Evidence is in bodyless-no-lead-disassembly.txt and bodyless-remaining-xrefs.txt. The packaged scanner reproduced the reports offline, nine Rust tests passed, and the .NET release build finished without warnings or errors. Whole-client coverage remains incomplete.
The REA/IDA batch timed out during cold analysis at the configured 300-second deadline. REA reported incomplete cleanup and retained one temporary workspace; the worker processes later exited. REA/Ghidra fallback produced pseudocode for 0x147c9d0, 0x17bd9e0 and 0x1977a60 in bodyless-unresolved-ghidra.json. The argument traces above remain open.

## Additional queue producers

The offline scanner now reports three additional entry points that use the shared manager and queue insertion. The two direct callers of 0xeaa700 have getGuildAds.php and worldState.php decoder leads. The direct caller of 0x10dd7a0 appends a decoded query suffix containing fulfillment_status=CLAIMED to a value obtained at virtual slot +0x128. Its final authority and path are unresolved. The direct caller of bridge 0x5cbe90 supplies a Twitch entitlement URL, which the scanner records as third-party evidence. The bridge forwards to selector-2 request construction at 0x6aee50. The shared queue therefore carries both gameplay and external service traffic. Native scanner replay reproduced these results offline. All nine Rust tests passed and the release build was clean.

REA IDA configuration was backed up and the request timeout raised from the default five minutes to 15 minutes. This primarily affects the cold initialization of the private executable database.
The seventh insertion at RVA 0x125341d queues manager+0x18. The worker compares the dequeued item to that same address and exits before HTTP setup. Scanner now reports this queue stop marker separately. Rebuilt offline report still has 253 path keys.
Verified the 15-minute timeout with a single REA IDA session on the installed EXE. The first decompile took 303.12 seconds, past the old 300-second deadline. All ten targeted functions returned verified IDA pseudocode. Subsequent requests took 0.13–0.22 seconds each and close_binary completed successfully. See artifacts/rea-gameplay-http-2026-12-04/bodyless-ida-retry.json.
IDA narrows 0x1977b51 further. Helper 0xe69c0 passes argument selector 1 to 0x613ae0, rejects absence as expected String, and copies the returned string and length into the URL slot passed by the producer. This identifies an argument-driven URL rather than a local constructor. The binding name and possible caller values remain open. For 0x147ca67, IDA shows the callback registrar can immediately invoke its callback with the two registered arguments; alternate delayed dispatch still needs tracing.

The string-driven producer at 0x1977a60 has one absolute pointer hit in .rdata at RVA 0x209b4e8, immediately following numeric key 0xc93bae78 in a run of 16-byte key/pointer records. Direct namebase-key lookups in the Lua toolchain, SDK and readable Lua namebases found no match. The key algorithm, binding name and Lua argument values remain unverified.

REA's headless IDA client explicitly requests run_auto_analysis=true and releases its private database with save=false. IDA itself can persist its analysis. REA's attached IDA profile is the documented way to query an open, user-owned database while retaining the original executable hash check.

## Saved IDA analysis and REA attached mode

The saved database for this executable is under %LOCALAPPDATA%/Renovice/rea-ida/databases/<executable SHA-256>/Warframe.x64.exe.i64 (638115690 bytes). The supervisor saved it once from a hash-verified input copy. %LOCALAPPDATA%/Renovice/rea-ida-attached/Invoke-WarframeRea.ps1 starts IDA on the saved database when the loopback bridge is absent and directs REA to the attached provider. The default headless registration remains available separately. The launcher checks the installed executable hash to select the database, and REA independently checks that hash against IDA metadata. The attached provider uses an isolated IDA user directory and a process-local Qt shim setting.

Observed: 14.69 seconds from saved database reopen through the first decompilation at 0x140238240. A fresh REA invocation attached to the same database and decompiled 0x141977a60 in 2.11 seconds. Both outputs matched the installed executable SHA-256. The IDA instance remains available on 127.0.0.1:13337.

Follow-up on producer RVA 0x1977a60: attached IDA confirms the wrapper checks for two VM arguments. The reader at 0x613ae0 selects the first 16-byte VM argument slot by index 1. Wrapper then parses argument 2 separately and queues the copied argument 1 string as URL. This confirms Lua-stack provenance. The native registration key 0xc93bae78 still has no verified Lua identifier, so no pathname was recovered. Evidence: url-argument-0x*.json in the REA gameplay artifact folder.

### Attached IDA follow-up on the script-driven URL

Attached REA queried the saved Warframe database successfully in three new invocations. IDA found xrefs to producer 0x1977a60 at 0x209b4e8 and in .pdata at 0x2b6afac. The latter is unwind metadata. Raw .rdata inspection places the former in a contiguous group of 110 numeric-key/function-pointer rows at 0x209b2f0 through 0x209b9cf. Rehashing 95,954 identifier-shaped namebase strings using the documented U44 seed and finalizer gave seven matches within the table, including KBMControlsDisabled, GetStats, Disconnect and GetCrossPlatformUniquePlayerName. Readable Lua independently calls Engine.KBMControlsDisabled. This supports an Engine binding interpretation, but ownership has not been established for the whole table. The nearby unrelated wrapper key 0xb28160ad hashes to Execute under the same algorithm. Target key 0xc93bae78 still has no match. A sampled source-trace index contained 62 Engine callee names and none matched the target. No new endpoint path was recovered. Evidence: url-binding-xrefs-*.json and url-binding-table-xrefs.json in the REA gameplay artifact folder.

## Endpoint discovery worklist and player-stats decompilation

1. Enumerate request entry points and classify non-request queue traffic. Use curl URL and request-target setup, WinHTTP, Lua bindings, and the shared worker queue as separate checks. Record gaps that could bypass them.
2. Decompile producers with no path evidence. Read the URL argument backward to its source. For virtual calls, enumerate and verify concrete implementations. For Lua inputs, identify the binding and scan the cached scripts for call sites.
3. Model recurring builders in the offline scanner. Keep service, method, and route evidence tied to the same submission. Preserve explicit unresolved sources for a coverage check independent of discovered names.
4. Compare verified gameplay destinations with effective OpenWF registrations. The native inventory already contains 253 pathname keys. Entry, route and handler completeness are separate claims.

Attached IDA recovered six targeted functions. The stats completion callback at 0x142aec0 identifies player stats. IDA found two .rdata references to the stats producer at 0x17bd9e0. In the two candidate virtual tables, the +0xd0 URL writer points to purecall (0x1bfb7bc) and a concrete URL builder at 0x13ed610 respectively. The concrete implementation decodes a service base and appends the scanner's existing view.php literal at 0x13ed6b3. This yields a stats producer lead at submit 0x17bdbef. Runtime receiver reachability, service base selection, and whether there are other implementations still need verification. The Lua URL request callback at 0x1462160 passes a success flag and response string to a child script context. The binding name and URL values remain open. See request-followup-*.json and stats-url-target-*.json in the REA gameplay artifact folder.
The stats service getter at 0xf7a750 shares the initialization routine and base-table globals with gameplay. It returns table offset +0x84. The reviewed gameplay host decoding covers a different field, so those hosts cannot be inherited for view.php without decoding this field separately. Saved attached IDA pseudocode in stats-service-base-0x140f7a750.json.
Offline decoder now reads stats service base field +0x84 from the same pinned records while preserving the original gameplay +4 field. All seven stats records decoded to /stats/ on the production, test or dev API host. The concrete player-stats builder therefore constructs /stats/view.php, with runtime receiver still a separate check. See stats-service-flow.json. Nine Rust tests, release build and offline ledger replay passed. Whole-client coverage remains incomplete.
Read-only local server comparison: SpaceNinjaServer/src/app.ts mounts statsRouter at /stats and src/routes/stats.ts registers both GET and POST /view.php. The recovered path is already handled by this checkout.

### Bodyless adapter virtual table owners

Attached IDA xrefs linked the three candidate tables to their installing functions. Constructors at RVAs 0x9f3160, 0x19e82b0 and 0x19e8300 store vtable pointers to 0x20f9250, 0x2119288 and 0x2119740 at object offset zero, respectively. All three tables point to short adapter 0x8b9320 at slot +0x200. The adapter passes its incoming second argument as URL, third as callback, and clears flags before jumping to the bodyless queue entry. A linear whole-image LLVM pass recorded 1245 direct memory call/jump operands using offset +0x200. Most may be other interfaces. Use receiver provenance from these actual constructor stores to constrain the call sites, rather than matching by slot alone. Register-indirect transfers remain outside that operand census. No URL source or pathname was recovered for this adapter. Evidence in adapter-table-*.json, adapter-owner-*.json and adapter-slot200-dispatch-candidates.txt.

### Leaderboard service, body, and OpenWF registrations

2026-12-06. REA reopened the saved IDA database for the executable fingerprint at the top of this map. The reviewed producer builds `/stats/leaderboardWeekly.php` and `/stats/leaderboardArchived.php` from the service table at field `+0x84`. Both variants use the submit instruction at RVA `0x695505`. The table entries agree on `/stats/` across all seven records.

The producer initializes the serializer at `0x69534c`, calls its finalizer at `0x6954c1`, and loads the serializer output at offset `+0x430` into the bridge body argument at `0x6954e3`. The updater records POST when serialization preserves the initialized nonempty body through HTTP setup. Flags `2` leave the method dependent on payload length. The active service record, empty-body reachability, and method on live play remain open.

The route coverage report now reads the literal `statsRouter` mount in OpenWF and compares both exact leaderboard paths and both method candidates. The checkout registers all four pairs. The reviewed bootstrapper source preserves the underlying leaderboard path in the direct branch and restores it when unwrapping `/tls_proxy`. Five historical Weekly POST log lines corroborate the path seen by OpenWF. The logs lack attribution to this exact client executable.

Evidence includes the attached IDA `leaderboard-producer-*.json` and `leaderboard-body-*.json` records in `artifacts/rea-gameplay-http-2026-12-04` and the fresh comparison in `artifacts/leaderboard-route-comparison-2026-12-06`. The focused scan used the installed executable, local OpenWF route source, and historical logs. The release build had zero warnings and errors, all 14 updater self-tests and 10 Rust tests passed, and the verifier replay checked 355 constructor sites, eight edge sites and three transport sites. The overall endpoint denominator remains unknown. The direct bridge still has 90 unbound decoder leads among 229 sites, and the bodyless ingress has six transfers with no path lead among 87.

### Direct bridge URL argument follow-up

2026-12-06. On the same executable SHA-256, attached REA/IDA traced URL bytes across formatter calls. RVA `0x909920` formats the number into a local buffer and appends it with `0x1176a90`. The formatters at `0xfb2250` and `0x188ef60` append formatted bytes and optional padding using `0x13fab70` and `0x161ecd0`. All three return the destination and accept no other pointer argument. The Rust tracer can preserve the route prefix and ignore pointer-shaped values left in unused argument registers at these calls.

For the Steam packs producer, the URL is built in a local string, then a size-tag check selects either its inline bytes or its heap pointer. The C-string copy at `0x12bc1c8` creates the distinct stack string passed to the bridge at `0x12bc1e9`. The pinned service getter selects field `+0x104`, and all seven table entries have the stock prefix `/pay/`. The Rust report records `steamPacks.php` as a copied URL candidate. Reference-count pointer nonalias, the selected host, and the effective HTTP method remain unresolved.

The fresh scan processed the same 229 direct bridge sites. Seventeen of the 90 formerly unbound leads survived the formatter calls in the reference-count candidate pass. The Steam packs copy accounts for one additional candidate. All 18 still have the reference-count write alias blocker. This leaves 72 unbound decoder leads, 151 candidate sites, four sites with method unresolved, one method-and-relative-path site, and one site with no path lead. The bodyless ingress was outside this batch. The release build completed with zero warnings and errors, all 11 Rust tests passed, and ledger replay verified the recorded sites. See `artifacts/bridge-url-trace-2026-12-06` for the IDA evidence and scanner output.

### Callback pointer ownership in direct session requests

2026-12-06, same pinned executable. REA/IDA and an independent RIP-relative operand scan agree on 46 references to matching-service callback global `0x2788a10`. Six reviewed direct writes are in three functions. Five publish the image sentinel `0x27093a8`, also the initial value on disk. The sixth publishes the result of control-block allocator `0xc1db30` after initializing both counts. In the UpdateSession producer, load `0x3e00f0` supplies the pointer incremented at `0x3e0106` and captured for submit `0x3e0114`. Other reviewed producers load the callback from the object supplied by their wrapper, so the global's ownership evidence does not apply to their receiver fields. Indirect writes to the global and live behavior remain open.

The scanner now records the pointer load and callback write RVAs for all 152 reference-count path candidates, keeping both branches' loads when they reach the same URL binding. Tracking the matching-service global moved five sites into the candidate group, covering `hostSession.php`, `updateSession.php`, and three `joinSession.php` submissions. Of the 229 direct bridge sites, 67 still have unbound decoder leads. The number of strict path and method bindings was unchanged. This pass did not inspect the bodyless ingress.

The release build passed with zero warnings and errors and all 12 Rust tests passed. Recorded-site replay passed and rejected a report with a modified callback write RVA. See `artifacts/bridge-callback-ownership-2026-12-06` for the REA evidence, reference census, and replayable ledger.

### Direct bridge unbound worklist and callback capture

2026-12-06, same pinned executable. A fixpoint pass now reports the instruction that invalidates a candidate URL binding or the branch join where the binding drops. These observations are restricted to modeled predecessors of the selected submit instruction. They do not prove which predecessor runs or whether a dropped binding's value was actually modified. The remaining worklist preserves the submit, decoder, and loss RVAs.

REA/IDA confirmed the callback capture pattern in Wishlist, MissionInventoryUpdate, and HubBlessing. The candidate pass can now recognize the known callback table in the stack argument, the store of the counted pointer into its second word, and the same register's preceding load from receiver offset `+0x10`. The increment remains explicitly unresolved for aliasing. Nine of the 67 sites moved to candidate status in the full 229-site scan. Fifty-eight remain unbound, 57 of which have a matching local URL slot and diagnostic loss locations. One has no matching local slot. The count of strict path and method bindings was unchanged.

Twenty-seven remaining sites have a loss at an indirect call through virtual slot `+0xf8`. At StartGuildRecipe, StartDojoRecipe, and GuildTech, IDA links the direct caller to a wrapper that obtains its receiver through Lua userdata reader `0x12363e0`. The virtual call receives the URL object. The userdata reader alone cannot identify the concrete vtable or establish which implementations preserve the pathname. No rule was added for this dispatch.

The release build passed with zero warnings or errors, 13 Rust tests passed, and recorded-site replay passed. Evidence is in `artifacts/unbound-bridge-67-2026-12-06`. This was a direct bridge scan. Bodyless ingress and live traffic were outside the pass.

### JsonProcLevelHelper virtual URL builder

2026-12-06, same installed executable. The stock DojoMgr script calls StartGuildRecipe on `mJsonProcLevelHelper`. IDA traced the native `JsonProcLevelHelper` registration through factory thunk `0x1bbd140` to constructor `0x207bc0`. It installs vtable `0x22e0060`. Slot `+0xf8` holds the URL builder at `0xebe3f0`. On successful return, the builder appends to the supplied string through calls at `0xebe5e5`, `0xebe61b`, and `0xebe626`. Several branches return failure before appending. The separately inspected LotusProfileData slot is unrelated to these URL calls.

The scanner recognizes the reviewed append behavior conditionally, when the observed dispatch shape targets that implementation. The recorded vtable and append calls are checked before the candidate pass can preserve the URL. The actual receiver target and callback pointer aliasing remain explicit blockers. The scanner also models the read-only scalar input of the reviewed serializers at `0x952890` and `0x2da900`. It still invalidates URL facts for storage passed as the serializer destination.

Of the 58 previously unbound sites, 20 moved to virtual URL writer candidates and one SetFriendNote submission moved to a reference-count candidate. Thirty-seven remain unbound in the 229-site direct bridge census. The strict route count was unchanged. All 14 Rust tests passed, the release build was clean, and ledger replay verified the recorded sites. The remaining worklist, native evidence, and candidate comparison are in `artifacts/unbound-bridge-58-2026-12-06`.

### Callback frame variants and matching pathname branches

2026-12-06, same installed executable. The callback-capture check now normalizes stack addresses the same way as pointer propagation and recognizes counted pointers loaded from source offsets `+8` or `+0x10`. A load still needs the reviewed callback table and a save of the same register in the callback's second word. Ten previously unbound submissions matched this pattern. The SetGuildMotd prologue sets RBP with `mov rbp, rsp` before allocating `0x80` bytes. Accounting for that frame shows that the write at `0x126eaad` fills an append argument slot separate from the URL object. Its later callback increments still carry the alias blocker.

IDA verified the byte store at receiver offset `+0xca5` in the decoration producers. The scanner preserves two resulting candidates and records both the receiver store and callback alias checks. Gifting has two decoder branches at `0x1323857` and `0x1323943` that both append `gifting.php`. The branch join retains both decoder origins. Each must independently supply a pathname delimiter before pathname boundary evidence can pass. The callback write remains open.

Fourteen of 37 previously unbound sites moved to candidate status in the full 229-site scan. Twenty-three remain unbound and the strict route count was unchanged. The release build had zero warnings and errors, all 15 Rust tests passed, and recorded-site replay verified the report. The findings and updated worklist are in `artifacts/unbound-bridge-37-2026-12-06`.

### Closeout of the 23 unbound decoder leads

2026-12-06, same installed executable. REA/IDA traced the remaining decoder leads through receiver field updates, callback clears, temporary list writes and cleanup, nested virtual URL calls, and an inline-or-heap string copy. The scanner follows interior receiver addresses through LEA and register copies. It records reviewed writes whose aliasing remains open and preserves stack destination provenance across the reviewed string-copy return. For the grouped decorations constructor, four immediate list initialization writes target the new 56-byte allocation returned by `0x298cf0`. The scanner checks the allocation call, requested size, and complete initialization window.

All 23 sites in the previous unbound decoder worklist now have candidate bindings. The 229-site direct bridge census has 223 candidate sites, four with the HTTP method unresolved, one with both a method and a relative path recovered, and one with no decoded path lead. The latter is the separate `LotusWebCommand.Execute` virtual URL writer at producer `0x17f9ee0`, submit `0x17fa03f`. The count of strict bindings and whole-client certification did not change.

The release build passed without warnings, all 16 Rust tests passed, and the ledger verifier replayed the recorded sites. The exact 23-row delta is in `artifacts/unbound-bridge-23-2026-12-06/new-path-candidates.json`. The full report and IDA evidence are in the same folder.

### Bodyless ingress and shared virtual URL dispatch

2026-12-06, same installed executable. Attached IDA confirmed that bodyless ingress `0x2bd4a0` copies RCX into the queued URL at request offset `+0x18` and stores selector zero at `+0x28`. The shared worker passes the view beginning at request offset `+0x18` to HTTP setup. Its zero-selector branch at `0x22d441` selects libcurl's GET option at `0x22d628`. This is the native method at setup.

The scanner now runs the same URL argument dataflow on all bodyless decoder leads. It binds one delimited path, `deleteSession.php`, to the queue argument at `0x8eb7cd`. REA/IDA and LLVM disassembly tie the same stack string to the stock gameplay base and to submission. The local OpenWF checkout registers `GET /api/deleteSession.php`. The inspected stats virtual implementation supplies a separate conditional `/stats/view.php` candidate and OpenWF registers GET for it. The runtime receiver for that candidate remains unresolved.

The refreshed census has 87 direct transfers. One has a bound relative path, 48 have conditional pathname candidates, eight retain reviewed pathname leads, 25 still have unbound decoder leads, and five have identified runtime URL sources without a fixed path for that site. Of the 25 unbound leads, 16 have a decoder whose local stack argument matches submission. The scanner records loss instructions and branch joins for that group. The Engine.WebGet wrapper is recorded as a Lua-supplied URL at stack index 1. The pre-existing Railjack source distinctions remain intact.

`LotusWebCommand.Execute` consumes the string from virtual writer call `0x17f9f96` on both the body-capable submit at `0x17fa03f` and the bodyless submit at `0x17fa0c1`. The vtable census lists 44 candidate writers. Concrete receiver reachability, the URL and method for every writer, and alternate transport closure remain open. The whole-client denominator remains unknown.

The release build passed without warnings, all 16 Rust tests passed, and ledger replay verified the recorded sites. The route comparison was regenerated from the local checkout and historical server logs. This pass was offline and did not capture live traffic. Evidence and the remaining worklist are in `artifacts/bodyless-transport-2026-12-06`.

### Closeout of the 25 bodyless decoder leads

2026-12-06, same installed executable. Offline REA/IDA tracing moved 23 of the 25 previously unbound bodyless transfers to conditional path candidates. At `0x901d21`, two branches reuse the same queue URL slot. One decodes `getNewRewardSeed.php`, and the other clears the slot before decoding `deleteSession.php`. Both retain an open callback alias check. At `0x99589a` and `0xfaba37`, the queue receives a caller-supplied URL. The earlier `getGuildDojo.php` decode belongs to a different branch or precedes a reset, respectively. The second caller URL receives an appended query suffix.

The 87 direct bodyless transfers now have one bound relative path, 71 conditional path candidates, eight reviewed pathname leads, and seven runtime URL sources. The native method is GET at the reviewed HTTP setup branch. Zero decoder leads remain unbound in this census. The exact 25 rows, full scan, and recorded-site verification are in `artifacts/bodyless-25-2026-12-06`. All 16 Rust tests passed. The unresolved alias and receiver checks, the 44 candidate virtual URL writers, and alternate transports still limit whole-client coverage. This pass used offline evidence.

### LotusWebCommand writer output and method selectors

2026-12-06, installed executable SHA-256 `da606ad07156e6b921250b49d0fee7ebcf834571410647c805fc9aaed176c19c`. The scanner traced all 46 vtable stores back to the receiver passed to the shared constructor. All 44 distinct writers append a decoded pathname and its query delimiter to the second argument from `Execute`, after initializing it with the gameplay service base. There are 28 distinct pathnames. The account lookup calls in writer `0x178c6e0` occur before service initialization and preserve the incoming output pointer in a nonvolatile register. Later query appends and live receiver reachability are outside the pathname evidence.

Slot `+0x08` selects the submit branch. Five installations select the reviewed GET ingress. Thirty use the body-capable branch and set the force-POST bit through slot `+0x10`. Eleven use the body-capable branch with that bit clear. Their final method depends on the body reaching HTTP setup, and the local source registers POST for all of their paths. The validation slot `+0x30` is constant true for 45 installations. The `saveMiscData.php` installation has a separate input-dependent validation routine at `0x169d180`. The shared login gate applies before either submit.

The local OpenWF `api.ts` at checkout `8d705075c` has literal registrations for 27 of the 28 paths. `sendEmailItem.php` is the remaining literal registration gap and has a statically traced Lua factory and caller. The comparison covers registrations in that source file. The release scanner, all 16 Rust tests, and recorded-site replay passed. The writer comparison and per-function REA evidence are in `artifacts/lotus-web-command-2026-12-06`. The census covers direct calls to the reviewed constructor and leaves other receiver sources and whole-client coverage open.

### LotusWebCommand body flow and factory descriptors

2026-12-06, same installed executable. For all 11 body-capable installations with the force-POST bit clear, the scanner now records the serializer selected by slot `+0x28`. The serializer receives the initialized writer at `rsp+0x70`. The finalizer writes to writer offset `+0x430`, matching the body pointer submitted at `rbp+0x3a0`. The bridge forwards that pointer and the queue copies the length-aware body. HTTP setup chooses POST when the finalized body is nonempty and GET if the body is empty with the force-POST bit clear. Successful body preservation and the effects of installed runtime rewrites remain conditions on the native POST finding.

The updated scanner links all 46 vtable installations to 44 factory functions and 44 descriptor rows. It follows the direct constructor calls through chained unwind fragments to the owning factory. The two `iceBladeChallenge.php` constructors share one factory. IDA separately confirms the constructor-call instruction and descriptor factory pointer for all 11 body-dependent installations and two additional installations. The descriptor associations establish static construction sources. Actual Lua dispatch and gameplay reachability remain open.

The release build and all 16 tests passed. A fresh ledger replay verified the recorded evidence with whole-client coverage still incomplete. The 46 installation rows, including the 11 per-serializer results, are in `artifacts/lotus-web-command-body-2026-12-06/body-method-and-receiver-evidence.json`.

### Shipped Lua callers and additional GET ingresses

2026-12-06, same installed executable. The `lua-command-callers` subcommand joins the pinned descriptor hashes with structured constants from an export of the installed `B.Font` archives. Its arguments are the native map, endpoint coverage, Lua body export and output JSON. The export contains one record per body with little-endian path and body lengths followed by UTF-8 path and raw bytecode. The previous native ledger verifier independently checked the original TOC and cache hashes. The caller report fingerprints the export it reads.

The parser covered all 5,481 shipped Lua bodies. It matched all 44 descriptor names, including `SetApartmentCustomization`, whose binding lacks the usual `Command` suffix. Forty descriptors have same-prototype `Execute` references. A decompile of 45 selected scripts yielded 71 static factory-to-receiver chains covering those 40 descriptors, including branches through the shared ResourceConversion command queue. `NW3Investigation` constructs and executes `SendEmailItemCommand` when `GlassmakerBossFight` has no completed intro. The path remains absent from the local OpenWF router and retained HTTP logs. The other four descriptors have no typed caller reference in the scanned archive.

The retained OpenWF request logs contain six of the 28 mapped command paths, all POST. They include two of the seven body-dependent paths, `sell.php` and `setVesselCustomization.php`. The client was closed and the configured loopback server had no listener. No fresh gameplay capture was collected. The logs do not establish which executable or caller produced a request.

REA/IDA verified that the two additional queue ingresses at `0xeaa700` and `0x10dd7a0` copy their URLs and store selector zero, which selects GET in the shared HTTP worker. The former has producer leads for `getGuildAds.php` and `worldState.php`. The other takes the Twitch drops lookup URL built at producer `0x1600930`. The separately reviewed Twitch fulfillment request uses the third ingress at `0x5cbe90`; its finalized body-dependent method remains open. These observations account for two additional ways into the same queue. Other transports and whole-client coverage remain open. The evidence is in `artifacts/lotus-command-callers-2026-12-06`.

### Configured GET requests, Twitch fulfillment, and direct socket boundaries

2026-12-06, installed executable. The two direct callers of ingress `0xeaa700` append the selected entry from the same GameConfig array to their request URL. The shared getter at `0xb37bf0` reads the array pointer at `+0x4a8` and byte count at `+0x4b0`, indexes 16-byte entries, and falls back to entry zero for an out-of-range index. `worldState.php?l=` is followed by the language symbol initialized at `0xd434f`. `getGuildAds.php` has an optional `?tier=` section derived from the producer's fourth argument when nonzero. IDA and the native scanner tie the base, pathname, query appends and submit to the same stack string at each site. They use GET. The configured array's runtime contents still determine the selected base and authority.

The local OpenWF dynamic router registers both GET paths under `/cdn` and `/dynamic`. The latter also has a parameterized mount. Retained logs include 285 GET lines for `/cdn/worldState.php`, four for `/dynamic/worldState.php`, and one for the legacy `/api/worldState.php`. There were no retained `getGuildAds.php` or `sendEmailItem.php` request lines. These are server log counts without a caller or executable identity. The private client was closed and no configured port was listening, so this pass did not collect a new gameplay capture.

Twitch fulfillment submits through `0x5cbe90`. The JSON finalizer appends a closing brace to the submitted body at writer offset `+0x428`. The bridge copies the body and stores selector two. The successful native path with a nonempty finalized body reaches the worker's POST-fields option. The separate Twitch drops lookup remains a GET.

The direct WinHTTP open and send sites are the GET asset cache chain. The pinned executable exposes nine direct Winsock `send` sites and eight direct `sendto` sites in the reviewed import pass. The evidence records the two socket BIO output adapters, the asynchronous TCP worker, known NAT-PMP and matchmaking datagrams, and the remaining generic buffer-forwarding sites. The socket audit is scoped to direct import calls and does not establish complete HTTP producer reachability. No additional HTTP endpoint was identified through those socket calls. A fresh release scan, all 16 Rust tests, and recorded-site replay including both Lua archive pins passed. Evidence is in `artifacts/http-queue-closeout-2026-12-06`.

### IRC ownership of the asynchronous TCP send

December 6, 2026, same installed executable. The initializer at `0x1212cc0` uses the name `Irc` and registers worker `0x19dd80` before starting the thread. The same setup references the chat connection error resource. The worker takes outgoing nodes from receiver offset `+0xa0`, reads the string at node offset `+0x18`, and passes its pointer and length to Winsock `send` at `0x19ff30` or to the secure-send provider at `0x19ff21`. The pinned Rust scanner records the connection as IRC chat traffic. Runtime host selection and the higher-level callers of the remaining socket wrappers are open. [IRC flow and workspace IDA smoke test](evidence/2026-12-06/irc-socket-and-ida-cold-start.json)
