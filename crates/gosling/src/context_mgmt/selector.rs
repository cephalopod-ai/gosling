use super::observation::{Observation, Outcome};
use crate::conversation::message::{Message, MessageContent};
use crate::token_counter::TokenCounter;
use std::collections::HashSet;

use super::block::{ContextBlock, ContextPriority, ContextSlot};
use super::policy::{long_tool_output_threshold_for, recent_message_window_for};

fn message_estimated_tokens(msg: &Message, token_counter: &TokenCounter) -> usize {
    token_counter.count_chat_tokens("", std::slice::from_ref(msg), &[])
}

fn has_tool_content(msg: &Message) -> bool {
    msg.content.iter().any(|c| {
        matches!(
            c,
            MessageContent::ToolRequest(_) | MessageContent::ToolResponse(_)
        )
    })
}

/// Only adjacent observations of the same operation are equivalent. An
/// intervening tool or user turn can change the workspace without a Git commit.
fn align_exchanges(blocks: &mut [ContextBlock], scope: &str) {
    let mut previous: Option<(usize, Observation)> = None;
    let mut pos = 0;
    while pos < blocks.len() {
        let request = &blocks[pos].messages[0];
        let mut ids = HashSet::new();
        let mut ambiguous = false;
        for call in request
            .content
            .iter()
            .filter_map(MessageContent::as_tool_request)
        {
            ambiguous |= !ids.insert(call.id.clone());
        }
        if ids.is_empty() {
            if super::is_turn_start(request) || has_tool_content(request) {
                previous = None;
            }
            // A noncontiguous response may answer a request retained as unresolved.
            if request.is_tool_response() {
                blocks[pos].priority = ContextPriority::Required;
            }
            pos += 1;
            continue;
        }
        let start = pos;
        pos += 1;
        while pos < blocks.len() && !ids.is_empty() {
            let reply = &blocks[pos].messages[0];
            if !reply
                .content
                .iter()
                .all(|c| c.as_tool_response().is_some_and(|r| ids.contains(&r.id)))
            {
                break;
            }
            for r in reply
                .content
                .iter()
                .filter_map(MessageContent::as_tool_response)
            {
                ambiguous |= !ids.remove(&r.id);
            }
            pos += 1;
        }
        let group = &blocks[start..pos];
        if ambiguous
            || !ids.is_empty()
            || group.iter().any(|b| {
                b.priority == ContextPriority::Required
                    || b.messages[0].metadata.imported_untrusted
                    || b.messages[0].metadata.incomplete
            })
        {
            previous = None;
            for b in &mut blocks[start..pos] {
                b.priority = ContextPriority::Required;
            }
            continue;
        }
        // Session normalization can merge assistant prose into a later call.
        // Such a message can confirm an earlier result but cannot be discarded.
        let standalone = request.content.len() == 1;
        let single = if pos == start + 2 {
            let reply = &blocks[start + 1].messages[0];
            let call = request
                .content
                .iter()
                .find_map(MessageContent::as_tool_request)
                .and_then(|req| req.tool_call.as_ref().ok());
            match (call, reply.content.as_slice()) {
                (Some(call), [MessageContent::ToolResponse(resp)])
                    if matches!(
                        call.name.as_ref(),
                        "search"
                            | "read_file"
                            | "tree"
                            | "analyze"
                            | "developer__analyze"
                            | "session_read"
                            | "session_read_tool_output"
                    ) =>
                {
                    Some(Observation::new(scope, call, reply, resp))
                }
                _ => None,
            }
        } else {
            None
        };
        let summarize = group.iter().any(|b| b.priority == ContextPriority::Medium);
        if summarize {
            for b in &mut blocks[start..pos] {
                b.priority = ContextPriority::Medium;
                b.slot = ContextSlot::SummarizedToolResults;
            }
        }
        if single.as_ref().is_some_and(|r| !r.is_complete()) {
            blocks[start + 1].reason = Some("diagnostic".to_string());
        }
        if let Some(record) = single.filter(Observation::is_complete) {
            if let Some((earlier, ref old)) = previous {
                if old.operation == record.operation && old.output_digest == record.output_digest {
                    for b in &mut blocks[earlier..earlier + 2] {
                        b.priority = ContextPriority::Low;
                        b.reason = Some("duplicate_tool_output".to_string());
                    }
                }
            }
            previous = standalone.then_some((start, record));
        } else {
            previous = None;
        }
    }
}

