use async_stream::try_stream;
use futures::stream::{self, BoxStream};
use futures::{Stream, StreamExt};
use rmcp::model::CallToolResult;
use std::collections::HashMap;
use std::future::Future;
use tokio_util::sync::CancellationToken;

use std::path::{Path, PathBuf};

use crate::config::permission::PermissionLevel;
use crate::config::{Config, ConfigError};
use crate::conversation::message::Message;
use crate::mcp_utils::ToolResult;
use crate::permission::permission_confirmation::PrincipalType;
use crate::permission::Permission;
use crate::permission::PermissionConfirmation;
use rmcp::model::{Content, ServerNotification};

/// Context passed through the tool call dispatch chain.
#[derive(Clone)]
pub struct ToolCallContext {
    pub session_id: String,
    pub working_dir: Option<PathBuf>,
    pub tool_call_request_id: Option<String>,
    pub tool_operation_id: Option<String>,
    pub(super) extension_name: Option<String>,
    pub(crate) interaction_policy: Option<crate::session::InteractionPolicy>,
    pub(crate) user_confirmed: bool,
    pub(super) dispatcher: Option<std::sync::Arc<super::agent::ToolDispatcher>>,
    pub(crate) dispatch_origin: crate::agents::interaction_policy::DispatchOrigin,
}

impl ToolCallContext {
    pub fn new(
        session_id: String,
        working_dir: Option<PathBuf>,
        tool_call_request_id: Option<String>,
    ) -> Self {
        Self {
            session_id,
            working_dir,
            tool_call_request_id,
            tool_operation_id: None,
            extension_name: None,
            interaction_policy: None,
            user_confirmed: false,
            dispatcher: None,
            dispatch_origin: crate::agents::interaction_policy::DispatchOrigin::AgentDirect,
        }
    }

    pub fn with_tool_operation_id(mut self, tool_operation_id: String) -> Self {
        self.tool_operation_id = Some(tool_operation_id);
        self
    }

    pub(crate) fn with_interaction_policy(
        mut self,
        interaction_policy: crate::session::InteractionPolicy,
    ) -> Self {
        self.interaction_policy = Some(interaction_policy);
        self
    }

    pub(crate) fn with_dispatch_origin(
        mut self,
        dispatch_origin: crate::agents::interaction_policy::DispatchOrigin,
    ) -> Self {
        self.dispatch_origin = dispatch_origin;
        self
    }

    pub fn working_dir_str(&self) -> Option<&str> {
        self.working_dir.as_ref().and_then(|p| p.to_str())
    }
}

// ToolCallResult combines the result of a tool call with an optional notification stream that
// can be used to receive notifications from the tool.
pub struct ToolCallResult {
    pub result: Box<dyn Future<Output = ToolResult<rmcp::model::CallToolResult>> + Send + Unpin>,
    pub notification_stream: Option<Box<dyn Stream<Item = ServerNotification> + Send + Unpin>>,
    pub action_required_stream: Option<Box<dyn Stream<Item = Message> + Send + Unpin>>,
}

impl From<ToolResult<rmcp::model::CallToolResult>> for ToolCallResult {
    fn from(result: ToolResult<rmcp::model::CallToolResult>) -> Self {
        Self {
            result: Box::new(futures::future::ready(result)),
            notification_stream: None,
            action_required_stream: None,
        }
    }
}

use super::agent::{tool_stream, ToolOperationGuard, ToolStream};
use crate::agents::Agent;
use crate::conversation::message::ToolRequest;
use crate::session::Session;
use crate::tool_inspection::{
    flagged_folder_for_request, get_security_finding_id_from_results,
    inspector_requires_approval_for_request, security_prompt_for_request,
    single_flagged_domain_for_request,
};

pub const DECLINED_RESPONSE: &str = "The user has declined to run this tool. \
    DO NOT attempt to call this tool again. \
    If there are no alternative methods to proceed, clearly explain the situation and STOP.";

pub const SUBAGENT_APPROVAL_UNAVAILABLE_RESPONSE: &str =
    "This tool call was blocked by a safety inspector and cannot be escalated for approval \
    inside a delegated subagent. DO NOT attempt to call this tool again with the same or \
    equivalent arguments. If there are no alternative methods to proceed, clearly explain the \
    situation to the parent agent and STOP.";

