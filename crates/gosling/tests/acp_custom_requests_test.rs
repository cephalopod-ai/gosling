#[allow(dead_code)]
#[path = "acp_common_tests/mod.rs"]
mod common_tests;

use agent_client_protocol::schema::v1::{
    ContentBlock, McpServer, McpServerHttp, PromptRequest, SessionUpdate, StopReason, TextContent,
};
use common_tests::fixtures::server::AcpServerConnection;
use common_tests::fixtures::{
    run_test, send_custom, Connection, PermissionDecision, Session, SessionData,
    TestConnectionConfig,
};
use gosling::acp::server::AcpProviderFactory;
use gosling::providers::base::{MessageStream, Provider};
use gosling_providers::errors::ProviderError;
use gosling_providers::model::ModelConfig;
use gosling_test_support::{EnforceSessionId, IgnoreSessionId, McpFixture, MuninnRecallFixture};
use serial_test::serial;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use common_tests::fixtures::OpenAiFixture;
use gosling::acp::custom_notifications::GoslingSessionUpdate;
use gosling::session::{
    approved_plan_implementation_reference, NewPlanRevision, PlanExpectation, SessionManager,
};

const DEFAULT_ACP_TEST_CONFIG: &str =
    "GOSLING_MODEL: gpt-4o\nGOSLING_PROVIDER: openai\nGOSLING_DISABLE_KEYRING: true\n";

static ACP_CONFIG_ROOT: LazyLock<tempfile::TempDir> =
    LazyLock::new(|| tempfile::tempdir().unwrap());

fn write_acp_global_config(contents: &str) -> PathBuf {
    std::env::set_var("GOSLING_PATH_ROOT", ACP_CONFIG_ROOT.path());
    std::env::set_var("GOSLING_DISABLE_KEYRING", "1");
    let config_dir = gosling::config::paths::Paths::config_dir();
    std::fs::create_dir_all(&config_dir).unwrap();
    let mut contents = contents.to_string();
    if !contents.contains("GOSLING_DISABLE_KEYRING") {
        contents.push_str("GOSLING_DISABLE_KEYRING: true\n");
    }
    std::fs::write(
        config_dir.join(gosling::config::base::CONFIG_YAML_NAME),
        contents,
    )
    .unwrap();
    config_dir
}

struct MockProvider {
    name: String,
    recommended_models: Vec<String>,
    supported_models: Vec<String>,
}

#[async_trait::async_trait]
impl Provider for MockProvider {
    fn get_name(&self) -> &str {
        &self.name
    }

    async fn stream(
        &self,
        _model_config: &ModelConfig,
        _system: &str,
        _messages: &[gosling::conversation::message::Message],
        _tools: &[rmcp::model::Tool],
    ) -> Result<MessageStream, ProviderError> {
        unimplemented!()
    }

    async fn fetch_recommended_models(
        &self,
        _toolshim: bool,
    ) -> Result<Vec<String>, ProviderError> {
        Ok(self.recommended_models.clone())
    }

    async fn fetch_supported_models(&self) -> Result<Vec<String>, ProviderError> {
        Ok(self.supported_models.clone())
    }
}

fn active_run_id_from_update(update: &SessionUpdate) -> Option<String> {
    let SessionUpdate::SessionInfoUpdate(info) = update else {
        return None;
    };
    info.meta
        .as_ref()?
        .get("gosling")?
        .get("activeRunId")?
        .as_str()
        .map(ToString::to_string)
}

fn queued_steer_message_ids(updates: &[SessionUpdate]) -> Vec<String> {
    updates
        .iter()
        .filter_map(|update| {
            let SessionUpdate::SessionInfoUpdate(info) = update else {
                return None;
            };
            info.meta
                .as_ref()?
                .get("gosling")?
                .get("queuedSteer")?
                .get("messageId")?
                .as_str()
                .map(ToString::to_string)
        })
        .collect()
}

fn steer_chunk_message_ids(updates: &[SessionUpdate]) -> Vec<String> {
    updates
        .iter()
        .filter_map(|update| {
            let SessionUpdate::UserMessageChunk(chunk) = update else {
                return None;
            };
            let gosling = chunk.meta.as_ref()?.get("gosling")?;
            gosling.get("steer")?.as_bool().filter(|b| *b)?;
            gosling.get("messageId")?.as_str().map(ToString::to_string)
        })
        .collect()
}

fn steer_chunk_texts(updates: &[SessionUpdate]) -> Vec<String> {
    updates
        .iter()
        .filter_map(|update| {
            // A steered message is a user message injected mid-run, so it must
            // arrive as a UserMessageChunk (matching the replay path), never an
            // AgentMessageChunk.
            let SessionUpdate::UserMessageChunk(chunk) = update else {
                return None;
            };
            let ContentBlock::Text(text) = &chunk.content else {
                return None;
            };
            let is_steer = chunk
                .meta
                .as_ref()
                .and_then(|m| m.get("gosling"))
                .and_then(|g| g.get("steer"))
                .and_then(|s| s.as_bool())
                .unwrap_or(false);
            is_steer.then(|| text.text.clone())
        })
        .collect()
}

fn collect_agent_text(updates: &[SessionUpdate]) -> String {
    updates
        .iter()
        .filter_map(|update| match update {
            SessionUpdate::AgentMessageChunk(chunk) => match &chunk.content {
                ContentBlock::Text(text) => Some(text.text.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[test]
#[serial]
fn test_custom_get_tools() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let mut conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;

        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let session_id = session.session_id().0.clone();

        let result = send_custom(
            conn.cx(),
            "_gosling/unstable/tools/list",
            serde_json::json!({ "sessionId": session_id }),
        )
        .await;
        assert!(result.is_ok(), "expected ok, got: {:?}", result);

        let response = result.unwrap();
        let tools = response.get("tools").expect("missing 'tools' field");
        assert!(tools.is_array(), "tools should be array");
    });
}

#[test]
#[serial]
fn test_custom_context_window_is_scoped_and_read_only() {
    use agent_client_protocol::{
        schema::v1::{LoadSessionRequest, SessionId},
        ErrorCode,
    };
    use gosling::conversation::message::Message;
    use gosling::session::SessionType;
    const METHOD: &str = "_gosling/unstable/session/context-window";
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(
            vec![(
                "what is 1+1".to_string(),
                include_str!("acp_test_data/openai_basic.txt"),
            )],
            Arc::new(IgnoreSessionId),
        )
        .await;
        let mut conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;
        let manager = SessionManager::new(conn.data_root());
        for (id, code) in [
            ("  ", ErrorCode::InvalidParams),
            ("missing", ErrorCode::ResourceNotFound),
        ] {
            let error = send_custom(conn.cx(), METHOD, serde_json::json!({"sessionId": id}))
                .await
                .unwrap_err();
            assert_eq!(error.code, code);
        }

        let SessionData { mut session, .. } = conn.new_session().await.unwrap();
        let request = serde_json::json!({"sessionId": session.session_id().0});
        let empty = send_custom(conn.cx(), METHOD, request.clone())
            .await
            .unwrap();
        assert_eq!(empty["savedMessages"], 0);
        assert_eq!(empty["framingTokens"], 0);
        assert!(empty.get("lastBudget").is_none());
        session
            .prompt("what is 1+1", PermissionDecision::Cancel)
            .await
            .unwrap();
        let active = send_custom(conn.cx(), METHOD, request).await.unwrap();
        assert!(active["userTokens"].as_u64().unwrap() > 0);
        assert!(active["assistantTokens"].as_u64().unwrap() > 0);
        assert_eq!(active["lastRequestTokens"], 110);
        assert_eq!(active["sessionInputTokens"], 100);
        assert_eq!(active["sessionOutputTokens"], 10);
        assert!(active["lastBudget"]["systemTokens"].as_u64().unwrap() > 0);
        assert!(active["lastBudget"]["messageTokens"].as_u64().unwrap() > 0);
        assert!(!active.to_string().contains("what is 1+1"));

        let other = manager
            .create_session(
                conn.data_root(),
                "another session".into(),
                SessionType::User,
                gosling::config::GoslingMode::Auto,
            )
            .await
            .unwrap();
        manager
            .add_message(&other.id, &Message::user().with_text("private-text"))
            .await
            .unwrap();
        let before = manager.get_session(&other.id, true).await.unwrap();
        let dormant = send_custom(
            conn.cx(),
            METHOD,
            serde_json::json!({"sessionId": other.id}),
        )
        .await
        .unwrap();
        assert_eq!(dormant["visibleMessages"], 1);
        assert!(dormant.get("lastBudget").is_none());
        assert!(dormant.get("lastSelection").is_none());
        assert!(!dormant.to_string().contains("private-text"));
        let after = manager.get_session(&other.id, true).await.unwrap();
        assert_eq!(
            serde_json::to_value(before).unwrap(),
            serde_json::to_value(after).unwrap()
        );

        manager
            .add_message(&other.id, &Message::assistant().with_text("final reply"))
            .await
            .unwrap();
        let load = LoadSessionRequest::new(SessionId::new(other.id.clone()), conn.data_root())
            .meta(serde_json::Map::from_iter([(
                "gosling".into(),
                serde_json::json!({"loadMode":"compacted", "tailLimit":1}),
            )]));
        conn.cx().send_request(load).block_task().await.unwrap();
        let resumed = send_custom(conn.cx(), METHOD, serde_json::json!({"sessionId":other.id}))
            .await
            .unwrap();
        assert_eq!(resumed["savedMessages"], 2);
        assert_eq!(resumed["olderMessagesOmitted"], 1);
        assert_eq!(resumed["userTokens"], 0);
        assert!(resumed["backgroundTokens"].as_u64().unwrap() > 0);
        assert!(resumed["assistantTokens"].as_u64().unwrap() > 0);
    });
}

#[test]
#[serial]
fn test_custom_context_history_policy_and_empty_session() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let data_root = tempfile::tempdir().unwrap();
        let manager = Arc::new(SessionManager::new(data_root.path().to_path_buf()));
        let mut conn = AcpServerConnection::new(
            TestConnectionConfig {
                data_root: data_root.path().to_path_buf(),
                session_manager: Some(manager),
                ..Default::default()
            },
            openai,
        )
        .await;

        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let session_id = session.session_id().0.to_string();
        let history = send_custom(
            conn.cx(),
            "_gosling/unstable/session/compactions/history",
            serde_json::json!({ "sessionId": session_id }),
        )
        .await
        .unwrap();
        assert_eq!(history["revisions"], serde_json::json!([]));
        assert_eq!(history["totalCount"], 0);
        assert_eq!(history["purgedCount"], 0);

        let current = send_custom(
            conn.cx(),
            "_gosling/unstable/context-history/policy",
            serde_json::json!({}),
        )
        .await
        .unwrap();
        assert_eq!(current["policy"]["retentionDays"], 90);
        assert_eq!(current["policy"]["maxRevisionsPerSession"], 100);
        assert_eq!(current["stats"]["revisionCount"], 0);

        let proposed = serde_json::json!({
            "version": 1,
            "captureEnabled": true,
            "retentionDays": null,
            "purgeGraceDays": 14,
            "maxRevisionsPerSession": 50,
            "maxTotalBytes": 134217728
        });
        let preview = send_custom(
            conn.cx(),
            "_gosling/unstable/context-history/policy/preview",
            serde_json::json!({ "policy": proposed.clone() }),
        )
        .await
        .unwrap();
        assert_eq!(preview["impact"]["projectedRevisionCount"], 0);
        let preview_hash = preview["previewHash"].as_str().unwrap();

        let stale = send_custom(
            conn.cx(),
            "_gosling/unstable/context-history/policy/apply",
            serde_json::json!({
                "policy": proposed.clone(),
                "expectedPreviewHash": "stale-preview"
            }),
        )
        .await
        .expect_err("a stale policy preview must be rejected");
        assert_eq!(
            serde_json::to_value(stale).unwrap()["data"]["code"],
            "compaction_history_conflict"
        );
        let unchanged = send_custom(
            conn.cx(),
            "_gosling/unstable/context-history/policy",
            serde_json::json!({}),
        )
        .await
        .unwrap();
        assert_eq!(unchanged["policy"]["retentionDays"], 90);

        let applied = send_custom(
            conn.cx(),
            "_gosling/unstable/context-history/policy/apply",
            serde_json::json!({
                "policy": proposed,
                "expectedPreviewHash": preview_hash
            }),
        )
        .await
        .unwrap();
        assert!(applied["policy"].get("retentionDays").is_none());
        assert_eq!(applied["policy"]["purgeGraceDays"], 14);
        assert_eq!(applied["cleanup"]["deletedCount"], 0);
    });
}