pub fn classify_blocks(
    messages: &[Message],
    token_counter: &TokenCounter,
    context_limit: usize,
) -> Vec<ContextBlock> {
    classify_scoped(messages, token_counter, context_limit, "")
}

pub(super) fn classify_scoped(
    messages: &[Message],
    token_counter: &TokenCounter,
    context_limit: usize,
    scope: &str,
) -> Vec<ContextBlock> {
    let indexed: Vec<&Message> = messages.iter().filter(|m| m.is_agent_visible()).collect();
    if indexed.is_empty() {
        return Vec::new();
    }
    let last_pos = indexed.len() - 1;
    let required_start = (0..=last_pos)
        .rfind(|&pos| {
            !indexed[pos].metadata.steer
                && super::starts_reply(indexed[pos], indexed[..pos].last().copied())
        })
        .unwrap_or(last_pos);

    let long_tool_output_threshold = long_tool_output_threshold_for(context_limit);
    let mut blocks = Vec::with_capacity(indexed.len());
    let mut recent_window_remaining = recent_message_window_for(context_limit);

    for pos in (0..=last_pos).rev() {
        let msg = indexed[pos];
        let estimated_tokens = message_estimated_tokens(msg, token_counter);
        let is_tool_content = has_tool_content(msg);

        let (priority, slot, reason) = if pos >= required_start {
            let slot = if is_tool_content {
                ContextSlot::RecentToolResults
            } else {
                ContextSlot::RecentConversation
            };
            (ContextPriority::Required, slot, None)
        } else {
            classify_non_duplicate(
                msg,
                is_tool_content,
                estimated_tokens,
                &mut recent_window_remaining,
                long_tool_output_threshold,
            )
        };

        blocks.push(ContextBlock {
            slot,
            priority,
            messages: vec![msg.clone()],
            estimated_tokens,
            label: format!("{}#{}", slot.as_str(), pos),
            reason,
        });
    }

    blocks.reverse();
    align_exchanges(&mut blocks, scope);
    blocks
}

