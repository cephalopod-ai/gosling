# Antigravity turn handling, 2026-12-20

The supplied review *Antigravity turn handling in Cuttlefish and Gosling*
covered five findings. Gosling started on `main` at `e7ac38a6c` on macOS arm64.
The 34 earlier context and Desktop changes were already present. The provider,
reply loop, manifest and CLI guide matched the revision. The original review
remains historical. This entry records the current disposition.

## Scope and baseline

Both Gosling findings share the same serialized stream. They were repaired
together, with ownership first because terminal validation determines whether
the child can serve another turn. The baseline was a source trace and a passing
compile check. Runtime reproduction was deferred at the user's request.

| Finding | Starting behavior | Change and limits |
| --- | --- | --- |
| REL-GOS-001, high, P1 reliability, high complexity | At `providers/antigravity.rs:484–518` the stream borrowed the cached child. Cancellation at `agents/agent/reply_stream.rs:568–577` skipped error cleanup. Unread output could survive for the next request. Only the CLI had a deadline. | The stream takes the child while holding the turn lock. Dropping an unfinished stream retires the supervised process. The agent drops cancelled streams before awaiting session cleanup. Writes and flushes share a 10-minute budget. Only nonempty response deltas renew the 10-minute read budget. The turn ceiling is 30 minutes. |
| CON-GOS-002, medium, P2 correctness, low complexity | At `antigravity.rs:543–585` a missing result fell through to usage. A final-only answer lost all its text. | Require a result object with successful status before caching the child. Deliver the final response only if no text streamed, followed by usage once. Failed or malformed turns produce an error and leave the slot empty. |

The deadlines follow `providers/base.rs` and the overall limit in
`providers/muse_code.rs`. Long tool-only work can hit the stall limit. Check
the workspace before retrying an interrupted turn because tool effects can
outlive the process. See the [CLI guide](../../../documentation/docs/guides/cli-providers.md#interrupted-antigravity-turns).

## Review and verification

- Reviewed the `agents/reply_parts.rs` stream wrapper, the agent cancellation
  and retry paths, `gosling-providers/src/base.rs` stream collection,
  `providers/cli_common.rs` and `subprocess.rs` supervision. The process drops
  before a terminal error is yielded, even if the consumer never polls again.
  The separate success path unlocks before yielding final text or usage.
- The captured CLI fixture and [handoff decision](../../adr/0019-full-session-handoff-continuity.md)
  still govern delivery. Auto-only permission checks, model changes, the
  50-message replay bound, cache accounting and context-error classification
  remain intact. No new drift was identified in the mapped source contracts.
  No wire format, parser for tagged tools, schema or retry policy was added.
- Nine new cases in `providers/antigravity.rs` cover cancellation after a delta
  and fresh history replay, cancellation during I/O, write and read stalls,
  status-only output, total duration despite deltas, malformed terminals and
  EOF, a missing result after partial output, final-only output and clean reuse.
  The manifest enables Tokio's paused clock for tests only. The lockfile is unchanged.
- Before and after the repair, `cargo check --locked --offline -p gosling --features code-mode,rustls-tls,system-keyring,otel,telemetry --tests` passed.
  `cargo fmt --all -- --check`, `git diff --check`, CLI guide MDX compilation
  and nine documentation-map tests passed. The four-file portable patch includes
  the two Rust sources, manifest and guide. Forward checks against the clean
  index and reverse checks against the working tree passed. Its SHA-256 is
  `4f4257451331738b075531d0f13aa765644fff0a83d629373bf1b375e8685b58`.
- The Cuttlefish working tree already contained the three repairs over
  `67493b0`. During this check the checkout advanced to `2818e23`. Applying
  its existing patch to a temporary index at `67493b0` reproduced that commit
  exactly. REL-CUT-001 discards stale answers on renewed work, REL-CUT-002
  interrupts only the bound terminal and REL-CUT-003 matches the submitted
  prompt before attaching. Both directions of its existing patch checked out.
  Running `node_modules/.bin/vitest run src/engines/__tests__/antigravity-turns.test.ts`
  in `packages/cuttlefish` passed 14 tests. No Cuttlefish source was changed.
  Identical initial prompts from another CLI can still be indistinguishable.

The [test ledger](../../polish/test-ledger.md) records partial verification.
The two Gosling repairs are implemented and compile-checked. Rust test execution,
Clippy, live CLI generation and platform-specific process cleanup were not run.
The next runtime check is the focused `providers::antigravity::tests` group.
