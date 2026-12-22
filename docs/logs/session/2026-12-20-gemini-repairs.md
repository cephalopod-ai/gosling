# 2026-12-20 — Gemini report verification and repairs

## Scope and baseline

The operator selected `docs/archive/gemini-comprehensive-audit-20DEC2026.md` after clarification.
This local addendum preserves that untracked report unchanged. The initial checkout
was main at `e73acf82759c4489cd363801978df196ab8fae81`, with no tracked edits.
The 87 IDs below refer to the report's source locations, including MED-22 for
OAuth and MED-07 for Config, despite a conflicting cross-reference. The original
severity is retained in each ID. The report is static, so every change needs
confirmation in source, a focused regression or an explicit verification limit.

## Repair order and dependencies

Work by shared state, with independent groups eligible to proceed concurrently.
Use `git diff e73acf827 -- <paths>` for the checkpoints below. No release, install,
live accounts, external messages or broad suite. Rust uses Hermit, edition 2021,
locked dependencies, isolated Gosling roots and the repository's macOS linker
workaround. The initial formatting check showed no differences.

| Group | Source IDs | Baseline to compare and checks |
| --- | --- | --- |
| Host dispatch | CRIT-03, HIGH-01–09, MED-02–03, MED-10, LOW-01–02 | Agent, permission, hook and extension manager entry points. Check tool results, scope, policy, cancellation, nested dispatch, tree bounds and zero context. |
| Delegation | CRIT-04–05, MED-01, MED-09 | Summon and orchestrator creation, management, summary and teardown. Check parent snapshots, ownership, deadlines and healthy calls. |
| Desktop authority | CRIT-01–02, HIGH-21–24, MED-12 (Desktop), MED-27–32, LOW-08–09 | Window and file grants before IPC operations, TLS, Git, writes, launcher, shutdown and update paths. Compare native grants to renderer requests. |
| Session storage and handoff | HIGH-10, HIGH-13–14, MED-04, MED-06, MED-08, MED-13–16 | Check credential and lease invariants before mutations and transfers, SQL boundaries, startup and restore failure paths. |
| Config, ACP and mail | HIGH-11–12, HIGH-15, MED-05, MED-07, MED-11, MED-12 (Rust), MED-17, MED-24–26, LOW-04–05 | Check scoped requests, store locks, secret and diagnostics handling, cold starts, proxy lifetime and draft identity. |
| Providers | HIGH-19–20, MED-18–22 | Check malformed and valid arguments, stream termination and subprocess or callback cancellation. |
| MCP computer control and CLI | HIGH-16–18, MED-23, LOW-03, LOW-06–07 | Check URL hops and size caps, local file boundaries, scripts, temporary sessions and output escaping. |
| Desktop renderer | HIGH-27–29, MED-34–37, LOW-10–11 | Check active session, approval options, stale results and resource cleanup. |
| SDK and Ink | HIGH-25–26, HIGH-30–32, MED-33, MED-38–39 | Check SSE before concurrent requests, permission lifetime, extension round trips and grid bounds. |

The active architectural references are `docs/architecture.md` and ADRs 0002,
0013, 0017–0021 and 0023. Preserve native folder selection, durable identity,
the planning boundary, the per-turn inspection ceiling and deliberate disconnects.
The original report cannot authorize a new public API, migration or default
credential choice. Validate the shared Rust build in sequence and recheck the
UI consumers after changes to IPC, authentication and transport.

## Disposition and changed behavior

Reviewed the report against the checkout before changing each group. The list
has 5 critical, 32 high, 39 medium and 11 low entries. No complexity rating
was supplied per finding. The group table covers the dependency order, with
MED-12 shared across the two implementations. The entries below count it once.

### Tool execution and permissions

