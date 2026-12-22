# Comprehensive Blind + Skill-Guided Defensive Audit & Recommendations (`gosling`)

- **Date:** 2026-12-20
- **Repository:** `/Users/eric/Work/vscode/forked/gosling`
- **Target Revision:** `e73acf827` (`main`, workspace version `1.6.0`)
- **Audit Mode:** Static source-code inspection only (read-only; no runtime tests, no builds, no playtest execution, no prior audit reports consulted during either phase)
- **Methodology:** Two-stage protocol:
  1. **Phase 1 — Blind Audit (No `agent-skills`):** Five parallel domain-partitioned passes across Rust core/agent/permissions, Session/Config/ACP/CLI, Providers/MCP (`gosling-mcp`), Desktop Main/Preload/IPC/Mail, and Desktop Renderer/UI SDK/Ink TUI (`ui/text`).
  2. **Phase 2 — Permitted `agent-skills` & Defensive/Mitigation Sweeps:** Queried Eric's `agent-skills` catalog, excluded all security/secops and playtest skills per operator instruction, excluded stack-inapplicable skills, and executed 12 permitted defensive, reliability, lifecycle, orchestration, MCP, state-transition, negative-space, and invariant-sync skills across four sweeps targeting net-new defects.

---

## 1. Executive Summary & Methodology Analytics

### Headline Totals (Deduplicated)

| Severity | Phase 1 (Blind) | Phase 2 (Net-New via Permitted Skills) | Corroborated by Both | Combined Unique Total |
|---|---:|---:|---:|---:|
| **Critical** | 2 | 3 | 0 | **5** |
| **High** | 21 | 11 | 1 | **32** |
| **Medium** | 28 | 11 | 2 | **39** |
| **Low** | 10 | 1 | 0 | **11** |
| **Total** | **61** | **26** | **3** | **87** |

### Guardrails & `agent-skills` Execution Status

- **Guardrail Blocks:** **None.** Every permitted defensive and mitigation audit skill loaded and executed cleanly without triggering safety/guardrail refusals.
- **Explicitly Skipped per Operator Instruction:**
  - Security / SecOps skills (12): `audit-security`, `audit-security-code`, `audit-security-owasp`, `audit-security-llm`, `audit-security-nodejs`, `audit-security-repo-posture`, `audit-security-repo-triage`, `audit-security-vuln-harness`, `audit-secops-alert-triage`, `audit-secops-incident-investigation`, `audit-secops-threat-hunt`, `audit-secops-detection-coverage`.
  - Playtest skill (1): `audit-playtest-app`.
- **Excluded by Stack / Repo Inapplicability (8):** `audit-equation-sourcebase`, `audit-security-supabase`, `audit-flutter-ios`, `audit-graphdb-design`, `audit-go-repo-hardening`, `audit-kotlin-app`, `audit-design-handheld`, `audit-contract-crossrepo`.
- **Permitted Skills Executed (12):**
  - *Defensive & Mitigation Sweeps:* `audit-failsafe-readiness`, `audit-recovery-idempotency`, `audit-dependency-criticality`, `audit-resource-lifecycle`, `audit-operator-signal`.
  - *Architecture, Orchestration, MCP & Dataflow Lenses:* `audit-agent-orchestration-code`, `audit-mcp-server`, `audit-dataflow-cascade`, `audit-dataflow-concurrency`, `audit-dataflow-state-transition`, `audit-negative-space`, `audit-invariant-sync`.
- **Catalog Lenses Not Separately Executed (Bounded Scope):** `audit-architecture-seam`, `audit-architecture-drift`, `audit-compliance-posture`, `audit-dataflow-integrity`, `audit-dataflow-input-output`, `audit-dataflow-temporal`, `audit-reliability`, `audit-workflow-gui`, `audit-memory-lifecycle`, `audit-deadcode-cleanup`, `audit-optimization-opportunities`, `audit-performance-profile`, `audit-testsuite-economics`, `audit-llm-config-drift`, `audit-design-webapp`, `audit-contract-internalapi`, `audit-pipeline-externalapi`, `audit-assurance-evidence`, `audit-repo-state-reconciliation`, `audit-repo-path-consistency`, `audit-dataflow-pipeline-graph`. (Core reliability, concurrency, integrity, I/O, and GUI defects were substantially covered by Phase 1 + the 12 loaded skills, but those standalone lenses were not formally executed against their full taxonomies.)

### Analytical Comparison: Blind Audit vs. Permitted `agent-skills`

The two-stage design exposed a clear structural complementarity:

1. **What the Blind Audit excelled at:** Broad horizontal surface coverage across Electron IPC (`settingsIpc.ts`, `artifactFileAccess.ts`, `fileIpc.ts`, `gitIpc.ts`, `backendCertificateTrust.ts`), HTTP/SSE streaming decoders (`ui/sdk/src/http-stream.ts`, `formats/google.rs`, `formats/openai.rs`, `formats/snowflake.rs`), React renderer state bugs (`BaseChat.tsx`, `ToolCallConfirmation.tsx`, `McpAppRenderer.tsx`), and Ink TUI layout/input invariants (`ui/text/src/`).
2. **What the Permitted `agent-skills` Lenses caught that the Blind Audit missed:** Deep cross-cutting boundary and lifecycle invariants inside `crates/gosling/src/agents/platform_extensions/` and state-machine seams — including **all 3 Rust Critical findings**:
   - `audit-agent-orchestration-code` + `audit-mcp-server` immediately targeted `code_execution`, `summon`, `orchestrator`, and `ext_manager` dispatch paths and caught three Critical delegation/inspection bypasses (`CRIT-03`, `CRIT-04`, `CRIT-05`).
   - `audit-failsafe-readiness` + `audit-recovery-idempotency` + `audit-dependency-criticality` caught the permanent `restore_output_revision` lockout, the `GOSLING_COMPACTION_HISTORY_POLICY` startup SPF that bricks `SessionStorage::pool()`, and silent clobbering of truncated `secrets.yaml`.
   - `audit-negative-space` + `audit-invariant-sync` + `audit-dataflow-state-transition` caught `apply_tool_annotations` downgrading `NeverAllow` to `AskBefore`, Rust ACP `map_permission_response` widening `AllowOnce` to `AllowAlways`, and cross-provider handoff creating dead-on-arrival sessions.
   - `audit-resource-lifecycle` + `audit-operator-signal` caught `hooks/mod.rs` silently failing open on non-2 exit codes and orphaning hook grandchild processes, plus `azureauth.rs` holding an `RwLock` write guard across an unbounded `az` subprocess.

### Systemic Root-Cause Themes

Across all 87 findings, five recurring architectural patterns account for the majority of Critical and High risk:

1. **Boundary Enforcement Fragmentation (Parallel Paths Bypassing Central Guards):** Security and scope boundaries are enforced cleanly on the primary path (`Agent::dispatch_tool_call`, `chooseResearchLibraryPath`, `orchestrator::handle_start_agent`, `apply_provider_transition`), but sibling/secondary entry points (`CodeModeNested`, `summon::prepare_delegate`, `orchestrator::handle_send_message`, `ext_manager::manage_extensions`, `setSetting('archiveFolder')`, `setArtifactRoutingConfig`, `listGitWorktreeDirs`, `setSessionRecoveryActive`) bypass the central guard.
2. **Task-Local & Context Propagation Leaks:** `Paths::scope(...)` (`RUNTIME_PATHS`) is dropped across `cx.spawn` in ACP dispatch and omitted in HTTP/WS connections; `ext_manager` passes `(None, None, None)` for `(session_id, working_dir, container)`; `summon` drops parent workspace/scope/auth context.
3. **Fail-Open / Silent-Degradation Gaps in Defensive Controls:** Despite strong fail-closed intent, specific edges silently fail open or discard errors — ML scanner init failure (`SecurityManager`), blocking hook non-2 exit codes (`hooks/mod.rs`), `apply_tool_annotations` relaxing `NeverAllow`, `map_permission_response` widening `AllowOnce` → `AllowAlways`, and truncated `secrets.yaml` parsed as an empty map.
4. **Unbounded Subprocesses, Streams, and Locks:** CLI providers (`cursor_agent`, `gemini_cli`, `claude_code::fetch_supported_models`), `azureauth.rs` (`az` under `RwLock::write`), `hooks/mod.rs` (`sh -c` without process group), `computer_control` (`std::process::Command::output()`), HTTP SSE `LinesCodec::new()`, and `developer::tree` on the Tokio runtime lack uniform timeouts, byte caps, or process-group teardown.
5. **UI/SDK Lifecycle & Rendering Races:** Missing stream-close termination and handshake coalescing in `ui/sdk/src/http-stream.ts`; hidden mounted `BaseChat` instances clobbering global `ChatContext` and listeners; `ToolCallConfirmation` omitting `data.prompt`; and Ink TUI (`ui/text`) permission-prompt overwrite, global `Ctrl+C` killing overlays, and height-budget/width overflows.