#[test]
#[serial]
fn test_custom_plan_lifecycle_and_notifications() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let data_root = tempfile::tempdir().unwrap();
        let manager = Arc::new(SessionManager::new(data_root.path().to_path_buf()));
        let mut conn = AcpServerConnection::new(
            TestConnectionConfig {
                custom_notifications: true,
                data_root: data_root.path().to_path_buf(),
                session_manager: Some(Arc::clone(&manager)),
                ..Default::default()
            },
            openai,
        )
        .await;

        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let session_id = session.session_id().0.to_string();
        conn.custom_session_updates();

        // Older/default-provider sessions can lack persisted provider metadata while their
        // live agent still owns a verified host-mediated provider. The response must derive
        // support from that provider rather than treating missing metadata as unsupported.
        let provider_metadata_pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                sqlx::sqlite::SqliteConnectOptions::new().filename(
                    manager
                        .data_dir()
                        .join(gosling::session::session_manager::SESSIONS_FOLDER)
                        .join(gosling::session::session_manager::DB_NAME),
                ),
            )
            .await
            .unwrap();
        sqlx::query("UPDATE sessions SET provider_name = NULL WHERE id = ?")
            .bind(&session_id)
            .execute(&provider_metadata_pool)
            .await
            .unwrap();
        provider_metadata_pool.close().await;
        assert!(manager
            .get_session(&session_id, false)
            .await
            .unwrap()
            .provider_name
            .is_none());

        let started = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/start",
            serde_json::json!({ "sessionId": session_id }),
        )
        .await
        .unwrap();
        assert_eq!(started["snapshot"]["plan"]["status"], "drafting");
        assert_eq!(started["snapshot"]["plan"]["generation"], 1);
        assert_eq!(started["providerSupportsHostEnforcedPlanning"], true);
        assert!(started.get("implementationReference").is_none());
        let capabilities = started["permittedCapabilities"].as_array().unwrap();
        assert!(capabilities.contains(&serde_json::json!("workspace_read_text")));
        assert!(capabilities.contains(&serde_json::json!("workspace_search_text")));
        assert!(capabilities.contains(&serde_json::json!("session_history_search")));
        assert!(capabilities.contains(&serde_json::json!("session_history_read")));

        for (method, request) in [
            (
                "_gosling/unstable/shell/domain/action",
                serde_json::json!({
                    "sessionId": session_id,
                    "generation": 1,
                    "action": "inspect",
                    "input": {},
                }),
            ),
            (
                "_gosling/unstable/shell/domain/action/confirm",
                serde_json::json!({
                    "sessionId": session_id,
                    "generation": 1,
                    "actionId": "not-dispatched",
                    "approve": true,
                }),
            ),
        ] {
            let denied = send_custom(conn.cx(), method, request)
                .await
                .expect_err("planning must deny app-direct domain actions before adapter dispatch");
            let denied = serde_json::to_value(denied).unwrap();
            assert_eq!(denied["data"]["code"], "planning_capability_denied");
            assert_eq!(denied["data"]["retryable"], false);
            assert_eq!(denied["data"]["approvalAvailable"], false);
        }

        send_custom(
            conn.cx(),
            "_gosling/unstable/tools/permissions/set",
            serde_json::json!({
                "toolPermissions": [
                    { "toolName": "session_search", "permission": "never_allow" },
                    { "toolName": "session_read", "permission": "never_allow" }
                ]
            }),
        )
        .await
        .unwrap();
        let narrowed = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/get",
            serde_json::json!({ "sessionId": session_id }),
        )
        .await
        .unwrap();
        let narrowed_capabilities = narrowed["permittedCapabilities"].as_array().unwrap();
        assert!(narrowed_capabilities.contains(&serde_json::json!("workspace_read_text")));
        assert!(!narrowed_capabilities.contains(&serde_json::json!("session_history_search")));
        assert!(!narrowed_capabilities.contains(&serde_json::json!("session_history_read")));
        send_custom(
            conn.cx(),
            "_gosling/unstable/tools/permissions/set",
            serde_json::json!({
                "toolPermissions": [
                    { "toolName": "session_search", "permission": "ask_before" },
                    { "toolName": "session_read", "permission": "ask_before" }
                ]
            }),
        )
        .await
        .unwrap();

        let update = conn
            .next_custom_session_update()
            .await
            .expect("start should publish a compact plan update");
        assert_eq!(update.session_id, session_id);
        let GoslingSessionUpdate::PlanUpdate(update) = update.update else {
            panic!("expected plan_update notification");
        };
        assert_eq!(update.generation, 1);
        assert!(update.active_revision.is_none());

        let stale = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/start",
            serde_json::json!({ "sessionId": session_id }),
        )
        .await
        .expect_err("stale start expectation should fail");
        let stale = serde_json::to_value(stale).unwrap();
        assert_eq!(stale["data"]["code"], "plan_conflict");
        assert_eq!(stale["data"]["currentSnapshot"]["plan"]["generation"], 1);

        let current = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/get",
            serde_json::json!({ "sessionId": session_id, "generation": 1 }),
        )
        .await
        .unwrap();
        assert_eq!(current["snapshot"]["plan"]["status"], "drafting");

        let service = manager.plans();
        let revision = service
            .update_revision(
                &session_id,
                NewPlanRevision {
                    content_markdown: "# Plan\n\n1. First step\n".to_string(),
                    expected_generation: 1,
                    expected_parent_revision_id: None,
                    planner_provider: Some("openai".to_string()),
                    planner_model: Some("gpt-4o".to_string()),
                },
            )
            .await
            .unwrap();
        let update = conn
            .next_custom_session_update()
            .await
            .expect("a shared PlanService revision should notify the ACP client");
        let GoslingSessionUpdate::PlanUpdate(update) = update.update else {
            panic!("expected plan_update notification");
        };
        assert_eq!(
            update.status,
            gosling::acp::custom_requests::PlanStatusDto::Drafting
        );
        assert!(update.active_revision.is_some());

        let reviewed = service
            .request_review(&session_id, &PlanExpectation::for_snapshot(&revision))
            .await
            .unwrap();
        let update = conn
            .next_custom_session_update()
            .await
            .expect("a shared PlanService transition should notify the ACP client");
        let GoslingSessionUpdate::PlanUpdate(update) = update.update else {
            panic!("expected plan_update notification");
        };
        assert_eq!(
            update.status,
            gosling::acp::custom_requests::PlanStatusDto::AwaitingReview
        );

        let current = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/get",
            serde_json::json!({ "sessionId": session_id, "generation": 1 }),
        )
        .await
        .unwrap();
        assert_eq!(current["snapshot"]["plan"]["status"], "awaiting_review");

        let expectation = PlanExpectation::for_snapshot(&reviewed);
        let feedback = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/feedback",
            serde_json::json!({
                "sessionId": session_id,
                "body": "Clarify the first step",
                "startLine": 3,
                "endLine": 3,
                "selectedText": "1. First step",
                "expectedGeneration": expectation.generation,
                "expectedRevisionId": expectation.revision_id,
                "expectedRevisionSha256": expectation.revision_sha256,
                "expectedSourceHash": expectation.source_hash,
                "expectedScopeHash": expectation.scope_hash,
            }),
        )
        .await
        .unwrap();
        assert_eq!(feedback["snapshot"]["plan"]["status"], "drafting");
        assert_eq!(
            feedback["snapshot"]["feedback"][0]["body"],
            "Clarify the first step"
        );
        assert!(conn.next_custom_session_update().await.is_some());

        let first_revision_id = feedback["snapshot"]["activeRevision"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let revised = service
            .update_revision(
                &session_id,
                NewPlanRevision {
                    content_markdown: "# Plan\n\n1. First step, with clarification\n".to_string(),
                    expected_generation: 1,
                    expected_parent_revision_id: Some(first_revision_id),
                    planner_provider: Some("openai".to_string()),
                    planner_model: Some("gpt-4o".to_string()),
                },
            )
            .await
            .unwrap();
        let update = conn
            .next_custom_session_update()
            .await
            .expect("the replacement revision should publish a plan update");
        let GoslingSessionUpdate::PlanUpdate(update) = update.update else {
            panic!("expected plan_update notification");
        };
        assert_eq!(
            update.status,
            gosling::acp::custom_requests::PlanStatusDto::Drafting
        );
        let reviewed = service
            .request_review(&session_id, &PlanExpectation::for_snapshot(&revised))
            .await
            .unwrap();
        let update = conn
            .next_custom_session_update()
            .await
            .expect("the second review transition should publish a plan update");
        let GoslingSessionUpdate::PlanUpdate(update) = update.update else {
            panic!("expected plan_update notification");
        };
        assert_eq!(
            update.status,
            gosling::acp::custom_requests::PlanStatusDto::AwaitingReview
        );
        let expectation = PlanExpectation::for_snapshot(&reviewed);
        let approved = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/approve",
            serde_json::json!({
                "sessionId": session_id,
                "decisionNote": "Approved for implementation",
                "expectedGeneration": expectation.generation,
                "expectedRevisionId": expectation.revision_id,
                "expectedRevisionSha256": expectation.revision_sha256,
                "expectedSourceHash": expectation.source_hash,
                "expectedScopeHash": expectation.scope_hash,
            }),
        )
        .await
        .unwrap();
        assert_eq!(approved["snapshot"]["plan"]["status"], "approved");
        assert!(approved["permittedCapabilities"]
            .as_array()
            .unwrap()
            .is_empty());
        let approved_snapshot = service.snapshot(&session_id).await.unwrap().unwrap();
        let implementation_reference =
            approved_plan_implementation_reference(&approved_snapshot).unwrap();
        assert_eq!(
            approved["implementationReference"].as_str(),
            Some(implementation_reference.as_str())
        );
        assert!(!implementation_reference.contains("First step, with clarification"));
        let update = conn
            .next_custom_session_update()
            .await
            .expect("approval should publish a plan update");
        let GoslingSessionUpdate::PlanUpdate(update) = update.update else {
            panic!("expected plan_update notification");
        };
        assert_eq!(
            update.status,
            gosling::acp::custom_requests::PlanStatusDto::Approved
        );

        let revision = &approved["snapshot"]["activeRevision"];
        let stale_export = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/export",
            serde_json::json!({
                "sessionId": session_id,
                "expectedGeneration": 1,
                "expectedRevisionId": revision["id"],
                "expectedRevisionSha256": revision["contentSha256"],
                "expectedStatus": "awaiting_review",
            }),
        )
        .await
        .expect_err("a stale expected export status must conflict");
        let stale_export = serde_json::to_value(stale_export).unwrap();
        assert_eq!(stale_export["data"]["code"], "plan_conflict");
        assert_eq!(
            stale_export["data"]["currentSnapshot"]["plan"]["status"],
            "approved"
        );

        let exported = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/export",
            serde_json::json!({
                "sessionId": session_id,
                "expectedGeneration": 1,
                "expectedRevisionId": revision["id"],
                "expectedRevisionSha256": revision["contentSha256"],
                "expectedStatus": "approved",
            }),
        )
        .await
        .unwrap();
        assert!(exported["markdown"]
            .as_str()
            .unwrap()
            .contains("First step, with clarification"));

        let started_again = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/start",
            serde_json::json!({
                "sessionId": session_id,
                "expectedGeneration": 1,
            }),
        )
        .await
        .unwrap();
        assert_eq!(started_again["snapshot"]["plan"]["generation"], 2);
        assert!(started_again.get("implementationReference").is_none());
        let update = conn
            .next_custom_session_update()
            .await
            .expect("the next generation should publish a plan update");
        let GoslingSessionUpdate::PlanUpdate(update) = update.update else {
            panic!("expected plan_update notification");
        };
        assert_eq!(update.generation, 2);
        assert_eq!(
            update.status,
            gosling::acp::custom_requests::PlanStatusDto::Drafting
        );

        let historical_approved = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/get",
            serde_json::json!({ "sessionId": session_id, "generation": 1 }),
        )
        .await
        .unwrap();
        assert_eq!(
            historical_approved["snapshot"]["plan"]["status"],
            "approved"
        );
        assert!(historical_approved.get("implementationReference").is_none());

        let abandoned = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/abandon",
            serde_json::json!({
                "sessionId": session_id,
                "expectedGeneration": 2,
            }),
        )
        .await
        .unwrap();
        assert_eq!(abandoned["snapshot"]["plan"]["status"], "abandoned");
        let update = conn
            .next_custom_session_update()
            .await
            .expect("abandon should publish a plan update");
        let GoslingSessionUpdate::PlanUpdate(update) = update.update else {
            panic!("expected plan_update notification");
        };
        assert_eq!(update.generation, 2);
        assert_eq!(
            update.status,
            gosling::acp::custom_requests::PlanStatusDto::Abandoned
        );
    });
}

