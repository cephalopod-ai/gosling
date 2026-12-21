use super::{ContextManagerMode, ContextPacketMetadata};
use crate::conversation::message::MessageContent;
use crate::custom_requests::{
    ContextWindowBudget, ContextWindowSelection, GetContextWindowResponse,
};
use crate::session::Session;
use crate::token_counter::{TokenCounter, REPLY_PRIMER_TOKENS, TOKENS_PER_MESSAGE};
use rmcp::model::Role;

/// Keep only counts from one request. Packet metadata itself can include
/// unsummarized text and an agent can be reused by a different session.
pub(crate) struct ContextCheck {
    pub session_id: String,
    pub budget: Option<ContextWindowBudget>,
    pub selection: Option<ContextWindowSelection>,
}

pub(crate) fn selection_counts(
    mode: ContextManagerMode,
    metadata: &ContextPacketMetadata,
) -> ContextWindowSelection {
    ContextWindowSelection {
        shadow: mode == ContextManagerMode::Shadow,
        before_tokens: metadata.estimated_tokens_before,
        after_tokens: metadata.estimated_tokens_after,
        // Drops group by reason and summaries combine runs of one-message input blocks.
        dropped_blocks: metadata
            .dropped_blocks
            .iter()
            .map(|record| record.count)
            .sum(),
        summarized_blocks: metadata
            .summarized_blocks
            .iter()
            .map(|record| record.original_message_count)
            .sum(),
    }
}

