# Source audit and repairs, 2026-12-26

Audits `25b042c8b` and repairs what was confirmed. The first pass used no skill catalog. A second pass applied reliability, state, concurrency, timing, data-flow, input/output, cascade, negative-space and workflow lenses, then rechecked the open Medium and Low rows of the [2026-12-13 audit](../../archive/cloud/2026-12-13-aggregated-code-audit.md).

**Scope.** Behaviour changes since 2026-12-24 and their callers, the writers behind the developer tools, and the open rows above. Security review, playtests and the packaged app were not part of it. The first pass was only partly blind: `docs/TODO.md` and `docs/INDEX.md` had been read first, as `AGENTS.md` requires.

## New findings

| ID | Defect | Repair |
| --- | --- | --- |
| AUD-GOS-101 | `write_file_atomic` renamed a fresh file over the target. An edited script lost its executable bit, a `0600` file took the umask default, a link became a separate file, and a failed write left its temporary file. | The staged file takes the existing permissions before any text is written, links are resolved first, and a failed write removes its staged file. |
| AUD-GOS-102 | `replace_document` had the same link behaviour. | It resolves links the same way. |
| AUD-GOS-103 | `edit` read, changed and wrote a file without a lock, so of two simultaneous edits one could vanish while both reported success. | `write` and `edit` take a lock chosen by the resolved path. It covers one Gosling process, not other programs. |
| AUD-GOS-104 | A local catalog entry has limits but no capabilities, and the picker read that as "no text, no tools". | An entry with no listed inputs is judged by name, like an uncatalogued model. |
| AUD-GOS-105 | `claude-x-4-5-20250929` was registered as `claude-x-4-5.20250929`, which no lookup produces. | Entries are registered under `strip_version_suffix`, the function lookups use. |
| AUD-GOS-106 | A queued message saved as blank was submitted, and an empty submit resends the last message. | Save is disabled while the text is blank and there is no image. |
| AUD-GOS-107 | An interrupted `--no-session` start removed its store once, while SQLite could still be opening it on its own thread. It left the folder and printed `Directory not empty`. | Removal is retried for up to two seconds. |
| AUD-GOS-108 | Any blank line counted as similar to the text an `edit` could not find. | Blank lines are skipped. |
| AUD-GOS-109 | `tree` joined `~/x` to the working directory. | It uses the resolver the other file tools use. |
| AUD-GOS-111 | `gosling-test-support` used OpenTelemetry metrics and trace APIs, and the multi-thread Tokio runtime, without declaring those features. It compiled only alongside a crate that enabled them. | It declares all three. |
| AUD-GOS-110 | Open. The Desktop error view for a failed load replaces the component that holds the queue. | Not repaired: where queued messages should live is a design choice. |

Writing through a link does not get around the working-directory check, which already resolves links before it allows a write (`working_dir_scope_inspector.rs`).

## Earlier findings

The [TODO](../../TODO.md) gives each row's state. Repaired here: STT-GOS-002 (remainder), TMP-GOS-012, WFG-GOS-013, IOP-GOS-017, CAS-GOS-018, IOP-GOS-019, REL-GOS-021, CMP-GOS-022, WFG-GOS-023 and IOP-GOS-024. Already repaired on 2026-12-20 and only now marked: STT-GOS-010, REL-GOS-011, REL-GOS-015, REL-GOS-016, INV-GOS-020 and CMP-GOS-025. Still open: DAT-GOS-004, DAT-GOS-009 and CON-GOS-014.

## Validation

- **Before the repairs.** Clippy, the core crate and Desktop passed. One CLI test, `interrupted_no_session_run_removes_storage_before_extension_startup`, failed; that is AUD-GOS-107.
- **Regression tests.** Each repair has one except AUD-GOS-111, a build setting, and IOP-GOS-024. All of them failed on the unrepaired code apart from the CMP-GOS-022 test, which calls code that did not exist.
- **After.** `cargo clippy --workspace --all-targets -- -D warnings` passes. Core 2,959, CLI 471 and the other crates 710 tests pass, with 28 ignored by their own markers. `RUST_MIN_STACK=8388608` was set for core, as in CI.
- **Interrupted start.** The two interrupted-startup tests passed 30 times each, run six at a time.
- **Interfaces.** Desktop: 1,933 tests, type check, lint and translations pass. Terminal UI: 25 tests and type check pass.

## Limits

- Nothing ran on Windows or Linux, and the packaged app was not opened.
- IOP-GOS-024 was checked with a temporary script against `marked` 15; the bot itself pins 17 and has no test setup. Nothing was sent to Discord.
- CMP-GOS-022 has a unit test for the report. The maintainer tool was not run against live providers.
- If the first connection to the backend fails, rather than session creation, the terminal UI keeps the prompt queued but cannot retry it.