#[test]
#[serial]
fn test_custom_plan_acp_paths_do_not_enumerate_external_catalog() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let catalog_sentinel = McpFixture::new(Arc::new(IgnoreSessionId)).await;
        let data_root = tempfile::tempdir().unwrap();
        let mut conn = AcpServerConnection::new(
            TestConnectionConfig {
                data_root: data_root.path().to_path_buf(),
                mcp_servers: vec![McpServer::Http(McpServerHttp::new(
                    "catalog-sentinel",
                    &catalog_sentinel.url,
                ))],
                ..Default::default()
            },
            openai,
        )
        .await;

        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let session_id = session.session_id().0.to_string();
        assert_eq!(
            catalog_sentinel.list_tools_call_count(),
            0,
            "new-session setup must leave the external catalog cold"
        );

        let started = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/start",
            serde_json::json!({ "sessionId": session_id }),
        )
        .await
        .unwrap();
        assert_eq!(started["snapshot"]["plan"]["status"], "drafting");
        assert!(started["permittedCapabilities"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("workspace_read_text")));
        assert_eq!(
            catalog_sentinel.list_tools_call_count(),
            0,
            "starting a plan must not enumerate an external catalog"
        );

        let current = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/get",
            serde_json::json!({ "sessionId": session_id }),
        )
        .await
        .unwrap();
        assert_eq!(current["snapshot"]["plan"]["status"], "drafting");
        assert_eq!(
            catalog_sentinel.list_tools_call_count(),
            0,
            "reading an open plan must not enumerate an external catalog"
        );

        let denied_tool = send_custom(
            conn.cx(),
            "_gosling/unstable/tools/call",
            serde_json::json!({
                "sessionId": session_id,
                "name": "catalog-sentinel__get_code",
                "arguments": {},
            }),
        )
        .await
        .expect_err("planning must pre-deny app-direct tool calls");
        let denied_tool = serde_json::to_value(denied_tool).unwrap();
        assert_eq!(denied_tool["data"]["code"], "planning_capability_denied");
        assert_eq!(denied_tool["data"]["retryable"], false);
        assert_eq!(denied_tool["data"]["approvalAvailable"], false);
        assert_eq!(
            catalog_sentinel.list_tools_call_count(),
            0,
            "denied app-direct tool calls must not enumerate an external catalog"
        );
    });
}

#[test]
#[serial]
fn test_recall_brief_dispatches_selected_muninn_tool_and_preserves_exact_sources() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let payload: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/recall_brief_santa.json")).unwrap();
        let muninn = MuninnRecallFixture::new(payload, Arc::new(IgnoreSessionId)).await;
        let openai = OpenAiFixture::new(
            vec![(
                "I believed in Santa Claus when I was 7".to_string(),
                include_str!("acp_test_data/openai_recall_brief_santa.txt"),
            )],
            Arc::new(IgnoreSessionId),
        )
        .await;
        let root = tempfile::tempdir().unwrap();
        let mut conn = AcpServerConnection::new(
            TestConnectionConfig {
                data_root: root.path().to_path_buf(),
                mcp_servers: vec![McpServer::Http(McpServerHttp::new("muninn", &muninn.url))],
                gosling_mode: gosling::config::GoslingMode::Auto,
                current_model: "gpt-4o".to_string(),
                ..Default::default()
            },
            openai,
        )
        .await;
        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let session_id = session.session_id().0.to_string();
        let response = send_custom(
            conn.cx(),
            "_gosling/unstable/session/recall/brief",
            serde_json::json!({
                "sessionId": session_id,
                "extensionName": "muninn",
                "query": "Santa beliefs",
            }),
        )
        .await
        .expect("selected read-only recall should succeed");
        assert_eq!(response["status"], "synthesized", "{response}");
        assert_eq!(response["providerName"], "openai");
        assert_eq!(response["sourceEvidence"].as_array().unwrap().len(), 2);
        assert_eq!(response["sourceEvidence"][0]["revision"], 1);
        assert_eq!(response["sourceEvidence"][1]["revision"], 2);
        assert_eq!(response["findings"].as_array().unwrap().len(), 3);
        assert_eq!(response["findings"][0]["claimKind"], "reported_belief");
        assert_eq!(response["findings"][1]["claimKind"], "reported_belief");
        assert_eq!(response["findings"][2]["claimKind"], "inference");
        assert!(response["rendered"]
            .as_str()
            .unwrap()
            .contains("Does a literal gift-deliverer exist?"));
        assert_eq!(muninn.call_count(), 1);
        assert!(muninn.list_tools_call_count() > 0);
    });
}

#[test]
#[serial]
fn test_recall_brief_is_pre_denied_while_plan_is_open() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let payload: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/recall_brief_santa.json")).unwrap();
        let muninn = MuninnRecallFixture::new(payload, Arc::new(IgnoreSessionId)).await;
        let openai = OpenAiFixture::new(vec![], Arc::new(IgnoreSessionId)).await;
        let root = tempfile::tempdir().unwrap();
        let mut conn = AcpServerConnection::new(
            TestConnectionConfig {
                data_root: root.path().to_path_buf(),
                mcp_servers: vec![McpServer::Http(McpServerHttp::new("muninn", &muninn.url))],
                ..Default::default()
            },
            openai,
        )
        .await;
        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let session_id = session.session_id().0.to_string();
        assert_eq!(muninn.list_tools_call_count(), 0);
        let started = send_custom(
            conn.cx(),
            "_gosling/unstable/session/plan/start",
            serde_json::json!({"sessionId": session_id}),
        )
        .await
        .unwrap();
        assert_eq!(started["snapshot"]["plan"]["status"], "drafting");
        let denied = send_custom(
            conn.cx(),
            "_gosling/unstable/session/recall/brief",
            serde_json::json!({
                "sessionId": session_id,
                "extensionName": "muninn",
                "query": "Santa beliefs"
            }),
        )
        .await
        .expect_err("planning must pre-deny recall before MCP or model access");
        let denied = serde_json::to_value(denied).unwrap();
        assert_eq!(denied["data"]["code"], "planning_capability_denied");
        assert_eq!(muninn.list_tools_call_count(), 0);
        assert_eq!(muninn.call_count(), 0);
    });
}

#[test]
#[serial]
fn test_recall_brief_requires_selected_enrollment_and_mcp_permission() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let payload: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/recall_brief_santa.json")).unwrap();
        let muninn = MuninnRecallFixture::new(payload, Arc::new(IgnoreSessionId)).await;
        let openai = OpenAiFixture::new(vec![], Arc::new(IgnoreSessionId)).await;
        let root = tempfile::tempdir().unwrap();
        let mut conn = AcpServerConnection::new(
            TestConnectionConfig {
                data_root: root.path().to_path_buf(),
                mcp_servers: vec![McpServer::Http(McpServerHttp::new("muninn", &muninn.url))],
                gosling_mode: gosling::config::GoslingMode::Approve,
                ..Default::default()
            },
            openai,
        )
        .await;
        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let session_id = session.session_id().0.to_string();
        let wrong_extension = send_custom(
            conn.cx(),
            "_gosling/unstable/session/recall/brief",
            serde_json::json!({
                "sessionId": session_id,
                "extensionName": "unselected",
                "query": "Santa beliefs"
            }),
        )
        .await
        .unwrap();
        assert_eq!(wrong_extension["status"], "unavailable");
        assert_eq!(muninn.list_tools_call_count(), 0);
        let denied = send_custom(
            conn.cx(),
            "_gosling/unstable/session/recall/brief",
            serde_json::json!({
                "sessionId": session_id,
                "extensionName": "muninn",
                "query": "Santa beliefs"
            }),
        )
        .await
        .unwrap();
        assert_eq!(denied["status"], "unavailable", "{denied}");
        assert_eq!(muninn.call_count(), 0);
        assert!(muninn.list_tools_call_count() > 0);
    });
}

#[test]
#[serial]
#[cfg(unix)]
fn test_mcp_connection_starts_stdio_with_draft_fields_and_hides_untrusted_diagnostics() {
    use serde_json::json;
    let _guard = env_lock::lock_env([("EXTENSIONS", None::<&str>)]);
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(IgnoreSessionId)).await;
        let conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;
        let script = r#"read -r request
test "$DRAFT_TOKEN" = "draft-secret" || exit 2
id=$(printf '%s' "$request" | sed 's/.*"id":\([0-9]*\).*/\1/')
printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{},"serverInfo":{"name":"draft","version":"1"}}}\n' "$id"
cat >/dev/null"#;
        let draft = |script: &str| {
            json!({
                "source":{"type":"config","extension":{
                    "type":"mcp","envKeys":["DRAFT_TOKEN"],"timeout":5,
                    "server":{"type":"stdio","name":"stdio-draft","command":"sh","args":["-c",script],"env":[]}
                }},
                "secretUpdates":[{"key":"DRAFT_TOKEN","value":"draft-secret"}]
            })
        };
        let method = "_gosling/unstable/config/extensions/test";
        let result = send_custom(conn.cx(), method, draft(script)).await.unwrap();
        assert_eq!(
            result,
            json!({"status":"connected","protocolVersion":"2025-03-26"})
        );
        for command in [
            r#"echo "$DRAFT_TOKEN" >&2; exit 1"#,
            &script.replace("2025-03-26", "draft-secret"),
        ] {
            let result = send_custom(conn.cx(), method, draft(command))
                .await
                .unwrap();
            assert_eq!(result, json!({"status":"failed"}));
        }
    });
}

#[test]
#[serial]
fn test_mcp_connection_drafts_do_not_mutate_settings_or_credentials() {
    use serde_json::json;
    use wiremock::{matchers, Mock, MockServer, ResponseTemplate};
    let _guard = env_lock::lock_env([("EXTENSIONS", None::<&str>)]);
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(IgnoreSessionId)).await;
        let conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;
        let mcp = McpFixture::new(Arc::new(IgnoreSessionId)).await;
        let test = "_gosling/unstable/config/extensions/test";
        let name = "unpublished-probe";
        let server = |url: &str| {
            json!({
                "type":"mcp","envKeys":["DRAFT_TOKEN"],
                "server":{"type":"http","name":name,"url":url,
                    "headers":[{"name":"X-Draft","value":"${DRAFT_TOKEN}"}]}
            })
        };
        let draft = |url: &str| {
            json!({
                "source":{"type":"config","extension":server(url)},
                "secretUpdates":[{"key":"DRAFT_TOKEN","value":"new-private-value"}]
            })
        };
        let result = send_custom(conn.cx(), test, draft(&mcp.url)).await.unwrap();
        assert_eq!(result["status"], "connected", "{result}");
        assert!(result["protocolVersion"]
            .as_str()
            .is_some_and(|v| !v.is_empty()));
        assert_eq!(mcp.list_tools_call_count(), 0);
        let status = MockServer::start().await;
        Mock::given(matchers::header("X-Draft", "new-private-value"))
            .respond_with(
                ResponseTemplate::new(401)
                    .insert_header("WWW-Authenticate", "Bearer")
                    .set_body_string("new-private-value"),
            )
            .mount(&status)
            .await;
        let result = send_custom(conn.cx(), test, draft(&status.uri()))
            .await
            .unwrap();
        assert_eq!(result, json!({"status":"signInRequired"}));
        let saved = send_custom(
            conn.cx(),
            "_gosling/unstable/config/extensions/list",
            json!({}),
        )
        .await
        .unwrap();
        assert!(!saved.to_string().contains(name));
        let config = gosling::config::Config::new(
            conn.data_root()
                .join(gosling::config::base::CONFIG_YAML_NAME),
            "gosling-acp-test",
        )
        .unwrap();
        let field = gosling::config::extensions::extension_secret_key(name, "DRAFT_TOKEN");
        assert!(!config.all_secrets().unwrap().contains_key(&field));

        send_custom(
            conn.cx(),
            "_gosling/unstable/config/extensions/add",
            json!({
                "extension":server(&mcp.url), "enabled":false,
                "secretUpdates":[{"key":"DRAFT_TOKEN","value":"old-value"}]
            }),
        )
        .await
        .unwrap();
        config.invalidate_secrets_cache();
        assert_eq!(config.get_secret::<String>(&field).unwrap(), "old-value");
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("outputs");
        std::fs::create_dir(&output).unwrap();
        let created = send_custom(
            conn.cx(),
            "_gosling/unstable/workspaces/create",
            json!({"workspace": {
                "name": "Probe workspace",
                "workingFolder": root.path(),
                "productOutputFolders": [{
                    "id":"outputs", "label":"Outputs", "path":output,
                    "productTypes":["document"], "isDefault":true, "createIfMissing":false
                }]
            }}),
        )
        .await
        .unwrap();
        let id = created["workspace"]["id"].as_str().unwrap();
        let result = send_custom(
            conn.cx(),
            test,
            json!({
                "source":{"type":"workspace","id":id,"name":name},
                "secretUpdates":[{"key":"DRAFT_TOKEN","value":"changed"}]
            }),
        )
        .await
        .unwrap();
        assert_eq!(result["status"], "connected", "{result}");
        config.invalidate_secrets_cache();
        assert_eq!(config.get_secret::<String>(&field).unwrap(), "old-value");
        assert_eq!(
            gosling::config::extensions::configured_enabled_state(&config, name),
            Some(false)
        );
    });
}

