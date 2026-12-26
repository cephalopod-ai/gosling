//! Real dispatch, compaction, receipts and provider handoff with scripted model replies.
use anyhow::Result;
use async_trait::async_trait;
use futures::StreamExt;
use gosling::agents::{
    Agent, AgentConfig, AgentEvent, ExtensionConfig, GoslingPlatform, SessionConfig,
};
use gosling::config::{GoslingMode, PermissionManager};
use gosling::conversation::message::{ActionRequiredData, Message, MessageContent};
use gosling::conversation::Conversation;
use gosling::permission::{
    permission_confirmation::PrincipalType, Permission, PermissionConfirmation,
};
use gosling::providers::base::{
    stream_from_single_message, MessageStream, Provider, ProviderCapabilities, ProviderUsage, Usage,
};
use gosling::session::handoff::SessionHandoffBuilder;
use gosling::session::{SessionManager, SessionType};
use gosling_providers::errors::ProviderError;
use gosling_providers::model::ModelConfig;
use gosling_sdk_types::session_handoff::{
    HandoffDeliveryStrategyDto, HandoffEvidenceItemDto, SessionHandoffSnapshotV1Dto,
    SessionHandoffStatusDto, SessionHandoffTriggerDto,
};
use rmcp::model::{CallToolRequestParams, CallToolResult, Tool};
use rmcp::object;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const OBJECTIVE: &str =
    "Audit refresh callers, repair the duplicate, then audit the patch. Preserve public APIs.";
const HINT: &str = "Hint for the refresh module";
const RESUME: &str = "Continue checkpoint-journey after reopening.";
const PRESSURE: &str = "Waiting for more evidence.";
const CUT_OFF: &str = "Interrupted reply fragment";
const DIAGNOSTIC: &str = "CHECK-927: src/lib.rs:4 missing fixture";
const ORIGINAL: &str = "fn first() { refresh::<u8>(); }\nfn duplicate() { refresh::<u8>(); }\n";
const UPDATED: &str = "fn revised() { refresh::<u8>(); }\nfn duplicate() { refresh::<u8>(); }\n";
const FIXED: &str = "fn revised() { refresh::<u8>(); }\n";
const SOURCE: &str = "src/lib.rs";

struct Script {
    name: &'static str,
    replies: Mutex<VecDeque<Message>>,
    calls: Mutex<Vec<Vec<Message>>>,
}

impl Script {
    fn new(name: &'static str, replies: Vec<Message>) -> Arc<Self> {
        Arc::new(Self {
            name,
            replies: Mutex::new(replies.into()),
            calls: Mutex::default(),
        })
    }
}

#[async_trait]
impl Provider for Script {
    fn get_name(&self) -> &str {
        self.name
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::from_legacy_context_ownership(self.name == "mock-native")
    }

    fn executes_tools_outside_gosling(&self) -> bool {
        self.manages_own_context()
    }

    async fn stream(
        &self,
        model: &ModelConfig,
        system_prompt: &str,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        if self.manages_own_context() {
            assert!(tools.is_empty(), "native provider was offered hosted tools");
        }
        let response = if system_prompt.contains("llm context limit was reached") {
            // A lossy model summary must not be the only source of diagnostics.
            Message::assistant().with_text("Mock summary omitted the evidence.")
        } else {
            self.calls.lock().unwrap().push(messages.to_vec());
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected model call")
        };
        let text = response.as_concat_text();
        if text == CUT_OFF {
            let chunk = futures::stream::once(async { Ok((Some(response), None)) });
            return Ok(Box::pin(chunk.chain(futures::stream::pending())));
        }
        let tokens = if text == PRESSURE { 110_000 } else { 100 };
        Ok(stream_from_single_message(
            response,
            ProviderUsage::new(
                model.model_name.clone(),
                Usage::new(Some(tokens - 10), Some(10), Some(tokens)),
            ),
        ))
    }
}

fn model() -> ModelConfig {
    ModelConfig::new("fixture-model").with_context_limit(Some(128_000))
}

