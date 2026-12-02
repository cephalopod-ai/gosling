# 2026-12-02 — Session, provider, and Desktop audit repairs

## Scope

Repaired the seven findings from the read-only audit of `main` at `1825fc540`.
The patch uses the agent-skills defect patch-set workflow. Existing scenario-document
edits were present at baseline and are outside this patch.

## Changes and evidence

| Finding | Repair | Regression evidence |
| --- | --- | --- |
| A refused ACP prompt overwrote a running prompt’s state | The SQLite turn lease covers the initial marker, reply, and terminal write. A lease refusal leaves the active owner's state intact. | The separate-store test checks the saved state while the owner is still streaming. |
| A former lease owner could write before its next heartbeat | Turn-owned transcript, usage, and related writes check the current lease inside the SQLite write transaction. Heartbeats still stop in-flight waits. | The lease takeover test rejects the old owner's message and state writes before its token is cancelled. The new owner can write. |
| Stream projection errors could leave an active registration | ACP routes fallible stream projections through terminal bookkeeping and releases the registration on request return. | Inject a history projection failure and submit the next prompt on the same connection. |
| The OpenAI-compatible parser emitted unfinished tool calls | EOF, a bare stream sentinel, and a truncated finish reason cannot complete a pending tool-call block. | The parser regression uses valid accumulated arguments and asserts that no tool request is emitted. |
| Desktop mail could leave an adapter running | A supervised Unix mail worker and its connectors share a process group. Desktop cancellation and parent-pipe closure reap the group. Windows connectors use the existing kill-on-close job wrapper. | Desktop IPC verifies group cancellation. The CLI fixture exercises parent-pipe closure with a connector and grandchild. |
| Mail activity could lose an already saved task answer | Status and polling reconcile a saved task answer from the linked session. Older ledgers use the original session rows when they establish the answer. Interrupted tasks stay available for review. | The mail test reopens the ledger with current and legacy receipts and an interrupted task with unrelated chat output. |
| Windows cleanup trusted a recycled PID | Newly registered Windows backends carry a creation time. The stale sweep compares the live executable and creation time while holding a process handle. | Desktop tests verify the identity check and that legacy records without proof do not authorize termination. |

The patch uses the existing ACP response and storage schema, Unix `serve` sweep,
and mail ledger format. The Dedicated Email guide documents the recovered answer
and review workflow.

## Validation

The pinned Rust toolchain on this macOS host initially produced a `sqlx_macros` dylib that
dyld rejected. Focused Cargo checks used `MACOSX_DEPLOYMENT_TARGET=11.0` and
`RUSTFLAGS='-C strip=none -C link-arg=-Wl,-no_fixup_chains'` locally to get through that loader error.
The integration run used CI’s `RUST_MIN_STACK=8388608`. [Rust issue 157750](https://github.com/rust-lang/rust/issues/157750)

- `cargo test -p gosling` scoped to `acp_prompt_cancellation_test`, `turn_lease_revocation`,
  `compaction`, and `meta_muse_provider_test` passed 41 tests. The installed Muse echo test
  was skipped.
- `cargo test -p gosling --lib turn_lease` and `cargo test -p gosling --lib mail::` passed
  six and 22 tests, respectively.
- `cargo test -p gosling-providers --features rustls-tls --lib formats::openai::tests`
  passed 119 tests.
- `cargo test -p gosling-cli --test desktop_email_test` passed both tests, including the
  native macOS connector and grandchild check.
- Desktop typecheck, scoped ESLint and Prettier, and 15 targeted Vitest checks passed.
- Scoped Clippy passed with warnings treated as errors for the `gosling` and
  `gosling-providers` libraries.
- `cargo fmt --all -- --check` and `git diff --check` passed.

Native Windows cleanup and packaged Windows and Linux mail-worker behavior require platform
validation. Windows cleanup discards stale legacy records whose original process identity
cannot be established. Such an entry can leave a legacy backend running. [Windows process ID reuse](https://devblogs.microsoft.com/oldnewthing/20110107-00/?p=11803%2F)
