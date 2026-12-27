# TODO

## 2026-12-13 aggregated code audit

Recorded from the [archived audit](archive/cloud/2026-12-13-aggregated-code-audit.md)
(revision `ef4c847d3`, 2026-12-13). The audit reported 25 findings — 1 Critical, 8 High,
12 Medium, 4 Low — under a P0–P3 priority ordering mapped here to the repository's
Critical/High/Medium/Low scheme. These are candidate work items recorded from the audit;
they are **not independently re-verified against current source**, and the audit's own
"Reconciliation of historical evidence" section maps several of them to existing rows below.
Reconcile against those rows before starting new work. The High rows were rechecked
against source on 2026-12-26; each row gives its result, and the [recheck log](logs/session/2026-12-26-high-findings-recheck.md)
gives the evidence. The Medium and Low rows were rechecked later that day; the
[audit and repair log](logs/session/2026-12-26-source-audit-and-repairs.md) gives their evidence.

- [x] **Critical · NEG-GOS-001** — Cache lookup failure can redirect Clear to the system temporary root (`crates/gosling-mcp`). Fixed 2026-12-26: the fallback is a private child of the temporary root, and Clear refuses any directory that is or contains the temporary root or home. See the [session log](logs/session/2026-12-26-computer-controller-cache-clear.md).
- [x] **High · STT-GOS-002** — Managed child failure or interruption can become success (Orchestrator). Mostly repaired 2026-12-20 (`ef693f80e`, `b53e6fd94`). Finished 2026-12-26: an interrupt during the child's last step now fails the call and keeps the partial text. See the [recheck log](logs/session/2026-12-26-high-findings-recheck.md#stt-gos-002).
- [x] **High · WFG-GOS-003** — Desktop can send an old message while its replacement is being edited (MessageQueue/ChatInput). Fixed 2026-12-26: the queue holds while a queued message is being edited, Save and Cancel no longer resume or unpause it, and a sent message is removed by its ID. See the [recheck log](logs/session/2026-12-26-high-findings-recheck.md#queued-message-edits-wfg-gos-003).
- [~] **High · DAT-GOS-004** — An ordinary external revert can block every later restore (output revisions). Mitigated 2026-12-20 (`b53e6fd94`): restoring the latest revision now clears the refusal. Open: a deliberate external revert is still reported as a possible interrupted save and needs that extra restore first, because the check still infers write history from matching content. See the [recheck log](logs/session/2026-12-26-high-findings-recheck.md#dat-gos-004).
- [x] **High · DAT-GOS-005** — Spreadsheet export changes identifiers into numbers (document writer). Fixed 2026-12-26: a table cell becomes a number only when it is a plain decimal an `f64` keeps exactly; identifiers such as `00123`, `1E3`, `NaN` and long digit strings stay text. See the [recheck log](logs/session/2026-12-26-high-findings-recheck.md#spreadsheet-cell-types-dat-gos-005).
- [x] **High · DAT-GOS-006** — A failed Office overwrite can destroy the previous document. Fixed 2026-12-26: the document is built in memory, staged beside the target, read back and only then renamed into place. See the [recheck log](logs/session/2026-12-26-high-findings-recheck.md#office-document-replacement-dat-gos-006).
- [x] **High · CON-GOS-007** — Separate controller instances can overwrite each other's cached output. Fixed 2026-12-26: cache files get random names and are created exclusively, and screenshots get their own new folders. See the [session log](logs/session/2026-12-26-computer-controller-cache-clear.md#cache-file-names-con-gos-007).
- [x] **High · CON-GOS-008** — Linux multi-command automation shares one script file. Fixed 2026-12-20 (`b53e6fd94`): the generated script reaches `python3` on standard input, so there is no shared file. Its regression test runs only on Linux and was not run on 2026-12-26. See the [recheck log](logs/session/2026-12-26-high-findings-recheck.md#con-gos-008).
- [ ] **High · DAT-GOS-009** — Acknowledged steering has no durable receipt across a crash. Still present on 2026-12-26 by source reading. See the [recheck log](logs/session/2026-12-26-high-findings-recheck.md#dat-gos-009).
- [x] **Medium · STT-GOS-010** — A managed child can ask a question nobody can answer. Fixed 2026-12-20 (`ef693f80e`): a question, approval or frontend tool the child cannot get answered fails the call at once.
- [x] **Medium · REL-GOS-011** — Dropped provider questions leave global pending entries. Fixed 2026-12-20 (`ef693f80e`): the pending entry is removed when its owner is dropped.
- [x] **Medium · TMP-GOS-012** — Timed-out status checks can block later checks on a new connection. Fixed 2026-12-26: a pending check is shared only within one connection.
- [x] **Medium · WFG-GOS-013** — Terminal input disappears after session creation fails (Ink). Fixed 2026-12-26: the prompt stays queued, and Enter retries the session and then sends it.
- [ ] **Medium · CON-GOS-014** — Loading a running task removes it from other observers (Summon). Still present on 2026-12-26 by source reading: a task being loaded is in neither registry for up to five minutes.
- [x] **Medium · REL-GOS-015** — Late frontend results accumulate without an expiry boundary. Fixed 2026-12-20 (`b53e6fd94`): at most 128 unmatched results are kept, oldest dropped first.
- [x] **Medium · REL-GOS-016** — Computer control can block runtime workers without an execution deadline. Fixed 2026-12-20 (`b53e6fd94`): helpers run asynchronously with capped output and a 300-second limit. By source reading.
- [x] **Medium · IOP-GOS-017** — MCP resource reads can lose all content. Fixed 2026-12-26: a cached file is read when requested, and binary parts are decoded or described.
- [x] **Medium · CAS-GOS-018** — Resource listing can report an empty success during a total outage. Fixed 2026-12-26: a total outage is an error, and a partial one names the extensions that failed.
- [x] **Medium · IOP-GOS-019** — A corrupt PNG can panic the DOCX image path. Fixed 2026-12-26: the image is decoded before the document is touched, so a bad one is an ordinary error.
- [x] **Medium · INV-GOS-020** — Terminal re-enable reconstructs an incomplete extension. Fixed 2026-12-20 (`b53e6fd94`): the stored definition is passed back unchanged.
- [x] **Medium · REL-GOS-021** — An unrelated large file can block a scoped checks-only review. Fixed 2026-12-26: a checks-only review collects only the selected patches.
- [x] **Low · CMP-GOS-022** — Model mapping checks turn missing evidence into an empty baseline. Fixed 2026-12-26: a provider that cannot be queried keeps its last known results and is listed as not checked.
- [x] **Low · WFG-GOS-023** — Terminal diff can label an interrupted command clean. Fixed 2026-12-26: a `git diff` that was killed is reported as failed.
- [x] **Low · IOP-GOS-024** — Long bot replies can lose indentation or split a Unicode character. Fixed 2026-12-26: no text is dropped and no character is split. Code fences are still not repeated in each part.
- [x] **Low · CMP-GOS-025** — Version and evidence pointers disagree with the checkout. Fixed 2026-12-20: README and the workspace both state 1.6.0. Other evidence pointers were not rechecked.

## 2026-12-27 blind source audit

New findings from the [audit and repair log](logs/session/2026-12-27-blind-source-audit-and-repairs.md). AUD-GOS-126 to 129 are open.

- [x] **High · AUD-GOS-112** — A crafted URL can pass as a local address and skip network approval.
- [x] **Medium · AUD-GOS-113** — A saved domain decision misses other spellings of the same domain.
- [x] **Medium · AUD-GOS-114** — `curl` and `wget` without a scheme, and `ssh://`-style URLs, are not seen as network destinations.
- [x] **High · AUD-GOS-115** — `automation_script` counts as read-only and skips the folder rules.
- [x] **Medium · AUD-GOS-116** — `sed`, `find`, `awk`, `sort`, `rg` and `file` options that write or run programs count as read-only.
- [x] **Low · AUD-GOS-117** — `bash --norc -c` hides the script from the folder check.
- [x] **Medium · AUD-GOS-118** — The malicious-package check can look up the wrong word instead of the package.
- [x] **Low · AUD-GOS-119** — The updater does not check which repository a build certificate names.
- [x] **Medium · AUD-GOS-120** — The Ask AI bot can reveal private channel names and topics.
- [x] **Medium · AUD-GOS-121** — The Ask AI bot can show its own `.env` when run from a checkout.
- [x] **Low · AUD-GOS-122** — The bot fetches all channels for ignored messages, answers replies to other bots and fails on attachment-only questions.
- [x] **Low · AUD-GOS-123** — Dropping a folder on the Dock icon can open a window before Desktop is ready.
- [x] **Low · AUD-GOS-124** — Saved script output has an invalid MIME type.
- [x] **Low · AUD-GOS-125** — Two tests can fail by timing.
- [ ] **Medium · AUD-GOS-126** — A costly search pattern can block the Ask AI bot.
- [ ] **Medium · AUD-GOS-127** — Variables set before a command, such as `GIT_EXTERNAL_DIFF`, are ignored by the read-only check.
- [ ] **Low · AUD-GOS-128** — Package launchers other than `npx` and `uvx` are not checked for malicious packages.
- [ ] **Low · AUD-GOS-129** — One summarizer test fails occasionally in full runs; cause unknown.

## 2026-12-26 source audit

New findings from the [audit and repair log](logs/session/2026-12-26-source-audit-and-repairs.md). All except AUD-GOS-110 are fixed.

- [x] **High · AUD-GOS-101** — `write` and `edit` drop a script's executable bit, widen private files and replace links.
- [x] **Medium · AUD-GOS-102** — `write_document` replaces a link instead of updating the document it points to.
- [x] **Medium · AUD-GOS-103** — Two sessions editing one file at once can lose an edit that both report as saved.
- [x] **Medium · AUD-GOS-104** — A model known only from the local catalog is hidden from the model picker.
- [x] **Low · AUD-GOS-105** — Dated Claude IDs in the local catalog are never matched.
- [x] **Medium · AUD-GOS-106** — Saving a queued message as blank resends the chat's last message.
- [x] **Medium · AUD-GOS-107** — Interrupting `--no-session` startup can leave its private storage behind.
- [x] **Low · AUD-GOS-108** — The hint after a failed `edit` points at the first blank line.
- [x] **Low · AUD-GOS-109** — `tree` does not expand `~`, unlike the other file tools.
- [x] **Low · AUD-GOS-111** — `gosling-test-support` does not compile on its own because it leaves three dependency features undeclared.
- [ ] **Medium · AUD-GOS-110** — Queued Desktop messages are lost when their chat fails to load, because the error view replaces the queue. By source reading; the text stays in local message history.

## 2026-10-06 extension removal during restoration

- [~] **SUP-DISABLE-001** — Saved-chat removal now persists the disabled extension, cancels
      its initializer and OAuth callback listener, and fences late startup completion. Other
      saved extensions and host metadata remain intact. Rust regression targets compile;
      stalled-startup/callback runtime and installed Desktop replay remain pending.
- [~] **SUP-DISABLE-002** — Extension changes retain active-turn fencing and return busy-chat
      guidance. Desktop refusal/success regression tests pass; the Rust active/idle regression
      is compiled but not executed.

See the repair and verification record (off-repository log `2026-10-06-supabase-disable-during-restore.md`).

## 2026-10-13 resource lifecycle and handoffs

- [~] Nine lifecycle/output/status defects have source repairs and targeted
      regression coverage. Native Windows/Flatpak, installed-bundle and long-soak
      verification remain open; this is not exhaustive runtime qualification.
- [ ] Reconcile durable failed-turn steering and background-load result recovery;
      bound orphan frontend results without dropping valid early handoffs; measure
      auxiliary model work and large-session checkpoint costs.

See the [audit, dispositions and coverage limits](archive/cloud/2026-10-13-resource-handoff-audit.md)
and validation record (off-repository log `2026-10-13-resource-handoff-audit.md`).

## 2026-10-02 working-folder memory

- [~] **WS-FOLDER-001** — Added folders now reach the model without hint files, refresh the live
      workspace prompt, and are remembered for future chats in the same workspace. Existing
      chats retain their pinned snapshots. Focused Desktop tests (63), typecheck, lint, locale
      checks, Rust formatting, and Rust/test typechecking passed. Rust runtime regressions and
      installed-app add/reopen/new-chat replay remain unexecuted; no app rebuild or install was
      requested. Existing session-only additions are not backfilled into workspace defaults.

See the implementation and validation record (off-repository log `2026-10-02-working-folder-memory.md`)
and [the explicit contract amendment](adr/0017-session-private-directory-grants.md#amendment-remembered-workspace-folders-2026-10-02).

## 2026-09-29 local GUI reinstall

- [x] Rebuild and install the 1.4.0 macOS arm64 Desktop bundle from `b69804da5`, retain a rollback
      copy, and verify signatures, backend/resource hashes, and normal GUI/backend launch.
- [~] **PKG-GSL-002** — The September 13 Keychain startup blocker did not recur in the September 29
      installed-app launch. Navigation, conversation, composer, and Outputs rendered. Clean shutdown
      and a fresh-profile launch were not checked, so the install gate remains partially verified.

See the install and documentation record (off-repository log `2026-09-29-gui-install-documentation.md`).
The G210/G213/G215/G216 native scenario exits below remain open; a normal launch does not exercise
their permission, fault, recovery, or notification assertions.

## 2026-09-29 Desktop playtest repairs

- [~] **GSL-PT-20260927-G213** — Repaired startup fault diagnostics and idle disconnect/reconnect
      visibility. Automated regressions and a real WebSocket browser replay passed; native Electron
      authentication/TLS/reachability dialogs still need replay.
- [~] **GSL-PT-20260927-G215** — Repaired backend ownership of previews, workspace filters, composer
      history, archive pointers/files and crash-recovery markers. Same-ID browser isolation and
      ownership regressions passed; native crash/relaunch and disable-external-backend fallback
      still need replay. Unowned legacy records are retained without automatic reassignment.
- [x] **GSL-PT-20260927-G115** — Credential-profile and provider notices describe configured
      keyring/plaintext storage without an unconditional security claim. Catalogs synchronized;
      the two corrected messages use English fallback in other locales.
- [x] **GSL-PT-20260927-G121** — Mounted composers have unique DOM IDs; only the active composer
      exposes the shared test selector and receives automatic focus. Draft-preservation tests pass.
- [x] **GSL-PT-20260927-G134** — Optional branch probes outside approved roots return unavailable
      without spawning Git or generating rejected-IPC errors. Authorization regressions pass.
- [x] **GSL-PT-20260927-G206** — Preview data is bound to the active tab/revision before rendering
      media URLs; UTF-8 SVG uses the correct encoding. Three browser replay rounds decoded nine
      images with no console errors or failed requests.
- [~] **GSL-PT-20260927-G210** — Automatic startup grants exclude home/ancestor roots. Native folder
      selections transfer their explicit approval to the new window. Registry and native-menu
      handoff regressions pass; installed Electron startup/picker replay remains pending.
- [~] **GSL-PT-20260927-G216** — Completion uses ACP stop reason and reports “finished responding,”
      without claiming task success. Cancelled/refused/limited/error turns, including exhausted
      credits, cannot trigger that notice. Regression matrix passes; macOS delivery replay remains.

The repair record (off-repository log `2026-09-29-remaining-playtest-repairs.md`)
contains validation and remaining limits. The [source register](cloud/2026-09-27-live-all-scenarios-playtest.md)
now records repairs for all eight actionable Desktop findings. Native verification and the existing
product decisions remain open. A relative `GOSLING_PATH_ROOT` combined with a session directory
different from the backend's launch directory can prevent automatic recovery; ownership checks now refuse that
ambiguous replay instead of resuming from a different store. Capturing the original backend launch
directory is a follow-up.

## 2026-09-20 post-audit defect review and repair

Review of the thirteen commits after the 2026-09-16 audits plus a full read of
`gosling-mcp` and `ui/text`. Ten defects repaired on branch
`fix/post-audit-defect-repair-2026-09-20`; see the
repair record (off-repository log `2026-09-20-post-audit-defect-repair.md`) for
evidence, validation limits, and the full open list.

- [x] **WS-CRED-001** — workspace credential profiles were a silo from provider
      auth: `Add credential binding` blind-bound the first profile, and there was
      no way to reference a key already saved in auth. Resolved both ways at the
      operator's request: new bindings start unselected, and
      `sync_global_alias_profiles` now records a `GlobalConfigurationAlias`
      profile for every provider whose global credentials are complete (the
      secret stays in global storage; only the reference is recorded). An
      unconfigured bound profile now offers **Set up** or **Open provider
      settings** depending on where its secret lives.
- [x] **UI-HISTORY-001** — Chat history could not scroll to older sessions, and
      its infinite loader never fired, because the height chain from
      `SessionListView` down to `SessionListPane`'s `ScrollArea` was broken so
      `h-full` never resolved. Chain restored; `TabsList` pinned with `shrink-0`.
      Layout-only, so validated by typecheck/lint and pending visual
      confirmation in the running app.
- [~] **SEC-GRANT-001** — `grant-session-directories` let a renderer grant itself
      any directory containing the home directory (`/Users`, the macOS
      `/System/Volumes/Data` alias). Repaired: `isOverlyBroadRoot` now rejects
      roots equal to or containing home. **Still open:** the main process trusts
      renderer-supplied paths, so `~/.ssh`, `~/Library`, or `/etc` can still be
      granted, and grants gate write/delete/Git/`openPath`. Needs a design
      decision (backend-sourced paths, or a read-only root set).
- [ ] **DOC-ADR17-001** — ADR-0017's 2026-09-19 amendment equates a directory
      grant with ADR-0013's read-only, document-only per-file capability, and
      says the Decision is unchanged while `e79427faf` reversed its "does not add
      the selected root to the renderer's general file-access registry" sentence.
      Conflict preserved, not resolved.
- [ ] **SEC-GRANT-002** — picking a single file persists its parent folder for
      every window; no grant is ever revoked (session switch, directory removal).
- [ ] **WS-EXT-001** — workspace `defaultExtensions` silently overrides explicit
      per-chat picks and research's forced `math_mcp`; the editor also offers
      globally-disabled extensions the backend will never load. Product decision.
- [ ] **DOCW-001** — `write_document`: non-atomic overwrite; `~` approved by the
      scope inspector but written to `<cwd>/~/…` (shared `resolve_path`); xlsx
      `f64` coercion corrupts `NaN`/leading-zero/long-ID cells; XML-illegal
      control characters produce unopenable files reported as success.
- [ ] **MCP-CC-001** — `computercontroller`: docx `add_image` panics on a bad
      `.png`; script timeout has no process group; Linux/Windows
      `computer_control` report success while discarding output or exit status;
      blocking Peekaboo calls have no timeout; fixed temp path; `read_resource`
      returns empty text; docx font size applied as half-points.
- [ ] **TUI-001** — Ink layout budgets (header, input bar, model/provider/
      extension lists) under-count chrome; extension toggle drops `env`/headers;
      `^M` cannot fire; manual model entry unreachable/hijacks search; permission
      prompt mislabels the domain-scoped grant; masked key input truncates.
      Needs visual verification in a terminal.
- [ ] **DESK-LOW-001** — access-denied PDFs/Office files lost the "Grant access"
      path; triple-Enter mid-text sends blank lines; unused `_cwdtest` recipe.

## 2026-09-16 compacted tool-history ordering

- [ ] **CMP-ORDER-001** — full conversation reload sorts a new compaction summary
      behind retained tool exchanges by creation time; repair then drops the leading
      call and leaves an orphan tool result, causing a Responses API 400. Source
      repair preserves ledger order for full reads and message-ID rollback, with
      three Rust regressions added. SQL probes, formatting and source checks are the
      available validation; Cargo execution and installed-app verification remain
      pending. Failover is opt-in and this malformed-history 400 is ineligible under
      the existing policy. See the
      repair record (off-repository log `2026-09-16-compacted-tool-history-order.md`).

## 2026-09-15 session-transfer dataflow/workflow/architecture audit and repair

- [x] **CAS-GSL-EXPORT-001** — Repaired: `export_session` no longer takes the process-wide write
      guard or a `BEGIN IMMEDIATE` transaction for what is a pure read; it now uses a plain deferred
      transaction, so exporting a large session no longer blocks every other session's writes in the
      same process.
- [x] **CON-GSL-IMPORT-001** — Repaired: the session-import content-hash dedup check now runs inside
      the same write-guarded transaction as creation, closing a check-then-act race that let two
      concurrent identical imports (reachable from the primary Desktop import UI, not just the CLI)
      create duplicate sessions. New regression test:
      `concurrent_identical_imports_create_exactly_one_session`.
- [x] **WFG-GSL-IMPORT-001** — Repaired: `ImportSessionResponse` gained an additive
      `alreadyImported` field; all three Desktop import entry points and the CLI's Nostr import
      branch now show a truthful, distinct message when an import resolved to a pre-existing session
      instead of always claiming success.
- [x] **ARC-GSL-SCHEMA-001** — Repaired as a side effect of regenerating the schema for the above:
      `acp-schema.json`/`acp-meta.json`/`ui/sdk/src/generated/*` had not been regenerated since
      commit `97ffa1077`, so they were missing the entire Recall Brief method family registered in
      `c5cddc428` and later. Regeneration is committed; verified deterministic (byte-identical on a
      second run).
- [ ] **CI-GSL-SCHEMA-001** — Why CI's "Check ACP Schema is Up-to-Date" gate did not catch the schema
      drift above through three feature commits is unexplained. Worth a short, separate
      investigation if it matters going forward.

See the session log (off-repository log `2026-09-15-session-transfer-audit-repair.md`).

## 2026-09-15 documentation currency pass

- [x] **DOC-EVID-001** — `docs/archive/cloud/2026-09-08-evening-audit-repair.md` links to the
      2026-09-08 working reports. Closed 2026-12-22: those reports are tracked, now under
      `docs/archive/generated/today-audit/`, and the links resolve.
- [x] **DOC-LOG-001** — The `.gitignore` allowlist for `docs/logs/session/` stops at 2026-09-08, so
      every later log needs `git add -f`. Decide between extending the allowlist by pattern and
      keeping the explicit per-file opt-in. Closed 2026-09-16: the per-file opt-in was kept and
      documented in `docs/logs/README.md`, and later logs now carry negation lines.
- [ ] **ARC-REG-001** — ADR-0021 now has a `core.context_compaction_history` component entry but no
      `ARC-` invariant, unlike planning (ARC-011/012) and the Recall Brief (ARC-013). Decide whether
      its export, sharing, and telemetry exclusions need their own review gate.
- [x] **DOC-CMP-001** — `documentation/docs/guides/goose-comparison.md` is pinned to gosling v1.2.3
      against Goose v1.49.0 as of 2026-09-08. Its CLI row no longer lists the current command
      surface; refresh it with the next upstream check rather than editing the dated snapshot.
      Closed 2026-09-16: refreshed against Goose v1.50.1 and gosling v1.2.5 source
      (log (off-repository log `2026-09-16-goose-comparison-refresh.md`)).

See the session log (off-repository log `2026-09-15-documentation-currency-pass.md`).

## 2026-09-13 consolidated audit repair

- [x] **GSL-PT-20260913-001/002/003/004/005** — Repair provider-aware doctor checks,
      cancellation history, duplicate subagent activity, `--no-session` retention, and Desktop
      JSON-RPC error detail from the live playtest.
- [x] **AUD-DAT-002/003/004/005/006/007/009/011** — Repair bounded memory recency,
      fail-closed research checks, truncation usage, cancellation polling, cross-process database
      initialization, import lookup, and handoff metadata updates from the dataflow audit.
- [x] **AUD-DAT-008** — Close as verified not a defect: ADR-0018 intentionally retains
      canonical-path output revision history independently of chat deletion.
- [ ] **AUD-DAT-001** — Decide whether memory recall must be workspace-scoped, then specify
      migration and compatibility behavior. Current cross-session recall is documented, but the
      cross-workspace privacy risk remains High.
- [ ] **GSL-PT-20260913-006** — Add credential ownership/shared-reference metadata before deleting
      secrets during extension removal; prove that shared secrets survive removal of one consumer.
- [ ] **AUD-DAT-010** — Decide whether to remove legacy session columns, with a migration and
      fresh/upgraded schema-parity coverage rather than a fresh-schema-only edit.
- [ ] **AUD-DAT-012** — Measure workspace lock contention and approve a coherent async store
      boundary before replacing ADR-0001's required cross-process file lock behavior.

See the [canonical reconciliation and repair report](archive/cloud/2026-09-13-consolidated-audit-repair.md)
and campaign execution log (off-repository log `2026-09-13-consolidated-audit-repair-campaign.md`).

## 2026-09-09 provider-managed compaction ownership

- [x] **CMP-OWN-001** — Repaired 2026-09-15: `inject_moim` now reads the active provider's
      context ownership and `compose_moim` suppresses the `<compaction>` remaining-token line for
      provider-managed contexts while keeping the rest of the turn context. Regression tests cover
      the gosling-managed and provider-managed projections; `/compact`'s existing ownership refusal
      is unchanged. See
      the session log (off-repository log `2026-09-15-compaction-ownership-repair.md`).

## 2026-09-08 evening independent audit repairs

- [x] **DAT-TODAY-001/002** — Keep saved revisions exportable independently of live
      snapshot eligibility; do not invent authorship from skipped observations.
- [x] **REL-TODAY-001/002** — Preserve terminal failure, cancellation and lease-loss
      outcomes through compaction, ACP and CLI, including cancellation at stream EOF.
- [x] **WFG-TODAY-001/002/003/004** — Correct unread activity and output-title freshness;
      refresh stale interaction tests and locale defaults.
- [x] **ARC-TODAY-001/002** — Share artifact IPC channel declarations and return current
      folder access metadata after directory mutations.

Closed with source regression evidence: 1,884 core library tests, 10 compaction tests,
28 revision tests, 20 isolated CLI session tests, all 1,271 Desktop tests, and final
Clippy/type/lint/format/locale checks. Native and packaged-app verification was not
performed. See the [audit and repair report](archive/cloud/2026-09-08-evening-audit-repair.md)
and execution record (off-repository log `2026-09-08-evening-audit-repairs.md`).

## 2026-09-08 confirmation dialog layering

- [x] **MODAL-LAYER-001** — Put shared dialogs and their backdrops above the
      Outputs pane, retaining visible dropdowns and tooltips inside dialogs.
      Long confirmation content scrolls while action buttons remain visible.
      All 36 focused tests, Desktop typecheck, scoped lint/format checks, and
      the renderer build passed. Browser checks covered normal and compact
      windows. See the repair record (off-repository log `2026-09-08-modal-layering.md`).
      Source validated; installed-app replacement is pending the next build/install step.

## 2026-09-08 temporary scratch approvals

- [x] **WDS-TMP-001** — Allow ordinary temporary scratch paths in unrestricted workspace
      sessions, including `/tmp` and its macOS alias. The triggering redirection failed before
      the fix and passed afterward; 32 scope unit tests and 23 permission regressions passed.
      Explicit restriction, read-only roots, and non-temp writes retain their guards. See the
      repair record (off-repository log `2026-09-08-temporary-scratch-permissions.md`).
      Source validated; installed-app replacement is pending the next build/install step.

## 2026-09-08 recurring output-preview repair

- [x] **ART-PREVIEW-001** — Restore the live Desktop entrypoint's use of validated
      session document capabilities so Outputs previews do not demand a second
      native picker grant. Six live-entrypoint regression cases, all 1,166 Desktop
      tests, and the original document in the reinstalled application passed;
      see the repair and installation evidence (off-repository log `2026-08-28-artifact-preview-follow-up-repair.md`).

The older audit entries below remain historical findings. The current
ADR-0006/0013 contract permits transient, validated exact-file deliverable
capabilities; it does not grant their parent directories. This repair restores
that documented behavior without broadening the existing eligibility filter.

## Open items from the 2026-08-26 clean independent audit

Source: [`docs/archive/cloud/2026-08-26-clean-independent-audit.md`](archive/cloud/2026-08-26-clean-independent-audit.md).
This pass did **not** reuse 2026-08-15 evidence. Playtest was excluded.

### Patch now (High, source-confirmed)

- [x] **SEC-GSL-001** — Artifact routing IPC must not grant arbitrary dirs/files
      (`assertArtifactOutputRootAccess` catch-all + `artifactFiles` with no
      grant check).
- [x] **SEC-GSL-002** — Enforce `GOSLING_ALLOWLIST` in Rust on ACP/HTTP/CLI
      add-extension; stop prefix-matching in the deep-link modal.
- [x] **SECN-GSL-001** — Shell `openExternal` must use the same protocol
      allowlist as desktop `openExternalIfSafe`.
- [x] **WFG-GSL-002** — ACP `tools/permissions/set` must not return success when
      `permission.yaml` persist fails (`crates/gosling/src/acp/server/tools.rs`).
- [x] **WFG-GSL-001** — Desktop “Always Allow all extension tools” must persist
      the bulk grant before resolving the live approval
      (`ui/desktop/src/components/ToolApprovalButtons.tsx`).
- [x] **LLM-GSL-004** — Auto/subagent must not Allow `manage_extensions`
      (`permission_inspector.rs` Auto branch before the RequireApproval arm).
- [x] **WFG-GSL-004** — CLI non-interactive Auto must Deny/abort confirmations,
      including inspector-failure RequireApproval (`gosling-cli` session loop).
- [x] **IOP-GSL-001** — Assistant-mentioned absolute document paths must not
      become Desktop preview grants (`artifacts.rs` + `artifactFileAccess.ts`).
- [x] **DAT-GSL-001** — Same-schema `workspaces.json` validation failure must
      fail-closed, not wipe to Default (`workspace/store.rs`).
- [x] **AOC-GSL-001 / ARC-GSL-002** — Auto must not auto-ack vendor-CLI tool
      confirmations; CLI providers must not silently discard `stream()` tools.
- [x] **LLM-GSL-001 / LLM-GSL-003** — Expand Auto explicit-grant beyond
      write/exec (HTTP tools, mixed-risk MCP).

Closed on 2026-08-26 with focused regression and compile evidence recorded in
`2026-08-26-high-severity-audit-repairs.md` (off-repository log).

### Next (Medium, confirmed)

- [x] **CAS-GSL-001** — Imported `imported_untrusted` history must be labeled or
      stripped at the model boundary, not only UI/artifacts.
- [x] **CON-GSL-002** — `permission.yaml` needs the same cross-process flock as
      `config.yaml`. Permission-file locking and fresh reads were repaired and
      tested on 2026-09-07 as **CON-GSL-901**; see the
      [permission repair report](archive/cloud/2026-09-07-permissions-repair.md).
- [x] **WFG-GSL-005** — Chat mode should omit tools from the provider payload;
      skips must not render as tool success.
- [x] **NEG-GSL-006** — Unix session-dir `0o700` failure should abort pool init.
- [x] **CMP-GSL-001 / CMP-GSL-003** — README “70+ full compatibility” and
      prompt-injection default-on docs.

CAS-GSL-001, WFG-GSL-005, NEG-GSL-006, CMP-GSL-001, and CMP-GSL-003 were
closed on 2026-08-27 with focused regression, compile, Clippy, formatting, and
source/documentation consistency evidence in the second batch of
`2026-08-27-medium-defect-campaign.md` (off-repository log).
Correction on 2026-09-07 (**CMP-GSL-901**): the earlier reconciliation incorrectly
attributed permission-file locking to `37804170e`. That commit closed the
`config.yaml` read-modify-write issue recorded below; it did not change
`permission.yaml`. The permission-file issue is now separately repaired, with
independent-process writer and existing-reader revocation regressions recorded
in the [permission repair report](archive/cloud/2026-09-07-permissions-repair.md).

### Third criticality batch

- [x] **REL-GSL-001** — ACP prompt runs now register their cancellation token
      with `AgentManager`, so its LRU busy check cannot evict an in-flight ACP
      agent.
- [x] **CON-GSL-003** — shared atomic file writers use a UUID staging path per
      publication instead of a shared `<stem>.tmp`.
- [x] **IOP-GSL-002** — ACP/JSON and Nostr imports record and reuse the same
      source-payload fingerprint as CLI file imports.
- [x] **DAT-GSL-003** — deleting a session removes its session-private library
      rows in the same SQLite transaction while preserving project items.
- [x] **WFG-GSL-006** — the Ink permission prompt exposes the complete raw
      payload through a bounded, pageable region instead of ellipsizing it.

These five findings were closed on 2026-08-27 with focused Rust and TUI
regressions, Rust compile/Clippy/formatting, TUI typecheck, and scoped diff
evidence in the third batch of
`2026-08-27-medium-defect-campaign.md` (off-repository log).
`DAT-GSL-002` was investigated but not counted in that batch: deleting
workspace-keyed library state conflicts with the accepted pinned-session
preservation contract in ADR-0015 and the existing workspace deletion
regression. The later maintainer-authority pass closed it by recording and
preserving that contract rather than deleting the retained data.

### Medium completion batch

- [x] **EAPI-GSL-001** — streamable-HTTP MCP clients now enforce the configured
      extension timeout as a total request timeout, including a stalled body.
- [x] **WEB-GSL-001** — tool states now use distinct accessible icons and labels
      instead of a color-only two-pixel dot.
- [x] **IOP-GSL-005** — updater downloads and archive extraction are bounded by
      compressed size, expanded size, and entry count.
- [x] **AID-GSL-001** — the architecture diagram now names session schema v28.
- [x] **XREPO-GSL-001** — the documented live Goose compatibility adapter now
      has a parity test that fails when its build-time and browser converters
      diverge. The live catalog policy remains intentional.
- [x] **RST-GSL-001** — reinspection found explicit workflow permissions in
      every current GitHub Actions workflow; no patch was needed.
- [x] **ACP-GSL-001** — a shared SQLite write gate is acquired before pool
      checkout, so queued `BEGIN IMMEDIATE` writers cannot exhaust every ACP
      connection while waiting for the write lock.
- [x] **ACP-GSL-002** — ACP normalizes external-tool providers out of Auto and
      exposes/persists Manual approval mode before a prompt is submitted.

The source findings and two installed-app ACP defects were closed on 2026-08-27
with focused regressions, Rust compile/Clippy/formatting, Desktop tests and
typecheck, documentation tests, release packaging, reinstall, and installed-app
Solo/Dual smoke evidence. See the completion section of
`2026-08-27-medium-defect-campaign.md` (off-repository log)
and [`docs/archive/reports/2026-08-27-medium-defect-campaign.md`](archive/reports/2026-08-27-medium-defect-campaign.md).

`AOC-GSL-001` and `ACP-GSL-002` record the conservative policy implemented
from the audit evidence available at that time. They were superseded on
2026-08-27 by the operator-authorized autonomous permission policy below; the
historical records remain intact rather than being rewritten as if they had
never shipped.

### Operator-authorized autonomous permission policy

- [x] **AUT-GSL-001** — Auto is the product default and remains selectable for
      providers that execute tools outside Gosling. Provider-native tool calls
      proceed autonomously in Auto instead of failing or opening a prompt.
- [x] **AUT-GSL-002** — ordinary ACP provider permission requests proceed in
      Auto and Smart Approve. Requests carrying an explicit security warning
      still require an operator decision; Chat denies and Approve prompts.
- [x] **AUT-GSL-003** — ACP “Always Allow” decisions persist in
      `permission.yaml`, scoped to provider and tool, and are reused across
      sessions, threads, and restarts. Domain-specific and explicit-security
      decisions are never promoted into reusable tool-wide grants.

These records close the repeated installed-app WebSearch/WebFetch approval
regression observed in session `20260828_51`. Implementation and installed-app
evidence are recorded in
`2026-08-27-auto-permission-persistence.md` (off-repository log).

### Workspace approval regression (2026-09-07)

- [ ] **WDS-GSL-001** — a comment apostrophe merges later shell commands into a
      false `/dev/null...` mutation target, prompting in Autonomous mode. Source
      repair and regression cases are prepared; Rust test execution and installed-app
      verification remain pending. See the
      repair record (off-repository log `2026-09-07-shell-comment-scope-prompts.md`).

### Read-only shell navigation approvals (2026-09-16)

- [ ] **WDS-GSL-002** — the Dawes research chat classifies `cd` into a reference
      repository and `git rev-parse HEAD` as mutations, repeatedly prompting in
      Autonomous mode. Source repair recognizes read-only navigation and retains
      directory-change guards for mixed scripts with writes. Four inspector
      regression tests are added; execution and installed-app verification remain
      pending under the repository's explicit Cargo test/build authorization rule.
      See the repair record (off-repository log `2026-09-16-read-only-navigation-approvals.md`).

### Remaining Medium decisions and external prerequisites

- [x] **DAT-GSL-002** — workspace deletion preserves workspace-keyed project
      library data because pinned sessions retain the workspace snapshot and
      may still need those rows. The existing deletion path mutates only the
      workspace store; ADR-0015 and the workspace-service regression preserve
      this contract.
- [x] **NEG-GSL-001** — MCP Apps are untrusted interactive views, not
      independent chat actors. App-proposed chat text requires explicit user
      confirmation before it enters the transcript as user input, and app tool
      calls retain Gosling visibility and permission inspection.
- [x] **RSP-GSL-001** — the dependency graph no longer contains the vulnerable
      RSA path covered by RUSTSEC-2023-0071, so the stale deny exception was
      removed. A current `cargo-deny check advisories` validates the graph.
- [ ] **ARC-GSL-003 / ARC-GSL-004 / ARC-GSL-005** — provider-port, MCP
      dependency, and process-global state changes require an architecture pass.
- [x] **INV-GSL-001** — imported snapshots restore untrusted conversation and
      non-executable extension state only. They never restore provider/model,
      workspace, credential profile/binding, folder grants, enabled executable
      extensions, workflow ownership, or tool-permission authority; the caller
      selects the working directory and the new session starts in Approve.
- [ ] **CMP-GSL-004** — recheck stale advisory YAML against current source and
      local validation before proposing changes. Preserve historical evidence.
- [x] **ACP-GSL-003** — managed-context/external-tool providers remain valid in
      Solo Research but are excluded from every multi-model seat because those
      delegates cannot safely run with Gosling-hosted research tools. The
      multi-model prompt and Summon schema require ad-hoc delegates to omit
      `source`; focused selector and prompt regressions enforce both boundaries.

### Needs a design decision

- [x] **NEG-GSL-005** — `goslingd` is an enforced single-operator local control
      plane. Configuration rejects wildcard, LAN, VPN, public, and other
      non-loopback bind addresses, and the external-server guide documents only
      a separately managed process on the same host.
- [x] **PATH-GSL-001** — resolved by documenting the intentional shared AAIF
      interoperability path in the README coexistence contract while keeping
      product-owned configuration, databases, keyring, and deep links isolated.
- [x] **CON-GSL-001** — session schema v29 adds a durable, heartbeat-backed
      per-session turn lease at the shared Agent reply boundary. A second live
      process/window fails before message persistence or compaction; owner-matched
      release and stale/dead-owner takeover preserve crash recovery.

### Follow-up (from late SEC/REL fold-in)

- [x] **SEC-GSL-003** — goslingd's unauthenticated MCP proxy and guest routes
      require loopback connection metadata in addition to the server-wide
      loopback bind invariant.
- [x] **SECN-GSL-002** — main BrowserWindow needs `will-navigate` like the shell.
- [x] **REL-GSL-001** — ACP in-flight turns pin their AgentManager LRU entry;
      closed in the third 2026-08-27 criticality batch above.
- [x] **FSR-GSL-002** — do not persist-drop a failed MCP from the enabled set.
- [x] **REC-GSL-001** — publish the Desktop backend PID registry atomically.
- [x] **REL-GSL-002 / RES-GSL-001** — host default timeouts for shell and
      computercontroller.

The five checked findings above were closed on 2026-08-27 with focused
regression, typecheck, compile, lint, formatting, and Clippy evidence recorded
in the source audit's repair appendix.

### Upstream-triage and reliability follow-up — 2026-09-05

Source: `2026-09-04-upstream-goose-v149-triage.md` (off-repository log)
and `2026-09-05-deep-research-stall-write-gate-deadlock.md` (off-repository log).

- [x] **UPSTREAM-GSL-001** — provider errors that have no HTTP status now use a
      URL-free message, so query credentials cannot reach the terminal fallback.
- [x] **UPSTREAM-GSL-002** — non-streaming OpenAI and OpenAI-compatible JSON
      responses are capped at 10 MiB before parsing.
- [x] **UPSTREAM-GSL-003** — Bedrock tool names, descriptions, and JSON-schema
      string values strip hidden Unicode prompt-control tags before serialization.
- [x] **UPSTREAM-GSL-004** — invalid `GOSLING_MODE` values no longer become
      autonomous mode in ACP providers; only an absent setting uses the default.
- [x] **UPSTREAM-GSL-005** — OpenAI streaming retains a tool name that arrives
      after its tool-call id.
- [x] **REL-GSL-003** — extension root notifications clone their client handles
      before awaiting remote calls, so a stalled extension no longer holds the
      global extension-map mutex.

The following findings were held open for an explicit owner decision rather than
a guessed timeout or policy. All four were decided and implemented on
2026-09-07; the reasoning behind each contract is recorded at its
implementation site and in
the session log (off-repository log `2026-09-07-reliability-decision-register.md`).

- [x] **REL-GSL-004** — a synchronous `delegate` runs under a 30-minute
      wall-clock budget (`GOSLING_SYNC_DELEGATE_TIMEOUT_SECS`, `0` to disable).
      On expiry the delegate's cancellation token fires, it is given the same
      5-second unwind grace the `load(cancel: true)` path uses, and only then
      aborted. The tool call returns an **error** naming the budget and the
      subagent session that holds the partial work, and states that the task
      was not retried — re-running it would repeat any side effects that
      already landed. Background delegates keep their existing `load` contract.
- [x] **REL-GSL-005** — yes, a live owner's lease can expire, and it expires on
      heartbeat staleness alone at the existing 90-second TTL. Requiring the
      owner process to be dead first would mean the only way to recover a
      wedged turn is killing the app, which is what the 2026-09-05 deadlock
      actually required. A long turn proves liveness solely through its
      15-second heartbeat. What makes takeover safe is new **fencing**:
      takeover deletes the lease row, the evicted owner's next heartbeat
      updates zero rows, and it responds by cancelling its own turn, so a
      session that changes hands never has two writers. A renewal that *fails*
      is not revocation. A dead owner's lease is still free immediately, so
      crash recovery is unchanged.
- [x] **REL-GSL-006** — a `started` operation becomes visible `in_doubt` when
      its owner is not the process currently holding the session's turn lease.
      A live owner *process* is not a running turn; requiring only process
      liveness is what left three operations `started` for hours on 2026-09-05
      until an app restart. A tool call can only execute inside a turn, so an
      owner that no longer holds the turn has nothing in flight to interrupt.
      Recovery still surfaces the row as `in_doubt` and never as retryable, so
      an operation whose side effects did land is never repeated automatically.
- [x] **ARC-GSL-006** — `gosling_providers::transport_policy::TransportPolicy`
      is enforced for every provider client built through `ApiClient` and for
      the Ollama toolshim. A base URL must be `https`, or `http` on a loopback
      host; plaintext to any other host requires
      `GOSLING_ALLOW_INSECURE_PROVIDER_TRANSPORT` and logs a security event.
      Redirects may not downgrade `https`, may not change host or port, and are
      capped at four hops — `reqwest` drops `Authorization` across an origin
      change but not vendor API-key headers. This closes the last unported item
      from the 2026-09-04 upstream triage (off-repository log `2026-09-04-upstream-goose-v149-triage.md`);
      Snowflake keeps its own stricter vendor check.

## Open items from the 2026-08-15 exhaustive audit — recorded 2026-08-16

The repair campaign (`docs/logs/session/2026-08-16-audit-repair-campaign.md`)
closed roughly 62 of the 94 live High/Medium findings plus most Low items across
19 gated groups, merged as `c828a5895`. What remains is listed here so it is not
rediscovered from scratch.

### Needs a design decision, not a patch

- [x] **SEC-GOS-002** — closed in `5ea594f4b`. The guest CSP is derived
      server-side from declared domains and keyed to a single-use proxy token;
      verified live that a forged token carrying `default-src *` is refused.
- [x] **SEC-GOS-007** — superseded by the explicit local-control-plane product
      boundary. The unauthenticated MCP proxy and guest routes now require a
      loopback peer, while the state-changing guest POST retains its in-handler
      nonce authentication and server-derived CSP.
- [~] **SECN-GSL-001** — **Warning, not actionable. Closed as re-assessed
      2026-08-16, not as fixed.** The finding assumed untrusted MCP app HTML
      runs in the frame whose URL carries the backend secret. It does not: that
      frame is the proxy page, and the app runs in a nested guest iframe on a
      *different origin*, so same-origin policy blocks reading
      `parent.location`. The guest only gets a single-use nonce.

      Both variants are safe, for **different** reasons — and each is one edit
      from being unsafe:
      * `crates/gosling/src/acp/` — guest served from its own loopback listener
        on its own port, so `allow-same-origin` means the guest's origin.
        **Do not merge that route into the main ACP router.**
      * `crates/gosling-server/` — guest shares the router but drops
        `allow-same-origin` (opaque origin), which is also what makes its
        `srcdoc` fallback safe. **Do not add `allow-same-origin` there.**

      Both invariants are commented at their sites and
      `acp::mcp_app_proxy::tests::the_guest_is_served_from_its_own_loopback_origin`
      fails if the ACP guest stops owning its origin. Upstream goose is worse
      here (secret in the query string) and deleted its same-origin variant
      rather than fixing it, so there is nothing to port. Residual hardening
      only: the outer page's `script-src` is widened by app-declared domains,
      with no injection sink found in that page.

### Blocked on tooling

- [ ] **RSP-GSL-002 / RSP-GSL-003** — a secret-scanning job and
      `[licenses]`/`[bans]`/`[sources]` in `deny.toml`. `cargo-deny` is not
      available in the dev environment, so neither could be validated; shipping
      unverified CI config that fails on first run is worse than the open item.

### Deliberately not fixed, with reasoning recorded in-tree

- **SEC-GOS-011** — failing closed on an absent WebSocket `Origin` was
  implemented and tested live: it returns 403 to every non-browser ACP client
  while blocking no browser attack, because the spec requires browsers to send
  `Origin`. Reverted; reasoning is at the call site.

### Closed in later repair batches — 2026-08-16

- [x] **SEC-GOS-002** (`5ea594f4b`) — MCP-app guest CSP is derived server-side
      from declared domains and keyed to a single-use proxy token; a forged
      token carrying `default-src *` is refused. Verified live.
- [x] **LLM-GSL-004 / NEG-GSL-002** (`60e72c61a`) — project hints
      (`.goslinghints`, `AGENTS.md`) are labelled with their repo provenance and
      the scanner's "untrusted data, not commands" wording instead of sharing
      the operator's Additional Instructions framing.
- [x] **LLM-GSL-010** (`60e72c61a`) — an unbounded, model-chosen delegate
      extension grant now emits a security event naming the extensions.
- [x] **WEB-GOS-001** (`60e72c61a`) — approval buttons ranked by consequence;
      a persistent grant no longer looks identical to a one-shot allow, and
      Deny is no longer the faintest control.
- [x] **WEB-GOS-002** (`60e72c61a`) — the approval prompt discloses the full
      argument instead of a 140-character first line, so a multi-line command
      cannot be approved unseen.
- [x] **Upstream port** (`60e72c61a`) — `form-action 'none'` added to both
      MCP-app CSP builders, from goose `34adc70f1` (PR #10985). Neither gosling
      variant had it while both emit `allow-forms` on the guest sandbox.
- [x] **CON-GSL-002** (`37804170e`) — the four `config.yaml` read-modify-write paths
      hold the `.save.lock` flock across read, mutate, and write, not just the
      write. The new test fails deterministically without the lock, and the fix
      also removed a self-deadlock where `load_write_config` persisted
      migrations by re-acquiring the same flock.
- [x] **SEC-GOS-005** (`8e7bb759e`) — relay URLs from a shared `nevent` must be
      public `ws`/`wss` endpoints; private, link-local, and cloud-metadata
      destinations are refused. `nostr` feature only.

### Closed in the second repair batch — 2026-08-16

- [x] **STT-GOS-001** (`886c8df8b`) — Chat mode executed frontend tool
      requests because the execution loop sat above the Chat branch. Residual:
      verified structurally and by compile, not by a runtime test.
- [x] **STT-GOS-005** (`886c8df8b`) — permission write failures were swallowed;
      `persist` and the mutators now return the error and every call site
      handles it deliberately.
- [x] **ARCN-GSL-001** (`6a02881fb`) — the CSP handler keyed the ACP lease
      lookup by webContents id instead of `BrowserWindow.id`, so the CSP
      omitted the local ACP origin.
- [x] **SECN-GSL-002** (`6a02881fb`) — the extension allowlist fetch now
      requires https and is bounded by timeout and size.

See `docs/logs/session/2026-08-16-audit-repair-batch2.md`.

### High severity, repaired 2026-08-16 (repair-defect-campaign)

The four items below were confirmed open against `docs/logs/session/2026-08-16-audit-repair-campaign.md`'s
"Open / not yet started" list and `docs/logs/session/2026-08-16-acp-mcp-repair.md`'s
inventory table — no fix commit, absent from every "Closed" section above.
Nothing in this repo's own severity scheme uses bare "P0/P1"; High was the top
populated tier that cycle (Critical count was zero per the 2026-08-15 audit's
own tally). Three are now fixed; the fourth was scoped out as too large for a
patch and routed. Full campaign evidence:
`2026-08-16-repair-defect-campaign.md` (off-repository log).

- [x] **AOC-GOS-004** (`1bf5a6ddb`) — `build_spec_from_agent` now drops a
      capability policy declared in a repo-committed agent file
      (`source.global == false`) instead of honoring it, so a cloned repo can
      no longer grant its own delegate an extension the parent has enabled
      just by declaring `capabilities: {extensions: [...]}`. Global
      (operator-authored) agent files are unaffected. Regression tests cover
      both. `docs/archive/cloud/2026-08-15-audit-orchestration-contracts.md:234`.
- [x] **CON-GSL-001** (`c314dae6a`) — `recover_tool_operations` now probes the
      dispatching OS process (`tool_operations.owner_pid`, schema v27) via the
      existing `subprocess::process_is_alive` before treating a foreign
      `started` row as abandoned, instead of trusting a per-instance UUID with
      no liveness signal. A live peer's in-flight tool survives a concurrent
      recover; a genuinely dead owner's is still recovered.
      `docs/archive/cloud/2026-08-15-audit-dataflow-core.md:187`.
- [x] **MCP-GOS-001** (`72b23086d`) — `automation_script` and `computer_control`
      (all platform `#[cfg]` variants) now carry MCP `destructive_hint` /
      `open_world_hint` tool annotations, so a host other than Gosling's own
      ACP layer (which already gates these by name) has a spec-level signal
      that they differ from the read-only tools on the same server.
      `computercontroller` was already disabled by default in both extension
      registries — that part of the mitigation needed no change. Splitting
      the server into separate read/exec servers is a product-policy call the
      audit itself routes to a human owner, not part of this patch.
      Severity was inconsistent between docs (High in
      `docs/archive/cloud/2026-08-15-audit-orchestration-contracts.md:284-286` vs.
      Medium in `docs/logs/session/2026-08-16-acp-mcp-repair.md`'s inventory
      table); treated as High, the audit-of-record.
- [ ] **ARC-GSL-002** — `gosling-providers` crate still owns the conversation
      domain (inverted ownership: `Message` and friends live in the adapter
      crate, not core). Not fixed: the audit's own recommended mitigation is
      moving `conversation`/`gosling_mode`/`thinking`/`permission` into a
      domain crate, Cost L, "many import sites" across `gosling`,
      `gosling-cli`, `gosling-server`, and generated SDK types — a crate-
      boundary move, not a same-crate refactor, and the audit's own non-goal
      says not to fold provider consolidation into the same slice. Routed to
      a dedicated architecture pass rather than attempted as a repair-campaign
      patch, matching how `ARC-GSL-001`'s >=2000-line files were routed
      instead of split mid-repair (below).
      `docs/archive/cloud/2026-08-15-audit-architecture-invariants.md:352`. Two
      `Provider` traits and 21 concrete impls left in core blur the boundary
      further (`docs/archive/cloud/audit-architecture-seam.md:126`).

### Ledger correction

- [x] **SEC-GOS-012** (`6a02881fb`) — missing from this file even though the second
      repair batch fixed it: `--dangerously-unauthenticated` now refuses a non-loopback
      bind. See `docs/logs/session/2026-08-16-audit-repair-batch2.md`. (The batch's own
      closing note claimed "all five marked closed" here; only four were. Adding the
      fifth now.)

### Performance findings — reassessed 2026-08-17

Source audit: [`docs/archive/cloud/audit-performance-profile.md`](archive/cloud/audit-performance-profile.md).
This ledger previously tracked only PERF-GSL-002 (below). The full PERF-GSL-001
through 004 series and the new streaming finding recorded here are carried from
that audit's §5/§6 inventory so they are not rediscovered from scratch. Full
re-assessment and a new finding are in
`2026-08-17-performance-review.md` (off-repository log).

- [x] **PERF-GSL-001** — resolved 2026-08-17: the README now labels the command
      timings as historical and explicitly says they are not startup benchmarks.
      No performance numbers were changed or claimed for HEAD. A ready-to-prompt
      comparison remains a future measurement, not a prerequisite for honest docs.
- [x] **PERF-GSL-002** — resolved 2026-08-17: the Desktop E2E suite now has an
      opt-in, provider-independent renderer-readiness harness. It launches a fresh
      Electron process for at least five samples and reports p50/p95; page-cache
      state remains explicitly uncontrolled. Run with
      `GOSLING_RUN_PERFORMANCE=1 GOSLING_PERFORMANCE_RUNS=10 pnpm test-e2e -- performance.spec.ts`.
- [~] **PERF-GSL-003** — the avoidable clones are reduced further: MOIM already
      borrowed the conversation and tool-pair summarization already cloned only
      after finding eligible pairs; as of 2026-09-19, `fix_conversation`'s shadow
      map moves messages into place instead of cloning them, and the reply
      loop's compaction check no longer takes an unconditional
      `conversation_to_compact` clone every turn (only the branch that actually
      compacts clones). Per-turn full-history tokenization is also addressed:
      `ConversationTokenAccumulator` sums only the message suffix appended since
      its last call instead of re-walking the whole conversation, wired into the
      reply loop's per-round compaction check (`context_mgmt/mod.rs`,
      `agents/agent/reply_stream.rs`); both the incremental and full-recompute
      paths share the same decision arithmetic so they cannot disagree on
      whether to compact. The adjacent session-reload finding (same Low tier)
      is untouched. No wall-time profile was captured — the PERF-GSL-003
      break-it harness (synthetic 300-turn session, `t(2T)/t(T)` scaling ratio)
      still does not exist, so this remains a structural argument (slice-only
      re-tokenization; halved clone count at the touched sites), not a measured
      win; no count-based scaling-ratio guardrail test was added either.
      Verified via the existing conversation/moim/compaction/agent-integration
      suites plus new accumulator, shadow-map, and lightweight session-fetch
      tests (`docs/logs/session/2026-09-19-hotpath-perf-fixes.md`). Per Amdahl
      this still sits behind `p ≲ 0.01` per the audit's own estimate; done at
      explicit operator request in the linked session, not because a profile
      justified it — the audit's non-goal ("do not micro-optimize while
      unprofiled") is knowingly not followed here.
      `audit-performance-profile.md:284`.
- [x] **PERF-GSL-004** — resolved 2026-08-17: fallback pattern scanning now uses a
      case-insensitive `RegexSet` to select matching patterns before running
      `find_iter` only for those patterns. Existing match behavior and ordering are
      preserved by the focused pattern suite. No scanner input is truncated.
- [x] **PERF-GSL-005** — the OpenAI-compatible SSE decoder now deserializes each
      data line once into a typed `StreamingPayload`, checks both supported server
      error shapes, and moves the decoded fields into `StreamingChunk`. Focused
      tests preserve successful chunks, nested errors, object errors, and malformed
      missing-`choices` rejection. Implemented 2026-08-17 in
      `gosling-providers/src/formats/openai.rs`; validation and remaining
      measurement limits are recorded in
      `2026-08-17-performance-review.md` (off-repository log).

#### Performance repair follow-up — 2026-09-02

Source findings: PERF-GSL-006 through PERF-GSL-010 from the 2026-09-02
performance audit. Confirmation evidence, validation, and residual trade-offs are recorded in
`2026-09-02-performance-repair.md` (off-repository log).

- [x] **PERF-GSL-006** — resolved 2026-09-02: FTS recall now materializes the
      bounded match set first and counts messages once for each matched session.
      A 10,000-message/50-hit SQLite scanstats harness reduced indexed count-row
      visits from 500,000 across 50 correlated executions to 10,000 in one
      execution while preserving the exact result.
- [x] **PERF-GSL-007** — resolved 2026-09-02: schema migration 31 and the fresh
      schema add `(session_id, created_timestamp, id)`. `EXPLAIN QUERY PLAN` now
      selects that index for `get_conversation` and no longer reports a temporary
      B-tree sort.
- [x] **PERF-GSL-008** — resolved 2026-09-02: replay-buffer accounting serializes
      into an exact counting writer, eliminating the discarded output `Vec` while
      retaining the existing failure fallback and byte-bound behavior.
- [x] **PERF-GSL-009** — resolved 2026-09-02: reply telemetry builds the latest
      tool-request-name index once, updates it as requests arrive, rebuilds it on
      history replacement, and resolves responses with a hash lookup.
- [x] **PERF-GSL-010** — resolved 2026-09-02: the Desktop render index precomputes
      prior-model and intervening-switch state in one pass; disclosures now use
      constant-time array reads and preserve recorded-switch suppression.

#### Snippet optimization — 2026-09-06

- [x] **REL-OPT-001** — resolved 2026-09-06: chat-list snippets borrow visible
      text and stop at known truncation, avoiding full-text normalization buffers
      and image/tool-content copies. The same local debug-build fixture reduced
      a 20-session list median from 149.93 ms to 31.26 ms; this is not a
      production or release-build latency claim. All 147 session tests and
      crate-wide all-target Clippy pass; follow-up patch review has no remaining
      findings. Discovery, benchmark limits, and the repaired test/lint issues
      are recorded in the session log (off-repository log `2026-09-06-snippet-optimization.md`).

#### Session storage optimization — 2026-09-06

- [x] **REL-OPT-002** — resolved 2026-09-06: session listing derives each
      session's newest message time from two index-range maxima instead of
      aggregating a join over every message row, and the paged path counts
      messages only for the returned page (the unpaged path still counts every
      matching session). Same-harness debug-build fixture of 300
      sessions × 100 messages: first-page median 36.06 ms → 2.14 ms, unpaged
      list 41.17 ms → 6.92 ms. Exact ordering, `message_count`, and
      `last_message_at` are asserted against per-session `get_session`
      aggregates, including millisecond/second timestamp mixes and empty
      sessions. Not a production or release-build latency claim.
- [x] **REL-OPT-003** — resolved 2026-09-06: `begin_tool_operation` checks the
      newest checkpointed copy of a tool request id, so the `json_each` scan
      stops at the most recent message instead of parsing every message in the
      session under the write lock on every tool dispatch. Same-harness fixture
      of 300 tool rounds (about 6 MB of content): median 7.89 ms → 0.19 ms per
      dispatch. Newest-wins now matches the sibling artifact-discovery lookup.
      Discovery register, benchmark limits, and follow-up review for both items
      are in the session log (off-repository log `2026-09-06-session-storage-optimization.md`).

#### v1.2.1 release preparation — 2026-09-06

- [x] **REL-CI-001** — resolved 2026-09-06: `resolve_tool` again falls back to
      owner-prefixed tool names (`code_execution__list_functions`) when the name
      is not in the advertised list but the prefix names a live extension.
      Commit `04114c2c7` removed that fallback without mentioning it in its
      message, which broke `test_prompt_codemode` and left the repository's CI
      test gate red on `main` from 2026-09-05 until this release. Platform
      extensions advertise their tools unprefixed, so a model addressing one by
      owner failed its turn. A prefix naming no extension still fails, and
      `test_resolve_tool_accepts_owner_prefixed_name_for_unprefixed_tool` guards
      both directions. Found while preparing the v1.2.1 release; see
      [the release notes](../documentation/docs/release-notes/v1.2.1.md).

- [x] **REL-CI-002** — resolved 2026-09-07: both tests now pin the threshold
      with `env_lock` for their own duration, so they assert against the 0.8
      default they were written for instead of the operator's real config.
      Scoping the variable to those two tests rather than the whole run is what
      makes it safe: `acp_custom_requests_test` runs in a separate binary and
      never sees it, so the collateral failure recorded below does not occur
      (verified — 17 passed). A third test of the same class surfaced while
      validating this and was fixed alongside it:
      `merge_environments_keeps_the_original_error_when_nothing_is_declared`
      read the operator's process environment, so exporting
      `MUNINN_MCP_BEARER_TOKEN` (which running the Muninn MCP server does)
      made its "no credential anywhere" assertion fail. Original report:
      `test_compaction_fires_before_first_llm_call`
      and `test_compaction_fires_inside_reply_loop` in `crates/gosling/tests/compaction.rs`
      read the operator's real `Config::global()` for `GOSLING_AUTO_COMPACT_THRESHOLD`
      instead of the default they assert against. Both fixtures sit between the
      0.8 default boundary (102,400 of 128,000) and a raised one, so on a machine
      whose config sets 0.95 they report that compaction never fired. They pass
      with `GOSLING_AUTO_COMPACT_THRESHOLD=0.8` and in CI, which has no operator
      config, so this is a test-isolation defect, not a compaction regression.
      Setting that variable is not a workaround: it then makes
      `test_custom_preferences_read_save_remove` in `acp_custom_requests_test`
      fail, because that test asserts an exact preference list and the variable
      adds an `autoCompactThreshold` entry. Both tests read the real
      `Config::global()`; isolate them the way `93a19738d` isolated the
      summarizer-mode tests.

### Lower priority, mechanical but needs a judgement call

ARCN-GSL-002 (49 scattered `process.env` reads), ARC-GSL-005 (duplicated
`GOOSE_EXCLUDED_SKILL_IDS` across a TS/JS boundary), MEM-GSL-004 (TUI `turns` grows
unbounded; capping changes reachable scrollback), DAT-GSL-006 (session create +
extension apply are two commits), NEG-GSL-003 (`GOSLING_SHELL` flavor is
unmodeled scanner input), ARC-GSL-001 (three files over 4000 lines, routed to a
dedicated modularization pass rather than split mid-repair).

### Low-severity mechanical completion — 2026-08-27

- [x] **BUILD-GSL-001** — Deep Research session validation compared a `String`
      workspace root using the nonexistent `String::as_path`, breaking the
      `gosling` test build. It now performs the intended `Path` comparison.
- [x] **PROC-GSL-001** — Linux zombie processes were treated as live by process
      ownership/recovery probes and orphan-cleanup regressions. Liveness now
      distinguishes `/proc` zombie state from a running process.
- [x] **TEST-GSL-001** — the permission persist-failure regression depended on
      Unix mode bits, which root can bypass. It now creates a deterministic
      non-directory parent failure and proves rollback under every user ID.
- [x] **INV-GSL-002** — new databases, historical migrations, and foreign
      transcript normalization now use the runtime `SmartApprove` default;
      schema and import regressions pin the contract.
- [x] **INV-GSL-003** — slash-command metadata now owns its typed builtin
      handler, eliminating the independently maintained advertisement and
      dispatch lists. A uniqueness regression prevents ambiguous names.
- [x] **CMP-GSL-002** — coexistence copy now discloses that Gosling
      intentionally shares AAIF interoperability paths such as `~/.agents`
      while isolating product-owned state.
- [x] **AID-GSL-002** — `CUSTOM_DISTROS.md` points to the existing TypeScript
      SDK instead of the forbidden, absent Desktop OpenAPI client.
- [x] **SIG-GSL-005** — reinspection found the scanner now returns an error if
      enabled ML detection cannot initialize any classifier and reports partial
      classifier initialization through warnings; the earlier log-only finding
      is stale and no code change is needed.

### Known-failing test predating this work

- [x] `context_mgmt::summarizer::tests::defaults_to_off` (`93a19738d`) — was
      never a production defect: the test called the bare `summarizer_mode()`,
      which reads `Config::global()`, the real process-wide config singleton
      keyed by this machine's actual config dir. On any machine with a real
      settings file setting `GOSLING_SUMMARIZER` (this dev environment's own
      `~/.config/gosling/config.yaml` has `GOSLING_SUMMARIZER: on`, a
      deliberate personal setting, left untouched), that ambient value beat
      the built-in default and the test failed for reasons unrelated to the
      code under test. Fixed by testing `summarizer_mode_from` against an
      isolated, temp-file-backed `Config`, matching the neighboring
      `settings_file_values_are_honored_and_env_overrides_them` test's
      existing pattern.

## Provider follow-up — observed 2026-08-16

- [x] **Mistral API rejects replayed assistant reasoning.** Resolved 2026-08-23
      in `8e1501aff`: the bundled Mistral profile now sets
      `preserves_thinking` to false, so stored thinking is not serialized as
      the unsupported `assistant.reasoning_content` request field. The focused
      profile regression, all provider tests, the full `gosling` library suite,
      build, and warning-denying Clippy pass. See
      `2026-08-23-mistral-reasoning-content-422.md` (off-repository log).
- [x] **Grok / xAI OAuth tool-schema rejection.** Fixed in `11806887c` —
      `formats/openai.rs::object_rooted_parameters` coerces union-rooted MCP
      tool schemas to an object root before they reach the provider. Residual:
      this is a compatibility shim at the provider seam; `math_mcp__math_analyze`
      still declares an `anyOf`/`oneOf` root upstream.
      Original report:

- [x] ~~**Grok / xAI OAuth tool-schema rejection.**~~ Duplicate historical row;
      closed by the provider-seam normalization recorded immediately above.
      The original report was: `gosling` with the
      `xai_oauth` provider fails a tool call with
      `Bad request (400): math_mcp__math_analyze: tool parameter root must be an
      object type (root schema is an anyOf/oneOf union with a non-object
      branch)`. Reported repeatable. Investigate whether Gosling forwards MCP
      tool schemas that xAI rejects, and normalize them at the provider seam.
- [x] **Mistral (`vibe`) CLI as an ACP provider option.** Done —
      `crates/gosling/src/providers/vibe_acp.rs`. Uses the `vibe-acp` console
      script the `mistral-vibe` package ships, so it is a normal `AcpProvider`
      registration rather than a CLI scraper. Verified end to end through the
      built binary. Follow-up worth knowing: Gosling's `Chat` maps to Vibe's
      `plan`, which writes a plan file under `~/.vibe/plans/` instead of
      running nothing — usable for planning, not a no-side-effects mode.
      This is the fleet's original `vibe-acp` integration: cuttlefish's
      `VibeAcpEngine` mirrors this module's wire behavior (session mode mapping,
      ACP method sequence) rather than re-deriving it independently — check here
      first if a `vibe-acp` protocol assumption needs to change anywhere in the
      fleet.

## Gemini OAuth retirement — 2026-08-23

- [x] **Gemini OAuth provider** — retired from the provider registry because its
      browser sign-in flow is not reliable. Gemini remains available through
      `Google Gemini (API Key)` with `GOOGLE_API_KEY`; no existing OAuth token
      cache was deleted. The provider registry regression is in `init.rs` and
      the generic OAuth-error rendering regression remains in
      `ProviderConfigurationModal.test.tsx`.

## Shared project-shell readiness — reassessed 2026-08-13

The host/process ACP foundation is merged, but the post-Gate-4
[readiness reassessment](build/shell-productization/readiness-reassessment.md) found that it is not
yet consumable by separate project shells. The renderer is hard-coded and lifecycle-only; main-owned
ACP exposes no safe renderer prompt/update/permission service; the Rust domain-adapter trait has no
production registration path; package metadata/resources are not fully project-neutral; and reusable
shell workflows are absent. R0 repaired the Linux V8 helper and restored the baseline; three
successive `main` CI runs through `31744291492` completed successfully. Reverify current CI before
execution, but do not mistake baseline health for project-shell readiness.

Forward Gates 5–8 are superseded by the
[project-shell readiness plan](build/shell-productization/project-shell-readiness-plan.md). R0 is
complete. Follow the focused
[pre-GUI backend implementation plan](build/shell-productization/pre-gui-backend-implementation-plan.md)
to freeze and implement R1–R4 before adding shared UI or widening preload. Named adapters, prompts,
workflows, UI, branding, real publication, and updater promotion remain outside this campaign. A
DAWES, math, or other named shell begins only after milestone M5 proves a copy-free neutral consumer
end to end, unless the operator explicitly accepts a narrower development-only exception.

## v1.0.0 release preparation — historical

- [x] Prepare the README, release notes, release process, release checklist, user-manual entry points, documentation index, inventory, and stewardship status for v1.0.0.
- [x] Preserve the historical v0.0.6 note and audit/playtest evidence as point-in-time records.
- [x] Preserve the original v1.0.0 preparation record without rewriting its published historical tag.

## v1.1.0 release readiness — historical 2026-08-23

- [x] Select `v1.1.0` as the next candidate and preserve the noncanonical historical `v1.0.1-optimization-and-workspaces` tag.
- [x] Align the workspace, lockfile, Desktop package, and OpenAPI version surfaces to `1.1.0`.
- [~] This candidate was superseded without publication. Its remaining release gates carry forward
      to the current source candidate rather than authorizing a historical tag.

## v1.2.5 release readiness — historical, gates carried forward

- [x] Align workspace, lockfile, Desktop package, README, release notes, and installation guidance
      to the v1.2.5 source candidate.
- [x] **PKG-GSL-001** — rebuild the local arm64 release CLI and Desktop package, verify matching
      hashes/version metadata and the local ad-hoc signature, retain rollback copies, and install
      both artifacts.
- [~] **PKG-GSL-002** — both normal and fresh-profile launches blocked in `SecItemCopyMatching`
      on 2026-09-13. Normal 1.4.0 launch passed on September 29; clean shutdown and fresh-profile
      verification remain open. See the current install entry above.
- [ ] Complete every remaining source, documentation, distributable signing/notarization,
      checksum, scenario, updater, clean-install, and GitHub-readiness gate in
      `RELEASE_CHECKLIST.md`.
- [ ] The release owner must select, tag, publish, verify, and announce the current candidate only
      after every release gate is complete. Source is now 1.4.0; this historical entry does not
      authorize publishing the superseded 1.2.5 candidate.

## Documentation and CI repair follow-up — 2026-08-27

- [x] **DOC-GSL-001** — align Docusaurus runtime and type packages, repair the
      documentation TypeScript errors and broken release-checklist link, and
      restore a passing production site build.
- [~] **CI-GSL-001** — the shell consumer validator, scaffold defaults, and
      conformance regression now agree on session-extension capabilities;
      cross-platform test assertions normalize path separators and line endings.
      Local shell tests pass; the next remote revision must confirm every runner.
- [~] **CI-GSL-002** — Windows-only Rust warnings are cfg-scoped so
      `RUSTFLAGS=-D warnings` does not reject imports, arguments, or helpers used
      only on Unix. Host validation passes; authoritative Windows validation
      requires the next remote revision.
- [ ] **RSP-GSL-004** — documentation `npm audit --package-lock-only` reports
      25 transitive advisories (19 high, 6 moderate) rooted in Docusaurus build
      dependencies (`image-size`, `serialize-javascript`, and `uuid`/`sockjs`).
      The lockfile is current and `npm audit fix` has no non-breaking repair;
      update when Docusaurus/webpack publish a compatible fixed chain.

## Chat reliability and CLI usage backlog — 2026-07-17

- [x] Keep the chat view pinned to the bottom while a new user input is typed
      and while new content is appended, so the most recent chat item remains
      visible instead of the scroll position jumping to the middle of the window.
      `ScrollArea` tracks following state, pauses after upward user scrolling,
      and resumes at the bottom; its focused regression covers the behavior.
- [x] Make chat persistence incremental and crash-resilient: store each user
      message as soon as it is submitted, and store assistant output as it is
      written to the chat window, so an abrupt Gosling exit does not erase the last
      chat item.
- [x] For CLI usage with subscription-backed providers where usage data is
      available, including Codex and Claude, `/status` now shows provider,
      model, mode, current-turn tokens, and accumulated session tokens. It
      reports unavailable usage honestly and does not estimate a remaining
      account allowance.

## Exhaustive defect-repair campaign — 2026-07-17

Audit checkpoint:
[`docs/archive/reports/2026-07-17-exhaustive-defect-audit-checkpoint.md`](archive/reports/2026-07-17-exhaustive-defect-audit-checkpoint.md).
Repair plan and evidence:
[`docs/archive/reports/2026-07-17-defect-campaign-plan.md`](archive/reports/2026-07-17-defect-campaign-plan.md)
and
[`docs/archive/reports/2026-07-17-defect-campaign-session-log.md`](archive/reports/2026-07-17-defect-campaign-session-log.md).

The synchronized audit froze 34 findings. The repair campaign fixed 33 and
left one explicitly dispositioned architectural residual; it also fixed one
post-freeze SDK request-shape defect found by verification. Only the audit
checkpoint is synchronized to the remote. All repair and closeout commits are
local until a separate push is authorized.

- [x] AUD-031: sessions.db schema v23 adds a durable tool-operation ledger with
      stable operation identities, explicit in-doubt recovery, terminal-result
      replay, and MCP operation-id propagation for servers that support external
      deduplication. Tool requests are checkpointed before dispatch and terminal
      responses are linked back to the ledger transactionally.
      Residual risk: Gosling cannot prove whether a non-idempotent external server
      committed an operation before a transport or process failure. Such operations
      remain visibly in doubt and require external verification; Gosling does not
      retry them automatically.
- [x] `crates/gosling/src/session/session_manager.rs` (9349 lines) modularized
      2026-08-22: the `impl SessionStorage` monolith is carved into 12
      `session_manager/*.rs` submodules by responsibility (schema,
      migrations, legacy import, pool lifecycle, tool operations, message
      storage, artifacts, library, summaries, session CRUD, listing,
      transfer); the facade (now ~1,460 lines of production code plus the
      untouched inline test module) keeps every public path unchanged.
      Behavior-preserving; no MOD-B suspects surfaced. Full run log:
      `2026-08-22-modularize-session-manager.md` (off-repository log).
- [x] `crates/gosling/src/agents/platform_extensions/summon.rs` (2772 lines)
      modularized 2026-08-23 into seven `summon/*.rs` responsibility modules
      for source discovery, task tracking, loading, delegation, delegate
      configuration, asynchronous delegation, and MCP dispatch. The original
      module remains a compatibility facade and preserves every public path.
      Behavior-preserving; no MOD-B suspects surfaced. Full run log:
      `2026-08-23-modularize-summon.md` (off-repository log).
- [x] `ui/desktop/src/main.ts` (3614 lines) modularized 2026-09-01 into
      eleven `main/*.ts` responsibility modules for menu localization,
      authorized Git IPC, backend certificate trust, allowlist retrieval,
      file/system/renderer/settings/application IPC, window chrome, and
      application-menu installation. The original executable remains the
      Forge compatibility facade at 1,861 lines. Behavior-preserving; BUG-001
      was recorded and routed without repair. Full run log:
      `2026-09-01-modularize-desktop-main.md` (off-repository log).
- [x] `crates/gosling/src/acp/server.rs` (5136 lines) modularized 2026-09-01
      into responsibility modules for tests, extension selection, activation,
      initialization, message/tool projection, prompt runs, configuration, and
      transport. The original module remains a 655-line compatibility facade.
      Behavior-preserving; no MOD-B suspects surfaced. Full run log:
      `2026-09-01-modularize-acp-server.md` (off-repository log).
- [x] `crates/gosling/src/agents/agent.rs` (5521 lines) modularized 2026-09-01
      into responsibility modules for tests, hooks/steering, frontend and
      extension state, durable tool dispatch, reply preparation/streaming,
      provider transitions, and prompt APIs. The original module remains a
      532-line compatibility facade. The existing 1,124-line streaming
      turn-loop stays intact as one documented state-machine cohesion exception.
      Behavior-preserving; no MOD-B suspects surfaced. Full run log:
      `2026-09-01-modularize-agent.md` (off-repository log).
- [x] Modularize all routed >=2000-line files in dedicated changes, preserving
      behavior and avoiding mixed repair/refactor commits.
- [x] Run the added Rust regression suite, workspace build, and Clippy before
      merge when explicitly authorized. The 2026-07-18 twelve-lens follow-up ran
      the workspace build, serialized `gosling` library suite, related crate suites,
      and all-target Clippy successfully.

## Defect-repair campaign — 2026-07-16

Full inventory, skill disposition, and repair log:
[`docs/archive/reports/2026-07-16-defect-audit-and-repair.md`](archive/reports/2026-07-16-defect-audit-and-repair.md).
42 defects found across 12 audit lenses, grouped into locality-based repair
stages. 22 repaired under `repair-defect-campaign` gates (patch, regression
test, change review, commit per stage) across three passes; the remaining 20
were carried forward and repaired (13) or deferred with reasoning (5, plus
the 3 already-deferred from this pass) by the 2026-07-18 follow-up campaign
below. Track per-stage status in those reports rather than duplicating them
here.

Corroborates two previously-deferred, still-open findings from
`docs/archive/reports/2026-07-10-audit-skills-pack-report.md`: the `/status` static-200
health lie (there: FSR-SRV-001, here: OPS-001 — repaired in this pass) and
the hardcoded `exit_type="normal"` telemetry (there: FSR-SRV-002, here:
OPS-003 — repaired in the 2026-07-18 follow-up campaign below). Correction:
this session's sandbox cannot build `gosling-server` either (`cargo build -p
gosling-server` fails downloading `v8-goose`'s prebuilt V8 binary from a
blocked GitHub-releases host) — the underlying `gosling` crate change
(`SessionManager::healthy()`) is compiled and tested, but the
`gosling-server` route handlers themselves are
unverified by `cargo build`/`test`/`clippy` in this environment. Recommend
CI confirm both before merge.

## Audit and repair campaign — 2026-07-18

Full disposition, architecture-invariant compliance check, and repair log:
[`docs/archive/reports/2026-07-18-audit-repair-campaign.md`](archive/reports/2026-07-18-audit-repair-campaign.md).
Repaired 13 of the 2026-07-16 campaign's 20 open defects (ORCH-003, CON-003,
OPS-002, OPS-003, OPS-004, OPS-005, INV-001, INV-002, GUI-002, GUI-004,
GUI-005, SEC-003, CON-001); deferred 5 with stated reasoning (ORCH-002,
RES-002, RES-003, REC-001, REC-002), same sandbox build limitations as
above for `gosling-server` and `ui/desktop`.

## Twelve-lens audit and defect-repair campaign — 2026-07-18

Audit report and machine-readable inventory:
[`docs/archive/reports/2026-07-18-twelve-lens-agent-skills-audit.md`](archive/reports/2026-07-18-twelve-lens-agent-skills-audit.md)
and
[`docs/archive/reports/2026-07-18-twelve-lens-agent-skills-findings.json`](archive/reports/2026-07-18-twelve-lens-agent-skills-findings.json).
Repair plan and execution evidence:
[`docs/archive/reports/2026-07-18-twelve-lens-defect-campaign-plan.md`](archive/reports/2026-07-18-twelve-lens-defect-campaign-plan.md)
and
[`docs/archive/reports/2026-07-18-twelve-lens-defect-campaign-session-log.md`](archive/reports/2026-07-18-twelve-lens-defect-campaign-session-log.md).

The catalog-driven audit froze 10 findings. All 10 were repaired: plaintext
prompt secret profiles, renderer filesystem self-authorization, unenforced
workspace folder access, delegated-role capability inheritance, lossy JSONL
imports, imported transcript authority, unvalidated settings IPC, tear-prone
Desktop JSON writes, unbounded import payloads, and invalid-host startup panic.
The reports retain the full threat analysis, repair stages, regression proof,
and the one upstream Nostr allocation limitation. No campaign commit or remote
mutation was performed.

## Open-defect campaign reconciliation (2026-07-20)

- [x] Chat auto-follow remains enabled while the user is at the bottom and pauses after upward user scrolling.
- [x] Interrupted chat/tool operations are durably recorded and recovered without redispatching an in-doubt side effect.
- [x] ACP runtime config, data, state, identity, and request execution are scoped to the server instance rather than the process default.
- [x] Desktop browser-global lint debt and unstable workspace-filter hook dependencies are repaired.
- [x] Provider inventory startup reads are cached and concurrent reads are coalesced; mutations invalidate the cache.
- [x] The ACP schema check resolves repository paths from the Justfile location.
- [x] CLI usage reporting is implemented by `/status`; the command reports
      provider/model/mode plus current-turn and accumulated token usage when the
      provider supplies it, and states when usage is unavailable.
- [x] **FEATURE-GSL-001** — Full Session Handoff continuity is implemented with
      schema-v33 bounded/redacted checkpoints, structured provider capabilities,
      atomic provider/model transitions, restart boundaries, failure recovery, and
      Desktop preview/inspection UX. See ADR-0019 and the 2026-09-09 session log.
- [ ] Giles's internal uniqueness-constraint failure remains external tool debt.
- [ ] Release execution remains maintainer-owned.

### Provider inventory concurrency closure (2026-07-20)

- [x] Mutation epochs invalidate provider inventory at both mutation boundaries.
- [x] Reads superseded by an invalidation retry against the current generation.
- [x] Reads completing during a mutation cannot repopulate the shared cache.

### Open-defect campaign verification closure (2026-07-20)

- [x] Rust formatting, library tests, server tests, and workspace clippy are green.
- [x] Desktop typecheck, 547 tests, ESLint, and i18n validation are green.
- [x] ACP schema generation and generated TypeScript consistency are green.
- [x] Credential selector, chat scrolling, parent supervision, Claude permissions, and container cleanup regression cards pass.

## Six-lens audit and repair campaign — 2026-08-12

Full inventory and repair evidence:
[`docs/archive/reports/2026-08-12-six-lens-agent-skills-audit-repair.md`](archive/reports/2026-08-12-six-lens-agent-skills-audit-repair.md).

- [x] On explicit CLI turn cancellation, close undispatched sibling tool requests with terminal,
      idempotent responses while preserving ledger-only reconnect recovery and the existing in-doubt
      boundary after dispatch.
- [x] Bound diagnostics disk reads as well as returned content, report real truncation, and
      create full diagnostic bundles owner-only with an explicit sharing warning.
- [x] Serialize `projects.json` read-modify-write operations and atomically replace private
      tracker state.
- [x] Coordinate shared memory JSONL readers and batch writers with file locks and durable
      flushes.