fn revision(source: &str) -> String {
    Sha256::digest(source)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

async fn agent(
    root: &Path,
    sessions: &Arc<SessionManager>,
    id: &str,
    provider: Arc<Script>,
) -> Result<Agent> {
    let agent = Agent::with_config(AgentConfig::new(
        sessions.clone(),
        Arc::new(PermissionManager::new(root.join("config"))),
        GoslingMode::Approve,
        true,
        GoslingPlatform::GoslingCli,
    ));
    agent.update_provider(provider, model(), id).await?;
    for name in ["developer", "session_history"] {
        agent
            .add_extension(
                ExtensionConfig::Platform {
                    name: name.to_string(),
                    description: name.to_string(),
                    display_name: None,
                    bundled: Some(true),
                    available_tools: vec![],
                },
                id,
            )
            .await?;
    }
    Ok(agent)
}

async fn prompt(agent: &Agent, id: &str, text: &str) -> Result<Vec<String>> {
    let config = SessionConfig {
        id: id.to_string(),
        max_turns: Some(10),
        compacted_context: false,
        tail_limit: None,
    };
    let mut confirmations = Vec::new();
    let mut stream = agent
        .reply(Message::user().with_text(text), config, None)
        .await?;
    while let Some(event) = stream.next().await {
        if let AgentEvent::Message(message) = event? {
            assert_eq!(message.metadata.terminal_error, None);
            if message.as_concat_text() == CUT_OFF {
                break;
            }
            for part in &message.content {
                if let MessageContent::ActionRequired(action) = part {
                    if let ActionRequiredData::ToolConfirmation { id, .. } = &action.data {
                        confirmations.push(id.clone());
                        agent
                            .handle_confirmation(
                                id.clone(),
                                PermissionConfirmation {
                                    principal_type: PrincipalType::Tool,
                                    permission: Permission::AllowOnce,
                                },
                            )
                            .await;
                    }
                }
            }
        }
    }
    Ok(confirmations)
}

fn analyze() -> CallToolRequestParams {
    CallToolRequestParams::new("analyze").with_arguments(object!({
        "operation": "trace_callers", "path": SOURCE, "query": "refresh", "max_results": 1
    }))
}

fn answer<'a>(history: &'a Conversation, request_id: &str) -> (&'a str, &'a CallToolResult) {
    history
        .messages()
        .iter()
        .find_map(|msg| {
            let response = msg
                .content
                .iter()
                .filter_map(MessageContent::as_tool_response)
                .find(|response| response.id == request_id)?;
            Some((
                msg.id.as_deref().unwrap(),
                response.tool_result.as_ref().unwrap(),
            ))
        })
        .unwrap_or_else(|| panic!("missing response to {request_id}"))
}

fn payload(result: &CallToolResult) -> Value {
    assert_eq!(result.is_error, Some(false), "{result:?}");
    serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap()
}

fn cited<'a>(items: &'a [HandoffEvidenceItemDto], id: &str) -> Option<&'a str> {
    items
        .iter()
        .find(|item| item.source_message_id.as_deref() == Some(id))
        .map(|item| item.content.as_str())
}

async fn snapshot(
    store: &SessionManager,
    id: &str,
    provider: &Script,
) -> Result<SessionHandoffSnapshotV1Dto> {
    SessionHandoffBuilder::new(store)
        .build(
            id,
            provider.get_name(),
            &model().model_name,
            model().context_limit(),
            provider.capabilities(),
            SessionHandoffTriggerDto::SessionResume,
        )
        .await
}

fn check_delivery(provider: &Script, result_id: &str) {
    let calls = provider.calls.lock().unwrap();
    let input = &calls[0];
    let text = input
        .iter()
        .map(Message::as_concat_text)
        .collect::<String>();
    assert_eq!(text.matches(RESUME).count(), 1);
    assert_eq!(text.matches("# Gosling session checkpoint").count(), 1);
    assert!(text.contains(OBJECTIVE), "{text}");
    assert!(text.contains(result_id));
    assert!(text.contains(DIAGNOSTIC));
    assert!(!text.contains("dummy-password-value"));
    assert!(!text.contains(CUT_OFF));
    assert!(!input.iter().flat_map(|m| &m.content).any(|c| matches!(
        c,
        MessageContent::ToolRequest(_)
            | MessageContent::ToolResponse(_)
            | MessageContent::ActionRequired(_)
    )));
    assert_eq!(
        text.contains("PACKET-MEMORY"),
        !provider.manages_own_context()
    );
}