| Finding | Source confirmation, repair and check |
| --- | --- |
| CRIT-03 | Code Mode used raw extension dispatch. It now maps registry IDs back to public tools, shares the host's live inspectors and hooks, and checks recent context, client and planning policy, saved permissions and the transactional skill ceiling. Calls needing approval must be made directly. Each admitted nested call gets its own durable operation. The raw nested route is closed. Inert effect tests cover explicit denial, missing approval, client limits, admitted skills and a successful grant. |
| HIGH-01 | The final reply loop excluded planning denials. It now emits and persists one response per original request. A scripted provider demonstrated no effect or ledger entry. The stored JSON-RPC wrapper and streamed message carry the same reason. |
| HIGH-02 | Failed classifier setup lost the requested ML flags. Scanner fallback preserves them so missing classifiers require review. Checked both flags independently, together and disabled. |
| HIGH-03 | Approval and frontend waits now honor cancellation. Pending approvals stop, and an already emitted frontend action remains in doubt. Tests cover cancellation during each wait and normal completion. |
| HIGH-04 | Extension management omitted session ID, working directory and container. Enabling now passes all three through the host. Subagents and client-bounded sessions cannot mutate the extension set. Tests cover subagent denial and a newly disconnected extension. |
| HIGH-05 | MCP tool errors previously resolved as successful JavaScript values. Callback failures now reject with assistant-visible text. Valid JSON still returns normally. |
| HIGH-06 | Annotation refresh could relax a saved smart-approval denial. Check under the permission write lock before tightening a grant. Tested explicit denial and changed annotations. |
| HIGH-07 | ACP could widen a one-time choice. Missing one-time options now cancel. A persistent choice can still narrow to a single use. Both allow and reject mapping cases pass. |
| HIGH-08 | A crashed blocking hook gave no signal. Unexpected nonzero exits now warn without logging the payload. The hook contract still permits the call unless an explicit denial follows. Checked exit 17, exit 2 and JSON denial. |
| HIGH-09 | Hooks and review workers only owned the immediate child. Shared supervision uses Unix groups or Windows jobs and drains hook pipes concurrently. Unix tests watch a real descendant disappear on timeout or cancellation. |
| MED-03 | The manager reapplied a stricter threshold than the scanner. It now uses the inclusive scanner verdict. The regression sets the threshold to the measured score. |
| LOW-01 | Early frontend replies previously accumulated indefinitely. The router retains the most recent 128, with tests for eviction and receiver retry. |
| LOW-02 | Both auto-compaction decisions now skip the ratio when the context limit is unknown or zero. Normal threshold behavior is covered. |

### Delegation, summaries and workspace access

| Finding | Source confirmation, repair and check |
| --- | --- |
| CRIT-04 | Summon and Orchestrator now create a child from one checked parent snapshot, including selected extensions, workspace restrictions, profile and extension authentication, client policy, lineage and skill limits. Refuse stale parent turns, invalid destinations and disconnected providers. Tested live and reloaded children, rollback and revoked parent authority. |
| CRIT-05 | The operator-wide session capability is deliberate under the [permission guide](../../../documentation/docs/guides/managing-tools/gosling-permissions.md). Kept same-store access. Block subagents and Chat, require Auto or an explicit confirmation for sending and interruption, enforce turn and time limits and restore only the target's authority. Tests cover cancellation, stale credentials, folder scope and permission modes. |
| MED-01 | A dropped subagent could skip extension teardown. A shutdown waiter covers success, failure and cancellation. Checked a real local developer extension. |
| MED-02 | Workspace read roots inside protected directories now fail the same ancestry checks as the directories themselves. Tested siblings and additional roots. |
| MED-09 | Summary input was unbounded. The prompt quotes evidence, accounts for escaped input and both model limits, reserves output space and has a 120-second deadline. Checked cancellation, oversize and normal input. |
| MED-10 | Tree traversal ran synchronously without work limits. It now runs in a scoped blocking worker with cancellation, traversal and byte limits, reporting partial counts. Checked ignores, depth and oversized files. |

### Sessions, handoff and storage

