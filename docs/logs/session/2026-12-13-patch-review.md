# December 13 patch review

## Scope and baseline

Reviewed the December 13 changes on clean main, `ef4c847d3..98d94198c`. The
focus was the path from editing a connection to starting its client, and from
tool and source evidence to model context. The existing focused selections
passed 84 Rust tests and 76 Desktop tests. The three-commit whitespace check
passed. This is a focused review using the catalog data integrity and defect
patch set workflows. The earlier repository-wide audit is separate.

## Findings and repair order

| ID | Priority | Source and failure at the baseline | Regression check |
| --- | --- | --- | --- |
| R1 | P1 | `extension_manager.rs` compares `existing.resolved_config == resolved_config`. An OAuth client with no substitutions can survive a switch from a scoped account to app defaults. | Count initializations at a local MCP endpoint across a change and a repeat. |
| R2 | P1 | Desktop `settings/extensions/utils.ts` removes whitespace but lacks the punctuation mapping in Rust `name_to_key`. Rename cleanup can delete the entry just saved under the same key. | Compare punctuation, whitespace and Unicode cases. |
| R3 | P1 | Desktop `acp/extensions.ts` drops the OAuth registration in both directions even though the form retains it. | Round-trip a registered HTTP configuration through ACP and the form. Check destination changes. |
| R4 | P1 | ACP `on_add_config_extension` supplies `activation_paths: None` and no inline environment or stdio working directory. Replacing an existing entry can lose settings the editor cannot display. | Read back a scoped record after a credential edit and check the destination boundary. |
| R5 | P1 | `config/extensions.rs` recognizes only a subset of runtime header references. Protecting a mixed template as a literal stops substitution. | Resolve protected headers with dummy values. Check storage, rotation and single-pass substitution. |
| R6 | P2 | `context_mgmt/selector.rs` skips steers but treats an injected subdirectory hint as a new prompt. Earlier calls in the same turn can be reduced. | Compare mid-turn hints with a fresh host nudge after an answer. |
| R7 | P2 | Developer `analyze.rs` checks `target.end_byte() == end` against the whole Rust generic function, including type arguments. It misses the named caller. | Check direct, qualified and method calls with explicit types and exclude type arguments. |
| R8 | P2 | The final lint pass flagged `to_hex()[..20]` from `98d94198c` in `protect_http_headers`. The repository denies string slicing. | Check key compatibility and repeat Clippy with warnings denied. |

The runtime client check comes first. R2–R5 share the configuration save
path and depend on consistent owner keys, before the independent context and
syntax changes. Preserve ADR 0002 and 0019, the SDK wire fields, the coding
evidence invariant, single-pass secret substitution and the scoped read path.

## Checkpoints

1. R1 reproduced with one initialization instead of two. Scoped clients now
   have no reusable default snapshot. The loopback HTTP test recorded the
   required two initializations across three starts. All ten selected client
   lifecycle, substitution and registration tests passed. This exercises
   client replacement with an account namespace, without a real OAuth grant.
2. The Desktop baseline returned `my.tool` for `My.Tool` and lost all three
   registration fields. After correcting those paths a separate test showed
   the modal still submitted the registration after changing the endpoint.
   `settings/extensions/utils.ts` now matches Rust's key normalization.
   `acp/extensions.ts` retains the client ID, secret key name and scopes.
   `modal/ExtensionModal.tsx` checks for a fresh value when changing the
   destination of a confidential client. A first version also rejected a
   replacement. The final test covers both attempts in the same dialog.
3. R4 reproduced when the saved entry became active in `/elsewhere`. The
   ACP handler now uses a locked save in `config/extensions.rs` that keeps
   folder restrictions for the same key and verifies them on readback.
   Unchanged destinations retain the hidden working directory and inline
   values. A supplied replacement supersedes its old inline value. A changed
   destination with hidden inline values fails before writes.
4. R5 reproduced with the literal `Bearer ${ TOKEN }` at resolution. The
   same save path marks protected templates separately from literal headers.
   Both `agents/extension.rs` and `agents/extension_manager.rs` now use
   `extension_manager/environment.rs` to resolve the template once. Rotating a
   component changes the result. Dollar signs inside a component or a scoped
   replacement for the whole header survive. Desktop keeps the generated
   field out of the variable editor.