---

## 2. Critical Findings (5 — All Spot-Verified in Source)

| ID | Origin | Subsystem | Summary | Location |
|---|---|---|---|---|
| **CRIT-01** | `[BLIND]` | Desktop IPC | Renderer can self-grant arbitrary filesystem root (`/` or `~/.ssh`) via `setSetting('archiveFolder', ...)` + `createChatWindow` | `ui/desktop/src/main/settingsIpc.ts:154-174`, `ui/desktop/src/main.ts:1374-1388`, `ui/desktop/src/utils/rendererDirectoryGrants.ts:124-134` |
| **CRIT-02** | `[BLIND]` | Desktop IPC | Renderer can self-mint exact-file read/open/reveal/copy/trash capabilities for arbitrary files outside `approvedRoots` via `setArtifactRoutingConfig` | `ui/desktop/src/main.ts:276-339`, `ui/desktop/src/utils/artifactFileAccess.ts:38-79`, `ui/desktop/src/main/fileIpc.ts:280-384,654-657` |
| **CRIT-03** | `[SKILL]` | Core Agent / `code_execution` | `execute_typescript` nested tool callbacks (`CodeModeNested`) bypass `Agent` tool inspection (`NeverAllow`, `WorkingDirScopeInspector`, `SecurityInspector`, hooks, ledger) | `crates/gosling/src/agents/platform_extensions/code_execution.rs:336-365`, `crates/gosling/src/agents/extension_manager/tool_dispatch.rs:212-292` |
| **CRIT-04** | `[SKILL]` | Core Agent / `summon` | `summon::prepare_delegate` drops parent `restrict_tools_to_working_dirs`, `additional_working_dirs`, `workspace_context` (read-only roots), `client_tool_policy`, and `SESSION_AUTHENTICATION_KEY` | `crates/gosling/src/agents/platform_extensions/summon/delegate_config.rs:107-137`, `crates/gosling/src/permission/working_dir_scope_inspector.rs:47-49` |
| **CRIT-05** | `[SKILL]` | Core Agent / `orchestrator` | `orchestrator` (`send_message`, `interrupt_agent`, `view_session`) lacks session-ownership, subagent-recursion, mode, turn-cap, and timeout containment | `crates/gosling/src/agents/platform_extensions/orchestrator.rs:442-444,484-590,686-750` |

### Detailed Critical Breakdown

#### CRIT-01 `[BLIND]`: Renderer Self-Grant of Arbitrary Filesystem Root via `archiveFolder`
- **Mechanism:** `settingsIpc.ts:154-156` blocks renderer writes to `researchLibraryPath` ("must be changed with the native folder chooser"), but permits `setSetting('archiveFolder', <any string <= 4096 chars>)`. On `createChatWindow` (`main.ts:1374-1380`), the main process unconditionally calls `rendererDirectoryGrants.grantSelectedPath(mainWindow.webContents.id, settings.archiveFolder, false)`. Because `persist = false`, `RendererDirectoryGrantRegistry.grantSelectedPath` skips `isOverlyBroadRoot` and never checks `isSensitiveDirectory`, granting `/` or `~/.ssh` transiently to every newly created window.
- **Impact:** A compromised renderer gains full `readFile`, `writeFile`, `deleteFile`, `ensureDirectory`, `listFiles`, and Git IPC access to the entire filesystem.
- **Recommendation:** Block `archiveFolder` in `setSetting` (mirroring `researchLibraryPath`), add a native `dialog.showOpenDialog` IPC handler for changing it, and enforce `!isOverlyBroadRoot(root) && !isSensitiveDirectory(root)` in `grantSelectedPath` regardless of `persist`.

#### CRIT-02 `[BLIND]`: Arbitrary File Read/Copy/Open/Trash via Self-Minted `artifactFiles` Capabilities
- **Mechanism:** `setArtifactRoutingConfig` accepts up to 256 renderer-supplied `artifactFiles` paths and runs `resolveArtifactFileCapability(resolvedPath, approvedRoots)`. That helper only checks extension membership (18 common extensions including `.json`, `.txt`, `.pdf`, `.md`, `.csv`, `.docx`, `.xlsx`), `stat().isFile()`, and `!leavesApprovedRootThroughSymlink(...)`. Any file completely outside all `approvedRoots` returns `leavesApprovedRootThroughSymlink == false` and is minted as an exact-file capability honored by `readArtifactFile`, `copyArtifactContents`, `openArtifactFile`, `revealArtifactFile`, `saveArtifact`, and `trashArtifactFiles`.
- **Impact:** A compromised renderer can exfiltrate arbitrary matching files (e.g., `~/.docker/config.json`, cloud ADC JSONs, user PDFs) or move them to Trash without confirmation.
- **Recommendation:** Require every `artifactFiles` entry in `setArtifactRoutingConfig` to reside within `approvedRoots` (or be backed by a main-process-verified session artifact record / native file picker grant), enforce `isSensitiveDirectory`, and gate `trashArtifactFiles` on approved roots or explicit user confirmation.

#### CRIT-03 `[SKILL: audit-agent-orchestration-code, audit-mcp-server, audit-dataflow-cascade]`: `code_execution` Nested Callbacks Bypass Tool Inspection & Policies
- **Mechanism:** `create_tool_callback` (`code_execution.rs:336-365`) invokes `ExtensionManager::dispatch_tool_call` directly with `DispatchOrigin::CodeModeNested`. That path checks only `interaction_policy::authorize_tool_execution` and `active_skill_ceiling`, completely bypassing `Agent::tool_inspection_manager` (`PermissionInspector`, `WorkingDirScopeInspector`, `SecurityInspector`, `RepetitionInspector`), `PreToolUse`/`PostToolUse` hooks, durable tool-operation ledger recording, and website-login approval/redaction.
- **Impact:** A TypeScript script executed via `execute_typescript` can invoke `NeverAllow`/`AskBefore` tools, write outside `restrict_tools_to_working_dirs`, or mutate read-only workspace roots.
- **Recommendation:** Route `CodeModeNested` callbacks through `Agent`'s full inspection pipeline (denying `NeverAllow`, failing closed on `RequireApproval`, enforcing `WorkingDirScopeInspector` and `SecurityInspector`, and emitting hooks/ledger), or restrict `PctxRegistry` to read-only non-restricted tools when any scope/permission restriction is active.

#### CRIT-04 `[SKILL: audit-agent-orchestration-code, audit-dataflow-cascade]`: `summon::prepare_delegate` Drops Parent Scope, Workspace, and Auth Boundaries
- **Mechanism:** Unlike `orchestrator::handle_start_agent` (`orchestrator.rs:455-475`), `summon::prepare_delegate` (`delegate_config.rs:107-137`) creates the `SubAgent` session in `GoslingMode::Auto` without copying `restrict_tools_to_working_dirs`, `additional_working_dirs`, `workspace_context`, `client_tool_policy`, or `SESSION_AUTHENTICATION_KEY`. Inside the subagent, `WorkingDirScopeInspector::inspect` (`working_dir_scope_inspector.rs:47`) short-circuits when both `restrict_tools_to_working_dirs == false` and `workspace_context.is_none()`.
- **Impact:** Delegating a task in any scope-restricted or read-only-workspace session spawns an unrestricted `Auto`-mode subagent that can edit/shell anywhere on disk.
- **Recommendation:** Extract a single shared session-boundary inheritance helper invoked by both `summon::prepare_delegate` and `orchestrator::handle_start_agent` to atomically copy scope, workspace, `client_tool_policy`, and scoped authentication bindings.

