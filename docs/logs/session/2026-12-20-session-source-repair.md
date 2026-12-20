# 2026-12-20 — Restore compacted session loading on early plan stores

Codex (GPT-6), 13:54 EST, Gosling main at `6ed71bbe90bde3904eb28b21d9966851988484a8`.

## Finding and scope

The operator reported multiple failed Desktop loads. The ACP compacted
resume path failed in `SummarySource::read` with
`no such table: session_plan_source_versions`. This was one P1 persistence and reliability
defect blocking existing conversations. No other priority items were deferred.

A consistent SQLite backup reproduced the missing table. A clean database
from the same build and the affected store both reported v38. The old store
had run v35 before `2aab6af43` added source tracking to that migration.
The table and its four triggers were absent. Later versions skipped v35.
The summary read introduced in `e73acf827` also depends on that table for
sessions without plans.

## Repair

In `session_manager/migrations.rs`, probe for the missing table on entry
at v35 through v38 after the newer-store guard. Reuse the transactional
schema creation and token backfill from `session_manager/plan_storage.rs`.
Healthy stores skip the backfill. The existing writer lock, schema version,
plan hashes, compacted history and handoff freshness checks remain in place.
This follows the session storage and continuity contracts in ADRs 0019–0021.
The current schema section in `docs/architecture.md` records the upgrade
case. The log is admitted in `.gitignore`.

## Verification

- The new `plans.rs` test
  `legacy_v38_store_backfills_revision_tracking_before_compacted_resume`
  failed on the original code with the reported SQLite error. After the
  patch it checks resume, full plan snapshot and schema equality, an empty
  session, a subsequent write, and a second startup.
- `cargo test --locked --offline -j 4 -p gosling --features code-mode,rustls-tls,system-keyring --lib`
  with filters for `session::plans::tests::`, schema 35 plan hashes, source
  cache edits and rollbacks, compaction history from v35, and high-water
  allocation from v37 passed all 17 selected tests.
- On an isolated database copy, checked new sessions, message insertion,
  metadata updates, moves between sessions, deletion and rollback. All
  triggers matched the clean schema and all pre-existing table contents
  matched the backup after the additive repair.
- `cargo test --locked --offline -j 4 -p gosling --features rustls-tls`
  passed five filtered integration tests across `acp_handoff_session_test`,
  `compaction`, `session_handoff_test` and `session_id_allocation_test`.
  These covered ACP handoff, compacted reload order, preservation of
  unloaded messages, paged handoff and refusal of newer stores.
- An additional temporary Rust test opened a separate backup copy through
  the patched `SessionManager`. Compacted resume succeeded for every
  session with the same total message counts as SQLite. The test and
  disposable copies were removed.
- Applied the same six schema statements under the initialization lock in
  one `BEGIN IMMEDIATE` transaction to the affected installation. Verified
  source coverage, fresh schema parity and unchanged contents in every
  pre-existing table. SQLite integrity and foreign key checks passed on
  both the retained backup and the repaired store.
- The installed v1.6.0 backend passed seven compacted ACP loads on an
  isolated copy of the repaired store. Checked session info before and
  after each load, history counts, page boundaries and replay notifications.
  The first probe assumed a fixed 50-message page. The corrected probe
  calculated the expected tail using tool pairs, including the documented
  expansion in `message_storage.rs` up to 200 messages.
- `cargo fmt --all`, `cargo fmt --all -- --check` and `git diff --check` passed.
  The checkpoint from `git diff -- crates/gosling/src/session | shasum -a 256`
  is `557146971697eb98bb0675c9cd84cd76e01440b3523c89ad6881bcc1f5bc36d0`.

## Limits and follow-up

Status is `completed_with_partial_verification`. macOS window capture was
unavailable. The packaged backend check used isolated settings with a local
provider endpoint and no saved extensions. It exercised the load path without
sending prompts. No broad suite or Clippy run. The existing installation can
use the repaired database immediately. Automatic startup repair for other
affected stores ships with the next build. The check targets the historical
missing table and does not attempt general database recovery.
