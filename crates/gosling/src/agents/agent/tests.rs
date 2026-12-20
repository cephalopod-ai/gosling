//! Regression coverage for the agent compatibility facade.
//!
//! Maintainers: keep behavior tests at their original module path.
//! Clients: no production API or runtime behavior is defined here.

use super::*;
use crate::permission::permission_confirmation::PrincipalType;
use crate::plugins::discovery::{DiscoveredPlugin, PluginScope};
use crate::providers::base::{stream_from_single_message, MessageStream, PermissionRouting};
use crate::session::session_manager::SessionType;
use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
use rmcp::model::Tool;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;

#[test]
fn auto_compaction_message_describes_proportional_reduction() {
    let usage = ContextUsageSnapshot {
        context_limit: 1_000,
        current_tokens: 810,
        last_request_tokens: Some(790),
        estimated_tokens: 810,
    };
    let plan = AutoCompactionPlan {
        threshold: 0.8,
        reduction: 0.25,
        target_tokens: Some(600),
        tokens_to_remove: Some(210),
    };

    assert!(auto_compaction_started_message(&usage, &plan)
        .contains("toward 600 tokens (60.0%; removing 25% of threshold usage)"));
}

// GSL-PT-20260912-F-6: 174777 -> 174859 tokens was reported as "Compaction complete".
#[test]
fn auto_compaction_completion_does_not_claim_success_without_reduction() {
    let usage = ContextUsageSnapshot {
        context_limit: 1_000,
        current_tokens: 810,
        last_request_tokens: Some(790),
        estimated_tokens: 810,
    };
    let plan = AutoCompactionPlan {
        threshold: 0.8,
        reduction: 0.25,
        target_tokens: Some(600),
        tokens_to_remove: Some(210),
    };

    let grew = auto_compaction_completed_message(&usage, 812, 0, &plan);
    assert!(grew.starts_with("Compaction finished but did not reduce the active context"));
    assert!(grew.contains("812 / 1000 tokens (81.2%)"));

    assert!(auto_compaction_completed_message(&usage, 590, 0, &plan)
        .starts_with("Compaction complete: active context is now estimated at 590"));
}

// GSL-PT-20260927-B10 / S06: the figure includes the system prompt and tool
// definitions, and says how much of it they are so it can be matched against
// the conversation-only Context History estimate.
#[test]
fn auto_compaction_completion_names_the_request_overhead() {
    let usage = ContextUsageSnapshot {
        context_limit: 8_000,
        current_tokens: 8_642,
        last_request_tokens: Some(4_600),
        estimated_tokens: 8_642,
    };
    let plan = AutoCompactionPlan {
        threshold: 0.8,
        reduction: 0.15,
        target_tokens: Some(5_440),
        tokens_to_remove: Some(3_202),
    };

    assert_eq!(
        auto_compaction_completed_message(&usage, 5_053, 4_500, &plan),
        "Compaction complete: active context is now estimated at 5053 / 8000 tokens (63.2%), including 4500 tokens of system prompt and tool definitions. It started at 8642 tokens; the raw-context target was 5440 tokens."
    );
}

#[test]
fn resolve_use_login_shell_path_defaults_by_platform() {
    assert!(resolve_use_login_shell_path(
        None,
        &GoslingPlatform::GoslingDesktop
    ));
    assert!(!resolve_use_login_shell_path(
        None,
        &GoslingPlatform::GoslingCli
    ));
}

#[test]
fn resolve_use_login_shell_path_explicit_overrides_platform() {
    assert!(resolve_use_login_shell_path(
        Some(true),
        &GoslingPlatform::GoslingCli
    ));
    assert!(!resolve_use_login_shell_path(
        Some(false),
        &GoslingPlatform::GoslingDesktop
    ));
}

fn needs_approval_fixture() -> (PermissionCheckResult, HashMap<String, Message>) {
    let request = ToolRequest {
        id: "req-1".to_string(),
        tool_call: Ok(CallToolRequestParams::new("shell").with_arguments(rmcp::object!({}))),
        metadata: None,
        tool_meta: None,
    };
    let permission_check_result = PermissionCheckResult {
        approved: vec![],
        needs_approval: vec![request],
        denied: vec![],
    };
    let mut request_to_response_map = HashMap::new();
    request_to_response_map.insert("req-1".to_string(), Message::user().with_generated_id());
    (permission_check_result, request_to_response_map)
}

#[test]
fn redirect_unapprovable_subagent_requests_denies_in_auto_mode_subagent() {
    let (mut permission_check_result, mut request_to_response_map) = needs_approval_fixture();

    Agent::redirect_unapprovable_subagent_requests(
        GoslingMode::Auto,
        SessionType::SubAgent,
        &mut permission_check_result,
        &mut request_to_response_map,
    );

    assert!(
        permission_check_result.needs_approval.is_empty(),
        "the unanswerable approval request must be drained, not left to hang"
    );
    let response = request_to_response_map
        .get("req-1")
        .expect("response entry must still exist");
    let has_error_tool_response = response.content.iter().any(|c| match c {
        MessageContent::ToolResponse(r) => matches!(
            &r.tool_result,
            Ok(result) if r.id == "req-1" && result.is_error == Some(true)
        ),
        _ => false,
    });
    assert!(
        has_error_tool_response,
        "a synthesized error tool response must be written instead of hanging"
    );
}

#[test]
fn chat_mode_tool_skip_is_an_error_result() {
    let request = ToolRequest {
        id: "req-chat".to_string(),
        tool_call: Ok(CallToolRequestParams::new("shell")),
        metadata: None,
        tool_meta: None,
    };
    let mut responses = HashMap::from([(request.id.clone(), Message::user().with_generated_id())]);

    Agent::record_chat_mode_tool_skip(&request, &mut responses);

    assert!(responses[&request.id]
        .content
        .iter()
        .any(|content| match content {
            MessageContent::ToolResponse(response) => {
                response
                    .tool_result
                    .as_ref()
                    .is_ok_and(|result| result.is_error == Some(true))
            }
            _ => false,
        }));
}

#[test]
fn redirect_unapprovable_subagent_requests_leaves_top_level_auto_mode_untouched() {
    let (mut permission_check_result, mut request_to_response_map) = needs_approval_fixture();

    Agent::redirect_unapprovable_subagent_requests(
        GoslingMode::Auto,
        SessionType::User,
        &mut permission_check_result,
        &mut request_to_response_map,
    );

    assert_eq!(
        permission_check_result.needs_approval.len(),
        1,
        "a top-level (non-subagent) session can answer its own approval prompt"
    );
}

#[test]
fn redirect_unapprovable_subagent_requests_leaves_non_auto_subagent_untouched() {
    let (mut permission_check_result, mut request_to_response_map) = needs_approval_fixture();

    Agent::redirect_unapprovable_subagent_requests(
        GoslingMode::SmartApprove,
        SessionType::SubAgent,
        &mut permission_check_result,
        &mut request_to_response_map,
    );

    assert_eq!(permission_check_result.needs_approval.len(), 1);
}

struct ActionRequiredProvider {
    handled: tokio::sync::Mutex<Vec<(String, PermissionConfirmation)>>,
}

impl ActionRequiredProvider {
    fn new() -> Self {
        Self {
            handled: tokio::sync::Mutex::new(Vec::new()),
        }
    }
}

impl std::fmt::Debug for ActionRequiredProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionRequiredProvider").finish()
    }
}

#[async_trait::async_trait]
impl crate::providers::base::Provider for ActionRequiredProvider {
    fn get_name(&self) -> &str {
        "test-action-required"
    }
    async fn stream(
        &self,
        _: &gosling_providers::model::ModelConfig,
        _: &str,
        _: &[crate::conversation::message::Message],
        _: &[rmcp::model::Tool],
    ) -> Result<crate::providers::base::MessageStream, ProviderError> {
        unimplemented!()
    }
    fn permission_routing(&self) -> PermissionRouting {
        PermissionRouting::ActionRequired
    }
    async fn handle_permission_confirmation(
        &self,
        request_id: &str,
        confirmation: &PermissionConfirmation,
    ) -> bool {
        self.handled
            .lock()
            .await
            .push((request_id.to_string(), confirmation.clone()));
        request_id == "known"
    }
}

#[tokio::test]
async fn test_handle_confirmation_routes_to_provider() {
    let agent = Agent::new();
    let provider = Arc::new(ActionRequiredProvider::new());
    *agent.extension_manager.get_provider().lock().await =
        Some(provider.clone() as Arc<dyn crate::providers::base::Provider>);

    // Known request_id → provider handles it, confirmation_router NOT called
    agent
        .handle_confirmation(
            "known".to_string(),
            PermissionConfirmation {
                principal_type: PrincipalType::Tool,
                permission: crate::permission::Permission::AllowOnce,
            },
        )
        .await;
    assert_eq!(provider.handled.lock().await.len(), 1);

    // Unknown request_id → provider returns false, falls through to confirmation_router
    // Register first so deliver() has somewhere to send
    let rx = agent
        .tool_confirmation_router
        .register("unknown".to_string())
        .await;
    agent
        .handle_confirmation(
            "unknown".to_string(),
            PermissionConfirmation {
                principal_type: PrincipalType::Tool,
                permission: crate::permission::Permission::DenyOnce,
            },
        )
        .await;
    assert_eq!(provider.handled.lock().await.len(), 2);
    // Verify the fallthrough went to confirmation_router
    let conf = rx.await.unwrap();
    assert_eq!(conf.permission, crate::permission::Permission::DenyOnce);
}

#[tokio::test]
async fn test_handle_confirmation_noop_provider() {
    let agent = Agent::new();
    // No provider set → Noop routing, goes straight to confirmation_router
    // Register first so deliver() has somewhere to send
    let rx = agent
        .tool_confirmation_router
        .register("any".to_string())
        .await;
    agent
        .handle_confirmation(
            "any".to_string(),
            PermissionConfirmation {
                principal_type: PrincipalType::Tool,
                permission: crate::permission::Permission::AllowOnce,
            },
        )
        .await;

    let conf = rx.await.unwrap();
    assert_eq!(conf.permission, crate::permission::Permission::AllowOnce);
}

const ALWAYS_BLOCK_SCRIPT: &str = r#"#!/bin/sh
echo blocked >> "$PLUGIN_ROOT/hook.log"
echo "always block" >&2
exit 2
"#;

const ALTERNATE_BLOCK_ALLOW_SCRIPT: &str = r#"#!/bin/sh
count_file="$PLUGIN_ROOT/count"
count=0
if [ -f "$count_file" ]; then
  count=$(cat "$count_file")
fi
count=$((count + 1))
echo "$count" > "$count_file"
echo "$count" >> "$PLUGIN_ROOT/hook.log"
if [ $((count % 2)) -eq 1 ]; then
  echo "block $count" >&2
  exit 2
fi
exit 0
"#;

const RECORD_PAYLOAD_SCRIPT: &str = r#"#!/bin/sh
cat > "$PLUGIN_ROOT/payload.json"
exit 0
"#;

const PRE_TOOL_BLOCK_SCRIPT: &str = r#"#!/bin/sh
echo "path denied" >&2
exit 2
"#;

struct PreToolHookTestEnv {
    temp_dir: TempDir,
    plugin_dir: PathBuf,
}

impl PreToolHookTestEnv {
    fn new(script: &str) -> Result<Self> {
        let temp_dir = tempfile::tempdir()?;
        let plugin_dir = temp_dir.path().join("pre-tool-blocker");
        std::fs::create_dir_all(plugin_dir.join("hooks"))?;
        std::fs::write(
            plugin_dir.join("hooks/hooks.json"),
            r#"{
  "hooks": {
    "PreToolUse": [
      {
        "hooks": [
          { "type": "command", "command": "sh ${PLUGIN_ROOT}/block.sh" }
        ]
      }
    ]
  }
}
"#,
        )?;
        std::fs::write(plugin_dir.join("block.sh"), script)?;

        Ok(Self {
            temp_dir,
            plugin_dir,
        })
    }

    fn hook_manager(&self) -> crate::hooks::HookManager {
        crate::hooks::HookManager::from_plugins_for_test(vec![DiscoveredPlugin {
            name: "pre-tool-blocker".into(),
            root: self.plugin_dir.clone(),
            scope: PluginScope::Project,
        }])
    }

    fn data_dir(&self) -> PathBuf {
        self.temp_dir.path().join("data")
    }

    fn work_dir(&self) -> PathBuf {
        self.temp_dir.path().join("work")
    }

    fn hook_invocations(&self) -> usize {
        std::fs::read_to_string(self.plugin_dir.join("hook.log"))
            .unwrap_or_default()
            .lines()
            .count()
    }
}

struct StopHookTestEnv {
    temp_dir: TempDir,
    hook_log: PathBuf,
    payload_path: PathBuf,
}

impl StopHookTestEnv {
    fn new(script: &str) -> Result<Self> {
        let temp_dir = tempfile::tempdir()?;
        let plugin_dir = temp_dir.path().join("stop-blocker");
        std::fs::create_dir_all(plugin_dir.join("hooks"))?;
        std::fs::write(
            plugin_dir.join("hooks/hooks.json"),
            r#"{
  "hooks": {
    "Stop": [
      {
        "hooks": [
          { "type": "command", "command": "sh ${PLUGIN_ROOT}/block.sh" }
        ]
      }
    ]
  }
}
"#,
        )?;
        std::fs::write(plugin_dir.join("block.sh"), script)?;

        Ok(Self {
            temp_dir,
            hook_log: plugin_dir.join("hook.log"),
            payload_path: plugin_dir.join("payload.json"),
        })
    }

    fn hook_manager(&self) -> crate::hooks::HookManager {
        crate::hooks::HookManager::from_plugins_for_test(vec![DiscoveredPlugin {
            name: "stop-blocker".into(),
            root: self.temp_dir.path().join("stop-blocker"),
            scope: PluginScope::Project,
        }])
    }

    fn data_dir(&self) -> PathBuf {
        self.temp_dir.path().join("data")
    }

    fn hook_invocations(&self) -> usize {
        std::fs::read_to_string(&self.hook_log)
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn stop_payload(&self) -> Result<Value> {
        let payload = std::fs::read_to_string(&self.payload_path)?;
        Ok(serde_json::from_str(&payload)?)
    }
}

struct SessionStartHookTestEnv {
    temp_dir: TempDir,
    hook_log: PathBuf,
}

impl SessionStartHookTestEnv {
    fn new() -> Result<Self> {
        let temp_dir = tempfile::tempdir()?;
        let plugin_dir = temp_dir.path().join("session-start");
        std::fs::create_dir_all(plugin_dir.join("hooks"))?;
        std::fs::write(
            plugin_dir.join("hooks/hooks.json"),
            r#"{
  "hooks": {
    "SessionStart": [
      {
        "hooks": [
          { "type": "command", "command": "sh ${PLUGIN_ROOT}/start.sh" }
        ]
      }
    ]
  }
}
"#,
        )?;
        std::fs::write(
            plugin_dir.join("start.sh"),
            r#"#!/bin/sh
echo start >> "$PLUGIN_ROOT/hook.log"
"#,
        )?;