#[test]
#[serial]
fn test_custom_get_extensions() {
    let config_key = "test-stdio-acp-mutation-flow";
    let _guard = env_lock::lock_env([("EXTENSIONS", None::<&str>)]);
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);

    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;

        let add_result = send_custom(
            conn.cx(),
            "_gosling/unstable/config/extensions/add",
            serde_json::json!({
                "enabled": true,
                "extension": {
                    "type": "mcp",
                    "description": "Test stdio",
                    "envKeys": ["SECRET_TOKEN"],
                    "timeout": 42,
                    "server": {
                        "type": "stdio",
                        "name": config_key,
                        "command": "test-command",
                        "args": ["--flag", "value"],
                        "env": [
                            { "name": "INLINE_TOKEN", "value": "inline-secret" }
                        ]
                    }
                }
            }),
        )
        .await;
        assert!(add_result.is_ok(), "expected ok, got: {:?}", add_result);
        let config = gosling::config::Config::new(
            conn.data_root()
                .join(gosling::config::base::CONFIG_YAML_NAME),
            "gosling-acp-test",
        )
        .expect("ACP test config should load");
        let inline_token_key =
            gosling::config::extensions::extension_secret_key(config_key, "INLINE_TOKEN");
        let stored_inline_token = config
            .get_secret::<String>(&inline_token_key)
            .expect("inline env should be saved as this extension's secret");
        assert!(
            stored_inline_token == "inline-secret",
            "inline env secret was not saved correctly"
        );
        assert!(
            config.get_secret::<String>("INLINE_TOKEN").is_err(),
            "inline env must not be stored under the bare variable name"
        );

        let list_extension = || async {
            let result = send_custom(
                conn.cx(),
                "_gosling/unstable/config/extensions/list",
                serde_json::json!({}),
            )
            .await;
            assert!(result.is_ok(), "expected ok, got: {:?}", result);

            let response = result.unwrap();
            let extensions = response
                .get("extensions")
                .and_then(|extensions| extensions.as_array())
                .expect("extensions should be an array");
            extensions
                .iter()
                .find(|entry| entry["configKey"] == config_key)
                .cloned()
        };

        let entry = list_extension()
            .await
            .unwrap_or_else(|| panic!("missing added extension entry"));
        assert_eq!(entry["enabled"], true);
        assert_eq!(entry["configKey"], config_key);

        let extension = &entry["extension"];
        assert_eq!(extension["type"], "mcp");
        assert_eq!(
            extension["envKeys"],
            serde_json::json!(["SECRET_TOKEN", "INLINE_TOKEN"])
        );
        assert_eq!(extension["description"], "Test stdio");
        assert_eq!(extension["timeout"], 42);
        assert!(extension.get("socket").is_none());

        let server = &extension["server"];
        assert_eq!(server["name"], config_key);
        assert_eq!(server["command"], "test-command");
        assert_eq!(server["args"], serde_json::json!(["--flag", "value"]));
        assert_eq!(server["env"], serde_json::json!([]));

        config
            .update_param("extensions", |mut entries: serde_json::Value| {
                entries[config_key]["activation_paths"] = serde_json::json!(["/project"]);
                entries[config_key]["cwd"] = serde_json::json!("/project/tools");
                entries[config_key]["envs"] = serde_json::json!({"MODE": "local"});
                entries
            })
            .unwrap();
        let editable = list_extension().await.unwrap();
        assert_eq!(editable["extension"], *extension);
        send_custom(
            conn.cx(),
            "_gosling/unstable/config/extensions/add",
            serde_json::json!({
                "enabled": true,
                "extension": editable["extension"],
                "secretUpdates": [{"key": "INLINE_TOKEN", "value": "replacement"}]
            }),
        )
        .await
        .unwrap();
        let saved: serde_json::Value = config.get_param("extensions").unwrap();
        assert_eq!(
            saved[config_key]["activation_paths"],
            serde_json::json!(["/project"])
        );
        assert_eq!(saved[config_key]["cwd"], "/project/tools");
        assert_eq!(saved[config_key]["envs"]["MODE"], "local");
        config.invalidate_secrets_cache();
        assert_eq!(
            config.get_secret::<String>(&inline_token_key).unwrap(),
            "replacement"
        );

        let set_enabled_result = send_custom(
            conn.cx(),
            "_gosling/unstable/config/extensions/set-enabled",
            serde_json::json!({
                "configKey": config_key,
                "enabled": false,
            }),
        )
        .await;
        assert!(
            set_enabled_result.is_ok(),
            "expected ok, got: {:?}",
            set_enabled_result
        );

        let entry = list_extension()
            .await
            .unwrap_or_else(|| panic!("missing disabled extension entry"));
        assert_eq!(entry["enabled"], false);

        let remove_result = send_custom(
            conn.cx(),
            "_gosling/unstable/config/extensions/remove",
            serde_json::json!({
                "configKey": config_key,
            }),
        )
        .await;
        assert!(
            remove_result.is_ok(),
            "expected ok, got: {:?}",
            remove_result
        );

        assert!(
            list_extension().await.is_none(),
            "removed extension should not be listed"
        );
        config.invalidate_secrets_cache();
        assert!(
            config.get_secret::<String>(&inline_token_key).is_err(),
            "removing the extension deletes its stored secrets"
        );
    });
}

#[test]
#[serial]
fn test_workspace_default_extensions_report_unknown_names_on_create_and_update() {
    let config_key = "test-workspace-pinned-extension";
    let _guard = env_lock::lock_env([("EXTENSIONS", None::<&str>)]);
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    let working_folder = tempfile::tempdir().unwrap();
    let output_folder = working_folder.path().join("outputs");
    std::fs::create_dir_all(&output_folder).unwrap();

    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;

        send_custom(
            conn.cx(),
            "_gosling/unstable/config/extensions/add",
            serde_json::json!({
                "enabled": true,
                "extension": {
                    "type": "mcp",
                    "description": "Pinned by a workspace",
                    "server": {
                        "type": "stdio",
                        "name": config_key,
                        "command": "test-command",
                        "args": [],
                        "env": []
                    }
                }
            }),
        )
        .await
        .expect("configured extension should be added");

        let mutation = |default_extensions: serde_json::Value| {
            serde_json::json!({
                "name": "Pinned extensions",
                "workingFolder": working_folder.path(),
                "productOutputFolders": [{
                    "id": "outputs",
                    "label": "Outputs",
                    "path": output_folder,
                    "productTypes": ["document"],
                    "isDefault": true,
                    "createIfMissing": false
                }],
                "defaultExtensions": default_extensions
            })
        };
        let unknown_extension_targets = |response: &serde_json::Value| -> Vec<String> {
            response["validation"]["issues"]
                .as_array()
                .expect("validation issues should be an array")
                .iter()
                .filter(|issue| issue["code"] == "unknown_extension")
                .map(|issue| {
                    assert_eq!(issue["severity"], "warning", "{issue}");
                    issue["targetId"].as_str().unwrap().to_string()
                })
                .collect()
        };

        let created = send_custom(
            conn.cx(),
            "_gosling/unstable/workspaces/create",
            serde_json::json!({
                "workspace": mutation(serde_json::json!([config_key, "developer", "nope-ext"]))
            }),
        )
        .await
        .expect("workspace with an unknown default extension is still created");
        assert_eq!(unknown_extension_targets(&created), vec!["nope-ext"]);
        assert_eq!(created["validation"]["validForSession"], true);
        let workspace_id = created["workspace"]["id"].as_str().unwrap().to_string();

        let updated = send_custom(
            conn.cx(),
            "_gosling/unstable/workspaces/update",
            serde_json::json!({
                "workspaceId": workspace_id,
                "workspace": mutation(serde_json::json!([config_key, "typo-ext"]))
            }),
        )
        .await
        .expect("workspace update should succeed");
        assert_eq!(unknown_extension_targets(&updated), vec!["typo-ext"]);

        let configured_only = send_custom(
            conn.cx(),
            "_gosling/unstable/workspaces/update",
            serde_json::json!({
                "workspaceId": workspace_id,
                "workspace": mutation(serde_json::json!([config_key]))
            }),
        )
        .await
        .expect("workspace update should succeed");
        assert!(
            unknown_extension_targets(&configured_only).is_empty(),
            "{configured_only}"
        );

        let listed = send_custom(
            conn.cx(),
            "_gosling/unstable/workspaces/list",
            serde_json::json!({}),
        )
        .await
        .expect("workspace list should succeed");
        let listed_workspace = listed["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["workspace"]["id"] == workspace_id.as_str())
            .expect("updated workspace should be listed");
        assert!(unknown_extension_targets(listed_workspace).is_empty());

        send_custom(
            conn.cx(),
            "_gosling/unstable/config/extensions/remove",
            serde_json::json!({ "configKey": config_key }),
        )
        .await
        .expect("configured extension should be removed");
    });
}

#[test]
#[serial]
fn test_custom_session_extensions_add_list_remove() {
    let extension_name = "summarize";
    let _guard = env_lock::lock_env([("EXTENSIONS", None::<&str>)]);
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);

    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let mut conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;

        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let session_id = session.session_id().0.clone();

        let list_extension = || async {
            let result = send_custom(
                conn.cx(),
                "_gosling/unstable/session/extensions/list",
                serde_json::json!({ "sessionId": session_id.clone() }),
            )
            .await;
            assert!(result.is_ok(), "expected ok, got: {:?}", result);

            let response = result.unwrap();
            let extensions = response
                .get("extensions")
                .and_then(|extensions| extensions.as_array())
                .expect("extensions should be an array");
            extensions
                .iter()
                .find(|extension| extension["name"] == extension_name)
                .cloned()
        };

        assert!(
            list_extension().await.is_none(),
            "{extension_name} should not be enabled before add"
        );

        let add_result = send_custom(
            conn.cx(),
            "_gosling/unstable/session/extensions/add",
            serde_json::json!({
                "sessionId": session_id.clone(),
                "extension": {
                    "type": "platform",
                    "name": extension_name,
                    "description": "Load files/directories and get an LLM summary in a single call",
                    "displayName": "Summarize",
                    "bundled": true
                }
            }),
        )
        .await;
        assert!(add_result.is_ok(), "expected ok, got: {:?}", add_result);

        let extension = list_extension()
            .await
            .unwrap_or_else(|| panic!("missing added session extension"));
        assert_eq!(extension["type"], "platform");
        assert_eq!(extension["name"], extension_name);

        let remove_result = send_custom(
            conn.cx(),
            "_gosling/unstable/session/extensions/remove",
            serde_json::json!({
                "sessionId": session_id.clone(),
                "name": extension_name,
            }),
        )
        .await;
        assert!(
            remove_result.is_ok(),
            "expected ok, got: {:?}",
            remove_result
        );

        assert!(
            list_extension().await.is_none(),
            "removed session extension should not be listed"
        );
    });
}