#### CRIT-05 `[SKILL: audit-agent-orchestration-code, audit-dataflow-cascade]`: `orchestrator` Lacks Session-Ownership, Mode, Recursion, Turn-Cap, and Timeout Containment
- **Mechanism:** `handle_send_message` (`orchestrator.rs:484-572`) checks only `session_id == parent_session_id`. It does not verify `output_agent.v1.parentSessionId == parent_session_id`, does not block `SessionType::SubAgent` callers or `Chat`/`Approve` parent modes, overwrites an unloaded target session's provider/extensions with caller defaults (`:499-513`), sets `max_turns: None`, and has no wall-clock timeout in `drain_managed_agent_reply`. `handle_start_agent` (`:442-444`) also copies `orchestrator` itself into child subagents, enabling SubAgent A ↔ SubAgent B relay loops, and `handle_interrupt_agent` can cancel any arbitrary session ID.
- **Impact:** Cross-session hijacking/cancellation, `Chat`/`Approve` → `Auto` mode escape via messaging another session, and unbounded inter-agent recursion or hangs.
- **Recommendation:** Strip `orchestrator` from child subagent extensions; verify `parent.session_type != SubAgent`, `ensure_parent_allows_delegation(parent.gosling_mode)`, and `output_agent.v1.parentSessionId == parent_session_id` on `send_message`, `interrupt_agent`, and `view_session`; never inject caller provider/extensions into foreign sessions; enforce `max_turns` and a wall-clock timeout.

---

## 3. High Findings (32 Unique)

### A. Core Agent, Permissions, Security Inspection & Platform Extensions (10 High)

1. **HIGH-01 `[BLIND]` — Planning-mode tool denials dropped from turn stream and history, leaving orphaned `ToolRequest`s**
   - `crates/gosling/src/agents/agent/reply_stream.rs:616-625,740-781,1030-1081`
   - `all_frontend_requests`/`all_remaining_requests` are persisted as `ToolRequest`s and populated in `request_to_response_map` with `planning_denials`, but the final collection loop at line 1030 iterates only over the post-filter `frontend_requests`/`remaining_requests`, dropping every denial `ToolResponse` and causing strict providers to 400 on the next turn.
   - *Fix:* Iterate over `all_frontend_requests.iter().chain(all_remaining_requests.iter())` at line 1030.

2. **HIGH-02 `[BLIND]` — ML security scanner initialization failure silently fails open (`degraded = false`)**
   - `crates/gosling/src/security/mod.rs:139-167`, `crates/gosling/src/security/scanner.rs:42-50,259-290`
   - When `PromptInjectionScanner::with_ml_detection()` fails, `SecurityManager` falls back to `PromptInjectionScanner::new()`, which sets `command_classifier_enabled = false` and `prompt_classifier_enabled = false`, suppressing `degraded_reasons` and disabling fail-closed `RequireApproval` for the lifetime of the `OnceLock`.
   - *Fix:* Preserve the enabled classifier flags (or an explicit init-error degraded flag) on the fallback scanner.

3. **HIGH-03 `[BLIND]` — `handle_approval_tool_requests` and `handle_frontend_tool_request` ignore `CancellationToken`**
   - `crates/gosling/src/agents/tool_execution.rs:190-220,314-430`, `crates/gosling/src/agents/agent/prompt_apis.rs:135-158`
   - Neither approval waiting nor frontend tool result waiting selects on `wait_for_cancellation`, hanging cancelled turns indefinitely (approvals) or up to 300s (frontend tools) while holding `SessionTurnLease`.
   - *Fix:* Select on `wait_for_cancellation(&cancellation_token)` in both waits.

4. **HIGH-04 `[SKILL: audit-mcp-server, audit-agent-orchestration-code]` — `ext_manager::manage_extensions` passes `(None, None, None)` for `(session_id, working_dir, container)`**
   - `crates/gosling/src/agents/platform_extensions/ext_manager.rs:145-198,295-309`
   - Bypasses disconnected-auth blocks and destination checks in `ExtensionManager::add_extension`, spawns stdio servers outside the session working dir/container, allows subagents to enable global extensions, and advertises `destructive_hint: false` / `open_world_hint: false`.
   - *Fix:* Pass session ID, working dir, and container into `add_extension`; block `SubAgent` and `client_tool_policy`-bounded sessions; correct tool annotations.

5. **HIGH-05 `[SKILL: audit-mcp-server, audit-dataflow-cascade]` — `code_execution::create_tool_callback` swallows MCP `is_error: Some(true)` as JS success**
   - `crates/gosling/src/agents/platform_extensions/code_execution.rs:358-386`
   - Platform extensions return domain errors as `Ok(CallToolResult::error(...))`, which `create_tool_callback` resolves as a fulfilled JS Promise string instead of rejecting, letting batched scripts continue mutating state on broken preconditions.
   - *Fix:* Reject the callback future (`Err(...)`) when `result.is_error == Some(true)`.

6. **HIGH-06 `[SKILL: audit-negative-space, audit-dataflow-state-transition]` — `PermissionManager::apply_tool_annotations` downgrades `smart_approve` `NeverAllow` to `AskBefore`**
   - `crates/gosling/src/config/permission.rs:197-226,253-271`
   - `apply_tool_annotations` calls `apply_permission_updates(SMART_APPROVE_PERMISSION, ..., AskBefore)`, which removes the tool from `never_allow` before pushing it to `ask_before`, violating its documented tighten-only invariant.
   - *Fix:* Skip principals already in `never_allow` (or `ask_before`) inside `apply_tool_annotations`.

7. **HIGH-07 `[SKILL: audit-negative-space, audit-invariant-sync]` — Rust ACP `map_permission_response` silently widens `AllowOnce` → `AllowAlways` (and `RejectOnce` → `RejectAlways`)**
   - `crates/gosling/src/acp/common.rs:102-112` (contrast `ui/desktop/src/acp/permissionRequests.ts:179-219`)
   - Falls back to `AllowAlways` when `AllowOnce` is absent, silently turning a one-shot or `Auto`-mode approval into a persistent upstream grant.
   - *Fix:* Remove the `AllowAlways`/`RejectAlways` fallbacks and return `Cancelled` when the exact narrower option is unavailable.

8. **HIGH-08 `[SKILL: audit-operator-signal]` — Blocking plugin hooks crashing with non-2 exit codes silently fail open to `Allow` with zero signal**
   - `crates/gosling/src/hooks/mod.rs:342-415`
   - `emit_blocking` only checks exit code `2` or JSON `{"decision":"block"}` and never checks `!output.status.success()`, silently allowing tool calls when a hook fails with exit 1/126/127 or a signal, with no log or operator notice.
   - *Fix:* Log structured `warn!` on unexpected non-zero exit codes, surface degraded hook status, and consider fail-closed policy option for `PreToolUse`.

9. **HIGH-09 `[SKILL: audit-resource-lifecycle]` — Plugin hook timeout/cancel kills only `sh` wrapper, orphaning grandchild processes**
   - `crates/gosling/src/hooks/mod.rs:539-605` (analogous gap in `crates/gosling-cli/src/commands/review/worker.rs:84-128`)
   - Spawns `sh -c` with only `.kill_on_drop(true)` and no process group (`process_group(0)` / Windows `JobObject`), leaving child pipelines/scripts alive after timeout or cancellation.
   - *Fix:* Use `configure_subprocess` / process-group isolation and kill `-pgid` on timeout/drop.