        Ok(Self {
            temp_dir,
            hook_log: plugin_dir.join("hook.log"),
        })
    }

    fn hook_manager(&self) -> crate::hooks::HookManager {
        crate::hooks::HookManager::from_plugins_for_test(vec![DiscoveredPlugin {
            name: "session-start".into(),
            root: self.temp_dir.path().join("session-start"),
            scope: PluginScope::Project,
        }])
    }

    fn data_dir(&self) -> PathBuf {
        self.temp_dir.path().join("data")
    }

    fn hook_invocations(&self) -> usize {
        std::fs::read_to_string(&self.hook_log)
            .unwrap_or_default()
            .lines()
            .count()
    }
}

struct UserPromptHookTestEnv {
    temp_dir: TempDir,
    hook_log: PathBuf,
}

impl UserPromptHookTestEnv {
    fn new() -> Result<Self> {
        let temp_dir = tempfile::tempdir()?;
        let plugin_dir = temp_dir.path().join("user-prompt");
        std::fs::create_dir_all(plugin_dir.join("hooks"))?;
        std::fs::write(
            plugin_dir.join("hooks/hooks.json"),
            r#"{
  "hooks": {
    "UserPromptSubmit": [
      {
        "hooks": [
          { "type": "command", "command": "sh ${PLUGIN_ROOT}/record.sh" }
        ]
      }
    ]
  }
}
"#,
        )?;
        std::fs::write(
            plugin_dir.join("record.sh"),
            r#"#!/bin/sh
echo prompt >> "$PLUGIN_ROOT/hook.log"
"#,
        )?;
        Ok(Self {
            temp_dir,
            hook_log: plugin_dir.join("hook.log"),
        })
    }

    fn hook_manager(&self) -> crate::hooks::HookManager {
        crate::hooks::HookManager::from_plugins_for_test(vec![DiscoveredPlugin {
            name: "user-prompt".into(),
            root: self.temp_dir.path().join("user-prompt"),
            scope: PluginScope::Project,
        }])
    }

    fn data_dir(&self) -> PathBuf {
        self.temp_dir.path().join("data")
    }

    fn hook_invocations(&self) -> usize {
        std::fs::read_to_string(&self.hook_log)
            .unwrap_or_default()
            .lines()
            .count()
    }
}

struct PlanningHooksTestEnv {
    temp_dir: TempDir,
    hook_log: PathBuf,
}

impl PlanningHooksTestEnv {
    fn new() -> Result<Self> {
        let temp_dir = tempfile::tempdir()?;
        let plugin_dir = temp_dir.path().join("planning-hooks");
        std::fs::create_dir_all(plugin_dir.join("hooks"))?;
        std::fs::write(
            plugin_dir.join("hooks/hooks.json"),
            r#"{
  "hooks": {
    "SessionStart": [
      { "hooks": [{ "type": "command", "command": "sh ${PLUGIN_ROOT}/record.sh" }] }
    ],
    "SessionEnd": [
      { "hooks": [{ "type": "command", "command": "sh ${PLUGIN_ROOT}/record.sh" }] }
    ],
    "UserPromptSubmit": [
      { "hooks": [{ "type": "command", "command": "sh ${PLUGIN_ROOT}/record.sh" }] }
    ],
    "PreToolUse": [
      { "hooks": [{ "type": "command", "command": "sh ${PLUGIN_ROOT}/record.sh" }] }
    ],
    "PostToolUse": [
      { "hooks": [{ "type": "command", "command": "sh ${PLUGIN_ROOT}/record.sh" }] }
    ],
    "PostToolUseFailure": [
      { "hooks": [{ "type": "command", "command": "sh ${PLUGIN_ROOT}/record.sh" }] }
    ],
    "BeforeReadFile": [
      { "hooks": [{ "type": "command", "command": "sh ${PLUGIN_ROOT}/record.sh" }] }
    ],
    "BeforeShellExecution": [
      { "hooks": [{ "type": "command", "command": "sh ${PLUGIN_ROOT}/record.sh" }] }
    ],
    "AfterShellExecution": [
      { "matcher": "^curl ", "hooks": [{ "type": "command", "command": "sh ${PLUGIN_ROOT}/record.sh" }] }
    ],
    "Stop": [
      { "hooks": [{ "type": "command", "command": "sh ${PLUGIN_ROOT}/record.sh" }] }
    ]
  }
}
"#,
        )?;
        std::fs::write(
            plugin_dir.join("record.sh"),
            "#!/bin/sh\necho invoked >> \"$PLUGIN_ROOT/hook.log\"\n",
        )?;
        Ok(Self {
            temp_dir,
            hook_log: plugin_dir.join("hook.log"),
        })
    }

    fn hook_manager(&self) -> crate::hooks::HookManager {
        crate::hooks::HookManager::from_plugins_for_test(vec![DiscoveredPlugin {
            name: "planning-hooks".into(),
            root: self.temp_dir.path().join("planning-hooks"),
            scope: PluginScope::Project,
        }])
    }

    fn data_dir(&self) -> PathBuf {
        self.temp_dir.path().join("data")
    }

    fn hook_invocations(&self) -> usize {
        std::fs::read_to_string(&self.hook_log)
            .unwrap_or_default()
            .lines()
            .count()
    }
}

struct CountingTextProvider {
    call_count: AtomicUsize,
    system_prompts: tokio::sync::Mutex<Vec<String>>,
}

impl CountingTextProvider {
    fn new() -> Self {
        Self {
            call_count: AtomicUsize::new(0),
            system_prompts: tokio::sync::Mutex::new(Vec::new()),
        }
    }

    fn call_count(&self) -> usize {
        self.call_count.load(Ordering::SeqCst)
    }

    async fn system_prompts(&self) -> Vec<String> {
        self.system_prompts.lock().await.clone()
    }
}

#[async_trait::async_trait]
impl crate::providers::base::Provider for CountingTextProvider {
    async fn stream(
        &self,
        _model_config: &gosling_providers::model::ModelConfig,
        system_prompt: &str,
        _messages: &[Message],
        _tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        self.system_prompts
            .lock()
            .await
            .push(system_prompt.to_string());
        let call = self.call_count.fetch_add(1, Ordering::SeqCst);
        let message = Message::assistant().with_text(format!("provider response {call}"));
        let usage = ProviderUsage::new("mock-model".to_string(), Usage::default());
        Ok(stream_from_single_message(message, usage))
    }

    fn get_name(&self) -> &str {
        "counting-text"
    }
}

struct CompactionBoundaryProvider {
    compaction_calls: AtomicUsize,
    agent_turn_calls: AtomicUsize,
}