fn classify_non_duplicate(
    msg: &Message,
    is_tool_content: bool,
    estimated_tokens: usize,
    recent_window_remaining: &mut usize,
    long_tool_output_threshold: usize,
) -> (ContextPriority, ContextSlot, Option<String>) {
    if msg
        .content
        .iter()
        .filter_map(MessageContent::as_tool_response)
        .any(|r| super::observation::outcome(r) != Outcome::Succeeded)
    {
        let priority =
            if estimated_tokens > long_tool_output_threshold || *recent_window_remaining == 0 {
                ContextPriority::Medium
            } else {
                ContextPriority::High
            };
        *recent_window_remaining = recent_window_remaining.saturating_sub(1);
        return (
            priority,
            ContextSlot::RecentToolResults,
            Some("diagnostic".to_string()),
        );
    }

    if *recent_window_remaining > 0 {
        *recent_window_remaining -= 1;
        if is_tool_content && estimated_tokens > long_tool_output_threshold {
            return (
                ContextPriority::Medium,
                ContextSlot::SummarizedToolResults,
                Some("long_tool_output".to_string()),
            );
        }
        let slot = if is_tool_content {
            ContextSlot::RecentToolResults
        } else {
            ContextSlot::RecentConversation
        };
        return (ContextPriority::High, slot, None);
    }

    if is_tool_content {
        (
            ContextPriority::Medium,
            ContextSlot::SummarizedToolResults,
            Some("older_conversation".to_string()),
        )
    } else {
        (
            ContextPriority::Medium,
            ContextSlot::OlderConversationSummary,
            Some("older_conversation".to_string()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_mgmt::policy::{BASELINE_CONTEXT_LIMIT, RECENT_MESSAGE_WINDOW};
    use crate::token_counter::create_token_counter;
    use rmcp::model::{AnnotateAble, CallToolRequestParams};

    async fn counter() -> TokenCounter {
        create_token_counter().await.unwrap()
    }

    #[tokio::test]
    async fn ambiguous_calls_and_interrupted_rows_cannot_confirm_a_duplicate() {
        let tc = counter().await;
        let request = |id| {
            Message::assistant().with_tool_request(id, Ok(CallToolRequestParams::new("search")))
        };
        let response = |id| {
            Message::user().with_tool_response(id, Ok(rmcp::model::CallToolResult::success(vec![])))
        };
        let mut interrupted = request("second");
        interrupted.metadata.incomplete = true;
        for second in [
            interrupted,
            request("second")
                .with_tool_request("second", Ok(CallToolRequestParams::new("read_file"))),
        ] {
            let messages = [
                Message::user().with_text("look it up"),
                request("first"),
                response("first"),
                second,
                response("second"),
                Message::user().with_text("resume"),
            ];
            let blocks = classify_blocks(&messages, &tc, BASELINE_CONTEXT_LIMIT);
            assert!(blocks.iter().all(|b| b.priority != ContextPriority::Low));
            assert!(blocks[3..5]
                .iter()
                .all(|b| b.priority == ContextPriority::Required));
        }
    }

    #[tokio::test]
    async fn latest_user_message_and_tail_are_required() {
        let tc = counter().await;
        let messages = vec![
            Message::user().with_text("hello"),
            Message::assistant().with_text("hi there"),
            Message::user().with_text("what's next?"),
        ];
        let blocks = classify_blocks(&messages, &tc, BASELINE_CONTEXT_LIMIT);

        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[2].priority, ContextPriority::Required);
        assert!(blocks[2].messages[0]
            .content
            .iter()
            .any(|c| c.as_text() == Some("what's next?")));
    }

    #[tokio::test]
    async fn unresolved_tool_call_after_last_user_message_is_required() {
        let tc = counter().await;
        let messages = vec![
            Message::user().with_text("read the file"),
            Message::assistant()
                .with_tool_request("call1", Ok(CallToolRequestParams::new("read_file"))),
        ];
        let blocks = classify_blocks(&messages, &tc, BASELINE_CONTEXT_LIMIT);

        assert!(blocks
            .iter()
            .all(|b| b.priority == ContextPriority::Required));
    }

    #[tokio::test]
    async fn mid_turn_steer_keeps_the_original_prompt_and_checks_required() {
        let tc = counter().await;
        let messages = vec![
            Message::user().with_text("check this"),
            Message::assistant().with_tool_request("a", Ok(CallToolRequestParams::new("search"))),
            Message::user()
                .with_tool_response("a", Ok(rmcp::model::CallToolResult::success(vec![]))),
            Message::user().with_text("also check this").with_steer(),
        ];
        assert!(classify_blocks(&messages, &tc, BASELINE_CONTEXT_LIMIT)
            .iter()
            .all(|b| b.priority == ContextPriority::Required));
    }

    #[tokio::test]
    async fn hints_do_not_restart_a_turn_but_post_answer_nudges_do() {
        let tc = counter().await;
        let mut messages = vec![
            Message::user().with_text("check this"),
            Message::assistant().with_tool_request("a", Ok(CallToolRequestParams::new("search"))),
            Message::user()
                .with_tool_response("a", Ok(rmcp::model::CallToolResult::success(vec![]))),
            Message::user().with_text("subdirectory hints").agent_only(),
            Message::assistant().with_text("reporting progress"),
            Message::user().with_text("also check this").with_steer(),
        ];
        assert!(classify_blocks(&messages, &tc, BASELINE_CONTEXT_LIMIT)
            .iter()
            .all(|block| block.priority == ContextPriority::Required));

        messages.push(Message::assistant().with_text("finished"));
        messages.push(Message::user().with_text("goal nudge").agent_only());
        let blocks = classify_blocks(&messages, &tc, BASELINE_CONTEXT_LIMIT);
        assert_ne!(blocks[0].priority, ContextPriority::Required);
        assert_eq!(blocks.last().unwrap().priority, ContextPriority::Required);
    }

    #[tokio::test]
    async fn mixed_historical_response_stays_with_its_retained_request() {
        let tc = counter().await;
        let messages = vec![
            Message::user().with_text("look it up"),
            Message::assistant().with_tool_request("a", Ok(CallToolRequestParams::new("search"))),
            Message::user()
                .with_tool_response(
                    "a",
                    Ok(rmcp::model::CallToolResult::success(vec![
                        rmcp::model::Content::text("data ".repeat(2000)),
                    ])),
                )
                .with_text("now compare the results"),
            Message::assistant().with_text("comparing"),
            Message::user().with_text("next task"),
        ];
        let blocks = classify_blocks(&messages, &tc, BASELINE_CONTEXT_LIMIT);
        assert!(blocks[1..3]
            .iter()
            .all(|b| b.priority == ContextPriority::Required));
    }

    #[tokio::test]
    async fn duplicate_tool_output_is_low_priority() {
        let tc = counter().await;
        let messages = vec![
            Message::user().with_text("look this up twice"),
            Message::assistant()
                .with_tool_request("call1", Ok(CallToolRequestParams::new("search"))),
            Message::user().with_tool_response(
                "call1",
                Ok(rmcp::model::CallToolResult::success(vec![
                    rmcp::model::RawContent::text("same result").no_annotation(),
                ])),
            ),
            Message::assistant().with_text("let me check again"),
            Message::assistant()
                .with_tool_request("call2", Ok(CallToolRequestParams::new("search"))),
            Message::user().with_tool_response(
                "call2",
                Ok(rmcp::model::CallToolResult::success(vec![
                    rmcp::model::RawContent::text("same result").no_annotation(),
                ])),
            ),
            Message::user().with_text("thanks"),
        ];
        let blocks = classify_blocks(&messages, &tc, BASELINE_CONTEXT_LIMIT);

        let duplicate = blocks
            .iter()
            .find(|b| b.reason.as_deref() == Some("duplicate_tool_output"));
        assert!(
            duplicate.is_some(),
            "expected the earlier identical tool response to be flagged as a duplicate"
        );

        // The paired request goes down with its duplicate response so the
        // exchange is removed as a unit — never an orphaned tool call.
        let low_duplicates: Vec<_> = blocks
            .iter()
            .filter(|b| {
                b.priority == ContextPriority::Low
                    && b.reason.as_deref() == Some("duplicate_tool_output")
            })
            .collect();
        assert_eq!(low_duplicates.len(), 2, "response and its request");
        assert!(low_duplicates
            .iter()
            .any(|b| b.messages[0].content.iter().any(|c| c
                .as_tool_request()
                .map(|r| r.id == "call1")
                .unwrap_or(false))));

        // The kept (latest) exchange is untouched on both sides.
        assert!(blocks.iter().any(|b| b.priority != ContextPriority::Low
            && b.messages[0].content.iter().any(|c| c
                .as_tool_request()
                .map(|r| r.id == "call2")
                .unwrap_or(false))));
    }

    #[tokio::test]
    async fn failed_tool_attempt_retains_its_request_too() {
        let tc = counter().await;
        let messages = vec![
            Message::user().with_text("try the flaky tool"),
            Message::assistant()
                .with_tool_request("call1", Ok(CallToolRequestParams::new("flaky"))),
            Message::user().with_tool_response(
                "call1",
                Err(rmcp::model::ErrorData::new(
                    rmcp::model::ErrorCode::INTERNAL_ERROR,
                    "boom".to_string(),
                    None,
                )),
            ),
            Message::assistant().with_text("that failed, trying something else"),
            Message::user().with_text("ok, thanks"),
        ];
        let blocks = classify_blocks(&messages, &tc, BASELINE_CONTEXT_LIMIT);

        assert!(blocks[1..3]
            .iter()
            .all(|b| b.priority == ContextPriority::High));
    }

    #[tokio::test]
    async fn similar_results_from_different_commands_and_current_turn_survive() {
        let tc = counter().await;
        let mut messages = vec![Message::user().with_text("check")];
        for cmd in ["cargo check", "cargo test"] {
            messages.push(
                Message::assistant().with_tool_request(
                    cmd,
                    Ok(CallToolRequestParams::new("shell")
                        .with_arguments(rmcp::object!({"command":cmd}))),
                ),
            );
            messages.push(Message::user().with_tool_response(
                cmd,
                Ok(rmcp::model::CallToolResult::success(vec![
                    rmcp::model::Content::text("ok"),
                ])),
            ));
        }
        assert!(classify_blocks(&messages, &tc, 128000)
            .iter()
            .all(|b| b.priority == ContextPriority::Required));
        messages.push(Message::user().with_text("done"));
        assert!(classify_blocks(&messages, &tc, 128000)
            .iter()
            .all(|b| b.priority != ContextPriority::Low));
    }

    #[tokio::test]
    async fn identical_side_effects_are_never_discarded() {
        let tc = counter().await;
        let mut messages = vec![Message::user().with_text("append twice")];
        for id in ["one", "two"] {
            messages.push(
                Message::assistant().with_tool_request(
                    id,
                    Ok(CallToolRequestParams::new("shell")
                        .with_arguments(rmcp::object!({"command":"echo hi >> note"}))),
                ),
            );
            messages.push(
                Message::user()
                    .with_tool_response(id, Ok(rmcp::model::CallToolResult::success(vec![]))),
            );
        }
        messages.push(Message::user().with_text("done"));
        assert!(classify_blocks(&messages, &tc, 128000)
            .iter()
            .all(|b| b.priority != ContextPriority::Low));
    }

    #[tokio::test]
    async fn request_with_text_content_survives_paired_drop() {
        let tc = counter().await;
        let messages = vec![
            Message::user().with_text("try the flaky tool"),
            Message::assistant()
                .with_text("I'll try the flaky tool now")
                .with_tool_request("call1", Ok(CallToolRequestParams::new("flaky"))),
            Message::user().with_tool_response(
                "call1",
                Err(rmcp::model::ErrorData::new(
                    rmcp::model::ErrorCode::INTERNAL_ERROR,
                    "boom".to_string(),
                    None,
                )),
            ),
            Message::assistant().with_text("that failed"),
            Message::user().with_text("ok"),
        ];
        let blocks = classify_blocks(&messages, &tc, BASELINE_CONTEXT_LIMIT);

        let request_block = blocks
            .iter()
            .find(|b| {
                b.messages[0]
                    .content
                    .iter()
                    .any(|c| c.as_tool_request().is_some())
            })
            .unwrap();
        assert_ne!(
            request_block.priority,
            ContextPriority::Low,
            "a request message carrying real text must not be dropped wholesale"
        );
    }

    #[tokio::test]
    async fn failed_tool_attempt_is_diagnostic() {
        let tc = counter().await;
        let messages = vec![
            Message::user().with_text("try the flaky tool"),
            Message::assistant()
                .with_tool_request("call1", Ok(CallToolRequestParams::new("flaky"))),
            Message::user().with_tool_response(
                "call1",
                Err(rmcp::model::ErrorData::new(
                    rmcp::model::ErrorCode::INTERNAL_ERROR,
                    "boom".to_string(),
                    None,
                )),
            ),
            Message::assistant().with_text("that failed, trying something else"),
            Message::user().with_text("ok, thanks"),
        ];
        let blocks = classify_blocks(&messages, &tc, BASELINE_CONTEXT_LIMIT);

        let failed = blocks
            .iter()
            .find(|b| b.reason.as_deref() == Some("diagnostic"));
        assert!(failed.is_some());
    }

    #[tokio::test]
    async fn old_messages_beyond_window_are_medium_priority() {
        let tc = counter().await;
        let mut messages = Vec::new();
        for i in 0..(RECENT_MESSAGE_WINDOW + 5) {
            messages.push(Message::user().with_text(format!("turn {i}")));
            messages.push(Message::assistant().with_text(format!("reply {i}")));
        }
        messages.push(Message::user().with_text("final question"));
        let blocks = classify_blocks(&messages, &tc, BASELINE_CONTEXT_LIMIT);

        assert!(blocks.iter().any(|b| b.priority == ContextPriority::Medium
            && b.reason.as_deref() == Some("older_conversation")));
        assert!(blocks.iter().any(|b| b.priority == ContextPriority::High));
        assert_eq!(blocks.last().unwrap().priority, ContextPriority::Required);
    }

    // Deterministic sub-task: the recent-message window scales with the
    // provider's context limit, so a 200K or 1M model keeps proportionally
    // more raw conversation as `High` priority before older turns become
    // summarization candidates, instead of every model being squeezed to
    // the same fixed 10-message window.
    #[tokio::test]
    async fn recent_window_scales_with_context_limit_across_common_tiers() {
        let tc = counter().await;
        let mut messages = Vec::new();
        for i in 0..100 {
            messages.push(Message::user().with_text(format!("turn {i}")));
            messages.push(Message::assistant().with_text(format!("reply {i}")));
        }
        messages.push(Message::user().with_text("final question"));

        let high_priority_count = |context_limit: usize| {
            classify_blocks(&messages, &tc, context_limit)
                .iter()
                .filter(|b| b.priority == ContextPriority::High)
                .count()
        };

        let count_128k = high_priority_count(128_000);
        let count_200k = high_priority_count(200_000);
        let count_1m = high_priority_count(1_000_000);

        assert_eq!(count_128k, RECENT_MESSAGE_WINDOW);
        assert!(count_200k > count_128k);
        assert!(count_1m > count_200k);
    }
}
