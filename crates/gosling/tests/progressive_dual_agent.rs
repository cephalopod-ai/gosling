//! The entry point is the same leased Agent::reply used by CLI and ACP. The
//! provider gates completion on observed events instead of relying on sleeps.
use anyhow::Result;
use async_trait::async_trait;
use futures::StreamExt;
use gosling::agents::{Agent, AgentConfig, AgentEvent, GoslingPlatform, SessionConfig};
use gosling::config::{Config, ConfigResolutionScope, GoslingMode, PermissionManager};
use gosling::conversation::message::Message;
use gosling::conversation::progressive::{Category, Segment, Status, Worker};
use gosling::providers::base::{MessageStream, Provider};
use gosling::session::{SessionManager, SessionType};
use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
use gosling_providers::errors::ProviderError;
use gosling_providers::model::ModelConfig;
use rmcp::model::Tool;
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Together,
    DeepFirst,
    QuickFails,
    QuickTool,
    DeepFails,
    ReviewFails,
    Equivalent,
    CancelBoth,
    CancelDeep,
    CancelReview,
    QuickTimeout,
    DeepTimeout,
    Disabled,
    Local,
    NoReview,
    NoPrice,
    Automatic,
    Bounded,
    OversizedQuick,
    OversizedDeep,
    Hidden,
    DeepTerminal,
    QuickCutoff,
    ReviewCutoff,
    SmallModel,
    ScopedFailover,
    WebsiteFailover,
    Credits,
    NormalFailover,
}

#[derive(Default)]
struct Backup(std::sync::atomic::AtomicUsize);

#[async_trait]
impl Provider for Backup {
    fn get_name(&self) -> &str {
        "backup"
    }

    async fn stream(
        &self,
        _: &ModelConfig,
        _: &str,
        _: &[Message],
        _: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Box::pin(futures::stream::once(async {
            Ok((Some(Message::assistant().with_text("Detailed claim")), None))
        })))
    }
}

struct Script {
    case: Case,
    calls: Mutex<Vec<(String, Vec<String>)>>,
    deep_started: Notify,
    quick_started: Notify,
    release: Arc<Notify>,
    cancel: CancellationToken,
    active: Arc<()>,
}

#[async_trait]
impl Provider for Script {
    fn get_name(&self) -> &str {
        if self.case == Case::Local {
            "ollama"
        } else {
            "synthetic"
        }
    }

