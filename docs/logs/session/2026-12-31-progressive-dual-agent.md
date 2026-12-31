# Progressive dual-agent responses, 2026-12-31

The optional [progressive response mode](../../progressive-dual-agent.md) runs two independent inferences inside one user turn. The preliminary answer and comparison live in user-only rows. The existing parent reply loop retains tool dispatch and approvals.

## Changes

- `crates/gosling/src/agents/agent/progressive/` and `reply_stream.rs` coordinate the snapshot, model routes, admission, cancellation, token and cost limits, and review. `agents/reply_parts.rs` shares the existing price calculation.
- `crates/gosling-providers/src/conversation/` owns the event schema. Conversation merging, session storage and turn closure keep sections distinct and preserve interrupted answers. ACP projects these rows for live updates and replay.
- `crates/gosling-cli/src/session/`, `ui/text/src/` and Desktop’s ACP adapter, store, message types and renderer present the sections. Desktop’s locale catalogs and source hashes include the new labels.
- The new core integration test, CLI loopback fixture and adjacent unit and frontend tests cover the affected paths. The README and documentation index link the configuration guide. The session log has its own ignore exception.

## Local validation

Tests use synthetic data, temporary sessions and a loopback HTTP fixture. The CLI fixture withholds the detailed response until the quick answer reaches stdout. This checks actual delivery order independently of the coordinator’s internal events.

- Rust formatting and Clippy with warnings denied passed for the affected code. The focused library run passed 23 tests covering session closure, usage, cost, comparison and ACP projection.
- The ten `progressive_dual_agent` integration tests passed, including both completion orders, concurrent streams, failure and timeout handling, cancellation, admission, token limits and restoration. Five ACP cancellation tests, one bounded-client policy test, the turn lease revocation test and the restricted-workspace outside-read approval test passed.
- The CLI passed one section-heading test and six executable tests with `--no-default-features --features rustls-tls`. They include a denied write under progressive mode set in YAML, early delivery over stream JSON, quiet output and ordinary success and failure events.
- Desktop passed 75 focused tests across the message renderer, list, session adapter and store. Type checking, targeted ESLint, 21 localization checks and validation of 15 locale catalogs passed.
- The terminal UI passed type checking and five tests, including a preliminary answer arriving between detailed deltas while a tool was on screen.

The first implementation misread milliseconds as metres, split a detailed message when the preliminary answer arrived between deltas, and used a JavaScript array method outside Desktop’s configured target. The comparison, merge and adapter checks cover those paths. Local UI dependencies were restored offline from the frozen lockfile with the repository toolchain and installation scripts disabled.

## Follow-up review and repairs

Reviewed the uncommitted progressive-response changes and their immediate consumers. Six focused regressions failed on the original implementation and passed after the fixes.

- The detailed stream now applies user visibility and audience restrictions before assembling answer text. The ACP history projection filters stored rows for the same audience.
- Progressive provider selection and automatic failover share a session-scope check. An unscoped turn can still recover through its configured fallback.
- The coordinator preserves failure notices through the last lifecycle event. A provider error prevents review. Provider cutoffs invalidate quick answers and comparison reports.
- Each detailed call enforces its effective model allowance. The cumulative budget uses the larger of provider output usage and visible-text estimates.
- The local comparator requires a recognized unit for numeric comparisons and preserves meaningful whitespace. Versions and indentation changes go to semantic review.

The changes are confined to the coordinator and reply integration, ACP history projection, nearby regression tests, CLI output tests and this documentation. No session migration is required. Existing saved data was left in place.

After repair, 62 distinct Rust tests passed, including 15 progressive integration tests, eight CLI tests, and the ACP, session, lease and permission checks. Six timing-sensitive cases also passed in five consecutive repetitions. The 75 Desktop and five terminal tests and both type checks passed. Workspace formatting, Clippy with warnings denied for all targets of the three affected packages, documentation links and whitespace checks passed. The CLI executable tests used the same reduced feature set as the initial validation.

## Remaining qualification

The tests use scripted models. They establish orchestration and presentation behavior for those inputs. Live provider latency, reasoning-effort mappings, semantic review quality, remote cancellation and invoiced cost still need provider-specific qualification. No packaged application, signed build or broad workspace suite was run. No change was merged.
