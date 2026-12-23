# gosling code audit and remaining work

13 December 2026 · `main` · `ef4c847d3317a06e028bf789e7012b188776e4ee` · macOS arm64

## Plain summary

**25 findings** include one conditional P0, eight P1, twelve P2 and four P3. The **first priority** is to prevent cache cleanup from targeting unrelated temporary files if the application cannot locate its cache. I found this branch in source and did not execute it.

**Next,** protect queued instructions, child-agent outcomes, and saved files. A parent can receive a success result for a failed child, Desktop can send a draft during editing, and spreadsheet output can change identifiers.
**Evidence** comes from a randomized source pass, a separate catalog-guided review, prior reports and logs, and 181 passing focused tests. The tests exercise adjacent behavior. They do not reproduce all the defects.

**Repository deliverables** are this report and a local session record. The test runner triggered a dependency refresh. The offline recovery is documented below. No implementation, test, configuration, dependency declaration, lockfile or backlog edits.

## How to use this report

Use the numeric suffix as the work order within a priority. Each numbered card represents one repair boundary. Multiple prior reports about the same defect count once. The historical tables below also retain decisions, incomplete verification and disconfirmed claims outside the defect count.

| Order | Recommended work | Acceptance condition |
|---|---|---|
| P0 · 01 | Contain the fallback cleanup target before shipping or exercising Clear in fallback mode | The selected target can only be an app-owned child. A sibling survives every failure path. |
| P1 · 02–09 | Fix incorrect success, lost or stale input, and writes that can destroy or change content | Every accepted input has a recoverable outcome. Every write has a verifiable destination and preserved prior state. |
| P2 · 10–21 | Resolve request lifetime, recovery, resource, configuration, and review problems | Timeouts allow bounded recovery. Readers get accurate data, explicit partial results or actionable failure. |
| P3 · 22–25 | Correct reporting, text fidelity and evidence maintenance | No false clean report, damaged text or stale version promise in the covered paths. |

**Evidence key.** B means independently found in the blind pass. S means the skills pass added or materially refined it. H means a prior record informed reconciliation. Confirmed means a deterministic source property unless labelled observed. Likely means a specific interleaving, environment or failure remains to be reproduced. A quoted fragment identifies the decisive branch. Full paths start at the repository root. Short paths are relative to the named module or the nearest preceding source tree. Dependency paths refer to the locked crate sources. The proposed repetitions below are unit or fixture checks for a future repair, never instructions to operate on live data. Use inert adapters, isolated directories and synthetic messages. No destructive scenario, provider traffic or live UI playthrough was used.

**Sizing.** S is a local change with narrow tests, M crosses a producer and consumer or requires fault injection, L requires persistent recovery or lifecycle coordination. The owning module named on each card is the proposed implementation owner. Scope repairs to the stated boundary. Hold unrelated migrations, rewrites and behavior changes for separate review.

## P0 · Contain cleanup

### NEG-GOS-001 · A cache lookup failure can redirect Clear to the system temporary root

**Critical impact if reached · Likely · B/S · MCP storage · M.** `crates/gosling-mcp/src/lib.rs:16-22` maps a failed strategy lookup to `None`. `computercontroller/mod.rs:414-429,1690-1709` under the same directory selects `get_temp_path()` directly and later calls `fs::remove_dir_all(&self.cache_dir)`. The platform implementations under `computercontroller/platform/` return the temporary root in `linux.rs:282-284`, `macos.rs:18-20` and `windows.rs:27-30`. The normal resolved cache has an application subdirectory. A failed directory creation alone does **not** select the fallback.

**Repeat safely.** In a path-selection unit fixture substitute a failed strategy lookup with no root override. Supply a fake temp root containing a sibling marker. Capture the proposed delete target with a spy and stop before any filesystem deletion. The selected path equals the parent. Actual removal depends on OS and permissions. Even a final error need not undo partial removal. The potential loss crosses applications and retry is unsafe.

**Proposed fix and proof.** Disable cleanup on lookup failure or allocate an owned, dedicated child. Make directory ownership a precondition of Clear and detach the old directory before reinitializing. Test lookup failure, creation failure and the normal path. Assert that parent and sibling are never candidates and remain intact. Do not use a real temporary root in this regression.

## P1 · Keep outcomes and data accurate

### STT-GOS-002 · Managed child failure or interruption can become success

**High · Confirmed · S/H · Orchestrator · M.** `crates/gosling/src/agents/platform_extensions/orchestrator.rs:543-588,726-776` maps an ordinary message to text and stream end to success, even for an empty result. `agents/agent/reply_entry.rs:184-186,332-351,583-593` can return an empty stream on cancellation or a normal event carrying `terminal_error`. `agents/subagent_handler.rs:282-309` already checks both conditions for a different delegation path. The Orchestrator is hidden and disabled by default in `agents/platform_extensions/mod.rs:162-171`.

**Repeat.** Feed the existing managed drain fixture partial text, then a message marked with a terminal error, then EOF. Separately cancel the child token and end its stream while the parent remains active. Compare both with an actual stream error and with a healthy text-free completion. The first two can produce a successful tool response and invite a parent to trust incomplete work.

**Proposed fix and proof.** Share a terminal outcome classifier with ordinary subagents. Preserve partial text as diagnostic evidence, check child cancellation before success and keep recoverable notices distinct. Require failure on both fixtures and success on genuine completion. October’s ORCH-GROK-001 addressed the stream-error branch only.

### WFG-GOS-003 · Desktop can send an old message while its replacement is being edited

**High · Confirmed · B/S · Desktop queue · M.** `ui/desktop/src/components/MessageQueue.tsx:413-475,490-500` stores edits separately and disables the row’s Send button. `ChatInput.tsx:278-281,431-493,1454-1460,1537-1554,1578-1586` passes an edit ref but the automatic drain never reads it. Save and Cancel also schedule a 100 ms resume using the prior render’s queue.

**Repeat.** In the ChatInput component fixture, queue A and B while streaming. Edit A to A2, then set the chat idle before saving. Capture submitted text and remaining IDs. A can leave before A2 is committed. Independently pause a queue while idle, save A2 and advance the timer. The old callback can submit A and slice the current head. Cancelling editing can also unpause an explicitly paused queue. Once sent, a prompt may initiate work that cannot be recalled.

