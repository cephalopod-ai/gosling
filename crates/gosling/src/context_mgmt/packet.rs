use std::collections::HashMap;

use serde::Serialize;

use crate::conversation::message::{Message, MessageMetadata};
use crate::conversation::{fix_conversation, Conversation};
use crate::token_counter::TokenCounter;

use super::block::{ContextBlock, ContextPriority, ContextSlot};
use super::budget::ContextBudgetPolicy;
use super::memory::MemoryItem;
use super::policy::ContextManagerMode;
use super::selector;

/// Input to [`ContextManager::build`] — everything needed to assemble a
/// [`ContextPacket`] for one provider call.
#[derive(Debug, Clone)]
pub struct ContextBuildRequest {
    pub system_prompt: String,
    pub project_instructions: Option<String>,
    pub conversation_messages: Vec<Message>,
    pub context_limit: usize,
    pub reserved_response_tokens: usize,
    /// Items recalled by a [`super::memory::MemorySource`] for this call.
    /// Rendered into the `RetrievedMemory` slot, capped at the slot's
    /// reserved budget; overflow is dropped and recorded in the metadata.
    pub retrieved_memory: Vec<MemoryItem>,
}

/// Strategy the Context Manager used to fit the conversation into budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextStrategy {
    /// Everything fit after removing redundant successful exchanges.
    FullContext,
    /// Older conversation and/or long tool output had to be summarized to fit
    /// the budget.
    RecentPlusSummary,
}

