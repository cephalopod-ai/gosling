# 2026-12-13 — Interrupted coding work and provider handoff

## Scope and execution plan

The operator requested local implementation, tests and independent review in
gosling. Observed clean `main` at `8cfa904b9663fbe4440cfe5130e769ca6b713275`
(`git status`, `git rev-parse HEAD`). No subsequent commits. The two commits after
`c7fccc496` include account selection, extension and scoped credential repairs,
the mid-turn boundary and Rust generic caller fixes. Preserve those changes,
ADR 0002, 0019–0021 and 0023, the seven planning capabilities and both off defaults.
No publication, account changes, live inference, deployment or destructive work.

Rust 2021, MSRV 1.91.1, Hermit Rust 1.92, Apple silicon macOS. Core defaults,
rustls-only CLI, locked offline dependencies. Temporary HOME and GOSLING_PATH_ROOT,
native keyring disabled, serial tests, scripted and loopback providers. No changes
to dependencies, SDK DTOs, schema v38, provider routing, catalog ownership or
orchestration. Dory, Giles and external indexes are unnecessary.

## Finding and disposition

| Finding at the reviewed revision | Implementation and evidence |
| --- | --- |
| A real limited Developer response was classified as successful. | Reproduced. Developer `analyze` keeps the report and binds structured coverage to its request, report, root and file revisions. `edit` and `write` identify the new revision. Observation, selector, compaction, Session History and handoff distinguish historical, incomplete and applicable evidence. A retained operation requires an exact local receipt. |
| A decision from A was attributed to B, and the two writes could tear. | Reproduced row 2 for row 1. Rollup v2 inherits matching facts, cites only unique authorized source lines, and leaves synthetic origins unknown. Worker I/O precedes a guarded SQLite commit of summary, cursor and facts. Paired ACP and handoff reads, rollback on injected failure, reopen, retry, races, deletion, skipped pages and legacy downgrade are covered. |
| The catalog returned a flat list with zero of three stages and a limit of one concealed a tie. | Reproduced both. Native Skills ranks each requested instance and subject, checks exclusions and competition before truncation, and can abstain. Tool and prompt fixtures include repeated targets, conditions, Node.js, no edits, direct IDs, references and absent catalogs. Loaded digests are file-specific. |
| Synthetic references could not establish recovery. | `tests/coding_recovery.rs` uses real dispatch, failure, limited retry, parallel calls, directory hint, lossy compaction, dropped stream, close/reopen, checkpoint, historical paging, changed file, approved edit and second review. An unrelated diagnostic stays open. A provider-owned fork receives a bootstrap with no hosted tools. Agent replies are scripted. |
| Packet estimates obscured auxiliary usage and historical fixed-window notes were stale. | Separate content-free worker diagnostics track attempts, outcome, and partial or unknown usage. Shadow cannot update generated state. See [measurements](../../../crates/gosling/tests/MEMORY_MANAGER_EVAL.md) for before/after estimates and the current scaling policy. |

## Independent review and remediation