**Proposed fix and proof.** Give the parent one queue state machine with editing, paused and sending states. Resume only on an intentional transition using current message ID and revision. Remove a specific accepted ID. Assert zero sends during edits, no implicit unpause, A2 exactly once after resume, and B intact under timer, removal and reorder races.

### DAT-GOS-004 · An ordinary external revert can block every later restore

**High · Confirmed · S/H · Output history · M–L.** `crates/gosling/src/session/session_manager/output_revisions_storage.rs:577-632,639-688` treats a live body matching **any** older revision as an interrupted save. The message advises refresh. Reloading cannot change this predicate. `docs/adr/0018-output-contribution-history.md:45-55` describes preserving untracked changes and exact-byte export. Commit-before-rename itself is an intentional recovery choice.

**Repeat.** Record distinct text versions A and B, then use a fixture to return the file externally to A. Refresh, supply its correct current hash and request B. Repeat after refresh. Both attempts report a prior interrupted write although no write was interrupted. Compare with an external edit C and an actual failure between commit and rename. Saved bytes are still exportable.

**Proposed fix and proof.** Represent pending publication with the expected preimage and target digest, or provide explicit reconciliation of an ambiguous match. Preserve external bytes before replacement. Verify all three histories, repeat after restart, and retain the conflict check for a changed live hash. Avoid inferring write history from content equality alone.

### DAT-GOS-005 · Spreadsheet export changes identifiers into numbers

**High · Confirmed · H/S · Developer document writer · M.** `crates/gosling/src/agents/platform_extensions/developer/document.rs:27-67` passes Markdown to `office_oxide` 0.1.8 (`Cargo.lock:6227-6229`). Its installed `src/create.rs:494,1111-1120` selects `CellData::Number` on any successful `text.parse::<f64>()`. A successful file write can silently remove leading zeros or round an integer.

**Repeat.** Convert a Markdown table with 00123, 9007199254740993, NaN and 12.50. Inspect cell types and read back values through an independent reader. The first two cannot survive that numeric conversion unchanged. NaN enters the numeric branch. Reader-specific rejection was not tested.

**Proposed fix and proof.** Preserve ambiguous identifiers and non-finite values as text. Use an explicit numeric policy for true quantities and validate the round trip. Keep the original input until validation succeeds. Include negative values, ordinary decimals and strings resembling dates. This narrows DOCW-001 to a demonstrable conversion problem.

### DAT-GOS-006 · A failed Office overwrite can destroy the previous document

**High · Confirmed write order · H/S · Document publication · M.** The same `document.rs:53-67` supplies the final path directly. In locked `office_oxide`, `src/create.rs:23-30,43-60` dispatches to save. For XLSX, `src/xlsx/write.rs:656-661` opens before writing parts or finishing the archive. `src/core/opc.rs:438-441` uses `File::create(path)`. A late error is reported after truncation. This trace proves the XLSX example.

**Repeat.** Start with a valid disposable workbook, inject failure after package creation and before finish, then compare the original digest and ability to reopen. Also reject an invalid write before opening as a control. Retry cannot recover the original bytes by itself.

**Proposed fix and proof.** Write into a unique sibling, close and validate the package, then replace atomically, preserving intended metadata. Exercise failed write, failed rename and successful replacement for all three supported formats. Require byte-identical old content on failure. Keep cell semantics in 05 separate from publication safety.

### CON-GOS-007 · Separate controller instances can overwrite each other’s cached output

**High · Confirmed collision condition · B/S · MCP storage · M.** `crates/gosling-mcp/src/lib.rs:16-22,55-68` constructs servers independently. `computercontroller/mod.rs:418,625-667,790-797,2043-2052` combines a shared directory, second-level time and an instance-local counter starting at zero. It uses `fs::write`. The existing same-instance test cannot catch two first writes to the same name.

**Repeat.** Freeze the clock, create two fresh controllers sharing an isolated cache and save different first payloads with the same prefix and extension. Compare both returned paths and bytes. A subsequent reader can get the other session’s result. Retrying cannot reconstruct the overwritten bytes.

**Proposed fix and proof.** Allocate collision-resistant names with exclusive creation and retry on collision. Decide whether Clear is instance-local or global and keep resource registrations consistent. Race two instances, restart one within the same second and verify both payloads independently.

### CON-GOS-008 · Linux multi-command automation shares one script file

**High · Likely · B/S/H · Linux controller · M.** `crates/gosling-mcp/src/computercontroller/platform/linux.rs:243-275,282-284` writes a fixed `automation_script.py`, runs it by path and removes it. A second request can replace the file before the first opens it, or remove it before the second reads it. Spawn failure also skips cleanup. The unnamed process outcome is more serious than a temporary-file leak because one job can perform another job’s actions.

**Repeat safely.** Use two inert script payloads, a private fake temporary directory, a fake executor and a barrier after the first write. Interleave write A, write B, read A, cleanup A, read B. Observe the payload associated with each invocation. Do not run desktop automation.

**Proposed fix and proof.** Pass content directly if supported or hold a unique scoped temporary file through completion. Verify independent payloads and cleanup on launch failure, cancellation and normal return. The repaired exit-status handling does not prevent this race.

### DAT-GOS-009 · Acknowledged steering has no durable receipt across a crash

**High · Confirmed persistence gap · S/H · Agent and ACP · L.** `crates/gosling/src/acp/server/active_runs.rs:332-358,503-545` returns a message ID after in-memory acceptance. `agents/agent/hooks.rs:164-180,200-218,257-281` removes queued items before waiting for delivery or saving them one at a time. `agents/agent/reply_stream.rs:496-519,1104-1135` records forwarded messages later. A caller can know the item was queued without being able to learn whether it ran. Selected Muse failures already preserve undelivered input.

**Repeat.** In a fake provider fixture accept a steer, stop at the pre-delivery boundary and reconstruct from persisted state. Repeat after provider acceptance but before the local insert. A second queue item exposes partial-batch behavior. Check both the transcript and the provider’s received IDs. Automatic replay is unsafe in the second case.

**Proposed fix and proof.** Persist a run-scoped queued receipt before acknowledgement. Record forwarded, refused, cancelled and outcome-unknown transitions by stable ID. Require explicit user resolution when delivery cannot be established. Verify restart at each boundary and preserve intentional cancellation semantics.

