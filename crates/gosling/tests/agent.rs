use std::sync::Arc;

use anyhow::Result;
use futures::StreamExt;
use gosling::agents::{Agent, AgentEvent, GoslingPlatform};
use gosling::config::extensions::{set_extension, ExtensionEntry};

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(test)]
    mod max_turns_tests {
        use super::*;
        use async_trait::async_trait;
        use gosling::agents::SessionConfig;
        use gosling::config::GoslingMode;
        use gosling::conversation::message::{Message, MessageContent};
        use gosling::providers::base::{
            stream_from_single_message, MessageStream, Provider, ProviderDef, ProviderMetadata,
        };
        use gosling::session::session_manager::SessionType;
        use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
        use gosling_providers::errors::ProviderError;
        use gosling_providers::model::ModelConfig;
        use rmcp::model::{CallToolRequestParams, Tool};
        use rmcp::object;
        use std::path::PathBuf;

        struct MockToolProvider {}

        impl MockToolProvider {
            fn new() -> Self {
                Self {}
            }
        }

        impl gosling::providers::base::ProviderDescriptor for MockToolProvider {
            fn metadata() -> ProviderMetadata {
                ProviderMetadata {
                    name: "mock".to_string(),
                    display_name: "Mock Provider".to_string(),
                    description: "Mock provider for testing".to_string(),
                    default_model: "mock-model".to_string(),
                    known_models: vec![],
                    model_doc_link: "".to_string(),
                    config_keys: vec![],
                    setup_steps: vec![],
                    model_selection_hint: None,
                    fast_model: None,
                }
            }
        }

        impl ProviderDef for MockToolProvider {
            type Provider = Self;

            fn from_env(
                _extensions: Vec<gosling::config::ExtensionConfig>,
                _tls_config: Option<gosling::providers::api_client::TlsConfig>,
            ) -> futures::future::BoxFuture<'static, anyhow::Result<Self>> {
                Box::pin(async { Ok(Self::new()) })
            }
        }

        #[async_trait]
        impl Provider for MockToolProvider {
            async fn stream(
                &self,
                _model_config: &ModelConfig,
                _system_prompt: &str,
                _messages: &[Message],
                _tools: &[Tool],
            ) -> Result<MessageStream, ProviderError> {
                let tool_call = CallToolRequestParams::new("test_tool")
                    .with_arguments(object!({"param": "value"}));
                let message = Message::assistant().with_tool_request("call_123", Ok(tool_call));

                let usage = ProviderUsage::new(
                    "mock-model".to_string(),
                    Usage::new(Some(10), Some(5), Some(15)),
                );

                Ok(stream_from_single_message(message, usage))
            }

            fn get_name(&self) -> &str {
                "mock-test"
            }
        }

        #[tokio::test]
        async fn test_max_turns_limit() -> Result<()> {
            let agent = Agent::new();
            let provider = Arc::new(MockToolProvider::new());
            let user_message = Message::user().with_text("Hello");

            let session = agent
                .config
                .session_manager
                .create_session(
                    PathBuf::default(),
                    "max-turn-test".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;

            agent
                .update_provider(provider, ModelConfig::new("mock-model"), &session.id)
                .await?;

            let session_config = SessionConfig {
                id: session.id,
                max_turns: Some(1),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent.reply(user_message, session_config, None).await?;
            tokio::pin!(reply_stream);

            let mut responses = Vec::new();
            while let Some(response_result) = reply_stream.next().await {
                match response_result {
                    Ok(AgentEvent::Message(response)) => {
                        if let Some(MessageContent::ActionRequired(action)) =
                            response.content.first()
                        {
                            if let gosling::conversation::message::ActionRequiredData::ToolConfirmation { id, .. } = &action.data {
                                agent.handle_confirmation(
                                    id.clone(),
                                    gosling::permission::PermissionConfirmation {
                                        principal_type: gosling::permission::permission_confirmation::PrincipalType::Tool,
                                        permission: gosling::permission::Permission::AllowOnce,
                                    }
                                ).await;
                            }
                        }
                        responses.push(response);
                    }
                    Ok(AgentEvent::McpNotification(_)) => {}
                    Ok(AgentEvent::Usage(_)) => {}
                    Ok(AgentEvent::ContextUsage(_)) => {}
                    Ok(AgentEvent::HistoryReplaced(_updated_conversation)) => {
                        // We should update the conversation here, but we're not reading it
                    }
                    Err(e) => {
                        return Err(e);
                    }
                }
            }

            assert!(
                !responses.is_empty(),
                "Expected at least 1 response, got {}",
                responses.len()
            );

            // Look for the max turns message as the last response
            let last_response = responses.last().unwrap();
            let last_content = last_response.content.first().unwrap();
            if let MessageContent::Text(text_content) = last_content {
                assert!(text_content.text.contains(
                    "I've reached the maximum number of actions I can do without user input"
                ));
            } else {
                panic!("Expected text content in last message");
            }
            Ok(())
        }
    }

    #[cfg(test)]
    mod unparseable_tool_call_tests {
        use super::*;
        use async_trait::async_trait;
        use gosling::agents::{AgentConfig, SessionConfig};
        use gosling::config::permission::PermissionManager;
        use gosling::config::GoslingMode;
        use gosling::conversation::message::{Message, MessageContent};
        use gosling::providers::base::{
            stream_from_single_message, MessageStream, Provider, ProviderDef, ProviderMetadata,
        };
        use gosling::session::session_manager::SessionType;
        use gosling::session::SessionManager;
        use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
        use gosling_providers::errors::ProviderError;
        use gosling_providers::model::ModelConfig;
        use rmcp::model::{ErrorCode, ErrorData, Tool};
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tempfile::TempDir;

        /// First turn returns a tool request that failed to parse (mirroring what
        /// the decoders emit for non-object arguments), subsequent turns return
        /// plain text so the loop can finish.
        struct UnparseableToolProvider {
            call_count: AtomicUsize,
        }

        impl UnparseableToolProvider {
            fn new() -> Self {
                Self {
                    call_count: AtomicUsize::new(0),
                }
            }
        }

        impl gosling::providers::base::ProviderDescriptor for UnparseableToolProvider {
            fn metadata() -> ProviderMetadata {
                ProviderMetadata {
                    name: "mock-unparseable".to_string(),
                    display_name: "Mock Unparseable Provider".to_string(),
                    description: "Mock provider for unparseable tool call tests".to_string(),
                    default_model: "mock-model".to_string(),
                    known_models: vec![],
                    model_doc_link: "".to_string(),
                    config_keys: vec![],
                    setup_steps: vec![],
                    model_selection_hint: None,
                    fast_model: None,
                }
            }
        }

        impl ProviderDef for UnparseableToolProvider {
            type Provider = Self;

            fn from_env(
                _extensions: Vec<gosling::config::ExtensionConfig>,
                _tls_config: Option<gosling::providers::api_client::TlsConfig>,
            ) -> futures::future::BoxFuture<'static, anyhow::Result<Self>> {
                Box::pin(async { Ok(Self::new()) })
            }
        }

        #[async_trait]
        impl Provider for UnparseableToolProvider {
            async fn stream(
                &self,
                _model_config: &ModelConfig,
                _system_prompt: &str,
                _messages: &[Message],
                _tools: &[Tool],
            ) -> Result<MessageStream, ProviderError> {
                let n = self.call_count.fetch_add(1, Ordering::SeqCst);
                let message = if n == 0 {
                    let error = ErrorData::new(
                        ErrorCode::INVALID_PARAMS,
                        "Tool arguments must be a JSON object".to_string(),
                        None,
                    );
                    Message::assistant().with_tool_request("call_bad", Err(error))
                } else {
                    Message::assistant().with_text("Recovered after the bad tool call.")
                };

                let usage = ProviderUsage::new(
                    "mock-model".to_string(),
                    Usage::new(Some(10), Some(5), Some(15)),
                );
                Ok(stream_from_single_message(message, usage))
            }

            fn get_name(&self) -> &str {
                "mock-unparseable"
            }
        }

        /// An unparseable tool call should be fed back to the model as a tool
        /// response error so it can retry, rather than terminating the run.
        #[tokio::test]
        async fn test_unparseable_tool_call_feeds_back_and_continues() -> Result<()> {
            let temp_dir = TempDir::new().unwrap();
            let data_dir = temp_dir.path().to_path_buf();
            let session_manager = Arc::new(SessionManager::new(data_dir.clone()));
            let agent = Agent::with_config(AgentConfig::new(
                session_manager.clone(),
                Arc::new(PermissionManager::new(data_dir)),
                GoslingMode::default(),
                true,
                GoslingPlatform::GoslingCli,
            ));
            let provider = Arc::new(UnparseableToolProvider::new());

            let session = session_manager
                .create_session(
                    PathBuf::default(),
                    "unparseable-tool-test".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;

            agent
                .update_provider(
                    provider.clone(),
                    ModelConfig::new("mock-model"),
                    &session.id,
                )
                .await?;

            let session_config = SessionConfig {
                id: session.id,
                max_turns: Some(5),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent
                .reply(Message::user().with_text("Hello"), session_config, None)
                .await?;
            tokio::pin!(reply_stream);

            let mut saw_tool_response_error = false;
            let mut saw_recovery_text = false;
            while let Some(event) = reply_stream.next().await {
                if let Ok(AgentEvent::Message(message)) = event {
                    for content in &message.content {
                        match content {
                            MessageContent::ToolResponse(response)
                                if response.id == "call_bad" && response.tool_result.is_err() =>
                            {
                                saw_tool_response_error = true;
                            }
                            MessageContent::Text(text)
                                if text.text.contains("Recovered after the bad tool call") =>
                            {
                                saw_recovery_text = true;
                            }
                            _ => {}
                        }
                    }
                }
            }

            assert!(
                saw_tool_response_error,
                "expected an error tool response fed back to the model for the unparseable call"
            );
            assert!(
                saw_recovery_text,
                "expected the loop to continue to a second provider turn instead of terminating"
            );
            assert!(
                provider.call_count.load(Ordering::SeqCst) >= 2,
                "provider should have been called again after the bad tool call"
            );
            Ok(())
        }
    }

    #[cfg(test)]
    mod tool_pair_summarization_tests {
        use super::*;
        use async_trait::async_trait;
        use gosling::agents::SessionConfig;
        use gosling::config::GoslingMode;
        use gosling::conversation::message::Message;
        use gosling::providers::base::{
            stream_from_single_message, MessageStream, Provider, ProviderDef, ProviderMetadata,
        };
        use gosling::session::session_manager::SessionType;
        use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
        use gosling_providers::errors::ProviderError;
        use gosling_providers::model::ModelConfig;
        use rmcp::model::{AnnotateAble, CallToolRequestParams, CallToolResult, RawContent, Tool};
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        /// Mock provider that returns text for the main reply and summaries for
        /// summarization calls. Distinguishes by checking if tools are empty
        /// (summarization calls pass no tools).
        struct SummarizationTestProvider {
            summary_count: AtomicUsize,
        }

        impl SummarizationTestProvider {
            fn new() -> Self {
                Self {
                    summary_count: AtomicUsize::new(0),
                }
            }
        }

        impl gosling::providers::base::ProviderDescriptor for SummarizationTestProvider {
            fn metadata() -> ProviderMetadata {
                ProviderMetadata {
                    name: "mock-summarization".to_string(),
                    display_name: "Mock Summarization Provider".to_string(),
                    description: "Mock provider for summarization tests".to_string(),
                    default_model: "mock-model".to_string(),
                    known_models: vec![],
                    model_doc_link: "".to_string(),
                    config_keys: vec![],
                    setup_steps: vec![],
                    model_selection_hint: None,
                    fast_model: None,
                }
            }
        }

        impl ProviderDef for SummarizationTestProvider {
            type Provider = Self;

            fn from_env(
                _extensions: Vec<gosling::config::ExtensionConfig>,
                _tls_config: Option<gosling::providers::api_client::TlsConfig>,
            ) -> futures::future::BoxFuture<'static, anyhow::Result<Self>> {
                Box::pin(async { Ok(Self::new()) })
            }
        }

        #[async_trait]
        impl Provider for SummarizationTestProvider {
            async fn stream(
                &self,
                _model_config: &ModelConfig,
                system_prompt: &str,
                _messages: &[Message],
                _tools: &[Tool],
            ) -> Result<MessageStream, ProviderError> {
                let message = if system_prompt.contains("summarize a tool call") {
                    // Summarization call — return a unique summary
                    let n = self.summary_count.fetch_add(1, Ordering::SeqCst);
                    Message::assistant().with_text(format!("Summary of tool call #{}", n))
                } else {
                    // Main agent reply — return plain text so the loop exits
                    Message::assistant().with_text("Done processing.")
                };

                let usage = ProviderUsage::new(
                    "mock-model".to_string(),
                    Usage::new(Some(10), Some(5), Some(15)),
                );
                Ok(stream_from_single_message(message, usage))
            }

            fn get_name(&self) -> &str {
                "mock-summarization"
            }
        }

        /// Test that batch tool pair summarization preserves all summaries.
        ///
        /// Pre-populates a session with enough tool call/response pairs to trigger
        /// batch summarization, runs agent.reply(), then verifies:
        /// - All 10 summaries are present in the final conversation
        /// - The original tool pairs are marked invisible
        #[tokio::test]
        async fn test_batch_summarization_preserves_all_summaries() -> Result<()> {
            // Set a low cutoff so we don't need hundreds of tool pairs.
            // cutoff=2 means we need >2+10=12 visible tool pairs to trigger.
            // Set through the environment and a private store so the test never
            // writes to the developer's own config or sessions.
            let _env = env_lock::lock_env([
                ("GOSLING_TOOL_CALL_CUTOFF", Some("2")),
                ("GOSLING_TOOL_PAIR_SUMMARIZATION", Some("true")),
            ]);
            let data = tempfile::tempdir()?;
            let session_manager = Arc::new(gosling::session::SessionManager::new(
                data.path().to_path_buf(),
            ));
            let agent = Agent::with_config(gosling::agents::AgentConfig::new(
                session_manager.clone(),
                Arc::new(gosling::config::PermissionManager::new(
                    data.path().to_path_buf(),
                )),
                GoslingMode::Auto,
                true,
                GoslingPlatform::GoslingCli,
            ));
            let provider = Arc::new(SummarizationTestProvider::new());

            let session = session_manager
                .create_session(
                    PathBuf::from("."),
                    "summarization-test".to_string(),
                    SessionType::Hidden,
                    GoslingMode::Auto,
                )
                .await?;

            agent
                .update_provider(provider, ModelConfig::new("mock-model"), &session.id)
                .await?;

            // Pre-populate 13 tool pairs (need > cutoff + batch_size = 12 to trigger).
            // Timestamps in the past so DB ordering places summaries before current turn.
            let base_ts = chrono::Utc::now().timestamp() - 100;

            let mut initial_msg = Message::user().with_text("help me read some files");
            initial_msg.created = base_ts;
            session_manager
                .add_message(&session.id, &initial_msg)
                .await?;

            for i in 0..13 {
                let call_id = format!("precall_{}", i);
                let mut req_msg = Message::assistant()
                    .with_tool_request(&call_id, Ok(CallToolRequestParams::new("read_file")))
                    .with_generated_id();
                req_msg.created = base_ts + i as i64 + 1;
                session_manager.add_message(&session.id, &req_msg).await?;

                let mut resp_msg = Message::user()
                    .with_tool_response(
                        &call_id,
                        Ok(CallToolResult::success(vec![RawContent::text(format!(
                            "content of file {}",
                            i
                        ))
                        .no_annotation()])),
                    )
                    .with_generated_id();
                resp_msg.created = base_ts + i as i64 + 1;
                session_manager.add_message(&session.id, &resp_msg).await?;
            }

            // Send a user message to trigger the reply loop
            let user_message = Message::user().with_text("summarize what you found");

            let session_config = SessionConfig {
                id: session.id.clone(),
                max_turns: Some(1),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent.reply(user_message, session_config, None).await?;
            tokio::pin!(reply_stream);

            // Drain the stream
            while let Some(event) = reply_stream.next().await {
                match event {
                    Ok(AgentEvent::Message(_)) => {}
                    Ok(_) => {}
                    Err(e) => return Err(e),
                }
            }

            // Load the final session and inspect the conversation
            let final_session = session_manager.get_session(&session.id, true).await?;
            let conversation = final_session
                .conversation
                .expect("Session should have a conversation");
            let messages = conversation.messages();

            // Count summaries: messages that are agent-visible, not user-visible,
            // and contain our summary text pattern
            let summaries: Vec<&Message> = messages
                .iter()
                .filter(|m| {
                    m.metadata.agent_visible
                        && !m.metadata.user_visible
                        && m.as_concat_text().starts_with("Summary of tool call #")
                })
                .collect();

            assert_eq!(
                summaries.len(),
                10,
                "Expected 10 summaries (one full batch), got {}. Summary texts: {:?}",
                summaries.len(),
                summaries
                    .iter()
                    .map(|m| m.as_concat_text())
                    .collect::<Vec<_>>()
            );

            // Verify each summary is unique
            let summary_texts: std::collections::HashSet<String> =
                summaries.iter().map(|m| m.as_concat_text()).collect();
            assert_eq!(summary_texts.len(), 10, "All 10 summaries should be unique");

            // Count invisible tool pairs: original pairs that were summarized
            // should have agent_visible=false
            let invisible_tool_msgs: Vec<&Message> = messages
                .iter()
                .filter(|m| !m.metadata.agent_visible && (m.is_tool_call() || m.is_tool_response()))
                .collect();

            // Each summarized pair = 2 invisible messages (request + response)
            assert_eq!(
                invisible_tool_msgs.len(),
                20, // 10 pairs × 2 messages
                "Expected 20 invisible tool messages (10 summarized pairs), got {}",
                invisible_tool_msgs.len()
            );

            // Summaries must appear before the current turn's reply, not after it
            let agent_visible: Vec<&Message> = messages
                .iter()
                .filter(|m| m.metadata.agent_visible)
                .collect();

            let last_summary_pos = agent_visible
                .iter()
                .rposition(|m| m.as_concat_text().starts_with("Summary of tool call #"))
                .expect("Should have at least one summary");
            let agent_reply_pos = agent_visible
                .iter()
                .position(|m| m.as_concat_text().contains("Done processing."))
                .expect("Should have the agent reply");

            assert!(
                last_summary_pos < agent_reply_pos,
                "Summaries appeared after the current turn's reply: last_summary={}, reply={}",
                last_summary_pos,
                agent_reply_pos,
            );

            Ok(())
        }
    }

    #[cfg(test)]
    mod extension_manager_tests {
        use super::*;
        use gosling::agents::extension::ExtensionConfig;
        use gosling::agents::platform_extensions::{
            MANAGE_EXTENSIONS_TOOL_NAME, SEARCH_AVAILABLE_EXTENSIONS_TOOL_NAME,
        };
        use gosling::agents::AgentConfig;
        use gosling::config::permission::PermissionManager;
        use gosling::config::GoslingMode;
        use gosling::session::SessionManager;

        async fn setup_agent_with_extension_manager() -> (Agent, String) {
            use gosling::session::session_manager::SessionType;

            // Add the TODO extension to the config so it can be discovered by search_available_extensions
            // Set it as disabled initially so tests can enable it
            let todo_extension_entry = ExtensionEntry {
                enabled: false,
                activation_paths: None,
                config: ExtensionConfig::Platform {
                    name: "todo".to_string(),
                    description:
                        "Enable a todo list for gosling so it can keep track of what it is doing"
                            .to_string(),
                    display_name: Some("Todo".to_string()),
                    bundled: Some(true),
                    available_tools: vec![],
                },
            };
            set_extension(todo_extension_entry).unwrap();

            // Create agent with session_id from the start
            let temp_dir = tempfile::tempdir().unwrap();
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
            let config = AgentConfig::new(
                session_manager.clone(),
                PermissionManager::instance(),
                GoslingMode::default(),
                false,
                GoslingPlatform::GoslingCli,
            );

            let agent = Agent::with_config(config);

            let session = session_manager
                .create_session(
                    std::path::PathBuf::from("."),
                    "Test Session".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await
                .expect("Failed to create session");
            let session_id = session.id;

            // Now add the extension manager platform extension
            let ext_config = ExtensionConfig::Platform {
                name: "extensionmanager".to_string(),
                description: "Extension Manager".to_string(),
                display_name: Some("Extension Manager".to_string()),
                bundled: Some(true),
                available_tools: vec![],
            };

            agent
                .add_extension(ext_config, &session_id)
                .await
                .expect("Failed to add extension manager");
            (agent, session_id)
        }

        #[tokio::test]
        async fn test_extension_manager_tools_available() {
            let (agent, session_id) = setup_agent_with_extension_manager().await;
            let tools = agent.list_tools(&session_id, None).await.unwrap();

            // Note: Tool names are prefixed with the normalized extension name "extensionmanager"
            // not the display name "Extension Manager"
            let search_tool = tools.iter().find(|tool| {
                tool.name == format!("extensionmanager__{SEARCH_AVAILABLE_EXTENSIONS_TOOL_NAME}")
            });
            assert!(
                search_tool.is_some(),
                "search_available_extensions tool should be available"
            );

            let manage_tool = tools.iter().find(|tool| {
                tool.name == format!("extensionmanager__{MANAGE_EXTENSIONS_TOOL_NAME}")
            });
            assert!(
                manage_tool.is_some(),
                "manage_extensions tool should be available"
            );
        }
    }

    #[cfg(test)]
    mod streaming_persistence_tests {
        use super::*;
        use async_trait::async_trait;
        use gosling::agents::{AgentConfig, SessionConfig};
        use gosling::config::permission::PermissionManager;
        use gosling::config::GoslingMode;
        use gosling::conversation::message::Message;
        use gosling::providers::base::{MessageStream, Provider, ProviderDef, ProviderMetadata};
        use gosling::session::session_manager::SessionType;
        use gosling::session::SessionManager;
        use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
        use gosling_providers::errors::ProviderError;
        use gosling_providers::model::ModelConfig;
        use rmcp::model::{CallToolRequestParams, Role, Tool};
        use rmcp::object;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio_util::sync::CancellationToken;

        struct MultiStepProvider {
            call_count: AtomicUsize,
            cancel_token: CancellationToken,
        }

        impl MultiStepProvider {
            fn new(cancel_token: CancellationToken) -> Self {
                Self {
                    call_count: AtomicUsize::new(0),
                    cancel_token,
                }
            }
        }

        impl gosling::providers::base::ProviderDescriptor for MultiStepProvider {
            fn metadata() -> ProviderMetadata {
                ProviderMetadata {
                    name: "multi-step-mock".to_string(),
                    display_name: "Multi-Step Mock".to_string(),
                    description: "Mock provider for streaming persistence tests".to_string(),
                    default_model: "mock-model".to_string(),
                    known_models: vec![],
                    model_doc_link: "".to_string(),
                    config_keys: vec![],
                    setup_steps: vec![],
                    model_selection_hint: None,
                    fast_model: None,
                }
            }
        }

        impl ProviderDef for MultiStepProvider {
            type Provider = Self;

            fn from_env(
                _extensions: Vec<gosling::config::ExtensionConfig>,
                _tls_config: Option<gosling::providers::api_client::TlsConfig>,
            ) -> futures::future::BoxFuture<'static, anyhow::Result<Self>> {
                unimplemented!()
            }
        }

        #[async_trait]
        impl Provider for MultiStepProvider {
            async fn stream(
                &self,
                _model_config: &ModelConfig,
                _system_prompt: &str,
                _messages: &[Message],
                _tools: &[Tool],
            ) -> Result<MessageStream, ProviderError> {
                let call = self.call_count.fetch_add(1, Ordering::SeqCst);
                let usage = ProviderUsage::new(
                    "mock-model".to_string(),
                    Usage::new(Some(10), Some(5), Some(15)),
                );

                match call {
                    0 => {
                        let tool_call = CallToolRequestParams::new("test_tool")
                            .with_arguments(object!({"param": "value"}));
                        let message =
                            Message::assistant().with_tool_request("call_1", Ok(tool_call));
                        let stream =
                            futures::stream::once(async move { Ok((Some(message), Some(usage))) });
                        Ok(Box::pin(stream))
                    }
                    1 => {
                        let msg_id = format!("msg_{}", uuid::Uuid::new_v4());
                        let tokens = vec!["Hello", " world", ", how", " are", " you?"];
                        let stream = futures::stream::iter(tokens.into_iter().enumerate().map(
                            move |(i, token)| {
                                let msg = Message::assistant()
                                    .with_text(token)
                                    .with_id(msg_id.clone());
                                let u = if i == 4 { Some(usage.clone()) } else { None };
                                Ok((Some(msg), u))
                            },
                        ));
                        Ok(Box::pin(stream))
                    }
                    _ => {
                        let cancel = self.cancel_token.clone();
                        let msg_id = format!("msg_{}", uuid::Uuid::new_v4());
                        let tokens = vec!["This ", "should ", "be ", "cancelled ", "soon."];
                        let stream = futures::stream::iter(tokens.into_iter().enumerate().map(
                            move |(i, token)| {
                                if i == 1 {
                                    cancel.cancel();
                                }
                                let msg = Message::assistant()
                                    .with_text(token)
                                    .with_id(msg_id.clone());
                                let u = if i == 4 { Some(usage.clone()) } else { None };
                                Ok((Some(msg), u))
                            },
                        ));
                        Ok(Box::pin(stream))
                    }
                }
            }

            fn get_name(&self) -> &str {
                "multi-step-mock"
            }
        }

        #[tokio::test]
        async fn test_streaming_text_not_persisted_per_token() -> Result<()> {
            let cancel_token = CancellationToken::new();
            let temp_dir = tempfile::tempdir()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
            let config = AgentConfig::new(
                session_manager.clone(),
                PermissionManager::instance(),
                GoslingMode::Auto,
                true, // disable session naming so it doesn't consume a provider call
                GoslingPlatform::GoslingCli,
            );
            let agent = Agent::with_config(config);
            let provider = Arc::new(MultiStepProvider::new(cancel_token.clone()));

            let session = session_manager
                .create_session(
                    PathBuf::default(),
                    "streaming-test".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;

            let session_id = session.id.clone();
            agent
                .update_provider(provider, ModelConfig::new("mock-model"), &session_id)
                .await?;

            // ── Single reply: tool call (call 0) → text stream (call 1) → cancelled text (call 2)
            // max_turns=3 allows all three provider calls within one reply().
            //   call 0: tool call → agent executes tool, loops
            //   call 1: 5 text deltas → no tools called, agent exits loop
            //   call 2: 5 text deltas, cancel token fired after 1st → agent interrupted
            //
            // Because call 1 ends the agent loop (no_tools_called=true → exit),
            // call 2 is NOT reached in the same reply. We issue a second reply()
            // with the cancel token so the provider triggers cancellation.
            let session_config = SessionConfig {
                id: session_id.clone(),
                max_turns: Some(2),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent
                .reply(
                    Message::user().with_text("Do something then say hello"),
                    session_config,
                    None,
                )
                .await?;
            tokio::pin!(reply_stream);

            while let Some(event) = reply_stream.next().await {
                match event {
                    Ok(AgentEvent::Message(_)) => {}
                    Ok(_) => {}
                    Err(e) => return Err(e),
                }
            }

            // ── Check persisted state after reply 1 ─────────────────
            let reloaded = session_manager.get_session(&session_id, true).await?;
            let messages = reloaded
                .conversation
                .expect("should have conversation")
                .messages()
                .to_vec();

            let user_count = messages.iter().filter(|m| m.role == Role::User).count();
            let asst_count = messages
                .iter()
                .filter(|m| m.role == Role::Assistant)
                .count();

            // Expected: user(prompt) + assistant(tool-req) + user(tool-resp) + assistant(text)
            assert_eq!(
                user_count, 2,
                "Expected 2 user messages (prompt + tool response), got {user_count}",
            );
            assert_eq!(
                asst_count, 2,
                "Expected 2 assistant messages (tool request + text reply), got {asst_count} \
                 — streaming text deltas are being persisted as separate messages",
            );

            // ── Reply 2: text stream with provider-triggered cancellation (call 2)
            let session_config2 = SessionConfig {
                id: session_id.clone(),
                max_turns: Some(2),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream2 = agent
                .reply(
                    Message::user().with_text("Tell me more"),
                    session_config2,
                    Some(cancel_token),
                )
                .await?;
            tokio::pin!(reply_stream2);

            while let Some(event) = reply_stream2.next().await {
                match event {
                    Ok(_) => {}
                    Err(e) => return Err(e),
                }
            }

            // ── Check persisted state after cancellation ────────────
            let reloaded2 = session_manager.get_session(&session_id, true).await?;
            let messages2 = reloaded2
                .conversation
                .expect("should have conversation")
                .messages()
                .to_vec();

            let user_count2 = messages2.iter().filter(|m| m.role == Role::User).count();
            let asst_count2 = messages2
                .iter()
                .filter(|m| m.role == Role::Assistant)
                .count();

            // Reply 2 added 1 user message. The cancelled stream should
            // have persisted at most 1 (partial) assistant message.
            assert_eq!(
                user_count2, 3,
                "Expected 3 user messages (2 from reply 1 + follow-up), got {user_count2}",
            );
            assert!(
                asst_count2 <= 3,
                "Expected at most 3 assistant messages (2 from reply 1 + at most 1 partial \
                 from cancelled reply 2), got {asst_count2} \
                 — streaming deltas are leaking into persistence",
            );

            Ok(())
        }
    }

    #[cfg(test)]
    mod thinking_preservation_tests {
        use super::*;
        use async_trait::async_trait;
        use gosling::agents::{AgentConfig, SessionConfig};
        use gosling::config::permission::PermissionManager;
        use gosling::config::GoslingMode;
        use gosling::conversation::message::{Message, MessageContent};
        use gosling::providers::base::{MessageStream, Provider, ProviderDef, ProviderMetadata};
        use gosling::session::session_manager::SessionType;
        use gosling::session::SessionManager;
        use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
        use gosling_providers::errors::ProviderError;
        use gosling_providers::model::ModelConfig;
        use rmcp::model::{CallToolRequestParams, Tool};
        use rmcp::object;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicUsize, Ordering};

        /// Simulates DeepSeek/Kimi streaming: reasoning_content arrives in an early
        /// chunk, the tool call arrives in a later chunk with no reasoning_content.
        struct ThinkingStreamProvider {
            call_count: AtomicUsize,
            name: &'static str,
        }

        impl ThinkingStreamProvider {
            fn new(name: &'static str) -> Self {
                Self {
                    call_count: AtomicUsize::new(0),
                    name,
                }
            }
        }

        impl gosling::providers::base::ProviderDescriptor for ThinkingStreamProvider {
            fn metadata() -> ProviderMetadata {
                ProviderMetadata {
                    name: "thinking-stream-mock".to_string(),
                    display_name: "Thinking Stream Mock".to_string(),
                    description: "Mock for thinking preservation tests".to_string(),
                    default_model: "mock-model".to_string(),
                    known_models: vec![],
                    model_doc_link: "".to_string(),
                    config_keys: vec![],
                    setup_steps: vec![],
                    model_selection_hint: None,
                    fast_model: None,
                }
            }
        }

        impl ProviderDef for ThinkingStreamProvider {
            type Provider = Self;

            fn from_env(
                _extensions: Vec<gosling::config::ExtensionConfig>,
                _tls_config: Option<gosling::providers::api_client::TlsConfig>,
            ) -> futures::future::BoxFuture<'static, anyhow::Result<Self>> {
                unimplemented!()
            }
        }

        #[async_trait]
        impl Provider for ThinkingStreamProvider {
            async fn stream(
                &self,
                _model_config: &ModelConfig,
                _system_prompt: &str,
                _messages: &[Message],
                _tools: &[Tool],
            ) -> Result<MessageStream, ProviderError> {
                let call = self.call_count.fetch_add(1, Ordering::SeqCst);
                let usage = ProviderUsage::new(
                    "mock-model".to_string(),
                    Usage::new(Some(10), Some(20), Some(30)),
                );
                match call {
                    0 => {
                        // Chunk 1: reasoning_content only (no tool call)
                        let thinking =
                            Message::assistant().with_thinking("I should call test_tool", "sig_0");
                        // Chunk 2: tool call only (no reasoning_content) — the bug scenario
                        let tool_call = CallToolRequestParams::new("test_tool")
                            .with_arguments(object!({"param": "value"}));
                        let tool_msg =
                            Message::assistant().with_tool_request("call_1", Ok(tool_call));
                        let stream = futures::stream::iter(vec![
                            Ok((Some(thinking), None)),
                            Ok((Some(tool_msg), Some(usage))),
                        ]);
                        Ok(Box::pin(stream))
                    }
                    _ => {
                        let msg = Message::assistant().with_text("Done.");
                        Ok(Box::pin(futures::stream::once(async move {
                            Ok((Some(msg), Some(usage)))
                        })))
                    }
                }
            }

            fn get_name(&self) -> &str {
                self.name
            }
        }

        async fn run_and_collect(provider_name: &'static str) -> Result<Vec<Message>> {
            let temp_dir = tempfile::tempdir()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
            let config = AgentConfig::new(
                session_manager.clone(),
                PermissionManager::instance(),
                GoslingMode::Auto,
                true,
                GoslingPlatform::GoslingCli,
            );
            let agent = Agent::with_config(config);
            let provider = Arc::new(ThinkingStreamProvider::new(provider_name));

            let session = session_manager
                .create_session(
                    PathBuf::default(),
                    format!("{provider_name}-thinking-test"),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;

            let session_id = session.id.clone();
            agent
                .update_provider(provider, ModelConfig::new("mock-model"), &session_id)
                .await?;

            let session_config = SessionConfig {
                id: session_id.clone(),
                max_turns: Some(2),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent
                .reply(
                    Message::user().with_text("Use the test tool"),
                    session_config,
                    None,
                )
                .await?;
            tokio::pin!(reply_stream);

            while let Some(event) = reply_stream.next().await {
                event?;
            }

            let reloaded = session_manager.get_session(&session_id, true).await?;
            Ok(reloaded
                .conversation
                .expect("should have conversation")
                .messages()
                .to_vec())
        }

        fn assert_formatter_adds_reasoning_to_tool_calls(messages: &[Message], provider: &str) {
            use gosling_providers::formats::openai::{
                format_messages_with_options, OpenAiFormatOptions,
            };
            use gosling_providers::images::ImageFormat;

            assert!(
                messages.iter().any(|m| m
                    .content
                    .iter()
                    .any(|c| matches!(c, MessageContent::Thinking(_)))),
                "{provider}: conversation must contain at least one Thinking message"
            );
            assert!(
                messages.iter().any(|m| m
                    .content
                    .iter()
                    .any(|c| matches!(c, MessageContent::ToolRequest(_)))),
                "{provider}: conversation must contain at least one tool-call message"
            );

            let spec = format_messages_with_options(
                messages,
                &ImageFormat::OpenAi,
                OpenAiFormatOptions {
                    preserve_thinking_context: true,
                },
            );
            let has_reasoning_on_tool_call = spec.iter().any(|m| {
                m.get("tool_calls")
                    .and_then(|tc| tc.as_array())
                    .is_some_and(|a| !a.is_empty())
                    && m.get("reasoning_content").is_some()
            });
            assert!(
                has_reasoning_on_tool_call,
                "{provider}: formatter must produce reasoning_content on assistant tool-call \
                 messages — {provider} returns HTTP 400 when it is absent on the next turn"
            );
        }

        /// DeepSeek streams reasoning_content before the tool-call chunk. The formatter
        /// must attach it to the tool-call message so the next turn is accepted.
        #[tokio::test]
        async fn test_deepseek_thinking_preserved_in_tool_call_message() -> Result<()> {
            let messages = run_and_collect("deepseek-mock").await?;
            assert_formatter_adds_reasoning_to_tool_calls(&messages, "DeepSeek");
            Ok(())
        }

        /// Kimi has the same streaming behaviour as DeepSeek.
        #[tokio::test]
        async fn test_kimi_thinking_preserved_in_tool_call_message() -> Result<()> {
            let messages = run_and_collect("kimi-mock").await?;
            assert_formatter_adds_reasoning_to_tool_calls(&messages, "Kimi");
            Ok(())
        }

        /// Simulates a provider that emits reasoning, visible progress, and a tool
        /// call in the same streamed message (no prior thinking-only chunk).
        struct CombinedThinkingToolProvider {
            call_count: AtomicUsize,
        }

        impl CombinedThinkingToolProvider {
            fn new() -> Self {
                Self {
                    call_count: AtomicUsize::new(0),
                }
            }
        }

        impl gosling::providers::base::ProviderDescriptor for CombinedThinkingToolProvider {
            fn metadata() -> ProviderMetadata {
                ProviderMetadata {
                    name: "combined-thinking-tool-mock".to_string(),
                    display_name: "Combined Thinking+Tool Mock".to_string(),
                    description: "Mock for combined thinking+text+tool call in one chunk"
                        .to_string(),
                    default_model: "mock-model".to_string(),
                    known_models: vec![],
                    model_doc_link: "".to_string(),
                    config_keys: vec![],
                    setup_steps: vec![],
                    model_selection_hint: None,
                    fast_model: None,
                }
            }
        }

        impl ProviderDef for CombinedThinkingToolProvider {
            type Provider = Self;

            fn from_env(
                _extensions: Vec<gosling::config::ExtensionConfig>,
                _tls_config: Option<gosling::providers::api_client::TlsConfig>,
            ) -> futures::future::BoxFuture<'static, anyhow::Result<Self>> {
                unimplemented!()
            }
        }

        #[async_trait]
        impl Provider for CombinedThinkingToolProvider {
            async fn stream(
                &self,
                _model_config: &ModelConfig,
                _system_prompt: &str,
                _messages: &[Message],
                _tools: &[Tool],
            ) -> Result<MessageStream, ProviderError> {
                let call = self.call_count.fetch_add(1, Ordering::SeqCst);
                let usage = ProviderUsage::new(
                    "mock-model".to_string(),
                    Usage::new(Some(10), Some(20), Some(30)),
                );
                match call {
                    0 => {
                        // Single chunk: reasoning, visible progress, and tool call together
                        let tool_call = CallToolRequestParams::new("test_tool")
                            .with_arguments(object!({"param": "value"}));
                        let combined = Message::assistant()
                            .with_thinking("I should call test_tool", "sig_0")
                            .with_text("I’m checking the tool now.")
                            .with_tool_request("call_1", Ok(tool_call));
                        Ok(Box::pin(futures::stream::once(async move {
                            Ok((Some(combined), Some(usage)))
                        })))
                    }
                    _ => {
                        let msg = Message::assistant().with_text("Done.");
                        Ok(Box::pin(futures::stream::once(async move {
                            Ok((Some(msg), Some(usage)))
                        })))
                    }
                }
            }

            fn get_name(&self) -> &str {
                "combined-thinking-tool-mock"
            }
        }

        /// When reasoning arrives in the same chunk as the tool call (no prior
        /// thinking-only message), the agent must attach it to the persisted
        /// request_msg so the formatter can emit reasoning_content on the next turn.
        #[tokio::test]
        async fn test_reasoning_preserved_when_combined_with_tool_call() -> Result<()> {
            let temp_dir = tempfile::tempdir()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
            let config = AgentConfig::new(
                session_manager.clone(),
                PermissionManager::instance(),
                GoslingMode::Auto,
                true,
                GoslingPlatform::GoslingCli,
            );
            let agent = Agent::with_config(config);
            let provider = Arc::new(CombinedThinkingToolProvider::new());

            let session = session_manager
                .create_session(
                    PathBuf::default(),
                    "combined-thinking-tool-test".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;

            let session_id = session.id.clone();
            agent
                .update_provider(provider, ModelConfig::new("mock-model"), &session_id)
                .await?;

            let session_config = SessionConfig {
                id: session_id.clone(),
                max_turns: Some(2),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent
                .reply(
                    Message::user().with_text("Use the test tool"),
                    session_config,
                    None,
                )
                .await?;
            tokio::pin!(reply_stream);
            while let Some(event) = reply_stream.next().await {
                match event {
                    Ok(_) => {}
                    Err(e) => return Err(e),
                }
            }

            let reloaded = session_manager.get_session(&session_id, true).await?;
            let messages = reloaded
                .conversation
                .expect("should have conversation")
                .messages()
                .to_vec();

            assert_formatter_adds_reasoning_to_tool_calls(&messages, "combined-thinking-tool");
            assert!(messages.iter().any(|message| {
                let has_tool_request = message
                    .content
                    .iter()
                    .any(|content| matches!(content, MessageContent::ToolRequest(_)));
                let has_progress = message
                    .content
                    .iter()
                    .any(|content| content.as_text() == Some("I’m checking the tool now."));
                has_tool_request && has_progress
            }));
            Ok(())
        }

        /// Simulates the DeepSeek/Kimi multi-tool-call case: thinking arrives as a
        /// separate stream chunk, then both tool calls arrive together in a second
        /// chunk with no thinking.  Before the fix, the second tool-call message
        /// (asst(TC2)) received no reasoning_content because lines 210-213 in
        /// format_messages_with_options cleared tool_call_turn_reasoning after the
        /// first tool result.
        struct MultiToolThinkingProvider {
            call_count: AtomicUsize,
        }

        impl MultiToolThinkingProvider {
            fn new() -> Self {
                Self {
                    call_count: AtomicUsize::new(0),
                }
            }
        }

        impl gosling::providers::base::ProviderDescriptor for MultiToolThinkingProvider {
            fn metadata() -> ProviderMetadata {
                ProviderMetadata {
                    name: "multi-tool-thinking-mock".to_string(),
                    display_name: "Multi Tool Thinking Mock".to_string(),
                    description: "Mock for multi-tool thinking preservation".to_string(),
                    default_model: "mock-model".to_string(),
                    known_models: vec![],
                    model_doc_link: "".to_string(),
                    config_keys: vec![],
                    setup_steps: vec![],
                    model_selection_hint: None,
                    fast_model: None,
                }
            }
        }

        impl ProviderDef for MultiToolThinkingProvider {
            type Provider = Self;

            fn from_env(
                _extensions: Vec<gosling::config::ExtensionConfig>,
                _tls_config: Option<gosling::providers::api_client::TlsConfig>,
            ) -> futures::future::BoxFuture<'static, anyhow::Result<Self>> {
                unimplemented!()
            }
        }

        #[async_trait]
        impl Provider for MultiToolThinkingProvider {
            async fn stream(
                &self,
                _model_config: &ModelConfig,
                _system_prompt: &str,
                _messages: &[Message],
                _tools: &[Tool],
            ) -> Result<MessageStream, ProviderError> {
                let call = self.call_count.fetch_add(1, Ordering::SeqCst);
                let usage = ProviderUsage::new(
                    "mock-model".to_string(),
                    Usage::new(Some(10), Some(20), Some(30)),
                );
                match call {
                    0 => {
                        // Chunk 1: reasoning only (no tool calls)
                        let thinking =
                            Message::assistant().with_thinking("multi-tool reasoning", "sig_0");
                        // Chunk 2: two tool calls, no reasoning — the multi-tool bug scenario
                        let tc1 = CallToolRequestParams::new("tool_a")
                            .with_arguments(object!({"p": "1"}));
                        let tc2 = CallToolRequestParams::new("tool_b")
                            .with_arguments(object!({"p": "2"}));
                        let tool_msg = Message::assistant()
                            .with_tool_request("call_1", Ok(tc1))
                            .with_tool_request("call_2", Ok(tc2));
                        let stream = futures::stream::iter(vec![
                            Ok((Some(thinking), None)),
                            Ok((Some(tool_msg), Some(usage))),
                        ]);
                        Ok(Box::pin(stream))
                    }
                    _ => {
                        let msg = Message::assistant().with_text("Done.");
                        Ok(Box::pin(futures::stream::once(async move {
                            Ok((Some(msg), Some(usage)))
                        })))
                    }
                }
            }

            fn get_name(&self) -> &str {
                "multi-tool-thinking-mock"
            }
        }

        #[tokio::test]
        async fn test_reasoning_preserved_on_all_tool_calls_when_thinking_in_separate_chunk(
        ) -> Result<()> {
            use gosling_providers::formats::openai::{
                format_messages_with_options, OpenAiFormatOptions,
            };
            use gosling_providers::images::ImageFormat;

            let temp_dir = tempfile::tempdir()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
            let config = AgentConfig::new(
                session_manager.clone(),
                PermissionManager::instance(),
                GoslingMode::Auto,
                true,
                GoslingPlatform::GoslingCli,
            );
            let agent = Agent::with_config(config);
            let provider = Arc::new(MultiToolThinkingProvider::new());

            let session = session_manager
                .create_session(
                    PathBuf::default(),
                    "multi-tool-thinking-test".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;

            let session_id = session.id.clone();
            agent
                .update_provider(provider, ModelConfig::new("mock-model"), &session_id)
                .await?;

            let session_config = SessionConfig {
                id: session_id.clone(),
                max_turns: Some(2),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent
                .reply(
                    Message::user().with_text("Use both tools"),
                    session_config,
                    None,
                )
                .await?;
            tokio::pin!(reply_stream);
            while let Some(event) = reply_stream.next().await {
                event?;
            }

            let reloaded = session_manager.get_session(&session_id, true).await?;
            let messages = reloaded
                .conversation
                .expect("should have conversation")
                .messages()
                .to_vec();

            let spec = format_messages_with_options(
                &messages,
                &ImageFormat::OpenAi,
                OpenAiFormatOptions {
                    preserve_thinking_context: true,
                },
            );

            // Both tool calls must end up in one merged assistant message with reasoning_content.
            let assistant_msgs: Vec<_> = spec
                .iter()
                .filter(|m| m.get("role") == Some(&serde_json::json!("assistant")))
                .filter(|m| {
                    m.get("tool_calls")
                        .and_then(|tc| tc.as_array())
                        .is_some_and(|a| !a.is_empty())
                })
                .collect();

            assert_eq!(
                assistant_msgs.len(),
                1,
                "both tool calls must be merged into one assistant message"
            );
            assert_eq!(
                assistant_msgs[0]["reasoning_content"], "multi-tool reasoning",
                "merged message must carry reasoning_content"
            );
            let tool_calls = assistant_msgs[0]["tool_calls"].as_array().unwrap();
            assert_eq!(tool_calls.len(), 2, "both tool calls must be present");

            Ok(())
        }
    }

    #[cfg(test)]
    mod goal_checking_tests {
        use super::*;
        use async_trait::async_trait;
        use gosling::agents::AgentConfig;
        use gosling::agents::SessionConfig;
        use gosling::config::permission::PermissionManager;
        use gosling::config::GoslingMode;
        use gosling::conversation::message::Message;
        use gosling::providers::base::{
            stream_from_single_message, MessageStream, Provider, ProviderDef, ProviderMetadata,
        };
        use gosling::session::session_manager::SessionType;
        use gosling::session::SessionManager;
        use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
        use gosling_providers::errors::ProviderError;
        use gosling_providers::model::ModelConfig;
        use rmcp::model::Tool;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU32, Ordering};
        use tempfile::TempDir;

        struct GoalTextProvider {
            call_count: AtomicU32,
        }

        impl GoalTextProvider {
            fn new() -> Self {
                Self {
                    call_count: AtomicU32::new(0),
                }
            }
        }

        impl gosling::providers::base::ProviderDescriptor for GoalTextProvider {
            fn metadata() -> ProviderMetadata {
                ProviderMetadata {
                    name: "goal-mock".to_string(),
                    display_name: "Goal Mock Provider".to_string(),
                    description: "Mock provider for goal testing".to_string(),
                    default_model: "mock-model".to_string(),
                    known_models: vec![],
                    model_doc_link: "".to_string(),
                    config_keys: vec![],
                    setup_steps: vec![],
                    model_selection_hint: None,
                    fast_model: None,
                }
            }
        }

        impl ProviderDef for GoalTextProvider {
            type Provider = Self;

            fn from_env(
                _extensions: Vec<gosling::config::ExtensionConfig>,
                _tls_config: Option<gosling::providers::api_client::TlsConfig>,
            ) -> futures::future::BoxFuture<'static, anyhow::Result<Self>> {
                Box::pin(async { Ok(Self::new()) })
            }
        }

        #[async_trait]
        impl Provider for GoalTextProvider {
            async fn stream(
                &self,
                _model_config: &ModelConfig,
                _system_prompt: &str,
                _messages: &[Message],
                _tools: &[Tool],
            ) -> Result<MessageStream, ProviderError> {
                let count = self.call_count.fetch_add(1, Ordering::SeqCst);
                let text = format!("Response number {count}");
                let message = Message::assistant().with_text(&text);
                let usage = ProviderUsage::new(
                    "mock-model".to_string(),
                    Usage::new(Some(10), Some(5), Some(15)),
                );
                Ok(stream_from_single_message(message, usage))
            }

            fn get_name(&self) -> &str {
                "goal-mock"
            }
        }

        fn create_agent_with_session_naming_disabled(
            session_manager: Arc<SessionManager>,
        ) -> Agent {
            let config = AgentConfig::new(
                session_manager,
                PermissionManager::instance(),
                GoslingMode::Auto,
                true,
                GoslingPlatform::GoslingCli,
            );
            Agent::with_config(config)
        }

        #[tokio::test]
        async fn test_goal_nudges_agent_before_exit() -> Result<()> {
            let temp_dir = TempDir::new()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
            let agent = create_agent_with_session_naming_disabled(session_manager.clone());
            let provider = Arc::new(GoalTextProvider::new());

            let session = session_manager
                .create_session(
                    PathBuf::default(),
                    "goal-test".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;

            agent
                .update_provider(
                    provider.clone(),
                    ModelConfig::new("mock-model"),
                    &session.id,
                )
                .await?;
            agent
                .set_goal(Some("Ensure the sky is blue".to_string()))
                .await;

            let session_config = SessionConfig {
                id: session.id.clone(),
                max_turns: Some(10),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent
                .reply(Message::user().with_text("Hello"), session_config, None)
                .await?;
            tokio::pin!(reply_stream);

            let mut messages = Vec::new();
            while let Some(event) = reply_stream.next().await {
                match event {
                    Ok(AgentEvent::Message(msg)) => messages.push(msg),
                    Ok(_) => {}
                    Err(e) => return Err(e),
                }
            }

            let call_count = provider.call_count.load(Ordering::SeqCst);
            assert!(
                call_count > 1,
                "Expected provider to be called more than once due to goal checking, got {call_count}"
            );
            assert!(
                call_count <= 3,
                "Expected at most 3 provider calls (1 initial + 1 goal check + 1 exit), got {call_count}"
            );

            // The goal nudge should NOT appear in yielded events (it's internal)
            let nudge_messages: Vec<_> = messages
                .iter()
                .filter(|m| {
                    m.as_concat_text()
                        .contains("check whether the following goal")
                })
                .collect();
            assert!(
                nudge_messages.is_empty(),
                "Goal nudge should be hidden from user, but found {} in events",
                nudge_messages.len()
            );

            // Goal should be cleared after being met
            assert_eq!(
                agent.get_goal().await,
                None,
                "Goal should be cleared after the agent finishes with it met"
            );

            Ok(())
        }

        #[tokio::test]
        async fn test_no_goal_exits_immediately() -> Result<()> {
            let temp_dir = TempDir::new()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
            let agent = create_agent_with_session_naming_disabled(session_manager.clone());
            let provider = Arc::new(GoalTextProvider::new());

            let session = session_manager
                .create_session(
                    PathBuf::default(),
                    "no-goal-test".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;

            agent
                .update_provider(
                    provider.clone(),
                    ModelConfig::new("mock-model"),
                    &session.id,
                )
                .await?;

            let session_config = SessionConfig {
                id: session.id.clone(),
                max_turns: Some(10),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent
                .reply(Message::user().with_text("Hello"), session_config, None)
                .await?;
            tokio::pin!(reply_stream);

            while let Some(event) = reply_stream.next().await {
                match event {
                    Ok(_) => {}
                    Err(e) => return Err(e),
                }
            }

            let call_count = provider.call_count.load(Ordering::SeqCst);
            assert_eq!(
                call_count, 1,
                "Without a goal, provider should be called exactly once, got {call_count}"
            );

            Ok(())
        }

        #[tokio::test]
        async fn test_grind_nudge_cap_terminates_before_max_turns() -> Result<()> {
            // A grind goal that is never satisfied must not self-feed "keep working"
            // nudges forever, relying only on the shared (much larger) max_turns cap
            // to end the loop. GoalTextProvider never calls a tool, so every turn
            // takes the `no_tools_called` grind-nudge branch.
            let temp_dir = TempDir::new()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
            let agent = create_agent_with_session_naming_disabled(session_manager.clone());
            let provider = Arc::new(GoalTextProvider::new());

            let session = session_manager
                .create_session(
                    PathBuf::default(),
                    "grind-cap-test".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;

            agent
                .update_provider(
                    provider.clone(),
                    ModelConfig::new("mock-model"),
                    &session.id,
                )
                .await?;
            agent
                .set_grind(Some("Never-satisfied grind goal".to_string()))
                .await;

            // max_turns is set well above the grind-nudge cap so the test proves the
            // *grind* cap stopped the loop, not the unrelated turn limit.
            let session_config = SessionConfig {
                id: session.id.clone(),
                max_turns: Some(60),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent
                .reply(Message::user().with_text("Hello"), session_config, None)
                .await?;
            tokio::pin!(reply_stream);

            let mut messages = Vec::new();
            while let Some(event) = reply_stream.next().await {
                match event {
                    Ok(AgentEvent::Message(msg)) => messages.push(msg),
                    Ok(_) => {}
                    Err(e) => return Err(e),
                }
            }

            let call_count = provider.call_count.load(Ordering::SeqCst);
            assert_eq!(
                call_count, 51,
                "Expected 1 initial call + 50 grind-nudged retries before the cap stops \
                 the loop, got {call_count} provider calls (max_turns was 60, so hitting \
                 that instead would mean the grind cap never fired)"
            );

            let stop_messages: Vec<_> = messages
                .iter()
                .filter(|m| m.as_concat_text().contains("unbounded loop"))
                .collect();
            assert_eq!(
                stop_messages.len(),
                1,
                "Expected exactly one user-visible message explaining the grind cap \
                 stopped the loop, found {}",
                stop_messages.len()
            );

            assert_eq!(
                agent.get_grind().await,
                None,
                "Grind goal should be cleared once the nudge cap is hit"
            );

            Ok(())
        }

        #[tokio::test]
        async fn test_goal_command_set_and_clear() -> Result<()> {
            let temp_dir = TempDir::new()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
            let agent = create_agent_with_session_naming_disabled(session_manager.clone());

            let session = session_manager
                .create_session(
                    PathBuf::default(),
                    "goal-cmd-test".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;

            // No goal initially
            let result = agent.execute_command("/goal", &session.id).await?.unwrap();
            assert!(result.as_concat_text().contains("No goal set"));

            // Set a goal
            let result = agent
                .execute_command("/goal make all tests pass", &session.id)
                .await?
                .unwrap();
            assert!(result.as_concat_text().contains("Goal set"));
            assert_eq!(
                agent.get_goal().await,
                Some("make all tests pass".to_string())
            );

            // Query it
            let result = agent.execute_command("/goal", &session.id).await?.unwrap();
            assert!(result.as_concat_text().contains("make all tests pass"));

            // Clear it
            let result = agent
                .execute_command("/goal off", &session.id)
                .await?
                .unwrap();
            assert!(result.as_concat_text().contains("cleared"));
            assert_eq!(agent.get_goal().await, None);

            Ok(())
        }

        #[tokio::test]
        async fn test_setting_goal_via_reply_starts_a_turn() -> Result<()> {
            let temp_dir = TempDir::new()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
            let agent = create_agent_with_session_naming_disabled(session_manager.clone());
            let provider = Arc::new(GoalTextProvider::new());

            let session = session_manager
                .create_session(
                    PathBuf::default(),
                    "goal-start-turn".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;
            agent
                .update_provider(
                    provider.clone(),
                    ModelConfig::new("mock-model"),
                    &session.id,
                )
                .await?;

            let session_config = SessionConfig {
                id: session.id.clone(),
                max_turns: Some(10),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent
                .reply(
                    Message::user().with_text("/goal make all tests pass"),
                    session_config,
                    None,
                )
                .await?;
            tokio::pin!(reply_stream);

            let mut messages = Vec::new();
            while let Some(event) = reply_stream.next().await {
                if let Ok(AgentEvent::Message(msg)) = event {
                    messages.push(msg);
                }
            }

            // The provider must be invoked: setting a goal kicks off a turn
            // (the goal-checking loop then runs and clears the goal once met).
            assert!(
                provider.call_count.load(Ordering::SeqCst) >= 1,
                "Setting a goal should start an agent turn"
            );

            // The user still sees the confirmation.
            assert!(
                messages
                    .iter()
                    .any(|m| m.as_concat_text().contains("Goal set")),
                "Goal confirmation should be surfaced to the user"
            );

            Ok(())
        }

        #[tokio::test]
        async fn test_querying_goal_via_reply_does_not_start_a_turn() -> Result<()> {
            let temp_dir = TempDir::new()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
            let agent = create_agent_with_session_naming_disabled(session_manager.clone());
            let provider = Arc::new(GoalTextProvider::new());

            let session = session_manager
                .create_session(
                    PathBuf::default(),
                    "goal-query-no-turn".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;
            agent
                .update_provider(
                    provider.clone(),
                    ModelConfig::new("mock-model"),
                    &session.id,
                )
                .await?;

            let session_config = SessionConfig {
                id: session.id.clone(),
                max_turns: Some(10),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent
                .reply(Message::user().with_text("/goal"), session_config, None)
                .await?;
            tokio::pin!(reply_stream);
            while let Some(event) = reply_stream.next().await {
                let _ = event?;
            }

            assert_eq!(
                provider.call_count.load(Ordering::SeqCst),
                0,
                "Querying the goal should not start an agent turn"
            );

            Ok(())
        }
    }

    mod cumulative_token_tests {
        use super::*;
        use async_trait::async_trait;
        use gosling::agents::{AgentConfig, SessionConfig};
        use gosling::config::permission::PermissionManager;
        use gosling::config::GoslingMode;
        use gosling::conversation::message::Message;
        use gosling::providers::base::{stream_from_single_message, MessageStream, Provider};
        use gosling::session::session_manager::SessionType;
        use gosling::session::SessionManager;
        use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
        use gosling_providers::errors::ProviderError;
        use gosling_providers::model::ModelConfig;
        use rmcp::model::Tool;
        use std::path::PathBuf;
        use std::sync::Arc;

        struct FixedUsageProvider {
            input_tokens: i32,
            output_tokens: i32,
        }

        #[async_trait]
        impl Provider for FixedUsageProvider {
            async fn stream(
                &self,
                _model_config: &ModelConfig,
                _system_prompt: &str,
                _messages: &[Message],
                _tools: &[Tool],
            ) -> Result<MessageStream, ProviderError> {
                let total = self.input_tokens + self.output_tokens;
                let usage = ProviderUsage::new(
                    "mock-model".to_string(),
                    Usage::new(
                        Some(self.input_tokens),
                        Some(self.output_tokens),
                        Some(total),
                    ),
                );
                let message = Message::assistant().with_text("Hello");
                Ok(stream_from_single_message(message, usage))
            }

            fn get_name(&self) -> &str {
                "fixed-usage-mock"
            }
        }

        async fn run_turn(agent: &Agent, session_id: &str, text: &str) -> Result<()> {
            let session_config = SessionConfig {
                id: session_id.to_string(),
                max_turns: Some(1),
                compacted_context: false,
                tail_limit: None,
            };
            let stream = agent
                .reply(Message::user().with_text(text), session_config, None)
                .await?;
            tokio::pin!(stream);
            while let Some(event) = stream.next().await {
                let _ = event?;
            }
            Ok(())
        }

        #[tokio::test]
        async fn test_accumulated_total_tokens_across_multiple_turns() -> Result<()> {
            let temp_dir = tempfile::tempdir()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
            let config = AgentConfig::new(
                session_manager.clone(),
                PermissionManager::instance(),
                GoslingMode::Auto,
                true,
                GoslingPlatform::GoslingCli,
            );
            let agent = Agent::with_config(config);
            let provider = Arc::new(FixedUsageProvider {
                input_tokens: 10,
                output_tokens: 5,
            });

            let session = session_manager
                .create_session(
                    PathBuf::default(),
                    "cumulative-token-test".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;

            let session_id = session.id.clone();
            agent
                .update_provider(
                    provider.clone(),
                    ModelConfig::new("mock-model"),
                    &session_id,
                )
                .await?;

            run_turn(&agent, &session_id, "Turn 1").await?;
            let after_1 = session_manager.get_session(&session_id, false).await?;
            assert_eq!(after_1.accumulated_usage.total_tokens, Some(15));

            run_turn(&agent, &session_id, "Turn 2").await?;
            let after_2 = session_manager.get_session(&session_id, false).await?;
            assert_eq!(after_2.accumulated_usage.total_tokens, Some(30));
            assert_eq!(after_2.usage.total_tokens, Some(15));

            Ok(())
        }
    }

    mod frontend_extension_tests {
        use super::*;
        use gosling::agents::{AgentConfig, ExtensionConfig};
        use gosling::config::permission::PermissionManager;
        use gosling::config::GoslingMode;
        use gosling::session::session_manager::SessionType;
        use gosling::session::{
            EnabledExtensionsState, ExtensionData, ExtensionState, SessionManager,
        };
        use rmcp::model::Tool;
        use rmcp::object;
        use tempfile::TempDir;

        fn frontend_extension_with_tool(name: &str, tool_name: &str) -> ExtensionConfig {
            ExtensionConfig::Frontend {
                name: name.to_string(),
                description: format!("Frontend test extension {name}"),
                tools: vec![Tool::new(
                    tool_name.to_string(),
                    format!("Run {tool_name} from the frontend"),
                    object!({
                        "type": "object",
                        "properties": {
                            "message": { "type": "string" }
                        },
                        "required": ["message"]
                    }),
                )],
                instructions: Some(format!("Use the {tool_name} tool.")),
                bundled: None,
                available_tools: vec![],
            }
        }

        fn frontend_extension() -> ExtensionConfig {
            frontend_extension_with_tool("frontend-e2e", "frontend__echo")
        }

        #[tokio::test]
        async fn test_frontend_extensions_are_persisted_listed_and_removed() {
            let temp_dir = TempDir::new().unwrap();
            let data_dir = temp_dir.path().to_path_buf();
            let session_manager = Arc::new(SessionManager::new(data_dir.clone()));
            let permission_manager = Arc::new(PermissionManager::new(data_dir));
            let agent = Agent::with_config(AgentConfig::new(
                session_manager.clone(),
                permission_manager,
                GoslingMode::default(),
                false,
                GoslingPlatform::GoslingDesktop,
            ));

            let session = session_manager
                .create_session(
                    std::env::current_dir().unwrap(),
                    "frontend-extension-test".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await
                .unwrap();

            agent
                .add_extension(frontend_extension(), &session.id)
                .await
                .unwrap();

            let listed_tools = agent.list_tools(&session.id, None).await.unwrap();
            assert!(listed_tools
                .iter()
                .any(|tool| tool.name == "frontend__echo"));

            let filtered_tools = agent
                .list_tools(&session.id, Some("frontend-e2e".to_string()))
                .await
                .unwrap();
            assert_eq!(filtered_tools.len(), 1);
            assert_eq!(filtered_tools[0].name, "frontend__echo");

            let extension_names = agent.list_extensions().await;
            assert!(extension_names.iter().any(|name| name == "frontend-e2e"));

            let persisted_session = session_manager
                .get_session(&session.id, false)
                .await
                .unwrap();
            let persisted_extensions =
                EnabledExtensionsState::from_extension_data(&persisted_session.extension_data)
                    .unwrap()
                    .extensions;
            assert!(persisted_extensions
                .iter()
                .any(|extension| extension.name() == "frontend-e2e"));

            agent
                .remove_extension("frontend-e2e", &session.id)
                .await
                .unwrap();

            let listed_tools = agent.list_tools(&session.id, None).await.unwrap();
            assert!(!listed_tools
                .iter()
                .any(|tool| tool.name == "frontend__echo"));

            let persisted_session = session_manager
                .get_session(&session.id, false)
                .await
                .unwrap();
            let persisted_extensions =
                EnabledExtensionsState::from_extension_data(&persisted_session.extension_data)
                    .unwrap()
                    .extensions;
            assert!(persisted_extensions
                .iter()
                .all(|extension| extension.name() != "frontend-e2e"));
        }

        #[tokio::test]
        async fn test_concurrent_frontend_session_load_keeps_all_tools() {
            let temp_dir = TempDir::new().unwrap();
            let data_dir = temp_dir.path().to_path_buf();
            let session_manager = Arc::new(SessionManager::new(data_dir.clone()));
            let permission_manager = Arc::new(PermissionManager::new(data_dir));
            let agent = Arc::new(Agent::with_config(AgentConfig::new(
                session_manager.clone(),
                permission_manager,
                GoslingMode::default(),
                false,
                GoslingPlatform::GoslingDesktop,
            )));

            let session = session_manager
                .create_session(
                    std::env::current_dir().unwrap(),
                    "frontend-extension-load-test".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await
                .unwrap();

            let expected_tools = (0..12)
                .map(|index| format!("frontend__tool_{index}"))
                .collect::<Vec<_>>();
            let extensions = expected_tools
                .iter()
                .enumerate()
                .map(|(index, tool_name)| {
                    frontend_extension_with_tool(&format!("frontend-{index}"), tool_name)
                })
                .collect::<Vec<_>>();

            let mut extension_data = ExtensionData::new();
            EnabledExtensionsState::new(extensions)
                .to_extension_data(&mut extension_data)
                .unwrap();
            session_manager
                .update(&session.id)
                .extension_data(extension_data)
                .apply()
                .await
                .unwrap();

            let session = session_manager
                .get_session(&session.id, false)
                .await
                .unwrap();
            let load_results = agent.load_extensions_from_session(&session).await;
            assert!(
                load_results.iter().all(|result| result.success),
                "failed to load frontend extensions: {load_results:?}",
            );

            let listed_tools = agent.list_tools(&session.id, None).await.unwrap();
            for tool_name in expected_tools {
                assert!(
                    listed_tools.iter().any(|tool| tool.name == tool_name),
                    "expected listed frontend tool {tool_name}",
                );
                assert!(
                    agent.is_frontend_tool(&tool_name).await,
                    "expected frontend dispatch state for {tool_name}",
                );
            }
        }
    }

    // A provider stream that dies partway through used to end the turn with
    // "Please resend your message to try again", discarding the work. It is now
    // re-issued — but only while none of its tool calls have run, since
    // replaying those could repeat a side effect.
    #[cfg(test)]
    mod mid_stream_retry_tests {
        use super::*;
        use async_trait::async_trait;
        use gosling::agents::{
            AgentConfig, GoslingPlatform, ProviderFailoverConfig, SessionConfig,
        };
        use gosling::config::permission::PermissionManager;
        use gosling::config::GoslingMode;
        use gosling::conversation::message::{Message, MessageContent};
        use gosling::providers::base::{MessageStream, Provider, ProviderDef, ProviderMetadata};
        use gosling::session::session_manager::{SessionManager, SessionType};
        use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
        use gosling_providers::errors::ProviderError;
        use gosling_providers::model::ModelConfig;
        use rmcp::model::{CallToolRequestParams, Tool};
        use rmcp::object;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;

        const USER_TEXT: &str = "Hello";
        const PARTIAL_TEXT: &str = "half an answer that never arriv";
        const FINAL_TEXT: &str = "the whole answer";
        const FALLBACK_TEXT: &str = "the fallback answer";

        /// First call streams `PARTIAL_TEXT` (optionally preceded by a tool call)
        /// and then fails; later calls answer normally.
        struct InterruptedStreamProvider {
            calls: AtomicUsize,
            /// What each agent turn was asked to answer, so a test can tell a
            /// replay of the same request from a continuation past a tool.
            prompts: Mutex<Vec<String>>,
            call_tool_first: bool,
            failures_before_success: usize,
        }

        impl InterruptedStreamProvider {
            fn new(call_tool_first: bool) -> Self {
                Self {
                    calls: AtomicUsize::new(0),
                    prompts: Mutex::new(Vec::new()),
                    call_tool_first,
                    failures_before_success: 1,
                }
            }

            fn with_failures(call_tool_first: bool, failures_before_success: usize) -> Self {
                Self {
                    calls: AtomicUsize::new(0),
                    prompts: Mutex::new(Vec::new()),
                    call_tool_first,
                    failures_before_success,
                }
            }
        }

        fn mock_usage() -> ProviderUsage {
            ProviderUsage::new(
                "mock-model".to_string(),
                Usage::new(Some(10), Some(5), Some(15)),
            )
        }

        impl gosling::providers::base::ProviderDescriptor for InterruptedStreamProvider {
            fn metadata() -> ProviderMetadata {
                ProviderMetadata {
                    name: "mock-interrupted".to_string(),
                    display_name: "Mock Interrupted Provider".to_string(),
                    description: "Mock provider whose first stream dies mid-response".to_string(),
                    default_model: "mock-model".to_string(),
                    known_models: vec![],
                    model_doc_link: "".to_string(),
                    config_keys: vec![],
                    setup_steps: vec![],
                    model_selection_hint: None,
                    fast_model: None,
                }
            }
        }

        impl ProviderDef for InterruptedStreamProvider {
            type Provider = Self;

            fn from_env(
                _extensions: Vec<gosling::config::ExtensionConfig>,
                _tls_config: Option<gosling::providers::api_client::TlsConfig>,
            ) -> futures::future::BoxFuture<'static, anyhow::Result<Self>> {
                Box::pin(async { Ok(Self::new(false)) })
            }
        }

        #[async_trait]
        impl Provider for InterruptedStreamProvider {
            async fn stream(
                &self,
                _model_config: &ModelConfig,
                _system_prompt: &str,
                messages: &[Message],
                _tools: &[Tool],
            ) -> Result<MessageStream, ProviderError> {
                // The agent turn is the only call ending on the user's message;
                // session naming and summarization wrap it in a larger prompt
                // and must not consume an attempt.
                let is_agent_turn = messages
                    .iter()
                    .any(|message| message.as_concat_text().trim_end().ends_with(USER_TEXT));
                if !is_agent_turn {
                    return Ok(Box::pin(futures::stream::once(async {
                        Ok((
                            Some(Message::assistant().with_text("aside")),
                            Some(mock_usage()),
                        ))
                    })));
                }

                self.prompts.lock().unwrap().push(
                    messages
                        .iter()
                        .map(|message| {
                            let parts: Vec<String> = message
                                .content
                                .iter()
                                .map(|content| match content {
                                    MessageContent::ToolRequest(request) => {
                                        format!("tool_request:{}", request.id)
                                    }
                                    MessageContent::ToolResponse(response) => {
                                        format!("tool_response:{}", response.id)
                                    }
                                    _ => message.as_concat_text(),
                                })
                                .collect();
                            format!("{:?}[{}]", message.role, parts.join(","))
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                );

                if self.calls.fetch_add(1, Ordering::SeqCst) >= self.failures_before_success {
                    return Ok(Box::pin(futures::stream::once(async {
                        Ok((
                            Some(Message::assistant().with_text(FINAL_TEXT)),
                            Some(mock_usage()),
                        ))
                    })));
                }

                let mut items: Vec<
                    Result<(Option<Message>, Option<ProviderUsage>), ProviderError>,
                > = Vec::new();
                if self.call_tool_first {
                    let tool_call = CallToolRequestParams::new("test_tool")
                        .with_arguments(object!({"param": "value"}));
                    items.push(Ok((
                        Some(Message::assistant().with_tool_request("call_123", Ok(tool_call))),
                        Some(mock_usage()),
                    )));
                }
                items.push(Ok((
                    Some(Message::assistant().with_text(PARTIAL_TEXT)),
                    Some(mock_usage()),
                )));
                items.push(Err(ProviderError::NetworkError(
                    "Stream decode error: error decoding response body".to_string(),
                )));

                Ok(Box::pin(futures::stream::iter(items)))
            }

            fn get_name(&self) -> &str {
                "mock-interrupted"
            }
        }

        struct FallbackProvider {
            calls: AtomicUsize,
            prompts: Mutex<Vec<String>>,
        }

        impl FallbackProvider {
            fn new() -> Self {
                Self {
                    calls: AtomicUsize::new(0),
                    prompts: Mutex::new(Vec::new()),
                }
            }
        }

        #[async_trait]
        impl Provider for FallbackProvider {
            async fn stream(
                &self,
                _model_config: &ModelConfig,
                _system_prompt: &str,
                messages: &[Message],
                _tools: &[Tool],
            ) -> Result<MessageStream, ProviderError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.prompts.lock().unwrap().push(
                    messages
                        .iter()
                        .map(Message::as_concat_text)
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
                Ok(Box::pin(futures::stream::once(async {
                    Ok((
                        Some(Message::assistant().with_text(FALLBACK_TEXT)),
                        Some(mock_usage()),
                    ))
                })))
            }

            fn get_name(&self) -> &str {
                "mock-fallback"
            }
        }

        struct ReplyOutcome {
            texts: Vec<String>,
            notifications: Vec<String>,
            prompts: Vec<String>,
            persisted: Vec<String>,
            terminal_errors: Vec<String>,
            primary_calls: usize,
            fallback_calls: usize,
            fallback_prompts: Vec<String>,
            persisted_provider: Option<String>,
            persisted_model: Option<String>,
        }

        async fn run_reply(call_tool_first: bool, name: &str) -> Result<ReplyOutcome> {
            run_reply_with_failures(call_tool_first, name, 1).await
        }

        async fn run_reply_with_failures(
            call_tool_first: bool,
            name: &str,
            failures_before_success: usize,
        ) -> Result<ReplyOutcome> {
            let temp_dir = tempfile::tempdir()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().join("data")));
            let permission_manager =
                Arc::new(PermissionManager::new(temp_dir.path().join("config")));
            let fallback = Arc::new(FallbackProvider::new());
            let agent = Agent::with_config(
                AgentConfig::new(
                    session_manager,
                    permission_manager,
                    GoslingMode::default(),
                    true,
                    GoslingPlatform::GoslingCli,
                )
                .with_provider_failover(ProviderFailoverConfig::new(
                    fallback.clone(),
                    ModelConfig::new("fallback-model"),
                )),
            );
            let provider = Arc::new(InterruptedStreamProvider::with_failures(
                call_tool_first,
                failures_before_success,
            ));

            let session = agent
                .config
                .session_manager
                .create_session(
                    PathBuf::default(),
                    name.to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;

            agent
                .update_provider(
                    provider.clone(),
                    ModelConfig::new("mock-model"),
                    &session.id,
                )
                .await?;

            let session_config = SessionConfig {
                id: session.id.clone(),
                max_turns: Some(4),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent
                .reply(Message::user().with_text(USER_TEXT), session_config, None)
                .await?;
            tokio::pin!(reply_stream);

            let mut texts = Vec::new();
            let mut notifications = Vec::new();
            let mut terminal_errors = Vec::new();
            while let Some(event) = reply_stream.next().await {
                match event? {
                    AgentEvent::Message(message) => {
                        if let Some(MessageContent::ActionRequired(action)) =
                            message.content.first()
                        {
                            if let gosling::conversation::message::ActionRequiredData::ToolConfirmation { id, .. } = &action.data {
                                agent.handle_confirmation(
                                    id.clone(),
                                    gosling::permission::PermissionConfirmation {
                                        principal_type: gosling::permission::permission_confirmation::PrincipalType::Tool,
                                        permission: gosling::permission::Permission::AllowOnce,
                                    },
                                ).await;
                            }
                        }
                        if let Some(error) = message.metadata.terminal_error.clone() {
                            terminal_errors.push(error);
                        }
                        notifications.extend(message.content.iter().filter_map(|content| {
                            content
                                .as_system_notification()
                                .map(|notification| notification.msg.clone())
                        }));
                        texts.push(message.as_concat_text());
                    }
                    AgentEvent::Usage(_)
                    | AgentEvent::ContextUsage(_)
                    | AgentEvent::McpNotification(_)
                    | AgentEvent::HistoryReplaced(_) => {}
                }
            }

            let persisted_session = agent
                .config
                .session_manager
                .get_session(&session.id, true)
                .await?;
            let persisted_provider = persisted_session.provider_name.clone();
            let persisted_model = persisted_session
                .model_config
                .as_ref()
                .map(|model| model.model_name.clone());
            let persisted = persisted_session
                .conversation
                .map(|conversation| {
                    conversation
                        .messages()
                        .iter()
                        .map(|message| message.as_concat_text())
                        .collect()
                })
                .unwrap_or_default();

            let prompts = provider.prompts.lock().unwrap().clone();
            let primary_calls = provider.calls.load(Ordering::SeqCst);
            let fallback_calls = fallback.calls.load(Ordering::SeqCst);
            let fallback_prompts = fallback.prompts.lock().unwrap().clone();
            Ok(ReplyOutcome {
                texts,
                notifications,
                prompts,
                persisted,
                terminal_errors,
                primary_calls,
                fallback_calls,
                fallback_prompts,
                persisted_provider,
                persisted_model,
            })
        }

        #[tokio::test]
        async fn a_stream_that_dies_before_any_tool_ran_is_re_issued() -> Result<()> {
            let outcome = run_reply(false, "mid-stream-retry").await?;

            assert_eq!(
                outcome.prompts.len(),
                2,
                "the interrupted stream should have been re-issued once"
            );
            assert!(
                !outcome.prompts[1].contains(PARTIAL_TEXT),
                "the retry must ask the same question again, not one carrying the                  half-written answer: {}",
                outcome.prompts[1]
            );
            assert!(
                outcome.texts.iter().any(|text| text.contains(FINAL_TEXT)),
                "expected the retry's answer, got {:?}",
                outcome.texts
            );
            assert!(
                !outcome
                    .texts
                    .iter()
                    .any(|text| text.contains("Please resend your message")),
                "the turn should not have ended on the user, got {:?}",
                outcome.texts
            );
            assert!(
                !outcome
                    .persisted
                    .iter()
                    .any(|text| text.contains(PARTIAL_TEXT)),
                "the rolled-back partial answer should not survive in the session, got {:?}",
                outcome.persisted
            );
            assert_eq!(outcome.fallback_calls, 0);

            Ok(())
        }

        #[tokio::test]
        async fn a_stream_that_dies_after_a_tool_ran_is_not_replayed() -> Result<()> {
            let outcome = run_reply(true, "mid-stream-no-retry").await?;

            // The turn still moves on — there is a tool result to report — but it
            // moves *forward*: the second call carries the tool's response instead
            // of replaying the request that produced the tool call.
            assert!(
                outcome.prompts[1].contains("tool_response:call_123"),
                "expected a continuation carrying the tool's result, got {:?}",
                outcome.prompts
            );
            assert!(
                outcome.prompts[1..]
                    .iter()
                    .all(|prompt| prompt != &outcome.prompts[0]),
                "replaying the identical request would re-run the tool: {:?}",
                outcome.prompts
            );
            // The turn is not over, so the notice must not tell the user to act,
            // and must not mark the message terminal — that would fail a
            // non-interactive run that went on to finish its work.
            assert!(
                outcome
                    .texts
                    .iter()
                    .any(|text| text.contains("Continuing with the tool results already collected")),
                "expected a notice that the agent is carrying on, got {:?}",
                outcome.texts
            );
            assert!(
                !outcome
                    .texts
                    .iter()
                    .any(|text| text.contains("Please resend your message")),
                "the user has nothing to resend while the agent keeps working: {:?}",
                outcome.texts
            );
            assert!(
                outcome.terminal_errors.is_empty(),
                "a recovered turn must not be reported as terminal, got {:?}",
                outcome.terminal_errors
            );
            assert_eq!(outcome.fallback_calls, 0);

            Ok(())
        }

        /// Fails while establishing the stream, as a provider does once its own
        /// `with_retry` budget for a 429 or connect error is exhausted.
        struct SetupFailureProvider {
            agent_turn_calls: AtomicUsize,
            error: ProviderError,
        }

        #[async_trait]
        impl Provider for SetupFailureProvider {
            async fn stream(
                &self,
                _model_config: &ModelConfig,
                _system_prompt: &str,
                messages: &[Message],
                _tools: &[Tool],
            ) -> Result<MessageStream, ProviderError> {
                let is_agent_turn = messages
                    .iter()
                    .any(|message| message.as_concat_text().trim_end().ends_with(USER_TEXT));
                if is_agent_turn {
                    self.agent_turn_calls.fetch_add(1, Ordering::SeqCst);
                }
                Err(self.error.clone())
            }

            fn get_name(&self) -> &str {
                "mock-setup-failure"
            }
        }

        // GSL-PT-20260912-B-2: provider retries were nested inside the agent's
        // mid-stream retries (16 requests for one 429 turn), each labelled
        // "The model's response was interrupted".
        #[tokio::test]
        async fn a_stream_that_fails_to_start_is_not_re_issued_by_the_agent() -> Result<()> {
            let temp_dir = tempfile::tempdir()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().join("data")));
            let permission_manager =
                Arc::new(PermissionManager::new(temp_dir.path().join("config")));
            let agent = Agent::with_config(AgentConfig::new(
                session_manager,
                permission_manager,
                GoslingMode::default(),
                true,
                GoslingPlatform::GoslingCli,
            ));
            let provider = Arc::new(SetupFailureProvider {
                agent_turn_calls: AtomicUsize::new(0),
                error: ProviderError::RateLimitExceeded {
                    details: "too many requests".to_string(),
                    retry_delay: None,
                },
            });
            let session = agent
                .config
                .session_manager
                .create_session(
                    PathBuf::default(),
                    "stream-setup-failure".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;
            agent
                .update_provider(
                    provider.clone(),
                    ModelConfig::new("mock-model"),
                    &session.id,
                )
                .await?;
            let session_config = SessionConfig {
                id: session.id.clone(),
                max_turns: Some(4),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent
                .reply(Message::user().with_text(USER_TEXT), session_config, None)
                .await?;
            tokio::pin!(reply_stream);
            let mut texts = Vec::new();
            let mut terminal_errors = Vec::new();
            while let Some(event) = reply_stream.next().await {
                if let AgentEvent::Message(message) = event? {
                    terminal_errors.extend(message.metadata.terminal_error.clone());
                    texts.extend(message.content.iter().filter_map(|content| {
                        content
                            .as_system_notification()
                            .map(|notification| notification.msg.clone())
                    }));
                    texts.push(message.as_concat_text());
                }
            }

            assert_eq!(provider.agent_turn_calls.load(Ordering::SeqCst), 1);
            assert!(
                !texts.iter().any(|text| text.contains("interrupted")),
                "a request that never started must not be reported as interrupted: {texts:?}"
            );
            assert!(
                texts
                    .iter()
                    .any(|text| text.contains("Rate limit exceeded")),
                "{texts:?}"
            );
            assert_eq!(terminal_errors.len(), 1, "{terminal_errors:?}");

            Ok(())
        }

        // GSL-PT-20260912-B-4: the last interrupted attempt was stored as a
        // normal reply and the error notice as agent-visible assistant text, so
        // the next request replayed "partial + Network error ... resend".
        #[tokio::test]
        async fn an_interrupted_reply_that_ends_the_turn_is_not_replayed_to_the_model() -> Result<()>
        {
            let temp_dir = tempfile::tempdir()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().join("data")));
            let permission_manager =
                Arc::new(PermissionManager::new(temp_dir.path().join("config")));
            let agent = Agent::with_config(AgentConfig::new(
                session_manager,
                permission_manager,
                GoslingMode::default(),
                true,
                GoslingPlatform::GoslingCli,
            ));
            let provider = Arc::new(InterruptedStreamProvider::with_failures(false, usize::MAX));
            let session = agent
                .config
                .session_manager
                .create_session(
                    PathBuf::default(),
                    "interrupted-terminal".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;
            agent
                .update_provider(
                    provider.clone(),
                    ModelConfig::new("mock-model"),
                    &session.id,
                )
                .await?;
            let session_config = SessionConfig {
                id: session.id.clone(),
                max_turns: Some(4),
                compacted_context: false,
                tail_limit: None,
            };

            let reply_stream = agent
                .reply(Message::user().with_text(USER_TEXT), session_config, None)
                .await?;
            tokio::pin!(reply_stream);
            let mut terminal_errors = Vec::new();
            while let Some(event) = reply_stream.next().await {
                if let AgentEvent::Message(message) = event? {
                    terminal_errors.extend(message.metadata.terminal_error.clone());
                }
            }

            assert_eq!(provider.calls.load(Ordering::SeqCst), 4);
            assert_eq!(terminal_errors.len(), 1, "{terminal_errors:?}");
            let stored = agent
                .config
                .session_manager
                .get_session(&session.id, true)
                .await?
                .conversation
                .expect("session has a conversation");
            let agent_visible: Vec<String> = stored
                .messages()
                .iter()
                .filter(|message| message.is_agent_visible())
                .map(Message::as_concat_text)
                .collect();
            assert_eq!(
                agent_visible,
                vec![
                    USER_TEXT.to_string(),
                    "Run ended by a provider error before completion.".to_string()
                ]
            );
            let user_visible: Vec<String> = stored
                .messages()
                .iter()
                .filter(|message| message.is_user_visible())
                .map(Message::as_concat_text)
                .collect();
            assert!(
                user_visible.iter().any(|text| text.contains(PARTIAL_TEXT)),
                "{user_visible:?}"
            );
            assert!(
                user_visible
                    .iter()
                    .any(|text| text.contains("Please resend your message")),
                "{user_visible:?}"
            );

            Ok(())
        }

        #[tokio::test]
        async fn unavailable_model_switches_to_the_configured_turn_local_fallback() -> Result<()> {
            let temp_dir = tempfile::tempdir()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().join("data")));
            let permission_manager =
                Arc::new(PermissionManager::new(temp_dir.path().join("config")));
            let fallback = Arc::new(FallbackProvider::new());
            let agent = Agent::with_config(
                AgentConfig::new(
                    session_manager,
                    permission_manager,
                    GoslingMode::default(),
                    true,
                    GoslingPlatform::GoslingCli,
                )
                .with_provider_failover(ProviderFailoverConfig::new(
                    fallback.clone(),
                    ModelConfig::new("fallback-model"),
                )),
            );
            let provider = Arc::new(SetupFailureProvider {
                agent_turn_calls: AtomicUsize::new(0),
                error: ProviderError::RequestFailed(
                    "Bad request (400): The 'gpt-5.4' model is not supported when using Codex with a ChatGPT account."
                        .to_string(),
                ),
            });
            let session = agent
                .config
                .session_manager
                .create_session(
                    PathBuf::default(),
                    "unavailable-model-failover".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;
            agent
                .update_provider(provider.clone(), ModelConfig::new("gpt-5.4"), &session.id)
                .await?;

            let reply_stream = agent
                .reply(
                    Message::user().with_text(USER_TEXT),
                    SessionConfig {
                        id: session.id.clone(),
                        max_turns: Some(4),
                        compacted_context: false,
                        tail_limit: None,
                    },
                    None,
                )
                .await?;
            tokio::pin!(reply_stream);
            let mut texts = Vec::new();
            let mut notifications = Vec::new();
            let mut terminal_errors = Vec::new();
            while let Some(event) = reply_stream.next().await {
                if let AgentEvent::Message(message) = event? {
                    notifications.extend(message.content.iter().filter_map(|content| {
                        content
                            .as_system_notification()
                            .map(|notification| notification.msg.clone())
                    }));
                    texts.push(message.as_concat_text());
                    terminal_errors.extend(message.metadata.terminal_error);
                }
            }

            assert_eq!(provider.agent_turn_calls.load(Ordering::SeqCst), 1);
            assert_eq!(fallback.calls.load(Ordering::SeqCst), 1);
            assert!(texts.iter().any(|text| text == FALLBACK_TEXT), "{texts:?}");
            assert!(notifications.iter().any(|text| {
                text.contains("Continuing this turn from the last checkpoint")
                    && text.contains("mock-fallback / fallback-model")
            }));
            assert!(terminal_errors.is_empty(), "{terminal_errors:?}");

            let persisted = agent
                .config
                .session_manager
                .get_session(&session.id, false)
                .await?;
            assert_eq!(
                persisted.provider_name.as_deref(),
                Some("mock-setup-failure")
            );
            assert_eq!(
                persisted
                    .model_config
                    .as_ref()
                    .map(|model| model.model_name.as_str()),
                Some("gpt-5.4")
            );

            Ok(())
        }

        #[tokio::test]
        async fn exhausted_transient_retries_switch_to_the_turn_local_fallback() -> Result<()> {
            let outcome = run_reply_with_failures(false, "provider-failover", usize::MAX).await?;

            assert_eq!(outcome.primary_calls, 4);
            assert_eq!(outcome.fallback_calls, 1);
            assert!(outcome
                .fallback_prompts
                .iter()
                .all(|prompt| !prompt.contains(PARTIAL_TEXT)));
            assert!(outcome.texts.iter().any(|text| text == FALLBACK_TEXT));
            assert!(outcome.notifications.iter().any(|text| {
                text.contains("Continuing this turn from the last checkpoint")
                    && text.contains("mock-fallback / fallback-model")
            }));
            assert!(!outcome
                .persisted
                .iter()
                .any(|text| text.contains(PARTIAL_TEXT)));
            assert!(outcome.terminal_errors.is_empty());
            assert_eq!(
                outcome.persisted_provider.as_deref(),
                Some("mock-interrupted")
            );
            assert_eq!(outcome.persisted_model.as_deref(), Some("mock-model"));

            Ok(())
        }
    }

    mod reused_provider_response_id_tests {
        use super::*;
        use async_trait::async_trait;
        use gosling::agents::{AgentConfig, SessionConfig};
        use gosling::config::permission::PermissionManager;
        use gosling::config::GoslingMode;
        use gosling::conversation::message::{Message, MessageContent};
        use gosling::providers::base::{MessageStream, Provider, ProviderDef, ProviderMetadata};
        use gosling::session::session_manager::SessionType;
        use gosling::session::SessionManager;
        use gosling_providers::errors::ProviderError;
        use gosling_providers::formats::openai::response_to_streaming_message;
        use gosling_providers::model::ModelConfig;
        use rmcp::model::{Role, Tool};
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicUsize, Ordering};

        const REUSED_ID: &str = "chatcmpl-fx";

        /// Streams OpenAI chat-completion chunks that all carry the same response id
        /// across every call, like some OpenAI-compatible local servers do.
        struct ReusedIdProvider {
            call_count: AtomicUsize,
        }

        impl gosling::providers::base::ProviderDescriptor for ReusedIdProvider {
            fn metadata() -> ProviderMetadata {
                ProviderMetadata {
                    name: "reused-id-mock".to_string(),
                    display_name: "Reused Id Mock".to_string(),
                    description: "Mock provider that reuses its response id".to_string(),
                    default_model: "mock-model".to_string(),
                    known_models: vec![],
                    model_doc_link: "".to_string(),
                    config_keys: vec![],
                    setup_steps: vec![],
                    model_selection_hint: None,
                    fast_model: None,
                }
            }
        }

        impl ProviderDef for ReusedIdProvider {
            type Provider = Self;

            fn from_env(
                _extensions: Vec<gosling::config::ExtensionConfig>,
                _tls_config: Option<gosling::providers::api_client::TlsConfig>,
            ) -> futures::future::BoxFuture<'static, anyhow::Result<Self>> {
                unimplemented!()
            }
        }

        fn chunk(delta: serde_json::Value, finish_reason: Option<&str>) -> String {
            let chunk = serde_json::json!({
                "id": REUSED_ID,
                "object": "chat.completion.chunk",
                "created": 1,
                "model": "mock-model",
                "choices": [{"index": 0, "delta": delta, "finish_reason": finish_reason}],
            });
            format!("data: {chunk}")
        }

        #[async_trait]
        impl Provider for ReusedIdProvider {
            async fn stream(
                &self,
                _model_config: &ModelConfig,
                _system_prompt: &str,
                _messages: &[Message],
                _tools: &[Tool],
            ) -> Result<MessageStream, ProviderError> {
                let call = self.call_count.fetch_add(1, Ordering::SeqCst);
                let mut lines = match call {
                    0 => vec![
                        chunk(
                            serde_json::json!({"role": "assistant", "tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "missing_tool", "arguments": "{}"}
                            }]}),
                            None,
                        ),
                        chunk(serde_json::json!({}), Some("tool_calls")),
                    ],
                    _ => {
                        let text = format!("reply {call}");
                        vec![
                            chunk(
                                serde_json::json!({"role": "assistant", "content": text}),
                                None,
                            ),
                            chunk(serde_json::json!({}), Some("stop")),
                        ]
                    }
                };
                lines.push("data: [DONE]".to_string());
                let stream =
                    response_to_streaming_message(futures::stream::iter(lines.into_iter().map(Ok)))
                        .map(|item| item.map_err(ProviderError::stream_decode_error));
                Ok(Box::pin(stream))
            }

            fn get_name(&self) -> &str {
                "reused-id-mock"
            }
        }

        async fn run_turn(agent: &Agent, session_id: &str, prompt: &str) -> Result<()> {
            let session_config = SessionConfig {
                id: session_id.to_string(),
                max_turns: Some(3),
                compacted_context: false,
                tail_limit: None,
            };
            let reply_stream = agent
                .reply(Message::user().with_text(prompt), session_config, None)
                .await?;
            tokio::pin!(reply_stream);
            while let Some(event) = reply_stream.next().await {
                event?;
            }
            Ok(())
        }

        #[tokio::test]
        async fn reused_provider_response_id_does_not_overwrite_earlier_assistant_messages(
        ) -> Result<()> {
            let temp_dir = tempfile::tempdir()?;
            let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
            let agent = Agent::with_config(AgentConfig::new(
                session_manager.clone(),
                PermissionManager::instance(),
                GoslingMode::Auto,
                true,
                GoslingPlatform::GoslingCli,
            ));
            let session = session_manager
                .create_session(
                    PathBuf::default(),
                    "reused-id".to_string(),
                    SessionType::Hidden,
                    GoslingMode::default(),
                )
                .await?;
            agent
                .update_provider(
                    Arc::new(ReusedIdProvider {
                        call_count: AtomicUsize::new(0),
                    }),
                    ModelConfig::new("mock-model"),
                    &session.id,
                )
                .await?;

            run_turn(&agent, &session.id, "one").await?;
            run_turn(&agent, &session.id, "two").await?;

            let messages = session_manager
                .get_session(&session.id, true)
                .await?
                .conversation
                .expect("should have conversation")
                .messages()
                .to_vec();
            let assistant_messages: Vec<&Message> = messages
                .iter()
                .filter(|m| m.role == Role::Assistant)
                .collect();

            assert_eq!(
                assistant_messages.len(),
                3,
                "expected tool request + reply 1 + reply 2, got {assistant_messages:#?}"
            );
            assert!(assistant_messages[0]
                .content
                .iter()
                .any(|c| matches!(c, MessageContent::ToolRequest(_))));
            assert_eq!(assistant_messages[1].as_concat_text(), "reply 1");
            assert_eq!(assistant_messages[2].as_concat_text(), "reply 2");
            assert_eq!(
                messages.iter().filter(|m| m.role == Role::User).count(),
                3,
                "expected prompt one + tool response + prompt two"
            );
            assert!(messages.iter().all(|m| m.id.as_deref() != Some(REUSED_ID)));

            Ok(())
        }
    }
}
