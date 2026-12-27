# High findings recheck, 2026-12-26

Rechecks the eight High findings of the [2026-12-13 audit](../../archive/cloud/2026-12-13-aggregated-code-audit.md) against source at `397d469c8` and repairs DAT-GOS-006. CON-GOS-007 was repaired earlier the same day; see the [computer-control cache log](2026-12-26-computer-controller-cache-clear.md#cache-file-names-con-gos-007).

The statuses below come from reading current source and Git history. Apart from the number parsing under DAT-GOS-005 and the DAT-GOS-006 tests, nothing was reproduced or run.

## STT-GOS-002

- **Mostly repaired 2026-12-20.** `ef693f80e` made `drain_managed_agent_reply` in `crates/gosling/src/agents/platform_extensions/orchestrator.rs` fail on a message carrying `terminal_error`, with earlier text kept as partial output. `b53e6fd94` added `bounded_reply`, which enforces the delegation timeout and checks the child's cancellation token before the reply's result. A lost turn lease ends the child's stream with an error (`ensure_turn_not_revoked` in `agents/agent/reply_entry.rs`).
- **Tests.** `managed_reply_rejects_terminal_messages_even_after_partial_text`, `stream_failure_preserves_partial_output_as_an_error` and `managed_turns_observe_deadlines_and_interrupts_during_setup`. Not run on 2026-12-26.
- **Open.** The token is checked before the reply is polled, not after it ends. A child's reply loop ends its stream normally when it finds the token cancelled. So an interrupt from another thread that lands while the reply is being polled can end the stream cleanly, and `handle_send_message` reports success. Rechecking the token after the stream ends would close this. **Closed later the same day**: `drain_managed_agent_reply` now does so; see the [audit and repair log](2026-12-26-source-audit-and-repairs.md).

## WFG-GOS-003

- **Still present at `397d469c8`; repaired later the same day**, see [Queued message edits](#queued-message-edits-wfg-gos-003). The queue effect in `ui/desktop/src/components/ChatInput.tsx` sends the head of the queue when the chat becomes idle, without reading `editingMessageIdRef`. Save and Cancel in `MessageQueue.tsx` call `setTimeout(onTriggerQueueProcessing, 100)`. That callback is the `handleResumeQueue` from the render before the edit: it unpauses the queue, submits the head as it was before the edit, then removes the current head with `slice(1)`.
- **Tests.** None cover editing while the queue drains.

## DAT-GOS-004

- **Mitigated 2026-12-20.** `b53e6fd94` changed `restore_output_revision` in `crates/gosling/src/session/session_manager/output_revisions_storage.rs` so a request for the latest revision is no longer refused. It records the live bytes as a baseline and reapplies the latest revision, after which other restores work. `restore_refuses_when_latest_revision_was_never_applied_to_the_file` in `crates/gosling/tests/output_revisions_test.rs` covers this; not run on 2026-12-26.
- **Open.** The refusal is still inferred from the live file matching an older revision. A deliberate external revert therefore gets the "interrupted mid-save" message and needs the extra restore. With the escape in place this reads as Medium rather than High; the rating is left for the owner.

## DAT-GOS-005

- **Still present at `397d469c8`; repaired later the same day**, see [Spreadsheet cell types](#spreadsheet-cell-types-dat-gos-005). `write_document` passed Markdown to `office_oxide` 0.1.8, whose `text_to_cell_data` stores any cell whose text parses as `f64` as a number. Rust's `str::parse::<f64>`, run on 2026-12-26, turns `00123` into 123, `9007199254740993` into 9007199254740992, `1E3` into 1000 and `+5` into 5, and accepts `NaN` and `inf`. `2026-12-26` stays text.

## CON-GOS-008

- **Fixed 2026-12-20.** `b53e6fd94` made `execute_system_script` in `crates/gosling-mcp/src/computercontroller/platform/linux.rs` pipe the generated script to `python3 -`, so no script file exists to share. `multiline_automation_reads_python_source_from_stdin` covers it. It runs only on Linux and was not run on 2026-12-26.

## DAT-GOS-009

- **Still present.** `on_steer_session` in `crates/gosling/src/acp/server/active_runs.rs` returns a message ID once the steer is in the agent's in-memory `pending_steers` map. Steers reach session storage only when delivered or when a failed turn keeps them (`preserve_undelivered_steers` in `agents/agent/hooks.rs`). A durable receipt needs a schema change and recorded delivery states; this is the largest remaining High item.

## Office document replacement (DAT-GOS-006)

- **Defect.** `write_document` passed the target path to `office_oxide`, whose `save` creates the file with `File::create`, truncating it before writing. A failure after that point destroyed the previous document.
- **Repair.** `crates/gosling/src/agents/platform_extensions/developer/document.rs` builds the package in memory with `create_from_markdown_to_writer`. It writes the package to a hidden `.gosling-document-*.tmp` file beside the target, syncs it, reads it back with `Document::from_reader`, and only then renames it over the target. A failure at any step leaves the previous document unchanged and removes the staged file.
- **Metadata.** A replaced document keeps its permissions. A new one gets the permissions of any newly created file, `0666` less the umask, as before. The owner, extended attributes and hard links of a replaced file are not carried over. A link at the target was at first replaced by a regular file; it is now [written through](2026-12-26-source-audit-and-repairs.md), as in the text `write` tool.
- **Tests.** In `document.rs`: for each of the three formats, a package that does not read back leaves the previous document byte-identical and no staged file behind; a failed rename leaves no staged file; on Unix a replaced document keeps `0600` and a new one matches a newly created file; a successful replacement leaves only the target.
- **Limits.** Not run on Windows or Linux. The directory is not synced after the rename, so a crash just after it can leave the old document in place; either version is complete. A crash before the rename can leave a staged file beside the target.

## Queued message edits (WFG-GOS-003)

- **Defect.** The desktop queue sent its next message when a turn ended, even while that message was open for editing, so the old text went out and the edit was lost. Save and Cancel also scheduled a resume 100 ms later from the render before the edit: it unpaused the queue, sent the pre-edit text and dropped the current head with `slice(1)`.
- **Repair.** `ChatInput.tsx` owns the edit state, passed to `MessageQueue.tsx` as `editingMessageId` and `onEditingMessageChange`. The queue holds while any queued message is being edited; a turn that ended during the edit is picked up when the edit closes, with the saved text, and only if the queue is not paused. Save and Cancel no longer schedule anything, and the unused `handleResumeQueue` is gone. An edit also ends when its message leaves the queue. Send now refuses the message being edited, including from the collapsed queue. A sent message is removed by its ID, not by position.
- **Tests.** In `ChatInput.test.tsx`, `ChatInput queue editing`: a turn ending during an edit sends nothing, then Save sends the edited text exactly once and keeps the next message; Save and Cancel leave a paused queue paused and unsent; removing the message being edited releases the hold. All three fail on the code before the repair.
- **Limits.** The queue holds for the whole edit, even when the message being edited is not next. Reordering during an edit is not covered by a test, and the change has not been checked in the packaged app.

## Spreadsheet cell types (DAT-GOS-005)

- **Defect.** `office_oxide` 0.1.8 stored every table cell whose text parses as `f64` as a number, so identifiers lost leading zeros, long digit strings were rounded, and `NaN`, `inf` and `1E3` became numbers.
- **Policy.** A cell becomes a number only when it is a plain decimal that an `f64` gives back exactly as written: digits with an optional fraction, no leading zeros, no exponent or `+`, a minus sign only before a non-zero value, and at most 15 significant digits. `42`, `-7`, `0.25` and `12.50` stay numbers; `12.50` is stored as 12.5, as before. Every other numeric-looking cell, such as `00123`, `9007199254740993`, `1E3`, `+5`, `-0`, `.5`, `NaN` and `inf`, is now text. Text that does not parse as a number was already text.
- **Repair.** In `crates/gosling/src/agents/platform_extensions/developer/document.rs`, `build_package` converts the Markdown to the library's intermediate document. For a spreadsheet, `TextCells::protect` replaces each such cell's text with a unique placeholder, which the library writes as an inline string. `TextCells::restore` then rewrites the package's XML parts, putting each cell's own text back in a single pass. The package is then read back and swapped in as for DAT-GOS-006. A placeholder left incomplete or unknown fails the write instead of reaching the file. Word and PowerPoint output is unchanged.
- **Tests.** `spreadsheet_identifiers_stay_text_and_plain_decimals_stay_numbers` checks the sheet XML for every case above and that no placeholder remains; it fails when the protection is switched off. `plain_decimals_are_quantities_an_f64_keeps_exactly` covers the policy.
- **Upstream.** `office_oxide` 0.1.17, the current release, still guesses types from text on the Markdown path, but its table cells carry an optional `data_type`. After an upgrade, setting it to text would replace the placeholders. The upgrade spans nine releases, which also change document reading, so it was not done here.
- **Limits.** Only top-level tables are covered, which is all the library writes to a sheet. Not checked in Excel, Numbers or LibreOffice.

Run on macOS (arm64) on 2026-12-26. For DAT-GOS-006:

- `cargo test -p gosling --lib -- platform_extensions::developer`: 64 passed, including the 7 document-writer tests.
- `cargo clippy -p gosling --all-targets -- -D warnings`: clean.
- `cargo fmt --check` and `git diff --check`: clean.

For WFG-GOS-003, in `ui/desktop`:

- `pnpm exec vitest run`: 233 files, 1,931 tests passed.
- `pnpm run lint:check` (typecheck, ESLint with no warnings, i18n checks) and Prettier on the changed files: clean.

For DAT-GOS-005:

- `cargo test -p gosling --lib -- platform_extensions::developer acp::server::shell_library_formats`: 76 passed on three consecutive runs, including the 9 document-writer tests. An earlier run had one failure in `process_tree::tests::dropping_guard_kills_background_descendants`, which reads its child's PID file as soon as the file exists and can find it still empty; it is unrelated to this change.
- `cargo clippy -p gosling --all-targets -- -D warnings` and `cargo fmt --check`: clean.

Not run: the rest of the `gosling` suite, other crates, and Windows or Linux builds. The DAT-GOS-005 and DAT-GOS-006 changes are confined to `document.rs` and alter no public API.