| Finding | Source confirmation, repair and check |
| --- | --- |
| HIGH-10 | A cross-provider transfer inherited incompatible authentication. Refuse it when an account is pinned, bound or disconnected. The operator must choose compatible credentials first. Checked same-provider and unpinned transfers as well. |
| HIGH-13 | An interrupted restore could permanently block retries. Reapplying the latest revision can now reconcile known previous bytes. Unrelated edits and stale hashes still fail. Checked restore failures before and after staging. |
| HIGH-14 | A malformed history policy prevented opening the database. Warn and skip optional startup housekeeping while retaining validation on mutation. |
| MED-04 | Truncation and folder or policy changes acquire the local operation gate and turn lease across persistence and rollback. Covered conflicting active edits. |
| MED-06 | Both searches limit distinct terms to 128 and use literal matching. Pages cap at 1,000. Tested excessive and wildcard-containing queries. |
| MED-08 | Usage recording uses the writer guard. Account selection checks open planning state in the same transaction. Checked usage accumulation and disconnection during planning. |
| MED-13 | Native handoff uses a 120-second deadline. Cancellation marks activation interrupted. Reopen recovers activations with a demonstrably dead owner. Legacy ownerless records and live or reused PIDs remain untouched. |
| MED-14 | Check the database change in a rolled-back transaction before contacting a provider. Detach while waiting, then conditionally persist. On conflict reconcile to the current saved mode. A cancelled or failed rollback leaves Chat until reload. Tests cover RPC ordering, failed persistence and concurrent writes. |
| MED-15 | ACP handoff now fences competing prompts and rechecks source and target, lease and source hash inside the creation transaction. Tested stale snapshots and competing owners. |
| MED-16 | Shell and main credential lists now share alias refresh and status evaluation. Verified that removing a provider updates the picker in the same isolated runtime. |

### Configuration, ACP transport and diagnostics

| Finding | Source confirmation, repair and check |
| --- | --- |
| HIGH-11 | Ordinary ACP reads previously resolved arbitrary environment keys. They now use stored settings, with the existing provider and model selections and masked secret branch. Checked a synthetic secret and an environment-only key. |
| HIGH-12 | HTTP and WebSocket handling and detached work now retain the server runtime paths. ACP 1.0's `cx.spawn` polls queued futures on the connection, so that call alone did not demonstrate a separate Tokio task. Exercised the transport, blocking work and Deno inside a different outer namespace. |
| HIGH-15 | A malformed, empty or non-mapping secrets file now fails reads and mutations without losing its bytes. Missing files and explicit empty mappings remain valid. One test fixture was creating a zero-byte store and now initializes it with an empty mapping. |
| MED-05 | Full diagnostics uses session-export redaction and prompt redaction. Checked a synthetic extension environment value and prompt secret. |
| MED-07 | File and keyring mutations now lock beside the actual secrets file. File stamps and a lock timestamp for gosling keyring writers invalidate stale snapshots. Tested creation, replacement, deletion and competing access. External keychain tools have no file signal. |
| MED-11 | A transient keyring failure previously disabled it process-wide. Retry is now per configuration after 30 seconds. Mandatory keyring mode refuses file fallback. Tests simulate outage and recovery. Existing primary data wins on recovery, so temporary edits can remain in the fallback file without merging. |
| MED-12 | Rust config and secret writes and Desktop file, artifact and update writes stage a sibling file, sync and rename it, then sync the parent where supported. Failure tests check cleanup and preservation of previous bytes. |
| MED-24 | Local TLS generation now serializes creation, checks the key mode and reports cache errors. Files publish individually under the lock. Subsequent reads detect mismatched pairs. Tested isolated cache failures and reuse. |
| MED-25 | Instance ID initialization now rechecks under a file lock, replaces blank files and atomically publishes the ID. Valid IDs still load read-only. Tested competing initializers. |
| MED-26 | Guest listener lifetime now follows the router. Checked that dropping the last owner frees the loopback port. |
| LOW-04 | A public GET could evict other pending CSP entries. Issuance now requires no cache entry. Redeeming a server-authenticated token requires the existing secret and records replay protection for five minutes. Checked concurrent pending tokens, tampering, expiry and replay. |
| LOW-05 | OpenRouter and Tetrate sign-up logging no longer records codes, challenges or response bodies. Reviewed log sites and retained manual sign-in fallback. |

### Providers

