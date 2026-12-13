# Authentication and credential assessment

13 December 2026 · `c7fccc496`

## Baseline task and files

Assess the usability, behavior and deployment of credentials across Settings, prompts and sessions. Added the [assessment](../../cloud/2026-12-13-authentication-assessment.md), linked it from `docs/INDEX.md` and allowed this session record through `.gitignore`. No product behavior changed.

## Evidence

Reviewed the current source against ADR 0002 and the workspace and website guides. The October 2 authentication log still appears in the index but was archived by `1825fc540`. Consulted its historical version at `562527434:docs/logs/session/2026-10-02-scoped-authentication.md`. The current website guide and the Desktop tab name disagree. See A5. The per-use confirmation claim needs qualification or repair under Desktop automatic approval. See A2.

### Focused validation

Used Hermit and local offline dependencies. These are the selections for reproducing the checks. The two failed tests were also repeated. Counts exclude duplicate runs.

```sh
source bin/activate-hermit
export RUSTFLAGS='-C strip=none -C link-arg=-Wl,-no_fixup_chains' RUST_MIN_STACK=8388608
cargo test --locked --offline -j 2 -p gosling --test authentication_scope_test --test acp_secret_cache_invalidation_test
cargo test --locked --offline -p gosling --lib -- provider_secrets:: website_logins:: website_login_inspector:: extension_manager::environment:: workspace::credentials:: workspace::service::tests::authentication oauth::persist:: workspace_snapshot_round_trips_and_is_copied auth_changes_persist_for_future_chats_without_mutating_existing_snapshots provider_switch_rejected_when_it_disagrees_with_pinned_credential_profile rendered_context_contains_no_credential_metadata --test-threads=1
cargo test --locked --offline -p gosling --lib -- tool_dispatch::website_login_tests::
cargo test --locked --offline -j 2 -p gosling-cli --no-default-features --features rustls-tls --test secret_command_test
cd ui/desktop
pnpm run test:run AuthSettingsSection.test.tsx WebsiteLoginsSection.test.tsx CredentialProfileManagerDialog.test.tsx CredentialProfileSelector.test.tsx AuthenticationDialog.test.tsx settings/extensions/utils.test.ts settings/extensions/agent-api.test.ts acp/__tests__/permissionRequests.test.ts AppSettingsSection.test.tsx
```

- Core integrations had 4 passes and 1 failure. `profile_and_disconnection_update_together_and_copy_keeps_the_snapshot` lost the direct profile reference at `authentication_scope_test.rs:119`. Running the scope target serially reproduced it.
- Core library had 48 passes and 1 failure, plus 2 passing dispatch cases. `auth_changes_persist_for_future_chats_without_mutating_existing_snapshots` hit the duplicate workspace name check at `workspace/service.rs:2086`. Reproduced in a four-test subset and the combined serial selection.
- CLI had 3 passes. A separate isolated fixture with a temporary HOME and GOSLING_PATH_ROOT used only dummy hostnames. A process variable still supplied the host after removal from file storage. Desktop had 90 passes in 9 files.
- Document checks cover changed-line whitespace, local links, source ranges and Markdown structure. No Rust files changed.

### Audit coverage

The catalog review was scoped to credentials. Applied the architecture, data flow, state, timing, integrity, invariant, negative space, workflow, defensive security, posture and reliability lenses. Followed up on interface design, drift, internal and external contracts, dependency failure, recovery, operator feedback, model-visible data and opportunities to consolidate. No independent repository-wide verdict is implied.

| Workflow checks | Result |
| --- | --- |
| Misleading success, status, stale and inferred data | A5, A7, A9, A10 |
| UI or CLI disagreement with runtime and unsupported actions | A3, A5, A6, A10, A12 |
| Hidden failure, missing feedback, partial writes and retry | A3, A5, A8–A11 |
| Destructive ambiguity, omitted steps, consent and bulk action | A1, A2, A6, A8. Pending approvals are the relevant bulk action. |
| Diagnosis and recovery | A5–A10, A12 |

Other catalog candidates were excluded as standalone work. Cross-repository contracts, path and state reconciliation, cleanup, orchestration, standalone MCP server review, Node platform reviews, model configuration drift and pipeline mapping extend beyond the selected consumer paths. Profiling, resource and memory lifecycle studies, test economics, handheld design and installed-app playtesting require separate measurements or environments. Repository security campaigns, vulnerability harnesses, incident response, alert triage, threat hunting and detection coverage are outside the product assessment. No separate equation, graph database, Supabase, Flutter, Kotlin or Go work was implicated.

## Baseline risks and follow-up

Prioritize A1–A4 and restore the blocked workspace import test. Verify native keyring recovery on each supported OS and consent end to end with a dummy browser before relying on the UI guarantee. No broad suite, real secrets, production deployment, live sign-in or external provider action was used for this assessment.

## Implementation