#[test]
#[serial]
fn test_remove_extension_while_saved_session_is_restoring() {
    use axum::response::IntoResponse;
    use gosling::agents::extension::Envs;
    use gosling::config::{ExtensionConfig, GoslingMode};
    use gosling::session::{EnabledExtensionsState, ExtensionState, SessionType};
    use tokio::sync::Notify;

    let _guard = env_lock::lock_env([("OPENAI_API_KEY", Some("test-key"))]);
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let app = axum::Router::new().route(
            "/mcp",
            axum::routing::post({
                let started = started.clone();
                let release = release.clone();
                move |axum::Json(request): axum::Json<serde_json::Value>| {
                    let started = started.clone();
                    let release = release.clone();
                    async move {
                        if request["method"] == "notifications/initialized" {
                            return axum::http::StatusCode::ACCEPTED.into_response();
                        }
                        let result = if request["method"] == "initialize" {
                            started.notify_one();
                            release.notified().await;
                            serde_json::json!({
                                "protocolVersion": "2025-03-26",
                                "capabilities": { "tools": {} },
                                "serverInfo": { "name": "delayed-extension", "version": "1" }
                            })
                        } else {
                            serde_json::json!({ "tools": [{
                                "name": "late-tool", "description": "Fixture tool",
                                "inputSchema": { "type": "object" }
                            }] })
                        };
                        axum::Json(serde_json::json!({
                            "jsonrpc": "2.0", "id": request["id"], "result": result,
                        }))
                        .into_response()
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let uri = format!("http://{}/mcp", listener.local_addr().unwrap());
        let http_server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let root = tempfile::tempdir().unwrap();
        let manager = Arc::new(SessionManager::new(root.path().to_path_buf()));
        let saved = manager
            .create_session(
                root.path().to_path_buf(),
                "saved chat".into(),
                SessionType::User,
                GoslingMode::Auto,
            )
            .await
            .unwrap();
        let mut data = saved.extension_data.clone();
        data.extension_states
            .insert("retained.v1".into(), serde_json::json!({ "value": 42 }));
        let delayed_extension = |name: &str| ExtensionConfig::StreamableHttp {
            name: name.into(),
            description: String::new(),
            uri: uri.clone(),
            envs: Envs::default(),
            env_keys: Vec::new(),
            headers: Default::default(),
            timeout: Some(300),
            socket: None,
            client_id: None,
            client_secret_key: None,
            scopes: Vec::new(),
            bundled: None,
            available_tools: Vec::new(),
        };
        EnabledExtensionsState::new(vec![
            delayed_extension("Supabase"),
            delayed_extension("other-login"),
            ExtensionConfig::Platform {
                name: "summarize".into(),
                description: String::new(),
                display_name: None,
                bundled: None,
                available_tools: Vec::new(),
            },
        ])
        .to_extension_data(&mut data)
        .unwrap();
        manager
            .update(&saved.id)
            .extension_data(data)
            .apply()
            .await
            .unwrap();
        let openai = OpenAiFixture::new(vec![], Arc::new(IgnoreSessionId)).await;
        let conn = AcpServerConnection::new(
            TestConnectionConfig {
                data_root: root.path().to_path_buf(),
                session_manager: Some(manager.clone()),
                ..Default::default()
            },
            openai,
        )
        .await;
        let cx = conn.cx().clone();
        let id = saved.id.clone();
        let cwd = saved.working_dir.clone();
        let load = tokio::spawn(async move {
            cx.send_request(agent_client_protocol::schema::v1::LoadSessionRequest::new(
                agent_client_protocol::schema::v1::SessionId::new(id),
                cwd,
            ))
            .block_task()
            .await
        });
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .expect("restoration must reach the delayed extension");
        tokio::time::timeout(
            Duration::from_secs(2),
            send_custom(
                conn.cx(),
                "_gosling/unstable/session/extensions/remove",
                serde_json::json!({ "sessionId": saved.id, "name": "SUPABASE" }),
            ),
        )
        .await
        .expect("removal must not wait for startup")
        .expect("saved chat must remain removable");
        let partial = manager.get_session(&saved.id, false).await.unwrap();
        let partial_state =
            EnabledExtensionsState::from_extension_data(&partial.extension_data).unwrap();
        assert_eq!(
            partial_state
                .extensions
                .iter()
                .map(ExtensionConfig::key)
                .collect::<Vec<_>>(),
            vec!["other-login", "summarize"]
        );
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .expect("unrelated startup must remain pending");
        tokio::time::timeout(
            Duration::from_secs(2),
            send_custom(
                conn.cx(),
                "_gosling/unstable/session/extensions/remove",
                serde_json::json!({ "sessionId": saved.id, "name": "other-login" }),
            ),
        )
        .await
        .expect("removal must not wait for unrelated startup")
        .unwrap();
        release.notify_waiters();
        tokio::time::timeout(Duration::from_secs(5), load)
            .await
            .unwrap()
            .unwrap()
            .unwrap();

        let current = manager.get_session(&saved.id, false).await.unwrap();
        let state = EnabledExtensionsState::from_extension_data(&current.extension_data).unwrap();
        assert_eq!(
            state
                .extensions
                .iter()
                .map(ExtensionConfig::key)
                .collect::<Vec<_>>(),
            vec!["summarize"]
        );
        assert_eq!(
            current.extension_data.extension_states["retained.v1"],
            serde_json::json!({ "value": 42 })
        );
        let tools = send_custom(
            conn.cx(),
            "_gosling/unstable/tools/list",
            serde_json::json!({ "sessionId": saved.id }),
        )
        .await
        .unwrap();
        assert!(!tools.to_string().to_lowercase().contains("supabase"));
        conn.cx()
            .send_request(agent_client_protocol::schema::v1::LoadSessionRequest::new(
                agent_client_protocol::schema::v1::SessionId::new(saved.id.clone()),
                saved.working_dir,
            ))
            .block_task()
            .await
            .unwrap();
        let reloaded = manager.get_session(&saved.id, false).await.unwrap();
        assert!(
            !EnabledExtensionsState::from_extension_data(&reloaded.extension_data)
                .unwrap()
                .extensions
                .iter()
                .any(|extension| extension.key() == "supabase")
        );
        http_server.abort();
    });
}

#[test]
#[serial]
fn test_remove_extension_from_saved_session_without_loading_it() {
    use gosling::config::{ExtensionConfig, GoslingMode};
    use gosling::session::{EnabledExtensionsState, ExtensionState, SessionType};

    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let root = tempfile::tempdir().unwrap();
        let manager = Arc::new(SessionManager::new(root.path().to_path_buf()));
        let saved = manager
            .create_session(
                root.path().to_path_buf(),
                "saved chat".into(),
                SessionType::User,
                GoslingMode::Auto,
            )
            .await
            .unwrap();
        let mut data = saved.extension_data.clone();
        EnabledExtensionsState::new(vec![ExtensionConfig::Platform {
            name: "summarize".into(),
            description: String::new(),
            display_name: None,
            bundled: None,
            available_tools: Vec::new(),
        }])
        .to_extension_data(&mut data)
        .unwrap();
        manager
            .update(&saved.id)
            .extension_data(data)
            .apply()
            .await
            .unwrap();
        let openai = OpenAiFixture::new(vec![], Arc::new(IgnoreSessionId)).await;
        let conn = AcpServerConnection::new(
            TestConnectionConfig {
                data_root: root.path().to_path_buf(),
                session_manager: Some(manager.clone()),
                ..Default::default()
            },
            openai,
        )
        .await;
        send_custom(
            conn.cx(),
            "_gosling/unstable/session/extensions/remove",
            serde_json::json!({ "sessionId": saved.id, "name": "summarize" }),
        )
        .await
        .unwrap();
        let current = manager.get_session(&saved.id, false).await.unwrap();
        assert!(
            EnabledExtensionsState::from_extension_data(&current.extension_data)
                .unwrap()
                .extensions
                .is_empty()
        );
        let missing = send_custom(
            conn.cx(),
            "_gosling/unstable/session/extensions/remove",
            serde_json::json!({ "sessionId": "absent-chat", "name": "summarize" }),
        )
        .await
        .unwrap_err();
        assert!(format!("{missing:?}").contains("Session not found: absent-chat"));
        let planning = send_custom(
            conn.cx(),
            "_gosling/unstable/session/extensions/remove",
            serde_json::json!({ "sessionId": saved.id, "name": "planning" }),
        )
        .await
        .unwrap_err();
        assert!(format!("{planning:?}").contains("cannot be disabled"));
    });
}

#[test]
#[serial]
fn test_extension_changes_preserve_the_active_turn_fence() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        // Adding an extension can rebuild the provider from session settings.
        // Observe the actual configured endpoint across that transition.
        let started = Arc::new(tokio::sync::Notify::new());
        let openai = OpenAiFixture::with_first_request(
            vec![(
                "wait".to_string(),
                include_str!("acp_test_data/openai_basic.txt"),
            )],
            Arc::new(IgnoreSessionId),
            Some((started.clone(), Duration::from_secs(30))),
        )
        .await;
        let mut conn = AcpServerConnection::new(
            TestConnectionConfig {
                current_model: "gpt-4o".into(),
                ..Default::default()
            },
            openai,
        )
        .await;
        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let id = session.session_id().clone();
        let extension = serde_json::json!({
            "type": "platform", "name": "summarize", "description": "Summarize files",
            "displayName": "Summarize", "bundled": true,
        });
        send_custom(
            conn.cx(),
            "_gosling/unstable/session/extensions/add",
            serde_json::json!({ "sessionId": id, "extension": extension }),
        )
        .await
        .unwrap();
        let cx = conn.cx().clone();
        let prompt_id = id.clone();
        let mut prompt = tokio::spawn(async move {
            cx.send_request(PromptRequest::new(
                prompt_id,
                vec![ContentBlock::Text(TextContent::new("wait"))],
            ))
            .block_task()
            .await
        });
        tokio::select! {
            _ = started.notified() => {}
            _ = &mut prompt => panic!("Prompt ended before the test provider started"),
            _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("Provider did not start"),
        }
        let info = send_custom(
            conn.cx(),
            "_gosling/unstable/session/info",
            serde_json::json!({ "sessionId": id }),
        )
        .await
        .unwrap();
        assert!(info["session"]["_meta"]["gosling"]["activeRunId"].is_string());
        for (method, body) in [
            (
                "_gosling/unstable/session/extensions/remove",
                serde_json::json!({ "sessionId": id, "name": "summarize" }),
            ),
            (
                "_gosling/unstable/session/extensions/add",
                serde_json::json!({ "sessionId": id, "extension": extension }),
            ),
        ] {
            let error = send_custom(conn.cx(), method, body).await.unwrap_err();
            let message = format!("{error:?}");
            assert!(message.contains("This chat is busy"));
            assert!(!message.contains("provider switch"));
        }
        let listed = send_custom(
            conn.cx(),
            "_gosling/unstable/session/extensions/list",
            serde_json::json!({ "sessionId": id }),
        )
        .await
        .unwrap();
        assert!(listed["extensions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|extension| extension["name"] == "summarize"));
        conn.cx()
            .send_notification(agent_client_protocol::schema::v1::CancelNotification::new(
                id.clone(),
            ))
            .unwrap();
        let response = tokio::time::timeout(Duration::from_secs(5), prompt)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(response.stop_reason, StopReason::Cancelled);
        let info = send_custom(
            conn.cx(),
            "_gosling/unstable/session/info",
            serde_json::json!({ "sessionId": id }),
        )
        .await
        .unwrap();
        assert_eq!(
            info["session"]["_meta"]["gosling"].get("activeRunId"),
            Some(&serde_json::Value::Null)
        );
        send_custom(
            conn.cx(),
            "_gosling/unstable/session/extensions/remove",
            serde_json::json!({ "sessionId": id, "name": "summarize" }),
        )
        .await
        .unwrap();
    });
}