## P2 · Bound work and make recovery reliable

### STT-GOS-010 · A managed child can ask a question nobody can answer

**Medium · Likely · S · Orchestrator · S.** In `crates/gosling/src/agents/platform_extensions/orchestrator.rs:709-759`, the no-UI guard handles only `ToolConfirmation` from the first action-required item. `acp/provider.rs:810-830` and `providers/claude_code.rs:1650-1675` under core yield an elicitation and wait. Both timeout constants are 300 seconds. A managed run can occupy a busy slot until timeout because its parent receives only concatenated text.

**Repeat and repair.** Replace the existing confirmation fixture’s event with a form question, then leave the stream pending. Expect fast, actionable failure and released registration, or a supported parent interaction with a real return channel. Inspect every action item. Classify unsupported interactions explicitly. Test parent cancellation while waiting and ordinary text without a prompt.

### REL-GOS-011 · Dropped provider questions leave global pending entries

**Medium · Confirmed · B/S · ActionRequiredManager · M.** `crates/gosling/src/action_required_manager.rs:72-104,147-184,246-256` inserts a request in a process-global map. Removal follows a completed wait. A closed receiver clears the sender on a late claim but leaves the key. Provider code in 10 yields between insert and wait. The separate tool-stream unregister removes a different mapping.

**Repeat and repair.** Open a pending question, drop the stream immediately after yield, then compare pending counts with a normal response, timeout and cancellation during wait. Use an owned registration with cancellation-safe removal keyed to that exact request. Assert the map returns to baseline after repeated drops and stale replies cannot affect a new question. Desktop cleanup of visible prompts is a distinct layer.

### TMP-GOS-012 · Timed-out status checks can block later checks on a new connection

**Medium · Confirmed reuse, Likely prolonged outage · B/S/H · Desktop ACP · M.** `ui/desktop/src/acp/runStatus.ts:58-75,102-128` caches the underlying all-settled promise by session. The ten-second race times out only the caller. `hooks/useRunStatus.ts:46-107` checks the current generation and attempt on completion, but the returned promise may belong to an older request. The existing `acp/runStatus.test.ts:164-186` explicitly expects a single backend call across two timeouts.

**Repeat and repair.** Hold one task peek unresolved, time out, reconnect the same session with a different task set and request status. Let the old response settle late. Require a fresh generation to issue a new request and reject stale tasks. Key coalescing by connection, attempt and task set. Abort or retire obsolete work with bounded retry/backoff. Preserve deduplication for identical healthy checks. Do not simply remove the cap on concurrent checks.

### WFG-GOS-013 · Terminal input disappears after session creation fails

**Medium · Confirmed · B/S · Ink · S.** `ui/text/src/tui.tsx:723-730,782-805,881-890,959-981,1031,1405-1416` clears loading after a failed session creation. The input stays available outside history. Submit clears the text and paste state, then `if (!client || !sid) return` discards the request. The failure status does not preserve the new draft.

**Repeat and repair.** Reject the fake client’s first new-session request and submit a unique draft. Check the draft, queue and client calls. Retry creation and check for duplicates. Put the composer in a recoverable setup-error state and defer clearing until admission succeeds. Preserve pre-session queued messages and support one explicit retry.

### CON-GOS-014 · Loading a running task removes it from other observers

**Medium · Confirmed · S/H · Summon · L.** `crates/gosling/src/agents/platform_extensions/summon/task_tracking.rs:19-26,155-175,220-230,299-364,366-405` removes a running task while awaiting its handle. A simultaneous peek or cancel can see neither map for up to five minutes. Cleanup also moves completed tasks between separately locked maps. The drop guard now cancels abandoned work, but a consumed result is unavailable if delivery fails. `summon/loading.rs:131-156` supplies task status metadata.

**Repeat and repair.** Start a controlled child, block its first load, then peek and cancel by ID. Independently drop the response after a completed load and retry by ID. Preserve a visible collecting state and one completion receipt through acknowledgement or bounded expiry. Define who may consume it. Assert one execution, an observable terminal state, appropriate cancellation, and no early release of the concurrency permit. Never rerun an external task solely because load returned “not found.”

### REL-GOS-015 · Late frontend results accumulate without an expiry boundary

**Medium · Confirmed retention path · S/H · Frontend tool router · M.** `crates/gosling/src/agents/frontend_tool_result_router.rs:14-18,31-79,116-150` retains unmatched results, including failed sends to dropped receivers. Register prunes abandoned waiters but only a matching ID releases a buffered result. The state lives with the agent. There is no measured growth rate.

**Repeat and repair.** Deliver a sequence of unique results after abandoning each waiter, keep the agent alive and inspect retained count and bytes. Also deliver a legitimate result just before registration. Bound retention by turn, bytes, age and count, retire known-cancelled IDs and surface overflow. Preserve the legitimate early-result case exactly once. Verify no carryover to a later run.

### REL-GOS-016 · Computer control can block runtime workers without an execution deadline

**Medium · Confirmed missing bound · B/S/H · Platform execution · M–L.** `crates/gosling-mcp/src/computercontroller/mod.rs:94-150,1117-1136,1168-1198,1254-1278` bounds the automation-script path. Computer control still calls synchronous platform execution or Peekaboo `cmd.output()` inside async work. Linux also calls `.output()` on its helper in `platform/linux.rs:259`. A stuck command can occupy a runtime thread and a verbose one can materialize excessive output. No live hang was measured.

**Repeat and repair.** Substitute an inert helper that never exits, then one producing output above the configured budget. Verify unrelated requests still progress. Use a supervised asynchronous process, concurrently drain bounded output, enforce one deadline and reap the owned child tree on timeout or cancellation. Keep exit status and a visible truncation signal. Check descendant cleanup separately on each platform.

### IOP-GOS-017 · MCP resource reads can lose all content

**Medium · Confirmed · B/S/H · Controller and core resource adapter · M.** `crates/gosling-mcp/src/computercontroller/mod.rs:671-690,790-797,1735-1795` advertises resources, registers `text: String::new()` and returns a clone without reading the file. Separately, `crates/gosling/src/agents/extension_manager/resources.rs:8-28` keeps only text entries. A correctly supplied blob from another server also disappears. The cache View tool reads the file separately at `crates/gosling-mcp/src/computercontroller/mod.rs:1634-1658`.