| Finding | Source confirmation, repair and check |
| --- | --- |
| HIGH-19 | Four provider decoders now validate object-shaped tool arguments before calling rmcp. Malformed calls retain their IDs with an invalid-parameters error. Tested valid and invalid JSON including streamed Bedrock input. |
| HIGH-20 | Azure refresh serialization no longer holds the token cache write lock across the CLI command. The supervised command has a 30-second deadline. Checked cancellation and cached-token reuse. |
| MED-18 | Provider CLIs use supervised processes with bounded reads and deadlines. Cursor and Gemini pipe prompts via stdin. Checked simulated CLI stalls, large input, stderr and exit cleanup. |
| MED-19 | SSE and NDJSON lines and JSON error bodies are bounded. Oversize error handling retains HTTP status and retry metadata. Checked unterminated lines and an oversized 429. |
| MED-20 | Google streaming now accepts both forms of the data prefix, bounds buffered parts and withholds calls until explicit successful completion. Checked partial JSON, malformed input, interrupted tools and non-success finish reasons. |
| MED-21 | OpenAI fragmented calls now require an unambiguous identity. Responses waits for the completion event before releasing tools. Checked absent and reordered indexes, conflicting IDs, premature DONE and normal completion. |
| MED-22 | OAuth callback listeners are now owned by the sign-in operation. Browser launch runs separately so the listener can time out or cancel. Tested loopback cleanup and port reuse. |

### Computer control and CLI

| Finding | Source confirmation, repair and check |
| --- | --- |
| HIGH-16 | The scraper validates each redirect, rejects invalid or disallowed destinations, pins direct requests to checked DNS answers and stops buffering at 25 MiB. A 30-second deadline covers the chain. Configured proxies still resolve their own upstream targets. |
| HIGH-17 | Linux used a predictable shared script path. Mode 0755 was world-readable, with write access for the owner. Python now receives the source on stdin. |
| HIGH-18 | Ancestor lookup now distinguishes dangling symlinks from missing paths before canonicalization. Checked missing targets, escapes and normal project files. A later filesystem replacement is outside this check. |
| MED-23 | Native automation and Peekaboo now use async process I/O, a 300-second deadline and 256 KiB per retained output stream. Checked bounded process helpers. Cancellation there controls the immediate child. |
| LOW-03 | Explicit startup exits could bypass ephemeral session cleanup. The startup guard closes the pool and removes the temporary store until ownership transfers. Verified failure, cancellation, SIGINT during startup and normal no-session completion. |
| LOW-06 | Script paths now use separate arguments or a fixed Windows command and environment field. Unix script directories are private. Checked literal path handling. |
| LOW-07 | Map and Mermaid templates now use DOM text and restricted popup formatting. Executed both templates against local DOM fixtures. |

### Desktop main process and renderer