pub const CHAT_MODE_TOOL_SKIPPED_RESPONSE: &str = "Let the user know the tool call was skipped in gosling chat mode. \
                                        DO NOT apologize for skipping the tool call. DO NOT say sorry. \
                                        Provide an explanation of what the tool call would do, structured as a \
                                        plan for the user. Again, DO NOT apologize. \
                                        **Example Plan:**\n \
                                        1. **Identify Task Scope** - Determine the purpose and expected outcome.\n \
                                        2. **Outline Steps** - Break down the steps.\n \
                                        If needed, adjust the explanation based on user preferences or questions.";

/// Opens the result of a call an inspector or the permission policy denied; the reason follows.
pub const POLICY_DENIED_RESPONSE_PREFIX: &str = "Tool denied by policy: ";

/// Result of a call the permission policy denied without an inspector naming a reason.
pub const PERMISSION_DENIED_RESPONSE: &str = "Tool denied by current permissions.";

/// Why a tool call was answered with an error result without the tool running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCallRefusal<'a> {
    /// An inspector (permissions, repetition, egress, security, working-directory scope) denied
    /// the call. `None` when the permission policy gave no reason.
    Denied { reason: Option<&'a str> },
    /// The user declined the call at an approval prompt.
    DeclinedByUser,
    /// A delegated subagent's call needed an approval nobody can give.
    ApprovalUnavailableInSubagent,
    /// Chat mode answers tool calls without running them.
    SkippedInChatMode,
}

impl<'a> ToolCallRefusal<'a> {
    /// The refusal a tool result records, or `None` for the result of a tool that ran.
    pub fn of(result: &'a CallToolResult) -> Option<Self> {
        if result.is_error != Some(true) {
            return None;
        }
        let [content] = result.content.as_slice() else {
            return None;
        };
        let text = content.as_text()?.text.as_str();
        match text {
            DECLINED_RESPONSE => Some(Self::DeclinedByUser),
            SUBAGENT_APPROVAL_UNAVAILABLE_RESPONSE => Some(Self::ApprovalUnavailableInSubagent),
            CHAT_MODE_TOOL_SKIPPED_RESPONSE => Some(Self::SkippedInChatMode),
            PERMISSION_DENIED_RESPONSE => Some(Self::Denied { reason: None }),
            _ => text
                .strip_prefix(POLICY_DENIED_RESPONSE_PREFIX)
                .map(|reason| Self::Denied {
                    reason: Some(reason),
                }),
        }
    }
}