**Repeat and repair.** Register nonempty fixture text, list the URI and read it. Compare with View. Return blob-only and mixed responses from a fake second server. Resolve registered content at read time within size bounds and represent supported binary data explicitly, or return a precise unsupported-content error. Assert exact text, correct MIME type, distinguishable empty files and missing-file errors.

### CAS-GOS-018 · Resource listing can report an empty success during a total outage

**Medium · Confirmed · B/S · Extension manager · S.** `crates/gosling/src/agents/extension_manager/resources.rs:138-197` logs individual failures then returns `Ok(all_resources)`. `agents/platform_extensions/ext_manager.rs:210-229` forwards that success. The single-extension path does propagate errors. A valid empty result and failure of every capable server become indistinguishable to the requester.

**Repeat and repair.** Compare no capable servers, two healthy empty servers, two errors and a mixed result. Include a repeated cursor rejected by `extension_manager/pagination.rs:14-49,74-99`. Return a failure when all attempted servers fail and explicit partial coverage with named failures when only some fail. Keep valid emptiness successful and preserve successful siblings.

### IOP-GOS-019 · A corrupt PNG can panic the DOCX image path

**Medium · Confirmed source path · H/S · Controller DOCX · S.** `crates/gosling-mcp/src/computercontroller/docx_tool.rs:371-390,396-425,438-462` returns bytes immediately for a PNG suffix and calls `Pic::new`. Locked `docx-rs` 0.4.22 (`Cargo.lock:3394-3396`), `src/documents/elements/pic.rs:57-74`, uses `expect` for dimensions or decoding. The exact process-level effect of the panic was not tested.

**Repeat and repair.** In a disposable DOCX fixture use an empty image, a truncated PNG header, a differently encoded image and a valid PNG. Validate format, bounds and dimensions before constructing the picture. Return an ordinary tool error, preserve the original document and verify a subsequent valid request succeeds.

### INV-GOS-020 · Terminal re-enable reconstructs an incomplete extension

**Medium · Confirmed request drift, Likely startup failure · S/H · Ink and ACP · M.** `ui/text/src/extensions.tsx:42-88,219-233` reconstructs an HTTP server with `headers: []` or stdio with `env: []` and omits timeout and other optional settings. `crates/gosling/src/acp/server/extensions.rs:22-43` converts this object, and `agents/agent/extensions.rs:226-245` starts it and removes its config key. Initial activation has a separate restoration step at `acp/server/session_activation.rs:19-25`.

**Repeat and repair.** Use a configured dummy extension with a custom timeout, inert required setting and a non-default HTTP header. Compare effective initial configuration with off/on and subsequent reload. Prefer activating a stored definition by stable identity in the backend. Preserve explicit overrides and avoid round-tripping private values through the UI. Check missing definitions, refusal during a turn and original settings after reload.

### REL-GOS-021 · An unrelated large file can block a scoped checks-only review

**Medium · Confirmed · S/H · CLI review · M.** `crates/gosling-cli/src/commands/review/handler.rs:127-150,183-201,364-402,548-599` collects and bounds the entire patch before applying selection. `review/orchestrator.rs:202-226` omits the cross-file pass in checks-only mode. Full context is intentional for the normal integration pass (`crates/gosling-cli/src/cli.rs:1343-1363`). Checks-only has no such consumer.

**Repeat and repair.** In a disposable repository with one applicable check, change a small selected file and an unrelated tracked file whose diff exceeds 2 MiB. Compare `gosling review --dry-run --checks-only --files small.txt` before and after the unrelated change. Inspect the early size error before jobs are planned. Scope collection early for checks-only, including untracked files and rename paths. Retain aggregate limits for the selected patch and the normal cross-file pass. Test both modes and a selected oversize file.

## P3 · Improve evidence and fidelity

### CMP-GOS-022 · Model mapping checks turn missing evidence into an empty baseline

**Low · Confirmed · B/S · Model catalog tooling · S.** `crates/gosling/src/bin/build_canonical_models.rs:626-681,703-724` converts provider creation or discovery errors into empty vectors, compares the partial report with its predecessor and saves it. Warnings are printed, but the resulting baseline cannot distinguish an unavailable provider from a genuinely empty catalog.

**Repeat and repair.** Give a fixture a known nonempty baseline. Fail discovery for just one provider, then compare with a valid empty response. Persist a coverage status per provider and keep last-known-good evidence separately. Suppress removal deltas for failed providers. Require a visible partial outcome and a clean comparison on the next healthy run.

### WFG-GOS-023 · Terminal diff can label an interrupted command clean

**Low · Confirmed · B · Ink slash commands · S.** `ui/text/src/slashCommands.tsx:29-65` accepts null exit status, defaults missing output to an empty string and reports “no unstaged changes.” It also calls a UTF-16 length limit a byte cap. A normal nonzero exit already follows a failure path.

**Repeat and repair.** Stub successful repository detection followed by null status, a termination signal and empty stdout. Repeat with partial stdout and a clean zero exit. Require distinct failure, incomplete and clean outcomes. Bound UTF-8 bytes without cutting a character and preserve the existing truncated indicator.

### IOP-GOS-024 · Long bot replies can lose indentation or split a Unicode character

**Low · Confirmed · B · Ask AI bot · S.** `services/ask-ai-bot/utils/ai/chunk-markdown.ts:39-44,70-95` slices by UTF-16 position and applies `trimStart()` to the remainder. `utils/ai/index.ts:139-143` sends each chunk separately. An oversized token can lose significant whitespace or split a surrogate pair.

**Repeat and repair.** Use a single long token with 1,999 ASCII characters followed by an emoji, and a code block whose continuation starts with indentation. Check each chunk independently for valid Unicode and compare concatenated content with the input. Select safe boundaries, preserve significant whitespace and budget any fence markers. No Discord delivery was attempted.

### CMP-GOS-025 · Version and evidence pointers disagree with the checkout