#[test]
#[serial]
fn test_custom_get_available_extensions() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;

        let result = send_custom(
            conn.cx(),
            "_gosling/unstable/extensions/available",
            serde_json::json!({}),
        )
        .await;
        assert!(result.is_ok(), "expected ok, got: {:?}", result);

        let response = result.unwrap();
        let extensions = response
            .get("extensions")
            .and_then(|extensions| extensions.as_array())
            .expect("extensions should be an array");
        assert!(!extensions.is_empty(), "extensions should not be empty");
        assert!(
            extensions.iter().all(|extension| matches!(
                extension["type"].as_str(),
                Some("builtin" | "platform")
            )),
            "available extensions should only include builtin and platform entries"
        );
        assert!(
            extensions.iter().any(|extension| {
                extension["type"] == "platform" && extension["name"] == "developer"
            }),
            "developer platform extension should be available"
        );
        assert!(
            !extensions.iter().any(|extension| {
                extension["type"] == "platform" && extension["name"] == "orchestrator"
            }),
            "hidden orchestrator platform extension should not be available"
        );
    });
}

#[test]
#[serial]
fn test_custom_prompt_methods() {
    let _guard = env_lock::lock_env([("EXTENSIONS", None::<&str>)]);
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);

    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;

        let list_response = send_custom(
            conn.cx(),
            "_gosling/unstable/config/prompts/list",
            serde_json::json!({}),
        )
        .await
        .expect("list prompts should succeed");
        let prompts = list_response["prompts"]
            .as_array()
            .expect("prompts should be an array");
        assert!(
            prompts.iter().any(|prompt| prompt["name"] == "system.md"),
            "system.md should be listed"
        );

        let get_response = send_custom(
            conn.cx(),
            "_gosling/unstable/config/prompts/get",
            serde_json::json!({ "name": "system.md" }),
        )
        .await
        .expect("get prompt should succeed");
        assert_eq!(get_response["name"], "system.md");
        assert!(get_response["content"]
            .as_str()
            .is_some_and(|s| !s.is_empty()));
        assert_eq!(get_response["isCustomized"], false);

        let content = "custom acp system prompt";
        let save_response = send_custom(
            conn.cx(),
            "_gosling/unstable/config/prompts/save",
            serde_json::json!({ "name": "system.md", "content": content }),
        )
        .await
        .expect("save prompt should succeed");
        assert_eq!(save_response["message"], "Saved prompt: system.md");

        let get_response = send_custom(
            conn.cx(),
            "_gosling/unstable/config/prompts/get",
            serde_json::json!({ "name": "system.md" }),
        )
        .await
        .expect("get saved prompt should succeed");
        assert_eq!(get_response["content"], content);
        assert_eq!(get_response["isCustomized"], true);

        let reset_response = send_custom(
            conn.cx(),
            "_gosling/unstable/config/prompts/reset",
            serde_json::json!({ "name": "system.md" }),
        )
        .await
        .expect("reset prompt should succeed");
        assert_eq!(
            reset_response["message"],
            "Reset prompt to default: system.md"
        );

        let get_response = send_custom(
            conn.cx(),
            "_gosling/unstable/config/prompts/get",
            serde_json::json!({ "name": "system.md" }),
        )
        .await
        .expect("get reset prompt should succeed");
        assert_eq!(get_response["isCustomized"], false);
        assert_ne!(get_response["content"], content);

        let missing = send_custom(
            conn.cx(),
            "_gosling/unstable/config/prompts/get",
            serde_json::json!({ "name": "missing.md" }),
        )
        .await
        .expect_err("unknown prompt should fail");
        assert_eq!(
            missing.code,
            agent_client_protocol::ErrorCode::InvalidParams
        );
    });
}

#[test]
#[serial]
fn test_steer_session_adds_input_to_active_prompt() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        // Two-turn exchange: the first turn ends the turn with plain text. A
        // steer queued before the turn ends keeps the loop alive (it flips
        // `exit_chat` back to false), so a second provider request fires whose
        // body must now contain the steered text.
        let started = Arc::new(tokio::sync::Notify::new());
        let openai = OpenAiFixture::with_first_request(
            vec![
                (
                    "start work".to_string(),
                    include_str!("acp_test_data/openai_steer_first.txt"),
                ),
                (
                    "steer while active".to_string(),
                    include_str!("acp_test_data/openai_steer_second.txt"),
                ),
            ],
            Arc::new(IgnoreSessionId),
            Some((started.clone(), Duration::from_millis(500))),
        )
        .await;
        let mut conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;

        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let session_id = session.session_id().0.to_string();
        let acp_session_id = session.session_id().clone();

        let mut prompt = Box::pin(
            conn.cx()
                .send_request(PromptRequest::new(
                    acp_session_id,
                    vec![ContentBlock::Text(TextContent::new("start work"))],
                ))
                .block_task(),
        );
        // Registration is visible while the turn is still acquiring its lease.
        // Steering opens only after that setup and the planning checks.
        tokio::select! {
            _ = started.notified() => {}
            _ = &mut prompt => panic!("Prompt ended before the provider received it"),
            _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("Provider did not start"),
        }
        let mut steer_sent = false;
        let mut steer_message_id: Option<String> = None;
        let mut final_response = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);

        while tokio::time::Instant::now() < deadline {
            tokio::select! {
                response = &mut prompt => {
                    final_response = Some(response.unwrap());
                    break;
                }
                _ = tokio::time::sleep(Duration::from_millis(10)), if !steer_sent => {
                    let updates = session.session_updates();
                    if let Some(run_id) = updates.iter().find_map(active_run_id_from_update) {
                        let response = send_custom(
                            conn.cx(),
                            "_gosling/unstable/session/steer",
                            serde_json::json!({
                                "sessionId": session_id,
                                "expectedRunId": run_id,
                                "prompt": [
                                    { "type": "text", "text": "steer while active" }
                                ]
                            }),
                        )
                        .await
                        .unwrap();
                        assert_eq!(response["runId"], run_id);
                        let mid = response["messageId"].as_str();
                        assert!(
                            mid.is_some_and(|id| !id.is_empty()),
                            "steer response must return a messageId for correlation, got: {response:?}"
                        );
                        steer_message_id = mid.map(ToString::to_string);
                        steer_sent = true;
                    }
                }
            }
        }

        let response = final_response.expect("prompt did not complete");
        assert_eq!(response.stop_reason, StopReason::EndTurn);
        assert!(steer_sent, "test never observed an active run id");

        let updates = session.session_updates();
        let agent_text = collect_agent_text(&updates);
        assert!(
            agent_text.contains("saw steer"),
            "expected provider to receive steered input, got: {agent_text:?}"
        );

        // The echoed steer prompt must be marked structurally so the client
        // can locate the boundary without matching user-visible text.
        let steer_chunks = steer_chunk_texts(&updates);
        assert!(
            steer_chunks
                .iter()
                .any(|t| t.contains("steer while active")),
            "expected a chunk marked _meta.gosling.steer with the steer text, got: {steer_chunks:?}"
        );

        // The queued steer must be announced (so a UI can show it as pending)
        // and carry the same messageId returned by the steer response and later
        // stamped on the picked-up UserMessageChunk.
        let steer_message_id = steer_message_id.expect("steer response had no messageId");
        let queued_ids = queued_steer_message_ids(&updates);
        assert!(
            queued_ids.contains(&steer_message_id),
            "expected a queuedSteer SessionInfoUpdate with messageId {steer_message_id:?}, got: {queued_ids:?}"
        );
        let picked_up_ids = steer_chunk_message_ids(&updates);
        assert!(
            picked_up_ids.contains(&steer_message_id),
            "picked-up steer chunk must carry the queued messageId {steer_message_id:?} for correlation, got: {picked_up_ids:?}"
        );
    });
}

#[test]
#[serial]
fn test_prompt_to_session_archived_elsewhere_is_refused_until_restored() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(
            vec![
                (
                    "what is 1+1".to_string(),
                    include_str!("acp_test_data/openai_basic.txt"),
                ),
                (
                    "ZOMBIE-TURN".to_string(),
                    include_str!("acp_test_data/openai_basic.txt"),
                ),
                (
                    "AFTER-RESTORE".to_string(),
                    include_str!("acp_test_data/openai_basic.txt"),
                ),
            ],
            Arc::new(IgnoreSessionId),
        )
        .await;
        let data_root = tempfile::tempdir().unwrap();
        let manager = Arc::new(SessionManager::new(data_root.path().to_path_buf()));
        let mut conn = AcpServerConnection::new(
            TestConnectionConfig {
                data_root: data_root.path().to_path_buf(),
                session_manager: Some(Arc::clone(&manager)),
                ..Default::default()
            },
            openai,
        )
        .await;

        let SessionData { mut session, .. } = conn.new_session().await.unwrap();
        let session_id = session.session_id().0.to_string();
        session
            .prompt("what is 1+1", PermissionDecision::Cancel)
            .await
            .unwrap();

        // Archived through the store, as another window would, while this
        // connection still has the session loaded.
        manager
            .update(&session_id)
            .archived_at(Some(chrono::Utc::now()))
            .apply()
            .await
            .unwrap();
        let before = manager.get_session(&session_id, false).await.unwrap();

        let refused = conn
            .cx()
            .send_request(PromptRequest::new(
                session.session_id().clone(),
                vec![ContentBlock::Text(TextContent::new("ZOMBIE-TURN"))],
            ))
            .block_task()
            .await
            .expect_err("a prompt to an archived session must be refused");
        let expected = format!("session {session_id} is archived; restore it to continue");
        assert_eq!(
            refused.code,
            agent_client_protocol::ErrorCode::InvalidRequest
        );
        assert_eq!(refused.message, expected);
        let data = refused.data.expect("structured error data");
        assert_eq!(data["reason"], "session_archived");
        assert_eq!(data["sessionId"], session_id);

        let after = manager.get_session(&session_id, true).await.unwrap();
        assert_eq!(after.archived_at, before.archived_at);
        assert_eq!(after.message_count, before.message_count);
        assert!(!after
            .conversation
            .unwrap_or_default()
            .messages()
            .iter()
            .any(|message| message.as_concat_text().contains("ZOMBIE-TURN")));

        send_custom(
            conn.cx(),
            "_gosling/unstable/session/unarchive",
            serde_json::json!({ "sessionId": session_id }),
        )
        .await
        .unwrap();
        let output = session
            .prompt("AFTER-RESTORE", PermissionDecision::Cancel)
            .await
            .expect("a restored session accepts prompts again");
        assert_eq!(output.text, "2");
        let restored = manager.get_session(&session_id, false).await.unwrap();
        assert!(restored.archived_at.is_none());
        assert!(restored.message_count > before.message_count);
    });
}

#[test]
#[serial]
fn test_custom_list_builtin_skill_sources() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;

        let response = send_custom(
            conn.cx(),
            "_gosling/unstable/sources/list",
            serde_json::json!({ "type": "builtinSkill" }),
        )
        .await
        .expect("builtin skill sources list should succeed");
        let sources = response
            .get("sources")
            .and_then(|value| value.as_array())
            .expect("missing sources array");
        let builtin = sources
            .iter()
            .find(|source| source.get("name") == Some(&serde_json::json!("gosling-doc-guide")))
            .expect("expected gosling-doc-guide builtin skill");

        assert_eq!(
            builtin.get("type"),
            Some(&serde_json::json!("builtinSkill"))
        );
        assert_eq!(builtin.get("global"), Some(&serde_json::json!(true)));
        assert_eq!(
            builtin.get("path"),
            Some(&serde_json::json!("builtin://skills/gosling-doc-guide"))
        );
    });
}

#[test]
#[serial]
fn test_custom_provider_inventory_includes_metadata() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;

        let response = send_custom(
            conn.cx(),
            "_gosling/unstable/providers/list",
            serde_json::json!({}),
        )
        .await
        .expect("provider inventory should succeed");
        let providers = response
            .get("entries")
            .and_then(|value| value.as_array())
            .expect("missing entries array");
        let openai = providers
            .iter()
            .find(|provider| provider.get("providerId") == Some(&serde_json::json!("openai")))
            .expect("expected openai inventory entry");

        assert!(openai.get("providerName").is_some(), "missing providerName");
        assert!(openai.get("description").is_some(), "missing description");
        assert!(openai.get("defaultModel").is_some(), "missing defaultModel");
        assert!(openai.get("providerType").is_some(), "missing providerType");
        assert!(openai.get("configKeys").is_some(), "missing configKeys");
        assert!(openai.get("setupSteps").is_some(), "missing setupSteps");
    });
}