10. **HIGH-10 `[SKILL: audit-dataflow-state-transition, audit-negative-space]` — Cross-provider session handoff copies old `credential_profile_id` and `provider_disconnected`, creating dead-on-arrival sessions**
    - `crates/gosling/src/acp/server/handoff_session.rs:40-96`, `crates/gosling/src/session/session_manager/session_transfer.rs:425-455`
    - Copies source credential profile/binding and `SESSION_AUTHENTICATION_KEY` verbatim onto a new session targeting a different provider; `validate_session_provider_scope` then rejects loading the new session.
    - *Fix:* Clear or explicitly re-bind credential profile and reset `provider_disconnected` when `target_provider != source_provider`.

### B. Session Persistence, Config/Secrets & ACP Server (5 High)

11. **HIGH-11 `[BLIND]` — Unmasked arbitrary process env var disclosure via ACP `_gosling/unstable/config/read` (`is_secret: false`)**
    - `crates/gosling/src/acp/server/config.rs:86-114`, `crates/gosling/src/config/base.rs:1174-1197`
    - Calling `config/read` with `isSecret: false` delegates to `Config::get_param`, which checks `std::env::var(key.to_uppercase())` first and returns plaintext secret env vars (`OPENAI_API_KEY`, `GOSLING_SERVER__SECRET_KEY`, `AWS_SECRET_ACCESS_KEY`) unmasked.
    - *Fix:* Read from `config.file_values()` or enforce a non-secret allowlist / secret-key denylist when `is_secret == false`.

12. **HIGH-12 `[BLIND]` — `RuntimePaths` task-local isolation dropped on ACP HTTP/WS connections and across `cx.spawn` in request dispatch**
    - `crates/gosling/src/acp/server/transport.rs:148-171`, `crates/gosling/src/acp/server/dispatch.rs:64-441`
    - `GoslingAgentConnection::connect_to` omits `Paths::scope`, and `dispatch.rs` spawns detached Tokio tasks via `cx.spawn` that lose `tokio::task_local! RUNTIME_PATHS`, causing handlers to silently read/write global `~/.config/gosling` / `~/.local/share/gosling` instead of isolated shell namespaces.
    - *Fix:* Wrap `connect_to` and every `cx.spawn` future in `Paths::scope(agent.runtime_paths.clone(), ...)`.

13. **HIGH-13 `[SKILL: audit-recovery-idempotency, audit-failsafe-readiness]` — Permanent restore lockout after interrupted `restore_output_revision` (or manual file revert)**
    - `crates/gosling/src/session/session_manager/output_revisions_storage.rs:375-386,617-633`, `crates/gosling/src/session/output_revisions.rs:289-293`
    - Commits SQLite before persisting the staged file; if interrupted (or if the user manually reverts the file to a prior revision), `restore_output_revision` permanently rejects future restores with a "refresh its history" message even though refreshing history cannot clear the conflict.
    - *Fix:* Track explicit `pending_apply` state on the revision row, provide a reconcile/reapply path, stage replacements before `tx.commit()`, and fsync the parent directory in `PreparedOutputReplacement::persist`.

14. **HIGH-14 `[SKILL: audit-dependency-criticality, audit-failsafe-readiness]` — Invalid `GOSLING_COMPACTION_HISTORY_POLICY` bricks `SessionStorage::pool()` application-wide**
    - `crates/gosling/src/session/session_manager/pool_lifecycle.rs:178-184`, `compaction_history_storage.rs:39-103`
    - Strict `#[serde(deny_unknown_fields)]` policy parsing runs inside `OnceCell` DB init; one typo in an optional housekeeping setting breaks every session read/list/export/chat workflow across CLI, ACP, and Desktop.
    - *Fix:* Decouple startup housekeeping from `pool()` init: log an actionable warning and skip cleanup on invalid policy, keeping strict validation on mutation endpoints.

15. **HIGH-15 `[SKILL: audit-failsafe-readiness, audit-recovery-idempotency]` — Truncated or non-mapping `secrets.yaml` silently treated as empty and clobbered on next write**
    - `crates/gosling/src/config/base.rs:1395-1404,1495-1508`
    - `read_secrets_from_file` maps `Value::Null` (0-byte file) or non-object YAML to `Ok(HashMap::new())`; the next `set_secret`/`delete_secret` overwrites `secrets.yaml` and destroys all prior secrets without quarantine.
    - *Fix:* Reject non-mapping YAML with `DeserializeError`, and quarantine/refuse clobbering 0-byte existing files on write.

### C. Providers & Built-in MCP Extensions (`gosling-mcp`) (5 High)

16. **HIGH-16 `[BLIND]` — SSRF bypass in `web_scrape` via HTTP redirects to hostnames or IPv6 literals, plus unbounded chunked buffering**
    - `crates/gosling-mcp/src/computercontroller/mod.rs:756-795,1805-1820,1887-1914`
    - `redirect_target_is_private` uses `url.host_str().parse::<IpAddr>()`, which fails on bracketed IPv6 (`[::1]`) and all hostnames (`localhost`, `metadata.google.internal`) without DNS resolution; `response.text()/bytes()` buffers unbounded chunked responses before `check_web_scrape_size`.
    - *Fix:* Disable automatic redirects (`Policy::none()`), validate each hop with `ensure_public_http_url` using `url.host()` enum, and stream bodies with a running `MAX_WEB_SCRAPE_BYTES` cap.

17. **HIGH-17 `[BLIND]` — Predictable world-writable temp file `/tmp/automation_script.py` (`0o755`) & TOCTOU in Linux `computer_control`**
    - `crates/gosling-mcp/src/computercontroller/platform/linux.rs:230-258`
    - Writes multi-line automation scripts to fixed `/tmp/automation_script.py` with `chmod 0o755` before running `python3`, enabling symlink clobbering, local TOCTOU code execution, secret leakage, and concurrent call collisions.
    - *Fix:* Use `tempfile::Builder` inside a private `tempdir()` with mode `0o600` and invoke `python3` without `0o755`.

18. **HIGH-18 `[BLIND]` — Dangling-symlink workspace containment bypass in `resolve_document_path`**
    - `crates/gosling-mcp/src/computercontroller/mod.rs:1831-1870`
    - Uses `Path::exists()` (which follows symlinks and returns `false` for dangling symlinks), popping the symlink filename, canonicalizing its parent inside `cwd`, and returning the dangling symlink path so `docx_tool` writes outside the workspace.
    - *Fix:* Inspect `std::fs::symlink_metadata` on each component and reject symlinks resolving outside `root`.

19. **HIGH-19 `[BLIND]` — Panic hazard (`rmcp::model::object()` on non-object JSON) across 4 provider tool-call decoders**
    - `crates/gosling/src/providers/formats/snowflake.rs:198-200,256-262`, `crates/gosling-providers/src/formats/anthropic.rs:480-484,902-933`, `crates/gosling/src/providers/bedrock.rs:647-655`, `crates/gosling/src/providers/formats/bedrock.rs:474-476`, `crates/gosling/src/providers/formats/google.rs:285-288`
    - `snowflake.rs:198` deliberately converts malformed tool JSON into `Value::String` and passes it to `object(...)`, guaranteeing a panic; Anthropic, Bedrock, and Google similarly pass unvalidated `Value`s to `object(...)`.
    - *Fix:* Match `Value::Object(map)` explicitly and return `ErrorData(INVALID_PARAMS)` on non-object arguments (matching `formats/openai.rs:1559-1575`).

20. **HIGH-20 `[SKILL: audit-resource-lifecycle, audit-dataflow-concurrency]` — Unbounded `az` CLI subprocess without `kill_on_drop`/timeout while holding `RwLock` write guard**
    - `crates/gosling/src/providers/azureauth.rs:163-190`
    - Holds `self.cached_token.write().await` across `Command::new(az)...output().await` with no timeout and no `kill_on_drop(true)`, deadlocking all concurrent token readers/writers on hang and orphaning `az` on cancel.
    - *Fix:* Use `configure_subprocess` + `tokio::time::timeout` and release/avoid holding the write lock across unbounded external I/O.