5. R6 reproduced when the original request lost required priority.
   `context_mgmt/mod.rs` and `selector.rs` share the reply boundary check.
   The selector keeps mid-turn steers with their original prompt and recognizes
   a host nudge after an answer. R7 returned only line 6. Using the function
   child of a Rust generic call in `platform_extensions/developer/analyze.rs`
   yields lines 2, 3, 4 and 6. The argument on line 5 remains excluded.
6. R8 surfaced during the review of R5. Focused Clippy exited 101 on
   `clippy::string_slice`. Formatting the hex digest to 20 characters kept
   all four sample keys identical. A regression assertion pins the existing
   Authorization key. Hex digits are ASCII, so this was a lint failure
   without a demonstrated runtime panic.

## Boundaries and follow-up review

The five P1 connection issues span Desktop, ACP, extension settings, the
secret store and the live MCP client. R1, R4 and R5 cross runtime or storage
boundaries. R2 and R3 are confined to Desktop conversion and validation.
The two P2 evidence issues are local to turn selection and syntax matching.
The remaining P2 finding is a single header key formatting change.
Regression tests live alongside each change, including the new
`ui/desktop/src/acp/__tests__/extensions.test.ts`. The ignore exception
tracks this session log.

| Integrity checks | Evidence and disposition |
| --- | --- |
| DAT-001, 010, 013 | R1 and R4 cover scope and stale client state. R5 covers secret substitution. Repeating the same app default reuses the client. |
| DAT-002, 003, 006 | R2 keeps equivalent names on the same owner key. No cleanup is needed for those renames. Separate keys still use the existing add and remove requests. |
| DAT-004, 005, 009 | R3–R5 preserve registered fields, hidden settings and header semantics during edits. The ACP list response continues to omit inline values. |
| DAT-007, 008 | Existing rollback and sibling preservation tests passed. No data migration was applied. The review did not simulate a process crash between writes. |
| DAT-011, 012, 015 | R6 and R7 repair classification. The output remains a syntax candidate. The review found no change to the authority of a source match or tool observation. |
| DAT-014 | Scoped overrides, imported sessions, profile copies and handoff history were checked separately. No cross-session reuse was observed in those controls. |

## Validation

Used Hermit, temporary data roots, disabled keyring access, fixture values
and a loopback server. Cargo used locked offline builds, two build jobs and
one test thread. Shared Cargo output serialized the Rust builds. Desktop
Vitest used one worker.

- The final focused `cargo test -p gosling --lib` selection passed 233 tests.
  It covers extension configuration, ACP conversion, environment substitution,
  client reuse, context classification and reduction, summarization, workspace
  access, session history and developer tools.
- Desktop passed 162 tests in 15 files across two selections, including
  the edited form, ACP adapters, authentication, permissions, models and
  settings. Type checking, edited-file ESLint and Prettier passed.
- Terminal type checking and the five tests in `PermissionPrompt.test.tsx`
  and `tui.test.ts` passed. Cargo formatting passed for the workspace.
- The CLI passed five tests in `secret_command_test` and one in
  `session_history_mcp_test`. Both authentication tests in
  `gosling-sdk-types` passed.
- Thirty core integration checks passed across authentication scope (4),
  context manager (4), handoff (17), history (3), memory reduction (1)
  and ACP (1). The expanded `acp_custom_requests_test::test_custom_get_extensions`
  used the server's list response to save a replacement credential. It
  verified the replacement, folder restrictions, working directory and
  hidden inline value on disk, then disabled and removed the entry.
- `cargo clippy --locked --offline -j 2 -p gosling --lib -- -D warnings`
  passed after R8. Both the three commits and working changes passed
  `git diff --check`. The new log and Desktop test passed separate whitespace
  checks.

## Limits

This review covers the three most recent commits and the workflows above.
It excludes the full workspace suite, other operating systems, browser sign-in,
native keyring access and real providers. It does not recover previously
lost settings. A template already saved as a literal needs to be re-entered
so the writer can distinguish it from a literal secret. A rename to a
different key remains a separate creation and deletion. Preservation of
hidden settings applies to edits under the existing key.

Final status is `completed_with_partial_verification`. All eight findings
were patched. The 438 focused tests passed, counting repeat runs once.