| Finding | Source confirmation, repair and check |
| --- | --- |
| CRIT-01 | Startup used an archive setting as its own grant. Settings now check a caller's approved canonical directory and reject broad or sensitive archive roots. Previously saved folders may require a new picker selection. Explicit window-scoped picker grants remain supported under ADR 0017. |
| CRIT-02 | An artifact routing entry admitted arbitrary outside files. Routing now only describes a file. Reads require a permitted root or an explicit file picker grant. Trash requires folder authority. Checked cross-window denial and native selection. |
| HIGH-21 | Opening a directory or artifact previously allowed executable paths. Directory opening excludes app bundles and native file opening uses allowed document and media types. Unsupported artifacts are revealed. |
| HIGH-22 | Worktree listing and branch switching now share restricted Git arguments including hooks and fsmonitor suppression. Mocked invocations check the exact arguments. |
| HIGH-23 | Recovery registration no longer trusts renderer working directories. It uses the live window directory or an approved canonical path. Tested moves and sensitive-root rejection. |
| HIGH-24 | External HTTPS now uses platform trust or an explicit pin for the registered endpoint. Removed implicit first-use trust and the startup wildcard. A local Electron probe tested the right host and pin, wrong port and wrong pin for HTTPS and WSS. Updated help falls back to English pending translation. |
| HIGH-27 | Inactive mounted chats could publish state or navigate. Only the active chat now handles navigation, context and Find events. Checked equal titles, session switching and single event delivery. |
| HIGH-28 | Standalone confirmation now displays the supplied warning. Tested explanation visibility and option handling. |
| HIGH-29 | App HTML, bridge and CSP state now follow source identity. Tests cover replacing content, delayed proxy completion and blocked protocols before prompts. |
| MED-17 | Mail review previously depended on mutable draft state. Discard, restore and consumption advance the revision. Interactive send checks a worker-supplied digest binding activity, subject and complete body. Tested a long draft, changed subject, stale body and cancellation. The private Desktop and worker versions must match. |
| MED-27 | Launcher security and navigation restrictions are installed before loading. Tested initial window options, navigation and popups. |
| MED-28 | Audio permission now checks the request frame, origin and registered chat window. Tested unrelated windows, camera and unknown permissions. |
| MED-29 | Shutdown waits for outstanding cleanup even after the last backend lease leaves the registry. Verified asynchronous close completion. |
| MED-30 | Protocol startup handling honors single-instance exit on both open-url and argument paths. Tested the rejected-lock branches. |
| MED-31 | GitHub fallback updates validate version, repository, tag, filename, size, allowed hosts and the release asset SHA-256 digest before publication. Missing digests stop fallback downloads. Synthetic tests check corrupted and valid assets. No additional publisher signature was introduced. |
| MED-32 | File and artifact reads now bound the opened descriptor and check its file type, using no-follow and nonblocking flags where supported. Checked symlink replacement after initial authorization. |
| MED-34 | Settings startup now isolates a failed read and displays warnings from the refreshed extension list. Tested rejected reads and changing warnings. |
| MED-35 | Failed preview reads now leave loading state and show a recoverable error. Stale completions cannot replace the current preview. |
| MED-36 | Capture can be cancelled while permission, a worklet or transcription is pending. Inactive chats stop recording. A late transcript can update a draft without stealing focus or sending. Exercised deferred completion and caller controls. |
| MED-37 | Markdown preparation now derives from current content during render. Checked math on initial render. |
| LOW-08 | Protocol links now target a ready chat document. Readiness resets on navigation. Checked delivery when React is ready before the main frame finishes. |
| LOW-09 | Folder dialogs use the focused window's main-process directory. Checked moves and home fallback without executing renderer code. |
| LOW-10 | Message memoization now includes workspace identity. Tested links changing with an otherwise unchanged message. |
| LOW-11 | Folder options now reflect the actual ACP choices individually. Both single-option cases deliver the matching option ID. |

### SDK and Ink

| Finding | Source confirmation, repair and check |
| --- | --- |
| HIGH-25 | EOF and read errors previously left pending requests unresolved. Transport cleanup now closes or errors the reader and aborts outstanding work. Tested a pending real ACP client request against a mock HTTP server. |
| HIGH-26 | Session creation and loads now share one stream-opening promise per session. Requests await GET success before POST. Losing a session stream closes the transport because the SDK cannot selectively reject requests that lost their reply path. Exercised races, failed opens and session-only EOF. |
| MED-33 | A failed connection GET retained an allocated ID. Publish the ID only after the stream opens and release failed allocations. A failed Web Streams write already ends that writer, so retrying the same writer was never a supported recovery path. |
| HIGH-30 | Parallel permission prompts used one mutable resolver. A FIFO queue now rejects stale input and drains on interruption or teardown. Checked two pending requests in a simulated terminal. |
| HIGH-31 | Extension toggles now retain complete server-returned configurations. Exercised HTTP headers, stdio environment, nested names, builtins and allowlists. |
| HIGH-32 | Ctrl+C now dismisses an active overlay without exiting the terminal. Checked overlay dismissal and ordinary interruption in a pseudo-terminal. |
| MED-38 | Expanded tools and selection keys no longer edit the prompt beneath them. Tested pasted multiline input, editing and overlay controls. |
| MED-39 | Recalculated rows, text truncation, scroll limits and width for fixed terminal panels. Checked small and ordinary grids. Layouts below the application's existing minimum remain outside the check. |