*(Note: `providers/oauth.rs` OAuth callback server leak was also flagged as `[BLIND]` Medium and `[SKILL]` High — tracked as `MED-07` / corroborated below; promoted to High-priority remediation if fixed callback ports are used.)*

### D. Electron Desktop Main Process & IPC (4 High)

21. **HIGH-21 `[BLIND]` — Renderer-to-host code execution via unchecked `shell.openPath` in `openDirectoryInExplorer` and `openArtifactFile`**
    - `ui/desktop/src/main/appIpc.ts:285-296`, `ui/desktop/src/main/fileIpc.ts:488-497,508-514`
    - Neither verifies directory-only (`openDirectoryInExplorer`) nor restricts executable/script/bundle extensions (`openArtifactFile`); paired with `writeFile` in any approved directory, a compromised renderer can write and launch `.command`/`.bat`/`.ps1`/`.app` files.
    - *Fix:* Verify `lstat().isDirectory()` (and not `.app`) in `openDirectoryInExplorer`; enforce a strict non-executable document/media allowlist in `openArtifactFile` (falling back to `shell.showItemInFolder`).

22. **HIGH-22 `[BLIND]` — `listGitWorktreeDirs` omits Git hardening flags and `switchGitBranch` permits Git hook execution**
    - `ui/desktop/src/main/gitIpc.ts:11-51,148-163`
    - `listGitWorktreeDirs` bypasses `gitArgs` (losing `-c safe.bareRepository=explicit -c core.fsmonitor=false`), and `switchGitBranch` runs `git switch` without `-c core.hooksPath=/dev/null`, allowing `post-checkout` hook execution in untrusted repos.
    - *Fix:* Route `listGitWorktreeDirs` through `gitArgs` and add `-c core.hooksPath=/dev/null -c protocol.ext.allow=never`.

23. **HIGH-23 `[BLIND]` — `setSessionRecoveryActive` persists unvalidated `workingDir` and crash recovery grants sensitive directories**
    - `ui/desktop/src/main/systemIpc.ts:182-194`, `ui/desktop/src/main.ts:1367,1857-1866`, `ui/desktop/src/utils/rendererDirectoryGrants.ts:136-140`
    - Accepts any non-empty string up to 4096 chars without `assertRendererFileAccess`, and `grantLaunchDirectory` on crash recovery does not check `isSensitiveDirectory`, allowing a renderer to register `~/.ssh` or `~/.aws` and gain full file IPC access after restart.
    - *Fix:* Validate `workingDir` with `assertRendererFileAccess` in `setSessionRecoveryActive` and check `!isSensitiveDirectory(root)` in `grantLaunchDirectory`.

24. **HIGH-24 `[BLIND]` — Hostname-only TOFU certificate pinning allows silent MITM on external HTTPS backends and startup pin hijacking on `127.0.0.1`**
    - `ui/desktop/src/main/backendCertificateTrust.ts:18-102`, `ui/desktop/src/main.ts:403-419,1239-1244,1303-1340`
    - External HTTPS backends without a configured `certFingerprint` silently accept and pin any untrusted certificate; trust is keyed by hostname only (ignoring port); dev local TLS opens a 30s wildcard TOFU slot on `127.0.0.1`; `normalizeFingerprint` does not strip colons/`SHA256:`.
    - *Fix:* Key trust by `hostname:port`, require explicit fingerprint or interactive confirmation for external HTTPS backends, defer local TLS trust registration until `certFingerprint` is known, and normalize hex/prefix consistently.

### E. UI SDK, Desktop Renderer & Ink TUI (8 High)

25. **HIGH-25 `[BLIND]` — Connection-scoped SSE stream termination never closes/errors `ReadableStream` in `ui/sdk`**
    - `ui/sdk/src/http-stream.ts:152-172`
    - `openConnectionGetStream()` has no `.finally()` to set `closed = true`, wake `pullResolve`, or error the stream controller, hanging `ClientSideConnection.closed` and all in-flight RPCs forever on backend crash/disconnect.
    - *Fix:* Terminate/error the `ReadableStreamDefaultController` and wake `pullResolve` in `.finally()`.

26. **HIGH-26 `[BLIND]` — Race condition and swallowed error in `ensureSessionGetStream()` can drop early session events or hang `session/prompt`**
    - `ui/sdk/src/http-stream.ts:174-220,326-333`
    - Inserts `sessionId` into `openSessionStreams` before `fetch` completes so concurrent `sendPost()` returns early before the SSE stream is active, and `sendPost()` catches and swallows `ensureSessionGetStream` errors.
    - *Fix:* Deduplicate concurrent handshakes with a `pendingSessionStreams: Map<string, Promise<void>>` and propagate errors in `sendPost()`.

27. **HIGH-27 `[BLIND]` — Hidden background `BaseChat` instances clobber global `ChatContext` and fire duplicate fork/handoff navigations & search bars**
    - `ui/desktop/src/components/BaseChat.tsx:676-750`, `ui/desktop/src/components/ChatSessionsContainer.tsx:48-68`, `ui/desktop/src/components/conversation/SearchView.tsx:312-377`
    - Mounted inactive sessions run `setChat(...)`, `SESSION_FORKED`/`SESSION_HANDED_OFF` listeners, and global `SearchView` `Cmd+F` listeners without checking `isActiveSession`.
    - *Fix:* Guard all three with `isActiveSession` (or lift fork/handoff navigation to an app-level handler).

28. **HIGH-28 `[BLIND]` — Standalone `ToolCallConfirmation` omits `data.prompt`, hiding security/approval explanations**
    - `ui/desktop/src/components/ToolCallConfirmation.tsx:65-96` (contrast `ToolCallWithResponse.tsx:308-312`)
    - Destructures `prompt` only as a boolean switch and never renders the prompt text, hiding domain/folder/security warnings whenever a confirmation renders standalone.
    - *Fix:* Render `{prompt && <div ...>{prompt}</div>}` matching `ToolCallWithResponse.tsx`.

29. **HIGH-29 `[BLIND]` — `McpAppRenderer` serves stale HTML/CSP across prop changes, lacks async cancellation, and prompts for `BLOCKED_PROTOCOLS`**
    - `ui/desktop/src/components/McpApps/McpAppRenderer.tsx:530-531,584-591,660-705`
    - `fetchedDataRef`/`sandboxUrlRef` are never invalidated on prop change; `fetchMcpAppProxyUrl` lacks unmount cleanup; `handleOpenLink` falls through to a confirmation prompt for `file:`/`javascript:`/`data:` URLs without rejecting `BLOCKED_PROTOCOLS`.
    - *Fix:* Key refs by `${sessionId}:${extensionName}:${resourceUri}`, add cancellation cleanup, and immediately reject `BLOCKED_PROTOCOLS`.

30. **HIGH-30 `[BLIND]` — Concurrent `requestPermission` calls overwrite `pendingPermission` and permanently hang earlier tool calls in Ink TUI**
    - `ui/text/src/tui.tsx:557-560,825-835,1152-1171`
    - Single `pendingPermission` state slot drops earlier `resolve` callbacks when parallel tool calls require approval.
    - *Fix:* Replace with a FIFO queue (`pendingPermissions`) and cancel all queued prompts in `interrupt()`.

31. **HIGH-31 `[BLIND]` — `ExtensionsManager.toGoslingExtension()` strips HTTP headers/stdio env and corrupts non-MCP extensions when toggled ON**
    - `ui/text/src/extensions.tsx:66-79,224-237`
    - Hardcodes `headers: []`, `env: []`, and emits an empty-command stdio MCP server for builtin/platform extensions.
    - *Fix:* Preserve and pass back the original `GoslingExtension` from `configResp.extensions`.

32. **HIGH-32 `[BLIND]` — Global `Ctrl+C` handler in `tui.tsx` has no `isActive` guard and kills the entire TUI from overlays**
    - `ui/text/src/tui.tsx:969-971`, `ui/text/src/components/DiffViewer.tsx:82-85`
    - Pressing `Ctrl+C` inside `DiffViewer` (which binds `Ctrl+C` to `onClose()`) or other overlays triggers `App`'s global `interrupt()` → `exit()`.
    - *Fix:* Pass `{ isActive: !overlay }` or dismiss overlays inside `interrupt()` before exiting.