**Low · Confirmed · S/H · Documentation and release records · S.** `README.md:76,242` still calls 1.5.0 current. `Cargo.toml:13` and `ui/desktop/package.json:4` say 1.6.0. `plan.md:3-11` retains a 1.0.0 target and the active ledger’s publication row names 1.4.0. The local December 10 session log is ignored. The repository’s index points to archived paths.

**Repeat and repair.** Compare manifests with the current-version sentence, inspect `git ls-files docs/logs/session`, and resolve the relative Markdown targets against tracked files. Link to archived evidence by immutable Git revision, distinguish current source from historical packages and make version-surface checks part of release preparation. Verify from a clean checkout. Do not infer publication from a manifest, tag candidate or branch.

## Reconciliation of historical evidence

**Read order and authority.** The random source observations were recorded before the catalog and before opening previous audit files or session logs. Repository instructions, README and unsolicited context were already visible, so “blind” describes this ordering, not ignorance of every prior claim. Neither imported chat summary established a Gosling repository match. Their counts and project-specific claims are excluded. The skills pass used current source, manifests, architecture records and tests. Reconciliation used the following dated evidence. No old severity or passing count was carried into the current totals.

| Record and age | Current assessment | Remaining work |
|---|---|---|
| [August closeout](../archive/reports/2026-08-27-repository-defect-closeout.md), [September consolidation](../archive/cloud/2026-09-13-consolidated-audit-repair.md) | The September record reports 13 repairs, four decisions and one rejection. Later TODO rows 436–475 record resolutions for workspace-library retention, imports, research seats, shared discovery and leases. The old route and Tagteam scopes are retired in `.architecture/invariants.yaml:4-82`. | Retain the four data decisions below. Preserve the historical names and dates. Older IDs repeat across unrelated reports. |
| [Mistral October 12](../archive/mistral-audit-comprehensive-12OCT2026.md) and archived repair record | The repair record reconciled 45 findings and four observations. Current schema is v38 in `session/session_manager.rs:72` and `docs/architecture.md:337-344`. The terminal parse cache is bounded in `ui/text/src/markdown.tsx:45-74`. The old v36 and unbounded-cache claims are stale. | Reopen the ambiguous restore diagnosis in 04, not the rejected demand to reverse publication order. `crates/gosling/tests/output_revisions_test.rs:1047-1097` simulates an interruption by externally rewriting A, exactly the ambiguous state. Version drift recurred as 25. |
| [Grok October 13](../archive/grok-comprehensive-audit-13oct2026.md), repair at `77da40dda` | The historical repair claims 20 dispositions. Current nonzero exit handling and stream-error propagation exist. Compare `computercontroller/platform/linux.rs:259-269` with `crates/gosling/src/agents/platform_extensions/orchestrator.rs:760-769`. | Keep terminal metadata and no-UI questions separate in 02 and 10. Keep process limits and the Linux filename separate in 08 and 16. |
| [October optimization](../archive/grok-optimization-13OCT2026.md), `0dc605f3d` | Shared login PATH cache at `crates/gosling-mcp/src/subprocess.rs:303-306`, Linux in-process lookup at `platform/linux.rs:97`, early review summary at `review/handler.rs:93-108`. | Retain those improvements. Measure process counts on current filtered reviews. December added a selected-path query. 21 concerns work performed before filtering. No speedup claimed. |
| [October handoffs F01–F10](../archive/cloud/2026-10-13-resource-handoff-audit.md), `05259746c` and `4eb529775` | Historical result was nine repairs and one rejected race. Keep F05 rejected absent a reachable counterexample. F03’s drop guard exists. F04/F06/F07 have focused UI test coverage. F06’s prompt-attempt fence and 12’s underlying promise cache are different layers. | 09, 12, 14 and 15 retain the unresolved handoffs. F01/F02/F08/F09/F10 remain historical source repairs with platform/soak qualification outstanding. |
| [November provider and mail audit](../logs/session/2026-11-25-provider-mail-audit.md), [November compaction record](../logs/session/2026-11-26-muse-compaction-boundary.md) | The older open Muse compaction claim is superseded by `df0d591c7`. `agents/agent/reply_stream.rs:374-413,1104-1135` checks oversized external turns and preserves selected failed input. The mail ledger reconciles saved answers in `mail/mod.rs:473,1152`. | Keep authenticated inference, allowance changes, native transports and packaged platform behavior unverified. ADR-0024 retains headless operation. A separate local compactor is an enhancement. |
| [December 2 repair record](../logs/session/2026-12-02-audit-findings-repair.md), `9cb6d39a4` | Retain seven historical repairs. Lease acquisition precedes run markers in `acp/server/prompt_execution.rs:414-449`. Transaction fencing exists at `session/session_manager/session_leases.rs:211-232`. Desktop mail group supervision and Windows creation-time checks are present. Current tests cover selected Desktop behaviors. | Recheck lease takeover, projection failure, incomplete streamed calls and signed-task recovery with targeted Rust tests when authorized. Windows identity checks in mocks do not qualify native behavior. |
| December 10 local log `docs/logs/session/2026-12-10-review-audit-repairs.md`, `ef4c847d3` | The log is local and ignored. Source corroborates nonzero incomplete reviews at `review/orchestrator.rs:228-274`, selected-result validation at 174–196, and message IDs at `ui/desktop/src/acp/chatSessionController.ts:519-590` and `message_storage.rs:871-880`. | Keep the surrounding changes in ordinary review as documented. Isolate checks-only in 21. Preserve durable evidence for the ignored log. |

October 12–13 session files were archived by `1825fc540`. Use `git show 1825fc540^:docs/logs/session/2026-10-12-mistral-findings-repair.md` and substitute `2026-10-13-grok-findings-repair.md`, `2026-10-13-optimization-repair.md` or `2026-10-13-resource-handoff-audit.md`. A missing working-tree link alone does not invalidate a historical repair.

### What remains in the backlog

[Canonical TODO](../TODO.md) contains **27 unchecked and 16 partial top-level rows**. [Active mirror](../polish/active-todo-ledger.md) has **23 rows** dated October 6. These counts overlap and have different granularity. The mirror omits several September items and the October 13 follow-ups. The [test ledger](../polish/test-ledger.md) identifies October 15 as its last focused refresh. The following grouping accounts for all open and partial top-level rows and all mirror entries by ID or topic. “Recorded” means the ledger supplies the disposition, with no independent rerun. Prior release priorities are retained as gates, outside the numbered product defects.