impl Agent {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_approval_tool_requests<'a>(
        &'a self,
        tool_requests: &'a [ToolRequest],
        tool_futures: &'a mut Vec<(String, ToolStream)>,
        request_to_response_map: &'a mut HashMap<String, Message>,
        cancellation_token: Option<CancellationToken>,
        session: &'a Session,
        interaction_policy: &'a crate::session::InteractionPolicy,
        inspection_results: &'a [crate::tool_inspection::InspectionResult],
    ) -> BoxStream<'a, anyhow::Result<Message>> {
        try_stream! {
        for request in tool_requests.iter() {
            if crate::utils::is_token_cancelled(&cancellation_token) {
                return;
            }
            if let Ok(tool_call) = request.tool_call.clone() {
                let security_message =
                    security_prompt_for_request(&request.id, inspection_results)
                        .map(str::to_string);
                let single_flagged_domain =
                    single_flagged_domain_for_request(&request.id, inspection_results);
                let flagged_folder = flagged_folder_for_request(&request.id, inspection_results);
                let needs_answer = security_message.is_some()
                    || inspector_requires_approval_for_request(&request.id, inspection_results);

                let (confirmation, user_confirmed) = loop {
                    let mut mode_changes = self.gosling_mode_changes.subscribe();
                    let confirmation_rx = self.tool_confirmation_router.register(request.id.clone()).await;
                    let auto_approve = tokio::select! {
                        biased;
                        _ = crate::utils::wait_for_cancellation(&cancellation_token) => return,
                        mode = self.gosling_mode() => mode == crate::config::GoslingMode::Auto
                            && !needs_answer,
                    };

                    let action_required_msg = Message::assistant()
                        .with_action_required(
                            request.id.clone(),
                            tool_call.name.to_string().clone(),
                            tool_call.arguments.clone().unwrap_or_default(),
                            security_message.clone(),
                            single_flagged_domain.clone(),
                            flagged_folder.clone(),
                        )
                        .user_only();
                    if !auto_approve {
                        yield action_required_msg;
                    }

                    let (confirmation, user_confirmed) = if auto_approve {
                        (PermissionConfirmation {
                            principal_type: PrincipalType::Tool,
                            permission: Permission::AllowOnce,
                        }, false)
                    } else {
                        let mut confirmation_rx = confirmation_rx;
                        loop {
                            tokio::select! {
                                biased;
                                _ = crate::utils::wait_for_cancellation(&cancellation_token) => return,
                                confirmation_result = &mut confirmation_rx => {
                                    break match confirmation_result {
                                        Ok(confirmation) => (confirmation, true),
                                        Err(_) => (PermissionConfirmation {
                                            principal_type: PrincipalType::Tool,
                                            permission: Permission::Cancel,
                                        }, false),
                                    };
                                }
                                changed = mode_changes.changed(), if !needs_answer => {
                                    if changed.is_ok() && *mode_changes.borrow() == crate::config::GoslingMode::Auto {
                                        break (PermissionConfirmation {
                                            principal_type: PrincipalType::Tool,
                                            permission: Permission::AllowOnce,
                                        }, false);
                                    }
                                }
                            }
                        }
                    };

                    let saved = match confirmation.permission {
                        Permission::AlwaysAllow if security_message.is_some() => {
                            Err(anyhow::anyhow!("This security approval cannot grant tool-wide permission"))
                        }
                        Permission::AlwaysAllow => self.tool_inspection_manager
                            .update_permission_manager(&tool_call.name, PermissionLevel::AlwaysAllow).await,
                        Permission::AlwaysAllowDomain => match &single_flagged_domain {
                            Some(domain) => self.tool_inspection_manager
                                .update_egress_domain_permission(domain, PermissionLevel::AlwaysAllow).await,
                            None => Err(anyhow::anyhow!("This request has no single domain to approve")),
                        },
                        Permission::AllowFolderForSession | Permission::AlwaysAllowFolder => match &flagged_folder {
                            Some(folder) => self.allow_folder(
                                &session.id,
                                Path::new(folder),
                                confirmation.permission == Permission::AlwaysAllowFolder,
                            ).await,
                            None => Err(anyhow::anyhow!("This request has no folder to allow")),
                        },
                        Permission::AlwaysDeny => self.tool_inspection_manager
                            .update_permission_manager(&tool_call.name, PermissionLevel::NeverAllow).await,
                        _ => Ok(()),
                    };
                    if let Err(error) = saved {
                        yield Message::assistant().with_text(format!(
                            "Could not save the permission for {}: {error}. The tool has not run. Retry the permission decision or choose a one-time decision.",
                            tool_call.name,
                        )).user_only();
                        continue;
                    }
                    break (confirmation, user_confirmed);
                };

                if let Some(finding_id) = get_security_finding_id_from_results(&request.id, inspection_results) {
                    let action = match confirmation.permission {
                        Permission::AllowOnce
                        | Permission::AlwaysAllow
                        | Permission::AlwaysAllowDomain
                        | Permission::AllowFolderForSession
                        | Permission::AlwaysAllowFolder => "ALLOW",
                        _ => "BLOCK",
                    };
                    tracing::info!(
                        monotonic_counter.gosling.prompt_injection_user_decisions = 1,
                        security.event_type = "user_decision",
                        security.action = action,
                        security.finding_id = %finding_id,
                        tool.request_id = %request.id,
                        user.decision = ?confirmation.permission,
                        "security finding: user decision"
                    );
                }

                if matches!(
                    confirmation.permission,
                    Permission::AllowOnce
                        | Permission::AlwaysAllow
                        | Permission::AlwaysAllowDomain
                        | Permission::AllowFolderForSession
                        | Permission::AlwaysAllowFolder
                ) {
                    let (req_id, tool_result) = if user_confirmed {
                        self.dispatch_user_confirmed_conversation_tool_call(tool_call.clone(), request.id.clone(), cancellation_token.clone(), session, interaction_policy).await
                    } else {
                        self.dispatch_conversation_tool_call(tool_call.clone(), request.id.clone(), cancellation_token.clone(), session, interaction_policy).await
                    };

                    tool_futures.push((req_id, match tool_result {
                        Ok(result) => tool_stream(
                            result.notification_stream.unwrap_or_else(|| Box::new(stream::empty())),
                            result.action_required_stream.unwrap_or_else(|| Box::new(stream::empty())),
                            result.result,
                        ),
                        Err(e) => tool_stream(
                            Box::new(stream::empty()),
                            Box::new(stream::empty()),
                            futures::future::ready(Err(e)),
                        ),
                    }));
                } else if let Some(response) = request_to_response_map.get_mut(&request.id) {
                    response.add_tool_response_with_metadata(
                        request.id.clone(),
                        Ok(CallToolResult::error(vec![Content::text(DECLINED_RESPONSE)])),
                        request.metadata.as_ref(),
                    );
                }
            }
        }
    }.boxed()
    }

    /// Allows a folder a scope prompt flagged, either for this session (as an
    /// added working folder, so extensions see it too) or for every session
    /// (as an operator trusted folder).
    async fn allow_folder(
        &self,
        session_id: &str,
        folder: &Path,
        always: bool,
    ) -> anyhow::Result<()> {
        if always {
            let config = Config::global();
            let mut trusted = match config.get_gosling_trusted_dirs() {
                Ok(dirs) => dirs,
                Err(ConfigError::NotFound(_)) => Vec::new(),
                Err(error) => return Err(error.into()),
            };
            let folder = folder.to_string_lossy().to_string();
            if !trusted.contains(&folder) {
                trusted.push(folder);
                config.set_gosling_trusted_dirs(trusted)?;
            }
            return Ok(());
        }

        let session_manager = &self.config.session_manager;
        let session = session_manager.get_session(session_id, false).await?;
        let mut additional_working_dirs = session.additional_working_dirs.clone();
        if folder != session.working_dir && !additional_working_dirs.iter().any(|dir| dir == folder)
        {
            additional_working_dirs.push(folder.to_path_buf());
        }
        let mut update = session_manager
            .update(session_id)
            .additional_working_dirs(additional_working_dirs.clone());
        if let Some(context) = session.workspace_context_with_added_root(folder) {
            update = update.workspace_context(Some(context));
        }
        update.apply().await?;
        self.extension_manager
            .update_working_dirs(&session.working_dir, &additional_working_dirs)
            .await?;
        Ok(())
    }

    pub(crate) fn handle_frontend_tool_request<'a>(
        &'a self,
        tool_request: &'a ToolRequest,
        message_tool_response: &'a mut Message,
        cancellation_token: Option<CancellationToken>,
        session: &'a Session,
        interaction_policy: &'a crate::session::InteractionPolicy,
    ) -> BoxStream<'a, anyhow::Result<Message>> {
        try_stream! {
                if crate::utils::is_token_cancelled(&cancellation_token) {
                    return;
                }
                if let Ok(tool_call) = tool_request.tool_call.clone() {
                    if self.is_frontend_tool(&tool_call.name).await {
                        let expected_request_id = tool_request.id.clone();
                        let authorization = match crate::agents::interaction_policy::authorize_tool_execution(
                            self.config.session_manager.as_ref(),
                            Some(self.config.permission_manager.as_ref()),
                            &session.id,
                            interaction_policy,
                            crate::agents::interaction_policy::DispatchOrigin::Frontend,
                            None,
                            tool_call.name.as_ref(),
                        ).await {
                            Ok(authorization) => authorization,
                            Err(error) => {
                                message_tool_response.add_tool_response_with_metadata(
                                    expected_request_id,
                                    Err(error),
                                    tool_request.metadata.as_ref(),
                                );
                                return;
                            }
                        };
                        let operation_id = match self
                            .config
                            .session_manager
                            .authorize_and_begin_tool_operation(
                                &session.id,
                                &expected_request_id,
                                &tool_call,
                                true,
                                interaction_policy,
                                matches!(
                                    authorization,
                                    crate::agents::interaction_policy::ExecutionAuthorization::Planning(_)
                                ),
                                crate::session::SkillScopeGate::Evaluate {
                                    verified_non_mutating: false,
                                    user_approved: false,
                                },
                            )
                            .await
                        {
                            Ok(crate::session::ToolOperationStart::Execute { operation_id }) => operation_id,
                            Ok(crate::session::ToolOperationStart::Replay { result, .. }) => {
                                message_tool_response.add_tool_response_with_metadata(
                                    expected_request_id.clone(),
                                    result,
                                    tool_request.metadata.as_ref(),
                                );
                                self.config.session_manager
                                    .persist_tool_operation_response(
                                        &session.id,
                                        &expected_request_id,
                                        message_tool_response,
                                    )
                                    .await?;
                                return;
                            }
                            Ok(crate::session::ToolOperationStart::InDoubt { operation_id }) => {
                                Err::<String, anyhow::Error>(anyhow::anyhow!(
                                    "Frontend tool operation {operation_id} is in doubt and will not be dispatched again automatically"
                                ))?
                            }
                            Err(error) => {
                                let denial = match error.downcast_ref::<crate::skills::admission::SkillCeilingDenied>() {
                                    Some(denied) => crate::skills::admission::skill_ceiling_denial(
                                        tool_call.name.as_ref(),
                                        denied,
                                    ),
                                    None => crate::agents::interaction_policy::atomic_policy_denial(
                                        tool_call.name.as_ref(),
                                        error,
                                    ),
                                };
                                message_tool_response.add_tool_response_with_metadata(
                                    expected_request_id,
                                    Err(denial),
                                    tool_request.metadata.as_ref(),
                                );
                                return;
                            }
                        };
                        let mut operation_guard = ToolOperationGuard::new(
                            self.config.session_manager.clone(),
                            operation_id.clone(),
                        );
                        let outcome = if crate::utils::is_token_cancelled(&cancellation_token) {
                            Some(Err(rmcp::model::ErrorData::invalid_request(
                                "Frontend tool call cancelled before dispatch",
                                None,
                            )))
                        } else {
                            yield Message::assistant().with_frontend_tool_request(
                                expected_request_id.clone(),
                                Ok(tool_call.clone())
                            );

                            // Once dispatched, a frontend action may have taken effect.
                            // The guard marks it in doubt if no result arrived.
                            tokio::select! {
                                biased;
                                result = self.wait_for_frontend_tool_result(expected_request_id.clone()) => result,
                                _ = crate::utils::wait_for_cancellation(&cancellation_token) => return,
                            }
                        };
                        if let Some(result) = outcome {
                            self.config.session_manager
                                .complete_tool_operation(&operation_id, &result)
                                .await?;
                            message_tool_response.add_tool_response_with_metadata(
                                expected_request_id.clone(),
                                result,
                                tool_request.metadata.as_ref(),
                            );
                            self.config.session_manager
                                .persist_tool_operation_response(
                                    &session.id,
                                    &expected_request_id,
                                    message_tool_response,
                                )
                                .await?;
                            operation_guard.disarm();
                        } else {
                            Err(anyhow::anyhow!(
                                "Frontend tool result channel closed after durable dispatch began; execution status is in doubt"
                            ))?;
                        }
                    }
            }
        }
        .boxed()
    }
}