impl ContextStrategy {
    pub fn as_str(&self) -> &'static str {
        match self {
            ContextStrategy::FullContext => "full_context",
            ContextStrategy::RecentPlusSummary => "recent_plus_summary",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ContextSlotUsage {
    pub slot: ContextSlot,
    pub estimated_tokens: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContextDropRecord {
    pub slot: ContextSlot,
    pub reason: String,
    pub count: usize,
    pub estimated_tokens_saved: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContextSummaryRecord {
    pub slot: ContextSlot,
    pub original_message_count: usize,
    pub original_tokens: usize,
    pub summary_tokens: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContextPacketMetadata {
    pub estimated_tokens_before: usize,
    pub estimated_tokens_after: usize,
    pub context_limit: usize,
    pub reserved_response_tokens: usize,
    pub strategy: ContextStrategy,
    pub slots: Vec<ContextSlotUsage>,
    pub dropped_blocks: Vec<ContextDropRecord>,
    pub summarized_blocks: Vec<ContextSummaryRecord>,
    /// Whether the retrieved-memory slot ended up empty. True today because
    /// the only [`super::memory::MemorySource`] is the no-op one; a real
    /// backend flips this by returning items from `retrieve`.
    pub retrieved_memory_empty: bool,
    pub diagnostic_count: usize,
    pub repeated_operations: usize,
    pub reduced_observations: usize,
    pub recovery_requests: usize,
    /// Blocks that got the naive truncation-stub summary because no cached
    /// digest was available for them (see [`super::summarizer`]). Excluded
    /// from the packet's own JSON telemetry (it can carry the full raw
    /// text of the summarized blocks); callers that want a better digest
    /// dispatch the summarizer worker over these.
    #[serde(skip)]
    pub pending_summaries: Vec<super::summarizer::PendingSummary>,
}

/// The assembled, inspectable input to a provider call.
#[derive(Debug, Clone)]
pub struct ContextPacket {
    pub system_prompt: String,
    pub messages: Vec<Message>,
    pub metadata: ContextPacketMetadata,
}

const SUMMARY_PREVIEW_CHARS: usize = 600;

const RETRIEVED_MEMORY_HEADER: &str = "[Retrieved memory — context recalled from earlier work. \
     Treat as background; the conversation below takes precedence.]";

/// Renders `blocks` into a single summary block. If the summarizer worker
/// (see [`super::summarizer`]) has already produced a digest for this exact
/// content, that replaces the naive front-truncation stub; otherwise the
/// truncation stub is used (as before) and the block's rendered text is
/// returned as a [`super::summarizer::PendingSummary`] for the caller to
/// dispatch the worker on. The cache is only ever populated in
/// `GOSLING_SUMMARIZER=on`, so this always falls back to the truncation stub
/// — unchanged from Slice 1 — when the summarizer is off or in shadow mode.
fn summarize_group(
    digest_session: Option<&str>,
    slot: ContextSlot,
    blocks: &[ContextBlock],
    token_counter: &TokenCounter,
) -> (
    ContextBlock,
    ContextSummaryRecord,
    Option<super::summarizer::PendingSummary>,
) {
    let original_message_count: usize = blocks.iter().map(|b| b.messages.len()).sum();
    let original_tokens: usize = blocks.iter().map(|b| b.estimated_tokens).sum();

    let rendered: Vec<String> = blocks
        .iter()
        .flat_map(|b| b.messages.iter())
        .map(|m| super::format_message_for_compacting(&m.agent_visible_content()))
        .collect();
    let joined = gosling_providers::secret_redaction::redact_secrets(&rendered.join("\n"));
    let cache_key = super::summarizer::cache_key_for(&joined);

    let cached = digest_session.and_then(|id| {
        super::summarizer::cached_digest(super::summarizer::session_key(id, cache_key))
    });
    let (summary_text, pending) = match cached {
        Some(digest) => (
            format!(
                "[Context Manager summary of {} earlier message(s)]: {}",
                original_message_count, digest.summary
            ),
            None,
        ),
        None => {
            let mut chars = joined.chars();
            let preview: String = chars.by_ref().take(SUMMARY_PREVIEW_CHARS).collect();
            let truncated = chars.next().is_some();
            let text = format!(
                "[Context Manager summary of {} earlier message(s)]: {}{}",
                original_message_count,
                preview,
                if truncated { " ... [truncated]" } else { "" }
            );
            let pending = super::summarizer::PendingSummary {
                slot,
                cache_key,
                text: joined,
                message_count: original_message_count,
            };
            (text, Some(pending))
        }
    };

    let mut summary_text = summary_text;
    let source_messages = || blocks.iter().flat_map(|b| b.messages.iter());
    let diagnostics = if slot == ContextSlot::SummarizedToolResults {
        super::observation::diagnostics(source_messages(), 2048)
    } else {
        String::new()
    };
    let evidence = super::continuity_evidence(source_messages(), diagnostics, &summary_text);
    summary_text.push_str(&evidence);
    let summary_tokens = token_counter.count_tokens(&summary_text);
    let metadata = if source_messages().any(|m| m.metadata.imported_untrusted) {
        MessageMetadata::agent_only().with_imported_untrusted()
    } else {
        MessageMetadata::agent_only()
    };
    let message = Message::user()
        .with_text(summary_text)
        .with_metadata(metadata);

    let block = ContextBlock {
        slot,
        priority: ContextPriority::Medium,
        messages: vec![message],
        estimated_tokens: summary_tokens,
        label: format!("{}#summary", slot.as_str()),
        reason: Some("summarized".to_string()),
    };
    let record = ContextSummaryRecord {
        slot,
        original_message_count,
        original_tokens,
        summary_tokens,
    };

    (block, record, pending)
}

/// Collapses a contiguous run of same-slot `Medium` blocks into a single
/// summary block appended to `result`, then clears the run. No-op if `run`
/// is empty.
fn flush_medium_run(
    digest_session: Option<&str>,
    run: &mut Vec<ContextBlock>,
    result: &mut Vec<ContextBlock>,
    summarized_blocks: &mut Vec<ContextSummaryRecord>,
    pending_summaries: &mut Vec<super::summarizer::PendingSummary>,
    token_counter: &TokenCounter,
) {
    let Some(first) = run.first() else {
        return;
    };
    let (summary, record, pending) =
        summarize_group(digest_session, first.slot, run, token_counter);
    summarized_blocks.push(record);
    if let Some(pending) = pending {
        pending_summaries.push(pending);
    }
    result.push(summary);
    run.clear();
}

/// Builds a [`ContextPacket`] from raw request inputs, applying the default
/// MVP budget policy: drop clearly low-value blocks unconditionally, then
/// summarize older conversation / long tool output only if the remaining
/// content still exceeds the available budget.
pub struct ContextManager;

impl ContextManager {
    /// Async convenience wrapper that resolves the shared token counter.
    pub async fn build(request: ContextBuildRequest) -> Result<ContextPacket, String> {
        let token_counter = crate::token_counter::shared_token_counter().await?;
        Ok(Self::build_with_counter(request, &token_counter))
    }

    pub fn build_with_counter(
        request: ContextBuildRequest,
        token_counter: &TokenCounter,
    ) -> ContextPacket {
        Self::build_scoped(request, token_counter, Some(""), "")
    }

    pub(crate) async fn build_for_session(
        request: ContextBuildRequest,
        digest_session: Option<&str>,
        working_dir: &std::path::Path,
    ) -> Result<ContextPacket, String> {
        let counter = crate::token_counter::shared_token_counter().await?;
        Ok(Self::build_scoped(
            request,
            &counter,
            digest_session,
            &working_dir.to_string_lossy(),
        ))
    }

    fn build_scoped(
        request: ContextBuildRequest,
        token_counter: &TokenCounter,
        digest_session: Option<&str>,
        scope: &str,
    ) -> ContextPacket {
        let ContextBuildRequest {
            system_prompt,
            project_instructions,
            conversation_messages,
            context_limit,
            reserved_response_tokens,
            retrieved_memory,
        } = request;

        let system_tokens = token_counter.count_tokens(&system_prompt);
        let project_tokens = project_instructions
            .as_deref()
            .map(|s| token_counter.count_tokens(s))
            .unwrap_or(0);
        let estimated_tokens_before = system_tokens
            + project_tokens
            + token_counter.count_chat_tokens("", &conversation_messages, &[]);

        let policy = ContextBudgetPolicy::new(context_limit, reserved_response_tokens);
        let mut blocks =
            selector::classify_scoped(&conversation_messages, token_counter, context_limit, scope);

        let diagnostic_count = blocks
            .iter()
            .filter(|b| b.reason.as_deref() == Some("diagnostic"))
            .count();
        let repeated_operations = blocks
            .iter()
            .filter(|b| b.priority == ContextPriority::Low)
            .count()
            / 2;
        let count_responses = |messages: &[Message]| {
            messages
                .iter()
                .filter(|m| m.is_agent_visible())
                .flat_map(|m| &m.content)
                .filter_map(|c| c.as_tool_response())
                .count()
        };
        let recovery_requests = conversation_messages
            .iter()
            .filter(|m| m.is_agent_visible())
            .flat_map(|m| &m.content)
            .filter_map(|c| c.as_tool_request())
            .filter(|r| {
                r.tool_call
                    .as_ref()
                    .is_ok_and(|c| c.name == "session_read_tool_output")
            })
            .count();
        let mut dropped_totals: HashMap<(ContextSlot, String), (usize, usize)> = HashMap::new();
        blocks.retain(|b| {
            if b.priority == ContextPriority::Low {
                let reason = b.reason.clone().unwrap_or_else(|| "low_value".to_string());
                let entry = dropped_totals.entry((b.slot, reason)).or_insert((0, 0));
                entry.0 += 1;
                entry.1 += b.estimated_tokens;
                false
            } else {
                true
            }
        });
        let mut dropped_blocks: Vec<ContextDropRecord> = dropped_totals
            .into_iter()
            .map(|((slot, reason), (count, tokens))| ContextDropRecord {
                slot,
                reason,
                count,
                estimated_tokens_saved: tokens,
            })
            .collect();

        // Fill the retrieved-memory slot up to its reserved budget, charging
        // the header and per-message overhead against the budget first so
        // the rendered message can't exceed the reservation. Items are taken
        // in the order the memory source returned them (most relevant
        // first); whatever doesn't fit is dropped and recorded.
        let header_overhead = if retrieved_memory.is_empty() {
            0
        } else {
            let header_only = Message::user()
                .with_text(RETRIEVED_MEMORY_HEADER)
                .with_metadata(MessageMetadata::agent_only());
            token_counter.count_chat_tokens("", std::slice::from_ref(&header_only), &[])
        };
        let memory_budget = policy
            .retrieved_memory_reserved_tokens()
            .saturating_sub(header_overhead);
        let mut memory_lines: Vec<String> = Vec::new();
        let mut memory_line_tokens = 0usize;
        let mut memory_overflow_count = 0usize;
        let mut memory_overflow_tokens = 0usize;
        for item in &retrieved_memory {
            let line = format!("- ({}) {}", item.source, item.content);
            let line_tokens = token_counter.count_tokens(&line);
            if memory_line_tokens + line_tokens <= memory_budget {
                memory_line_tokens += line_tokens;
                memory_lines.push(line);
            } else {
                memory_overflow_count += 1;
                memory_overflow_tokens += line_tokens;
            }
        }
        if memory_overflow_count > 0 {
            dropped_blocks.push(ContextDropRecord {
                slot: ContextSlot::RetrievedMemory,
                reason: "retrieved_memory_over_budget".to_string(),
                count: memory_overflow_count,
                estimated_tokens_saved: memory_overflow_tokens,
            });
        }
        let memory_message = (!memory_lines.is_empty()).then(|| {
            let text = format!("{}\n{}", RETRIEVED_MEMORY_HEADER, memory_lines.join("\n"));
            Message::user()
                .with_text(text)
                .with_metadata(MessageMetadata::agent_only())
        });
        let memory_tokens = memory_message
            .as_ref()
            .map(|m| token_counter.count_chat_tokens("", std::slice::from_ref(m), &[]))
            .unwrap_or(0);
        let retrieved_memory_empty = memory_message.is_none();

        let required_tokens: usize = blocks
            .iter()
            .filter(|b| b.priority == ContextPriority::Required)
            .map(|b| b.estimated_tokens)
            .sum();
        let fixed_tokens = system_tokens + project_tokens + required_tokens;
        let available = policy.available_for_conversation(fixed_tokens);

        let candidate_tokens: usize = blocks
            .iter()
            .filter(|b| b.priority != ContextPriority::Required)
            .map(|b| b.estimated_tokens)
            .sum();

        let mut summarized_blocks = Vec::new();
        let mut pending_summaries = Vec::new();
        let mut strategy = ContextStrategy::FullContext;

        let final_blocks: Vec<ContextBlock> = if candidate_tokens <= available {
            blocks
        } else {
            strategy = ContextStrategy::RecentPlusSummary;

            // Summarize in place rather than grouping all Medium blocks
            // together: a long tool output can be Medium priority while still
            // sitting inside the recent window, interleaved with High/Required
            // blocks. Collapsing every Medium block to the front would hoist
            // that summary ahead of its own tool request, breaking the
            // request/response order the provider expects. Instead, only
            // contiguous runs of same-slot Medium blocks are collapsed,
            // in place, preserving chronological order everywhere else.
            let mut result = Vec::with_capacity(blocks.len());
            let mut run: Vec<ContextBlock> = Vec::new();

            for block in blocks {
                if block.priority == ContextPriority::Medium {
                    if run.last().is_some_and(|b| b.slot != block.slot) {
                        flush_medium_run(
                            digest_session,
                            &mut run,
                            &mut result,
                            &mut summarized_blocks,
                            &mut pending_summaries,
                            token_counter,
                        );
                    }
                    run.push(block);
                } else {
                    flush_medium_run(
                        digest_session,
                        &mut run,
                        &mut result,
                        &mut summarized_blocks,
                        &mut pending_summaries,
                        token_counter,
                    );
                    result.push(block);
                }
            }
            flush_medium_run(
                digest_session,
                &mut run,
                &mut result,
                &mut summarized_blocks,
                &mut pending_summaries,
                token_counter,
            );

            result
        };

        let mut slot_totals: HashMap<ContextSlot, usize> = HashMap::new();
        for block in &final_blocks {
            *slot_totals.entry(block.slot).or_insert(0) += block.estimated_tokens;
        }

        let slots = vec![
            ContextSlotUsage {
                slot: ContextSlot::System,
                estimated_tokens: system_tokens,
            },
            ContextSlotUsage {
                slot: ContextSlot::ProjectInstructions,
                estimated_tokens: project_tokens,
            },
            ContextSlotUsage {
                slot: ContextSlot::RecentConversation,
                estimated_tokens: slot_totals
                    .get(&ContextSlot::RecentConversation)
                    .copied()
                    .unwrap_or(0),
            },
            ContextSlotUsage {
                slot: ContextSlot::OlderConversationSummary,
                estimated_tokens: slot_totals
                    .get(&ContextSlot::OlderConversationSummary)
                    .copied()
                    .unwrap_or(0),
            },
            ContextSlotUsage {
                slot: ContextSlot::RecentToolResults,
                estimated_tokens: slot_totals
                    .get(&ContextSlot::RecentToolResults)
                    .copied()
                    .unwrap_or(0),
            },
            ContextSlotUsage {
                slot: ContextSlot::SummarizedToolResults,
                estimated_tokens: slot_totals
                    .get(&ContextSlot::SummarizedToolResults)
                    .copied()
                    .unwrap_or(0),
            },
            ContextSlotUsage {
                slot: ContextSlot::RetrievedMemory,
                estimated_tokens: memory_tokens,
            },
        ];

        let final_system_prompt = match &project_instructions {
            Some(addendum) if !addendum.is_empty() => format!("{system_prompt}\n\n{addendum}"),
            _ => system_prompt,
        };

        // Retrieved memory leads the packet so it reads as background the
        // conversation can override, then the (possibly summarized)
        // conversation blocks in chronological order.
        let assembled: Vec<Message> = memory_message
            .into_iter()
            .chain(final_blocks.into_iter().flat_map(|b| b.messages))
            .collect();

        // The selector drops redundant successful lookups as request +
        // response pairs, but this repair pass stays as the safety net for
        // anything it can't see (e.g. a request sharing a message with other
        // content, or pairing broken in the input itself) — the packet must
        // always be valid provider input.
        let (fixed, fix_issues) = fix_conversation(Conversation::new_unvalidated(assembled));
        if !fix_issues.is_empty() {
            tracing::debug!(
                target: "gosling::context_mgmt",
                issues = ?fix_issues,
                "context manager repaired packet messages before provider use"
            );
        }
        let messages = fixed.messages().clone();
        // Slot budgets include per-block overhead. Compare the actual assembled
        // conversation with the input using one reply primer on each side.
        let estimated_tokens_after =
            system_tokens + project_tokens + token_counter.count_chat_tokens("", &messages, &[]);

        let reduced_observations =
            count_responses(&conversation_messages).saturating_sub(count_responses(&messages));
        ContextPacket {
            system_prompt: final_system_prompt,
            messages,
            metadata: ContextPacketMetadata {
                estimated_tokens_before,
                estimated_tokens_after,
                context_limit,
                reserved_response_tokens,
                strategy,
                slots,
                dropped_blocks,
                summarized_blocks,
                retrieved_memory_empty,
                diagnostic_count,
                repeated_operations,
                reduced_observations,
                recovery_requests,
                pending_summaries,
            },
        }
    }
}

/// Decides what to actually hand to the provider based on the Context
/// Manager's mode: `On` uses the packet's assembled input; `Off`/`Shadow`
/// leave the existing (pre-Context-Manager) input untouched.
pub fn resolve_provider_input(
    mode: ContextManagerMode,
    packet: &ContextPacket,
    fallback_system_prompt: &str,
    fallback_messages: &[Message],
) -> (String, Vec<Message>) {
    match mode {
        ContextManagerMode::On => (packet.system_prompt.clone(), packet.messages.clone()),
        ContextManagerMode::Off | ContextManagerMode::Shadow => (
            fallback_system_prompt.to_string(),
            fallback_messages.to_vec(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token_counter::create_token_counter;
    use rmcp::model::{AnnotateAble, CallToolRequestParams};

    async fn counter() -> TokenCounter {
        create_token_counter().await.unwrap()
    }

    fn build(
        token_counter: &TokenCounter,
        system_prompt: &str,
        project_instructions: Option<&str>,
        messages: Vec<Message>,
        context_limit: usize,
        reserved_response_tokens: usize,
    ) -> ContextPacket {
        build_with_memory(
            token_counter,
            system_prompt,
            project_instructions,
            messages,
            context_limit,
            reserved_response_tokens,
            Vec::new(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_with_memory(
        token_counter: &TokenCounter,
        system_prompt: &str,
        project_instructions: Option<&str>,
        messages: Vec<Message>,
        context_limit: usize,
        reserved_response_tokens: usize,
        retrieved_memory: Vec<MemoryItem>,
    ) -> ContextPacket {
        ContextManager::build_with_counter(
            ContextBuildRequest {
                system_prompt: system_prompt.to_string(),
                project_instructions: project_instructions.map(|s| s.to_string()),
                conversation_messages: messages,
                context_limit,
                reserved_response_tokens,
                retrieved_memory,
            },
            token_counter,
        )
    }

    #[tokio::test]
    async fn required_context_is_never_dropped() {
        let tc = counter().await;
        let mut messages = Vec::new();
        for i in 0..50 {
            messages.push(Message::user().with_text(format!("turn {i}")));
            messages.push(Message::assistant().with_text(format!("reply {i}")));
        }
        messages.push(Message::user().with_text("final question"));

        // Tiny budget forces summarization.
        let packet = build(&tc, "system prompt", None, messages, 2_000, 200);

        let last = packet.messages.last().expect("packet should have messages");
        assert!(last
            .content
            .iter()
            .any(|c| c.as_text() == Some("final question")));
    }

    #[tokio::test]
    async fn latest_user_message_is_preserved() {
        let tc = counter().await;
        let messages = vec![
            Message::user().with_text("hello"),
            Message::assistant().with_text("hi"),
            Message::user().with_text("what time is it?"),
        ];
        let packet = build(&tc, "system", None, messages, 128_000, 4_000);

        assert_eq!(
            packet.metadata.estimated_tokens_after, packet.metadata.estimated_tokens_before,
            "unchanged messages should have identical framing costs"
        );
        assert!(packet.messages.iter().any(|m| m
            .content
            .iter()
            .any(|c| c.as_text() == Some("what time is it?"))));
    }

    #[tokio::test]
    async fn system_and_project_instructions_are_preserved() {
        let tc = counter().await;
        let messages = vec![Message::user().with_text("hi")];
        let packet = build(
            &tc,
            "You are a helpful agent.",
            Some("# Project: widgets\nBuild widgets."),
            messages,
            128_000,
            4_000,
        );

        assert!(packet.system_prompt.contains("You are a helpful agent."));
        assert!(packet.system_prompt.contains("Build widgets."));
        let system_usage = packet
            .metadata
            .slots
            .iter()
            .find(|s| s.slot == ContextSlot::System)
            .unwrap();
        assert!(system_usage.estimated_tokens > 0);
        let project_usage = packet
            .metadata
            .slots
            .iter()
            .find(|s| s.slot == ContextSlot::ProjectInstructions)
            .unwrap();
        assert!(project_usage.estimated_tokens > 0);
    }

    #[tokio::test]
    async fn long_older_conversation_is_summarized_when_over_budget() {
        let tc = counter().await;
        let mut messages = Vec::new();
        for i in 0..50 {
            messages.push(Message::user().with_text(format!(
                "this is a fairly long older turn number {i} with some padding text to add tokens"
            )));
            messages.push(Message::assistant().with_text(format!(
                "this is a fairly long older reply number {i} with some padding text to add tokens"
            )));
        }
        messages.push(Message::user().with_text("final question"));

        let packet = build(&tc, "system", None, messages, 2_000, 200);

        assert_eq!(packet.metadata.strategy, ContextStrategy::RecentPlusSummary);
        let selection = crate::context_mgmt::inspection::selection_counts(
            ContextManagerMode::On,
            &packet.metadata,
        );
        // The final question and ten recent messages stay out of the summary.
        assert_eq!(selection.summarized_blocks, 90);
        assert_eq!(
            selection.after_tokens,
            tc.count_tokens("system") + tc.count_chat_tokens("", &packet.messages, &[])
        );
        assert!(!packet.metadata.summarized_blocks.is_empty());
        assert!(packet
            .metadata
            .summarized_blocks
            .iter()
            .any(|r| r.slot == ContextSlot::OlderConversationSummary));
        assert!(packet.metadata.estimated_tokens_after < packet.metadata.estimated_tokens_before);
    }

    #[tokio::test]
    async fn duplicate_tool_output_is_dropped() {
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
        let packet = build(&tc, "system", None, messages, 128_000, 4_000);

        assert!(packet
            .metadata
            .dropped_blocks
            .iter()
            .any(|d| d.reason == "duplicate_tool_output"));

        // Dropping the earlier duplicate ToolResponse must not orphan its
        // ToolRequest — the packet has to be valid provider input as-is.
        Conversation::new(packet.messages.clone())
            .expect("packet messages must not contain an orphaned tool call after dropping a duplicate response");
    }

    #[tokio::test]
    async fn long_tool_output_inside_recent_window_keeps_valid_ordering() {
        let tc = counter().await;
        let mut messages = Vec::new();
        // Enough older filler to push the conversation over budget.
        for i in 0..40 {
            messages.push(Message::user().with_text(format!(
                "older turn {i} with some padding text to add a few tokens"
            )));
            messages.push(Message::assistant().with_text(format!(
                "older reply {i} with some padding text to add a few tokens"
            )));
        }
        // A tool call/response pair inside the recent window, with a response
        // long enough to be classified Medium ("long_tool_output") even
        // though it sits among High/Required blocks.
        messages.push(
            Message::assistant()
                .with_tool_request("call1", Ok(CallToolRequestParams::new("search"))),
        );
        messages.push(Message::user().with_tool_response(
            "call1",
            Ok(rmcp::model::CallToolResult::success(vec![
                rmcp::model::RawContent::text("x".repeat(10_000)).no_annotation(),
            ])),
        ));
        messages.push(Message::assistant().with_text("here's what I found"));
        messages.push(Message::user().with_text("final question"));

        let packet = build(&tc, "system", None, messages, 2_000, 200);

        assert_eq!(packet.metadata.strategy, ContextStrategy::RecentPlusSummary);
        assert!(packet
            .metadata
            .summarized_blocks
            .iter()
            .any(|r| r.slot == ContextSlot::SummarizedToolResults));

        // Every ToolResponse must be preceded by its matching ToolRequest —
        // summarizing the long response in place must not hoist it ahead of
        // the request that produced it.
        Conversation::new(packet.messages.clone()).expect(
            "packet messages must keep tool request/response pairs in order after in-place summarization",
        );
    }

    #[tokio::test]
    async fn retrieved_memory_slot_exists_and_is_empty() {
        let tc = counter().await;
        let messages = vec![Message::user().with_text("hi")];
        let packet = build(&tc, "system", None, messages, 128_000, 4_000);

        assert!(packet.metadata.retrieved_memory_empty);
        let memory_usage = packet
            .metadata
            .slots
            .iter()
            .find(|s| s.slot == ContextSlot::RetrievedMemory)
            .expect("retrieved memory slot should be present");
        assert_eq!(memory_usage.estimated_tokens, 0);
        assert!(!packet.messages.iter().any(|m| m.content.iter().any(|c| c
            .as_text()
            .map(|t| t.contains("retrieved memory"))
            .unwrap_or(false))));
    }

    #[tokio::test]
    async fn retrieved_memory_items_fill_the_slot() {
        let tc = counter().await;
        let messages = vec![Message::user().with_text("what did we decide about the schema?")];
        let memory = vec![
            MemoryItem {
                content: "The schema migration uses UUIDv7 primary keys.".to_string(),
                source: "session:prior".to_string(),
            },
            MemoryItem {
                content: "User prefers snake_case column names.".to_string(),
                source: "note".to_string(),
            },
        ];
        let packet = build_with_memory(&tc, "system", None, messages, 128_000, 4_000, memory);

        assert!(!packet.metadata.retrieved_memory_empty);
        let memory_usage = packet
            .metadata
            .slots
            .iter()
            .find(|s| s.slot == ContextSlot::RetrievedMemory)
            .unwrap();
        assert!(memory_usage.estimated_tokens > 0);

        // Memory leads the packet, carries both items, and is agent-only so
        // it never leaks into user-facing history.
        let first = packet.messages.first().expect("packet has messages");
        let text = first
            .content
            .iter()
            .find_map(|c| c.as_text())
            .expect("memory message has text");
        assert!(text.contains("UUIDv7"));
        assert!(text.contains("snake_case"));
        assert!(first.is_agent_visible());
        assert!(!first.is_user_visible());
    }

    #[tokio::test]
    async fn retrieved_memory_overflow_is_dropped_and_recorded() {
        let tc = counter().await;
        let messages = vec![Message::user().with_text("hi")];
        // 10% of a 2k context ≈ 200 tokens of memory budget: the short first
        // item fits, the two large ones overflow.
        let mut memory = vec![MemoryItem {
            content: "schema uses UUIDv7 keys".to_string(),
            source: "note".to_string(),
        }];
        memory.extend((0..2).map(|i| MemoryItem {
            content: format!("fact {i}: {}", "lorem ipsum ".repeat(200)),
            source: "session:prior".to_string(),
        }));
        let packet = build_with_memory(&tc, "system", None, messages, 2_000, 200, memory);

        assert!(
            !packet.metadata.retrieved_memory_empty,
            "the small item should still be included"
        );
        let overflow = packet
            .metadata
            .dropped_blocks
            .iter()
            .find(|d| d.reason == "retrieved_memory_over_budget")
            .expect("overflow should be recorded");
        assert_eq!(overflow.count, 2);

        let memory_usage = packet
            .metadata
            .slots
            .iter()
            .find(|s| s.slot == ContextSlot::RetrievedMemory)
            .unwrap();
        let budget = ContextBudgetPolicy::new(2_000, 200).retrieved_memory_reserved_tokens();
        // Header overhead is charged against the budget, so the rendered
        // message must fit the reservation (tiny slack for tokenizer
        // boundary effects when lines are joined).
        assert!(
            memory_usage.estimated_tokens <= budget + 8,
            "included memory ({}) should respect the reserved budget ({})",
            memory_usage.estimated_tokens,
            budget
        );
    }

    #[tokio::test]
    async fn duplicate_tool_exchange_is_dropped_as_a_pair() {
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
        let packet = build(&tc, "system", None, messages, 128_000, 4_000);

        // Both sides of the stale exchange are dropped and accounted for —
        // not just the response with the request left for fix_conversation
        // to sweep up unrecorded.
        let dropped: usize = packet
            .metadata
            .dropped_blocks
            .iter()
            .filter(|d| d.reason == "duplicate_tool_output")
            .map(|d| d.count)
            .sum();
        assert_eq!(dropped, 2, "request and response should both be recorded");
        for mode in [ContextManagerMode::On, ContextManagerMode::Shadow] {
            let selection =
                crate::context_mgmt::inspection::selection_counts(mode, &packet.metadata);
            assert_eq!(selection.dropped_blocks, 2);
            assert_eq!(selection.summarized_blocks, 0);
        }

        // The dropped call id is gone entirely; the kept exchange survives.
        let mentions_call1 = packet.messages.iter().any(|m| {
            m.content.iter().any(|c| {
                c.as_tool_request()
                    .map(|r| r.id == "call1")
                    .unwrap_or(false)
                    || c.as_tool_response()
                        .map(|r| r.id == "call1")
                        .unwrap_or(false)
            })
        });
        assert!(!mentions_call1, "dropped exchange should leave no trace");
        let mentions_call2 = packet.messages.iter().any(|m| {
            m.content.iter().any(|c| {
                c.as_tool_request()
                    .map(|r| r.id == "call2")
                    .unwrap_or(false)
            })
        });
        assert!(mentions_call2, "latest exchange should be kept");
    }

    #[tokio::test]
    async fn shadow_mode_does_not_change_provider_input() {
        let tc = counter().await;
        let messages = vec![Message::user().with_text("hi")];
        let packet = build(&tc, "system prompt", None, messages.clone(), 2_000, 200);

        let (system_prompt, resolved_messages) = resolve_provider_input(
            ContextManagerMode::Shadow,
            &packet,
            "original system prompt",
            &messages,
        );

        assert_eq!(system_prompt, "original system prompt");
        assert_eq!(resolved_messages.len(), messages.len());
    }

    #[tokio::test]
    async fn on_mode_uses_the_new_packet() {
        let tc = counter().await;
        let messages = vec![Message::user().with_text("hi")];
        let packet = build(&tc, "system prompt", None, messages.clone(), 2_000, 200);

        let (system_prompt, resolved_messages) = resolve_provider_input(
            ContextManagerMode::On,
            &packet,
            "original system prompt",
            &messages,
        );

        assert_eq!(system_prompt, packet.system_prompt);
        assert_eq!(resolved_messages.len(), packet.messages.len());
        assert_ne!(system_prompt, "original system prompt");
    }

    // Summarizer worker integration: `summarize_group` consults the digest
    // cache before falling back to the naive truncation stub. The cache is
    // only ever populated by the summarizer worker in `on` mode, so these
    // tests drive it directly rather than standing up a mock endpoint.
    #[tokio::test]
    async fn summary_uses_truncation_stub_when_no_digest_is_cached() {
        let tc = counter().await;
        let mut messages = Vec::new();
        for i in 0..50 {
            messages.push(Message::user().with_text(format!(
                "this is a fairly long older turn number {i} with some padding text to add tokens"
            )));
            messages.push(Message::assistant().with_text(format!(
                "this is a fairly long older reply number {i} with some padding text to add tokens"
            )));
        }
        messages.push(Message::user().with_text("final question"));

        let packet = build(&tc, "system", None, messages, 2_000, 200);

        let summary_text = packet
            .messages
            .iter()
            .find_map(|m| {
                m.content.iter().find_map(|c| {
                    c.as_text()
                        .filter(|t| t.contains("Context Manager summary"))
                        .map(str::to_string)
                })
            })
            .expect("packet should contain a summary block");
        assert!(
            summary_text.contains("... [truncated]"),
            "without a cached digest, the naive truncation stub should still be used"
        );
        assert!(!packet.metadata.pending_summaries.is_empty());
    }

    #[tokio::test]
    async fn on_mode_uses_cached_digest_in_place_of_truncation_stub() {
        let tc = counter().await;
        let mut messages = Vec::new();
        for i in 0..50 {
            messages.push(Message::user().with_text(format!(
                "this is a distinctive older turn number {i} mentioning gosling.toml padding text"
            )));
            messages.push(Message::assistant().with_text(format!(
                "this is a distinctive older reply number {i} mentioning gosling.toml padding text"
            )));
        }
        messages.push(Message::user().with_text("final question"));

        // First build (nothing cached yet) discovers the cache key the
        // deterministic path would use for this exact block of text — the
        // same key the summarizer worker would compute and store under in
        // `on` mode after this packet goes out.
        let first_packet = build(&tc, "system", None, messages.clone(), 2_000, 200);
        let pending = first_packet
            .metadata
            .pending_summaries
            .first()
            .expect("long older conversation should need summarizing")
            .clone();

        crate::context_mgmt::summarizer::store_digest_for_test(
            pending.cache_key,
            "A faithful digest preserving gosling.toml and the UUIDv7 key decision.".to_string(),
        );

        for session in [None, Some("another-session")] {
            let packet = ContextManager::build_scoped(
                ContextBuildRequest {
                    system_prompt: "system".into(),
                    project_instructions: None,
                    conversation_messages: messages.clone(),
                    context_limit: 2_000,
                    reserved_response_tokens: 200,
                    retrieved_memory: vec![],
                },
                &tc,
                session,
                "",
            );
            assert!(packet
                .messages
                .iter()
                .all(|m| !m.as_concat_text().contains("UUIDv7")));
            assert!(!packet.metadata.pending_summaries.is_empty());
        }
        let second_packet = build(&tc, "system", None, messages, 2_000, 200);
        let summary_text = second_packet
            .messages
            .iter()
            .find_map(|m| {
                m.content.iter().find_map(|c| {
                    c.as_text()
                        .filter(|t| t.contains("Context Manager summary"))
                        .map(str::to_string)
                })
            })
            .expect("packet should contain a summary block");

        assert!(summary_text.contains("A faithful digest preserving gosling.toml"));
        assert!(!summary_text.contains("... [truncated]"));
        crate::context_mgmt::summarizer::remove_digest_for_test(pending.cache_key);
    }

    // Deterministic sub-task: RECENT_MESSAGE_WINDOW and the long-tool-output
    // threshold scale with the provider's context limit so 128K/200K/1M
    // models don't all get squeezed to the same packet size.
    #[tokio::test]
    async fn packet_size_scales_with_context_limit_across_common_tiers() {
        let tc = counter().await;
        let mut messages = Vec::new();
        let filler = "filler word padding text ".repeat(300);
        for i in 0..150 {
            messages.push(Message::user().with_text(format!("turn {i} {filler}")));
            messages.push(Message::assistant().with_text(format!("reply {i} {filler}")));
        }
        messages.push(Message::user().with_text("final question"));

        let packet_128k = build(&tc, "system", None, messages.clone(), 128_000, 4_000);
        let packet_200k = build(&tc, "system", None, messages.clone(), 200_000, 4_000);
        let packet_1m = build(&tc, "system", None, messages, 1_000_000, 4_000);

        assert_eq!(
            packet_128k.metadata.strategy,
            ContextStrategy::RecentPlusSummary,
            "128K should still need to summarize this much history"
        );
        assert!(
            packet_128k.metadata.estimated_tokens_after
                < packet_200k.metadata.estimated_tokens_after,
            "200K should retain more raw conversation than 128K (128K: {}, 200K: {})",
            packet_128k.metadata.estimated_tokens_after,
            packet_200k.metadata.estimated_tokens_after
        );
        assert!(
            packet_200k.metadata.estimated_tokens_after < packet_1m.metadata.estimated_tokens_after,
            "1M should retain more raw conversation than 200K (200K: {}, 1M: {})",
            packet_200k.metadata.estimated_tokens_after,
            packet_1m.metadata.estimated_tokens_after
        );
    }
}