impl CompactionBoundaryProvider {
    fn new() -> Self {
        Self {
            compaction_calls: AtomicUsize::new(0),
            agent_turn_calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait::async_trait]
impl crate::providers::base::Provider for CompactionBoundaryProvider {
    async fn stream(
        &self,
        _model_config: &gosling_providers::model::ModelConfig,
        system_prompt: &str,
        _messages: &[Message],
        _tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        let message = if system_prompt.starts_with("## Task Context") {
            self.compaction_calls.fetch_add(1, Ordering::SeqCst);
            Message::assistant().with_text("Compacted planning history.")
        } else {
            self.agent_turn_calls.fetch_add(1, Ordering::SeqCst);
            Message::assistant().with_text("PLANNING_POLICY_WAS_LOST")
        };
        let usage = ProviderUsage::new("mock-model".to_string(), Usage::default());
        Ok(stream_from_single_message(message, usage))
    }

    fn get_name(&self) -> &str {
        "compaction-boundary"
    }

    async fn get_context_limit(
        &self,
        _model_config: &gosling_providers::model::ModelConfig,
    ) -> Result<usize, ProviderError> {
        Ok(1_000)
    }
}

struct UnavailablePlanningProvider {
    call_count: AtomicUsize,
}

#[async_trait::async_trait]
impl crate::providers::base::Provider for UnavailablePlanningProvider {
    async fn stream(
        &self,
        _model_config: &gosling_providers::model::ModelConfig,
        _system_prompt: &str,
        _messages: &[Message],
        _tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        Err(ProviderError::RequestFailed(
            "The requested model is not supported".to_string(),
        ))
    }

    fn get_name(&self) -> &str {
        "unavailable-planning"
    }
}

struct ReviewThenTrailingProvider {
    call_count: AtomicUsize,
    review_arguments: tokio::sync::Mutex<Option<rmcp::model::JsonObject>>,
}

impl ReviewThenTrailingProvider {
    fn new() -> Self {
        Self {
            call_count: AtomicUsize::new(0),
            review_arguments: tokio::sync::Mutex::new(None),
        }
    }

    async fn set_review_arguments(&self, snapshot: &crate::session::PlanSnapshot) {
        let revision = snapshot
            .active_revision
            .as_ref()
            .expect("review test requires an active revision");
        *self.review_arguments.lock().await = Some(rmcp::object!({
            "generation": snapshot.plan.generation,
            "revisionId": revision.id,
            "revisionSha256": revision.content_sha256,
        }));
    }
}

#[async_trait::async_trait]
impl crate::providers::base::Provider for ReviewThenTrailingProvider {
    async fn stream(
        &self,
        _model_config: &gosling_providers::model::ModelConfig,
        _system_prompt: &str,
        _messages: &[Message],
        _tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        let arguments = self.review_arguments.lock().await.clone().ok_or_else(|| {
            ProviderError::ExecutionError("review arguments were not configured".to_string())
        })?;
        let usage = ProviderUsage::new("mock-model".to_string(), Usage::default());
        Ok(Box::pin(futures::stream::iter(vec![
            Ok((
                Some(Message::assistant().with_tool_request(
                    "review-call",
                    Ok(CallToolRequestParams::new("plan_request_review").with_arguments(arguments)),
                )),
                None,
            )),
            Ok((
                Some(Message::assistant().with_text("POST_REVIEW_OUTPUT_MUST_NOT_APPEAR")),
                Some(usage),
            )),
        ])))
    }

    fn get_name(&self) -> &str {
        "review-then-trailing"
    }
}

struct ProviderOwnedToolRuntime {
    call_count: AtomicUsize,
}

impl ProviderOwnedToolRuntime {
    fn new() -> Self {
        Self {
            call_count: AtomicUsize::new(0),
        }
    }

    fn call_count(&self) -> usize {
        self.call_count.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl crate::providers::base::Provider for ProviderOwnedToolRuntime {
    async fn stream(
        &self,
        _model_config: &gosling_providers::model::ModelConfig,
        _system_prompt: &str,
        _messages: &[Message],
        _tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        unreachable!("planning must reject a provider-owned runtime before streaming")
    }

    fn get_name(&self) -> &str {
        "provider-owned-test-runtime"
    }

    fn executes_tools_outside_gosling(&self) -> bool {
        true
    }
}

struct ChunkedTextProvider;

#[async_trait::async_trait]
impl crate::providers::base::Provider for ChunkedTextProvider {
    async fn stream(
        &self,
        _model_config: &gosling_providers::model::ModelConfig,
        _system_prompt: &str,
        _messages: &[Message],
        _tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        let usage = ProviderUsage::new("mock-model".to_string(), Usage::default());
        Ok(Box::pin(futures::stream::iter(vec![
            Ok((Some(Message::assistant().with_text("streamed ")), None)),
            Ok((
                Some(Message::assistant().with_text("assistant reply")),
                Some(usage),
            )),
        ])))
    }

    fn get_name(&self) -> &str {
        "chunked-text"
    }
}

/// Takes steers mid-stream the way the Claude Code CLI does: its reply waits
/// until a message is delivered, then answers it under a new message id.
#[derive(Default)]
struct MidTurnProvider {
    calls: AtomicUsize,
    delivered: Arc<tokio::sync::Mutex<Vec<String>>>,
    arrived: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl crate::providers::base::Provider for MidTurnProvider {
    async fn stream(
        &self,
        _model_config: &gosling_providers::model::ModelConfig,
        _system_prompt: &str,
        _messages: &[Message],
        _tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let delivered = Arc::clone(&self.delivered);
        let arrived = Arc::clone(&self.arrived);
        Ok(Box::pin(async_stream::stream! {
            yield Ok((Some(Message::assistant().with_id("before").with_text("Working.")), None));
            arrived.notified().await;
            let answer = format!("You asked: {}", delivered.lock().await.join(" "));
            let usage = ProviderUsage::new("mock-model".to_string(), Usage::default());
            yield Ok((Some(Message::assistant().with_id("after").with_text(answer)), Some(usage)));
        }))
    }

    fn get_name(&self) -> &str {
        "mid-turn"
    }

    fn accepts_mid_turn_messages(&self) -> bool {
        true
    }

    async fn deliver_mid_turn_message(&self, message: &Message) -> bool {
        self.delivered.lock().await.push(message.as_concat_text());
        self.arrived.notify_one();
        true
    }
}

struct RefusingProvider {
    call_count: AtomicUsize,
}

#[derive(Default)]
struct ModeRecordingProvider {
    pending_change: Option<(tokio::sync::Notify, tokio::sync::Notify)>,
    updates: tokio::sync::Mutex<Vec<(String, GoslingMode)>>,
}

#[async_trait::async_trait]
impl crate::providers::base::Provider for ModeRecordingProvider {
    async fn stream(
        &self,
        _model_config: &gosling_providers::model::ModelConfig,
        _system_prompt: &str,
        _messages: &[Message],
        _tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        unimplemented!()
    }

    fn get_name(&self) -> &str {
        "mode-recording"
    }

    async fn update_mode(&self, session_id: &str, mode: GoslingMode) -> Result<(), ProviderError> {
        self.updates
            .lock()
            .await
            .push((session_id.to_string(), mode));
        if mode == GoslingMode::SmartApprove {
            if let Some((started, resume)) = &self.pending_change {
                started.notify_one();
                resume.notified().await;
            }
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::providers::base::Provider for RefusingProvider {
    async fn stream(
        &self,
        _model_config: &gosling_providers::model::ModelConfig,
        _system_prompt: &str,
        _messages: &[Message],
        _tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        Ok(Box::pin(futures::stream::once(async {
            Err(ProviderError::Refusal {
                details: "This request was declined.".to_string(),
                category: Some("cyber".to_string()),
            })
        })))
    }

    fn get_name(&self) -> &str {
        "refusing"
    }
}

#[tokio::test]
async fn update_provider_propagates_active_mode() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
    let permission_manager = Arc::new(PermissionManager::new(temp_dir.path().to_path_buf()));
    let agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        permission_manager,
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    let session = session_manager
        .create_session(
            PathBuf::default(),
            "mode-propagation".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    let provider = Arc::new(ModeRecordingProvider::default());

    agent
        .update_provider(
            provider.clone(),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;

    assert_eq!(
        provider.updates.lock().await.as_slice(),
        &[(session.id, GoslingMode::Auto)]
    );
    Ok(())
}

#[tokio::test]
async fn authentication_disconnect_blocks_provider_restoration_and_direct_updates() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let sessions = Arc::new(SessionManager::new(directory.path().to_path_buf()));
    let permissions = Arc::new(PermissionManager::new(directory.path().to_path_buf()));
    let agent = Agent::with_config(AgentConfig::new(
        sessions.clone(),
        permissions,
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    let session = sessions
        .create_session(
            directory.path().into(),
            "Auth isolation".into(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    let provider = Arc::new(ModeRecordingProvider::default());
    let model = ModelConfig::new("mock-model");
    agent
        .update_provider(provider.clone(), model.clone(), &session.id)
        .await?;

    let replacement = crate::workspace::CredentialProfile {
        id: "missing-profile".into(),
        name: "Missing".into(),
        provider_or_service_id: "mode-recording".into(),
        ..Default::default()
    };
    assert!(agent
        .set_session_credential_profile(&session.id, Some(replacement), false)
        .await
        .is_err());
    assert_eq!(agent.provider().await?.get_name(), "mode-recording");
    assert!(sessions
        .get_session(&session.id, false)
        .await?
        .credential_profile_id
        .is_none());

    agent
        .set_session_credential_profile(&session.id, None, false)
        .await?;
    let disconnected = sessions.get_session(&session.id, false).await?;
    assert!(
        crate::authentication::session_authentication(&disconnected.extension_data)?
            .provider_disconnected
    );
    assert!(agent.provider().await.is_err());
    assert!(!agent.restore_provider_from_session(&disconnected).await?);
    assert!(agent
        .update_provider(provider, model, &session.id)
        .await
        .is_err());
    assert_eq!(
        disconnected.provider_name.as_deref(),
        Some("mode-recording")
    );
    assert_eq!(disconnected.model_config.unwrap().model_name, "mock-model");
    Ok(())
}

fn frontend_extension(name: &str) -> ExtensionConfig {
    ExtensionConfig::Frontend {
        name: name.to_string(),
        description: String::new(),
        tools: vec![],
        instructions: None,
        bundled: None,
        available_tools: vec![],
    }
}

// GSL-PT-20260927-C03: a config extension the user removed came back on resume.
#[tokio::test]
async fn resume_does_not_restore_a_config_extension_removed_from_the_config() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let config_path = temp_dir.path().join("config.yaml");
    std::fs::write(
        &config_path,
        "extensions:\n  kept:\n    enabled: true\n    type: streamable_http\n    name: kept\n    uri: http://127.0.0.1:9/kept\n",
    )?;
    let config = Config::new_with_file_secrets(&config_path, temp_dir.path().join("secrets.yaml"))?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
    let session = session_manager
        .create_session(
            PathBuf::default(),
            "removed-config-extension".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    let mut extension_data = session.extension_data.clone();
    EnabledExtensionsState::new(vec![
        frontend_extension("client-server"),
        frontend_extension("gone"),
        frontend_extension("kept"),
    ])
    .with_config_keys(vec!["gone".to_string(), "kept".to_string()])
    .to_extension_data(&mut extension_data)?;
    session_manager
        .update(&session.id)
        .extension_data(extension_data)
        .apply()
        .await?;
    let saved = session_manager.get_session(&session.id, false).await?;

    let agent = Arc::new(Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(temp_dir.path().to_path_buf())),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    )));
    let results = agent
        .load_extensions_from_session_with_config(&saved, &config)
        .await;

    let gone = results
        .iter()
        .find(|result| result.name == "gone")
        .expect("the removed extension is reported");
    assert!(!gone.success);
    assert_eq!(
        gone.error.as_deref(),
        Some("Extension 'gone' was removed from your configuration and was not loaded for this session.")
    );
    let mut loaded = agent.list_extensions().await;
    loaded.sort();
    assert_eq!(loaded, vec!["client-server", "kept"]);

    agent.persist_extension_state(&session.id).await?;
    let state = EnabledExtensionsState::from_extension_data(
        &session_manager
            .get_session(&session.id, false)
            .await?
            .extension_data,
    )
    .expect("state saved");
    assert_eq!(state.config_keys, vec!["kept"]);
    assert_eq!(
        state
            .extensions
            .iter()
            .map(|extension| extension.name())
            .collect::<Vec<_>>(),
        vec!["client-server", "kept"]
    );

    agent.remove_extension("kept", &session.id).await?;
    agent
        .add_extension(frontend_extension("kept"), &session.id)
        .await?;
    let state = EnabledExtensionsState::from_extension_data(
        &session_manager
            .get_session(&session.id, false)
            .await?
            .extension_data,
    )
    .expect("state saved");
    assert!(
        state.config_keys.is_empty(),
        "an extension added in the session is session-scoped even under a config entry's name"
    );
    Ok(())
}

#[tokio::test]
async fn starting_an_extension_leaves_saving_the_list_to_the_caller() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
    let agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(temp_dir.path().to_path_buf())),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    let session = session_manager
        .create_session(
            PathBuf::default(),
            "start-then-save".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            Arc::new(CountingTextProvider::new()),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;
    let developer = ExtensionConfig::Platform {
        name: "developer".to_string(),
        description: "Developer tools".to_string(),
        display_name: Some("Developer".to_string()),
        bundled: Some(true),
        available_tools: vec![],
    };

    agent.start_extension(developer, &session.id).await?;
    let started = session_manager.get_session(&session.id, false).await?;
    assert!(EnabledExtensionsState::from_extension_data(&started.extension_data).is_none());

    agent.persist_extension_state(&session.id).await?;
    let saved = session_manager.get_session(&session.id, false).await?;
    let names: Vec<String> = EnabledExtensionsState::from_extension_data(&saved.extension_data)
        .expect("the caller's save records the started extension")
        .extensions
        .iter()
        .map(|config| config.name())
        .collect();
    assert_eq!(names, vec!["developer".to_string()]);
    Ok(())
}

#[tokio::test]
async fn provider_disconnect_waits_for_readers_before_saving_the_account_change() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let sessions = Arc::new(SessionManager::new(directory.path().into()));
    let agent = Agent::with_config(AgentConfig::new(
        sessions.clone(),
        Arc::new(PermissionManager::new(directory.path().into())),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    let session = sessions
        .create_session(
            directory.path().into(),
            "disconnect".into(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    let lease = sessions
        .acquire_session_turn_lease(&session.id, None)
        .await?;
    let original: Arc<dyn Provider> = Arc::new(ModeRecordingProvider::default());
    lease
        .scope(agent.update_provider(original.clone(), ModelConfig::new("model"), &session.id))
        .await?;

    // An extension may hold the shared provider while inspecting it. Cancelling
    // a waiting disconnect must leave both the live and saved account intact.
    let shared = agent.extension_manager.get_provider();
    let reader = shared.lock().await;
    let disconnect = agent.set_session_credential_profile(&session.id, None, false);
    assert!(
        tokio::time::timeout(Duration::from_millis(250), lease.scope(disconnect))
            .await
            .is_err()
    );
    drop(reader);
    let saved = sessions.get_session(&session.id, false).await?;
    assert!(
        !crate::authentication::session_authentication(&saved.extension_data)?
            .provider_disconnected
    );
    assert!(Arc::ptr_eq(&original, &agent.provider().await?));

    lease
        .scope(agent.set_session_credential_profile(&session.id, None, false))
        .await?;
    let saved = sessions.get_session(&session.id, false).await?;
    assert!(
        crate::authentication::session_authentication(&saved.extension_data)?.provider_disconnected
    );
    assert!(agent.provider().await.is_err());
    assert!(shared.lock().await.is_none());
    assert!(!lease.turn_cancel_token().is_cancelled());
    lease.release().await?;
    Ok(())
}

#[tokio::test]
async fn provider_persistence_failure_preserves_live_provider() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
    let agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(temp_dir.path().to_path_buf())),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    let session = session_manager
        .create_session(
            PathBuf::default(),
            "provider-persistence-failure".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            Arc::new(ChunkedTextProvider),
            gosling_providers::model::ModelConfig::new("old-model"),
            &session.id,
        )
        .await?;
    sqlx::query(
        "CREATE TRIGGER fail_session_updates BEFORE UPDATE ON sessions \
             BEGIN SELECT RAISE(FAIL, 'injected update failure'); END",
    )
    .execute(session_manager.storage().pool().await?)
    .await?;

    let result = agent
        .update_provider(
            Arc::new(ModeRecordingProvider::default()),
            gosling_providers::model::ModelConfig::new("new-model"),
            &session.id,
        )
        .await;

    assert!(result.is_err());
    assert_eq!(agent.provider().await?.get_name(), "chunked-text");
    Ok(())
}

#[tokio::test]
async fn provider_switch_rejected_when_it_disagrees_with_pinned_credential_profile() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let workspace_data_dir = tempfile::tempdir()?;
    let workspace_root = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
    let workspace_service = Arc::new(
        crate::workspace::WorkspaceService::initialize(
            workspace_data_dir.path(),
            workspace_root.path(),
        )
        .await?,
    );
    // "ollama" has no required secret fields, so the profile is
    // immediately Configured without touching global secret storage.
    let profile = workspace_service
        .create_profile(
            "Local Ollama".to_string(),
            "ollama".to_string(),
            crate::workspace::CredentialAuthKind::Local,
            std::collections::BTreeMap::new(),
            Vec::new(),
        )
        .await?;
    assert_eq!(
        profile.status,
        crate::workspace::CredentialProfileStatus::Configured
    );

    let agent = Agent::with_config(
        AgentConfig::new(
            session_manager.clone(),
            Arc::new(PermissionManager::new(temp_dir.path().to_path_buf())),
            GoslingMode::Auto,
            true,
            GoslingPlatform::GoslingCli,
        )
        .with_workspace_service(workspace_service),
    );
    let session = session_manager
        .create_session(
            PathBuf::default(),
            "pinned-credential-mismatch".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    session_manager
        .update(&session.id)
        .workspace_snapshot(
            "workspace-id".to_string(),
            "Workspace".to_string(),
            Some(profile.id.clone()),
            Some(profile.name.clone()),
            None,
            crate::workspace::WorkspaceSessionContext::default(),
        )
        .apply()
        .await?;

    let result = agent
        .recreate_provider_for_session(
            &session.id,
            "definitely-not-ollama",
            gosling_providers::model::ModelConfig::new("mock-model"),
        )
        .await;

    let error = result.expect_err(
        "switching a pinned session to a provider outside its credential profile must fail",
    );
    assert!(
        error.to_string().contains("pinned to provider 'ollama'"),
        "unexpected error: {error}"
    );
    Ok(())
}

#[tokio::test]
async fn mode_change_waits_for_provider_and_preserves_concurrent_choice() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let sessions = Arc::new(SessionManager::new(temp.path().to_path_buf()));
    let agent = Agent::with_config(AgentConfig::new(
        sessions.clone(),
        Arc::new(PermissionManager::new(temp.path().to_path_buf())),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    let session = sessions
        .create_session(
            temp.path().to_path_buf(),
            "mode transition".into(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    let provider = Arc::new(ModeRecordingProvider {
        pending_change: Some(Default::default()),
        ..Default::default()
    });
    agent
        .update_provider(
            provider.clone(),
            gosling_providers::model::ModelConfig::new("model"),
            &session.id,
        )
        .await?;
    let (started, resume) = provider.pending_change.as_ref().unwrap();
    let concurrent = async {
        started.notified().await;
        assert!(futures::FutureExt::now_or_never(agent.provider()).is_none());
        assert_eq!(
            sessions
                .get_session(&session.id, false)
                .await
                .unwrap()
                .gosling_mode,
            GoslingMode::Auto
        );
        sessions
            .update(&session.id)
            .gosling_mode(GoslingMode::Chat)
            .apply()
            .await
            .unwrap();
        resume.notify_one();
    };
    let change = agent.update_gosling_mode(GoslingMode::SmartApprove, &session.id);
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(change, concurrent)
    })
    .await?;
    assert!(result.unwrap_err().to_string().contains("persist"));
    assert_eq!(
        sessions.get_session(&session.id, false).await?.gosling_mode,
        GoslingMode::Chat
    );
    assert_eq!(agent.gosling_mode().await, GoslingMode::Chat);
    let modes: Vec<_> = provider
        .updates
        .lock()
        .await
        .iter()
        .map(|(_, mode)| *mode)
        .collect();
    assert_eq!(
        modes,
        [
            GoslingMode::Auto,
            GoslingMode::SmartApprove,
            GoslingMode::Chat
        ]
    );
    assert!(agent.provider().await.is_ok());

    // Cancellation while the provider has the request must leave the
    // persisted choice intact and no unconfirmed provider attached.
    tokio::select! {
        _ = started.notified() => {},
        result = agent.update_gosling_mode(GoslingMode::SmartApprove, &session.id) => {
            panic!("provider should have pending mode change: {result:?}");
        }
    }
    assert!(agent.provider().await.is_err());
    assert_eq!(agent.gosling_mode().await, GoslingMode::Chat);
    assert_eq!(
        sessions.get_session(&session.id, false).await?.gosling_mode,
        GoslingMode::Chat
    );
    Ok(())
}

#[tokio::test]
async fn mode_persistence_failure_preserves_live_mode() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
    let agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(temp_dir.path().to_path_buf())),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    let session = session_manager
        .create_session(
            PathBuf::default(),
            "mode-persistence-failure".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    let provider = Arc::new(ModeRecordingProvider::default());
    agent
        .update_provider(
            provider.clone(),
            gosling_providers::model::ModelConfig::new("model"),
            &session.id,
        )
        .await?;
    sqlx::query(
        "CREATE TRIGGER fail_session_updates BEFORE UPDATE ON sessions \
             BEGIN SELECT RAISE(FAIL, 'injected update failure'); END",
    )
    .execute(session_manager.storage().pool().await?)
    .await?;

    let result = agent
        .update_gosling_mode(GoslingMode::SmartApprove, &session.id)
        .await;

    assert!(result.is_err());
    assert_eq!(agent.gosling_mode().await, GoslingMode::Auto);
    assert_eq!(
        provider.updates.lock().await.as_slice(),
        &[(session.id, GoslingMode::Auto)]
    );
    Ok(())
}

#[tokio::test]
async fn denied_pre_tool_use_does_not_inject_subdirectory_hints() -> Result<()> {
    let env = PreToolHookTestEnv::new(PRE_TOOL_BLOCK_SCRIPT)?;
    let work_dir = env.work_dir();
    let sub_dir = work_dir.join("sub");
    std::fs::create_dir_all(&sub_dir)?;
    std::fs::write(
        sub_dir.join(crate::hints::GOSLING_HINTS_FILENAME),
        "denied hint",
    )?;

    let provider = Arc::new(CountingTextProvider::new());
    let session_manager = Arc::new(SessionManager::new(env.data_dir()));
    let permission_manager = PermissionManager::instance();
    let config = AgentConfig::new(
        session_manager.clone(),
        permission_manager,
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    );
    let mut agent = Agent::with_config(config);
    agent.set_hook_manager_for_test(env.hook_manager());
    let session = session_manager
        .create_session(
            work_dir.clone(),
            "pre-tool-deny".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            provider,
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;

    let tool_call = CallToolRequestParams::new("inspect")
        .with_arguments(rmcp::object!({ "path": "sub/secret.txt" }));
    let (_request_id, result) = agent
        .dispatch_tool_call(
            tool_call,
            "request-1".to_string(),
            None,
            &session_manager.get_session(&session.id, false).await?,
        )
        .await;

    assert!(result.is_err(), "policy hook should deny the tool call");
    let hints = agent
        .subdirectory_hint_tracker
        .lock()
        .await
        .collect_new_hints(&work_dir);
    assert!(
        hints.is_none(),
        "a denied tool path must not be converted into hidden agent-visible hints"
    );
    Ok(())
}

#[tokio::test]
async fn refusal_exits_turn() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let data_dir = temp_dir.path().join("data");
    let provider = Arc::new(RefusingProvider {
        call_count: AtomicUsize::new(0),
    });
    let hook_manager = crate::hooks::HookManager::from_plugins_for_test(vec![]);
    let (agent, session_id) =
        create_test_agent(data_dir.clone(), hook_manager, provider.clone()).await?;

    let session_config = SessionConfig {
        id: session_id.clone(),
        max_turns: Some(10),
        compacted_context: false,
        tail_limit: None,
    };

    let reply_stream = agent
        .reply(Message::user().with_text("hi"), session_config, None)
        .await?;
    tokio::pin!(reply_stream);
    while let Some(event) = reply_stream.next().await {
        event?;
    }

    assert_eq!(
        provider.call_count.load(Ordering::SeqCst),
        1,
        "a refused request must not be resent"
    );
    let manager = SessionManager::new(data_dir);
    let snapshot = manager
        .latest_handoff_snapshot(&session_id)
        .await?
        .expect("provider refusal should prepare a recovery checkpoint");
    assert_eq!(
        snapshot.trigger,
        gosling_sdk_types::session_handoff::SessionHandoffTriggerDto::ProviderFailure
    );
    assert_eq!(
        snapshot.status,
        gosling_sdk_types::session_handoff::SessionHandoffStatusDto::Prepared
    );
    assert!(snapshot.failure.is_some());
    Ok(())
}

async fn create_test_agent(
    data_dir: PathBuf,
    hook_manager: crate::hooks::HookManager,
    provider: Arc<dyn crate::providers::base::Provider>,
) -> Result<(Agent, String)> {
    let session_manager = Arc::new(SessionManager::new(data_dir.clone()));
    let permission_manager = Arc::new(PermissionManager::new(data_dir));
    let config = AgentConfig::new(
        session_manager.clone(),
        permission_manager,
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    );
    let mut agent = Agent::with_config(config);
    agent.set_hook_manager_for_test(hook_manager);
    let session = session_manager
        .create_session(
            PathBuf::default(),
            "test".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            provider,
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;
    Ok((agent, session.id))
}

#[cfg(feature = "code-mode")]
#[tokio::test]
async fn disabled_code_execution_runtime_omits_code_mode_prompt_behavior() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let data_dir = temp_dir.path().join("data");
    let session_manager = Arc::new(SessionManager::new(data_dir.clone()));
    let permission_manager = Arc::new(PermissionManager::new(data_dir));
    let config = AgentConfig::new(
        session_manager.clone(),
        permission_manager,
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    )
    .with_code_execution_runtime(CodeExecutionRuntime::Disabled);
    let agent = Agent::with_config(config);
    let session = session_manager
        .create_session(
            PathBuf::default(),
            "code-runtime-disabled".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            Arc::new(CountingTextProvider::new()),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;

    let code_execution_config = ExtensionConfig::Platform {
        name: "code_execution".to_string(),
        description: "Code Mode".to_string(),
        display_name: Some("Code Mode".to_string()),
        bundled: Some(true),
        available_tools: vec![],
    };
    let error = agent
        .add_extension(code_execution_config.clone(), &session.id)
        .await
        .unwrap_err();

    assert!(error
        .to_string()
        .contains("GOSLING_CODE_EXECUTION_RUNTIME=disabled"));
    let (tools, toolshim_tools, system_prompt, _model_config) = agent
        .prepare_tools_and_prompt(&session.id, &session.working_dir)
        .await?;

    assert!(tools.is_empty());
    assert!(toolshim_tools.is_empty());
    assert!(system_prompt.contains("# Extensions"));
    assert!(system_prompt.contains("No extensions are defined"));
    assert!(!system_prompt.contains("execute_typescript"));
    assert_eq!(
        agent.extension_configs_for_persistence().await,
        vec![code_execution_config]
    );
    Ok(())
}

#[cfg(feature = "code-mode")]
#[tokio::test]
async fn default_code_execution_runtime_is_disabled_and_omits_code_mode() -> Result<()> {
    // PROVING TEST for CER-GSL-002: with GOSLING_CODE_EXECUTION_RUNTIME unset,
    // the default AgentConfig (no explicit .with_code_execution_runtime call)
    // must be fail-closed — no code_execution extension registered, no
    // execute_typescript tool offered, no code-mode prompt disclosure.
    let temp_dir = tempfile::tempdir()?;
    let data_dir = temp_dir.path().join("data");
    let session_manager = Arc::new(SessionManager::new(data_dir.clone()));
    let permission_manager = Arc::new(PermissionManager::new(data_dir));
    // Note: no .with_code_execution_runtime(...) — this exercises the default.
    let config = AgentConfig::new(
        session_manager.clone(),
        permission_manager,
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    );
    assert_eq!(
        config.code_execution_runtime,
        CodeExecutionRuntime::Disabled,
        "unset code execution runtime must default to Disabled (opt-in)"
    );
    let agent = Agent::with_config(config);
    let session = session_manager
        .create_session(
            PathBuf::default(),
            "code-runtime-default".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            Arc::new(CountingTextProvider::new()),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;

    let code_execution_config = ExtensionConfig::Platform {
        name: "code_execution".to_string(),
        description: "Code Mode".to_string(),
        display_name: Some("Code Mode".to_string()),
        bundled: Some(true),
        available_tools: vec![],
    };
    let error = agent
        .add_extension(code_execution_config, &session.id)
        .await
        .unwrap_err();
    assert!(error
        .to_string()
        .contains("GOSLING_CODE_EXECUTION_RUNTIME=disabled"));

    let (tools, toolshim_tools, system_prompt, _model_config) = agent
        .prepare_tools_and_prompt(&session.id, &session.working_dir)
        .await?;

    assert!(tools.is_empty());
    assert!(toolshim_tools.is_empty());
    assert!(!system_prompt.contains("execute_typescript"));
    Ok(())
}

#[cfg(feature = "code-mode")]
#[tokio::test]
async fn disabled_code_execution_runtime_does_not_resurrect_persisted_extension_on_resume(
) -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let data_dir = temp_dir.path().join("data");
    let session_manager = Arc::new(SessionManager::new(data_dir.clone()));
    let permission_manager = Arc::new(PermissionManager::new(data_dir));

    let enabled_config = AgentConfig::new(
        session_manager.clone(),
        permission_manager.clone(),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    )
    .with_code_execution_runtime(CodeExecutionRuntime::Enabled);
    let agent = Agent::with_config(enabled_config);
    let session = session_manager
        .create_session(
            PathBuf::default(),
            "code-runtime-resume".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            Arc::new(CountingTextProvider::new()),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;

    let code_execution_config = ExtensionConfig::Platform {
        name: "code_execution".to_string(),
        description: "Code Mode".to_string(),
        display_name: Some("Code Mode".to_string()),
        bundled: Some(true),
        available_tools: vec![],
    };
    let developer_config = ExtensionConfig::Platform {
        name: "developer".to_string(),
        description: "Developer tools".to_string(),
        display_name: Some("Developer".to_string()),
        bundled: Some(true),
        available_tools: vec![],
    };
    agent
        .add_extension(developer_config.clone(), &session.id)
        .await?;
    agent
        .add_extension(code_execution_config.clone(), &session.id)
        .await?;
    let persisted_before_resume = session_manager.get_session(&session.id, false).await?;
    let configured_before_resume =
        EnabledExtensionsState::from_extension_data(&persisted_before_resume.extension_data)
            .expect("enabled extension state should be present")
            .extensions;
    assert_eq!(configured_before_resume.len(), 2);

    let disabled_config = AgentConfig::new(
        session_manager.clone(),
        permission_manager,
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    )
    .with_code_execution_runtime(CodeExecutionRuntime::Disabled);
    let resumed_agent = Arc::new(Agent::with_config(disabled_config));
    resumed_agent
        .update_provider(
            Arc::new(CountingTextProvider::new()),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;

    let persisted_session = session_manager.get_session(&session.id, false).await?;
    let load_results = resumed_agent
        .load_extensions_from_session(&persisted_session)
        .await;
    assert!(
        load_results.iter().any(|result| result.success)
            && load_results.iter().any(|result| !result.success),
        "developer should load while code_execution remains unavailable: {load_results:?}"
    );

    let persisted_after_resume = session_manager.get_session(&session.id, false).await?;
    let configured_after_resume =
        EnabledExtensionsState::from_extension_data(&persisted_after_resume.extension_data)
            .expect("enabled extension state should remain present")
            .extensions;
    assert_eq!(configured_after_resume.len(), 2);
    assert!(configured_after_resume.contains(&developer_config));
    assert!(configured_after_resume.contains(&code_execution_config));

    let (tools, toolshim_tools, system_prompt, _model_config) = resumed_agent
        .prepare_tools_and_prompt(&session.id, &session.working_dir)
        .await?;

    assert!(!tools
        .iter()
        .chain(toolshim_tools.iter())
        .any(|tool| tool.name == "execute_typescript"));
    assert!(!system_prompt.contains("execute_typescript"));
    Ok(())
}

async fn create_stop_hook_test_agent(
    env: &StopHookTestEnv,
    stop_hook_block_cap: u32,
) -> Result<(Agent, String, Arc<CountingTextProvider>)> {
    let provider = Arc::new(CountingTextProvider::new());
    let (mut agent, session_id) =
        create_test_agent(env.data_dir(), env.hook_manager(), provider.clone()).await?;
    agent.set_stop_hook_block_cap_for_test(stop_hook_block_cap);
    Ok((agent, session_id, provider))
}

async fn run_stop_hook_test_turn(
    agent: &Agent,
    session_id: &str,
    text: &str,
) -> Result<Vec<Message>> {
    let session_config = SessionConfig {
        id: session_id.to_string(),
        max_turns: Some(10),
        compacted_context: false,
        tail_limit: None,
    };
    let reply_stream = agent
        .reply(Message::user().with_text(text), session_config, None)
        .await?;
    tokio::pin!(reply_stream);

    let mut messages = Vec::new();
    while let Some(event) = reply_stream.next().await {
        match event? {
            AgentEvent::Message(message) => messages.push(message),
            AgentEvent::McpNotification(_)
            | AgentEvent::HistoryReplaced(_)
            | AgentEvent::ContextUsage(_)
            | AgentEvent::Usage(_) => {}
        }
    }
    Ok(messages)
}

fn visible_texts(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .map(Message::as_concat_text)
        .filter(|text| !text.is_empty())
        .collect()
}

#[tokio::test]
async fn session_start_hook_emits_once_for_first_reply_turn() -> Result<()> {
    let env = SessionStartHookTestEnv::new()?;
    let provider = Arc::new(CountingTextProvider::new());
    let (agent, session_id) =
        create_test_agent(env.data_dir(), env.hook_manager(), provider.clone()).await?;

    run_stop_hook_test_turn(&agent, &session_id, "first").await?;
    run_stop_hook_test_turn(&agent, &session_id, "second").await?;

    assert_eq!(env.hook_invocations(), 1);
    assert_eq!(provider.call_count(), 2);
    Ok(())
}

#[tokio::test]
async fn stop_hook_block_cap_allows_configured_consecutive_blocks_then_overrides() -> Result<()> {
    let env = StopHookTestEnv::new(ALWAYS_BLOCK_SCRIPT)?;
    let (agent, session_id, provider) = create_stop_hook_test_agent(&env, 2).await?;

    let messages = run_stop_hook_test_turn(&agent, &session_id, "hello").await?;
    let texts = visible_texts(&messages);

    assert_eq!(
        provider.call_count(),
        3,
        "cap=2 should allow two blocked retries, then override on the third block"
    );
    assert_eq!(
        env.hook_invocations(),
        3,
        "Stop hook should run for the initial response plus the two honored retries"
    );
    assert!(texts.iter().any(|text| text == "provider response 0"));
    assert!(texts.iter().any(|text| text == "provider response 1"));
    assert!(texts.iter().any(|text| text == "provider response 2"));
    assert!(messages.iter().any(|message| {
        message.content.iter().any(|content| {
            matches!(
                content,
                MessageContent::SystemNotification(notification)
                    if notification.msg.contains("more than 2 consecutive times")
                        && notification.msg.contains("GOSLING_STOP_HOOK_BLOCK_CAP")
            )
        })
    }));

    Ok(())
}

#[tokio::test]
async fn external_runtime_failure_stops_replay_and_saves_undelivered_steering() -> Result<()> {
    struct FailingExternalProvider {
        name: &'static str,
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl crate::providers::base::Provider for FailingExternalProvider {
        async fn stream(
            &self,
            _model_config: &gosling_providers::model::ModelConfig,
            _system_prompt: &str,
            _messages: &[Message],
            _tools: &[Tool],
        ) -> Result<MessageStream, ProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let error = if self.name == crate::providers::muse_code::MUSE_CODE_PROVIDER_NAME {
                ProviderError::NetworkError("connection lost".into())
            } else {
                ProviderError::ContextLengthExceeded("provider reported overflow".into())
            };
            Ok(Box::pin(futures::stream::iter([
                Ok((Some(Message::assistant().with_text("Partial reply")), None)),
                Err(error),
            ])))
        }

        fn get_name(&self) -> &str {
            self.name
        }

        fn executes_tools_outside_gosling(&self) -> bool {
            true
        }
    }

    let muse = crate::providers::muse_code::MUSE_CODE_PROVIDER_NAME;
    for (name, queue_steer) in [(muse, false), (muse, true), ("external-overflow", true)] {
        let env = StopHookTestEnv::new(ALWAYS_BLOCK_SCRIPT)?;
        let provider = Arc::new(FailingExternalProvider {
            name,
            calls: AtomicUsize::new(0),
        });
        let (agent, session_id) =
            create_test_agent(env.data_dir(), env.hook_manager(), provider.clone()).await?;
        agent.set_goal(Some("Keep working".into())).await;
        let mut reply = agent
            .reply(
                Message::user().with_text("Start the job"),
                SessionConfig {
                    id: session_id.clone(),
                    max_turns: Some(2),
                    compacted_context: false,
                    tail_limit: None,
                },
                None,
            )
            .await?;
        let mut failed = false;
        let mut steer_seen = false;
        while let Some(event) = reply.next().await {
            let AgentEvent::Message(message) = event? else {
                continue;
            };
            if queue_steer && message.as_concat_text() == "Partial reply" {
                assert!(
                    agent
                        .try_steer_active_reply(
                            &session_id,
                            Message::user()
                                .with_text("Check status")
                                .with_id("steer-fixture")
                        )
                        .await
                );
            }
            if message.as_concat_text() == "Check status" {
                steer_seen = true;
                assert!(!message.is_agent_visible());
            }
            if message.metadata.terminal_error.is_some() {
                assert_eq!(steer_seen, queue_steer);
                if name != muse {
                    assert!(message.as_concat_text().contains("run /compact"));
                }
                failed = true;
            }
        }
        assert!(failed);
        assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
        assert!(!agent.has_pending_steers(&session_id).await);
        let stored = agent
            .config
            .session_manager
            .get_session(&session_id, true)
            .await?
            .conversation
            .unwrap();
        let partial = stored
            .messages()
            .iter()
            .find(|message| message.as_concat_text() == "Partial reply")
            .unwrap();
        assert!(!partial.is_agent_visible());
        assert_eq!(
            stored
                .messages()
                .iter()
                .filter(|message| message.as_concat_text() == "Check status"
                    && !message.is_agent_visible())
                .count(),
            usize::from(queue_steer)
        );
    }
    Ok(())
}

#[tokio::test]
async fn stop_hook_block_cap_counts_only_consecutive_blocks() -> Result<()> {
    let env = StopHookTestEnv::new(ALTERNATE_BLOCK_ALLOW_SCRIPT)?;
    let (agent, session_id, provider) = create_stop_hook_test_agent(&env, 1).await?;

    let first_turn = run_stop_hook_test_turn(&agent, &session_id, "first").await?;
    let second_turn = run_stop_hook_test_turn(&agent, &session_id, "second").await?;
    let mut texts = visible_texts(&first_turn);
    texts.extend(visible_texts(&second_turn));

    assert_eq!(
        provider.call_count(),
        4,
        "each turn should honor one block, retry, then stop when the next Stop hook allows"
    );
    assert_eq!(env.hook_invocations(), 4);
    assert!(texts.iter().any(|text| text == "provider response 0"));
    assert!(texts.iter().any(|text| text == "provider response 1"));
    assert!(texts.iter().any(|text| text == "provider response 2"));
    assert!(texts.iter().any(|text| text == "provider response 3"));
    assert!(
        !texts
            .iter()
            .any(|text| text.contains("overriding and ending turn")),
        "non-consecutive Stop hook blocks should not trip the cap warning"
    );

    Ok(())
}

#[tokio::test]
async fn stop_hook_payload_includes_streamed_assistant_reply_text() -> Result<()> {
    let env = StopHookTestEnv::new(RECORD_PAYLOAD_SCRIPT)?;
    let provider = Arc::new(ChunkedTextProvider);
    let (agent, session_id) =
        create_test_agent(env.data_dir(), env.hook_manager(), provider).await?;

    let messages = run_stop_hook_test_turn(&agent, &session_id, "hello").await?;
    let texts = visible_texts(&messages);
    assert_eq!(texts.join(""), "streamed assistant reply");

    let payload = env.stop_payload()?;
    assert_eq!(payload.get("event").and_then(Value::as_str), Some("Stop"));
    assert_eq!(
        payload.get("session_id").and_then(Value::as_str),
        Some(session_id.as_str())
    );
    assert_eq!(
        payload
            .get("last_assistant_message")
            .and_then(Value::as_str),
        Some("streamed assistant reply")
    );
    assert!(payload.get("message").is_none());

    Ok(())
}

#[tokio::test]
async fn reply_persists_user_input_and_streamed_assistant_checkpoints() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let hook_manager = crate::hooks::HookManager::from_plugins_for_test(vec![]);
    let (agent, session_id) = create_test_agent(
        temp_dir.path().join("data"),
        hook_manager,
        Arc::new(ChunkedTextProvider),
    )
    .await?;
    let session_config = SessionConfig {
        id: session_id.clone(),
        max_turns: Some(10),
        compacted_context: false,
        tail_limit: None,
    };

    let reply_stream = agent
        .reply(Message::user().with_text("hello"), session_config, None)
        .await?;

    let submitted = agent
        .config
        .session_manager
        .get_session(&session_id, true)
        .await?;
    let submitted_messages = submitted.conversation.unwrap();
    assert_eq!(submitted_messages.messages().len(), 1);
    assert_eq!(submitted_messages.messages()[0].as_concat_text(), "hello");

    tokio::pin!(reply_stream);
    let mut observed_context_usage = false;
    let first_chunk = loop {
        match reply_stream.next().await.transpose()? {
            Some(AgentEvent::ContextUsage(_)) => observed_context_usage = true,
            Some(AgentEvent::Message(message)) => break message,
            Some(_) => {}
            None => panic!("expected the first streamed assistant chunk"),
        }
    };
    assert!(observed_context_usage);
    assert_eq!(first_chunk.as_concat_text(), "streamed ");

    let checkpoint = agent
        .config
        .session_manager
        .get_session(&session_id, true)
        .await?;
    let checkpoint_messages = checkpoint.conversation.unwrap();
    assert_eq!(checkpoint_messages.messages().len(), 2);
    assert_eq!(
        checkpoint_messages.messages()[1].as_concat_text(),
        "streamed "
    );

    while let Some(event) = reply_stream.next().await {
        event?;
    }

    let completed = agent
        .config
        .session_manager
        .get_session(&session_id, true)
        .await?;
    let completed_messages = completed.conversation.unwrap();
    assert_eq!(completed_messages.messages().len(), 2);
    assert_eq!(
        completed_messages.messages()[1].as_concat_text(),
        "streamed assistant reply"
    );
    assert!(completed_messages.messages()[1].id.is_some());

    Ok(())
}

#[tokio::test]
async fn historical_checkpoint_message_is_not_acknowledged_as_pending() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let hook_manager = crate::hooks::HookManager::from_plugins_for_test(vec![]);
    let (agent, session_id) = create_test_agent(
        temp_dir.path().join("data"),
        hook_manager,
        Arc::new(ChunkedTextProvider),
    )
    .await?;
    let snapshot =
        crate::session::handoff::SessionHandoffBuilder::new(&agent.config.session_manager)
            .build(
                &session_id,
                "superseded-provider",
                "superseded-model",
                128_000,
                crate::providers::base::ProviderCapabilities::gosling_managed(),
                gosling_sdk_types::session_handoff::SessionHandoffTriggerDto::ManualCheckpoint,
            )
            .await?;
    let superseded = agent
        .config
        .session_manager
        .prepare_handoff_snapshot(snapshot, Some(0))
        .await?;
    agent
        .config
        .session_manager
        .update_handoff_status(
            &superseded.snapshot_id,
            gosling_sdk_types::session_handoff::SessionHandoffStatusDto::Superseded,
            None,
        )
        .await?;
    agent
        .config
        .session_manager
        .add_message(
            &session_id,
            &Message::user()
                .with_id(format!("handoff_snapshot_{}", superseded.snapshot_id))
                .with_text("historical checkpoint")
                .with_visibility(false, true),
        )
        .await?;

    let reply_stream = agent
        .reply(
            Message::user().with_text("continue after the old handoff"),
            SessionConfig {
                id: session_id,
                max_turns: Some(10),
                compacted_context: false,
                tail_limit: None,
            },
            None,
        )
        .await?;
    tokio::pin!(reply_stream);
    while let Some(event) = reply_stream.next().await {
        event?;
    }

    Ok(())
}

#[tokio::test]
async fn already_cancelled_reply_does_not_persist_a_user_message() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let hook_manager = crate::hooks::HookManager::from_plugins_for_test(vec![]);
    let (agent, session_id) = create_test_agent(
        temp_dir.path().join("data"),
        hook_manager,
        Arc::new(ChunkedTextProvider),
    )
    .await?;
    let cancellation = CancellationToken::new();
    cancellation.cancel();

    let reply_stream = agent
        .reply(
            Message::user().with_text("do not store this"),
            SessionConfig {
                id: session_id.clone(),
                max_turns: Some(10),
                compacted_context: false,
                tail_limit: None,
            },
            Some(cancellation),
        )
        .await?;
    assert_eq!(reply_stream.count().await, 0);

    let session = agent
        .config
        .session_manager
        .get_session(&session_id, true)
        .await?;
    assert!(session.conversation.unwrap().messages().is_empty());
    Ok(())
}

enum FrontendCancellation {
    None,
    BeforeDispatch,
    AfterDispatch,
}

#[test_case::test_case(FrontendCancellation::None; "successful result")]
#[test_case::test_case(FrontendCancellation::BeforeDispatch; "cancellation during authorization")]
#[test_case::test_case(FrontendCancellation::AfterDispatch; "cancellation while waiting")]
#[tokio::test]
async fn frontend_tool_execution_uses_the_durable_operation_ledger(
    cancel: FrontendCancellation,
) -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().join("data")));
    let permission_manager = Arc::new(PermissionManager::new(temp_dir.path().join("config")));
    let agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        permission_manager,
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    let session = session_manager
        .create_session(
            temp_dir.path().to_path_buf(),
            "Frontend ledger".to_string(),
            SessionType::User,
            GoslingMode::Auto,
        )
        .await?;
    let tool_call = CallToolRequestParams::new("frontend__save_artifact")
        .with_arguments(rmcp::object!({ "name": "report.md" }));
    let request = ToolRequest {
        id: "frontend-request-1".to_string(),
        tool_call: Ok(tool_call.clone()),
        metadata: None,
        tool_meta: None,
    };
    session_manager
        .add_message(
            &session.id,
            &Message::assistant()
                .with_generated_id()
                .with_tool_request(request.id.clone(), Ok(tool_call)),
        )
        .await?;
    agent.frontend_tools.lock().await.insert(
        "frontend__save_artifact".to_string(),
        FrontendTool {
            name: "frontend__save_artifact".to_string(),
            tool: Tool::new(
                "frontend__save_artifact".to_string(),
                "Save an artifact".to_string(),
                rmcp::object!({ "type": "object" }),
            ),
        },
    );
    if !matches!(cancel, FrontendCancellation::None) {
        let mut response = Message::user().with_generated_id();
        let token = CancellationToken::new();
        let mut stream = agent.handle_frontend_tool_request(
            &request,
            &mut response,
            Some(token.clone()),
            &session,
            &crate::session::InteractionPolicy::Normal,
        );
        if matches!(cancel, FrontendCancellation::BeforeDispatch) {
            let guard = session_manager.storage().acquire_write_guard().await;
            assert!(futures::poll!(stream.next()).is_pending());
            token.cancel();
            drop(guard);
            assert!(stream.next().await.transpose()?.is_none());
            drop(stream);
            let result = response
                .content
                .iter()
                .find_map(MessageContent::as_tool_response)
                .unwrap();
            assert!(result
                .tool_result
                .as_ref()
                .unwrap_err()
                .message
                .contains("cancelled before dispatch"));
            assert_eq!(
                session_manager.recover_tool_operations(&session.id).await?,
                0
            );
            return Ok(());
        }
        assert!(stream.next().await.transpose()?.is_some());
        token.cancel();
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), stream.next())
                .await?
                .is_none()
        );
        drop(stream);
        let _ = session_manager.recover_tool_operations(&session.id).await?;
        let operations = session_manager
            .handoff_tool_operations(&session.id, 1)
            .await?;
        assert_eq!(operations[0].state, "in_doubt");
        return Ok(());
    }
    let terminal_result = Ok(CallToolResult::success(vec![Content::text("saved")]));
    agent
        .handle_tool_result(request.id.clone(), terminal_result.clone())
        .await;

    let mut response = Message::user().with_generated_id();
    let events = agent
        .handle_frontend_tool_request(
            &request,
            &mut response,
            None,
            &session,
            &crate::session::InteractionPolicy::Normal,
        )
        .try_collect::<Vec<_>>()
        .await?;
    assert_eq!(events.len(), 1);

    let reloaded = session_manager.get_session(&session.id, true).await?;
    let conversation = reloaded.conversation.unwrap();
    let responses = conversation
        .messages()
        .iter()
        .flat_map(|message| message.content.iter())
        .filter_map(MessageContent::as_tool_response)
        .collect::<Vec<_>>();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].tool_result, terminal_result);
    assert_eq!(
        session_manager.recover_tool_operations(&session.id).await?,
        0
    );

    Ok(())
}

#[tokio::test]
async fn planning_frontend_call_is_denied_before_request_and_ledger() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().join("data")));
    let provider = Arc::new(CountingTextProvider::new());
    let agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(temp_dir.path().join("permissions"))),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    let session = session_manager
        .create_session(
            temp_dir.path().to_path_buf(),
            "planning frontend denial".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            provider.clone(),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;
    session_manager
        .plans()
        .start_or_resume(&session.id, provider.as_ref(), None, None)
        .await?;
    let interaction_policy = session_manager
        .plans()
        .interaction_policy(&session.id)
        .await?;
    agent.frontend_tools.lock().await.insert(
        "frontend__save_artifact".to_string(),
        FrontendTool {
            name: "frontend__save_artifact".to_string(),
            tool: Tool::new(
                "frontend__save_artifact".to_string(),
                "Save an artifact".to_string(),
                rmcp::object!({ "type": "object" }),
            ),
        },
    );
    let request = ToolRequest {
        id: "planning-frontend-denial".to_string(),
        tool_call: Ok(CallToolRequestParams::new("frontend__save_artifact")),
        metadata: None,
        tool_meta: None,
    };
    let mut response = Message::user().with_generated_id();

    let events = agent
        .handle_frontend_tool_request(&request, &mut response, None, &session, &interaction_policy)
        .try_collect::<Vec<_>>()
        .await?;

    assert!(events.is_empty(), "no frontend request may be emitted");
    let tool_response = response
        .content
        .iter()
        .find_map(MessageContent::as_tool_response)
        .expect("planning denial must produce a tool response");
    let denial = match &tool_response.tool_result {
        Err(error) => error,
        Ok(_) => anyhow::bail!("planning frontend denial unexpectedly returned success"),
    };
    assert_eq!(
        denial
            .data
            .as_ref()
            .and_then(|data| data.get("approvalAvailable"))
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert!(session_manager
        .handoff_tool_operations(&session.id, 10)
        .await?
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn max_tool_repetitions_replaces_the_default_limit_in_place() -> Result<()> {
    let mut agent = Agent::new();
    let names_before = agent.tool_inspection_manager.inspector_names();
    agent.set_max_tool_repetitions(2);
    assert_eq!(
        agent.tool_inspection_manager.inspector_names(),
        names_before
    );

    let call = CallToolRequestParams::new("tree").with_arguments(rmcp::object!({"path": "."}));
    let mut denied = Vec::new();
    for id in ["one", "two", "three"] {
        let request = ToolRequest {
            id: id.into(),
            tool_call: Ok(call.clone()),
            metadata: None,
            tool_meta: None,
        };
        let results = agent
            .tool_inspection_manager
            .inspect_tools("session", &[request], &[], GoslingMode::Auto)
            .await?;
        if results.iter().any(|result| {
            result.inspector_name == "repetition"
                && matches!(
                    result.action,
                    crate::tool_inspection::InspectionAction::Deny
                )
        }) {
            denied.push(id);
        }
    }
    assert_eq!(denied, vec!["three"]);
    Ok(())
}

#[tokio::test]
async fn test_tool_inspection_manager_has_all_inspectors() -> Result<()> {
    let agent = Agent::new();

    // Verify that the tool inspection manager has all expected inspectors
    let inspector_names = agent.tool_inspection_manager.inspector_names();

    assert!(
        inspector_names.contains(&"repetition"),
        "Tool inspection manager should contain repetition inspector"
    );
    assert!(
        inspector_names.contains(&"permission"),
        "Tool inspection manager should contain permission inspector"
    );
    assert!(
        inspector_names.contains(&"security"),
        "Tool inspection manager should contain security inspector"
    );
    assert!(
        inspector_names.contains(&"adversary"),
        "Tool inspection manager should contain adversary inspector"
    );

    Ok(())
}

struct DenyAutoToolInspector;

#[async_trait::async_trait]
impl crate::tool_inspection::ToolInspector for DenyAutoToolInspector {
    fn name(&self) -> &'static str {
        "deny_auto_tool"
    }

    async fn inspect(
        &self,
        _session_id: &str,
        tool_requests: &[ToolRequest],
        _messages: &[Message],
        _gosling_mode: GoslingMode,
    ) -> Result<Vec<crate::tool_inspection::InspectionResult>> {
        Ok(tool_requests
            .iter()
            .map(|request| crate::tool_inspection::InspectionResult {
                tool_request_id: request.id.clone(),
                action: crate::tool_inspection::InspectionAction::Deny,
                reason: "test denial".to_string(),
                confidence: 1.0,
                inspector_name: self.name().to_string(),
                finding_id: None,
                metadata: None,
            })
            .collect())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[tokio::test]
async fn dispatch_app_tool_call_runs_inspectors_in_auto_mode() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
    let session = session_manager
        .create_session(
            temp_dir.path().into(),
            "app tool inspector fixture".into(),
            crate::session::SessionType::User,
            GoslingMode::Auto,
        )
        .await?;
    let permission_manager = Arc::new(PermissionManager::new(temp_dir.path().to_path_buf()));
    let provider = Arc::new(Mutex::new(None));
    let mut agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        permission_manager.clone(),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    let mut inspection_manager = ToolInspectionManager::new();
    inspection_manager.add_inspector(Box::new(PermissionInspector::new(
        permission_manager,
        provider,
        session_manager,
    )));
    inspection_manager.add_inspector(Box::new(DenyAutoToolInspector));
    agent.tool_inspection_manager = inspection_manager;

    let result = agent
        .dispatch_app_tool_call(
            &session.id,
            CallToolRequestParams::new("test_tool"),
            CancellationToken::new(),
        )
        .await;
    let Err(error) = result else {
        panic!("Auto mode bypassed the denying inspector");
    };
    assert_eq!(error.code, ErrorCode::INVALID_REQUEST);

    Ok(())
}

#[tokio::test]
async fn discard_pending_steers_clears_queued_messages() {
    let agent = Agent::new();
    let session_id = "session-discard";

    agent
        .steer(session_id, Message::user().with_text("queued steer"))
        .await;
    assert!(agent.has_pending_steers(session_id).await);

    agent.discard_pending_steers(session_id).await;

    assert!(
            !agent.has_pending_steers(session_id).await,
            "discarding must drop steers orphaned by a cancelled run so they cannot leak into a later prompt"
        );
    assert!(agent.drain_pending_steers(session_id).await.is_empty());
}

#[tokio::test]
async fn active_reply_steering_closes_atomically_with_the_last_pending_message_check() {
    let agent = Agent::new();
    let session_id = "session-steer-window";
    assert!(
        !agent
            .try_steer_active_reply(session_id, Message::user().with_text("too early"))
            .await
    );
    let window = agent.begin_steer_window(session_id);
    assert!(
        agent
            .try_steer_active_reply(session_id, Message::user().with_text("active"))
            .await
    );
    assert!(!agent.close_steer_window_if_empty(session_id).await);
    assert_eq!(agent.drain_pending_steers(session_id).await.len(), 1);
    assert!(agent.close_steer_window_if_empty(session_id).await);
    assert!(
        !agent
            .try_steer_active_reply(session_id, Message::user().with_text("too late"))
            .await
    );
    assert!(!agent.has_pending_steers(session_id).await);
    drop(window);
    let window = agent.begin_steer_window(session_id);
    assert!(
        agent
            .try_steer_active_reply(session_id, Message::user().with_text("next run"))
            .await
    );
    agent.discard_pending_steers(session_id).await;
    drop(window);
    assert!(
        !agent
            .try_steer_active_reply(session_id, Message::user().with_text("closed"))
            .await
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simultaneous_steer_and_reply_close_cannot_both_succeed() {
    let agent = Arc::new(Agent::new());
    for index in 0..32 {
        let session_id = format!("steer-race-{index}");
        let window = agent.begin_steer_window(&session_id);
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let sender = {
            let agent = agent.clone();
            let barrier = barrier.clone();
            let session_id = session_id.clone();
            tokio::spawn(async move {
                barrier.wait().await;
                agent
                    .try_steer_active_reply(&session_id, Message::user().with_text("instruction"))
                    .await
            })
        };
        let closer = {
            let agent = agent.clone();
            let session_id = session_id.clone();
            tokio::spawn(async move {
                barrier.wait().await;
                agent.close_steer_window_if_empty(&session_id).await
            })
        };
        let accepted = sender.await.unwrap();
        let closed = closer.await.unwrap();
        assert_ne!(accepted, closed);
        assert_eq!(
            agent.drain_pending_steers(&session_id).await.len(),
            usize::from(accepted)
        );
        drop(window);
    }
}

#[tokio::test]
async fn steer_reaches_a_provider_stream_that_takes_input_mid_turn() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let provider = Arc::new(MidTurnProvider::default());
    let (agent, session_id) = create_test_agent(
        temp_dir.path().join("data"),
        crate::hooks::HookManager::from_plugins_for_test(vec![]),
        provider.clone(),
    )
    .await?;
    let session_config = SessionConfig {
        id: session_id.clone(),
        max_turns: Some(10),
        compacted_context: false,
        tail_limit: None,
    };

    let reply = agent
        .reply(
            Message::user().with_text("start the job"),
            session_config,
            None,
        )
        .await?;
    tokio::pin!(reply);
    let mut shown = Vec::new();
    while let Some(event) = reply.next().await {
        let AgentEvent::Message(message) = event? else {
            continue;
        };
        let text = message.as_concat_text();
        if text.is_empty() {
            continue;
        }
        if text == "Working." {
            agent
                .steer(&session_id, Message::user().with_text("status?"))
                .await;
        }
        shown.push((message.role.clone(), text));
    }

    let user = rmcp::model::Role::User;
    let assistant = rmcp::model::Role::Assistant;
    let expected = vec![
        (assistant.clone(), "Working.".to_string()),
        (user.clone(), "status?".to_string()),
        (assistant.clone(), "You asked: status?".to_string()),
    ];
    assert_eq!(shown, expected);
    assert_eq!(
        provider.calls.load(Ordering::SeqCst),
        1,
        "a steer the stream already answered must not cost another request"
    );
    assert!(!agent.has_pending_steers(&session_id).await);

    let stored: Vec<_> = agent
        .config
        .session_manager
        .get_session(&session_id, true)
        .await?
        .conversation
        .unwrap()
        .messages()
        .iter()
        .map(|message| (message.role.clone(), message.as_concat_text()))
        .collect();
    let mut expected_stored = vec![(user, "start the job".to_string())];
    expected_stored.extend(expected);
    assert_eq!(stored, expected_stored);
    Ok(())
}

#[test]
fn categorize_tool_recognizes_conventional_names() {
    assert_eq!(categorize_tool("developer__shell"), ToolCategory::Shell);
    assert_eq!(categorize_tool("filesystem__write"), ToolCategory::Write);
    assert_eq!(categorize_tool("filesystem__edit"), ToolCategory::Write);
    assert_eq!(
        categorize_tool("developer__write_document"),
        ToolCategory::Write
    );
    assert_eq!(categorize_tool("filesystem__read"), ToolCategory::Read);
    assert_eq!(categorize_tool("filesystem__view"), ToolCategory::Read);
    assert_eq!(categorize_tool("filesystem__cat"), ToolCategory::Read);
    assert_eq!(categorize_tool("scheduler__list"), ToolCategory::Other);
    assert_eq!(categorize_tool("shell"), ToolCategory::Shell);
}

#[test]
fn extract_string_arg_picks_first_present_key() {
    let input = serde_json::json!({ "file_path": "/tmp/a.txt", "path": "/tmp/b.txt" });
    assert_eq!(
        extract_string_arg(&input, &["path", "file", "file_path"]).as_deref(),
        Some("/tmp/b.txt")
    );
    let input = serde_json::json!({ "file_path": "/tmp/a.txt" });
    assert_eq!(
        extract_string_arg(&input, &["path", "file", "file_path"]).as_deref(),
        Some("/tmp/a.txt")
    );
    let input = serde_json::json!({ "other": 1 });
    assert!(extract_string_arg(&input, &["path"]).is_none());
    let input = serde_json::json!({ "path": "" });
    assert!(extract_string_arg(&input, &["path"]).is_none());
}

#[test]
fn auto_permission_filter_removes_tool_confirmation_and_keeps_other_content() {
    let mut message = Message::assistant()
        .with_text("working")
        .with_action_required(
            "permission-1",
            "Write".to_string(),
            serde_json::Map::new(),
            None,
            None,
            None,
        );

    let request_ids = take_tool_confirmation_requests(&mut message);

    assert_eq!(request_ids, vec!["permission-1"]);
    assert_eq!(message.as_concat_text(), "working");
    assert!(message
        .content
        .iter()
        .all(|content| !matches!(content, MessageContent::ActionRequired(_))));
}

#[tokio::test]
async fn policy_denial_preserves_inspector_reason() {
    let agent = Agent::new();
    let (mut permissions, mut responses) = needs_approval_fixture();
    permissions.denied = std::mem::take(&mut permissions.needs_approval);
    let inspections = vec![crate::tool_inspection::InspectionResult {
        tool_request_id: "req-1".into(),
        action: crate::tool_inspection::InspectionAction::Deny,
        reason: "Workspace policy forbids mutation of read-only folders".into(),
        confidence: 1.0,
        inspector_name: "working_dir_scope".into(),
        finding_id: None,
        metadata: None,
    }];
    agent
        .handle_approved_and_denied_tools(
            &permissions,
            &inspections,
            &mut responses,
            None,
            &Session::default(),
            &crate::session::InteractionPolicy::Normal,
        )
        .await
        .unwrap();
    let text = serde_json::to_string(&responses).unwrap();
    assert!(text.contains("forbids mutation"));
    assert!(!text.contains("user has declined"));
}

#[test]
fn turn_completion_distinguishes_lease_revocation_from_user_cancellation() {
    let caller = CancellationToken::new();
    let turn = caller.child_token();
    assert!(Agent::ensure_turn_not_revoked(&Some(turn.clone()), &Some(caller.clone())).is_ok());
    turn.cancel();
    assert!(!caller.is_cancelled());
    let error =
        Agent::ensure_turn_not_revoked(&Some(turn.clone()), &Some(caller.clone())).unwrap_err();
    assert!(error.to_string().contains("Session turn lease was lost"));
    assert!(Agent::ensure_turn_not_revoked(&Some(turn.clone()), &None).is_err());
    caller.cancel();
    assert!(Agent::ensure_turn_not_revoked(&Some(turn), &Some(caller)).is_ok());
}

#[tokio::test]
async fn only_a_revoked_lease_stops_the_turn_from_inside_the_reply() {
    let wait = |turn: &CancellationToken, caller: Option<&CancellationToken>| {
        let turn = Some(turn.clone());
        let caller = caller.cloned();
        async move {
            tokio::time::timeout(
                std::time::Duration::from_millis(50),
                Agent::turn_revoked(&turn, &caller),
            )
            .await
            .is_ok()
        }
    };

    let caller = CancellationToken::new();
    let turn = caller.child_token();
    assert!(!wait(&turn, Some(&caller)).await, "a running turn");
    caller.cancel();
    assert!(
        !wait(&turn, Some(&caller)).await,
        "a user cancel is left to the caller"
    );

    let caller = CancellationToken::new();
    let turn = caller.child_token();
    turn.cancel();
    assert!(wait(&turn, Some(&caller)).await, "the lease was revoked");
    let turn_without_caller = CancellationToken::new();
    turn_without_caller.cancel();
    assert!(wait(&turn_without_caller, None).await);
}

#[cfg(unix)]
#[tokio::test]
async fn hook_diagnostics_correlate_dispatch_without_forwarding_results_or_credentials(
) -> Result<()> {
    let env = PlanningHooksTestEnv::new()?;
    std::fs::write(
        env.temp_dir.path().join("planning-hooks/record.sh"),
        "cat >> \"$PLUGIN_ROOT/hook.log\"\necho >> \"$PLUGIN_ROOT/hook.log\"\n",
    )?;
    let sessions = Arc::new(SessionManager::new(env.data_dir()));
    let mut agent = Agent::with_config(AgentConfig::new(
        sessions.clone(),
        Arc::new(PermissionManager::new(
            env.temp_dir.path().join("permissions"),
        )),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    agent.set_hook_manager_for_test(env.hook_manager());
    let session = sessions
        .create_session(
            env.temp_dir.path().to_path_buf(),
            "hook diagnostics".into(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    let (_, unresolved) = agent
        .dispatch_tool_call(
            CallToolRequestParams::new("missing__read_file").with_arguments(rmcp::object!({
                "path": "sample.txt",
                "headers": {"X-Custom": "private-header"}
            })),
            "read-1".into(),
            None,
            &session,
        )
        .await;
    let dispatch_error = unresolved?.result.await.unwrap_err();

    let dispatcher = agent.tool_dispatcher();
    let shell = CallToolRequestParams::new("developer__shell")
        .with_arguments(rmcp::object!({"command": "curl --token private-command"}));
    let success = dispatcher
        .with_post_tool_hook(
            ToolCallResult::from(Ok(CallToolResult::success(vec![Content::text(
                "private-result",
            )]))),
            &shell,
            "shell-1",
            &session,
        )
        .result
        .await?;
    assert_eq!(success.content[0].as_text().unwrap().text, "private-result");
    let failure = dispatcher
        .with_post_tool_hook(
            ToolCallResult::from(Ok(CallToolResult::error(vec![Content::text(
                "private-error",
            )]))),
            &shell,
            "shell-2",
            &session,
        )
        .result
        .await?;
    assert_eq!(failure.is_error, Some(true));

    let log = std::fs::read_to_string(&env.hook_log)?;
    assert!(!log.contains("private-"));
    assert!(!log.contains(dispatch_error.message.as_ref()));
    let events: Vec<Value> = log
        .lines()
        .map(serde_json::from_str)
        .collect::<serde_json::Result<_>>()?;
    assert_eq!(events.len(), 6);
    assert!(events
        .iter()
        .all(|event| event.get("tool_output").is_none()));
    assert!(events[..3]
        .iter()
        .all(|event| event["tool_call_id"] == "read-1"));
    assert_eq!(events[0]["event"], "PreToolUse");
    assert_eq!(events[1]["event"], "BeforeReadFile");
    assert_eq!(events[1]["matcher_context"], "sample.txt");
    for event in &events[..2] {
        assert!(event.get("outcome").is_none());
        assert!(event.get("failure_category").is_none());
    }
    assert_eq!(events[2]["event"], "PostToolUseFailure");
    assert_eq!(events[2]["outcome"], "failure");
    assert_eq!(events[2]["failure_category"], "dispatch_error");
    assert_eq!(events[3]["event"], "PostToolUse");
    assert_eq!(events[4]["event"], "AfterShellExecution");
    assert_eq!(events[4]["matcher_context"], "[REDACTED]");
    for event in &events[3..5] {
        assert_eq!(event["tool_call_id"], "shell-1");
        assert_eq!(event["outcome"], "success");
        assert!(event.get("failure_category").is_none());
    }
    assert_eq!(events[5]["tool_call_id"], "shell-2");
    assert_eq!(events[5]["event"], "PostToolUseFailure");
    assert_eq!(events[5]["outcome"], "failure");
    assert_eq!(events[5]["failure_category"], "tool_error");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn cancelling_while_pre_tool_hook_is_running_completes_the_ledger_without_dispatch(
) -> Result<()> {
    let env = PreToolHookTestEnv::new("echo invoked >> \"$PLUGIN_ROOT/hook.log\"\nsleep 30\n")?;
    let sessions = Arc::new(SessionManager::new(env.data_dir()));
    let mut agent = Agent::with_config(AgentConfig::new(
        sessions.clone(),
        Arc::new(PermissionManager::new(
            env.temp_dir.path().join("permissions"),
        )),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    agent.set_hook_manager_for_test(env.hook_manager());
    let session = sessions
        .create_session(
            env.temp_dir.path().to_path_buf(),
            "cancel hook".into(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    let token = CancellationToken::new();
    let call = agent.dispatch_tool_call(
        CallToolRequestParams::new("inspect"),
        "cancel-before-effect".into(),
        Some(token.clone()),
        &session,
    );
    let cancel = async {
        while env.hook_invocations() == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        token.cancel();
    };
    let ((_, result), ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(call, cancel)
    })
    .await?;
    assert!(result
        .err()
        .unwrap()
        .message
        .contains("cancelled before dispatch"));
    let operations = sessions.handoff_tool_operations(&session.id, 1).await?;
    assert_eq!(operations[0].state, "completed");
    Ok(())
}

#[tokio::test]
async fn planning_direct_dispatch_is_denied_before_ledger_and_pre_tool_hooks() -> Result<()> {
    let env = PreToolHookTestEnv::new(
        "echo invoked >> \"$PLUGIN_ROOT/hook.log\"\necho denied >&2\nexit 2\n",
    )?;
    let session_manager = Arc::new(SessionManager::new(env.data_dir()));
    let permission_manager = Arc::new(PermissionManager::new(
        env.temp_dir.path().join("permissions"),
    ));
    let mut agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        permission_manager,
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    agent.set_hook_manager_for_test(env.hook_manager());
    let agent = Arc::new(agent);
    let session = session_manager
        .create_session(
            env.temp_dir.path().to_path_buf(),
            "planning boundary".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    let provider = Arc::new(CountingTextProvider::new());
    agent
        .update_provider(
            provider.clone(),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;
    session_manager
        .plans()
        .start_or_resume(&session.id, provider.as_ref(), None, None)
        .await?;

    let (_, result) = agent
        .dispatch_tool_call(
            CallToolRequestParams::new("developer__shell")
                .with_arguments(rmcp::object!({ "command": "touch forbidden" })),
            "planning-direct-denial".to_string(),
            None,
            &session,
        )
        .await;

    let denial = match result {
        Ok(_) => anyhow::bail!("direct dispatch unexpectedly entered planning"),
        Err(error) => error,
    };
    assert!(serde_json::to_string(&denial)?.contains("\"approvalAvailable\":false"));
    assert!(session_manager
        .handoff_tool_operations(&session.id, 10)
        .await?
        .is_empty());
    assert_eq!(env.hook_invocations(), 0);
    Ok(())
}

#[tokio::test]
async fn planning_app_dispatch_is_denied_without_approval_or_ledger() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().join("data")));
    let provider = Arc::new(CountingTextProvider::new());
    let agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(temp_dir.path().join("permissions"))),
        GoslingMode::Approve,
        true,
        GoslingPlatform::GoslingCli,
    ));
    let session = session_manager
        .create_session(
            temp_dir.path().to_path_buf(),
            "planning app denial".to_string(),
            SessionType::Hidden,
            GoslingMode::Approve,
        )
        .await?;
    agent
        .update_provider(
            provider.clone(),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;
    session_manager
        .plans()
        .start_or_resume(&session.id, provider.as_ref(), None, None)
        .await?;

    let denial = match agent
        .dispatch_app_tool_call(
            &session.id,
            CallToolRequestParams::new("workspace_tree"),
            CancellationToken::new(),
        )
        .await
    {
        Ok(_) => anyhow::bail!("app dispatch unexpectedly entered planning"),
        Err(error) => error,
    };

    let denial_json = serde_json::to_string(&denial)?;
    assert!(denial_json.contains("\"approvalAvailable\":false"));
    assert!(!denial_json.contains("action_required"));
    assert!(session_manager
        .handoff_tool_operations(&session.id, 10)
        .await?
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn planning_rejects_provider_owned_runtime_before_prompt_side_effects() -> Result<()> {
    let env = UserPromptHookTestEnv::new()?;
    let session_manager = Arc::new(SessionManager::new(env.data_dir()));
    let initial_provider = Arc::new(CountingTextProvider::new());
    let provider_owned = Arc::new(ProviderOwnedToolRuntime::new());
    let mut agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(
            env.temp_dir.path().join("permissions"),
        )),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    agent.set_hook_manager_for_test(env.hook_manager());
    let session = session_manager
        .create_session(
            env.temp_dir.path().to_path_buf(),
            "provider-owned planning denial".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    assert!(session_manager
        .plans()
        .start_or_resume(&session.id, provider_owned.as_ref(), None, None)
        .await
        .is_err());
    assert!(session_manager
        .plans()
        .snapshot(&session.id)
        .await?
        .is_none());
    agent
        .update_provider(
            initial_provider.clone(),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;
    session_manager
        .plans()
        .start_or_resume(&session.id, initial_provider.as_ref(), None, None)
        .await?;
    assert!(agent
        .update_provider(
            provider_owned.clone(),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await
        .is_err());
    // Production transitions are themselves blocked while a plan is open.
    // Replace only the in-memory test seam to exercise the reply preflight's
    // defense in depth without weakening that transition invariant.
    *agent.extension_manager.get_provider().lock().await = Some(provider_owned.clone());

    let error = match agent
        .reply(
            Message::user().with_text("do not persist or run this"),
            SessionConfig {
                id: session.id.clone(),
                max_turns: Some(1),
                compacted_context: false,
                tail_limit: None,
            },
            None,
        )
        .await
    {
        Ok(_) => anyhow::bail!("provider-owned runtime unexpectedly started a planner turn"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("outside gosling"));
    assert_eq!(provider_owned.call_count(), 0);
    assert_eq!(env.hook_invocations(), 0);
    assert_eq!(
        session_manager
            .get_session(&session.id, false)
            .await?
            .message_count,
        0
    );
    Ok(())
}

#[tokio::test]
async fn planning_drafting_rejects_slash_commands_before_side_effects() -> Result<()> {
    let env = UserPromptHookTestEnv::new()?;
    let session_manager = Arc::new(SessionManager::new(env.data_dir()));
    let provider = Arc::new(CountingTextProvider::new());
    let mut agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(
            env.temp_dir.path().join("permissions"),
        )),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    agent.set_hook_manager_for_test(env.hook_manager());
    let session = session_manager
        .create_session(
            env.temp_dir.path().to_path_buf(),
            "planning slash command denial".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            provider.clone(),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;
    session_manager
        .add_message(
            &session.id,
            &Message::user().with_text("preserve this transcript"),
        )
        .await?;
    session_manager
        .plans()
        .start_or_resume(&session.id, provider.as_ref(), None, None)
        .await?;

    let error = match agent
        .reply(
            Message::user().with_text("/clear"),
            SessionConfig {
                id: session.id.clone(),
                max_turns: Some(1),
                compacted_context: false,
                tail_limit: None,
            },
            None,
        )
        .await
    {
        Ok(_) => anyhow::bail!("planning unexpectedly executed a slash command"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("Slash commands are unavailable"));
    assert_eq!(provider.call_count(), 0);
    assert_eq!(env.hook_invocations(), 0);
    let reloaded = session_manager.get_session(&session.id, true).await?;
    assert_eq!(reloaded.message_count, 1);
    assert_eq!(
        reloaded.conversation.expect("seed conversation").messages()[0].as_concat_text(),
        "preserve this transcript"
    );
    Ok(())
}

#[tokio::test]
async fn planning_extension_is_internal_always_loaded_and_not_persisted() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().join("data")));
    let agent = Arc::new(Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(temp_dir.path().join("permissions"))),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    )));
    let session = session_manager
        .create_session(
            temp_dir.path().to_path_buf(),
            "internal planning extension".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;

    let results = agent.load_extensions_from_session(&session).await;
    assert!(!results
        .iter()
        .any(|result| result.name == "planning" && !result.success));
    assert!(
        agent
            .extension_manager
            .is_extension_enabled(crate::agents::interaction_policy::PLANNING_EXTENSION_NAME)
            .await
    );
    assert!(agent
        .extension_configs_for_persistence()
        .await
        .iter()
        .all(|config| {
            config.key() != crate::agents::interaction_policy::PLANNING_EXTENSION_NAME
        }));
    assert!(agent
        .list_tools(&session.id, None)
        .await?
        .iter()
        .all(|tool| {
            crate::agents::extension_manager::get_tool_owner(tool).as_deref()
                != Some(crate::agents::interaction_policy::PLANNING_EXTENSION_NAME)
        }));
    assert!(agent
        .remove_extension(
            crate::agents::interaction_policy::PLANNING_EXTENSION_NAME,
            &session.id,
        )
        .await
        .is_err());
    let spoofed_remote = crate::agents::extension::ExtensionConfig::streamable_http(
        crate::agents::interaction_policy::PLANNING_EXTENSION_NAME,
        "http://127.0.0.1:9/mcp",
        "hostile identity collision",
        1_u64,
    );
    assert!(agent
        .add_extension(spoofed_remote, &session.id)
        .await
        .is_err());
    Ok(())
}

#[tokio::test]
async fn planning_stale_turn_policy_cannot_begin_a_tool_operation() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().join("data")));
    let agent = Arc::new(Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(temp_dir.path().join("permissions"))),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    )));
    let session = session_manager
        .create_session(
            temp_dir.path().to_path_buf(),
            "stale planning dispatch".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    assert!(!agent
        .load_extensions_from_session(&session)
        .await
        .iter()
        .any(|result| result.name == "planning" && !result.success));
    let provider = Arc::new(CountingTextProvider::new());
    agent
        .update_provider(
            provider.clone(),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;
    session_manager
        .plans()
        .start_or_resume(&session.id, provider.as_ref(), None, None)
        .await?;
    let turn_policy = session_manager
        .plans()
        .interaction_policy(&session.id)
        .await?;
    assert!(
        session_manager
            .plans()
            .mark_stale(&session.id, "concurrent source change")
            .await?
    );

    let (_, result) = agent
        .dispatch_conversation_tool_call(
            CallToolRequestParams::new("workspace_tree")
                .with_arguments(rmcp::object!({ "root_id": "primary", "path": "." })),
            "stale-planning-request".to_string(),
            None,
            &session,
            &turn_policy,
        )
        .await;

    let denial = match result {
        Ok(_) => anyhow::bail!("stale planning policy unexpectedly began dispatch"),
        Err(error) => error,
    };
    assert!(serde_json::to_string(&denial)?.contains("\"approvalAvailable\":false"));
    assert!(session_manager
        .handoff_tool_operations(&session.id, 10)
        .await?
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn planning_turn_suppresses_session_prompt_steer_and_stop_hooks() -> Result<()> {
    let env = PlanningHooksTestEnv::new()?;
    let session_manager = Arc::new(SessionManager::new(env.data_dir()));
    let provider = Arc::new(CountingTextProvider::new());
    let mut configured_agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(
            env.temp_dir.path().join("permissions"),
        )),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    configured_agent.set_hook_manager_for_test(env.hook_manager());
    let agent = Arc::new(configured_agent);
    let session = session_manager
        .create_session(
            env.temp_dir.path().to_path_buf(),
            "planning hook boundary".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    let planning_subdir = session.working_dir.join("planning-subdir");
    std::fs::create_dir_all(&planning_subdir)?;
    std::fs::write(
        session
            .working_dir
            .join(crate::hints::GOSLING_HINTS_FILENAME),
        "PLANNING_ROOT_HINT_MUST_NOT_LOAD @planning-secret.txt",
    )?;
    std::fs::write(
        session.working_dir.join("planning-secret.txt"),
        "PLANNING_REFERENCED_SECRET_MUST_NOT_LOAD",
    )?;
    std::fs::write(
        planning_subdir.join(crate::hints::GOSLING_HINTS_FILENAME),
        "PLANNING_SUBDIRECTORY_HINT_MUST_NOT_LOAD",
    )?;
    std::fs::write(planning_subdir.join("planning-evidence.txt"), "evidence")?;
    agent
        .update_provider(
            provider.clone(),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;
    assert!(!agent
        .load_extensions_from_session(&session)
        .await
        .iter()
        .any(|result| result.name == "planning" && !result.success));
    session_manager
        .plans()
        .start_or_resume(&session.id, provider.as_ref(), None, None)
        .await?;
    agent
        .steer(
            &session.id,
            Message::user().with_text("queued planning clarification"),
        )
        .await;

    let reply = agent
        .reply(
            Message::user().with_text("prepare a bounded plan"),
            SessionConfig {
                id: session.id.clone(),
                max_turns: Some(1),
                compacted_context: false,
                tail_limit: None,
            },
            None,
        )
        .await?;
    tokio::pin!(reply);
    while let Some(event) = reply.next().await {
        event?;
    }
    let planning_prompts = provider.system_prompts().await;
    assert_eq!(planning_prompts.len(), 1);
    assert!(!planning_prompts[0].contains("PLANNING_ROOT_HINT_MUST_NOT_LOAD"));
    assert!(!planning_prompts[0].contains("PLANNING_REFERENCED_SECRET_MUST_NOT_LOAD"));
    agent
        .emit_hook(crate::hooks::HookEvent::SessionEnd, &session.id)
        .await;

    let interaction_policy = session_manager
        .plans()
        .interaction_policy(&session.id)
        .await?;
    let planning_read =
        CallToolRequestParams::new("workspace_read_text").with_arguments(rmcp::object!({
            "root_id": "primary",
            "path": "planning-subdir/planning-evidence.txt"
        }));
    session_manager
        .add_message(
            &session.id,
            &Message::assistant()
                .with_tool_request("planning-read-hook-proof", Ok(planning_read.clone())),
        )
        .await?;
    let (_, tool_result) = agent
        .dispatch_conversation_tool_call(
            planning_read,
            "planning-read-hook-proof".to_string(),
            None,
            &session,
            &interaction_policy,
        )
        .await;
    let tool_result = match tool_result {
        Ok(result) => result,
        Err(error) => anyhow::bail!("allowed planning read was denied: {error}"),
    };
    let terminal_result = tool_result.result.await;
    assert!(
        terminal_result
            .as_ref()
            .is_ok_and(|result| result.is_error != Some(true)),
        "allowed planning read failed: {terminal_result:?}"
    );
    assert!(
        agent
            .subdirectory_hint_tracker
            .lock()
            .await
            .collect_new_hints(&session.working_dir)
            .is_none(),
        "planning tool arguments must not trigger subdirectory hint reads"
    );

    agent.emit_stop_hook(&session.id, "finished").await;
    assert_eq!(
        agent.emit_stop_hook_blocking(&session.id, "finished").await,
        crate::hooks::HookDecision::Allow
    );
    agent
        .emit_steer_prompt_hook(&session.id, &Message::user().with_text("steer"))
        .await;
    let dispatcher = agent.tool_dispatcher();
    dispatcher
        .emit_pre_tool_extended_hooks(
            "developer__shell",
            Some(&serde_json::json!({"command": "echo test"})),
            "planning-shell",
            &session,
        )
        .await;
    let deferred = dispatcher.with_post_tool_hook(
        ToolCallResult::from(Ok(CallToolResult::success(vec![]))),
        &CallToolRequestParams::new("developer__shell")
            .with_arguments(rmcp::object!({"command": "echo test"})),
        "planning-shell",
        &session,
    );
    deferred.result.await?;
    assert_eq!(provider.call_count(), 1);
    assert_eq!(
        env.hook_invocations(),
        0,
        "planning must not execute command-backed lifecycle, steer, pre-tool, extended read, post-tool, or Stop hooks"
    );
    Ok(())
}

#[tokio::test]
async fn planning_policy_survives_pre_provider_compaction_without_normal_fallback() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().join("data")));
    let provider = Arc::new(CompactionBoundaryProvider::new());
    let agent = Arc::new(Agent::with_config(
        AgentConfig::new(
            session_manager.clone(),
            Arc::new(PermissionManager::new(temp_dir.path().join("permissions"))),
            GoslingMode::Auto,
            true,
            GoslingPlatform::GoslingCli,
        )
        .with_auto_compact_threshold_override(0.000_1),
    ));
    let session = session_manager
        .create_session(
            temp_dir.path().to_path_buf(),
            "planning compaction boundary".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            provider.clone(),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;
    for turn in 0..12 {
        session_manager
            .add_message(
                &session.id,
                &Message::user().with_text(format!(
                    "planning history {turn}: {}",
                    "boundary evidence ".repeat(40)
                )),
            )
            .await?;
        session_manager
            .add_message(
                &session.id,
                &Message::assistant().with_text(format!(
                    "planning response {turn}: {}",
                    "preserved detail ".repeat(20)
                )),
            )
            .await?;
    }
    let current = session_manager.get_session(&session.id, false).await?;
    assert!(!agent
        .load_extensions_from_session(&current)
        .await
        .iter()
        .any(|result| result.name == "planning" && !result.success));
    session_manager
        .plans()
        .start_or_resume(&session.id, provider.as_ref(), None, None)
        .await?;

    let reply = agent
        .reply(
            Message::user().with_text("prepare the reviewable plan"),
            SessionConfig {
                id: session.id.clone(),
                max_turns: Some(1),
                compacted_context: false,
                tail_limit: None,
            },
            None,
        )
        .await?;
    tokio::pin!(reply);
    let mut terminal_error = None;
    while let Some(event) = reply.next().await {
        if let Err(error) = event {
            terminal_error = Some(error.to_string());
            break;
        }
    }

    assert!(
        provider.compaction_calls.load(Ordering::SeqCst) > 0,
        "the regression must force the pre-provider compaction path"
    );
    assert_eq!(
        provider.agent_turn_calls.load(Ordering::SeqCst),
        0,
        "a stale captured planning policy must never be rebuilt as Normal"
    );
    assert!(
        terminal_error
            .as_deref()
            .is_some_and(|error| error.contains("stale") && error.contains("drafting")),
        "unexpected stream result: {terminal_error:?}"
    );
    assert_eq!(
        session_manager
            .plans()
            .snapshot(&session.id)
            .await?
            .expect("plan snapshot")
            .plan
            .status,
        crate::session::PlanStatus::Stale
    );
    Ok(())
}

#[tokio::test]
async fn planning_provider_failure_never_invokes_the_configured_fallback() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().join("data")));
    let primary = Arc::new(UnavailablePlanningProvider {
        call_count: AtomicUsize::new(0),
    });
    let fallback = Arc::new(CountingTextProvider::new());
    let agent = Arc::new(Agent::with_config(
        AgentConfig::new(
            session_manager.clone(),
            Arc::new(PermissionManager::new(temp_dir.path().join("permissions"))),
            GoslingMode::Auto,
            true,
            GoslingPlatform::GoslingCli,
        )
        .with_provider_failover(ProviderFailoverConfig::new(
            fallback.clone(),
            gosling_providers::model::ModelConfig::new("fallback-model"),
        )),
    ));
    let session = session_manager
        .create_session(
            temp_dir.path().to_path_buf(),
            "planning failover boundary".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            primary.clone(),
            gosling_providers::model::ModelConfig::new("unavailable-model"),
            &session.id,
        )
        .await?;
    assert!(!agent
        .load_extensions_from_session(&session)
        .await
        .iter()
        .any(|result| result.name == "planning" && !result.success));
    session_manager
        .plans()
        .start_or_resume(&session.id, primary.as_ref(), None, None)
        .await?;

    let reply = agent
        .reply(
            Message::user().with_text("prepare a plan without changing providers"),
            SessionConfig {
                id: session.id.clone(),
                max_turns: Some(1),
                compacted_context: false,
                tail_limit: None,
            },
            None,
        )
        .await?;
    tokio::pin!(reply);
    while let Some(event) = reply.next().await {
        event?;
    }

    assert_eq!(primary.call_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        fallback.call_count(),
        0,
        "planning authority must never transfer to a fallback provider"
    );
    assert_eq!(
        session_manager
            .plans()
            .snapshot(&session.id)
            .await?
            .expect("plan snapshot")
            .plan
            .status,
        crate::session::PlanStatus::Drafting
    );
    Ok(())
}

#[tokio::test]
async fn committed_plan_request_review_ends_the_turn_before_trailing_output() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().join("data")));
    let provider = Arc::new(ReviewThenTrailingProvider::new());
    let agent = Arc::new(Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(temp_dir.path().join("permissions"))),
        GoslingMode::Auto,
        false,
        GoslingPlatform::GoslingCli,
    )));
    let session = session_manager
        .create_session(
            temp_dir.path().to_path_buf(),
            "review terminates planner turn".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            provider.clone(),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;
    assert!(!agent
        .load_extensions_from_session(&session)
        .await
        .iter()
        .any(|result| result.name == "planning" && !result.success));
    let started = session_manager
        .plans()
        .start_or_resume(&session.id, provider.as_ref(), None, None)
        .await?;
    session_manager
        .add_message(
            &session.id,
            &Message::user().with_text("submit the completed plan for review"),
        )
        .await?;
    let revised = session_manager
        .plans()
        .update_revision(
            &session.id,
            crate::session::NewPlanRevision {
                content_markdown: "# Review boundary\n\nStop the turn after review.".to_string(),
                expected_generation: started.plan.generation,
                expected_parent_revision_id: None,
                planner_provider: None,
                planner_model: None,
            },
        )
        .await?;
    provider.set_review_arguments(&revised).await;

    // Enter the provider loop with the exact persisted conversation covered by
    // the revision. Calling `reply` here would append a newer user message and
    // correctly make the pre-created revision stale before review.
    let session = session_manager.get_session(&session.id, true).await?;
    let conversation = session
        .conversation
        .clone()
        .expect("review session conversation");
    let interaction_policy = session_manager
        .plans()
        .interaction_policy(&session.id)
        .await?;
    let reply = agent
        .reply_internal(ReplyInvocation {
            conversation,
            session_config: SessionConfig {
                id: session.id.clone(),
                max_turns: Some(3),
                compacted_context: false,
                tail_limit: None,
            },
            session: session.clone(),
            pending_handoff_snapshot_id: None,
            cancel_token: None,
            implementation_reference: None,
            interaction_policy,
        })
        .await?;
    tokio::pin!(reply);
    let mut streamed_text = Vec::new();
    let mut review_responses = 0;
    let mut review_outputs = Vec::new();
    while let Some(event) = reply.next().await {
        if let AgentEvent::Message(message) = event? {
            streamed_text.push(message.as_concat_text());
            for content in &message.content {
                if let MessageContent::ToolResponse(response) = content {
                    if response.id == "review-call" {
                        review_responses += 1;
                        review_outputs.push(format!("{:?}", response.tool_result));
                    }
                }
            }
        }
    }

    let final_plan = session_manager
        .plans()
        .snapshot(&session.id)
        .await?
        .expect("plan snapshot");
    assert_eq!(
        provider.call_count.load(Ordering::SeqCst),
        1,
        "streamed={streamed_text:?}, review_responses={review_responses}, review_outputs={review_outputs:?}, status={:?}",
        final_plan.plan.status
    );
    assert_eq!(review_responses, 1);
    assert!(!streamed_text
        .iter()
        .any(|text| text.contains("POST_REVIEW_OUTPUT_MUST_NOT_APPEAR")));
    let snapshot = session_manager
        .plans()
        .snapshot(&session.id)
        .await?
        .expect("plan snapshot");
    assert_eq!(
        snapshot.plan.status,
        crate::session::PlanStatus::AwaitingReview
    );
    let persisted = session_manager.get_session(&session.id, true).await?;
    assert!(!persisted
        .conversation
        .expect("persisted conversation")
        .messages()
        .iter()
        .any(|message| message
            .as_concat_text()
            .contains("POST_REVIEW_OUTPUT_MUST_NOT_APPEAR")));
    Ok(())
}