## Recheck and verification

Compared the workflows against the original revision, then reviewed the combined
changes at their call sites. The initial targeted samples passed 64 core, 95
MCP, 92 Desktop main, 145 Desktop renderer, 7 SDK and 7 Ink tests. Those
samples did not exercise the new failures. The SDK disconnect previously
stalled, a pre-change CLI binary left temporary state on SIGINT during startup,
and new renderer fixtures demonstrated stale state and failed cancellation.
Two previous Desktop positives granted arbitrary files through renderer metadata.
They now exercise the real native-selection IPC with a simulated user choice.

Cross-review prompted follow-up changes to propagate runtime paths and writer
leases through nested tasks, use the host workspace and manager for delegated
credentials, reject stale cached target authority, handle mode conflicts and
dropped activations, and withhold incomplete provider calls. The UI review also
caught a queued link after readiness, shared-host certificate handling, pending
microphone controls and a lost session-only reply stream. Rechecked the affected
paths after the changes. A real V8 callback read from an inert trusted fixture,
caught a denied write and recorded exactly the read. Separate ACP stores,
pre-tool cancellation and active manager retention also passed.

The first combined compile caught a missing Gemini provider descriptor, restored
from the original before rerunning. The first host run had three failed assertions.
The rerun checks the persisted JSON-RPC wrapper, uses distinct inputs to isolate
permissions from repeated-call detection, and retains structured skill denials
when inspection stops execution before the ledger. A large existing renderer
inventory test exceeded five seconds during concurrent work. It passed with
two workers and a 15-second test timeout without changing the test source.

### Final focused results

| Surface | Final passing checks | Selection |
| --- | ---: | --- |
| gosling library | 568 | Locked offline Hermit tests with code-mode, rustls-tls and system-keyring. Selected agent authority, extension, planning, security, transport, config, permission, provider, mail, session, hook and workspace cases. |
| ACP manager | 1 | Active prompt retains its manager cache entry. |
| AWS feature | 57 | Bedrock and Mantle provider and conversion filters, disjoint from the core run. |
| Provider library | 126 | Selected Anthropic, OpenAI, Responses, HTTP status and error tests with rustls-tls. |
| Session integration | 26 | All 21 session handoff cases and five output revision restore cases. |
| MCP | 98 | Computer control and autovisualiser Rust tests. |
| CLI | 12 | Review worker and failed start unit tests, no-session and unknown provider integrations, rustls-tls without default features. |
| Desktop | 341 | Combined Vitest run of 41 affected suites with two workers. |
| SDK and Ink | 32 | 16 SDK and 16 terminal tests. Also exercised a local mock ACP pseudo-terminal. |
| Templates and docs | 11 | Two autovisualiser DOM tests and nine documentation map tests. |

Total of 1,272 passing tests across the selected runs, excluding baseline,
intermediate and repeated passes. Desktop, SDK and Ink typechecks passed.
Scoped Desktop ESLint and Prettier passed. Ran `cargo fmt --all`,
`cargo fmt --all -- --check` and `git diff --check`. Checked untracked source
files for whitespace and matched the 87 table entries to the original IDs.
The [remote server guide](../../../documentation/docs/guides/remote-gosling-server.md),
[permission guide](../../../documentation/docs/guides/managing-tools/gosling-permissions.md)
and [keyring guidance](../../../documentation/docs/troubleshooting/known-issues.md)
now describe the corresponding behavior. No dependency or lockfile changes.

### Verification limits

The status is `completed_with_partial_verification`. Checks ran on macOS with
isolated data, fixtures, temporary files and loopback services. No full suite,
broad audit, Clippy run, merge or release. Native Windows and Linux behavior,
native keychain and sign-in, production downloads, external provider and proxy
behavior, physical microphones, real mail delivery, and power loss during writes
remain unverified. A blocking OS filesystem call or an already launched browser
may outlive cancellation. No automatic migration of legacy activation owners,
archive permissions or conflicting fallback credentials was attempted.

## Follow-up review of 1b96d9413