#[cfg(test)]
mod permission_regression_tests {
    use super::*;
    use crate::agents::{AgentConfig, GoslingPlatform};
    use crate::config::{GoslingMode, PermissionManager};
    use crate::session::{SessionManager, SessionType};
    use rmcp::model::CallToolRequestParams;
    use std::sync::Arc;

    #[test_case::test_case(Permission::AlwaysAllow; "tool grant")]
    #[test_case::test_case(Permission::AlwaysAllowDomain; "domain grant")]
    #[test_case::test_case(Permission::AlwaysDeny; "persistent denial")]
    #[tokio::test]
    async fn hosted_save_failure_keeps_dispatch_pending_and_retries_only_the_decision(
        permission: Permission,
    ) {
        let root = tempfile::tempdir().unwrap();
        let permissions = Arc::new(PermissionManager::new(root.path().join("config")));
        let sessions = Arc::new(SessionManager::new(root.path().join("sessions")));
        let session = sessions
            .create_session(
                root.path().into(),
                "permission retry".into(),
                SessionType::Hidden,
                GoslingMode::Approve,
            )
            .await
            .unwrap();
        let agent = Agent::with_config(AgentConfig::new(
            sessions,
            permissions.clone(),
            GoslingMode::Approve,
            true,
            GoslingPlatform::GoslingCli,
        ));
        let request = ToolRequest {
            id: "retry".into(),
            tool_call: Ok(CallToolRequestParams::new("fixture__unavailable")),
            metadata: None,
            tool_meta: None,
        };
        let requests = vec![request];
        let inspections = if permission == Permission::AlwaysAllowDomain {
            vec![crate::tool_inspection::InspectionResult {
                tool_request_id: "retry".into(),
                action: crate::tool_inspection::InspectionAction::RequireApproval(Some(
                    "egress".into(),
                )),
                reason: "egress".into(),
                confidence: 1.0,
                inspector_name: "egress".into(),
                finding_id: None,
                metadata: Some(serde_json::json!({"domains": ["audit.invalid"]})),
            }]
        } else {
            vec![]
        };
        let mut futures = Vec::new();
        let mut responses = HashMap::from([("retry".into(), Message::user())]);
        std::fs::create_dir(permissions.get_config_path()).unwrap();
        let mut approval = agent.handle_approval_tool_requests(
            &requests,
            &mut futures,
            &mut responses,
            None,
            &session,
            &crate::session::InteractionPolicy::Normal,
            &inspections,
        );
        assert!(approval
            .next()
            .await
            .unwrap()
            .unwrap()
            .content
            .iter()
            .any(|c| c.as_action_required().is_some()));
        agent
            .handle_confirmation(
                "retry".into(),
                PermissionConfirmation {
                    principal_type: PrincipalType::Tool,
                    permission: permission.clone(),
                },
            )
            .await;
        let error = approval.next().await.unwrap().unwrap();
        assert!(error
            .as_concat_text()
            .contains("Could not save the permission"));
        assert!(error.as_concat_text().contains("The tool has not run"));
        assert!(approval
            .next()
            .await
            .unwrap()
            .unwrap()
            .content
            .iter()
            .any(|c| c.as_action_required().is_some()));
        std::fs::remove_dir(permissions.get_config_path()).unwrap();
        agent
            .handle_confirmation(
                "retry".into(),
                PermissionConfirmation {
                    principal_type: PrincipalType::Tool,
                    permission: permission.clone(),
                },
            )
            .await;
        assert!(approval.next().await.is_none());
        drop(approval);
        if permission == Permission::AlwaysDeny {
            assert!(futures.is_empty());
            assert_eq!(
                permissions.get_user_permission("fixture__unavailable"),
                Some(PermissionLevel::NeverAllow)
            );
        } else {
            // The absent fixture tool produces one dispatch error, and never executes a host command.
            assert_eq!(futures.len(), 1);
            if permission == Permission::AlwaysAllowDomain {
                assert_eq!(
                    permissions.get_egress_domain_permission("audit.invalid"),
                    Some(PermissionLevel::AlwaysAllow)
                );
                assert_eq!(
                    permissions.get_user_permission("fixture__unavailable"),
                    None
                );
            } else {
                assert_eq!(
                    permissions.get_user_permission("fixture__unavailable"),
                    Some(PermissionLevel::AlwaysAllow)
                );
            }
        }
    }

