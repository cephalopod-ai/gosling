# 2026-12-20 — Goose evaluation follow-ups

The starting point was gosling `main` at `4c83926ef` on macOS arm64.
This record follows the [six recommendations](2026-12-20-upstream-adaptations.md#recommended-follow-ups-left-unimplemented)
from the first pass. The first four changed the product or its documentation.
The last two evaluated packaging and dependency options.

## Inspecting context

In a saved Desktop chat, click the token meter beside the model name.
[Smart Context Management](../../../documentation/docs/guides/sessions/smart-context-management.md#token-usage)
explains the three sets of numbers. Hover and keyboard focus still expose
the existing compaction controls. Opening or refreshing the dialog requests
`_gosling/unstable/session/context-window` through the generated ACP client.

- The Rust implementation in `context_mgmt/inspection.rs`, the session manager
  and the ACP handler uses the same tokenizer as the compaction check. It counts
  model-visible text, tool calls, text results and framing. A full chat view
  reads at most 200 saved rows. A compacted resume uses the actual tail and
  continuity prefix, accounting for any expansion around tool pairs.
- The dialog keeps recorded request usage and cumulative provider counts separate
  from the current local estimate. Non-text costs and a remote agent's private
  context remain unknown.
- The last in-memory budget can include system instructions and tool definitions.
  A recorded packet adds before and after estimates and counts of dropped and
  summarized blocks. Shadow mode is a preview. The report excludes the content
  of the packet, tool results, messages and pending summaries. It neither changes
  selection policy nor starts a model call. Block counts alone cannot establish
  whether a selection lost important evidence.

## Version comparison

The [comparison](../../../documentation/docs/guides/goose-comparison.md) uses
[Goose v1.64.0](https://github.com/aaif-goose/goose/releases/tag/v1.64.0)
at `360f14ee4` and [gosling source](https://github.com/cephalopod-ai/gosling/tree/4c83926efc270041d7c16996b95061d03b548433)
at `4c83926ef`. Both gosling manifests identify version 1.6.0.
The supplied report named 1.5.0 and the previous comparison used Goose 1.50.1.
The README, indexes and documentation inventory now distinguish the dated source
comparison from features in the working tree. Historical release records remain intact.

## Provider ownership

[Goose #12745](https://github.com/aaif-goose/goose/pull/12745) separates provider
resolution from the agent. [Goose #12880](https://github.com/aaif-goose/goose/pull/12880)
goes further and replaces its agent ownership model. Gosling's private
`agents/agent/provider_lifecycle.rs` keeps one provider slot and transition lock
per agent, preserving workspace credentials, permission observers and host policy.
The agent still coordinates handoffs, turn leases, failover and checkpoints.
The conversation-domain move in [ARC-GSL-002](../../TODO.md) remains open.

The new cancellation test reproduced a disconnect that saved an account change
while a reader held the old live provider. Cancellation then left the two states
inconsistent. Publication now acquires the slot before starting the durable
change and replaces the live instance as soon as persistence succeeds. A profile
switch uses the existing 30-second mode negotiation deadline. A rejected or
stalled candidate leaves the previous binding in place.

## Tool hooks

The [hook guide](../../../documentation/docs/guides/context-engineering/hooks.md)
describes the new correlation ID and outcome. Failures distinguish a tool error
from a dispatch error. Hook input excludes result content and underlying errors.
Command hooks get a copy with common credential fields and recognizable secrets
masked. The host still matches rules against the original target. Scripts must
handle a whole command or path becoming `[REDACTED]` and a missing ID. This
filter is heuristic. Prompt and assistant text hooks retain their existing input.

## Desktop backend measurement

Keep one bundled executable for now. The installed v1.6.0 arm64 backend weighs
98,176,928 bytes (93.63 MiB), about 25.8% of the 363.13 MiB app's uncompressed
regular files. Its SHA-256 matched the local release CLI, staged backend and
packaged arm64 output. The build predates `4c83926ef`. Its exact revision is unknown.

The packaged [Desktop launcher](../../../ui/desktop/src/goslingServe.ts) started
the installed backend on loopback. It polled `/status` with its normal 100 ms
retry and initialized ACP over an authenticated WebSocket using the Desktop
capabilities. Temporary directories isolated settings and diagnostics. Keyring
access and off-host networking were disabled. All 24 starts and shutdowns
succeeded. The table excludes two warm-up pairs. Both times start at launch.

| Settings | Runs | Median to ready (range) | Median to initialized ACP (range) |
| --- | ---: | ---: | ---: |
| Fresh | 10 | 29.5 ms (16.8–120.8) | 60.8 ms (45.2–156.8) |
| Reused, no sessions | 10 | 13.6 ms (11.9–17.2) | 18.6 ms (16.0–27.3) |

Four fresh runs needed a second poll. These numbers exclude Electron, rendering
and provider startup. A separate stdio check with the Developer built-in passed
70 launches. After five warm-up pairs its medians were 105.9 ms fresh and
50.5 ms reused. That check included the sandbox launcher and concurrent
compilation, with an outlier above two seconds. The two experiments measure
different paths and give no estimate of the benefit of a smaller binary.

Desktop also uses `desktop-email --supervised`, launches `session-history-mcp`
for provider-owned tools and depends on the CLI to register built-in MCP servers.
An ACP-only executable would have to preserve those paths. The release profile
already strips symbols and enables thin LTO. A useful next comparison would
keep the CLI entry points and system keyring, omit the terminal interface and
CLI updater from the Desktop build, and measure signed size and first usable
window on matched builds. No packaging change or lean build was made here.

## TLS review

Keep the lockfile unchanged during this work. The seven release target graphs,
including portable musl, resolved Rustls 0.23.46 with AWS-LC and ring present.
The [locked AWS-LC implementation](https://raw.githubusercontent.com/rustls/rustls/v/0.23.46/rustls/src/crypto/aws_lc_rs/mod.rs)
already offers the group discussed in [Goose #14115](https://github.com/aaif-goose/goose/pull/14115).
[Rustls 0.23.48](https://github.com/rustls/rustls/releases/tag/v/0.23.48)
changes the default preference. In [0.23.49](https://raw.githubusercontent.com/rustls/rustls/v/0.23.49/rustls/Cargo.toml)
the preference flag only enables AWS-LC, so applying it globally could also
pull that backend into ring-only builds.

The workspace version range allows a targeted lockfile trial.
[The 0.23.49 release](https://github.com/rustls/rustls/releases/tag/v/0.23.49)
changes client and server handshake defaults. Compare provider and MCP streaming,
custom CAs, client identities, proxies, ACP and mail against local fixtures
before adoption. Include native TLS builds because their mail path still uses
Rustls. Negotiation still needs to be checked with real endpoints or local fixtures.

## Verification

Hermit Rust 1.92.0 on macOS arm64, locked offline dependencies and isolated test
roots. The Rust test profile enabled `code-mode,rustls-tls,system-keyring,otel,telemetry`.
Formatting and Clippy with warnings denied passed for the core and SDK types
libraries. The table covers 190 distinct targeted tests and additional checks.

| Area | Result |
| --- | --- |
| Core | 66 focused tests passed across lifecycle, hooks, planning, cancellation, token counting, context inspection and packet selection. The new disconnect test failed on the old publication order and passed after the change. |
| Integration | 19 passed across ACP custom requests, handoffs, compaction and turn lease revocation. The final ACP rerun verified exact provider counts, missing-session errors and an active one-row resume. |
| TLS | Six local certificate and configuration tests passed on the locked Rustls path. The seven release targets were checked through Cargo feature graphs only. |
| SDK | Regenerated ACP metadata, schema and client. TypeScript compilation, test typechecking and four callback tests passed. |
| Desktop | 54 focused tests and 21 locale tests passed. Verified that the hub closes its alert on blur without a session query. Typechecking, scoped lint and formatting, locale sync and extraction passed. The 36 new messages use English fallback text in 15 alternate catalogs. |
| Browser | Isolated Chromium used the real meter, theme and modal with fixture counts. Checked keyboard activation, refresh, scrolling, Escape and focus return at 360 × 560 and 1024 × 900. The first run exposed lost focus after close. The corrected version restored the trigger without reopening the popup. |
| Documentation | 20 targeted tests passed. All three changed guides compiled. The comparison check covered 48 pinned source locations and 31 local links and anchors. The hook examples and this log's local links also passed their checks. |

No full suite, live provider calls, cross-platform builds, signed installer or
reinstallation. The preview exercised browser components independently of
Electron. Runtime changes are in source and the installed app is unchanged.

## Context inspection audit and repairs

On 2026-12-20 the audit started with a clean `main` at `e7ac38a6c` on macOS arm64.
The scope was the latest saved-chat feature and the provider handoff, composer
and compaction controls it touches. The other evaluation topics above were
outside this pass. The first pass recorded source findings and 105 passing
Desktop tests before comparing detailed session logs. The documentation index
already contained historical summaries. An independent source review checked
the findings and the patch.

### User actions and boundaries

| Action | Expected effect and feedback |
| --- | --- |
| Hover over or focus the meter | Show supported compaction settings. Reading preferences does not inspect a chat or start compaction. |
| Open or refresh a saved chat's report | One ACP aggregate read per action. The dialog shows loading, then counts or a generic error with retry. Closing or switching chats invalidates the pending result. |
| Edit a percentage | Save writes the edited preference as a fraction. Escape cancels the draft. Only **Compact now** requests manual compaction. |
| Change providers | A usage update replaces the current measurement. Accumulated input and output remain available. |

### Findings in repair order

Locations refer to the starting revision under `crates/gosling/src` and
`ui/desktop/src`. The Desktop failures were reproduced with fixtures. The two
Rust findings have direct source evidence and compiled regression assertions.

| Priority and area | Evidence and impact | Repair and guardrail |
| --- | --- | --- |
| Medium · selection counts | `context_mgmt/inspection.rs:26–27` used `.len()` on records grouped in `packet.rs:323–343`. One discarded tool exchange could display as one block. A run of 90 summarized messages could also display as one. | Sum the recorded drop counts and original message counts. Exercise paired drops in applied and shadow modes and a long summary in `packet.rs`. |
| Medium · token comparison | `packet.rs:287–289,515,535–543` compared one chat count with a sum of slot budgets. The per-message reply primer in `selector.rs:9–11` and `token_counter.rs:180–196` added six spurious tokens for three unchanged messages. Repairs could also alter the final count. | Count the assembled messages after conversation repair on the same basis as the input. Check unchanged and summarized packets. This adds a counting pass when building a packet. |
| Medium · stale provider data | `acp/adapter/goslingSessionNotifications.ts:19–21` omitted a missing measurement from a merge in `acp/chatSessionStore.ts:908`. The store test expected 29,000 tokens to survive a switch. That conflicts with [ADR-0019](../../adr/0019-full-session-handoff-continuity.md) and `session/session_manager/handoff_storage.rs:333–351`, which clears it. | Replace the field on each usage snapshot. The store regression covers an absent measurement, explicit zero, a new request and cumulative usage. |
| Medium · misleading meter | `components/bottom_menu/ContextWindowIndicator.tsx:31–34,78–86` and `ContextWindowDialog.tsx:226–227` treated a managed estimate as a request and missing usage as a measured zero. Rounding showed 1.5M of 2M as full and delayed warning colors past 75% and 90%. | Use the same reading in the meter and dialog. Keep managed providers neutral. Test the limit-only state, measured zero, three significant digits and both warning boundaries. |
| High · composer access | `components/ChatInput.tsx:360–371,1596–1618` unmounted the inspector below 480 px. With a plan, pricing and long names, a 588 px bar also overflowed and pushed Send off-screen. | Keep the same trigger mounted. Shorten the meter, mode and plan labels below 768 px of inner width. Keep the existing secondary-control cutoff at 480 px. Constrain model, folder and branch widths. Check both cutoffs, focus and a live resize. |
| Medium · keyboard and focus | `components/alerts/AlertBox.tsx:143–224` used unnamed controls and `onMouseDown` for Save. Enter on Save did nothing. Disabling a focused field on save dismissed the popover. `BottomMenuAlertPopover.tsx:230–263` also exposed a button on the hub with no action. | Name the controls, use native button activation, keep focus through save and handle Escape. Render static usage when no action exists. Check Enter, Space, pointer, draft retention on rejection and hub focus. |
| Medium · stale settings | `AlertBox.tsx:94–95,123` let a late read replace a draft or a successful 70% save with an old 50% value. A zero threshold still advertised a target. | Let untouched fields follow the read, preserve drafts and completed saves, and suppress the disabled target. Tests cover each ordering. Added six localized messages and clarified the reduction label in the alternate catalogs. |

### Counterexamples and validation

- The ACP handler in `acp/server/manage_sessions.rs:642–689` checks the session
  identifier. The viewer guards each pending response by identity. Tests cover
  close and reopen, switching chats, empty results, loading, disabled refresh,
  rejected reads and retry. Raw errors and extra message fields stayed hidden.
  No query ran on hover or in the hub. The inspection path neither changes the
  selection policy nor adds a wire field, permission or migration.
- The workflow review covered read feedback, recovery and stale results
  (WFG-001, 005, 013), incorrect states and inaccessible actions (002, 004,
  008, 014), and the disabled refresh control (010). Bulk actions, approvals,
  companion CLI operations and queued writes do not apply to this single read.
  The timing, data integrity and reliability checks stayed within this workflow.
- **Desktop** — 148 tests passed across 11 Vitest files covering the meter,
  composer, alerts, chat store and adapter, context limits, directory, model
  and plan controls. TypeScript, scoped ESLint and Prettier passed. Locale
  extraction, compilation, 21 sync tests and all 15 alternate catalogs passed.
  The pinned pnpm restored UI dependencies after the system pnpm failed.
  The lockfile stayed unchanged.
- **Chromium** — Playwright exercised the real React composer, meter, popover
  and dialog with fixture ACP, settings and Electron services. The composer
  fit 13 viewport widths from 320 to 1240 px. Another 66 English and German
  cases covered 11 container widths and three usage states. The maximum
  horizontal overflow was zero, the model trigger stayed at least 64 px wide
  and Send stayed 32 px wide. Open, resize, refresh, Escape, focus return and
  single saves passed. The preference action buttons measured 24 × 24 px.
- **Rust** — `cargo fmt --all -- --check` and
  `cargo check --locked --offline -p gosling --features code-mode,rustls-tls,system-keyring,otel,telemetry --tests`
  passed. The user limited Rust validation to compilation and formatting.
  Rust tests and Clippy were not run.
- **Documentation** — corrected the [meter and compaction guide](../../../documentation/docs/guides/sessions/smart-context-management.md#token-usage)
  where it promised a progress bar. The guide compiled as MDX, nine
  documentation-map tests passed and local links and whitespace were checked.

The design review sampled action clarity, responsive layout and accessibility
(gates 1, 4 and 5). Keyboard, focus order, accessible names and target size
were checked on these controls only. Remaining checks include executing the
Rust packet and inspection tests, native Electron with a live provider switch,
screen-reader use and language review. Existing inspection strings still use
English fallbacks in alternate locales. No release build or broad suite ran.