pub(crate) fn saved_window(
    counter: &TokenCounter,
    session: &Session,
    omitted: usize,
) -> GetContextWindowResponse {
    let count = |tokens: i32| usize::try_from(tokens).ok();
    let mut report = GetContextWindowResponse {
        saved_messages: session.message_count,
        older_messages_omitted: omitted,
        last_request_tokens: session.last_request_tokens.and_then(count),
        session_input_tokens: session.accumulated_usage.input_tokens.and_then(count),
        session_output_tokens: session.accumulated_usage.output_tokens.and_then(count),
        ..Default::default()
    };
    let Some(history) = &session.conversation else {
        return report;
    };
    for message in history
        .messages()
        .iter()
        .filter(|m| m.metadata.agent_visible)
    {
        report.visible_messages += 1;
        for content in &message.content {
            let category = match content {
                MessageContent::ToolRequest(_) => &mut report.tool_call_tokens,
                MessageContent::ToolResponse(_) => &mut report.tool_result_tokens,
                MessageContent::Text(_) if !message.metadata.user_visible => {
                    &mut report.background_tokens
                }
                MessageContent::Text(_) if message.role == Role::User => &mut report.user_tokens,
                MessageContent::Text(_) => &mut report.assistant_tokens,
                _ => continue,
            };
            *category += counter.count_content_tokens(content);
        }
    }
    if report.visible_messages > 0 {
        report.framing_tokens = report.visible_messages * TOKENS_PER_MESSAGE + REPLY_PRIMER_TOKENS;
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_mgmt::{ContextBuildRequest, ContextManager};
    use crate::conversation::{message::Message, Conversation};
    use crate::session::{SessionManager, SessionType, MAX_SESSION_MESSAGE_PAGE_LIMIT};
    use crate::token_counter::shared_token_counter;
    use rmcp::model::{AnnotateAble, CallToolRequestParams, CallToolResult, RawContent};

    #[tokio::test]
    async fn mixed_messages_match_the_counter_without_revealing_content() {
        let counter = shared_token_counter().await.unwrap();
        let messages = vec![
            Message::user().with_text("user"),
            Message::assistant().with_text("reply").with_tool_request(
                "private-call-id",
                Ok(CallToolRequestParams::new("private-tool")),
            ),
            Message::user().with_text("follow-up").with_tool_response(
                "private-call-id",
                Ok(CallToolResult::success(vec![RawContent::text(
                    "private-result",
                )
                .no_annotation()])),
            ),
            Message::user().with_text("private-summary").agent_only(),
            Message::assistant()
                .with_text("private-display-only")
                .with_visibility(true, false),
        ];
        let expected = counter.count_chat_tokens("", &messages, &[]);
        let mut session = Session {
            message_count: messages.len(),
            conversation: Some(Conversation::new_unvalidated(messages)),
            last_request_tokens: Some(85),
            ..Default::default()
        };
        session.accumulated_usage.input_tokens = Some(120);
        session.accumulated_usage.output_tokens = Some(-1);
        let result = saved_window(&counter, &session, 0);
        assert_eq!(result.visible_messages, 4);
        assert_eq!(
            result.user_tokens,
            counter.count_tokens("user") + counter.count_tokens("follow-up")
        );
        assert_eq!(result.assistant_tokens, counter.count_tokens("reply"));
        assert_eq!(
            result.background_tokens,
            counter.count_tokens("private-summary")
        );
        assert_eq!(
            result.tool_result_tokens,
            counter.count_tokens("private-result")
        );
        assert!(result.tool_call_tokens > 0);
        assert_eq!(
            result.user_tokens
                + result.assistant_tokens
                + result.background_tokens
                + result.tool_call_tokens
                + result.tool_result_tokens
                + result.framing_tokens,
            expected
        );
        assert_eq!(result.last_request_tokens, Some(85));
        assert_eq!(result.session_input_tokens, Some(120));
        assert_eq!(result.session_output_tokens, None);
        assert!(!serde_json::to_string(&result).unwrap().contains("private-"));
    }

    #[tokio::test]
    async fn bounded_view_preserves_the_resumed_prefix_and_stored_history() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let manager = SessionManager::new(root.path().to_path_buf());
        let id = manager
            .create_session(
                root.path().to_path_buf(),
                "inspect".into(),
                SessionType::User,
                crate::config::GoslingMode::Auto,
            )
            .await?
            .id;
        let messages: Vec<_> = (0..=MAX_SESSION_MESSAGE_PAGE_LIMIT)
            .map(|i| {
                Message::user()
                    .with_text(format!("entry {i}"))
                    .with_generated_id()
            })
            .collect();
        manager
            .replace_conversation(&id, &Conversation::new_unvalidated(messages))
            .await?;
        let before = manager.get_session(&id, true).await?;
        let counter = shared_token_counter().await.map_err(anyhow::Error::msg)?;
        let (full, omitted) = manager.get_session_context_window(&id, None).await?;
        let window = saved_window(&counter, &full, omitted);
        assert_eq!(window.older_messages_omitted, 1);
        assert_eq!(window.visible_messages, MAX_SESSION_MESSAGE_PAGE_LIMIT);
        assert_eq!(window.background_tokens, 0);

        let (partial, omitted) = manager.get_session_context_window(&id, Some(2)).await?;
        let window = saved_window(&counter, &partial, omitted);
        assert_eq!(window.older_messages_omitted, before.message_count - 2);
        assert_eq!(window.visible_messages, 3);
        assert!(window.background_tokens > 0);
        let after = manager.get_session(&id, true).await?;
        assert_eq!(
            serde_json::to_value(&before)?,
            serde_json::to_value(&after)?
        );
        Ok(())
    }

    #[tokio::test]
    async fn selection_counts_distinguish_a_shadow_preview_from_applied_selection() {
        let packet = ContextManager::build(ContextBuildRequest {
            system_prompt: "private-system".into(),
            project_instructions: None,
            conversation_messages: vec![Message::user().with_text("private-message")],
            context_limit: 8192,
            reserved_response_tokens: 1024,
            retrieved_memory: vec![],
        })
        .await
        .unwrap();
        let preview = selection_counts(ContextManagerMode::Shadow, &packet.metadata);
        let applied = selection_counts(ContextManagerMode::On, &packet.metadata);
        assert!(preview.shadow);
        assert!(!applied.shadow);
        assert_eq!(applied.after_tokens, packet.metadata.estimated_tokens_after);
        assert!(!serde_json::to_string(&preview)
            .unwrap()
            .contains("private-"));
    }
}
