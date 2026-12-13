# 2026-12-13 — Coding agent context, analysis and recovery

## Scope

Applied the supplied research and draft to gosling at `ef4c847d3`. The execution and
context changes belong here. Cuttlefish owns orchestration and model experiments.
Dory Code owns editor integration. Neither is required at runtime or modified by this work.
The pre-existing aggregated audit in `docs/cloud/` was outside this change.

## Changes and evidence

| Area | Files and behavior | Evidence |
| --- | --- | --- |
| Session memory | `context_mgmt/summarizer/`, `memory.rs`, agent reply entry and stream, CLI configuration and Desktop chat settings | Shadow suppresses writes, provider-owned instruction files stay intact, and cached digests and legacy generated entries respect session identity. |
| Execution history | `context_mgmt/{observation,selector,packet,mod,telemetry,block}.rs`, `session/handoff.rs` | Nonzero exits, timeouts and incomplete results stay distinct. An intervening edit separates failures. Shell side effects, the current turn and unresolved exchanges survive selection. |
| Recovery | Session manager tool operations, Session History extension, CLI history bridge and interaction policy tests | The host checks the message and operation together, rejects imported or ambiguous records, and filters audience and secrets before paging. Provider-owned and planning capabilities stay fixed. |
| Analysis | Developer extension, prompt snapshot, workspace planning access, Cargo manifest and lockfile | Eight operations share one schema. Rust, TypeScript and TSX use syntax. Other sources provide lexical matches. Tests cover scoped reads, ignored paths, cancellation, Unicode, limits and stale hashes. |
| Evaluation | Core and CLI tests, `MEMORY_MANAGER_EVAL.md`, Desktop settings test | Mocked provider and offline fixtures cover history reduction, recovery, catalog cost and settings. |
| Documentation | Architecture registry, architecture guide, ADR 0019, docs index, Developer guide and codebase analysis guide | The former guide described unavailable semantic graphs. The replacement documents the implemented evidence, limitations and hash checks. |
| Validation repair | CLI review handler | Strict Clippy found an existing unchecked byte slice. Patch section extraction now returns a contextual error on invalid UTF-8 boundaries. |
| Catalog sync | Desktop message catalogs and source hashes | Updated the session memory description and synchronized three previously missing Auto Approve labels. All 16 catalogs and the hash manifest changed only at these four keys. |

## Measurements

The parallel-check fixture used 204 of 4,096 tokens and 9,069 of 128,000 from an
estimated 9,103 input tokens. Both removed two repeated searches. The small packet
kept the file and line plus both result IDs. The larger packet kept the response bodies.
The first integration run exposed combined assistant prose and tool requests after
normalization. The selector now preserves that prose. A separate check uses request IDs
to identify parallel output because provider normalization can merge user messages.

On a synthetic 501-line Rust source, the result used 122 estimated tokens versus 2,004 for
the source. The isolated analysis schema used 128 tokens versus 573 for all Developer tools.
These figures describe the fixtures and local tokenizer. They cannot establish task success,
cost savings on real work or a best context budget for a model.

## Validation

Used the Hermit toolchain and locked Cargo dependencies with the macOS linker workaround
recorded in the 2026-12-02 audit repair log. Targeted Rust unit checks covered context,
history, analysis, workspace scope, policy, authority and the prompt snapshot. All 164 passed.
The final targeted validation covered 219 Rust tests in all.

- 164 core tests as described above
- 46 integration tests across compaction, Context Manager, memory reduction, handoff and Session History
- 5 mock delegation and role-boundary tests and 2 context-window override tests
- 2 CLI tests for the scoped stdio bridge and Git patch sections with renames and copies

Strict Clippy passed for the core and CLI libraries and binaries with CLI rustls and default
features disabled. Workspace rustfmt and Git whitespace checks passed. Both architecture
YAML files parsed with unique IDs and existing new scope paths. The eight guide operations,
JSON example and newly introduced local links were checked.

Desktop SummarizerSection Vitest, TypeScript, scoped ESLint and Prettier passed. The
translation check initially found three missing Auto Approve messages. After syncing, the
simultaneous recovery lock test failed once with a missing temporary file. The full locale
check passed on rerun, including extraction, 21 sync tests and validation of 1,439 messages
across 15 non-English locales. No change was made to locking behavior.

## Limits and follow-up

Keep existing defaults and the seven planning capabilities. Recovery needs a retained,
matching operation and cannot restore bytes lost during capture. Source hashes apply to
the file read at that moment. Syntactic callers and tests remain candidates. The current
delegate policy grants extensions as a unit, so granting Developer would also grant editing
and shell tools. A future exploration experiment can pass preselected evidence to a tool-free
delegate. Require measured gains before changing tool disclosure, delegation, model routing
or context defaults. No live model calls, broad suites, stress runs or external repo changes.