| TODO lines or mirror keys | Disposition on this revision | Proposed exit check or decision |
|---|---|---|
| 5–12 · SUP-DISABLE-001/002 | Source repair, verification pending. `agents/agent/extensions.rs:424-462` cancels startup. `acp/server/extensions.rs:22-47` fences changes. | Run the stalled initializer, callback teardown and active/idle regressions. Prove a late completion cannot re-enable a removed extension or damage adjacent state. |
| 17–24 · lifecycle and handoffs | Partial. Split by outcome using 09, 12, 14 and 15. | Measure auxiliary model calls per turn and checkpoint bytes and latency on short versus large synthetic histories. Keep Windows, Flatpak and long-soak verification separate. |
| 29–35 · WS-FOLDER-001 | Recorded repair with runtime verification due. | Check hint-free addition, current prompt refresh, new-chat inheritance and old-chat isolation against ADR-0017. |
| 43, 999, 1009–1016 · PKG-GSL-002, RELEASE-GSL-001/002 | Duplicate and superseded baselines. September’s normal 1.4.0 launch did not repeat the earlier wait. Fresh-profile and clean shutdown remain open. | Select a current candidate before packaging. Require evidence of startup, shutdown, signing, updater, clean installation and release checklist completion. Publication remains owner-controlled. |
| 53–76 · G213, G215, G210, G216 | Historical Desktop repairs, native verification outstanding. | Retain separate gates for fault dialogs, reconnect and crash isolation, picker handoff and notification outcomes. No playtest run. |
| 108–121, 418–432, 573, 599, 1032 · SEC-GRANT-001/002, DOC-ADR17-001, WDS-GSL-001/002, SECN-GSL-001, RSP-GSL-002/003/004 | Security and permission review excluded. WDS entries record prepared source repairs. SECN records a closed warning despite its partial marker. | Carry forward prior statuses without a new verdict. Reconcile ADR wording with the owner in a separately scoped review. No scan or advisory refresh here. |
| 122 · WS-EXT-001 | Policy ambiguity. `acp/server/session_activation.rs:19-55` applies workspace selection after client picks. `extension_selection.rs:195-207` retains the intersection plus platform tools. [Workspace guide](../../documentation/docs/guides/workspaces.md) explicitly describes disabled pins at lines 127–128. | Test pinned A with an explicit B and a research-required tool. Decide whether to permit overrides or show the omitted choices before submission. Do not reopen the documented disabled-pin behavior alone. |
| 125 · DOCW-001 | Split into 05 and 06. The tilde claim is stale at `developer/edit.rs:215-225`, which expands it. XML control handling remains unverified. | Verify valid and invalid control characters by reopening each format. Require a clear refusal or documented normalization. |
| 129 · MCP-CC-001 | Split into 01, 07, 08, 16, 17 and 19. The normal exit-status path has changed. | Check descendant cleanup independently of direct-child timeout. Compare documented font units with generated Word XML before changing sizing. |
| 134 · TUI-001 | 13 and 20 are actionable. Permission layout now budgets visible options and its narrow-layout unit test passes. | Retain the other terminal sizes, model search, keyboard aliases, input masking and labels for separate verification. A layout function test cannot prove every terminal. |
| 139 · DESK-LOW-001 | Mixed, unresolved. `ChatInput.tsx:1283-1297` prevents the third Enter only. `Justfile:440` still defines `_cwdtest`. | Test the final submitted string with the cursor mid-text. Inspect document-open recovery and inventory external recipe users before removal. Neither blank-line impact nor dead-code status is assumed. |
| 144 · CMP-ORDER-001 | Source repair. Full reads use `ORDER BY id` at `message_storage.rs:130,167`. | Re-run reload, compaction and rollback with same-second tool pairs and assert no orphan result. Keep installed-client verification distinct. |
| 174 · CI-GSL-SCHEMA-001 | Gate exists at `.github/workflows/ci.yml:202-210` and `Justfile:161-169`. Historical miss unexplained. | Compare triggering paths, executed jobs and generated diffs on the original affected commits. A current gate does not explain historical CI. |
| 182, 189 · DOC-EVID-001, ARC-REG-001 | All five linked `generated/today-audit/*/report.md` files are tracked. Close that specific missing-report claim. A separate session link is archived. ARC-014 covers authority, leaving the specific compaction-history rule a decision. | Verify the five paths with `git ls-files`. Include archived links in 25. Decide whether ADR-0021 exclusions need their own invariant and export tests. |
| 210–218 · AUD-DAT-001, GSL-PT-20260913-006, AUD-DAT-010/012 | Four distinct September decisions remain. The mirror gives memory scope P0. This is an unresolved policy decision, outside the defect totals. | Decide workspace recall scope and migration before broadening recall. Specify ownership before deleting shared credentials. Require upgrade parity before dropping old columns. Measure contention before an async store rewrite. |
| 448, 694 · ARC-GSL-002 and 003/004/005 | Architectural decisions. Conversation types remain in `crates/gosling-providers/src/conversation/`. | Identify consumers and compatibility tests before moving domain types, changing provider ports, decoupling MCP or changing process-global state. Address concrete failures such as 11 first. |
| 455, 1194 · CMP-GSL-004 and GILES-GSL-001 | Advisory metadata and external tool debt. | Preserve as external work. No Giles dependency or fleet-compliance claim is needed for this audit. |
| 735 · PERF-GSL-003 | Recorded partial improvement. `token_counter.rs:137-190` supports suffix counting. The external ownership estimate at `reply_stream.rs:380` still counts its supplied messages. | Benchmark growing transcripts and rewritten prefixes before reusing cached totals. Compare every incremental estimate with a full recount after compaction and model switches. |
| 1024–1031 · CI-GSL-001/002 | Historical local fixes. Authoritative runner evidence absent from this review. | Require same-revision shell conformance on three operating systems and Windows warnings-as-errors output. |
| 1195 · release execution | Duplicate release-owner gate. | Track once under RELEASE-GSL-002. Do not roll forward the old target version. |

## Skill escalation and execution map