13 December 2026 · Follow-up to the assessment above. The user authorized implementation. The
earlier failures and behavior describe the baseline. The following changes are in the working tree.

| Findings | Changes | Boundaries |
| --- | --- | --- |
| A1 | Session transfer preserves a directly selected profile across local copies and handoffs. The import test uses a separate destination store. | Untrusted imports still strip local authentication references. |
| A2, A11 | ACP security prompts require interaction in Desktop, even during bulk approval. Terminal text mode declines them even with `--yes`. The chat key menu controls which website aliases can be listed and used. Inspection and dispatch check the selection. | The agent sees the alias and site origin. A user must still approve each use. A different origin needs a separate saved login. External tools remain responsible for their actual destination. |
| A3, A4 | Desktop sends edited fields through the extension save operation. The editor waits for the result. Sensitive literal HTTP headers saved through this path become extension secrets. The CLI masks header input. | Existing copies and backups remain. An extension rename saves the new entry before removing the old one. A cleanup failure can leave two entries. |
| A5, A10 | Settings → Connections links provider setup, profiles, tools, website logins and mail. Chat authentication distinguishes local sources, running clients, externally managed tools and saved accounts. Read failures have recovery controls. | Local presence is evidence about configuration. A running client may have cached earlier credentials. Adapter-specific overrides and remote identity still require separate evidence. |
| A6, A8 | Users can return to default credentials, explicitly disconnect or select a compatible profile. A provider change can stage a new account and commit it with the model. Profile usage includes saved chats and workspaces. | Replacing shared credentials can require reconnection. Local deletion leaves references needing attention and does not revoke provider access. |
| A7 | Check saved fields is local. Eligible Google profiles can separately verify model listing at the built-in endpoint with a quota notice and an edit-sensitive result. | Other adapters, aliases and custom endpoints get the local check. A model list does not establish generation access. |
| A9, A12 | Config reports its storage and supports a keyring requirement. CLI status reports per-field sources. Password input can come from stdin. | File fallback remains the compatibility default. The keyring policy applies to Config secrets. Existing scripts can still request clear text with `secret get`. |

### Files and contracts

- Rust changes span `crates/gosling/src` authentication, ACP handlers, Config, providers, agent
  transitions, tool dispatch, extension resolution, website logins, session storage and workspace
  services. CLI changes are under `crates/gosling-cli`.
- ACP definitions live in `crates/gosling-sdk-types`. Regenerated the schema and metadata in
  `crates/gosling` and TypeScript bindings under `ui/sdk/src/generated`. Desktop and the
  terminal client share the interaction check from `ui/sdk/src/client-capabilities.ts`.
  Updated `ui/text/src/tui.tsx`, its permission component and targeted tests.
- Desktop changes span `ui/desktop/src/acp`, Settings, the composer, account and extension
  dialogs, model switching, contexts, locale catalogs and their source hashes.
- Updated README, the configuration, environment, website login and workspace guides,
  [ADR 0002](../../adr/0002-session-scoped-credentials.md), the index and the original assessment.

### Deployment and recovery

Use matching backend, SDK and Desktop versions. A legacy client can ignore the new approval
metadata. When rolling back, keep the stores and profile IDs intact, disable automatic approvals
and stop using shared logins until the matching client and backend are restored. Review prior
HTTP configuration and backups manually and rotate any exposed values. The code does not copy
legacy shared values into every extension, reconcile divergent file and keyring versions or
remove unreferenced accounts in bulk.

No prompt interpolation for arbitrary secrets, automatic replay, account reassignment wizard or
provider-wide revocation was added. Use the account controls beside the prompt. A disconnected
chat may need to reconnect before a provider change. Full terminal UI parity, real browser-tool
consent, native keyring recovery, provider-specific OAuth and live deployment remain outside
the focused validation. No production sign-in, data migration or deployment was performed.

### Implementation validation

Used the same Hermit, locked offline dependencies and macOS linker settings as the baseline.
Each count is for one selection, excluding repeated runs.

- Rust had 104 library passes for the authentication, workspace, ACP, extension and website
  paths. The scope and invalidation integrations had 5 passes, the selected handoff case
  passed, the CLI had 5 passes and SDK authentication had 2 passes. The two baseline failures
  now pass. Cargo formatting and the whitespace check passed.
- Regenerated the protocol using `just build-sdk` and compiled the TypeScript SDK. Desktop had
  162 passes in 16 files with one worker. Checked the affected Settings, extension, profile,
  permission, model, chat, hub and context paths. Desktop typechecking, modified-file ESLint
  and locale verification passed. Locale checks included 21 script tests and 15 catalogs.
- The terminal client passed typechecking and 5 tests across `PermissionPrompt.test.tsx` and
  `tui.test.ts`, including small terminal layouts and the noninteractive decision policy.
- Google verification used a simulated response in Desktop and eligibility tests in Rust.
  No live provider or browser test ran. The broad suite and repository-wide Clippy were deferred.