    async fn stream(
        &self,
        model: &ModelConfig,
        _: &str,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        let case = self.case;
        let name = if case == Case::SmallModel && model.model_name == "ordinary" {
            "thorough".to_owned()
        } else {
            model.model_name.clone()
        };
        let input: Vec<_> = messages.iter().map(Message::as_concat_text).collect();
        self.calls
            .lock()
            .unwrap()
            .push((name.clone(), input.clone()));
        let active = self.active.clone();
        let release = self.release.clone();
        if name == "fast" {
            assert!(tools.is_empty());
            assert_eq!(model.max_tokens, Some(128));
            self.quick_started.notify_one();
            self.deep_started.notified().await;
            if case == Case::QuickFails {
                return Err(ProviderError::RateLimitExceeded {
                    details: "synthetic-private-marker".into(),
                    retry_delay: None,
                });
            }
            if case == Case::CancelBoth {
                self.cancel.cancel();
            }
        } else if name == "thorough" {
            assert_eq!(
                model.max_tokens,
                Some(if case == Case::SmallModel { 6 } else { 512 })
            );
            self.deep_started.notify_one();
            self.quick_started.notified().await;
            if matches!(
                case,
                Case::ScopedFailover | Case::WebsiteFailover | Case::NormalFailover
            ) {
                return Err(ProviderError::RateLimitExceeded {
                    details: "test quota".into(),
                    retry_delay: None,
                });
            }
        } else if name == "review" {
            assert!(tools.is_empty());
            assert!(input[0].contains("Preliminary claim") && input[0].contains("Detailed claim"));
            if case == Case::CancelReview {
                self.cancel.cancel();
                return std::future::pending().await;
            }
        }
        Ok(Box::pin(async_stream::try_stream! {
            let _active = active;
            let text = match name.as_str() {
                "fast" => {
                    if case == Case::OversizedQuick {
                        yield (Some(Message::assistant().with_text("extra ".repeat(256))), None);
                        return;
                    }
                    if case == Case::QuickTool {
                        yield (Some(Message::assistant().with_tool_request("side", Ok(rmcp::model::CallToolRequestParams::new("developer__shell")))), None);
                        return;
                    }
                    yield (Some(Message::assistant().with_text("Preliminary ")), None);
                    if matches!(case, Case::DeepFirst | Case::QuickTimeout | Case::CancelBoth) {
                        std::future::pending::<()>().await;
                    }
                    "claim"
                }
                "thorough" => {
                    yield (Some(Message::assistant().with_thinking("private reasoning", "")), None);
                    if case == Case::Hidden {
                        use rmcp::model::{AnnotateAble, RawTextContent, Role};
                        use gosling::conversation::message::MessageContent;
                        let private = RawTextContent { text: "assistant-only".into(), meta: None }
                            .no_annotation().with_audience(vec![Role::Assistant]);
                        yield (Some(Message::assistant().with_text("hidden-row").agent_only()), None);
                        yield (Some(Message::assistant().with_content(MessageContent::Text(private))), None);
                    }
                    if case == Case::Together {
                        yield (Some(Message::assistant().with_text("<thi")), None);
                        yield (Some(Message::assistant().with_text("nk>hidden details</think>")), None);
                    }
                    let equivalent = case == Case::Equivalent;
                    yield (Some(Message::assistant().with_text(if equivalent { "Preliminary " } else { "Detailed " })), None);
                    if case != Case::DeepFirst { release.notified().await; }
                    if case == Case::SmallModel {
                        yield (Some(Message::assistant().with_text("excess ".repeat(12))), None);
                        return;
                    }
                    if case == Case::DeepTerminal {
                        yield (Some(Message::assistant().with_text("claim").with_terminal_error("interrupted")), None);
                        return;
                    }
                    if case == Case::OversizedDeep {
                        yield (Some(Message::assistant().with_text("excess ".repeat(600))), None);
                        return;
                    }
                    if case == Case::Credits {
                        Err(ProviderError::CreditsExhausted { details:"test quota".into(), top_up_url: None })?;
                    }
                    if case == Case::DeepFails {
                        Err(ProviderError::Authentication("synthetic failure".into()))?;
                    }
                    "claim"
                }
                "review" if case == Case::ReviewFails => "invalid JSON",
                "review" => r#"{"category":"qualified","differences":[{"category":"qualified","original":"Preliminary claim","revised":"Detailed claim","difference":"A missing condition","evidence":"Check the condition first."}]}"#,
                "ordinary" => "Single answer",
                _ => panic!("unexpected route"),
            };
            let cutoff = matches!((case,name.as_str()), (Case::QuickCutoff,"fast") | (Case::ReviewCutoff,"review"));
            let usage = ProviderUsage::new(name, Usage::new(Some(11), Some(3), Some(14)));
            yield (Some(Message::assistant().with_text(text)), Some(usage));
            if cutoff {
                yield (Some(Message::assistant().with_output_token_limit()), None);
            }
        }))
    }
}

struct Outcome {
    messages: Vec<Message>,
    stored: Vec<Message>,
    calls: Vec<(String, Vec<String>)>,
    total: Option<i32>,
    current: Option<i32>,
}

impl Outcome {
    fn statuses(&self) -> Vec<Status> {
        self.messages
            .iter()
            .filter_map(|m| m.metadata.progressive.as_ref().map(|p| p.status))
            .collect()
    }
    fn text(&self) -> String {
        self.messages.iter().map(Message::as_concat_text).collect()
    }
}