    #[tokio::test]
    async fn session_folder_grant_adds_only_that_folder_to_the_session() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let permissions = Arc::new(PermissionManager::new(root.path().join("config")));
        let sessions = Arc::new(SessionManager::new(root.path().join("sessions")));
        let session = sessions
            .create_session(
                project.clone(),
                "folder grant".into(),
                SessionType::Hidden,
                GoslingMode::Approve,
            )
            .await
            .unwrap();
        let agent = Agent::with_config(AgentConfig::new(
            sessions.clone(),
            permissions.clone(),
            GoslingMode::Approve,
            true,
            GoslingPlatform::GoslingCli,
        ));
        let requests = vec![ToolRequest {
            id: "scoped".into(),
            tool_call: Ok(CallToolRequestParams::new("fixture__unavailable")),
            metadata: None,
            tool_meta: None,
        }];
        let inspections = vec![crate::tool_inspection::InspectionResult {
            tool_request_id: "scoped".into(),
            action: crate::tool_inspection::InspectionAction::RequireApproval(Some(
                "outside the session's folders".into(),
            )),
            reason: "path outside configured working directories".into(),
            confidence: 1.0,
            inspector_name: "working_dir_scope".into(),
            finding_id: None,
            metadata: Some(serde_json::json!({ "folder": outside })),
        }];
        let mut futures = Vec::new();
        let mut responses = HashMap::from([("scoped".into(), Message::user())]);
        let mut approval = agent.handle_approval_tool_requests(
            &requests,
            &mut futures,
            &mut responses,
            None,
            &session,
            &crate::session::InteractionPolicy::Normal,
            &inspections,
        );
        let prompt = approval.next().await.unwrap().unwrap();
        assert!(prompt.content.iter().any(|content| matches!(
            content.as_action_required().map(|action| &action.data),
            Some(crate::conversation::message::ActionRequiredData::ToolConfirmation {
                folder: Some(folder),
                ..
            }) if Path::new(folder) == outside
        )));
        agent
            .handle_confirmation(
                "scoped".into(),
                PermissionConfirmation {
                    principal_type: PrincipalType::Tool,
                    permission: Permission::AllowFolderForSession,
                },
            )
            .await;
        assert!(approval.next().await.is_none());
        drop(approval);