On 2026-12-20 the operator requested a second review of the committed repairs.
Compared `e73acf827..1b96d9413` in a clean checkout, then examined the new
working-tree changes against `1b96d9413`. The original report and earlier
results above are historical. For keyring recovery, the guidance below
supersedes the earlier MED-11 entry.

This was a non-blind review of the same 87 IDs with independent groups
reassigned across reviewers. The counts below assign MED-12 to configuration
and MED-17 to the renderer and mail group. Rechecked all groups by source.
Follow-up changes touch 35 original IDs (3 critical, 14 high, 15 medium, 3 low).
Several IDs share one fix. The other 52 needed no additional change in this
review. Complexity describes the follow-up work per group. Original severity
labels are retained. No fleet-wide or cross-platform assurance is implied.

### Review order and results

Checked host authority and resource ownership first, then caller behavior and
persistence. Independent groups used isolated stores, fake transports and
temporary files in parallel. Rust builds shared Cargo's target lock. The
combined Desktop run covered both sides of the IPC changes.

| Group | IDs reviewed | IDs with follow-up changes | Complexity | Repairs and checks |
| --- | ---: | --- | --- | --- |
| Host dispatch | 13 | HIGH-03, HIGH-04, HIGH-06 | high | `Agent::reply_stream`, `tool_execution` and the permission inspector now stop on cancellation even if the provider parks, retain saved extensions on rejected management calls and preserve denials made during classification. Tested genuine MCP errors, approval retries, nested Code Mode calls and ordinary frontend completion. |
| Delegation and prompts | 6 | CRIT-05, MED-01 | high | `drain_managed_agent_reply` reports terminal errors with partial work and stops on unanswered requests for input. `subagent_handler` cancels matching questions. Dropping a synchronous Summon now aborts its task. Dropped elicitations release their registration, and ACP and Claude Code reject late approvals. Checked normal replies, a loopback request with no deadline and cancellation before and during a wait. Operator access to other sessions in the same store remains intentional. |
| Sessions | 10 | MED-04, MED-13, MED-14, MED-15 | high | ACP activation fences working-directory edits and still supports dormant sessions. Provider mode changes serialize permission routing and bound RPCs and storage waits. New handoff checkpoints use a v3 source hash to check the current mode, credentials, provider, workspace and tool policy inside the transaction. Also check the target model. Valid transfers and old v2 revision checks still pass. No schema change. |
| Secret storage and exports | 12 | MED-05, MED-07, MED-11 | high | `Config` records the selected backend before an automatic or required-keyring edit and watches peer changes. A known primary outage blocks access until retry. An automatic file edit stays on the file backend. A conflicting recovered keyring requires an explicit choice. No merge, copy or deletion. Full diagnostics, redacted exports and shares stop if stored secrets cannot be loaded. Tested simulated recovery, peer edits, explicit storage choices, summary reports and ordinary exports. |
| Providers | 7 | HIGH-19, MED-18, MED-19, MED-20 | medium | The Anthropic and Snowflake decoders validate initial arguments even without deltas. Google rejects content after completion and accepts usage trailers. Gemini CLI drains output while writing. Direct HTTP handlers share a bounded reader, and Codex token errors omit response bodies. Tested malformed and normal tool events, a large local pipe fixture and synthetic HTTP responses. Snowflake's stream helper has no current production caller. |
| Computer control and CLI | 7 | HIGH-18, LOW-03 | medium | The document path check handles trailing separators on dangling links. The CLI catches interrupts before creating temporary storage and waits for pending extension startup tasks on failure. Headless temporary sessions also handle Unix SIGTERM. Checked ordinary files, Ctrl+C before and during extension startup, errors, active cancellation and successful completion. |
| Desktop main process | 14 | CRIT-01, CRIT-02, HIGH-23, HIGH-24, MED-29, MED-31, LOW-09 | high | Directory grants stay bound to the selected canonical folder after reload and replacement. Only a mixed native picker can translate a file to its parent. A closed window loses pending selections. The tray uses the approved window callback. Backend secrets follow the saved URL and pin. Shutdown coalesces quit requests and drains leases after an email stop error. Superseded GitHub results cannot replace the current offer. Installation reveals the verified ZIP for manual extraction. Tested native dialog, IPC, tray, updater and shutdown fixtures. |
| Desktop renderer and mail | 10 | HIGH-27, HIGH-29, MED-36, LOW-11 | medium | Only chats on the active route handle events. Obsolete sandbox failures cannot remove the replacement frame. Empty resources finish with a result or an error. Pending microphone startup blocks submission, and late transcripts remain drafts after navigating away. Approval buttons reflect offered options without requiring explanatory text. Checked switching back, a fresh recording, single-option prompts and unchanged mail review. |
| SDK and Ink | 8 | HIGH-25, HIGH-26, HIGH-30, HIGH-31, HIGH-32, MED-33 | high | The HTTP transport reacts to writer abort during pending GETs, releases readers, recognizes split CRLF boundaries and rejects explicit non-SSE responses. DELETE is best effort with a five-second timeout. Ink cancels foreign and late prompts, deduplicates rapid extension and model writes and ignores dismissed picker callbacks. Checked a pending ACP request, normal stream setup, FIFO approvals, overlay controls and small grids. |