#[test]
#[serial]
fn test_custom_preferences_read_save_remove() {
    let config_dir = write_acp_global_config(
        "GOSLING_MODEL: gpt-4o\nGOSLING_PROVIDER: openai\nGOSLING_AUTO_COMPACT_THRESHOLD: 0.7\nGOSLING_THINKING_EFFORT: high\nVOICE_AUTO_SUBMIT_PHRASES: send it\n",
    );

    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let config = TestConnectionConfig {
            data_root: config_dir,
            ..Default::default()
        };
        let conn = AcpServerConnection::new(config, openai).await;

        let response = send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/read",
            serde_json::json!({
                "keys": [
                    "autoCompactThreshold",
                    "goslingThinkingEffort",
                    "voiceAutoSubmitPhrases",
                    "voiceDictationPreferredMic"
                ],
            }),
        )
        .await
        .expect("preferences read should succeed");
        assert_eq!(
            response.get("values"),
            Some(&serde_json::json!([
                { "key": "autoCompactThreshold", "value": 0.7 },
                { "key": "goslingThinkingEffort", "value": "high" },
                { "key": "voiceAutoSubmitPhrases", "value": "send it" },
                { "key": "voiceDictationPreferredMic", "value": null },
            ]))
        );

        send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/save",
            serde_json::json!({
                "values": [
                    { "key": "goslingThinkingEffort", "value": "disabled" },
                    { "key": "voiceDictationProvider", "value": "__disabled__" },
                    { "key": "voiceDictationPreferredMic", "value": "mic-1" }
                ],
            }),
        )
        .await
        .expect("preferences save should succeed");

        send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/remove",
            serde_json::json!({
                "keys": ["voiceDictationProvider"],
            }),
        )
        .await
        .expect("preferences remove should succeed");

        let response = send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/read",
            serde_json::json!({
                "keys": ["goslingThinkingEffort", "voiceDictationProvider", "voiceDictationPreferredMic"],
            }),
        )
        .await
        .expect("preferences read after remove should succeed");
        assert_eq!(
            response.get("values"),
            Some(&serde_json::json!([
                { "key": "goslingThinkingEffort", "value": "off" },
                { "key": "voiceDictationProvider", "value": null },
                { "key": "voiceDictationPreferredMic", "value": "mic-1" },
            ]))
        );
    });
}

#[test]
#[serial]
fn test_custom_preferences_read_save_auto_compact_reduction() {
    let config_dir = write_acp_global_config(
        "GOSLING_MODEL: gpt-4o\nGOSLING_PROVIDER: openai\nGOSLING_AUTO_COMPACT_REDUCTION: 0.15\n",
    );

    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let config = TestConnectionConfig {
            data_root: config_dir,
            ..Default::default()
        };
        let conn = AcpServerConnection::new(config, openai).await;

        let response = send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/read",
            serde_json::json!({ "keys": ["autoCompactReduction"] }),
        )
        .await
        .expect("preferences read should succeed");
        assert_eq!(
            response.get("values"),
            Some(&serde_json::json!([{ "key": "autoCompactReduction", "value": 0.15 }]))
        );

        send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/save",
            serde_json::json!({
                "values": [{ "key": "autoCompactReduction", "value": 0.0 }],
            }),
        )
        .await
        .expect("preferences save should accept 0 (always fully collapse)");

        let response = send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/read",
            serde_json::json!({ "keys": ["autoCompactReduction"] }),
        )
        .await
        .expect("preferences read should succeed");
        assert_eq!(
            response.get("values"),
            Some(&serde_json::json!([{ "key": "autoCompactReduction", "value": 0.0 }]))
        );
    });
}

#[test]
#[serial]
fn test_custom_preferences_validate_resulting_compaction_pair() {
    let config_dir = write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let conn = AcpServerConnection::new(
            TestConnectionConfig {
                data_root: config_dir,
                ..Default::default()
            },
            openai,
        )
        .await;
        let read_pair = || async {
            send_custom(
                conn.cx(),
                "_gosling/unstable/preferences/read",
                serde_json::json!({"keys": ["autoCompactThreshold", "autoCompactReduction"]}),
            )
            .await
            .unwrap()
            .get("values")
            .cloned()
            .unwrap()
        };
        for (key, value) in [
            ("GOSLING_AUTO_COMPACT_THRESHOLD", serde_json::json!(1.0)),
            ("GOSLING_AUTO_COMPACT_REDUCTION", serde_json::json!(1.0)),
            ("GOSLING_AUTO_COMPACT_REDUCTION", serde_json::json!("bad")),
        ] {
            assert!(send_custom(
                conn.cx(),
                "_gosling/unstable/config/upsert",
                serde_json::json!({"key": key, "value": value, "isSecret": false})
            )
            .await
            .is_err());
        }
        for values in [
            serde_json::json!([{ "key": "autoCompactReduction", "value": -0.1 }]),
            serde_json::json!([
                { "key": "autoCompactReduction", "value": 0.2 },
                { "key": "autoCompactThreshold", "value": 1.0 }
            ]),
        ] {
            assert!(send_custom(
                conn.cx(),
                "_gosling/unstable/preferences/save",
                serde_json::json!({"values": values})
            )
            .await
            .is_err());
        }
        assert_eq!(
            read_pair().await,
            serde_json::json!([
                {"key": "autoCompactThreshold", "value": null},
                {"key": "autoCompactReduction", "value": null}
            ])
        );

        // GSL-PT-20260927-B19: the reduction is a proportion of threshold usage
        // (target = threshold * (1 - reduction)), so the runtime accepts a
        // reduction at or above the threshold and preferences must too.
        send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/save",
            serde_json::json!({"values": [{ "key": "autoCompactReduction", "value": 0.8 }]}),
        )
        .await
        .unwrap();
        send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/save",
            serde_json::json!({"values": [
                { "key": "autoCompactThreshold", "value": 0.5 },
                { "key": "autoCompactReduction", "value": 0.6 }
            ]}),
        )
        .await
        .unwrap();
        assert_eq!(
            read_pair().await,
            serde_json::json!([
                {"key": "autoCompactThreshold", "value": 0.5},
                {"key": "autoCompactReduction", "value": 0.6}
            ])
        );
        send_custom(
            conn.cx(),
            "_gosling/unstable/config/upsert",
            serde_json::json!({"key": "GOSLING_AUTO_COMPACT_THRESHOLD", "value": 0.15, "isSecret": false}),
        )
        .await
        .unwrap();
        send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/remove",
            serde_json::json!({"keys": ["autoCompactReduction"]}),
        )
        .await
        .unwrap();
        assert_eq!(
            read_pair().await,
            serde_json::json!([
                {"key": "autoCompactThreshold", "value": 0.15},
                {"key": "autoCompactReduction", "value": null}
            ])
        );
        send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/save",
            serde_json::json!({"values": [{ "key": "autoCompactReduction", "value": 0.0 }]}),
        )
        .await
        .unwrap();
        send_custom(
            conn.cx(),
            "_gosling/unstable/config/remove",
            serde_json::json!({"key": "GOSLING_AUTO_COMPACT_REDUCTION", "isSecret": false}),
        )
        .await
        .unwrap();
        send_custom(conn.cx(), "_gosling/unstable/config/upsert",
            serde_json::json!({"key": "GOSLING_AUTO_COMPACT_THRESHOLD", "value": 0.0, "isSecret": false})).await.unwrap();
        let disabled = send_custom(
            conn.cx(),
            "_gosling/unstable/config/read",
            serde_json::json!({"key": "GOSLING_AUTO_COMPACT_THRESHOLD", "isSecret": false}),
        )
        .await
        .unwrap();
        assert_eq!(disabled["value"], 0.0);
        send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/remove",
            serde_json::json!({"keys": ["autoCompactReduction", "autoCompactThreshold"]}),
        )
        .await
        .unwrap();
    });
}

#[test]
#[serial]
fn test_custom_preferences_save_rejects_invalid_values() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;

        let invalid_payloads = [
            serde_json::json!({
                "values": [{ "key": "autoCompactThreshold", "value": 1.0 }],
            }),
            serde_json::json!({
                "values": [{ "key": "autoCompactThreshold", "value": 1.1 }],
            }),
            serde_json::json!({
                "values": [{ "key": "autoCompactReduction", "value": -0.1 }],
            }),
            serde_json::json!({
                "values": [{ "key": "autoCompactReduction", "value": 1.0 }],
            }),
            serde_json::json!({
                "values": [{ "key": "goslingThinkingEffort", "value": "bogus" }],
            }),
            serde_json::json!({
                "values": [{ "key": "goslingThinkingEffort", "value": ["high"] }],
            }),
            serde_json::json!({
                "values": [{ "key": "voiceAutoSubmitPhrases", "value": ["send"] }],
            }),
            serde_json::json!({
                "values": [{ "key": "voiceDictationProvider", "value": "bogus" }],
            }),
            serde_json::json!({
                "values": [{ "key": "voiceDictationPreferredMic", "value": "" }],
            }),
        ];

        for payload in invalid_payloads {
            let result =
                send_custom(conn.cx(), "_gosling/unstable/preferences/save", payload).await;
            assert!(result.is_err(), "expected invalid params error");
        }

        let result = send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/save",
            serde_json::json!({
                "values": [
                    { "key": "voiceDictationPreferredMic", "value": "mic-1" },
                    { "key": "voiceDictationProvider", "value": "bogus" }
                ],
            }),
        )
        .await;
        assert!(result.is_err(), "expected invalid params error");

        let response = send_custom(
            conn.cx(),
            "_gosling/unstable/preferences/read",
            serde_json::json!({
                "keys": ["voiceDictationPreferredMic"],
            }),
        )
        .await
        .expect("preferences read should succeed");
        assert_eq!(
            response.get("values"),
            Some(&serde_json::json!([
                { "key": "voiceDictationPreferredMic", "value": null },
            ]))
        );
    });
}

#[test]
#[serial]
fn test_custom_defaults_read() {
    let config_dir = write_acp_global_config(
        "GOSLING_MODEL: claude-3-5-haiku-latest\nGOSLING_PROVIDER: anthropic\n",
    );

    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let config = TestConnectionConfig {
            data_root: config_dir,
            ..Default::default()
        };
        let conn = AcpServerConnection::new(config, openai).await;

        let response = send_custom(
            conn.cx(),
            "_gosling/unstable/defaults/read",
            serde_json::json!({}),
        )
        .await
        .expect("defaults read should succeed");
        assert_eq!(
            response,
            serde_json::json!({
                "providerId": "anthropic",
                "modelId": "claude-3-5-haiku-latest",
            })
        );
    });
}

#[test]
#[serial]
fn test_custom_dictation_secret_save_delete() {
    let _env = env_lock::lock_env([
        ("GOSLING_DISABLE_KEYRING", Some("1")),
        ("GROQ_API_KEY", None::<&str>),
    ]);
    let config_dir = write_acp_global_config(
        "GOSLING_MODEL: gpt-4o\nGOSLING_PROVIDER: openai\nGOSLING_DISABLE_KEYRING: true\n",
    );

    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let config = TestConnectionConfig {
            data_root: config_dir.clone(),
            ..Default::default()
        };
        let conn = AcpServerConnection::new(config, openai).await;

        send_custom(
            conn.cx(),
            "_gosling/unstable/dictation/secret/save",
            serde_json::json!({
                "provider": "groq",
                "value": "groq-key",
            }),
        )
        .await
        .expect("dictation secret save should succeed");

        let config = send_custom(
            conn.cx(),
            "_gosling/unstable/dictation/config",
            serde_json::json!({}),
        )
        .await
        .expect("dictation config should succeed");
        assert_eq!(
            config
                .pointer("/providers/groq/configured")
                .and_then(|value| value.as_bool()),
            Some(true)
        );

        let provider_config_result = send_custom(
            conn.cx(),
            "_gosling/unstable/dictation/secret/save",
            serde_json::json!({
                "provider": "openai",
                "value": "openai-key",
            }),
        )
        .await;
        assert!(
            provider_config_result.is_err(),
            "provider-config dictation providers should be rejected"
        );

        let unknown_result = send_custom(
            conn.cx(),
            "_gosling/unstable/dictation/secret/save",
            serde_json::json!({
                "provider": "unknown",
                "value": "key",
            }),
        )
        .await;
        assert!(
            unknown_result.is_err(),
            "unknown provider should be rejected"
        );

        send_custom(
            conn.cx(),
            "_gosling/unstable/dictation/secret/delete",
            serde_json::json!({
                "provider": "groq",
            }),
        )
        .await
        .expect("dictation secret delete should succeed");

        let config = send_custom(
            conn.cx(),
            "_gosling/unstable/dictation/config",
            serde_json::json!({}),
        )
        .await
        .expect("dictation config should succeed");
        assert_eq!(
            config
                .pointer("/providers/groq/configured")
                .and_then(|value| value.as_bool()),
            Some(false)
        );
    });
}