---

## 4. Medium Findings (39 Unique)

### Rust Core, Agent, Session, Config & ACP (17 Medium)
- **MED-01 `[BLIND]`** `crates/gosling/src/agents/subagent_handler.rs:164-249`: `get_agent_messages` drops subagent `Agent` without calling `agent.shutdown().await`, skipping explicit MCP client/subprocess teardown.
- **MED-02 `[BLIND]`** `crates/gosling/src/workspace/planning_access.rs:536-556`: `WorkspaceReadScope::protected_prefixes` does not protect working directories that are *descendants* of Gosling's config/data/state/agents directories (`root.starts_with(&path)` missing).
- **MED-03 `[BLIND]`** `crates/gosling/src/security/mod.rs:217-249`: Off-by-one threshold comparison (`>` vs `>=`) drops findings whose confidence equals `SECURITY_PROMPT_THRESHOLD`.
- **MED-04 `[BLIND]`** `crates/gosling/src/acp/server/manage_sessions.rs:744-769`: `_gosling/unstable/session/truncate` (and working-dir mutation handlers) bypass active-turn and `session_turn_leases` checks, corrupting in-flight turns.
- **MED-05 `[BLIND]`** `crates/gosling/src/session/diagnostics.rs:321-334,437-446`: Full diagnostics report omits `redact_extension_env_values` (leaking inline `--with-extension` env secrets) and serializes user-overridden prompt templates unredacted.
- **MED-06 `[BLIND]`** `crates/gosling/src/session/session_manager/message_storage.rs:390-450`, `session_listing.rs:42-67,212-227`: Unbounded SQL `OR` term chains (>1,000 terms hit `SQLITE_MAX_EXPR_DEPTH`), unescaped `LIKE` wildcards (`%`/`_`), and unclamped `page_size + 1` overflow risk.
- **MED-07 `[BLIND]`** `crates/gosling/src/config/base.rs:647-666,1032-1077,1391-1410,1530-1533`: Cross-process secret lock file mismatch (`.secrets.lock` vs `secrets.lock`), stale `secrets_cache` without `FileStamp` invalidation in long-lived daemons, and hardcoded fallback `secrets.yaml` path ignoring `config_path`'s parent dir.
- **MED-08 `[BLIND]`** `crates/gosling/src/session/session_manager/session_crud.rs:236-247,437-490,695-720`: `record_usage` bypasses `acquire_write_guard()`, and `set_authentication_profile` bypasses `has_open_plan_in_tx` lock.
- **MED-09 `[SKILL: audit-agent-orchestration-code, audit-dataflow-cascade]`** `crates/gosling/src/agents/platform_extensions/orchestrator.rs:329-360`, `summarize.rs:24,99,183-214`: Unbounded single-shot LLM summarization prompts ignoring `model_config.context_limit()`, cancellation token, timeout, and untrusted-evidence delimiters.
- **MED-10 `[SKILL: audit-mcp-server, audit-agent-orchestration-code]`** `crates/gosling/src/agents/platform_extensions/developer/mod.rs:285`, `tree.rs:58-73,152-200`: `developer::tree` runs unbounded synchronous disk traversal and `fs::read_to_string` directly on the Tokio runtime thread with no cancellation or entry/byte caps.
- **MED-11 `[SKILL: audit-dependency-criticality, audit-failsafe-readiness]`** `crates/gosling/src/config/base.rs:28,1350-1363,1582,1611-1617`: Sticky process-wide `KEYRING_RUNTIME_DISABLED` `AtomicBool` permanently degrades to plaintext file fallback on any single transient keychain lock/D-Bus restart, causing secret store split-brain.
- **MED-12 `[SKILL: audit-recovery-idempotency]`** `ui/desktop/src/main/fileIpc.ts:537-546`, `artifactSave.ts:56-62`, `githubUpdater.ts:261`, `crates/gosling/src/config/base.rs:58-97,960-980`: Non-atomic Desktop writes (`writeFile`, `artifactSave`, `githubUpdater`), missing `sync_parent_directory` in `save_values_locked`, and no cleanup of orphaned `secrets.<uuid>.tmp` on write/rename error.
- **MED-13 `[SKILL: audit-failsafe-readiness, audit-recovery-idempotency]`** `crates/gosling/src/agents/agent/provider_transitions.rs:150,212-230,275-287`, `load_session.rs:239-247`: `deliver_native_handoff` lacks a timeout while holding `state_transition` lock, and orphaned `Activating` handoff snapshots are never reconciled to `Failed` on startup/session load.
- **MED-14 `[SKILL: audit-recovery-idempotency, audit-failsafe-readiness]`** `crates/gosling/src/agents/agent/provider_transitions.rs:475-520`: `update_gosling_mode` commits new `gosling_mode` to SQLite *before* calling `provider.update_mode`, risking persisted permission-mode divergence on crash or rollback failure.
- **MED-15 `[SKILL: audit-dataflow-state-transition, audit-negative-space]`** `crates/gosling/src/acp/server/handoff_session.rs:21-29,64-96`, `session_transfer.rs:402-498`: `on_handoff_session` lacks a `SessionOperationGate` fence and transactional `live_turn_owner`/`source_hash` check, allowing concurrent prompt mutations during handoff build.
- **MED-16 `[SKILL: audit-invariant-sync]`** `crates/gosling/src/acp/server/shell_handlers.rs:27-46,160-180`: `shell_credential_profiles` bypasses `listed_credential_profiles()` and `sync_global_alias_profiles()`, drifting from main Gosling credential status.
- **MED-17 `[BOTH: BLIND + SKILL: audit-dataflow-state-transition]`** `crates/gosling/src/mail/mod.rs:16,558-605,1280-1301,1369`, `ui/desktop/src/main/emailIpc.ts:135-156`: Dedicated email `Send`, `Discard`, and `Restore` mutate durable ledger state without incrementing `ledger.revision`; `Request::Send` has no draft content digest verification in Rust; Electron send confirmation silently truncates 8 KB drafts at 800 chars without showing the subject.

### Providers, CLI Subprocesses, Transport & `gosling-mcp` (8 Medium)
- **MED-18 `[BLIND]`** `crates/gosling/src/providers/cursor_agent.rs:34-47,253-335`, `claude_code.rs:1306-1330`, `gemini_cli.rs:185,223-435`: Subprocess supervision gaps — missing `kill_on_drop(true)` / `ExtensionProcessGroup` / timeouts, un-drained stderr pipe deadlock in `claude_code::fetch_supported_models`, unbounded stdout line reads, and passing full prompts via CLI argv (`ARG_MAX` + `ps` exposure).
- **MED-19 `[BLIND]`** `crates/gosling-providers/src/{anthropic,openai_compatible,ollama,http_status}.rs`, `crates/gosling/src/providers/{google,gcpvertexai,kimicode,databricks_v2,chatgpt_codex}.rs`: Unbounded `LinesCodec::new()` SSE decoding and unbounded `response.text()` in `http_status::handle_status`.
- **MED-20 `[BLIND]`** `crates/gosling/src/providers/formats/google.rs:384-475`, `google.rs:208-212`: Gemini streaming parser silently accepts truncated streams without `finishReason`/`[DONE]`, skips `"data:"` without space, misclassifies in-band 429/5xx errors as non-retryable, and loses timeout classification.
- **MED-21 `[BLIND]`** `crates/gosling-providers/src/formats/openai.rs:1443-1467`, `openai_responses.rs:881-885,943-949`: OpenAI streaming drops tool-call deltas when `index` is omitted; Responses API treats premature `[DONE]` without `response.completed` as complete.
- **MED-22 `[BOTH: BLIND + SKILL: audit-resource-lifecycle]`** `crates/gosling/src/providers/oauth.rs:360-413`: OAuth callback Axum server task and TCP listener leaked on 60s timeout or cancellation (`server_handle.abort()` sits after `?`), causing persistent `EADDRINUSE` on fixed callback ports. *(High impact when `GOSLING_OAUTH_CALLBACK_PORT` is configured.)*
- **MED-23 `[BLIND]`** `crates/gosling-mcp/src/computercontroller/mod.rs:1168-1197`, `platform/{linux,windows}.rs`: Blocking synchronous `std::process::Command::output()` without timeout or output cap inside async `computer_control` tool handlers.
- **MED-24 `[BOTH: BLIND + SKILL: audit-dataflow-concurrency, audit-operator-signal]`** `crates/gosling/src/acp/transport/tls.rs:146-215`: Non-atomic TLS cert/key cache write with concurrent cold-start race, non-enforced `0o600` on existing `server.key`, and silent `let _ =` error discard.
- **MED-25 `[SKILL: audit-dataflow-concurrency]`** `crates/gosling/src/instance_id.rs:8-33`: Non-atomic `instance_id` cold-start write race can produce duplicate IDs or permanently cache a 0-byte empty ID after mid-write crash.
- **MED-26 `[SKILL: audit-resource-lifecycle]`** `crates/gosling/src/acp/mcp_app_proxy.rs:463-496`: Detached `spawn_guest_server()` HTTP task leaks listening socket and Tokio task across router teardown.