Implementation was split by Developer evidence, SQLite rollup, Skills, usage and
the journey fixture. Separate read-only reviewers checked storage, skill
selection and the integrated recovery path. Material corrections included
mixed-source and skipped pages, a stale pre-switch summary, repeated compaction
of a quoted request, ambiguous IDs, edit-before-review invalidation, overlapping
roots, loss of conditional language and disjoint versus coordinated exclusions.
A versioned handoff source hash also detects in-place edits before activation.
See [architecture](../../architecture.md#coding-evidence-and-recovery) and
[ADR 0019](../../adr/0019-full-session-handoff-continuity.md).

## Final validation

The same isolated library command at the reviewed baseline and in the patched
tree produced these results. Three Docker-dependent tests were excluded in both.
The four ignored library cases are manual benchmarks.

| Core library | Passed | Failed | Ignored | Filtered |
| --- | ---: | ---: | ---: | ---: |
| `8cfa904b9` in a temporary checkout | 2,329 | 27 | 4 | 3 |
| Patched | 2,363 | 23 | 4 | 3 |

The failure set shrank by the ACP handoff memo assertion and three prompt
snapshots. The 23 remaining failures match baseline by name. They cover
extension dispatch (2), execution manager sessions (11), shell hook PATH (1),
working directory approvals (7) and interrupted plugin installs (2). The
hook passes alone in both trees. These are open baseline failures. No
approval rule was relaxed to satisfy a test.

```sh
source bin/activate-hermit
cargo fmt --all -- --check
cargo build --locked -p gosling
cargo clippy --locked -p gosling --all-targets -- -D warnings
cargo test --locked -p gosling --lib -- --skip kill_terminates_exec_process_without_stopping_container --skip kill_is_a_noop_when_container_is_gone --skip test_remove_extension_kills_docker_exec_process_but_not_container
git diff --check
```

Format, build, strict Clippy, whitespace and changed documentation links passed.
The temporary schema run used the core build's `generate-acp-schema` and the
existing SDK generator. Schema, metadata and generated TypeScript were identical
to the checkout. SDK and test type checks, seven SDK tests, Desktop type checking
and 63 Desktop tests in seven handoff and ACP files passed. All 36 Rust SDK
type tests passed. A first temporary TS run picked up workspace Zod 4. Restoring
the SDK's installed Zod 3 resolution in the temporary copy fixed it.

A pressure regression exposed a lost message ID when two unknown analysis
retries were grouped. Only known ordinary failures and timeouts now share a
diagnostic count. The feature-gated all-extension snapshot also needed the
existing document, planning and website login instructions. The snapshot passed
with the cached V8 build. The corrected pressure case passed with both recovery IDs, the failure and the repeated review intact.

All 420 focused library tests passed. These overlap the library total.
The separate code-mode snapshot passed once with 2,401 filtered.
The integration run passed 133 tests across 21 targets with 12 ignored
(nine unsupported ACP cases and three manual memory stress cases).
These counts include the separate journey and memory checks. Child invocations
in the restart fixture count only through the parent test.

| Targets | Passed | Ignored |
| --- | ---: | ---: |
| ACP handoff, input compilation, cancellation, provider, secret invalidation, transport authentication | 56 | 9 |
| Authentication scope, authority restart, client tool policy, tool inspection | 10 | 0 |
| Coding recovery, compaction, context manager, window overrides, interrupted turns, memory evaluation | 37 | 3 |
| Plugin discovery, skill slash commands, session handoff, session history, working directories | 30 | 0 |

Separate checks passed for the ACP extension configuration request (1 with
33 filtered) and rustls CLI secret and Session History MCP tests (5 and 1).
The local library includes 6 Codex ACP, 76 Claude Code and 4 Gemini CLI tests.
The recovery test uses production storage and dispatch with mock providers.
It exercises checkpoint preparation, activation and agent provider updates.
Live registry construction and external tool runtimes were outside this test.
The existing ACP fixtures cover host transition preflight, queuing and rollback.

## Disposition

Move this workflow to maintenance with the recovery, rollup and selection
tests as regression gates. Track the 23 existing failures separately. This is
a local compatibility assessment. Production performance remains unmeasured.

## Limits and rollback

The lookback for diagnostic reconstruction is bounded to 200 candidate rows in
handoff and one preceding page on compacted resume. Retention and the target
budget can omit details. Unavailable output stays unavailable. No package hash,
global index, live model behavior, real account transition, billing estimate or
provider-native resume was verified. The two public split Rust summary writer
methods, `upsert_session_summary` and `replace_session_summary_facts`, were
retired in favor of an internal guarded commit. There are no in-tree callers
left. External Rust users of those methods need an update.

Before reverting, stop writers and back up session data using the usual SQLite
backup procedure. Keep unrelated edits separate. Check and reverse the saved
patch with `git apply --reverse --check` and `git apply --reverse`, or revert the
dedicated commit if one has since been made. Rebuild and repeat the isolated
tests above. No database downgrade is required. An older build can misclassify
partial results and attribute facts to processing windows. Keep the original
ledger and backup available.