### Regression evidence

Before the fixes, focused reproductions showed a managed terminal failure
reported as success, an unanswered prompt hanging a turn, a request surviving
its foreground delegate and a dropped ACP prompt accepting a late approval.
Two handoffs accepted changed authority or a mismatched target. Two simulated
keyring recoveries lost the effect of a fallback edit or deletion. A streamed
Anthropic array became an empty tool call. The SDK abort and framing tests
stalled. Desktop tests demonstrated a changed folder conferring access, an
old backend secret crossing endpoints, a stale update result and a previous
sandbox failure displacing the new frame.

A local Unix probe originally left one temporary directory after early Ctrl+C
and another after SIGTERM during an active headless request. The latter was
also present before this review. After the changes, three runs of each probe
left zero directories. The startup probe exited 130 and the active run returned
the CLI's existing cancellation error. A synthetic terminal also checked two
interrupted approvals and one successful reply. The Desktop IPC inventory test
now includes the existing email registration. The shutdown test waits for the
lease cleanup call across a rejected promise before checking call order.

### Focused verification for the follow-up

| Final selection | Passed |
| --- | ---: |
| gosling library with code-mode, rustls-tls and system-keyring, including real local V8 dispatch, approval routing, session modes, config, providers, planning, delegation and mail filters | 496 |
| ACP and session handoff integration tests | 30 |
| gosling-providers with rustls-tls, selected Anthropic, OpenAI, HTTP and error tests | 136 |
| MCP computer control and autovisualiser | 98 |
| CLI with rustls-tls and no default features, selected startup, cancellation, review worker, provider, diagnostics and export tests | 26 |
| Desktop Vitest, 47 selected files in one run with two workers | 395 |
| SDK HTTP and callbacks | 22 |
| Ink permission, overlay, terminal and utility tests | 19 |
| DOM templates and documentation map | 11 |
| **Total excluding repeated runs and probes** | **1,233** |

Hermit Rust tests used locked offline builds and isolated roots on macOS.
Desktop, SDK and Ink typechecks passed. Scoped Desktop ESLint and Prettier,
SDK formatting, `cargo fmt --all`, its check mode and `git diff --check`
passed. The four Ink files with pre-existing Prettier differences show the
same differences as the baseline. Updated the configuration, keyring,
remote backend, workspaces, CLI and diagnostics guides. No dependency,
lockfile or original report changes.

Status is `completed_with_partial_verification`. The untouched findings
include source-only checks. No broad suite, Clippy, packaged application,
Windows or Linux host, live keychain, remote provider, physical microphone,
actual mail delivery or production update was exercised. A legacy store
without a `secrets.backend` marker cannot identify a previously unseen
unavailable keyring on cold start. External keychain edits still have no
file signal. The marker records selection only. Older checkpoints keep
their existing coverage. Filesystem replacement after a check, forced
process termination and failure during a real installation remain outside
these tests.