async fn run(case: Case) -> Result<Outcome> {
    static TEST_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _slot = TEST_SLOTS.acquire().await?;
    let root = tempfile::tempdir()?;
    let manager = Arc::new(SessionManager::new(root.path().join("data")));
    let backup = Arc::new(Backup::default());
    let mut agent_config = AgentConfig::new(
        manager.clone(),
        Arc::new(PermissionManager::new(root.path().join("config"))),
        GoslingMode::Approve,
        true,
        GoslingPlatform::GoslingDesktop,
    );
    if matches!(
        case,
        Case::ScopedFailover | Case::WebsiteFailover | Case::NormalFailover
    ) {
        agent_config =
            agent_config.with_provider_failover(gosling::agents::ProviderFailoverConfig::new(
                backup.clone(),
                ModelConfig::new("fallback"),
            ));
    }
    let agent = Agent::with_config(agent_config);
    let session = manager
        .create_session(
            root.path().into(),
            "synthetic".into(),
            SessionType::Acp,
            GoslingMode::Approve,
        )
        .await?;
    manager
        .update(&session.id)
        .restrict_tools_to_working_dirs(true)
        .apply()
        .await?;
    if case == Case::Bounded {
        let mut data = session.extension_data.clone();
        data.extension_states.insert(
            gosling::session::client_tool_policy::KEY.into(),
            json!({"allowedExtensions":["trilium"]}),
        );
        manager
            .update(&session.id)
            .extension_data(data)
            .apply()
            .await?;
    }
    let script = Arc::new(Script {
        case,
        calls: Mutex::default(),
        deep_started: Notify::new(),
        quick_started: Notify::new(),
        release: Arc::new(Notify::new()),
        cancel: CancellationToken::new(),
        active: Arc::new(()),
    });
    let model =
        ModelConfig::new("ordinary").with_max_tokens((case == Case::SmallModel).then_some(6));
    agent
        .update_provider(script.clone(), model, &session.id)
        .await?;
    if matches!(case, Case::ScopedFailover | Case::WebsiteFailover) {
        let mut data = session.extension_data.clone();
        data.extension_states.insert(
            gosling::authentication::SESSION_AUTHENTICATION_KEY.into(),
            if case == Case::WebsiteFailover {
                json!({"websiteLoginIds":["synthetic"]})
            } else {
                json!({"extensions":{"synthetic":{"disconnected":true}}})
            },
        );
        manager
            .update(&session.id)
            .extension_data(data)
            .apply()
            .await?;
    }
    let options = json!({
        "quick_model":"fast","deep_model":(case != Case::SmallModel).then_some("thorough"),"reconciliation_model":"review",
        "quick_tokens":128, "deep_tokens":512, "quick_seconds":1,
        "deep_seconds":if case == Case::DeepTimeout { 1 } else { 8 },
        "automatic":case == Case::Automatic, "reconcile":!matches!(case,Case::NoReview | Case::ScopedFailover | Case::WebsiteFailover | Case::NormalFailover | Case::SmallModel),
        "max_cost_usd":if case == Case::NoPrice { Some(0.01) } else { None },
    });
    let scope = ConfigResolutionScope::unsaved(
        [
            (
                "GOSLING_RESPONSE_MODE".into(),
                json!(if case == Case::Disabled {
                    "single"
                } else {
                    "progressive_dual_agent"
                }),
            ),
            ("GOSLING_PROGRESSIVE_DUAL_AGENT".into(), options),
        ]
        .into(),
        Default::default(),
    );
    let config = SessionConfig {
        id: session.id.clone(),
        max_turns: Some(2),
        compacted_context: false,
        tail_limit: None,
    };
    let messages = tokio::time::timeout(
        Duration::from_secs(12),
        Config::with_resolution_scope(scope, async {
            let mut stream = agent
                .reply(
                    Message::user()
                        .with_text("Explain this")
                        .with_id("client_original"),
                    config,
                    Some(script.cancel.clone()),
                )
                .await?;
            let mut messages = vec![];
            while let Some(event) = stream.next().await {
                if let AgentEvent::Message(m) = event? {
                    if let Some(p) = &m.metadata.progressive {
                        assert_eq!(p.parent_turn_id, "client_original");
                        if matches!(p.status, Status::QuickComplete | Status::QuickFailed) {
                            if case == Case::CancelDeep {
                                script.cancel.cancel();
                            }
                            if case != Case::DeepTimeout {
                                script.release.notify_one();
                            }
                        }
                    }
                    messages.push(m);
                }
            }
            Ok::<_, anyhow::Error>(messages)
        }),
    )
    .await??;
    assert_eq!(
        Arc::strong_count(&script.active),
        1,
        "provider stream survived turn"
    );
    let saved = manager.get_session(&session.id, true).await?;
    assert_eq!(saved.gosling_mode, GoslingMode::Approve);
    assert!(saved.restrict_tools_to_working_dirs);
    assert_eq!(saved.working_dir, root.path());
    assert_eq!(saved.model_config.unwrap().model_name, "ordinary");
    assert_eq!(
        backup.0.load(std::sync::atomic::Ordering::SeqCst),
        usize::from(case == Case::NormalFailover),
        "unexpected fallback in {case:?}"
    );
    let calls = script.calls.lock().unwrap().clone();
    Ok(Outcome {
        messages,
        stored: saved.conversation.unwrap().into_iter().collect(),
        calls,
        total: saved.accumulated_usage.total_tokens,
        current: saved.usage.total_tokens,
    })
}