#[test]
#[serial]
fn test_raw_config_and_secret_methods_are_removed() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;

        for method in [
            "_gosling/config/read",
            "_gosling/config/upsert",
            "_gosling/config/remove",
            "_gosling/secret/check",
            "_gosling/secret/upsert",
            "_gosling/secret/remove",
        ] {
            let result = send_custom(conn.cx(), method, serde_json::json!({})).await;
            assert!(result.is_err(), "{method} should be removed");
        }
    });
}

#[test]
#[serial]
fn test_provider_switching_updates_session_state() {
    let _env = env_lock::lock_env([("ANTHROPIC_API_KEY", Some("test-key"))]);
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let config = TestConnectionConfig {
            current_model: "gpt-4o".to_string(),
            ..Default::default()
        };
        let mut conn = AcpServerConnection::new(config, openai).await;

        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let session_id = session.session_id().0.clone();

        conn.set_config_option(&session_id, "provider", "anthropic")
            .await
            .expect("provider switch to anthropic should succeed");

        conn.set_config_option(&session_id, "provider", "openai")
            .await
            .expect("provider switch to openai should succeed");

        conn.set_config_option(&session_id, "provider", "gosling")
            .await
            .expect("provider reset to gosling should succeed");
    });
}

#[test]
#[serial]
fn test_custom_unknown_method() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;

        let result = send_custom(conn.cx(), "_unknown/method", serde_json::json!({})).await;
        assert!(result.is_err(), "expected method_not_found error");
    });
}

#[test]
#[serial]
fn test_developer_fs_requests_use_acp_session_id() {
    run_test(async {
        let seen_session_id = Arc::new(Mutex::new(None::<String>));
        let seen_session_id_clone = Arc::clone(&seen_session_id);
        let openai = OpenAiFixture::new(
            vec![
                (
                    "Use the read tool to read /tmp/test_acp_read.txt and output only its contents."
                        .to_string(),
                    include_str!("acp_test_data/openai_fs_read_tool_call.txt"),
                ),
                (
                    r#""content":"test-read-content-12345""#.into(),
                    include_str!("acp_test_data/openai_fs_read_tool_result.txt"),
                ),
            ],
            Arc::new(IgnoreSessionId),
        )
        .await;
        let config_dir = write_acp_global_config(&format!(
            "GOSLING_MODEL: gpt-4.1\nGOSLING_PROVIDER: openai\nOPENAI_HOST: {}\n",
            openai.uri()
        ));
        let config = TestConnectionConfig {
            // gpt-5-nano routes to the Responses API; use a Chat Completions
            // model so the canned SSE fixtures are parsed correctly.
            data_root: config_dir,
            current_model: "gpt-4.1".to_string(),
            read_text_file: Some(Arc::new(move |req| {
                *seen_session_id_clone.lock().unwrap() = Some(req.session_id.0.to_string());
                Ok(
                    agent_client_protocol::schema::v1::ReadTextFileResponse::new(
                        "test-read-content-12345",
                    ),
                )
            })),
            ..Default::default()
        };
        let mut conn = AcpServerConnection::new(config, openai).await;

        let SessionData { mut session, .. } = conn.new_session().await.unwrap();
        let acp_session_id = session.session_id().0.to_string();

        let output = session
            .prompt(
                "Use the read tool to read /tmp/test_acp_read.txt and output only its contents.",
                PermissionDecision::AllowOnce,
            )
            .await
            .expect("prompt should succeed");

        assert_eq!(output.text, "test-read-content-12345");
        assert_eq!(
            seen_session_id.lock().unwrap().as_deref(),
            Some(acp_session_id.as_str()),
            "ACP read request should use the ACP session/thread ID",
        );
    });
}

struct FailingModelListProvider;

#[async_trait::async_trait]
impl Provider for FailingModelListProvider {
    fn get_name(&self) -> &str {
        "openai"
    }

    async fn stream(
        &self,
        _model_config: &ModelConfig,
        _system: &str,
        _messages: &[gosling::conversation::message::Message],
        _tools: &[rmcp::model::Tool],
    ) -> Result<MessageStream, ProviderError> {
        unimplemented!()
    }

    async fn fetch_supported_models(&self) -> Result<Vec<String>, ProviderError> {
        Err(ProviderError::ServerError(
            "fixture models endpoint down".to_string(),
        ))
    }
}

async fn new_session_with_unlisted_model(
    provider_factory: AcpProviderFactory,
) -> anyhow::Result<SessionData<common_tests::fixtures::server::AcpServerSession>> {
    let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
    let mut conn = AcpServerConnection::new(
        TestConnectionConfig {
            provider_factory: Some(provider_factory),
            current_model: "fixture/custom-unlisted-v1".to_string(),
            ..Default::default()
        },
        openai,
    )
    .await;
    conn.new_session().await
}

#[test]
#[serial]
fn test_new_session_accepts_unverified_model_when_model_listing_fails() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let provider_factory: AcpProviderFactory =
            Arc::new(|_provider_name, _extensions, _working_dir| {
                Box::pin(async move { Ok(Arc::new(FailingModelListProvider) as Arc<dyn Provider>) })
            });
        new_session_with_unlisted_model(provider_factory)
            .await
            .expect("session/new must not fail because the model listing failed");
    });
}

#[test]
#[serial]
fn test_new_session_rejects_model_missing_from_successful_listing() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let provider_factory: AcpProviderFactory =
            Arc::new(|provider_name, _extensions, _working_dir| {
                Box::pin(async move {
                    Ok(Arc::new(MockProvider {
                        name: provider_name,
                        recommended_models: vec![],
                        supported_models: vec!["listed-model".to_string()],
                    }) as Arc<dyn Provider>)
                })
            });
        let Err(error) = new_session_with_unlisted_model(provider_factory).await else {
            panic!("an unlisted model must still be rejected when listing succeeds");
        };
        assert!(
            format!("{error:?}").contains("is not available for provider"),
            "unexpected error: {error:?}"
        );
    });
}

#[test]
#[serial]
fn test_custom_provider_supported_models_lists_raw_provider_models() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(EnforceSessionId::default())).await;
        let provider_factory: AcpProviderFactory =
            Arc::new(|provider_name, _extensions, _working_dir| {
                Box::pin(async move {
                    Ok(Arc::new(MockProvider {
                        name: provider_name,
                        recommended_models: vec!["canonical-filtered-model".to_string()],
                        supported_models: vec![
                            "gosling-claude-opus-4-8".to_string(),
                            "raw-databricks-endpoint".to_string(),
                        ],
                    }) as Arc<dyn Provider>)
                })
            });
        let conn = AcpServerConnection::new(
            TestConnectionConfig {
                provider_factory: Some(provider_factory),
                ..Default::default()
            },
            openai,
        )
        .await;

        let response = send_custom(
            conn.cx(),
            "_gosling/unstable/providers/supported-models/list",
            serde_json::json!({ "providerId": "openai" }),
        )
        .await
        .expect("provider supported models list should succeed");

        assert_eq!(
            response.get("providerId"),
            Some(&serde_json::json!("openai"))
        );
        assert_eq!(
            response.get("models"),
            Some(&serde_json::json!([
                "gosling-claude-opus-4-8",
                "raw-databricks-endpoint"
            ]))
        );
    });
}

#[test]
#[serial]
fn test_custom_output_revision_history_export_and_restore() {
    use gosling::conversation::message::{InferenceMetadata, Message};
    use gosling::session::{SessionManager, SessionType};
    use rmcp::model::{CallToolRequestParams, CallToolResult};
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(IgnoreSessionId)).await;
        let conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("Outputs")).unwrap();
        let path = root.join("Outputs/report.md");
        let manager = SessionManager::new(conn.data_root());
        let session = manager
            .create_session(
                root,
                "Output RPC".into(),
                SessionType::User,
                gosling::config::GoslingMode::Auto,
            )
            .await
            .unwrap();
        let call = CallToolRequestParams::new("developer__write").with_arguments(
            rmcp::object!({ "path": path.to_string_lossy(), "content": "# Report" }),
        );
        let message = Message::assistant()
            .with_generated_id()
            .with_inference(InferenceMetadata {
                provider: "test".into(),
                requested_model: "selected".into(),
                resolved_model: None,
            })
            .with_tool_request("write-report", Ok(call.clone()));
        manager.add_message(&session.id, &message).await.unwrap();
        let capture = manager
            .prepare_output_capture(&session, &call, "write-report")
            .await
            .unwrap()
            .unwrap();
        std::fs::write(&path, "# Report").unwrap();
        manager
            .finish_output_capture(capture, &CallToolResult::success(vec![]))
            .await
            .unwrap();

        let query = serde_json::json!({"sessionId": session.id, "path": path, "version": 1});
        let history = send_custom(
            conn.cx(),
            "_gosling/unstable/session/outputs/history",
            query.clone(),
        )
        .await
        .unwrap();
        assert_eq!(
            history["revisions"][0]["contributor"]["selectedModel"],
            "selected"
        );
        let saved = send_custom(
            conn.cx(),
            "_gosling/unstable/session/outputs/revision",
            query.clone(),
        )
        .await
        .unwrap();
        assert!(saved["contentBase64"]
            .as_str()
            .unwrap()
            .starts_with("IyBSZXBvcnQ"));
        let mut restore = query.clone();
        restore["expectedCurrentHash"] = saved["currentHash"].clone();
        let restored = send_custom(
            conn.cx(),
            "_gosling/unstable/session/outputs/restore",
            restore.clone(),
        )
        .await
        .unwrap();
        assert_eq!(restored["revision"]["version"], 2);
        assert_eq!(restored["revision"]["restoredFrom"], 1);
        assert!(send_custom(
            conn.cx(),
            "_gosling/unstable/session/outputs/restore",
            restore
        )
        .await
        .is_err());
        let mut denied = query;
        denied["path"] = serde_json::json!("/unregistered/report.md");
        assert!(send_custom(
            conn.cx(),
            "_gosling/unstable/session/outputs/revision",
            denied
        )
        .await
        .is_err());
    });
}

#[test]
#[serial]
fn test_concurrent_system_prompt_appends_persist_every_key() {
    write_acp_global_config(DEFAULT_ACP_TEST_CONFIG);
    run_test(async move {
        let openai = OpenAiFixture::new(vec![], Arc::new(IgnoreSessionId)).await;
        let mut conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;
        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let session_id = session.session_id().0.to_string();

        let append = |key: String, text: &'static str| {
            let cx = conn.cx().clone();
            let session_id = session_id.clone();
            async move {
                send_custom(
                    &cx,
                    "_gosling/unstable/session/system-prompt/set",
                    serde_json::json!({
                        "sessionId": session_id,
                        "mode": "append",
                        "key": key,
                        "text": text,
                    }),
                )
                .await
            }
        };
        let keys: Vec<String> = (0..20).map(|i| format!("dr03-k{i:02}")).collect();
        for result in
            futures::future::join_all(keys.iter().map(|key| append(key.clone(), "extra"))).await
        {
            result.expect("append should succeed");
        }
        append("dr03-k00".to_string(), "")
            .await
            .expect("empty append should remove the key");

        let exported = send_custom(
            conn.cx(),
            "_gosling/unstable/session/export",
            serde_json::json!({ "sessionId": session_id }),
        )
        .await
        .expect("export should succeed");
        let data: serde_json::Value =
            serde_json::from_str(exported["data"].as_str().unwrap()).unwrap();
        let extras = data["extension_data"]["system_prompt_extras.v1"].to_string();
        for key in &keys[1..] {
            assert!(extras.contains(key.as_str()), "{key} missing from {extras}");
        }
        assert!(
            !extras.contains("dr03-k00"),
            "removed key persisted: {extras}"
        );
    });
}