| Findings | Primary review | Secondary review and the handoff that matters |
|---|---|---|
| 01, 06–08, 16, 19 | File and process lifetime | Failure containment and concurrency. Who owns the target, when may it be replaced, and what survives interruption? |
| 02, 09–11, 14–15 | Agent state and orchestration | Recovery and internal contracts. Which component observes the terminal outcome and owns the receipt? |
| 03, 12–13, 20 | User workflow | Temporal and configuration parity. Which draft, attempt and stored definition did the client actually use? |
| 04–05, 17–18, 24 | Data integrity | Boundary conversion and downstream effects. Is a missing value distinguishable from an empty or changed value? |
| 21–23, 25 | Operator signal and workload | Dependency failure, path scope and evidence freshness. Can a result be incomplete while appearing current? |

**Workflow traces.** Desktop input → queue revision → ACP (Agent Client Protocol) admission → provider delivery → session row → reload. Managed child creation → snapshot → provider → action or message stream → parent tool outcome. Background task → registry → load or peek → Desktop status. MCP (Model Context Protocol) request → parameter conversion → file, process or resource → content and error flag. Review options → Git scope → worker selection → result validation → exit status. Each trace included failure or competing-owner branches. The native export path provided a useful positive control. `session/export_bundle.rs:52-95,101-202` checks existing content, uses no-clobber staging and publishes a completion manifest last. That does not prove crash behavior on every filesystem.

**What would change priority.** If an OS-specific startup precondition makes 01 unreachable, document and test that precondition before lowering it. The hidden default limits exposure of 02 and 10. For deployments without computer control, prioritize 03–06 and 09 first after containing 01. If only a release decision is needed, the outstanding packaging and CI gates still apply independently. No performance percentage or incident frequency was inferred.

## Coverage and reproducibility

The snapshot contained 2,883 tracked paths. Local `main` and the cached `origin/main` pointed to the same commit. The cached `origin/version-bump/1.7.0` is a different tip. No remote fetch, PR lookup, release or CI status was inferred. The working tree began clean. The run used separate phases to preserve the blind pass and reused reads across skills. It was a single-reviewer audit with selective deep traces, not line-by-line certification.

### Blind sample

Seed **103272026**. Use the Git pathspecs `crates/*/src/*.rs`, `ui/*/src/*.ts`, `ui/*/src/*.tsx`, `services/*.ts` and `services/*.py` with `git ls-files`. Exclude paths matching `test|spec|mock|fixture|security|playtest|__tests__` case-insensitively. Group by the second path segment in first-seen order. Within a group sort full paths lexically. For each draw update the seed by multiplying by 16807 modulo 2147483647. Select the zero-based remainder modulo remaining group length and remove the entry. Carry the seed between groups. Draw up to nine in gosling, ten in desktop and three elsewhere. The 44 draws were **entry points**. Screening depth varied from symbol and call-site checks to full path tracing. Additional callers, tests, dependencies and history were selected deliberately. No defects were inferred solely from a sample hit.

| Prefix | Draws in order |
|---|---|
| `crates/gosling-acp-macros/` | `src/lib.rs` |
| `crates/gosling-cli/` | `src/commands/doctor.rs`, `src/session/input.rs`, `src/session/thinking.rs` |
| `crates/gosling-mcp/` | `src/mcp_server_runner.rs`, `src/computercontroller/mod.rs`, `src/autovisualiser/mod.rs` |
| `crates/gosling-providers/` | `src/conversation/token_usage.rs`, `src/anthropic.rs`, `src/gosling_mode.rs` |
| `crates/gosling-sdk-types/` | `src/recall_brief.rs`, `src/custom_requests.rs`, `src/authentication.rs` |
| `crates/gosling-sdk/` | `src/bin/uniffi-bindgen.rs`, `src/lib.rs`, `src/bindings.rs` |
| `crates/gosling/` | `src/acp/server/website_logins.rs`, `src/agents/extension_manager/resources.rs`, `src/action_required_manager.rs`, `src/agents/types.rs`, `src/token_counter.rs`, `src/session/session_naming.rs`, `src/acp/server/shell_handlers.rs`, `src/providers/anthropic_def.rs`, `src/bin/build_canonical_models.rs` |
| `services/ask-ai-bot/` | `utils/discord/server-context.ts`, `utils/ai/chunk-markdown.ts`, `utils/ai/tools/docs-search.ts` |
| `ui/desktop/` | `src/components/LoadingGosling.tsx`, `src/components/MessageQueue.tsx`, `src/components/icons/Edit.tsx`, `src/hooks/useNavigation.ts`, `src/components/McpApps/types.ts`, `src/shell/preload.ts`, `src/acp/runStatus.ts`, `src/components/icons/toolcalls/FileEdit.tsx`, `src/components/ErrorBoundary.tsx`, `src/components/ui/dialog.tsx` |
| `ui/sdk/` | `src/mcp-apps.ts`, `src/generated/index.ts`, `src/gosling-client.ts` |
| `ui/text/` | `src/slashCommands.tsx`, `src/components/ErrorScreen.tsx`, `src/components/PermissionPrompt.tsx` |

### Agent-skills pass

The repository-filtered catalog supplied 12 permitted base lenses and 21 applicable specialist lenses. The table uses the catalog names without the common `audit-` prefix. These are scoped applications. A lens appearing here does not imply full checklist execution on every module.