#[tokio::test]
async fn interrupted_coding_session_recovers_real_operations() -> Result<()> {
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("project");
    let data = root.path().join("data");
    let memory = root.path().join("memories.jsonl");
    let _env = env_lock::lock_env([
        ("HOME", root.path().to_str()),
        ("GOSLING_PATH_ROOT", root.path().to_str()),
        ("GOSLING_DISABLE_KEYRING", Some("1")),
        ("GOSLING_CONTEXT_MANAGER", Some("on")),
        ("GOSLING_SUMMARIZER", Some("off")),
        ("GOSLING_MEMORY_FILE", memory.to_str()),
        ("GOSLING_AUTO_COMPACT_THRESHOLD", Some("0.8")),
        (
            "GOSLING_SHELL",
            Some(if cfg!(windows) { "cmd" } else { "/bin/sh" }),
        ),
    ]);
    fs::create_dir_all(workspace.join("src"))?;
    fs::write(workspace.join("src/.goslinghints"), HINT)?;
    fs::write(
        workspace.join("diagnostic.txt"),
        format!(
            "{DIAGNOSTIC}\npassword=dummy-password-value\nAFTER-REDACTION\n{}",
            "noise ".repeat(5000)
        ),
    )?;
    tokio::time::timeout(
        Duration::from_secs(45),
        exercise_recovery(root.path(), &workspace, &data, &memory),
    )
    .await?
}