#[tokio::test]
async fn concurrent_streams_preserve_independent_context_usage_and_restoration() -> Result<()> {
    let outcome = run(Case::Together).await?;
    assert_eq!(outcome.calls.len(), 3);
    assert_eq!(outcome.calls[0].1, outcome.calls[1].1);
    assert_eq!(outcome.calls[2].0, "review");
    assert!(!outcome.text().contains("hidden details"));
    let statuses = outcome.statuses();
    assert!(statuses.starts_with(&[Status::Started, Status::QuickRunning, Status::DeepRunning]));
    assert!(statuses.ends_with(&[Status::DeepComplete, Status::Reconciling, Status::Completed]));
    assert_eq!((outcome.total, outcome.current), (Some(42), Some(14)));
    let rows: Vec<_> = outcome
        .stored
        .iter()
        .filter_map(|m| Some((m, m.metadata.progressive.as_ref()?)))
        .collect();
    let quick = rows
        .iter()
        .find(|(_, p)| p.segment == Segment::QuickAnswer)
        .unwrap()
        .0;
    assert_eq!(quick.as_concat_text(), "Preliminary claim");
    let mut replay = gosling::conversation::Conversation::empty();
    for message in &outcome.messages {
        if !message.content.is_empty() {
            replay.push(message.clone());
        }
    }
    assert_eq!(
        replay.first().unwrap().as_concat_text(),
        "Preliminary claim"
    );
    assert_eq!(replay.messages()[1].as_concat_text(), "Detailed claim");
    assert!(!quick.is_agent_visible());
    assert_eq!(
        rows.iter()
            .find(|(_, p)| p.segment == Segment::DetailedAnswer)
            .unwrap()
            .0
            .as_concat_text(),
        "Detailed claim"
    );
    let report = rows.last().unwrap().1.reconciliation.as_ref().unwrap();
    assert_eq!(report.category, Category::Qualified);
    assert!(!rows.last().unwrap().0.is_agent_visible());
    assert!(!outcome
        .messages
        .iter()
        .any(|m| m.content.iter().any(|c| c.as_thinking().is_some())));
    Ok(())
}

#[tokio::test]
async fn deep_first_suppresses_unfinished_quick_and_skips_review() -> Result<()> {
    let outcome = run(Case::DeepFirst).await?;
    assert_eq!(outcome.calls.len(), 2);
    assert!(!outcome.text().contains("Preliminary"));
    let end = outcome
        .messages
        .last()
        .unwrap()
        .metadata
        .progressive
        .as_ref()
        .unwrap();
    assert_eq!(
        (end.status, end.quick),
        (Status::Completed, Worker::Suppressed)
    );
    Ok(())
}

#[tokio::test]
async fn quick_rate_limit_tool_attempt_and_timeout_do_not_block_deep() -> Result<()> {
    for case in [Case::QuickFails, Case::QuickTool, Case::QuickTimeout] {
        let outcome = run(case).await?;
        assert!(outcome.statuses().contains(&Status::QuickFailed));
        assert!(outcome.statuses().contains(&Status::DeepComplete));
        assert!(!outcome.text().contains("synthetic-private-marker"));
        assert!(outcome.stored.iter().all(|m| !m.is_tool_call()));
    }
    Ok(())
}

#[tokio::test]
async fn detailed_failure_or_timeout_preserves_unverified_preliminary() -> Result<()> {
    for case in [Case::DeepFails, Case::DeepTimeout] {
        let outcome = run(case).await?;
        assert!(outcome.text().contains("unverified"));
        assert!(!outcome.statuses().contains(&Status::DeepComplete));
        assert!(outcome
            .stored
            .iter()
            .any(|m| m.as_concat_text() == "Preliminary claim"));
    }
    Ok(())
}

#[tokio::test]
async fn review_failure_keeps_detailed_answer_and_no_false_disagreement() -> Result<()> {
    let outcome = run(Case::ReviewFails).await?;
    assert!(outcome.text().contains("Comparison unavailable"));
    assert!(outcome
        .stored
        .iter()
        .any(|m| m.as_concat_text() == "Detailed claim"));
    assert_eq!(outcome.statuses().last(), Some(&Status::PartialFailure));
    Ok(())
}

#[tokio::test]
async fn cancellation_drops_both_inferences_and_review() -> Result<()> {
    for case in [Case::CancelBoth, Case::CancelDeep, Case::CancelReview] {
        let outcome = run(case).await?;
        assert_eq!(
            outcome.statuses().last(),
            Some(&Status::Cancelled),
            "{case:?}"
        );
        assert!(!outcome.statuses().contains(&Status::Completed));
    }
    Ok(())
}