| Lenses | Concrete review and limit |
|---|---|
| architecture-seam, architecture-drift, invariant-sync, contract-internalapi | Compared child and delegate outcomes, initial and resumed extension definitions, typed payloads and active versus retired invariants. 02, 10, 20. |
| dataflow-cascade, dataflow-integrity, dataflow-input-output, dataflow-pipeline-graph | Followed export, file replacement, image decoding, resource propagation and reporting. 04–06, 17–19, 24. No destructive fault injection. |
| dataflow-concurrency, dataflow-state-transition, dataflow-temporal, negative-space | Tested assumptions against overlapping reads, two controller instances, ID reuse, idle transitions and fallback directories. 01, 03, 07–09, 12, 14. |
| reliability, dependency-criticality, failsafe-readiness, recovery-idempotency, operator-signal | Reviewed missing provider data, offline tools, retry ambiguity and lifecycle cleanup. 01, 09–16, 22–23. No power-loss or live outage drill. |
| workflow-gui, design-webapp, architecture-nodejs | Desktop queue, edit controls, disabled states, status visibility, IPC lifecycle and TypeScript package boundaries. 03, 12, 13, 20. Source and component tests only. Visual, assistive technology and device gates unverified. |
| agent-orchestration-code, mcp-server | Traced role admission, result propagation, questions, worker failure, resource schemas, paging and task ownership. 02, 07–11, 14, 16–19, 21. No deployed-service or security assessment. |
| pipeline-externalapi, llm-config-drift | Compared recorded Muse and OpenAI-compatible outcomes with local paths and model-report behavior. 09, 22. Provider catalog currency and account state unverified. |
| resource-lifecycle, memory-lifecycle, performance-profile, optimization-opportunities | Checked worker waits, buffered handoffs, shared caches, redundant Git work and history costs. 07–08, 11–16, 21. Static cost drivers only. No heap, CPU or billing profile. |
| deadcode-cleanup, testsuite-economics | Checked retired scopes, Ink error-screen callers, the unused-recipe claim and test coverage gaps. The error screen is used by `ui/text/src/extensions.tsx:343`. Preserve it. Prefer focused cases below before a larger campaign. |
| compliance-posture, repo-state-reconciliation, repo-path-consistency | Checked snapshot, version, manifests, historical claims, archive paths, command provenance and TODO status. 25. No compliance declaration. |

**Exclusions.** No security suite, security subsections, security operations work, playtests or consensus overlay. Cross-repository contracts were out of scope without a paired consumer checkout. The Kotlin file is a UniFFI ping example, not a Kotlin application. No handheld game surface was identified. The catalog had already excluded equation, Supabase security, Flutter iOS, graph database and Go repository lenses. No fixes, migration, packaging, account changes, new test code or broad Rust build, test or Clippy run.

### Checks run on this snapshot

| Check | Result and interpretation |
|---|---|
| Desktop Vitest with the 14 paths below | **161 passed.** Queue basics, status, session lifecycle, edits, shell, mail, output revisions and elicitation. |
| Desktop backend process registry | **9 passed** on isolated fixtures after allowing process inspection. Five initial sandbox failures were `spawn EPERM` for `ps`. The successful repeat replaces that run. |
| Ink unit tests | **11 passed** in four files. Slash commands, permission layout, width utilities and Markdown cache. |
| TypeScript and formatting | `../node_modules/.bin/tsc --noEmit` in both `ui/desktop` and `ui/text` passed. `cargo fmt --all -- --check` passed. |
| Documentation evidence | Against tracked paths, unique unresolved relative file targets were 31 in `docs/INDEX.md`, 35 in `docs/TODO.md` and two in `README.md`. All were session-log paths. Counts overlap across files. Anchors and remote URLs were excluded. These are pre-existing references. |

**Total of 181 distinct passing tests in 19 files.** No new failing regression was executed for the numbered findings. The procedure descriptions state expected results based on inspected branches. In particular, the existing status timeout test deliberately exercises coalescing, and the existing restore test intentionally rejects the ambiguous disk state. Passing them does not resolve the new recovery questions.

**Environment note.** The initial Desktop `pnpm run test:run` used system pnpm rather than Hermit. It began an automatic install, cleared shared UI modules and failed registry access. I stopped it, restored dependencies with cached pnpm 10.30.3 and `install --frozen-lockfile --offline --ignore-scripts`, restored Electron 41.10.3 from its cached archive and ran local binaries directly. There was a warning for an absent Windows binary link on macOS. No package downloads, lockfile edits or SDK regeneration were needed for the successful rerun. The generated pnpm scratch store was moved outside the checkout. Ignored dependency contents were regenerated, not verified byte for byte against their initial state. The checks do not establish a packaged build.

**Repeat the passing checks from the repository root** with a compatible already-installed workspace. The process test needs permission to inspect its disposable processes.

```sh
cargo fmt --all -- --check
cd ui/desktop
../node_modules/.bin/tsc --noEmit
../node_modules/.bin/vitest run \
  src/acp/runStatus.test.ts src/hooks/useRunStatus.test.tsx \
  src/components/ChatInput.test.tsx src/main/emailIpc.test.ts \
  src/main/sessionRecoveryRegistry.test.ts src/utils/crashRecovery.test.ts \
  src/acp/__tests__/chatSessionLifecycle.test.ts src/acp/__tests__/elicitationRequests.test.ts \
  src/acp/__tests__/chatSessionStore.test.ts src/acp/__tests__/chatSessionController.test.ts \
  src/acp/outputRevisions.test.ts src/hooks/useChatSession.test.tsx \
  src/shell/sessionController.test.ts src/components/ElicitationRequest.test.tsx
../node_modules/.bin/vitest run src/backendProcessRegistry.test.ts
cd ../text
../node_modules/.bin/tsc --noEmit
node --import tsx --test src/slashCommands.test.ts src/components/PermissionPrompt.test.tsx src/markdown.test.ts src/utils.test.ts
```

### Repair sequence and residual risk

1. **Contain file loss first.** Prove the target invariant in 01 without invoking a real delete. Use independent fixture roots for 07–08. Validate 05 and 06 separately so a readable file cannot mask a conversion error.
2. **Make outcomes explicit.** Pair 02 with 10–11. Pair 03 with 09 while keeping edit state and durable backend acknowledgement distinct. Test cancellation before and after provider acceptance. Preserve unknown outcomes for human review.
3. **Recover without replaying side effects.** Resolve 04’s ambiguous history, then 12, 14 and 15’s status and receipt lifetimes. Require negative tests alongside healthy paths.
4. **Complete bounded follow-ups.** Cover 13 and 16–24 with focused fixtures. For 25, update evidence references only after selecting the source baseline. Keep native OS checks and long-running measurements separately visible.
5. **Gate closure on evidence.** In a later authorized implementation run, use the existing Rust fixtures in `output_revisions_test.rs`, `orchestrator.rs`, `summon.rs`, `action_required_manager.rs`, `frontend_tool_result_router.rs` and the controller modules. Add the negative cases above and rerun the focused UI tests. Full-suite, live-provider, platform and distribution evidence remains outstanding.

The present decision is to prioritize remediation and verification in that order. This report neither marks backlog items complete nor changes the release state.
