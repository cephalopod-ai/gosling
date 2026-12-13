# Which account will Gosling use?

Authentication and credential assessment · 13 December 2026 · source revision `c7fccc496`

> This report describes the baseline before implementation. Line references and test failures
> refer to that revision. See the [implementation record](../logs/session/2026-12-13-authentication-assessment.md#implementation)
> for the changes, current validation and remaining limits.

## Decision

**Give people one place to manage connections and show the effective account beside the prompt.** Keep provider accounts, tool credentials, website passwords and externally managed identities separate underneath. Have the backend explain the same decision it makes when it runs the action. Fix account continuity, consent and extension saves before expanding credential use in prompts.

The core usability problem is that **saving a value, selecting an account, starting a connection and proving it works are four different events**. Today the user has to infer which happened from the screen they used. A saved key might lose to the launch environment. An extension can say “Scoped account” after startup failed. An existing chat intentionally keeps its workspace snapshot, yet a copy of a chat can lose its explicit profile. Each outcome calls for a different remedy. Entering another key is often the wrong one.

| Priority | Decision for the next release | Evidence and consequence |
| --- | --- | --- |
| First | Preserve explicit account choices through trusted copies and handoffs | A1 reproduced twice. Without the profile reference a child can become eligible for app defaults. |
| First | Require a human decision for each website password use | A2. Desktop can supply “Allow once” automatically. The normal server approval check alone cannot guarantee a human saw it. |
| First | Give extension secrets a single owner and save them with the extension | A3–A4. Desktop can update shared state while the intended extension keeps using another value. Literal HTTP headers follow a different storage path. |
| Next | Make the active source, scope, availability and recovery action visible everywhere | A5–A10. This removes dead ends in switching, testing, rotating, deleting and reconnecting. |
| Then | Offer safe account selection in prompts and equivalent diagnostics for automation | A11–A12. Let a user authorize a specific use without giving a model a general way to read secrets. |

This is a product and engineering assessment of the current implementation. No runtime fixes are included. Evidence includes focused local tests, UI and backend source, the [accepted design](../adr/0002-session-scoped-credentials.md), [workspace guide](../../documentation/docs/guides/workspaces.md), [website guide](../../documentation/docs/guides/website-logins.md) and deployment references below. No live account, password, billing event or external tool dispatch was needed. A failure to retain a reference is proven. Actual use of the wrong remote account has **not** been observed.

## What works today and where to look

| User goal | Current route | What the choice actually controls |
| --- | --- | --- |
| Set up the model used by default | Desktop **Models → Configure providers**. Review stored items under **Settings → Auth → Provider Credentials** | General provider setup and some provider-specific sign-ins. An environment value or provider-managed token cache may be relevant even when the list is empty. |
| Use a second provider account | Create a named credential profile in the profile manager. Select it for a workspace, at workspace chat creation, or through a compatible chat’s authentication control | A profile selects provider-specific fields. It does not grant tools or websites access to that account. A profile reference can survive changes to the values behind it. |
| Change an existing conversation | Open the chat’s profile/authentication control. Check the provider and extension separately | The target is this chat. A workspace edit affects future chats. Disconnect retains saved data. Check the selection again after copying a chat, especially outside a workspace. |
| Connect a tool | Configure the extension under **Extensions**. Inspect its declared fields or sign-in option in workspace or chat authentication | A local process can require named environment fields. A remote HTTP server can use OAuth or headers. Some providers run their own tools. A saved binding does not establish that a server is online. |
| Use a saved website password | **Settings → Auth → Website Logins**. Name the saved login in the request and use a trusted browser tool that declares its destination | Only this special workflow uses `{{login:Work GitHub}}`. The password is substituted at approved dispatch. Leave Desktop Auto approve tool requests off when relying on interactive review. A current-page-only fill cannot satisfy the destination check. |
| Save a named value or server login | **Add credential** stores a named item. CLI `gosling secret` manages groups of login, password, host and port fields | Neither route establishes a general prompt variable, shell export or proof of connection. Avoid pasting secrets into a prompt or sharing `secret get` output. |
| Set up email or an external runtime | Follow the specific service setup, including [dedicated email](../../documentation/docs/guides/dedicated-email.md) | A mailbox, a sender’s signing key, an external tool runtime and a model identity are separate authorities. A provider switch should make no claim about switching these identities. |

### Why two screens can disagree

The table describes observed lookup paths. It is unsafe to give one global precedence rule for every adapter. “Environment” below means the process doing the lookup. A terminal, a launched Desktop backend and a service can receive different environments.

| Consumer or boundary | Resolution and persistence | What should be visible to the user |
| --- | --- | --- |
| Provider with a pinned profile | Explicit disconnect blocks use. For keys claimed by the task-local scope, inline overrides or mapped stored values win. Missing scoped mappings fail. A provider mismatch is rejected. | Provider, named profile, target chat, missing field or mismatch. No automatic fallback when a pin fails. |
| Unscoped provider reading Config | Uppercase process variable before the stored value. In the multi-key helper, an environment primary selects environment-only companions. Otherwise individual lookups can still consult the environment. Provider-specific caches can follow their own rules. | Source for each field, conflicts, absent companions and which process must be restarted. |
| Extension using named fields | Scoped fields replace inherited fields. Other fields may still inherit. For inherited lookup, inline values win. For ordinary declared names, environment can precede extension storage, then shared lookup, then a declared external keychain source where supported. Protected Gosling names skip general environment/shared lookup. | For every field show which account supplied it, including mixed sources, and which extension receives it. |
| HTTP extension or OAuth | Static headers travel in extension configuration. OAuth state can be scoped by account and server URI. Saving a new scoped account gives it a new identity. Disconnect retains it. | Distinguish an HTTP header, client registration secret, OAuth grant, and running connection. |
| Website login | Ordinary configuration holds name, URL and username. The secret store holds the password. A tool can list metadata. At dispatch the inspector checks the declared destination and the host handles substitution and redaction. | Who can see metadata, which browser tool is eligible and what origin is about to receive the password. |
| Session, workspace and import | A workspace seeds a new chat. A live chat owns its choices. A trusted local continuation can retain references. Portable imports strip host-specific authority on the reviewed paths. | State whether an edit affects this chat, future chats, every reference to a shared account, or this action only. |

Source key for evidence below — `core/` means `crates/gosling/src/`, `desktop/` means `ui/desktop/src/`, `ui/` means `ui/desktop/src/components/`, `cli/` means `crates/gosling-cli/src/`. Other paths start at the repository root. Line ranges refer to the revision above.

Lookup evidence — `core/config/base.rs:1209-1285`, `core/workspace/credentials.rs:302-349`, `core/agents/extension_manager/environment.rs:164-342`, `core/authentication.rs:23-90`, `core/oauth/persist.rs:46-89`, `core/mail/workflow.rs:129-146`. The [October amendment](../adr/0002-session-scoped-credentials.md#2026-10-02-amendment-explicit-authentication-bindings) explains the intent behind retention, explicit disconnection and workspace snapshots.

On resume, the provider loader treats missing providers or creation errors differently depending on the saved state. Pinned profiles, bounded clients and sessions with extension authentication entries have explicit failure guards. Other eligible sessions can try a different configured provider (`core/agents/agent/provider_transitions.rs:605-686`). A resumed chat should announce any change of provider and account before the next paid request. This also explains why preserving the original pin matters.

## Findings and repair criteria

Severity indicates potential user impact. Confidence concerns the described mechanism. A source trace does not imply a live incident. Each check below is a proposed regression test unless identified as executed.

### A1 · A copied conversation can lose its account

**High · High confidence · Reproduced · Session continuity**

A profile can be attached directly to a chat. The copy path transfers extension data but only writes the profile as part of a complete workspace snapshot. With a profile and no workspace, the test expected `Some("fixture-profile")` and got `None` twice. A workspace-backed copy passed its separate control. Handoff has a similar conditional in source. A missing profile ID removes the mismatch guard for an otherwise connected chat. This differs from a present ID that no longer resolves, which fails visibly.

The original survives. The copied chat can silently lose isolation before its first turn. Reselecting the account cannot undo actions already taken. **Repair** the trusted transfer so the provider reference and disconnect policy travel together independently of workspace metadata. Validate before activating a child. Preserve stripping on untrusted import. Test copy, fork, handoff, restart and import with and without a workspace, a deleted profile and a disconnected parent. Verify the resolved provider before any network request. Also see A6 and A8.

Evidence — `crates/gosling/tests/authentication_scope_test.rs:82-126`, `core/session/session_manager/session_transfer.rs:278-313` and `core/session/session_manager/session_transfer.rs:420-446`, `core/session/session_manager.rs:1426-1462`, `core/acp/server/fork_session.rs:20-53`, `core/agents/agent/provider_transitions.rs:988-1016`.

### A2 · Desktop can answer the password approval request itself

**High · High confidence in the control flow · Source and component tests · Consent**

The guide promises confirmation for every use, including Auto mode. The website inspector requests approval for an eligible use. The Agent Client Protocol (ACP) server omits the generic persistent allow choice for security prompts but still supplies **Allow once**. Desktop’s separate **Auto approve tool requests** preference defaults off. When enabled, the Desktop handler chooses that option without showing the request. Turning the preference on also processes pending requests. Neither reviewed path checks whether a human decision is mandatory. The tests cover generic automatic decisions. A complete website dispatch remains untested.

This matters each time an eligible tool would receive a password. Destination checks and output redaction still apply. They cannot substitute for consent or retract a dispatched password. **Repair** by carrying a typed, mandatory-interaction requirement across clients. Exclude these requests from automatic decisions and pending bulk approval. Refuse the use when a client cannot present consent. Show the account, tool, origin and one-use limit. Test both preference states, toggling while pending, Auto mode, cancellation and a noninteractive client with a fake tool. Expect zero dispatches before a deliberate decision. Also see A11.

Evidence — `README.md:69-74`, `core/permission/website_login_inspector.rs:38-88`, `core/acp/server/tool_events.rs:399-446` and `core/acp/server/tool_events.rs:476-485`, `desktop/acp/acpConnection.ts:53`, `desktop/acp/permissionRequests.ts:32-68` and `desktop/acp/permissionRequests.ts:116-135`, `ui/settings/app/AppSettingsSection.tsx:320-326`, `desktop/utils/settings.ts:153`, `desktop/acp/__tests__/permissionRequests.test.ts:95-129`.

### A3 · The extension editor and the runtime can disagree about who owns a key

**High · High confidence · Source and lookup tests · Data integrity**

The Desktop modal writes edited variables in parallel via generic secret config updates using the bare key. It then submits names with an empty stdio environment payload. ACP has a separate path for extension-owned values supplied with the server. Consequently, two extensions declaring the same ordinary name can share the last global write. An existing extension-specific value or process variable can make a replacement appear ineffective. A protected provider name can be written through general config yet still be unavailable to the extension by name.

A failed field does not roll back earlier writes. The modal logs failures, does not await the parent save and closes after invoking it. A rename can remove the old extension before the new one succeeds. Blind retry can alter other consumers again. A previous shared value may require manual restoration.

**Repair** by routing Desktop and CLI through one backend operation that owns configuration and secret updates, validates names and destination before writing, preserves unchanged fields and returns the actual outcome. Reuse the existing extension-specific storage and rollback logic. Stage a rename before retirement of the old entry. Require explicit opt-in for shared values. Test equal names on two extensions, a provider-owned name, inherited overrides, failure on the second field, failed parent save and failed rename. Inspect both stored ownership and the value received by a dummy process. See A4, A5 and A9.

Evidence — `ui/settings/extensions/modal/ExtensionModal.tsx:244-253` and `ui/settings/extensions/modal/ExtensionModal.tsx:336-372`, `ui/settings/extensions/ExtensionsSection.tsx:118-162`, `desktop/acp/config.ts:20-27`, `core/acp/server/config.rs:123-166`, `desktop/acp/extensions.ts:118-134`, `core/acp/server/extensions.rs:146-161` and `core/acp/server/extensions.rs:372-403`, `core/config/extensions.rs:245-295`.

### A4 · A literal HTTP credential can become ordinary configuration

**High when populated with a secret · High confidence · Source · Storage**

The HTTP form puts header values directly into the extension configuration. ACP sends and reconstructs the headers as strings. Entering a literal token there differs materially from entering an environment secret. An Authorization header also removes the scoped OAuth sign-in offer. This could leave sensitive input in configuration and its copies even after the user edits the form. No populated user files were inspected.

**Repair** by defaulting sensitive headers to secret references, separating public headers and resolving approved references only at transport creation. Offer a review-and-move action for existing literals without displaying values. Verify the new store before removing an old value. Explain when rotation is appropriate because old copies may exist. Test create, edit, reload, diagnostic display and export with a synthetic marker, including a public header and an existing reference. See A3 and A10.

Evidence — `ui/settings/extensions/utils.ts:153-193`, `desktop/acp/extensions.ts:118-134`, `core/acp/server/extensions.rs:279-300` and `core/acp/server/extensions.rs:372-406`, `core/acp/server/authentication.rs:116-145`.

### A5 · Settings lists saved items but cannot explain the next request

**High · High confidence · Source and lookup tests · Discoverability and resolution**

The tab is called **Auth**. The README, website manual and tool guidance direct people to **Credentials**. The provider list invites adding a credential using a `.env` analogy, then directs provider setup elsewhere. The custom handler rejects recognized provider keys. The list combines recognized stored keys, indexed custom names and selected caches. It cannot account for every environment-only value, chat binding or profile. A read failure produces a toast and an empty list. An empty list cannot establish absence.

One plausible sequence is to replace a saved provider key, restart from the same environment and keep using the old environment value. Deleting the saved item may leave authentication working. Conversely, an environment primary may cause a stored companion to be ignored. Retrying setup compounds confusion. A custom overwrite also writes the value and the name index separately. A failed index update can leave an item absent from the list.

**Repair** by separating inventory from **In use here**, linking provider setup in place, showing conflicts before edits, preserving a visible read error and offering Retry. Confirm replacements with their dependents. Reconcile index and store on failure. Test environment-only, stored-only, mixed companion, collision, denied read and interrupted index update. See A3, A9 and A12.

Evidence — `ui/settings/SettingsView.tsx:59-61` and `ui/settings/SettingsView.tsx:271-278`, `ui/settings/auth/AuthSettingsSection.tsx:105-149` and `ui/settings/auth/AuthSettingsSection.tsx:183-201`, `core/providers/provider_secrets.rs:422-492`, `core/config/base.rs:1209-1285`, `core/agents/platform_extensions/website_logins.rs:47-65`.

### A6 · Setting up a chat is easier than changing it back

**High for a blocked chat · High confidence in the reviewed paths · Source and transition test · Workflow**

The workspace new-chat picker accepts configured profiles by name. An explicit override can change the provider, drop an incompatible default model and override a disconnected workspace default. The active dialog instead filters to configured profiles matching the current provider. It offers Connect and Disconnect. Sending no profile disconnects. There is no equivalent **Use app default** action there.

For a pinned chat, the account handler directs a different provider choice to a separate switch. That switch rejects a mismatched pin, and disconnection itself blocks provider transitions. This creates a circular instruction on these paths. A user who previously relied on app defaults can need a compatible profile just to recover from disconnect. A fresh chat is a workaround with a continuity cost.

**Repair** by expressing inherit, pin and disconnect as distinct operations. Offer a single provider, model and account change with a compatibility preview. Show provider names at selection. Preserve the old live configuration if preparation fails. Test app default → disconnect → restore default, pinned A → provider B, incompatible model, failed staging and resume. A deliberate choice of default must be distinguishable from a lost pin. See A1 and A8.

Evidence — `ui/Hub.tsx:653-681`, `core/workspace/service.rs:605-655`, `ui/bottom_menu/CredentialProfileSelector.tsx:97-219`, `ui/workspaces/AuthenticationDialog.tsx:107-190`, `core/acp/server/authentication.rs:165-218`, `core/agents/agent/provider_transitions.rs:131` and `core/agents/agent/provider_transitions.rs:988-1035`.

### A7 · Test cannot test a provider profile

**Medium · High confidence · Source · Verification**

The manager offers **Test**. The ACP handler reads local status and always returns `supported: false`. The dialog acknowledges this after the click. There is no remote verification in this operation. Retrying it cannot distinguish an expired key, denied access, offline service or valid credential.

**Repair** by calling the current operation **Check saved fields**. Offer a separate, deliberate **Verify access** only for adapters with an appropriate check. Disclose any network or billing implications before running it. Record the time, destination, capability checked and credential revision. Invalidate the result after a change. Test unsupported, unavailable, denied, successful and stale results. See A5 and A10.

Evidence — `ui/workspaces/CredentialProfileManagerDialog.tsx:119-133` and `ui/workspaces/CredentialProfileManagerDialog.tsx:325-327`, `core/acp/server/workspace_handlers.rs:270-287`.

### A8 · Shared profile changes do not show every affected conversation

**High · High confidence · Source · Account lifecycle**

Profile usage and deletion confirmation enumerate workspaces. A direct session pin can exist without a workspace reference. Updating an existing profile keeps its ID. A snapshot therefore fixes the selected profile, while a later resolution can pick up new secret material. A deletion can break a chat on resume even when no workspace is listed. An already running provider may have a different refresh lifetime. Scoped extension edits, in contrast, allocate a fresh account reference.

**Repair** by reporting active and resumable chat dependencies alongside workspaces, including unknown counts when enumeration fails. Separate **Rotate for all uses**, **Save as another account**, **Disconnect here**, **Remove local copy** and **Revoke remotely** where supported. Preview effects before confirming. Block stale writes, offer reassignment and keep missing references visibly blocked. Test a chat-only reference, two workspaces, an active and a dormant session, deletion during resume and an interrupted cleanup. A deleted value may require re-entry. Remote revocation requires separate evidence. See A1 and A10.

Evidence — `ui/workspaces/CredentialProfileManagerDialog.tsx:191-210`, `core/acp/server/workspace_handlers.rs:251-268`, `core/workspace/credentials.rs:45-59`, `core/workspace/credentials.rs:136-216` and `core/workspace/credentials.rs:255-300`, `core/acp/server/authentication.rs:306-361`.

### A9 · “Secret store” hides a deployment decision

**High on managed hosts · High confidence in code, deployment-dependent · Source · Storage and recovery**

The binary feature set, configuration and environment determine keyring versus file storage. The environment test checks presence, so even `GOSLING_DISABLE_KEYRING=false` selects file storage. A build without the keyring feature uses a file. Certain keyring errors can also fall back to a file during a write. The write may succeed with a warning. If an older keyring entry becomes readable later, the user needs to know which copy is authoritative. Actual divergence across a restart remains unverified.

**Repair** by exposing actual backend, policy, last fallback and recovery state. Preserve existing flag semantics until an explicit compatibility migration. Offer a managed mode that stops instead of falling back. For allowed fallback, require visible consent or preconfigured policy, track the authoritative revision and verify reconciliation before retiring either copy. Test disabled, literal false, unsupported build, locked keyring, restart with two versions, denied file write and recovery. Never resolve conflict by silently overwriting the newer value. See A5 and A12.

Evidence — `core/config/base.rs:346-359`, `core/config/base.rs:556-574`, `core/config/base.rs:680-690`, `core/config/base.rs:975-995`, `core/config/base.rs:1290-1307` and `core/config/base.rs:1507-1525`.

### A10 · A tool can be saved, offline and still labeled “Scoped account”

**Medium to high · High confidence · Source · Partial success and retry**

The backend correctly reports when it persists authentication but fails to start the extension. The dialog rereads saved state after an error. When reopened, its label derives from the namespace or disconnect flag. It has no equivalent durable live status. The sign-in offer is inferred from HTTP configuration without a socket or Authorization header. Server support remains unverified. The backend can also reject session changes for an externally managed provider after the dialog offered them.

There is a separate input-loss problem. **Reconnect** sends no typed fields. Any successful action clears all rows’ draft values, including entries for another extension. Re-entering and saving can create a fresh namespace again. Static values may be staged before OAuth or binding persistence succeeds. The design acknowledges retained unreferenced accounts. A field omitted during replacement can be copied from the previous account. The dialog lacks a clear remove-field or restore-inheritance operation.

**Repair** by surfacing capabilities, saved binding and live state separately. Disable unsupported actions with a route to the owning app. Preserve other drafts in memory during the open dialog, block or clarify Reconnect when edited and discard sensitive drafts on close. Retry startup against the saved revision without saving again. Track incomplete writes for cleanup after checking all references. Test two dirty rows, a cancelled OAuth flow, a failed launch, a reopen, external runtime ownership and successful retry with the original revision. See A3 and A8.

Evidence — `ui/workspaces/AuthenticationDialog.tsx:71-103` and `ui/workspaces/AuthenticationDialog.tsx:194-288`, `core/acp/server/authentication.rs:109-154`, `core/acp/server/authentication.rs:249-271` and `core/acp/server/authentication.rs:306-449`, `docs/adr/0002-session-scoped-credentials.md:59-73`.

### A11 · A website login is discoverable more broadly than it is usable

**Medium to high · High confidence · Source and dispatch tests · Prompt privacy**

When the listing tool is available, it reads the saved collection without a chat or workspace filter and returns names, full URLs, usernames, placeholders and password presence. A URL can contain information beyond an origin. Save validation accepts HTTP or HTTPS with a host and preserves the entered URL, including possible embedded user information, query or fragment. Those fields can be sensitive even if the password itself remains protected. Deleting metadata before deleting the password can also leave an invisible stored item after a partial failure.

Actual password use is narrower. The supported call must declare the matching origin. A browser tool that can only fill the current page cannot do this. Code, file-writing and uninspected nested calls are constrained. The user can finish setup before discovering the tool incompatibility. The external tool remains responsible for its real destination and redirects.

**Repair** by offering only explicitly shared logins to a chat, returning a minimal alias and normalized origin, rejecting embedded credentials and excluding URL extras from model-visible metadata. Default to HTTPS with a narrow, visible local-development exception. Check tool compatibility before offering **Use login**. Keep a retryable deletion record until both stores agree. Test two chat allowlists, sensitive URL components, missing URL, changed origin, interrupted deletion and redaction of results and progress. See A2.

Evidence — `core/agents/platform_extensions/website_logins.rs:47-90`, `core/website_logins.rs:144-159`, `core/website_logins.rs:179-190` and `core/website_logins.rs:307-343`, `core/agents/agent/tool_dispatch.rs:440-464` and `core/agents/agent/tool_dispatch.rs:525-550`.

### A12 · CLI list, get and remove answer different questions

**Medium · High confidence · Reproduced with a dummy host · CLI and automation**

`secret set` accepts grouped fields, including a password option on the command line. List infers groups by stored suffixes and excludes extension-owned keys. Get uses environment-aware resolution and prints values in clear text. Remove deletes stored fields. The Desktop custom-name index is a different inventory. A group appearing in one list does not guarantee a matching row in the other.

In an isolated temporary root, I saved the host `stored.invalid`. Get returned it. With `FIXTURE_HOST` set to `environment.invalid`, get returned the environment host. After successful removal, list reported no stored server credentials **and get still returned the environment host**. The file-backed test binary also wrote `secrets.yaml` with the disable flag set to the string `false`. The binary’s feature selection independently permits file storage, so the flag interpretation in A9 rests on source inspection.

**Repair** by giving CLI and Desktop the same value-free status view, distinguishing stored from effective and reporting remaining overrides after removal. Prefer masked interactive input or a dedicated input stream for automation. Keep clear-text retrieval deliberate, with a compatibility plan for scripts. Test exit codes, redacted output, environment-only entries, mixed fields and deletion when another source wins. See A5 and A9.

Evidence — `cli/cli.rs:808-827`, `cli/commands/secret.rs:6-142`, `core/config/base.rs:1209-1249`, `README.md:198`. Terminal onboarding masks provider inputs with an explicit reveal control at `ui/text/src/onboarding.tsx:410-417`. The reviewed developer shell path removes selected exported AWS variables at `core/agents/platform_extensions/developer/shell.rs:618-620`. Other inherited variables need their own checks.

## Deployment comparison

These are comparison points and proposed policies. They do not establish an OAuth protocol violation, a production exposure or compliance with a standard.

| Deployment | Reference practice | Recommended Gosling behavior |
| --- | --- | --- |
| Desktop, one or several accounts | [GitHub CLI authentication status](https://cli.github.com/manual/gh_auth_status) distinguishes the active account and checks known accounts by host. [AWS CLI configure list](https://docs.aws.amazon.com/cli/latest/reference/configure/list.html) identifies source type and location. | Combine active account, provider, source and verification in one readout. Prefer the OS store. Explain environment overrides and keyring degradation without exposing values. |
| Desktop or remote OAuth sign-in | [RFC 8252](https://www.rfc-editor.org/rfc/rfc8252.html) describes external-browser authorization for native apps. [RFC 9700](https://www.rfc-editor.org/rfc/rfc9700.html) describes current OAuth protections including PKCE and redirect handling. | Review each adapter against its actual client type. For native public clients use the system browser, authorization code with PKCE and validated callbacks. Show pending, cancelled, expired and granted states. Offer device authorization only where supported. Keep provider caches owned by their adapters. |
| Local tools and remote MCP servers | The [MCP authorization specification](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization) separates transport-level HTTP authorization from stdio environment delivery. | Identify transport first. Pass a local tool only its approved fields. For HTTP, prefer supported OAuth discovery, bind grants to the intended resource and account, and handle static headers through secret references. Check the final destination after substitution. |
| CI, scheduled jobs and containers | [Docker Compose secrets](https://docs.docker.com/compose/how-tos/use-secrets/) supports service-specific file delivery. [OWASP’s secrets management guidance](https://cheatsheetseries.owasp.org/cheatsheets/Secrets_Management_Cheat_Sheet.html) covers least privilege, lifecycle, automation and auditing. | Prefer a short-lived workload identity or a single authorized secret source per job. Support mounted secret references explicitly before documenting them as available. If using environment injection today, limit it to the required process. Fail before work when required identity is unavailable. No interactive fallback for an unattended job. |
| Managed or shared machine | The same [OWASP lifecycle guidance](https://cheatsheetseries.owasp.org/cheatsheets/Secrets_Management_Cheat_Sheet.html) applies to access, rotation, revocation and recovery. | Isolate OS users, service identities and config roots. Treat a workspace as a routing preference within its host trust boundary. Make provisioning policy visible, forbid unapproved fallback, and record value-free changes and outcomes. |

A scoped provider mapping, protected extension names, endpoint checks, per-account OAuth storage, output redaction and explicit disconnect are worth preserving. The [original ADR](../adr/0002-session-scoped-credentials.md) already explains why writing the selected account into global provider keys creates cross-chat races. A single shared password dictionary would recreate that problem. A UI rename alone would leave A1–A4 unresolved.

## Recommended product design

### One Connections page and a small account control beside the prompt

Use **Settings → Connections** as the canonical route. Keep search aliases for Auth, Credentials, API keys, environment variables, passwords and profiles. Keep setup links in Models, Extensions and Email, opening the same editor with the relevant service selected. Retain managed-service ownership and platform-specific storage.

1. **Add connection** starts with “What do you want to use?” Offer model provider, tool or server, website, email and advanced named value. Ask for service and method before requesting a secret. Explain who receives the value. Put environment names and store details under Advanced.
2. **Choose where it applies** defaults to the target the user opened. Show “Only this chat”, “New chats in Research” or “App default”. Show “This action only” only for a supported one-use grant. Show other affected references before changing a shared credential.
3. **Review the result** shows source and scope even if verification is unavailable. Separate saved, selected, running and verified. Display a reason and one appropriate next action for a missing, expired, overridden, offline, incompatible or policy-managed connection.
4. **Use in chat** displays provider and account before Send and again on resume or fork. Open the same panel to see applicable tools and approved website aliases. When an account is missing, let the user repair it in place while retaining the unsent prompt.

This example uses fictitious data.

```text
This chat · Research
Model        Acme AI · Work       Pinned here · Verified 10 min ago
Files tool   Local account        Saved · Offline             Retry connection
Issues tool  Work OAuth           Sign-in expired            Sign in again
Website      No login shared      Choose for one action      Choose login

Why Work?    Selected when this chat started from Research.
             Changes to the workspace apply to new chats.
             A saved app key exists but is unused here.
```

Useful messages should name the affected target and the safe way out.

| Situation | Suggested copy |
| --- | --- |
| Environment wins | “This process uses an environment variable. Editing the saved key won’t change this connection. View source.” |
| Incompatible account | “Work uses a different provider. Review the provider and model change before switching this chat.” |
| Saved but offline | “Your credentials were saved. The server didn’t start. Retry connection without re-entering them.” |
| Website tool incompatible | “This tool can’t confirm the destination. Choose a compatible browser tool or sign in manually.” |
| Delete a shared profile | “Work is used by 2 workspaces and 5 saved chats. Reassign them before removing this local copy.” |
| Inventory unavailable | “Gosling couldn’t read the keyring. Your accounts may still be saved. Unlock and retry.” |

### Prompt behavior

For “Use my Work account for this chat”, resolve **which service** if ambiguous, then open a host-controlled selection showing the current and proposed choices. For “Use my saved login for this site”, show only eligible aliases, the actual tool and normalized destination. Require direct approval for that call. If a credential is missing, pause the action and offer secure input outside the transcript. Resume only when the target, pending action and account still match.

For “Use my API key in this command”, offer a configured adapter or an explicitly reviewed tool binding. Do not introduce universal placeholder expansion into prompts, shell strings, code, files or model-visible tool arguments. A secret reference must carry authorization for a particular consumer. A name guessed by a model confers no permission. Never automatically replay an action whose previous result is uncertain.

### Implementation and migration

- **Share one read model.** Have the runtime resolve the effective binding once and return a sanitized explanation to Desktop, CLI and terminal clients. Include consumer, target, selected account ID and safe label, inherited source, overridden source kinds, policy owner, editable capabilities, storage class, connection state, check time and remedy. Return no values, raw headers, sensitive URLs or full environment. Avoid loading every secret on every render. Invalidate on account revision, target change, reconnect or process restart.
- **Share the decision, retain separate adapters.** Distinguish inherit, explicit selection and disconnect. Record what a chat inherited at creation. Resolve declared fields with the same code used for dispatch. Check for changes between preview and execution. A missing explicit binding must stop the affected action. An external runtime should report that it owns authentication.
- **Make writes recoverable.** Validate scope and destination, stage new material, commit the reference with a revision check, then activate. Report each outcome separately. Preserve the prior usable binding on pre-commit failure. On startup failure after commit, show saved/offline and retry activation only. Record incomplete cleanup without values. Protect shared references from premature deletion.
- **Migrate in place.** Start with a read-only inventory of existing references, owners, collisions and unclaimed entries. Preserve IDs, keychain service names, OAuth caches, legacy CLI scripts and current precedence. Preview ambiguous shared names and ask owners to assign them. Never duplicate a shared secret into every declaring tool. Verify reads before retiring a legacy entry. Roll back reference changes without exporting secret material. Retain old records until active and resumable references are reconciled. Avoid unattended garbage collection in the first release.

### Delivery order and acceptance

| Stage | Work and principal cost | Exit condition |
| --- | --- | --- |
| 1. Protect the next action | A1–A4. Session transfer is local. Consent spans clients. Extension storage spans Desktop, ACP, configuration and migration. | No trusted continuation drops a pin. No password reaches a fake tool without explicit approval. A failed extension save leaves unrelated keys and the prior install intact. |
| 2. Tell users what will happen | A5–A10 and A12. Backend resolution, capability reporting, profile references, status refresh and common controls. | Two clients inspecting the same target agree on the winning source. Every unavailable action explains why. Restore default, retry without saving, and dependency-aware rotation work across restart. |
| 3. Narrow sharing and improve setup | A11, prompt selection, managed policy, deployment documentation and migration. | Only approved aliases are discoverable. Unsupported tools give a recovery path before password entry. An unattended job fails safely. No raw fixture secret appears in transcripts, logs, exports or ordinary config. |

Test the design with first-time and returning users on four tasks — connect a provider, explain why a replacement is unused, change only one chat and recover an offline tool. Record task completion without help, incorrect predictions of the active account, unnecessary key re-entry and successful recovery after restart. Establish a baseline before claiming improvement. Treat any unintended account change or automatic password dispatch as a release blocker.

## Evidence and limits

**147 passed, 2 failed** across unique focused automated cases. Reruns are counted once. A separate temporary-root CLI check reproduced A12. [Session record and test selections](../logs/session/2026-12-13-authentication-assessment.md).

| Area | Passed | Failed | What the result establishes |
| --- | ---: | ---: | --- |
| Core authentication scope and ACP cache integration | 4 | 1 | Disconnect survives reload, malformed state is refused, untrusted session import strips references, cache invalidation works in the fixture. A1 fails. |
| Core lookup, profiles, website use, workspace, transition and dispatch checks | 50 | 1 | Source precedence controls, redaction, nested dispatch refusal, a complete workspace copy and provider mismatch controls passed. Workspace re-import stopped early. |
| CLI server secret integration | 3 | 0 | Stored groups, extension exclusion, reported storage and removal with a temporary file store. |
| Desktop settings, permissions, profile and extension components | 90 | 0 | Nine targeted test files. Component and mocked API success cannot establish backend storage, actual remote access or human consent end to end. |

**Second failure.** `core/workspace/service.rs:2086` re-imports the export into the same store with the same name. Import delegates to create and the existing uniqueness rule rejects it (`core/workspace/service.rs:486-508` and `core/workspace/service.rs:1223-1234`). This repeated in isolation from the broader selection and in a serial run. The assertions about earlier snapshots and export execute first. The import assertions never run. Use a fresh destination fixture for the authentication test and separately verify the user-facing name-conflict recovery. This test does not establish leaked credentials.

### Coverage and open questions

| Review area | Covered | Residual uncertainty |
| --- | --- | --- |
| Workflow and interface | Setup, scope, permission, status, unsupported actions, retries, lost drafts, deletion and CLI parity | No instrumented user study, screen-reader pass or installed Desktop walkthrough. Proposed copy is illustrative. |
| Data flow and timing | Storage, precedence, field ownership, trusted transfer, import, cache, partial writes, stale state and resumption | Concurrent edits, simulated power loss, orphan counts and platform keyring outages need fault-injection fixtures. |
| Architecture and reliability | Client/server responsibilities, ownership boundaries, fallback paths, recovery and operator signals | No exhaustive adapter-by-adapter trace. Mail, dictation, terminal UI and external tool runtimes sampled at their boundaries only. |
| Privacy and deployment | Credential visibility, consent, redaction, local and unattended scenarios and primary guidance | No live OAuth flow, remote provider, connected browser, production host, fleet assessment or compliance determination. |

Follow-up decisions for the product owner are whether managed installs should ever allow local file fallback, how long to retain unreferenced accounts, and which adapters can verify identity without spending money or disclosing additional data. The recommended defaults are a strict managed policy, reviewed cleanup and explicit verification with a stated scope.
