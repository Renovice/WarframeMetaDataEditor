# Endpoint research workspace

The endpoint scanner and its updater integration live in `repos/apps/metadata-editor/updater`. [The native trace](native-endpoint-system.md), [historical findings](findings.md), and [acceptance criteria](endpoint-coverage-acceptance.md) describe the evidence and its limits.

| Workspace path | Contents |
| --- | --- |
| `repos/toolchains/rea-fork` | Junction to the shared REA checkout. |
| `work/native-analysis/ida-projects/<executable SHA-256>` | Saved IDA project for the pinned client. |
| `work/native-analysis/logs` | IDA bridge launch and validation logs. |
| `work/native-analysis/exports/http-endpoints-2026-12` | Native maps, raw REA evidence, decompilations and local scan inputs. |
| `repos/apps/metadata-editor/RESEARCH/evidence/2026-12-06` | Committed result snapshots and the [archive index](evidence/2026-12-06/evidence-index.json). |

On this machine, `repos/apps/metadata-editor/RESEARCH/artifacts` resolves to the exports directory for existing references. The licensed IDA application uses its normal installation. The existing per-user REA provider supplies the loopback adapter and isolated IDA user profile. The workspace launcher uses the project database when it starts IDA and can reuse an already attached bridge if REA verifies its executable identity.

From the metadata editor repo, run:

```powershell
& ./updater/tools/Invoke-WarframeRea.ps1 -Operation xrefs -Address 0x140b37bf0
```

The launcher opens the saved project for the executable's SHA-256. A new build requires a matching IDA project before attached analysis. The Git evidence index records the saved database hash at this checkpoint. The database, complete Lua body export, and raw decompilations live in the workspace.

On December 6, 2026, the launcher started IDA from the relocated database with the bridge initially stopped. The new IDA process opened that workspace database, and REA verified the executable hash and returned four references for `0x141212cc0`. [Cold-start evidence](evidence/2026-12-06/irc-socket-and-ida-cold-start.json)

To replay the final ledger, use the native map in `http-queue-closeout-2026-12-06` and `replay-inputs/endpoint-coverage.json` from the workspace archive. Keep `replay-inputs/prelaunch-review.json` beside the coverage report so replay can check both Lua archive pins. The coverage assessment remains incomplete.