### Electron Main, Renderer, UI SDK & Ink TUI (13 Medium)
- **MED-27 `[BLIND]`** `ui/desktop/src/main/windowChrome.ts:66-139`: Quick Launcher `BrowserWindow` missing `will-navigate`, `setWindowOpenHandler`, and explicit `webSecurity: true`.
- **MED-28 `[BLIND]`** `ui/desktop/src/main.ts:1767-1772`: `setPermissionRequestHandler` approves `'media'` (both camera and microphone) for any origin/frame in `persist:gosling` without `setPermissionCheckHandler`.
- **MED-29 `[BLIND]`** `ui/desktop/src/main.ts:1399-1404,1936-1975`, `goslingServeLeaseRegistry.ts:136-172`: Last-window close deletes lease synchronously before cleanup completes, causing `runShutdownCleanup` (`activeLeaseCount() > 0`) to skip awaiting `cleanupAll()` and race `app.exit(0)`.
- **MED-30 `[BLIND]`** `ui/desktop/src/main.ts:469-510,650-677`: Second-instance Windows/Linux startup protocol handler and `open-url` do not check `shouldQuitForSingleInstance`, racing the primary instance.
- **MED-31 `[BLIND]`** `ui/desktop/src/utils/githubUpdater.ts:75,174-255`: Unsanitized `latestVersion` path interpolation, unbounded in-memory download without timeout, unvalidated `downloadUrl` host, and no SHA-256/signature verification.
- **MED-32 `[BLIND]`** `ui/desktop/src/main/fileIpc.ts:255-278,404-436`: `readFile` and `readArtifactTitles` omit `O_NOFOLLOW | O_NONBLOCK` and regular-file checks (symlink TOCTOU & FIFO DoS).
- **MED-33 `[BLIND]`** `ui/sdk/src/http-stream.ts:288-302`: Failed `openConnectionGetStream()` leaves `connectionId` populated, poisoning subsequent `writable.write()` calls.
- **MED-34 `[BLIND]`** `ui/desktop/src/components/ConfigContext.tsx:161-213`: Unhandled rejection in `acpReadAllConfig()` aborts provider/extension bootstrap; line 207 stores pre-sync `extensionsResponse.warnings` instead of `refreshedResponse.warnings`.
- **MED-35 `[BLIND]`** `ui/desktop/src/components/artifacts/ArtifactPane.tsx:867-895,1283`: Unhandled IPC rejection in `readPreview()` traps panel permanently on `"Loading…"`.
- **MED-36 `[BLIND]`** `ui/desktop/src/hooks/useAudioRecorder.ts:194-256`: `startRecording()` leaks active microphone `MediaStream` and `AudioContext` if stopped/unmounted while `getUserMedia` or `addModule` is pending.
- **MED-37 `[BLIND]`** `ui/desktop/src/components/MarkdownContent.tsx:333-342`: `useState` + `useEffect` for synchronous markdown preprocessing flashes raw content and doubles streaming parse/render work (use `useMemo`).
- **MED-38 `[BLIND]`** `ui/text/src/tui.tsx:1076-1080,1219-1255`: `InputBar` stays `focused={true}` while `ToolCallExpanded` is open and during Spacebar tool selection, leaking keystrokes into the prompt buffer.
- **MED-39 `[BLIND]`** `ui/text/src/{extensions.tsx:543-656,configure.tsx:80-84,318-329,onboarding.tsx:66,212,631-662,components/ToolCallExpanded.tsx:108-236}`: Ink character-grid layout bugs — under-reserved chrome height budgets (scroll indicators/warnings), `flexGrow={1}` inside fixed-height card in `ProviderSelector`, `width={safeWidth}` child inside `contentWidth` box in `ToolCallExpanded`, missing `wrap="truncate"`, and unclamped `scrollOffset`.

*(Note: Total Medium count = 17 + 9 + 13 = 39 unique Medium findings.)*

---

## 5. Low Findings (11 Unique)

1. **LOW-01 `[BLIND]`** `crates/gosling/src/agents/frontend_tool_result_router.rs:14-18,55-76`: Unbounded `pending_results` buffer for stray/post-timeout frontend tool results.
2. **LOW-02 `[BLIND]`** `crates/gosling/src/context_mgmt/mod.rs:902-903,1059-1061`: Unguarded division by `usage.context_limit` when `context_limit == 0` produces `NaN`/`inf` and triggers spurious compaction.
3. **LOW-03 `[BLIND]`** `crates/gosling-cli/src/session/builder.rs:206,365-378,404,774-798`: `gosling run --no-session` calls `process::exit(...)` on early error/Ctrl+C, skipping `TempDir` drop and leaking `/tmp/gosling-no-session-*`.
4. **LOW-04 `[BLIND]`** `crates/gosling/src/acp/mcp_app_proxy.rs:230-310`: Unauthenticated `GET /mcp-app-proxy` allows loopback/cross-origin cache-eviction DoS of the 64-entry `proxy_csp_store`.
5. **LOW-05 `[BLIND]`** `crates/gosling/src/config/signup_{openrouter,tetrate}/mod.rs`: OAuth authorization codes printed to stderr via `eprintln!`.
6. **LOW-06 `[BLIND]`** `crates/gosling-mcp/src/computercontroller/mod.rs:895-955,966-982`: Unquoted `script_path` interpolated into `bash -c` for Ruby/shell scripts (breaks on `TMPDIR` with spaces/metacharacters).
7. **LOW-07 `[BLIND]`** `crates/gosling-mcp/src/autovisualiser/templates/{map,mermaid}_template.html`: Unescaped HTML interpolation of `point.*` and `err.message` inside MCP App iframe templates.
8. **LOW-08 `[BLIND]`** `ui/desktop/src/main.ts:579-597`, `urlSecurity.ts:17-63`: Deep-link delivery checks `isLoadingMainFrame()` instead of `reactReadyWindows` (dropping links before React mount) and `SAFE_PROTOCOLS` includes `'gosling:'`.
9. **LOW-09 `[BLIND]`** `ui/desktop/src/main/windowChrome.ts:242-246`: `openDirectoryDialog` calls `webContents.executeJavaScript` to read `GOSLING_WORKING_DIR` from renderer instead of main-process state.
10. **LOW-10 `[BLIND]`** `ui/desktop/src/components/GoslingMessage.tsx:221-244`: `areGoslingMessagePropsEqual` custom `React.memo` comparator omits `workspaceId`.
11. **LOW-11 `[SKILL: audit-invariant-sync]`** `ui/desktop/src/acp/adapter/permissions.ts:44-50`, `ToolApprovalButtons.tsx:302-318`: Gates both `allow_folder_for_session` and `always_allow_folder` buttons solely on `allow_folder_for_session` option presence.

---

## 6. Notable Verified Holding Controls (Non-Findings)