        assert_eq!(futures.len(), 1);
        let reloaded = sessions.get_session(&session.id, false).await.unwrap();
        assert_eq!(reloaded.additional_working_dirs, vec![outside]);
        assert_eq!(
            permissions.get_user_permission("fixture__unavailable"),
            None
        );
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;

    fn error_result(text: &str) -> CallToolResult {
        CallToolResult::error(vec![Content::text(text)])
    }

    #[test]
    fn each_refusal_is_recognised_from_the_result_the_agent_records() {
        let policy = error_result(&format!(
            "{POLICY_DENIED_RESPONSE_PREFIX}User permission denies this tool"
        ));
        assert_eq!(
            ToolCallRefusal::of(&policy),
            Some(ToolCallRefusal::Denied {
                reason: Some("User permission denies this tool")
            })
        );
        let permissions = error_result(PERMISSION_DENIED_RESPONSE);
        assert_eq!(
            ToolCallRefusal::of(&permissions),
            Some(ToolCallRefusal::Denied { reason: None })
        );
        let declined = error_result(DECLINED_RESPONSE);
        assert_eq!(
            ToolCallRefusal::of(&declined),
            Some(ToolCallRefusal::DeclinedByUser)
        );
        let subagent = error_result(SUBAGENT_APPROVAL_UNAVAILABLE_RESPONSE);
        assert_eq!(
            ToolCallRefusal::of(&subagent),
            Some(ToolCallRefusal::ApprovalUnavailableInSubagent)
        );
        let chat = error_result(CHAT_MODE_TOOL_SKIPPED_RESPONSE);
        assert_eq!(
            ToolCallRefusal::of(&chat),
            Some(ToolCallRefusal::SkippedInChatMode)
        );
    }

    #[test]
    fn a_tool_that_ran_is_never_reported_as_refused() {
        assert_eq!(ToolCallRefusal::of(&error_result("disk full")), None);
        assert_eq!(
            ToolCallRefusal::of(&CallToolResult::success(vec![Content::text(
                DECLINED_RESPONSE
            )])),
            None
        );
        let mut two_blocks = error_result(PERMISSION_DENIED_RESPONSE);
        two_blocks.content.push(Content::text("stderr"));
        assert_eq!(ToolCallRefusal::of(&two_blocks), None);
    }
}