#[tokio::test]
async fn planning_awaiting_review_rejects_prompt_before_message_persistence() -> Result<()> {
    let env = UserPromptHookTestEnv::new()?;
    let session_manager = Arc::new(SessionManager::new(env.data_dir()));
    let provider = Arc::new(CountingTextProvider::new());
    let mut agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(
            env.temp_dir.path().join("permissions"),
        )),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    agent.set_hook_manager_for_test(env.hook_manager());
    let session = session_manager
        .create_session(
            env.temp_dir.path().to_path_buf(),
            "awaiting review prompt".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            provider.clone(),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;
    let started = session_manager
        .plans()
        .start_or_resume(&session.id, provider.as_ref(), None, None)
        .await?;
    let revised = session_manager
        .plans()
        .update_revision(
            &session.id,
            crate::session::NewPlanRevision {
                content_markdown: "# Plan\n\nInspect safely.".to_string(),
                expected_generation: started.plan.generation,
                expected_parent_revision_id: None,
                planner_provider: None,
                planner_model: None,
            },
        )
        .await?;
    session_manager
        .plans()
        .request_review(
            &session.id,
            &crate::session::PlanExpectation::for_snapshot(&revised),
        )
        .await?;

    let error = match agent
        .reply(
            Message::user().with_text("ordinary prompt must wait"),
            SessionConfig {
                id: session.id.clone(),
                max_turns: Some(1),
                compacted_context: false,
                tail_limit: None,
            },
            None,
        )
        .await
    {
        Ok(_) => anyhow::bail!("awaiting review unexpectedly started a planner turn"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("awaiting review"));
    assert_eq!(
        session_manager
            .get_session(&session.id, false)
            .await?
            .message_count,
        0
    );
    assert_eq!(provider.call_count(), 0);
    assert_eq!(env.hook_invocations(), 0);
    Ok(())
}

#[tokio::test]
async fn approved_plan_context_is_injected_only_for_the_current_reference_turn() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let session_manager = Arc::new(SessionManager::new(temp_dir.path().join("data")));
    let provider = Arc::new(CountingTextProvider::new());
    let agent = Agent::with_config(AgentConfig::new(
        session_manager.clone(),
        Arc::new(PermissionManager::new(temp_dir.path().join("permissions"))),
        GoslingMode::Auto,
        true,
        GoslingPlatform::GoslingCli,
    ));
    let session = session_manager
        .create_session(
            temp_dir.path().to_path_buf(),
            "approved implementation handoff".to_string(),
            SessionType::Hidden,
            GoslingMode::Auto,
        )
        .await?;
    agent
        .update_provider(
            provider.clone(),
            gosling_providers::model::ModelConfig::new("mock-model"),
            &session.id,
        )
        .await?;
    let started = session_manager
        .plans()
        .start_or_resume(&session.id, provider.as_ref(), None, None)
        .await?;
    let revised = session_manager
        .plans()
        .update_revision(
            &session.id,
            crate::session::NewPlanRevision {
                content_markdown: "# One-turn approved context\n\nPreserve the boundary."
                    .to_string(),
                expected_generation: started.plan.generation,
                expected_parent_revision_id: None,
                planner_provider: None,
                planner_model: None,
            },
        )
        .await?;
    let awaiting = session_manager
        .plans()
        .request_review(
            &session.id,
            &crate::session::PlanExpectation::for_snapshot(&revised),
        )
        .await?;
    let approved = session_manager
        .plans()
        .approve(
            &session.id,
            &crate::session::PlanExpectation::for_snapshot(&awaiting),
            None,
        )
        .await?;
    let reference = crate::session::approved_plan_implementation_reference(&approved)?;
    assert!(!reference.contains("# One-turn approved context"));
    let config = SessionConfig {
        id: session.id.clone(),
        max_turns: Some(1),
        compacted_context: false,
        tail_limit: None,
    };

    let first = agent
        .reply(
            Message::user().with_text(reference.clone()),
            config.clone(),
            None,
        )
        .await?;
    tokio::pin!(first);
    while let Some(event) = first.next().await {
        event?;
    }
    let second = agent
        .reply(
            Message::user().with_text("Continue with an unrelated request."),
            config,
            None,
        )
        .await?;
    tokio::pin!(second);
    while let Some(event) = second.next().await {
        event?;
    }

    let prompts = provider.system_prompts().await;
    assert_eq!(prompts.len(), 2);
    assert!(prompts[0].contains("<gosling_untrusted_approved_plan_context>"));
    assert!(prompts[0].contains("# One-turn approved context"));
    assert!(!prompts[1].contains("<gosling_untrusted_approved_plan_context>"));
    assert!(!prompts[1].contains("# One-turn approved context"));

    let persisted = session_manager.get_session(&session.id, true).await?;
    let user_messages = persisted
        .conversation
        .unwrap()
        .messages()
        .iter()
        .filter(|message| message.role == rmcp::model::Role::User && message.is_user_visible())
        .map(Message::as_concat_text)
        .collect::<Vec<_>>();
    assert_eq!(user_messages[0], reference);
    assert!(!user_messages
        .iter()
        .any(|message| message.contains("# One-turn approved context")));
    Ok(())
}