#[tokio::test]
async fn disabled_local_and_automatic_admission_use_original_route() -> Result<()> {
    for case in [Case::Disabled, Case::Local, Case::Automatic, Case::Bounded] {
        let outcome = run(case).await?;
        assert_eq!(outcome.calls.len(), 1);
        assert_eq!(outcome.text(), "Single answer");
        assert!(outcome.statuses().is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn identical_or_disabled_comparison_needs_no_third_call() -> Result<()> {
    for case in [Case::Equivalent, Case::NoReview] {
        let outcome = run(case).await?;
        assert_eq!(outcome.calls.len(), 2);
        assert_eq!(
            outcome.text().contains("Consistent"),
            case == Case::Equivalent
        );
        assert_eq!(outcome.statuses().last(), Some(&Status::Completed));
    }
    Ok(())
}

#[tokio::test]
async fn cost_cap_denies_unpriced_requests_before_inference() -> Result<()> {
    let outcome = run(Case::NoPrice).await?;
    assert!(outcome.calls.is_empty());
    assert!(outcome.statuses().contains(&Status::PartialFailure));
    Ok(())
}

#[tokio::test]
async fn provider_ignoring_output_limits_cannot_publish_overlong_answers() -> Result<()> {
    let quick = run(Case::OversizedQuick).await?;
    assert!(!quick.text().contains("extra "));
    assert!(quick.statuses().contains(&Status::QuickFailed));
    assert!(quick.statuses().contains(&Status::DeepComplete));
    let deep = run(Case::OversizedDeep).await?;
    assert!(!deep.text().contains("excess "));
    assert!(deep.statuses().contains(&Status::PartialFailure));
    assert!(deep.text().contains("unverified"));
    assert_eq!(deep.calls.len(), 2);
    Ok(())
}

#[tokio::test]
async fn progressive_hidden_content_stays_out_of_review_and_user_replay() -> Result<()> {
    let result = run(Case::Hidden).await?;
    assert_eq!(result.calls.len(), 3);
    for hidden in ["hidden-row", "assistant-only"] {
        assert!(!result.text().contains(hidden));
        assert!(!result.calls[2].1[0].contains(hidden));
        assert!(!result
            .stored
            .iter()
            .filter(|m| m.is_user_visible())
            .any(|m| m.as_concat_text().contains(hidden)));
    }
    assert!(result
        .stored
        .iter()
        .any(|m| m.is_user_visible() && m.as_concat_text() == "Detailed claim"));
    Ok(())
}

#[tokio::test]
async fn progressive_scoped_failover_respects_parent_authentication() -> Result<()> {
    assert!(run(Case::NormalFailover)
        .await?
        .statuses()
        .contains(&Status::DeepComplete));
    for case in [Case::ScopedFailover, Case::WebsiteFailover] {
        assert!(run(case).await?.statuses().contains(&Status::DeepFailed));
    }
    Ok(())
}

#[tokio::test]
async fn progressive_deep_terminal_prevents_review_and_ends_delivery() -> Result<()> {
    for case in [
        Case::DeepTerminal,
        Case::DeepFails,
        Case::OversizedDeep,
        Case::Credits,
    ] {
        let result = run(case).await?;
        assert!(result.text().contains("unverified"), "{case:?}");
        assert_eq!(result.calls.len(), 2);
        assert_eq!(
            result
                .messages
                .last()
                .unwrap()
                .metadata
                .progressive
                .as_ref()
                .unwrap()
                .status,
            Status::PartialFailure
        );
        let last = result.messages.last().unwrap();
        assert!(last.metadata.terminal_error.is_some());
        assert!(result.messages[..result.messages.len() - 1]
            .iter()
            .all(|m| m.metadata.terminal_error.is_none()));
        if case == Case::Credits {
            use gosling::conversation::message::{MessageContent, SystemNotificationType};
            assert!(last.content.iter().any(|part| matches!(part,
                MessageContent::SystemNotification(note) if note.notification_type == SystemNotificationType::CreditsExhausted)));
        }
    }
    Ok(())
}

#[tokio::test]
async fn progressive_auxiliary_cutoff_is_never_accepted_as_complete() -> Result<()> {
    let quick = run(Case::QuickCutoff).await?;
    assert!(quick.statuses().contains(&Status::QuickFailed));
    assert_eq!(quick.calls.len(), 2);
    assert!(!quick.text().contains("Preliminary claim"));
    let review = run(Case::ReviewCutoff).await?;
    assert!(review.text().contains("Comparison unavailable"));
    assert_eq!(review.statuses().last(), Some(&Status::PartialFailure));
    Ok(())
}

#[tokio::test]
async fn progressive_model_allowance_caps_each_deep_call() -> Result<()> {
    let result = run(Case::SmallModel).await?;
    assert!(!result.text().contains("excess"));
    assert!(result.statuses().contains(&Status::DeepFailed));
    Ok(())
}