To keep this audit balanced and grounded, the following controls were explicitly inspected and verified sound in current source:
- **SQLite pool & schema safety** (`pool_lifecycle.rs`, `migrations.rs`): WAL + `busy_timeout(30s)` + cross-process `.sessions-init.lock` + `BEGIN IMMEDIATE` migrations + refusal of future schema versions.
- **Interrupted tool-operation recovery** (`tool_operations.rs:407-566`): Atomically checks OS PID liveness and active turn lease before marking interrupted calls `in_doubt` (`retryable: false`).
- **Host-enforced plan lifecycle storage** (`plans.rs`, `plan_storage.rs`): `BEGIN IMMEDIATE`, idle/unarchived guards, CAS on status/generation/active revision, and source/scope hash binding.
- **Generated SDK parity** (`crates/gosling-sdk-types` ↔ `ui/sdk/src/generated/types.gen.ts`): Zero drift across `#[custom_method(...)]` and unit-variant enums.
- **SMTP duplicate-send protection & atomic mail store** (`mail/store.rs`, `mail/mod.rs:1221-1255`): Atomic `NamedTempFile` + dir `fsync` writes, and pre-SMTP uncertain-outcome persistence + draft clear.
- **Desktop `atomicJsonStore` & `backendProcessRegistry`**: `wx` temp + `fsync` + rename + dir `fsync` + corrupt quarantine; PID/identity verification before reclaiming orphaned backends.
- **Repo agent frontmatter stripping** (`summon/delegation.rs:355-372`): Non-global `.gosling/agents/*.md` files have `capabilities` stripped.

---

## 7. Prioritized Remediation Roadmap

### Wave 1 — Immediate Containment & Boundary Closures (P0: Critical + High Boundary/Auth Bugs)
1. **Desktop IPC Containment (`CRIT-01`, `CRIT-02`, `HIGH-21`, `HIGH-22`, `HIGH-23`, `HIGH-24`):**
   - Block `archiveFolder` in `setSetting`; enforce `!isOverlyBroadRoot && !isSensitiveDirectory` in `grantSelectedPath` and `grantLaunchDirectory`.
   - Prevent `setArtifactRoutingConfig` from self-minting `artifactFiles` outside `approvedRoots`.
   - Harden `openDirectoryInExplorer` (`isDirectory()`), `openArtifactFile` (non-executable allowlist), `gitIpc.ts` (`gitArgs` + `core.hooksPath=/dev/null`), `setSessionRecoveryActive` (`assertRendererFileAccess`), and `backendCertificateTrust.ts` (`hostname:port` + no silent external TOFU).
2. **Rust Agent Delegation & Inspection Parity (`CRIT-03`, `CRIT-04`, `CRIT-05`, `HIGH-04`, `HIGH-06`, `HIGH-07`):**
   - Route `CodeModeNested` callbacks through `Agent` tool inspection/hooks/ledger (failing closed on `RequireApproval` and denying `NeverAllow`).
   - Extract one shared subagent boundary-inheritance helper for both `summon` and `orchestrator`.
   - Lock down `orchestrator` (`send_message`/`interrupt_agent`/`view_session` ownership, mode, non-subagent, strip `orchestrator` from children, bounded `max_turns` + timeout).
   - Pass `(Some(session_id), working_dir, container)` in `ext_manager::manage_extensions`.
   - Fix `apply_tool_annotations` (never relax `NeverAllow`) and `map_permission_response` (never widen `AllowOnce` → `AllowAlways`).
3. **ACP Secret & Namespace Isolation (`HIGH-11`, `HIGH-12`):**
   - Stop `on_config_read(..., is_secret: false)` from reading arbitrary `std::env::var`.
   - Propagate `Paths::scope(agent.runtime_paths.clone(), ...)` into `connect_to` and all `cx.spawn` dispatch tasks.
4. **MCP SSRF & Local Filesystem Safety (`HIGH-16`, `HIGH-17`, `HIGH-18`):**
   - Manual redirect validation + streaming byte cap in `web_scrape`; private `tempfile` in Linux `computer_control`; `symlink_metadata` check in `resolve_document_path`.

### Wave 2 — Reliability, Fail-Safe Recovery & Crash Prevention (P1: Remaining Highs)
1. **Core Agent & Hooks (`HIGH-01`, `HIGH-02`, `HIGH-03`, `HIGH-05`, `HIGH-08`, `HIGH-09`, `HIGH-10`):**
   - Emit `planning_denials` responses in `reply_stream.rs:1030`.
   - Preserve ML classifier enabled flags on init failure so `SecurityManager` fails closed.
   - Honor `CancellationToken` in approval and frontend tool waits.
   - Reject Deno promises on `CallToolResult::is_error == Some(true)`.
   - Surface non-2 hook failures in `emit_blocking` and isolate hook process groups.
   - Reset/re-bind credential profiles on cross-provider session handoff.
2. **Persistence & Config Resilience (`HIGH-13`, `HIGH-14`, `HIGH-15`):**
   - Add `pending_apply` / reconcile support to `restore_output_revision` (removing permanent lockout).
   - Decouple `GOSLING_COMPACTION_HISTORY_POLICY` validation from `SessionStorage::pool()` init.
   - Reject/quarantine truncated or non-mapping `secrets.yaml` instead of clobbering.
3. **Providers, SDK & UI Reliability (`HIGH-19`, `HIGH-20`, `HIGH-25`–`HIGH-32`):**
   - Replace panicking `rmcp::model::object()` calls in Snowflake/Anthropic/Bedrock/Google formatters.
   - Add timeout + `kill_on_drop` + lock discipline to `azureauth.rs`.
   - Fix `ui/sdk/src/http-stream.ts` SSE stream termination and handshake coalescing.
   - Guard hidden `BaseChat`/`SearchView` instances on `isActiveSession`, render `prompt` in `ToolCallConfirmation`, fix `McpAppRenderer` ref keying & `BLOCKED_PROTOCOLS`.
   - Queue `pendingPermission`, preserve extension configs, and scope `Ctrl+C` to non-overlay state in `ui/text`.

### Wave 3 — Hardening, Atomicity & Polish (P2: Mediums & Lows)
1. **Process & Stream Bounding (`MED-01`, `MED-10`, `MED-18`, `MED-19`, `MED-22`, `MED-23`, `MED-26`):** Uniform `ExtensionProcessGroup` + `kill_on_drop` + timeouts across CLI providers, `computer_control`, `subagent_handler`, `oauth.rs`, and `mcp_app_proxy`; `LinesCodec::new_with_max_length` across all HTTP providers; `spawn_blocking` + caps for `developer::tree`.
2. **State & Durability Hygiene (`MED-04`–`MED-08`, `MED-11`–`MED-17`, `MED-24`, `MED-25`):** Turn-lease guards on session truncate/handoff; `redact_extension_env_values` in full diagnostics; SQL search term caps & `ESCAPE`; keyring half-open circuit breaker + unified secret lock file; atomic Desktop writes + temp cleanup; `mail` revision bumping + draft digest + full preview; `update_gosling_mode` provider-first ordering.
3. **Desktop & Ink Polish (`MED-27`–`MED-39`, `LOW-01`–`LOW-11`):** Launcher navigation guards, audio-only/origin-checked media permission handler, unconditional `cleanupAll()` on shutdown, `githubUpdater` integrity & semver checks, `O_NOFOLLOW | O_NONBLOCK` on `readFile`, Ink chrome height budgets and width clamping.

---

## 8. Validation & Evidence Limits

- All 87 findings were derived from static source reading at commit `e73acf827` and are backed by exact file paths and line numbers.
- No tests, linters, builds, or live runtime harnesses were executed during this read-only audit; runtime manifestation of race/leak findings (`Potential`/`Likely`) should be paired with targeted regression tests during Wave 1–3 repairs.
- Per `AGENTS.md`, any subsequent code repairs should run `cargo fmt`, targeted `cargo test -p <crate>`, `cargo clippy --all-targets -- -D warnings`, and `cd ui/desktop && pnpm run typecheck && pnpm test`.