async fn exercise_recovery(
    root: &Path,
    workspace: &Path,
    data: &Path,
    memory: &Path,
) -> Result<()> {
    let store = Arc::new(SessionManager::new(data.to_path_buf()));
    let id = store
        .create_session(
            workspace.to_path_buf(),
            "coding recovery".into(),
            SessionType::Hidden,
            GoslingMode::Approve,
        )
        .await?
        .id;
    let diagnostic = if cfg!(windows) {
        "type diagnostic.txt & exit /b 7"
    } else {
        "cat diagnostic.txt; exit 7"
    };
    let source = Script::new(
        "mock-initial",
        vec![
            Message::assistant().with_tool_request("missing", Ok(analyze())),
            Message::assistant().with_tool_request(
                "restore",
                Ok(CallToolRequestParams::new("write")
                    .with_arguments(object!({"path": SOURCE, "content": ORIGINAL}))),
            ),
            Message::assistant().with_text("The source is now available."),
            Message::assistant()
                .with_tool_request("limited", Ok(analyze()))
                .with_tool_request(
                    "check",
                    Ok(CallToolRequestParams::new("shell")
                        .with_arguments(object!({"command": diagnostic}))),
                )
                .with_tool_request(
                    "once",
                    Ok(CallToolRequestParams::new("shell")
                        .with_arguments(object!({"command": "echo mark >> run.log"}))),
                ),
            Message::assistant().with_text(PRESSURE),
            Message::assistant().with_text(CUT_OFF),
        ],
    );
    let first = agent(root, &store, &id, source.clone()).await?;
    prompt(&first, &id, OBJECTIVE).await?;
    // The repetition inspector blocks automatic retries of failed calls in the same turn.
    let approved = prompt(&first, &id, "Retry the same lookup now.").await?;
    assert_eq!(
        approved.iter().filter(|id| *id == "once").count(),
        1,
        "{approved:?}"
    );
    let history = store.get_session(&id, true).await?.conversation.unwrap();
    let objective_id = history
        .messages()
        .iter()
        .find(|msg| msg.as_concat_text() == OBJECTIVE)
        .and_then(|msg| msg.id.as_deref())
        .unwrap();
    let (missing_id, missing) = answer(&history, "missing");
    assert_eq!(missing.is_error, Some(true));
    assert!(missing.content[0]
        .as_text()
        .unwrap()
        .text
        .contains("metadata"));
    let (limited_id, limited) = answer(&history, "limited");
    let (check_id, failed) = answer(&history, "check");
    assert_eq!(failed.structured_content.as_ref().unwrap()["exit_code"], 7);
    let report = payload(limited);
    assert_eq!(report["partial"], true);
    assert_eq!(report["limits"][0], "results");
    let anchor = &report["anchors"][0];
    assert_eq!(anchor["path"], SOURCE);
    assert_eq!(anchor["enclosing_symbol"], "first");
    let hash = anchor["content_sha256"].as_str().unwrap();
    assert_eq!(hash, revision(ORIGINAL));
    let evidence = limited.structured_content.as_ref().unwrap();
    assert_eq!(evidence["partial"], true);
    assert_eq!(evidence["limits"], report["limits"]);
    assert_eq!(evidence["sources"][0]["content_sha256"], hash);
    {
        let calls = source.calls.lock().unwrap();
        let before = calls.last().unwrap();
        // Hints for a newly touched folder arrive with the tool result that touched it.
        assert!(before
            .iter()
            .flat_map(|m| &m.content)
            .filter_map(MessageContent::as_tool_response)
            .filter_map(|response| response.tool_result.as_ref().ok())
            .flat_map(|result| &result.content)
            .any(|item| item.as_text().is_some_and(|text| text.text.contains(HINT))));
        for id in ["missing", "limited", "check", "once"] {
            assert!(before
                .iter()
                .flat_map(|m| &m.content)
                .filter_map(MessageContent::as_tool_response)
                .any(|r| r.id == id));
        }
    }

    prompt(&first, &id, "Continue investigating.").await?;
    let compacted = store.get_session(&id, true).await?.conversation.unwrap();
    assert!(compacted.messages().last().unwrap().metadata.incomplete);
    let reduced = compacted
        .messages()
        .iter()
        .filter(|m| m.is_agent_visible())
        .map(Message::as_concat_text)
        .collect::<String>();
    for expected in [
        "Mock summary",
        OBJECTIVE,
        DIAGNOSTIC,
        missing_id,
        limited_id,
        "incomplete",
        "results",
        hash,
    ] {
        assert!(
            reduced.contains(expected),
            "missing {expected} in {reduced}"
        );
    }
    assert!(!reduced.contains("dummy-password-value"));
    first.shutdown().await;
    drop(first);
    store.shutdown().await;
    drop(store);

    let store = Arc::new(SessionManager::new(data.to_path_buf()));
    assert!(store.close_interrupted_turn(&id).await?);
    assert_eq!(store.get_session(&id, false).await?.working_dir, workspace);
    fs::write(
        memory,
        r#"{"content":"checkpoint-journey PACKET-MEMORY","source":"fixture"}"#,
    )?;
    let native = Script::new(
        "mock-native",
        vec![Message::assistant().with_text("Acknowledged.")],
    );
    let bootstrap = snapshot(&store, &id, &native).await?;
    assert_eq!(
        bootstrap.delivery_strategy,
        HandoffDeliveryStrategyDto::Bootstrap
    );
    assert!(bootstrap.pending_approvals.is_empty());
    let (fork, _) = store
        .create_handoff_session(&id, "native".into(), native.name.into(), model(), bootstrap)
        .await?;
    let external = agent(root, &store, &fork.id, native.clone()).await?;
    assert!(prompt(&external, &fork.id, RESUME).await?.is_empty());
    check_delivery(&native, limited_id);
    external.shutdown().await;

    let mut stale = analyze();
    stale
        .arguments
        .as_mut()
        .unwrap()
        .insert("expected_content_sha256".into(), hash.into());
    let read =
        |args| Ok(CallToolRequestParams::new("session_read_tool_output").with_arguments(args));
    let page_text = "[REDACTED]\nAFTER-REDACTION";
    let recovery = Message::assistant()
        .with_tool_request("recover", read(object!({"message_id": limited_id})))
        .with_tool_request(
            "excerpt",
            read(object!({"message_id": limited_id, "max_chars": 10})),
        )
        .with_tool_request(
            "page",
            read(object!({
                "message_id": check_id,
                "offset": DIAGNOSTIC.len() + 1,
                "max_chars": page_text.len()
            })),
        );
    let target = Script::new(
        "mock-reopened",
        vec![
            recovery,
            Message::assistant().with_text("Check the old revision."),
            Message::assistant().with_tool_request("stale", Ok(stale)),
            Message::assistant().with_tool_request(
                "recheck",
                Ok(CallToolRequestParams::new("analyze").with_arguments(
                    object!({"operation":"trace_callers","path":SOURCE,"query":"refresh"}),
                )),
            ),
            Message::assistant().with_text("New revision observed."),
            Message::assistant().with_tool_request(
                "repair",
                Ok(CallToolRequestParams::new("edit")
                    .with_arguments(object!({"path":SOURCE, "before":UPDATED, "after":FIXED}))),
            ),
            Message::assistant().with_text("Repair applied. Review still pending."),
            Message::assistant().with_tool_request("review", Ok(analyze())),
            Message::assistant().with_text("One caller remains."),
        ],
    );
    let handoff = snapshot(&store, &id, &target).await?;
    assert!(cited(&handoff.next_actions, objective_id)
        .unwrap()
        .contains(OBJECTIVE));
    assert!(cited(&handoff.current_errors, missing_id)
        .unwrap()
        .contains("metadata"));
    let limitation = cited(&handoff.current_errors, limited_id).unwrap();
    for expected in ["incomplete", "results", SOURCE, hash] {
        assert!(limitation.contains(expected), "{limitation}");
    }
    assert!(cited(&handoff.completed_work, limited_id).is_none());
    assert!(cited(&handoff.current_errors, check_id)
        .unwrap()
        .contains(DIAGNOSTIC));
    assert!(handoff.pending_approvals.is_empty());
    let prepared = store.prepare_handoff_snapshot(handoff, None).await?;
    store
        .update_handoff_status(
            &prepared.snapshot_id,
            SessionHandoffStatusDto::Activating,
            None,
        )
        .await?;
    store
        .commit_provider_transition(
            &prepared.snapshot_id,
            target.name,
            model(),
            GoslingMode::Approve,
        )
        .await?;
    let resumed = agent(root, &store, &id, target.clone()).await?;
    prompt(&resumed, &id, RESUME).await?;
    check_delivery(&target, limited_id);
    let recovered = store.get_session(&id, true).await?.conversation.unwrap();
    let page = payload(answer(&recovered, "page").1);
    assert_eq!(page["text"], page_text);
    assert_eq!(page["has_more"], true);
    let excerpt = payload(answer(&recovered, "excerpt").1);
    assert_eq!(excerpt["text"].as_str().unwrap().len(), 10);
    let observation = excerpt["observation"].as_str().unwrap();
    for expected in ["incomplete", "results", SOURCE, hash] {
        assert!(observation.contains(expected), "{observation}");
    }
    let recovered_report = payload(answer(&recovered, "recover").1);
    assert_eq!(
        serde_json::from_str::<Value>(recovered_report["text"].as_str().unwrap())?,
        report
    );

    fs::write(workspace.join(SOURCE), UPDATED)?;
    prompt(&resumed, &id, "Verify the revision before editing.").await?;
    let changed = store.get_session(&id, true).await?.conversation.unwrap();
    let stale = answer(&changed, "stale").1;
    assert_eq!(stale.is_error, Some(true));
    assert!(stale.content[0].as_text().unwrap().text.contains("changed"));
    let recheck = payload(answer(&changed, "recheck").1);
    assert_eq!(recheck["anchors"][0]["content_sha256"], revision(UPDATED));
    let before_fix = snapshot(&store, &id, &target).await?;
    assert!(cited(&before_fix.current_errors, missing_id).is_some());
    let superseded = cited(&before_fix.current_errors, limited_id).unwrap();
    assert!(superseded.contains("superseded revision"), "{superseded}");

    let approvals = prompt(&resumed, &id, "Finish the repair and second audit.").await?;
    assert_eq!(
        approvals.iter().filter(|id| *id == "repair").count(),
        1,
        "{approvals:?}"
    );
    let after_edit = snapshot(&store, &id, &target).await?;
    let earlier_read_id = answer(&changed, "recheck").0;
    assert!(cited(&before_fix.completed_work, earlier_read_id).is_some());
    assert!(cited(&after_edit.completed_work, earlier_read_id).is_none());
    assert!(cited(&after_edit.attempted_mitigations, earlier_read_id)
        .unwrap()
        .contains("superseded revision"));
    assert!(cited(&after_edit.current_errors, missing_id).is_some());
    prompt(&resumed, &id, "Complete the outstanding review.").await?;
    let final_history = store.get_session(&id, true).await?.conversation.unwrap();
    let (review_id, review) = answer(&final_history, "review");
    let current = payload(review);
    assert_eq!(current["partial"], false);
    assert_eq!(current["anchors"][0]["enclosing_symbol"], "revised");
    assert_eq!(current["anchors"][0]["content_sha256"], revision(FIXED));
    assert_eq!(fs::read_to_string(workspace.join(SOURCE))?, FIXED);
    assert_eq!(
        fs::read_to_string(workspace.join("run.log"))?.trim(),
        "mark"
    );
    let done = snapshot(&store, &id, &target).await?;
    assert!(cited(&done.current_errors, check_id).is_some());
    assert!(cited(&done.completed_work, review_id).is_some());
    for original in [missing_id, limited_id] {
        assert!(cited(&done.current_errors, original).is_none());
        assert!(cited(&done.attempted_mitigations, original).is_some());
    }
    resumed.shutdown().await;
    store.shutdown().await;
    Ok(())
}
