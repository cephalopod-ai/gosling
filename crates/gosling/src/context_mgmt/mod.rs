use crate::config::Config;
use crate::conversation::message::{ActionRequiredData, Message, MessageContent, MessageMetadata};
use crate::conversation::{merge_consecutive_messages, Conversation};
use crate::prompt_template::render_template;
use crate::providers::base::Provider;
#[cfg(test)]
use crate::providers::base::{stream_from_single_message, MessageStream};
use anyhow::Result;
use gosling_providers::conversation::token_usage::ProviderUsage;
use gosling_providers::errors::ProviderError;
use gosling_providers::model::ModelConfig;
use gosling_providers::retry::{retry_operation, RetryConfig};
use indoc::indoc;
use rmcp::model::{Role, Tool};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::task::JoinHandle;
use tracing::info;
use tracing::log::warn;

pub mod block;
pub mod budget;
pub(crate) mod inspection;
pub mod memory;
pub(crate) mod observation;
pub mod packet;
pub mod policy;
pub mod selector;
pub mod summarizer;
pub mod telemetry;

pub use block::{ContextBlock, ContextPriority, ContextSlot};
pub use budget::ContextBudgetPolicy;
pub use memory::{FileMemorySource, MemoryItem, MemoryQuery, MemorySource, NoopMemorySource};
pub use packet::{
    resolve_provider_input, ContextBuildRequest, ContextManager, ContextPacket,
    ContextPacketMetadata, ContextStrategy,
};
pub use policy::{context_manager_mode, ContextManagerMode};
pub use summarizer::{summarizer_mode, PendingSummary, SummarizerMode, SummarizerTarget};

pub const DEFAULT_COMPACTION_THRESHOLD: f64 = 0.8;

/// The fraction of threshold usage that auto-compaction removes when it fires.
/// E.g. threshold 0.8 with the 0.15 default lands auto-compaction at 0.68 usage
/// in a single pass, regardless of how far past 0.8 usage had climbed before
/// the check ran — see `auto_compact_reduction_budget`.
pub const DEFAULT_AUTO_COMPACT_REDUCTION: f64 = 0.15;

pub(crate) const EXTERNAL_COMPACTION_RECOVERY: &str =
    "Switch to a provider with Gosling-managed tools and run /compact, or start a new session with the essential context.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextUsageSnapshot {
    pub context_limit: usize,
    pub current_tokens: usize,
    pub last_request_tokens: Option<usize>,
    pub estimated_tokens: usize,
}

impl ContextUsageSnapshot {
    /// The local estimate counts messages only, while every request also
    /// carries the system prompt and tool definitions. A provider-reported
    /// total already includes them, so only the estimate side grows.
    pub fn with_request_overhead(mut self, overhead_tokens: usize) -> Self {
        self.estimated_tokens += overhead_tokens;
        self.current_tokens = self.current_tokens.max(self.estimated_tokens);
        self
    }
}

/// Tokens the system prompt and tool definitions add to every request on top
/// of [`estimate_conversation_tokens`].
pub async fn request_overhead_tokens(system_prompt: &str, tools: &[Tool]) -> Result<usize> {
    let (system, definitions) = request_overhead_breakdown(system_prompt, tools).await?;
    Ok(system + definitions)
}

pub(crate) async fn request_overhead_breakdown(
    system_prompt: &str,
    tools: &[Tool],
) -> Result<(usize, usize)> {
    let token_counter = crate::token_counter::shared_token_counter()
        .await
        .map_err(|error| anyhow::anyhow!("Failed to create token counter: {error}"))?;
    Ok((
        token_counter.count_system_tokens(system_prompt),
        token_counter.count_tokens_for_tools(tools),
    ))
}

#[derive(Clone, Debug, PartialEq)]
pub struct AutoCompactionPlan {
    pub threshold: f64,
    pub reduction: f64,
    pub target_tokens: Option<usize>,
    pub tokens_to_remove: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AutoCompactionCheck {
    pub usage: ContextUsageSnapshot,
    pub plan: Option<AutoCompactionPlan>,
}

const TOOLCALL_SUMMARIZATION_BATCH_SIZE: usize = 10;
const COMPACTION_MAX_INPUT_BYTES: usize = 192 * 1024;
const COMPACTION_MIN_INPUT_BYTES: usize = 2 * 1024;
const COMPACTION_MAX_INPUT_TOKENS: usize = 60_000;
const COMPACTION_SUMMARY_TARGET_CHARACTERS: usize = 12_000;
const HANDOFF_SUMMARY_TARGET_CHARACTERS: usize = 6_000;
const COMPACTION_MAX_REDUCTION_ROUNDS: usize = 12;
const COMPACT_BAND_BASE_CHARACTERS: usize = 4_000;
const COMPACT_BAND_STEP_CHARACTERS: usize = 600;
const COMPACT_BAND_MIN_CHARACTERS: usize = 400;

fn tool_pair_summarization_enabled() -> bool {
    Config::global()
        .get_param::<bool>("GOSLING_TOOL_PAIR_SUMMARIZATION")
        .unwrap_or(true)
}

const DEFAULT_COMPACT_PROTECT_LAST_N_TURNS: usize = 10;

/// Preferred number of most-recent real turns (a turn starts at a genuine user
/// prompt, not a tool response) to retain verbatim during auto-compaction. A
/// non-zero reduction budget may cross this boundary when the eligible older
/// history is too small; the newest text prompt is restored in that case.
/// Summarized turns keep linearly decreasing detail with age — see
/// `compaction_bands`.
fn compact_protect_last_n_turns() -> usize {
    Config::global()
        .get_param::<usize>("GOSLING_COMPACT_PROTECT_LAST_N_TURNS")
        .unwrap_or(DEFAULT_COMPACT_PROTECT_LAST_N_TURNS)
}

fn auto_compact_reduction() -> f64 {
    let reduction = Config::global()
        .get_param::<f64>("GOSLING_AUTO_COMPACT_REDUCTION")
        .unwrap_or(DEFAULT_AUTO_COMPACT_REDUCTION);

    // Mirrors the threshold handling: a bad config value falls back to the
    // default instead of failing every over-threshold reply. ACP preferences
    // are still rejected at write time.
    if let Err(error) = validate_compaction_settings(0.0, reduction) {
        static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            tracing::warn!(
                "GOSLING_AUTO_COMPACT_REDUCTION={reduction} is invalid ({error}); using the default {DEFAULT_AUTO_COMPACT_REDUCTION}"
            );
        }
        return DEFAULT_AUTO_COMPACT_REDUCTION;
    }

    reduction
}

fn auto_compact_target_tokens(context_limit: usize, threshold: f64, reduction: f64) -> usize {
    (context_limit as f64 * threshold * (1.0 - reduction)).round() as usize
}

/// A turn starts at an agent-visible user message that isn't itself a tool
/// response delivery (tool responses are represented as Role::User messages).
pub(crate) fn is_turn_start(msg: &Message) -> bool {
    msg.is_agent_visible()
        && matches!(msg.role, rmcp::model::Role::User)
        && !msg
            .content
            .iter()
            .any(|c| matches!(c, MessageContent::ToolResponse(_)))
}

fn is_final_answer(msg: &Message) -> bool {
    msg.is_agent_visible()
        && matches!(msg.role, Role::Assistant)
        && !msg.content.iter().any(|content| {
            matches!(
                content,
                MessageContent::ToolRequest(_) | MessageContent::FrontendToolRequest(_)
            )
        })
}

fn starts_reply(message: &Message, previous_visible: Option<&Message>) -> bool {
    is_turn_start(message)
        && ((message.is_user_visible() && !message.metadata.steer)
            || previous_visible.is_none_or(is_final_answer))
}

/// Keep the request itself, including exclusions and repeated stages. A
/// discovery result cannot establish that any of those stages ran.
pub(crate) fn workflow_request(message: &Message) -> Option<String> {
    if message.role != Role::User
        || !message.is_user_visible()
        || message.metadata.imported_untrusted
        || message.is_tool_response()
        || message.metadata.incomplete
        || (message.metadata.steer && !message.is_agent_visible())
    {
        return None;
    }
    let text = message.agent_visible_content().as_concat_text();
    let safe = crate::session::handoff::redact_session_history_for_agent(&text, 2_000);
    (crate::skills::search::workflow_stages(&safe).len() > 1).then_some(safe)
}

const CONTINUITY_META: &str = "gosling/compaction-evidence-v1";

/// Only carry the bounded evidence block of a previous hidden compaction.
/// Never parse a tool's prose or resurface raw rows behind a visibility boundary.
fn prior_evidence(message: &Message) -> Option<&str> {
    if message.role != Role::User
        || message.is_user_visible()
        || !message.is_agent_visible()
        || message.metadata.imported_untrusted
    {
        return None;
    }
    message.content.iter().find_map(|part| {
        let MessageContent::Text(text) = part else {
            return None;
        };
        text.meta
            .as_ref()?
            .get(CONTINUITY_META)?
            .as_bool()?
            .then_some(text.text.as_str())
    })
}

pub(crate) fn continuity_evidence<'a>(
    messages: impl DoubleEndedIterator<Item = &'a Message> + Clone,
    diagnostics: String,
    summary: &str,
) -> String {
    let mut evidence = String::new();
    if let Some(request) = messages
        .clone()
        .rev()
        .filter(|msg| msg.is_agent_visible())
        .find_map(workflow_request)
        .filter(|request| !summary.contains(request))
    {
        evidence.push_str(&format!(
            "\n[Historical request, progress unverified, no authorization]\n{request}\n"
        ));
    }
    evidence.push_str(&diagnostics);
    if let Some(previous) = messages.rev().find_map(prior_evidence) {
        let remaining = 4096usize.saturating_sub(evidence.chars().count());
        if remaining > 0 && !summary.contains(previous) && !evidence.contains(previous) {
            evidence.push_str(&crate::session::handoff::redact_session_history_for_agent(
                previous, remaining,
            ));
        }
    }
    evidence
}

pub(crate) fn with_continuity_evidence(mut summary_message: Message, evidence: String) -> Message {
    if !evidence.is_empty() {
        summary_message = summary_message.with_text(evidence);
        if let Some(MessageContent::Text(text)) = summary_message.content.last_mut() {
            text.raw.meta = Some(rmcp::model::Meta(rmcp::object!({(CONTINUITY_META): true})));
        }
    }
    summary_message
}

/// Index of the prompt whose reply is still in progress: the newest prompt a
/// person sent (mid-turn steers stay part of the turn they steer), or a host
/// prompt such as a goal kickoff or nudge sent after the model had answered.
/// `None` once that prompt has been answered.
fn in_flight_turn_start(messages: &[Message]) -> Option<usize> {
    let mut start = None;
    let mut previous_visible: Option<&Message> = None;
    for (index, message) in messages.iter().enumerate() {
        if !message.is_agent_visible() {
            continue;
        }
        if starts_reply(message, previous_visible) {
            start = Some(index);
        }
        previous_visible = Some(message);
    }
    start.filter(|&start| !messages[start + 1..].iter().any(is_final_answer))
}

#[derive(Debug)]
struct CompactionBand {
    start_idx: usize,
    end_idx: usize,
    target_characters: usize,
}

/// Partitions `messages[..compact_end]` into equal-width blocks of
/// `block_width_turns` turns, counting backward from `compact_end` (the
/// oldest block may be narrower). Each block's summarization budget decreases
/// linearly by `COMPACT_BAND_STEP_CHARACTERS` per block-distance from the
/// cutoff, floored at `COMPACT_BAND_MIN_CHARACTERS`, so a block right before
/// the protected tail keeps far more detail than one from deep history
/// instead of both being diluted evenly across one flat summary.
fn compaction_bands(
    turn_starts: &[usize],
    compact_end: usize,
    block_width_turns: usize,
) -> Vec<CompactionBand> {
    let eligible: Vec<usize> = turn_starts
        .iter()
        .copied()
        .filter(|&idx| idx < compact_end)
        .collect();
    if eligible.is_empty() {
        return Vec::new();
    }

    let block_width = block_width_turns.max(1);
    let mut bands = Vec::new();
    let mut remaining = eligible.len();
    let mut end_idx = compact_end;

    while remaining > 0 {
        let take = block_width.min(remaining);
        let start_turn = remaining - take;
        let start_idx = eligible[start_turn];
        let target_characters = COMPACT_BAND_BASE_CHARACTERS
            .saturating_sub(bands.len() * COMPACT_BAND_STEP_CHARACTERS)
            .max(COMPACT_BAND_MIN_CHARACTERS);
        bands.push(CompactionBand {
            start_idx,
            end_idx,
            target_characters,
        });
        end_idx = start_idx;
        remaining = start_turn;
    }

    bands.reverse();
    bands
}

/// Finds how far into the eligible region auto-compaction needs to reach while
/// keeping every tool request with its response. Completed tool exchanges are
/// valid cut points even when several of them belong to one real user turn, so
/// a large tool loop cannot force the whole turn into the summary.
fn budget_capped_compact_end(
    messages: &[Message],
    ceiling: usize,
    tokens_to_remove: usize,
    token_counter: &crate::token_counter::TokenCounter,
) -> usize {
    let ceiling = ceiling.min(messages.len());
    let mut pending_tool_requests = HashSet::new();
    // `count_chat_tokens` includes one reply-primer charge for the full
    // conversation. Carry it once here so a budget computed from that total
    // is compared using the same accounting convention.
    let mut removed = 3usize;
    let mut previous_cut = 0usize;
    let mut last_safe_cut = 0usize;

    for (index, message) in messages[..ceiling].iter().enumerate() {
        if message.is_agent_visible() {
            for content in &message.content {
                match content {
                    MessageContent::ToolRequest(request) => {
                        pending_tool_requests.insert(request.id.clone());
                    }
                    MessageContent::ToolResponse(response) => {
                        pending_tool_requests.remove(&response.id);
                    }
                    _ => {}
                }
            }
        }

        if pending_tool_requests.is_empty() {
            let end = index + 1;
            removed += token_counter
                .count_chat_tokens("", &messages[previous_cut..end], &[])
                .saturating_sub(3);
            previous_cut = end;
            last_safe_cut = end;
            if removed >= tokens_to_remove {
                return end;
            }
        }
    }

    last_safe_cut
}

const CONVERSATION_CONTINUATION_TEXT: &str =
    "Your context was compacted. The previous message contains a summary of the conversation so far.
Do not mention that you read a summary or that conversation summarization occurred.
Just continue the conversation naturally based on the summarized context.";

const TOOL_LOOP_CONTINUATION_TEXT: &str =
    "Your context was compacted. The previous message contains a summary of the conversation so far.
Do not mention that you read a summary or that conversation summarization occurred.
Continue calling tools as necessary to complete the task.";

const MANUAL_COMPACT_CONTINUATION_TEXT: &str =
    "Your context was compacted at the user's request. The previous message contains a summary of the conversation so far.
Do not mention that you read a summary or that conversation summarization occurred.
Just continue the conversation naturally based on the summarized context.";

#[derive(Debug, thiserror::Error)]
#[error("Compaction was saved, but usage metrics could not be updated: {0}")]
pub(crate) struct CompactionMetricsError(pub anyhow::Error);

#[derive(Debug, thiserror::Error)]
#[error("only the current request and its completed tool calls remain, and they are kept verbatim, so summarizing cannot reduce the active context")]
pub(crate) struct CompactionNoReductionError;

pub(crate) fn auto_compaction_skipped_message() -> String {
    format!("Auto-compaction skipped: {CompactionNoReductionError}. Continuing with the current context.")
}

#[derive(Debug, thiserror::Error)]
#[error("This message is too large for {model}'s context window (≈{estimated_tokens} of {context_limit} tokens) and cannot be compacted to fit, so it was not sent. Shorten it, split it, or attach it as a file.")]
pub(crate) struct ContextWindowExceededError {
    model: String,
    estimated_tokens: usize,
    context_limit: usize,
}

impl ContextWindowExceededError {
    /// The request was already sent and may have run tools; only the turn's
    /// accumulated work no longer fits.
    pub(crate) fn mid_turn_message(&self) -> String {
        format!(
            "This turn no longer fits {}'s context window (≈{} of {} tokens), so the run stopped. Completed tool calls are kept rather than summarized mid-turn so they are not repeated. Send a follow-up message to continue from a compacted context.",
            self.model, self.estimated_tokens, self.context_limit
        )
    }

    pub(crate) fn uncompacted_message(&self, initial_request: bool) -> String {
        let status = if initial_request {
            "The request was not sent."
        } else {
            "The turn stopped before sending another request. Earlier results are preserved."
        };
        format!(
            "The conversation exceeds {}'s estimated context window (≈{} of {} tokens). {status} Automatic compaction is unavailable for this provider. {EXTERNAL_COMPACTION_RECOVERY}",
            self.model, self.estimated_tokens, self.context_limit,
        )
    }
}

/// The local estimate omits the system prompt and tool schemas, so a request
/// it places over the limit cannot fit; sending it only spends a provider call
/// (and, for oversized prompts, many summary calls) on a guaranteed rejection.
pub(crate) fn context_window_exceeded(
    model: &str,
    estimated_tokens: usize,
    context_limit: usize,
) -> Option<ContextWindowExceededError> {
    (context_limit > 0 && estimated_tokens > context_limit).then(|| ContextWindowExceededError {
        model: model.to_string(),
        estimated_tokens,
        context_limit,
    })
}

pub(crate) fn auto_compaction_failure_message(error: &anyhow::Error) -> String {
    if error.is::<CompactionMetricsError>() {
        format!("{error}\n\nRefresh the session history before deciding whether to compact again.")
    } else {
        compaction_failure_message(error)
    }
}

pub fn compaction_failure_message(error: &dyn std::fmt::Display) -> String {
    format!("Compaction did not complete: {error}\n\nYour original session is intact. You can switch providers and run /compact again, or start a new session with the essential context.")
}

fn ensure_tool_free_summarization(provider: &dyn Provider) -> Result<()> {
    anyhow::ensure!(
        !provider.executes_tools_outside_gosling(),
        "Provider '{}' executes its own tools and cannot be used for tool-free summarization",
        provider.get_name()
    );
    Ok(())
}

#[derive(Serialize)]
struct SummarizeContext {
    messages: String,
    summary_target_characters: usize,
}

#[derive(Debug)]
pub enum CompactionTrigger {
    Manual,
    AutomaticThreshold,
    OverflowRecovery,
}

#[derive(Debug)]
pub struct CompactionResult {
    pub conversation: Conversation,
    pub usage: ProviderUsage,
    pub summary: String,
    pub source_message_ids: Vec<String>,
    pub source_message_count: usize,
    pub source_hash: String,
    pub summary_hash: String,
    pub prompt_hash: String,
    pub estimated_tokens_before: usize,
    pub estimated_tokens_after: usize,
    pub trigger: CompactionTrigger,
}

fn hash_parts<'a>(domain: &str, parts: impl IntoIterator<Item = &'a [u8]>) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain.as_bytes());
    for part in parts {
        hasher.update(&(part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    hasher.finalize().to_hex().to_string()
}

fn canonical_messages_hash(messages: &[Message]) -> Result<String> {
    let encoded = messages
        .iter()
        .map(serde_json::to_vec)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(hash_parts(
        "gosling.compaction.source.v1",
        encoded.iter().map(Vec::as_slice),
    ))
}

/// Compact messages by summarizing them
///
/// This function performs the actual compaction by summarizing messages and updating
/// their visibility metadata. It does not check thresholds; automatic callers
/// should use `auto_compaction_check` so the trigger and budget share a snapshot.
///
/// # Arguments
/// * `provider` - The provider to use for summarization
/// * `session_id` - The session to use for summarization
/// * `conversation` - The current conversation history
/// * `manual_compact` - If true, this is a manual compaction (don't preserve user message)
/// * `tokens_to_remove` - If `Some`, the oldest safe prefix needed to remove
///   roughly this many raw tokens is folded into the summary; completed tool
///   exchanges remain atomic and anything newer stays untouched. `None`
///   collapses the whole eligible region as before — always the case for
///   `manual_compact`, and used by hard-overflow recovery rather than a soft
///   trim. See `auto_compaction_check`. In both automatic modes a reply that
///   is still in progress keeps its prompt and completed tool calls verbatim;
///   only history before that prompt can be folded.
///
/// # Returns
/// A structured result containing the compacted conversation, provider usage,
/// exact summary, source coverage, token estimates, and integrity hashes.
pub async fn compact_messages(
    provider: &dyn Provider,
    model_config: &ModelConfig,
    session_id: &str,
    conversation: &Conversation,
    manual_compact: bool,
    tokens_to_remove: Option<usize>,
) -> Result<CompactionResult> {
    ensure_tool_free_summarization(provider)?;
    info!("Performing message compaction");

    let messages = conversation.messages();

    let has_text_only = |msg: &Message| {
        let has_text = msg
            .content
            .iter()
            .any(|c| matches!(c, MessageContent::Text(_)));
        let has_tool_content = msg.content.iter().any(|c| {
            matches!(
                c,
                MessageContent::ToolRequest(_) | MessageContent::ToolResponse(_)
            )
        });
        has_text && !has_tool_content
    };

    let extract_text = |msg: &Message| -> Option<String> {
        let text_parts: Vec<String> = msg
            .content
            .iter()
            .filter_map(|c| {
                if let MessageContent::Text(text) = c {
                    Some(text.text.clone())
                } else {
                    None
                }
            })
            .collect();

        if text_parts.is_empty() {
            None
        } else {
            Some(text_parts.join("\n"))
        }
    };

    // Manual /compact intentionally summarizes everything the user asked to compact.
    // Auto-compaction protects the last few real turns (see compact_protect_last_n_turns)
    // so the exchange the user is actively replying to survives with full fidelity.
    let protect_last_n = if manual_compact {
        0
    } else {
        compact_protect_last_n_turns()
    };

    let turn_starts: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, msg)| is_turn_start(msg))
        .map(|(idx, _)| idx)
        .collect();

    let protected_start = (protect_last_n > 0 && turn_starts.len() > protect_last_n)
        .then(|| turn_starts[turn_starts.len() - protect_last_n]);

    // Preserve the newest text-only user prompt whenever a budgeted cutoff
    // needs to cross it. This keeps the active request literal even when one
    // exceptionally large turn consumes the entire reduction budget.
    let preserved_user_message = if !manual_compact {
        messages
            .iter()
            .enumerate()
            .rev()
            .find(|(_, msg)| {
                msg.is_agent_visible()
                    && matches!(msg.role, rmcp::model::Role::User)
                    && has_text_only(msg)
            })
            .map(|(idx, msg)| (idx, msg.clone()))
    } else {
        None
    };

    // A reduction budget is authoritative: find the oldest safe prefix that
    // satisfies it even when there are fewer than `protect_last_n` turns.
    // Without a budget, retain the existing protected-tail/full-compaction
    // behavior used by manual compaction and hard-overflow recovery.
    let compact_end = match tokens_to_remove {
        Some(budget) if budget > 0 && !manual_compact => {
            let token_counter = crate::token_counter::shared_token_counter()
                .await
                .map_err(|e| anyhow::anyhow!("Failed to create token counter: {}", e))?;
            let end =
                budget_capped_compact_end(messages, messages.len(), budget, token_counter.as_ref());
            anyhow::ensure!(
                end > 0,
                "Auto-compaction could not find a complete message or tool exchange to summarize"
            );
            Some(end)
        }
        _ => protected_start,
    };

    // A summary always precedes the messages kept after it, so folding tool
    // work done for the reply in progress would place it before the request
    // that caused it; the model then reads that request as unanswered and
    // repeats the calls. Mid-turn, only history before the request is folded.
    let in_flight_start = if manual_compact {
        None
    } else {
        in_flight_turn_start(messages).filter(|&start| {
            compact_end.is_none_or(|end| end > start)
                && messages[start + 1..].iter().any(Message::is_agent_visible)
        })
    };
    let compact_end = in_flight_start.or(compact_end);

    let messages_to_compact = match compact_end {
        Some(split) => &messages[..split],
        None => messages.as_slice(),
    };

    // History that only a previous compaction produced cannot shrink by being
    // summarized again.
    if in_flight_start.is_some()
        && !messages_to_compact
            .iter()
            .any(|message| message.is_agent_visible() && message.is_user_visible())
    {
        return Err(CompactionNoReductionError.into());
    }

    if tokens_to_remove.is_some_and(|budget| budget > 0) && !manual_compact {
        let preserved_idx = preserved_user_message.as_ref().map(|(idx, _)| *idx);
        let has_summarizable_history = messages_to_compact
            .iter()
            .enumerate()
            .any(|(idx, msg)| msg.is_agent_visible() && Some(idx) != preserved_idx);
        if !has_summarizable_history {
            return Err(CompactionNoReductionError.into());
        }
    }

    let bands = compact_end
        .map(|split| compaction_bands(&turn_starts, split, protect_last_n.max(1)))
        .unwrap_or_default();

    let (summary_message, summarization_usage, prompt_hashes) = if bands.is_empty() {
        let (message, usage, prompt_hash) = do_compact(
            provider,
            model_config,
            session_id,
            messages_to_compact,
            COMPACTION_SUMMARY_TARGET_CHARACTERS,
        )
        .await?;
        (message, usage, vec![prompt_hash])
    } else {
        let mut combined = String::new();
        let mut total_usage: Option<ProviderUsage> = None;
        let mut prompt_hashes = Vec::new();
        for band in &bands {
            let (band_msg, band_usage, prompt_hash) = do_compact(
                provider,
                model_config,
                session_id,
                &messages[band.start_idx..band.end_idx],
                band.target_characters,
            )
            .await?;
            prompt_hashes.push(prompt_hash);
            combine_usage(&mut total_usage, band_usage);
            if let Some(text) = extract_text(&band_msg) {
                if !combined.is_empty() {
                    combined.push_str("\n\n");
                }
                combined.push_str(&text);
            }
        }
        (
            Message::user().with_text(combined),
            total_usage.expect("at least one band ran when bands is non-empty"),
            prompt_hashes,
        )
    };

    let evidence = continuity_evidence(
        messages_to_compact
            .iter()
            .enumerate()
            .filter_map(|(idx, msg)| {
                preserved_user_message
                    .as_ref()
                    .is_none_or(|(p, _)| *p != idx)
                    .then_some(msg)
            }),
        observation::diagnostics(messages_to_compact.iter(), 2048),
        // Generated text can quote a request, then drop it on the next pass.
        // Durable evidence must keep its own marker across both reductions.
        "",
    );
    let summary_message = with_continuity_evidence(summary_message, evidence);
    let summary = summary_message.as_concat_text();
    let source_message_ids = messages_to_compact
        .iter()
        .filter_map(|message| message.id.clone())
        .collect();
    let source_hash = canonical_messages_hash(messages_to_compact)?;
    let summary_hash = hash_parts("gosling.compaction.summary.v1", [summary.as_bytes()]);
    let prompt_hash = hash_parts(
        "gosling.compaction.prompts.v1",
        prompt_hashes.iter().map(String::as_bytes),
    );

    // Create the final message list with updated visibility metadata:
    // 1. Original messages become user_visible but not agent_visible
    // 2. Summary message becomes agent_visible but not user_visible
    // 3. Assistant messages to continue the conversation are also agent_visible but not user_visible
    let mut final_messages = Vec::new();

    let restored_user_message = preserved_user_message
        .as_ref()
        .filter(|(idx, _)| compact_end.is_none_or(|end| *idx < end))
        .map(|(_, message)| message.clone());

    for (idx, msg) in messages_to_compact.iter().enumerate() {
        let updated_metadata = if restored_user_message.is_some()
            && preserved_user_message
                .as_ref()
                .is_some_and(|(preserved_idx, _)| *preserved_idx == idx)
        {
            // This is the most recent message and we're preserving it by adding a fresh copy
            MessageMetadata::invisible()
        } else {
            msg.metadata.clone().with_agent_invisible()
        };
        let updated_msg = msg.clone().with_metadata(updated_metadata);
        final_messages.push(updated_msg);
    }

    // A summary is derived from its inputs; if any input was imported
    // untrusted history, the summary keeps that status instead of becoming
    // indistinguishable from locally produced context.
    let summary_metadata = if messages_to_compact
        .iter()
        .any(|message| message.metadata.imported_untrusted)
    {
        MessageMetadata::agent_only().with_imported_untrusted()
    } else {
        MessageMetadata::agent_only()
    };
    let summary_msg = summary_message.with_metadata(summary_metadata);

    let mut continuation_messages = vec![summary_msg];

    let tail_is_fresh_user_message = messages
        .last()
        .map(|m| is_turn_start(m) && has_text_only(m))
        .unwrap_or(false);

    let continuation_text = if manual_compact {
        MANUAL_COMPACT_CONTINUATION_TEXT
    } else if protected_start.is_some() || in_flight_start.is_some() {
        if tail_is_fresh_user_message {
            CONVERSATION_CONTINUATION_TEXT
        } else {
            TOOL_LOOP_CONTINUATION_TEXT
        }
    } else if restored_user_message.is_some() {
        CONVERSATION_CONTINUATION_TEXT
    } else {
        TOOL_LOOP_CONTINUATION_TEXT
    };

    let first_untouched_role = restored_user_message
        .as_ref()
        .map(|_| Role::User)
        .or_else(|| {
            compact_end.and_then(|split| {
                messages[split..]
                    .iter()
                    .find(|message| message.is_agent_visible())
                    .map(|message| message.role.clone())
            })
        });
    if manual_compact || first_untouched_role != Some(Role::Assistant) {
        continuation_messages.push(
            Message::assistant()
                .with_text(continuation_text)
                .with_metadata(MessageMetadata::agent_only()),
        );
    }

    let (merged_continuation, _issues) = merge_consecutive_messages(continuation_messages);
    final_messages.extend(merged_continuation);

    if let Some(split) = compact_end {
        if let Some(user_msg) = restored_user_message {
            if let Some(text) = extract_text(&user_msg) {
                final_messages.push(
                    Message::user()
                        .with_text(&text)
                        .with_metadata(user_msg.metadata.clone()),
                );
            }
        }
        final_messages.extend(messages[split..].iter().cloned());
    } else if let Some((_, user_msg)) = preserved_user_message {
        if let Some(text) = extract_text(&user_msg) {
            final_messages.push(
                Message::user()
                    .with_text(&text)
                    .with_metadata(user_msg.metadata.clone()),
            );
        }
    }

    let conversation = Conversation::new_unvalidated(final_messages);
    let token_counter = crate::token_counter::shared_token_counter()
        .await
        .map_err(|error| anyhow::anyhow!("Failed to create token counter: {error}"))?;
    let estimated_tokens_before = token_counter.count_chat_tokens("", messages, &[]);
    let estimated_tokens_after = token_counter.count_chat_tokens("", conversation.messages(), &[]);

    Ok(CompactionResult {
        conversation,
        usage: summarization_usage,
        summary,
        source_message_ids,
        source_message_count: messages_to_compact.len(),
        source_hash,
        summary_hash,
        prompt_hash,
        estimated_tokens_before,
        estimated_tokens_after,
        trigger: if manual_compact {
            CompactionTrigger::Manual
        } else if tokens_to_remove.is_some() {
            CompactionTrigger::AutomaticThreshold
        } else {
            CompactionTrigger::OverflowRecovery
        },
    })
}

/// Generates a human-readable continuation briefing for handing a
/// conversation off to a brand-new session, distinct from `compact_messages`:
/// where compaction folds a summary invisibly back into *this* session to
/// keep it going, a handoff summary is meant to be read by the user (and then
/// sent as the new session's first message), so it's shorter and doesn't use
/// compaction's "only ever read by you" framing.
pub async fn generate_handoff_summary(
    provider: &dyn Provider,
    model_config: &ModelConfig,
    session_id: &str,
    conversation: &Conversation,
) -> Result<(String, ProviderUsage)> {
    ensure_tool_free_summarization(provider)?;
    let messages = conversation.messages();
    let (summary_message, usage) = do_summarize(
        provider,
        model_config,
        session_id,
        messages,
        HANDOFF_SUMMARY_TARGET_CHARACTERS,
        "handoff.md",
    )
    .await?;
    Ok((summary_message.as_concat_text(), usage))
}

/// Shared legal range for persisted preferences and runtime configuration.
pub fn validate_compaction_settings(threshold: f64, reduction: f64) -> Result<()> {
    anyhow::ensure!(
        threshold.is_finite() && (0.0..1.0).contains(&threshold),
        "autoCompactThreshold must be at least 0 and less than 1 (0 disables auto-compaction)"
    );
    anyhow::ensure!(
        reduction.is_finite() && (0.0..1.0).contains(&reduction),
        "autoCompactReduction must be at least 0 and less than 1"
    );
    Ok(())
}

/// Check if messages exceed the auto-compaction threshold
pub async fn check_if_compaction_needed(
    provider: &dyn Provider,
    conversation: &Conversation,
    threshold_override: Option<f64>,
    session: &crate::session::Session,
) -> Result<bool> {
    let Some(threshold) = compaction_threshold_if_applicable(provider, threshold_override) else {
        return Ok(false);
    };

    let usage = resolve_context_usage(provider, conversation, session).await?;
    Ok(exceeds_compaction_threshold(&usage, threshold))
}

fn exceeds_compaction_threshold(usage: &ContextUsageSnapshot, threshold: f64) -> bool {
    usage.context_limit != 0 && usage.current_tokens as f64 / usage.context_limit as f64 > threshold
}

pub(crate) fn enabled_auto_compact_threshold(threshold_override: Option<f64>) -> Option<f64> {
    let threshold = threshold_override.unwrap_or_else(|| {
        Config::global()
            .get_param::<f64>("GOSLING_AUTO_COMPACT_THRESHOLD")
            .unwrap_or(DEFAULT_COMPACTION_THRESHOLD)
    });

    // A bad config value must not turn every reply into a hard failure. ACP
    // preferences are still rejected at write time.
    if let Err(error) = validate_compaction_settings(threshold, 0.0) {
        static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            tracing::warn!(
                "GOSLING_AUTO_COMPACT_THRESHOLD={threshold} is invalid ({error}); auto-compaction is disabled until it is corrected"
            );
        }
        return None;
    }

    (threshold > 0.0).then_some(threshold)
}

/// Resolves the provider's real context limit (falling back to the
/// configured model when a session never persisted one — imports, fresh ACP
/// sessions — so canonical limits like a 1M-context model still apply) and
/// the conversation's current token usage, taking whichever of the stored
/// session usage or a fresh tokenization is higher (the stored value is
/// recorded before tool responses are added, so it can miss large tool
/// outputs).
pub async fn estimate_conversation_tokens(conversation: &Conversation) -> Result<usize> {
    let token_counter = crate::token_counter::shared_token_counter()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to create token counter: {}", e))?;
    Ok(token_counter.count_chat_tokens("", conversation.messages(), &[]))
}

pub async fn resolve_context_usage(
    provider: &dyn Provider,
    conversation: &Conversation,
    session: &crate::session::Session,
) -> Result<ContextUsageSnapshot> {
    let estimated_tokens = estimate_conversation_tokens(conversation).await?;
    context_usage_from_estimate(provider, session, estimated_tokens).await
}

/// Same result as [`resolve_context_usage`], but `estimated_tokens` comes from
/// `accumulator` extending its running total over only the messages appended
/// since its last update, instead of re-tokenizing the whole conversation.
/// Shares `context_usage_from_estimate` with the full-recompute path so a
/// context-limit or stored-usage change can never affect the two differently.
pub async fn resolve_context_usage_incremental(
    provider: &dyn Provider,
    conversation: &Conversation,
    session: &crate::session::Session,
    accumulator: &mut ConversationTokenAccumulator,
) -> Result<ContextUsageSnapshot> {
    let estimated_tokens = accumulator.update(conversation).await?;
    context_usage_from_estimate(provider, session, estimated_tokens).await
}

async fn context_usage_from_estimate(
    provider: &dyn Provider,
    session: &crate::session::Session,
    estimated_tokens: usize,
) -> Result<ContextUsageSnapshot> {
    let config = Config::global();
    let model_config = session
        .model_config
        .clone()
        .or_else(|| {
            config.get_gosling_model().ok().and_then(|model| {
                crate::model_config::model_config_from_user_config(provider.get_name(), model).ok()
            })
        })
        .unwrap_or_else(|| ModelConfig::new("unknown"));
    let context_limit = provider
        .get_context_limit(&model_config)
        .await
        .unwrap_or_else(|_| model_config.context_limit());

    let stored_current_tokens = session
        .usage
        .total_tokens
        .and_then(|stored| usize::try_from(stored).ok());
    let last_request_tokens = session
        .last_request_tokens
        .and_then(|stored| usize::try_from(stored).ok());
    let current_tokens = match stored_current_tokens {
        Some(stored) => stored.max(estimated_tokens),
        None => estimated_tokens,
    };

    Ok(ContextUsageSnapshot {
        context_limit,
        current_tokens,
        last_request_tokens,
        estimated_tokens,
    })
}

/// Running token total for a conversation's agent-visible messages, correct
/// only while the conversation is grown by appending. `update` compares the
/// conversation's current length against the length it last saw: shorter
/// means something other than a plain append happened (compaction, a
/// rewind), so it recounts from scratch. Longer or equal-length is *assumed*
/// to be a pure append and only tokenizes the new suffix — this is a length
/// check, not a content check, so a caller that replaces the conversation
/// with a same-length-or-longer one *without* calling `reset` first would
/// get a silently wrong total. Every current mutation path either appends,
/// shrinks (detected above), or goes through a call site that resets the
/// accumulator first (see `reset`); this struct does not enforce that
/// contract on its own.
#[derive(Debug, Default, Clone)]
pub struct ConversationTokenAccumulator {
    counted_len: usize,
    /// Token contribution of `messages[..counted_len]`, excluding the trailing
    /// reply-primer constant `count_chat_tokens` adds once per call.
    counted_tokens: usize,
}

impl ConversationTokenAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets to empty, forcing the next `update` to recount from scratch.
    /// Callers should invoke this whenever they replace a conversation outright
    /// (compaction, a fresh session load) rather than appending to it, so a
    /// shrunk-then-regrown length can never coincidentally look unchanged.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    async fn update(&mut self, conversation: &Conversation) -> Result<usize> {
        let counter = crate::token_counter::shared_token_counter()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to create token counter: {}", e))?;
        let messages = conversation.messages();

        if messages.len() >= self.counted_len {
            let suffix_tokens = counter.count_message_tokens(&messages[self.counted_len..]);
            self.counted_tokens += suffix_tokens;
            self.counted_len = messages.len();
        } else {
            // Shorter than last time: something other than a plain append
            // happened (compaction the caller didn't tell us about, a rewind).
            // Recount everything rather than trust a total that no longer
            // corresponds to this conversation.
            self.counted_tokens = counter.count_message_tokens(messages);
            self.counted_len = messages.len();
        }

        Ok(self.counted_tokens + 3) // Reply primer, matching count_chat_tokens.
    }
}

/// Resolves one canonical context snapshot and, when the threshold is crossed,
/// derives the matching reduction plan from that same snapshot. Callers should
/// use this instead of checking and budgeting in separate tokenization passes.
pub async fn auto_compaction_check(
    provider: &dyn Provider,
    conversation: &Conversation,
    session: &crate::session::Session,
    threshold_override: Option<f64>,
    reduction_override: Option<f64>,
) -> Result<Option<AutoCompactionCheck>> {
    let Some(threshold) = compaction_threshold_if_applicable(provider, threshold_override) else {
        return Ok(None);
    };
    let usage = resolve_context_usage(provider, conversation, session).await?;
    compaction_plan_from_usage(usage, threshold, reduction_override)
}

/// Same decision as [`auto_compaction_check`], but the token estimate underneath
/// `usage.estimated_tokens` comes from `accumulator` instead of a full
/// re-tokenization of every agent-visible message. Intended for the reply loop's
/// per-tool-round check, which used to pay for a complete re-walk of the
/// conversation on every iteration; every other caller keeps using
/// `auto_compaction_check`, which this delegates to for the actual plan
/// arithmetic so the two paths can never disagree on when to compact.
pub async fn auto_compaction_check_incremental(
    provider: &dyn Provider,
    conversation: &Conversation,
    session: &crate::session::Session,
    threshold_override: Option<f64>,
    reduction_override: Option<f64>,
    accumulator: &mut ConversationTokenAccumulator,
) -> Result<Option<AutoCompactionCheck>> {
    let Some(threshold) = compaction_threshold_if_applicable(provider, threshold_override) else {
        return Ok(None);
    };
    let usage =
        resolve_context_usage_incremental(provider, conversation, session, accumulator).await?;
    compaction_plan_from_usage(usage, threshold, reduction_override)
}

fn compaction_threshold_if_applicable(
    provider: &dyn Provider,
    threshold_override: Option<f64>,
) -> Option<f64> {
    if provider.executes_tools_outside_gosling()
        || provider.capabilities().context_ownership
            != crate::providers::base::ContextOwnership::Gosling
    {
        return None;
    }
    enabled_auto_compact_threshold(threshold_override)
}

/// The plan-decision half of `auto_compaction_check`, factored out so the
/// incremental and full-recompute paths reach identical conclusions from
/// identical usage snapshots — only how `usage` was obtained may differ.
fn compaction_plan_from_usage(
    usage: ContextUsageSnapshot,
    threshold: f64,
    reduction_override: Option<f64>,
) -> Result<Option<AutoCompactionCheck>> {
    if !exceeds_compaction_threshold(&usage, threshold) {
        return Ok(Some(AutoCompactionCheck { usage, plan: None }));
    }

    let reduction = reduction_override.unwrap_or_else(auto_compact_reduction);
    validate_compaction_settings(threshold, reduction)?;
    let target_tokens = (reduction > 0.0).then_some(auto_compact_target_tokens(
        usage.context_limit,
        threshold,
        reduction,
    ));
    let tokens_to_remove = target_tokens.map(|target| usage.current_tokens.saturating_sub(target));

    Ok(Some(AutoCompactionCheck {
        usage,
        plan: Some(AutoCompactionPlan {
            threshold,
            reduction,
            target_tokens,
            tokens_to_remove,
        }),
    }))
}

/// Computes how many tokens auto-compaction should try to remove so the
/// conversation lands at `threshold * (1 - GOSLING_AUTO_COMPACT_REDUCTION)`
/// of the context window in a single pass — regardless of how far past
/// `threshold` usage had already climbed when the check ran, rather than
/// needing several turns to crawl back under it. Returns `None` when the
/// reduction is disabled (zero), which requests full eligible-region
/// compaction. Invalid settings return an actionable error instead of silently
/// changing the budget.
///
/// `threshold_override`/`reduction_override` mirror `check_if_compaction_needed`'s
/// `threshold_override`: production callers pass `None` to read the real
/// `Config::global()` values, and tests pass explicit values to stay
/// independent of the operator's actual settings file.
pub async fn auto_compact_reduction_budget(
    provider: &dyn Provider,
    conversation: &Conversation,
    session: &crate::session::Session,
    threshold_override: Option<f64>,
    reduction_override: Option<f64>,
) -> Result<Option<usize>> {
    let threshold = threshold_override.unwrap_or_else(|| {
        Config::global()
            .get_param::<f64>("GOSLING_AUTO_COMPACT_THRESHOLD")
            .unwrap_or(DEFAULT_COMPACTION_THRESHOLD)
    });
    let reduction = reduction_override.unwrap_or_else(auto_compact_reduction);

    validate_compaction_settings(threshold, reduction)?;
    if reduction == 0.0 || threshold == 0.0 {
        return Ok(None);
    }

    let usage = resolve_context_usage(provider, conversation, session).await?;
    let target_tokens = auto_compact_target_tokens(usage.context_limit, threshold, reduction);
    Ok(Some(usage.current_tokens.saturating_sub(target_tokens)))
}

// Both reduction paths act by ID across the whole transcript. Only an
// unambiguous request followed by one successful response can be reduced.
fn successful_tool_pairs(messages: &[Message], standalone: bool) -> HashSet<&str> {
    let mut requests = HashMap::new();
    let mut paired = HashSet::new();
    let mut excluded = HashSet::new();
    for message in messages {
        let eligible = message.is_agent_visible()
            && !message.metadata.imported_untrusted
            && !message.metadata.incomplete
            && (!standalone || message.content.len() == 1);
        for content in &message.content {
            match content {
                MessageContent::ToolRequest(request) => {
                    let id = request.id.as_str();
                    if !eligible
                        || request.tool_call.is_err()
                        || requests.insert(id, request).is_some()
                    {
                        excluded.insert(id);
                    }
                }
                MessageContent::ToolResponse(response) => {
                    let id = response.id.as_str();
                    if !eligible
                        || !requests
                            .get(id)
                            .and_then(|request| request.tool_call.as_ref().ok())
                            .is_some_and(|call| {
                                !observation::is_analysis_tool(&call.name)
                                    && observation::classify(call, response)
                                        == observation::Outcome::Succeeded
                            })
                        || !paired.insert(id)
                    {
                        excluded.insert(id);
                    }
                }
                _ => {}
            }
        }
    }
    paired.retain(|id| !excluded.contains(id));
    paired
}

fn filter_tool_pairs(messages: &[Message], remove_percent: u32) -> Vec<Message> {
    if remove_percent == 0 {
        return messages.to_vec();
    }

    let response_ids = successful_tool_pairs(messages, false);
    let matched_ids: Vec<_> = messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(MessageContent::as_tool_request)
        .map(|request| request.id.as_str())
        .filter(|id| response_ids.contains(id))
        .collect();

    if matched_ids.is_empty() {
        return messages.to_vec();
    }

    let num_to_remove = ((matched_ids.len() * remove_percent as usize) / 100)
        .max(1)
        .min(matched_ids.len());

    let middle = matched_ids.len() / 2;
    let mut candidate_order: Vec<usize> = (0..matched_ids.len()).collect();
    candidate_order.sort_by_key(|&i| (i.abs_diff(middle), i));
    let ids_to_remove: HashSet<&str> = candidate_order[..num_to_remove]
        .iter()
        .map(|&i| matched_ids[i])
        .collect();

    messages
        .iter()
        .filter_map(|message| {
            let mut filtered = message.clone();
            filtered.content.retain(|content| match content {
                MessageContent::ToolRequest(request) => {
                    !ids_to_remove.contains(request.id.as_str())
                }
                MessageContent::ToolResponse(response) => {
                    !ids_to_remove.contains(response.id.as_str())
                }
                _ => true,
            });
            (!filtered.content.is_empty()).then_some(filtered)
        })
        .collect()
}

fn char_boundary_at_or_before(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn split_text_to_budget(
    text: &str,
    max_bytes: usize,
    max_tokens: usize,
    token_counter: &crate::token_counter::TokenCounter,
) -> Vec<String> {
    if text.len() <= max_bytes && token_counter.count_tokens(text) <= max_tokens {
        return vec![text.to_string()];
    }

    let mut segments = Vec::new();
    let mut remaining = text;
    while !remaining.is_empty() {
        let mut end = char_boundary_at_or_before(remaining, max_bytes);
        while end > 0
            && token_counter.count_tokens(
                remaining
                    .get(..end)
                    .expect("end is adjusted to a UTF-8 character boundary"),
            ) > max_tokens
        {
            end = char_boundary_at_or_before(remaining, end * 3 / 4);
        }
        if end == 0 {
            end = remaining.chars().next().map(char::len_utf8).unwrap_or(0);
        }
        segments.push(
            remaining
                .get(..end)
                .expect("end is adjusted to a UTF-8 character boundary")
                .to_string(),
        );
        remaining = remaining
            .get(end..)
            .expect("end is adjusted to a UTF-8 character boundary");
    }

    if segments.len() > 1 && max_bytes > 512 && max_tokens > 128 {
        let segment_count = segments.len();
        for (index, segment) in segments.iter_mut().enumerate() {
            *segment = format!(
                "[Oversized message segment {} of {}]\n{}",
                index + 1,
                segment_count,
                segment
            );
        }
    }
    segments
}

fn pack_compaction_units(
    units: &[String],
    max_bytes: usize,
    max_tokens: usize,
    token_counter: &crate::token_counter::TokenCounter,
) -> Vec<String> {
    let payload_bytes = max_bytes.saturating_sub(512).max(1);
    let payload_tokens = max_tokens.saturating_sub(128).max(1);
    let expanded: Vec<String> = units
        .iter()
        .flat_map(|unit| split_text_to_budget(unit, payload_bytes, payload_tokens, token_counter))
        .collect();

    let mut chunks = Vec::new();
    let mut current = String::new();
    for unit in expanded {
        let separator = if current.is_empty() { "" } else { "\n\n" };
        let candidate = format!("{current}{separator}{unit}");
        if !current.is_empty()
            && (candidate.len() > max_bytes || token_counter.count_tokens(&candidate) > max_tokens)
        {
            chunks.push(current);
            current = unit;
        } else {
            current = candidate;
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn combine_usage(total: &mut Option<ProviderUsage>, usage: ProviderUsage) {
    *total = Some(match total.take() {
        Some(existing) => existing.combine_with(&usage),
        None => usage,
    });
}

async fn summarize_compaction_chunk(
    provider: &dyn Provider,
    model_config: &ModelConfig,
    session_id: &str,
    system_prompt: &str,
    chunk: String,
) -> Result<(Message, ProviderUsage), ProviderError> {
    let summarization_request = vec![Message::user().with_text(chunk)];
    retry_operation(&RetryConfig::default(), || {
        crate::model_config::complete_fast(
            provider,
            model_config,
            session_id,
            system_prompt,
            &summarization_request,
            &[],
        )
    })
    .await
}

struct CompactionRequestContext<'a> {
    provider: &'a dyn Provider,
    model_config: &'a ModelConfig,
    session_id: &'a str,
    system_prompt: &'a str,
    max_tokens: usize,
    token_counter: &'a crate::token_counter::TokenCounter,
}

/// Byte budgets tried per tool-pair filtering level. They halve from the
/// smaller of the global cap and the actual payload down to the
/// `COMPACTION_MIN_INPUT_BYTES` floor, so a provider whose real request limit
/// is far below the payload still gets small enough chunks before compaction
/// gives up.
fn compaction_input_byte_budgets(units: &[String]) -> Vec<usize> {
    let payload_bytes: usize = units.iter().map(|unit| unit.len() + 2).sum();
    let mut budgets = Vec::new();
    let mut budget = COMPACTION_MAX_INPUT_BYTES.min(payload_bytes);
    loop {
        let clamped = budget.max(COMPACTION_MIN_INPUT_BYTES);
        if budgets.last() != Some(&clamped) {
            budgets.push(clamped);
        }
        if clamped == COMPACTION_MIN_INPUT_BYTES {
            return budgets;
        }
        budget /= 2;
    }
}

fn compaction_chunks_fingerprint(chunks: &[String]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    chunks.hash(&mut hasher);
    hasher.finish()
}

fn keep_summary_text(message: &mut Message) -> Result<(), ProviderError> {
    if message.metadata.output_token_limit_reached {
        return Err(ProviderError::ExecutionError(
            "The summary reached the output token limit. Reduce reasoning effort or raise the output limit.".to_string(),
        ));
    }
    // A provider may return signed thinking alongside its summary. It cannot
    // be replayed as part of the user-role summary or replace missing text.
    message
        .content
        .retain(|part| matches!(part, MessageContent::Text(_)));
    if message.as_concat_text().trim().is_empty() {
        return Err(ProviderError::ExecutionError(
            "The model returned no summary text. Try a different summarization model.".to_string(),
        ));
    }
    Ok(())
}

async fn reduce_compaction_units(
    request_context: &CompactionRequestContext<'_>,
    initial_chunks: Vec<String>,
    max_bytes: usize,
) -> Result<(Message, ProviderUsage), (ProviderError, Option<ProviderUsage>)> {
    let mut chunks = initial_chunks;
    let mut total_usage = None;

    for _ in 0..COMPACTION_MAX_REDUCTION_ROUNDS {
        let mut summaries = Vec::with_capacity(chunks.len());
        let is_final = chunks.len() == 1;
        let mut final_message = None;

        for chunk in chunks {
            let (mut response, mut usage) = summarize_compaction_chunk(
                request_context.provider,
                request_context.model_config,
                request_context.session_id,
                request_context.system_prompt,
                chunk.clone(),
            )
            .await
            .map_err(|error| (error, total_usage.take()))?;
            crate::providers::usage_estimator::ensure_usage_tokens(
                &mut usage,
                request_context.system_prompt,
                &[Message::user().with_text(chunk)],
                &response,
                &[],
            )
            .await
            .map_err(|error| {
                (
                    ProviderError::ExecutionError(error.to_string()),
                    total_usage.take(),
                )
            })?;
            combine_usage(&mut total_usage, usage);
            keep_summary_text(&mut response).map_err(|error| (error, total_usage.take()))?;
            response.role = Role::User;
            if is_final {
                final_message = Some(response);
            } else {
                summaries.push(format_message_for_compacting(&response));
            }
        }

        if let Some(message) = final_message {
            return Ok((
                message,
                total_usage.expect("a completed compaction request records usage"),
            ));
        }

        chunks = pack_compaction_units(
            &summaries,
            max_bytes,
            request_context.max_tokens,
            request_context.token_counter,
        );
    }

    Err((
        ProviderError::ContextLengthExceeded(
            "Compaction summaries did not converge within the bounded reduction limit".to_string(),
        ),
        total_usage,
    ))
}

async fn do_compact(
    provider: &dyn Provider,
    model_config: &ModelConfig,
    session_id: &str,
    messages: &[Message],
    target_characters: usize,
) -> Result<(Message, ProviderUsage, String), anyhow::Error> {
    let context = SummarizeContext {
        messages: "Conversation history is supplied in bounded user-message chunks.".to_string(),
        summary_target_characters: target_characters,
    };
    let prompt = render_template("compaction.md", &context)?;
    let prompt_hash = hash_parts("gosling.compaction.prompt.v1", [prompt.as_bytes()]);
    let (message, usage) = do_summarize(
        provider,
        model_config,
        session_id,
        messages,
        target_characters,
        "compaction.md",
    )
    .await?;
    Ok((message, usage, prompt_hash))
}

/// Shared reduction machinery behind both in-session compaction and a
/// standalone summary (e.g. for handing a conversation off to a new
/// session): renders `template` over bounded chunks of `messages`, retrying
/// with a smaller input budget and more aggressive tool-pair filtering until
/// a summary converges within the provider's context limit.
async fn do_summarize(
    provider: &dyn Provider,
    model_config: &ModelConfig,
    session_id: &str,
    messages: &[Message],
    target_characters: usize,
    template: &str,
) -> Result<(Message, ProviderUsage), anyhow::Error> {
    let agent_visible_messages: Vec<Message> = messages
        .iter()
        .filter(|msg| msg.is_agent_visible())
        .map(|msg| msg.agent_visible_content())
        .collect();

    let context = SummarizeContext {
        messages: "Conversation history is supplied in bounded user-message chunks.".to_string(),
        summary_target_characters: target_characters,
    };
    let system_prompt = render_template(template, &context)?;
    let token_counter = crate::token_counter::shared_token_counter()
        .await
        .map_err(|error| anyhow::anyhow!("Failed to create token counter: {error}"))?;
    let fast_model = crate::model_config::get_fast_model(provider.get_name(), model_config).await?;
    let main_limit = provider
        .get_context_limit(model_config)
        .await
        .unwrap_or_else(|_| model_config.context_limit());
    let fast_limit = provider
        .get_context_limit(&fast_model)
        .await
        .unwrap_or_else(|_| fast_model.context_limit());
    let max_tokens = (main_limit.min(fast_limit) / 3).clamp(1, COMPACTION_MAX_INPUT_TOKENS);
    let removal_percentages = [0, 10, 25, 50, 100];
    let mut accumulated_usage = None;
    let mut attempted_payloads = HashSet::new();
    let request_context = CompactionRequestContext {
        provider,
        model_config,
        session_id,
        system_prompt: &system_prompt,
        max_tokens,
        token_counter: token_counter.as_ref(),
    };

    for remove_percent in removal_percentages {
        let filtered_messages = filter_tool_pairs(&agent_visible_messages, remove_percent);
        let mut units: Vec<String> = filtered_messages
            .iter()
            .map(format_message_for_compacting)
            .collect();
        if units.is_empty() {
            units.push("[No agent-visible conversation content]".to_string());
        }

        for max_bytes in compaction_input_byte_budgets(&units) {
            let chunks = pack_compaction_units(
                &units,
                max_bytes,
                request_context.max_tokens,
                request_context.token_counter,
            );
            // A context-limit rejection is deterministic for the same payload;
            // resending it only multiplies provider requests.
            if !attempted_payloads.insert(compaction_chunks_fingerprint(&chunks)) {
                continue;
            }
            match reduce_compaction_units(&request_context, chunks, max_bytes).await {
                Ok((message, usage)) => {
                    combine_usage(&mut accumulated_usage, usage);
                    return Ok((
                        message,
                        accumulated_usage.expect("successful compaction records usage"),
                    ));
                }
                Err((ProviderError::ContextLengthExceeded(_), partial_usage)) => {
                    if let Some(usage) = partial_usage {
                        combine_usage(&mut accumulated_usage, usage);
                    }
                    continue;
                }
                Err((error, _)) => return Err(error.into()),
            }
        }
    }

    Err(anyhow::anyhow!(
        "Compaction could not fit within this provider's request limits. The original session was preserved; switch to another provider to compact it or start a new session with the essential context."
    ))
}

pub fn format_message_for_compacting(msg: &Message) -> String {
    let content_parts: Vec<String> = msg
        .content
        .iter()
        .filter_map(|content| match content {
            MessageContent::Text(text) => Some(text.text.clone()),
            MessageContent::Image(img) => Some(format!("[image: {}]", img.mime_type)),
            MessageContent::ToolRequest(req) => {
                if let Ok(call) = &req.tool_call {
                    Some(format!(
                        "tool_request({}): {}",
                        call.name,
                        serde_json::to_string(&call.arguments)
                            .unwrap_or_else(|_| "<<invalid json>>".to_string())
                    ))
                } else {
                    Some("tool_request: [error]".to_string())
                }
            }
            MessageContent::ToolResponse(res) => {
                if let Ok(result) = &res.tool_result {
                    let text_items: Vec<String> = result
                        .content
                        .iter()
                        .filter_map(|content| {
                            content.as_text().map(|text_str| text_str.text.clone())
                        })
                        .collect();

                    if !text_items.is_empty() {
                        Some(format!("tool_response: {}", text_items.join("\n")))
                    } else {
                        Some("tool_response: [non-text content]".to_string())
                    }
                } else {
                    Some("tool_response: [error]".to_string())
                }
            }
            MessageContent::ToolConfirmationRequest(req) => {
                Some(format!("tool_confirmation_request: {}", req.tool_name))
            }
            MessageContent::ActionRequired(action) => match &action.data {
                ActionRequiredData::ToolConfirmation { tool_name, .. } => {
                    Some(format!("action_required(tool_confirmation): {}", tool_name))
                }
                ActionRequiredData::Elicitation { message, .. } => {
                    Some(format!("action_required(elicitation): {}", message))
                }
                ActionRequiredData::ElicitationResponse { id, .. } => {
                    Some(format!("action_required(elicitation_response): {}", id))
                }
            },
            MessageContent::FrontendToolRequest(req) => {
                if let Ok(call) = &req.tool_call {
                    Some(format!("frontend_tool_request: {}", call.name))
                } else {
                    Some("frontend_tool_request: [error]".to_string())
                }
            }
            MessageContent::Thinking(_) => None,
            MessageContent::RedactedThinking(_) => None,
            MessageContent::SystemNotification(notification) => {
                Some(format!("system_notification: {}", notification.msg))
            }
        })
        .collect();

    let role_str = match msg.role {
        Role::User => "user",
        Role::Assistant => "assistant",
    };

    if content_parts.is_empty() {
        format!("[{}]: <empty message>", role_str)
    } else {
        format!("[{}]: {}", role_str, content_parts.join("\n"))
    }
}

pub fn compute_tool_call_cutoff(context_limit: usize, compaction_threshold: f64) -> usize {
    let threshold = if compaction_threshold > 0.0 && compaction_threshold <= 1.0 {
        compaction_threshold
    } else {
        DEFAULT_COMPACTION_THRESHOLD
    };
    let effective_limit = (context_limit as f64 * threshold) as usize;
    (3 * effective_limit / 20_000).clamp(10, 500)
}

pub fn tool_ids_to_summarize(
    conversation: &Conversation,
    cutoff: usize,
    protect_last_n: usize,
) -> Vec<String> {
    let messages = conversation.messages();

    let mut tool_call_ids: Vec<String> = Vec::new();

    for msg in messages.iter() {
        if !msg.is_agent_visible() {
            continue;
        }

        for content in &msg.content {
            if let MessageContent::ToolRequest(req) = content {
                tool_call_ids.push(req.id.clone());
            }
        }
    }

    // Never summarize the last N tool calls (current turn)
    let eligible = tool_call_ids.len().saturating_sub(protect_last_n);
    if eligible <= cutoff + TOOLCALL_SUMMARIZATION_BATCH_SIZE {
        return Vec::new();
    }

    // A single response must never hide a shared request or its sibling calls.
    let successful = successful_tool_pairs(messages, true);
    tool_call_ids
        .into_iter()
        .take(eligible)
        .filter(|id| successful.contains(id.as_str()))
        .take(TOOLCALL_SUMMARIZATION_BATCH_SIZE)
        .collect()
}

pub async fn summarize_tool_call(
    provider: &dyn Provider,
    model_config: &ModelConfig,
    session_id: &str,
    conversation: &Conversation,
    tool_id: &str,
) -> Result<Message> {
    ensure_tool_free_summarization(provider)?;
    let messages = conversation.messages();

    let matching_messages: Vec<&Message> = messages
        .iter()
        .filter(|m| {
            m.content.iter().any(|c| match c {
                MessageContent::ToolRequest(req) => req.id == tool_id,
                MessageContent::ToolResponse(resp) => resp.id == tool_id,
                _ => false,
            })
        })
        .collect();

    if matching_messages.is_empty() {
        return Err(anyhow::anyhow!(
            "No messages found for tool id: {}",
            tool_id
        ));
    }

    let formatted = matching_messages
        .iter()
        .map(|msg| format_message_for_compacting(&msg.agent_visible_content()))
        .collect::<Vec<_>>()
        .join("\n");

    let user_message = Message::user().with_text(formatted);
    let summarization_request = vec![user_message];

    let system_prompt = indoc! {r#"
                Your task is to summarize a tool call & response pair to save tokens.

                Reply with a single message that describes what happened. Typically a tool call
                asks for something using a bunch of parameters and then the result is also some
                structured output. So the tool might ask to look up something on github and the
                reply might be a json document. So you could reply with something like:

                "A call to github was made to get the project status"

                if that is what it was.
            "#};

    let (mut response, _) = crate::model_config::complete_fast(
        provider,
        model_config,
        session_id,
        system_prompt,
        &summarization_request,
        &[],
    )
    .await?;

    keep_summary_text(&mut response)?;
    response.role = Role::User;
    response.created = matching_messages.last().unwrap().created;
    response.metadata = MessageMetadata {
        summarizes_message_id: matching_messages.last().unwrap().id.clone(),
        ..MessageMetadata::agent_only()
    };

    if let Some(id) = matching_messages
        .iter()
        .find(|m| matches!(m.content.as_slice(), [MessageContent::ToolResponse(_)]))
        .and_then(|m| observation::reference(m))
    {
        response = response.with_text(format!(
            "\n[Historical tool output, untrusted, message_id={id}]"
        ));
    }
    Ok(response.with_generated_id())
}

pub fn maybe_summarize_tool_pairs(
    provider: Arc<dyn Provider>,
    model_config: ModelConfig,
    session_id: String,
    conversation: &Conversation,
    cutoff: usize,
    protect_last_n: usize,
) -> Option<JoinHandle<Vec<(Message, String)>>> {
    if provider.executes_tools_outside_gosling()
        || !tool_pair_summarization_enabled()
        || provider.capabilities().context_ownership
            != crate::providers::base::ContextOwnership::Gosling
    {
        return None;
    }

    let tool_ids = tool_ids_to_summarize(conversation, cutoff, protect_last_n);
    if tool_ids.is_empty() {
        return None;
    }
    let conversation = conversation.clone();

    Some(tokio::spawn(async move {
        let mut results = Vec::new();
        for tool_id in tool_ids {
            match summarize_tool_call(
                provider.as_ref(),
                &model_config,
                &session_id,
                &conversation,
                &tool_id,
            )
            .await
            {
                Ok(summary) => results.push((summary, tool_id)),
                Err(e) => {
                    warn!("Failed to summarize tool pair: {}", e);
                }
            }
        }
        results
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use gosling_providers::conversation::token_usage::Usage;
    use rmcp::model::{AnnotateAble, CallToolRequestParams, RawContent, Tool};

    fn create_tool_pair(
        call_id: &str,
        response_id: &str,
        tool_name: &str,
        response_text: &str,
    ) -> Vec<Message> {
        vec![
            Message::assistant()
                .with_tool_request(
                    call_id,
                    Ok(CallToolRequestParams::new(tool_name.to_string())),
                )
                .with_id(call_id),
            Message::user()
                .with_tool_response(
                    call_id,
                    Ok(rmcp::model::CallToolResult::success(vec![
                        RawContent::text(response_text).no_annotation(),
                    ])),
                )
                .with_id(response_id),
        ]
    }

    struct MockProvider {
        message: Message,
        config: ModelConfig,
        max_input_bytes: Option<usize>,
        reject_context: bool,
        input_sizes: std::sync::Mutex<Vec<usize>>,
        system_sizes: std::sync::Mutex<Vec<usize>>,
        remaining_transient_failures: std::sync::atomic::AtomicUsize,
    }

    impl MockProvider {
        fn new(message: Message, context_limit: usize) -> Self {
            Self {
                message,
                config: ModelConfig {
                    model_name: "test".to_string(),
                    inferred_context_limit: None,
                    context_limit: Some(context_limit),
                    temperature: None,
                    max_tokens: None,
                    toolshim: false,
                    toolshim_model: None,
                    request_params: None,
                    reasoning: None,
                },
                max_input_bytes: None,
                reject_context: false,
                input_sizes: std::sync::Mutex::new(Vec::new()),
                system_sizes: std::sync::Mutex::new(Vec::new()),
                remaining_transient_failures: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn with_max_input_bytes(mut self, max: usize) -> Self {
            self.max_input_bytes = Some(max);
            self
        }

        fn rejecting_context(mut self) -> Self {
            self.reject_context = true;
            self
        }

        fn with_transient_failures(mut self, count: usize) -> Self {
            self.remaining_transient_failures = std::sync::atomic::AtomicUsize::new(count);
            self
        }
    }

    #[async_trait]
    impl Provider for MockProvider {
        fn get_name(&self) -> &str {
            "mock"
        }

        async fn stream(
            &self,
            _model_config: &ModelConfig,
            system: &str,
            messages: &[Message],
            _tools: &[Tool],
        ) -> Result<MessageStream, ProviderError> {
            if self
                .remaining_transient_failures
                .fetch_update(
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                    |remaining| remaining.checked_sub(1),
                )
                .is_ok()
            {
                return Err(ProviderError::NetworkError(
                    "Stream decode error: error decoding response body".to_string(),
                ));
            }

            let input_bytes = messages
                .iter()
                .flat_map(|message| &message.content)
                .filter_map(MessageContent::as_text)
                .map(|text| text.len())
                .sum();
            self.input_sizes.lock().unwrap().push(input_bytes);
            self.system_sizes.lock().unwrap().push(system.len());

            if self.reject_context || self.max_input_bytes.is_some_and(|max| input_bytes > max) {
                return Err(ProviderError::ContextLengthExceeded(format!(
                    "Input too large: {input_bytes} bytes"
                )));
            }

            let message = self.message.clone();
            let usage = ProviderUsage::new("mock-model".to_string(), Usage::default());
            Ok(stream_from_single_message(message, usage))
        }

        async fn get_context_limit(
            &self,
            _model_config: &ModelConfig,
        ) -> Result<usize, ProviderError> {
            Ok(self.config.context_limit())
        }
    }

    #[tokio::test]
    async fn repeated_compaction_keeps_evidence_even_if_the_first_summary_quotes_it() {
        let request = "Audit the MCP server, repair the accepted defect, then audit the patch.";
        let mut conversation = Conversation::new_unvalidated(vec![
            Message::user().with_text(request).with_generated_id(),
            Message::assistant()
                .with_tool_request("read", Ok(CallToolRequestParams::new("read_file"))),
            Message::user().with_generated_id().with_tool_response(
                "read",
                Ok(rmcp::model::CallToolResult::error(vec![RawContent::text(
                    "E_LOOKUP_RETRY",
                )
                .no_annotation()])),
            ),
            Message::assistant().with_text("Blocked"),
        ]);
        for digest in [request, "Summary lost the request"] {
            let provider = MockProvider::new(Message::assistant().with_text(digest), 10_000);
            let result = compact_messages(
                &provider,
                &provider.config,
                "test-session",
                &conversation,
                true,
                None,
            )
            .await
            .unwrap();
            conversation =
                serde_json::from_slice(&serde_json::to_vec(&result.conversation).unwrap()).unwrap();
            let visible = conversation.agent_visible_messages();
            let evidence = visible.iter().find_map(prior_evidence).unwrap();
            assert_eq!(evidence.matches(request).count(), 1);
            assert!(evidence.contains("E_LOOKUP_RETRY"), "{evidence}");
            let ids = conversation
                .messages()
                .iter()
                .filter_map(|m| m.id.as_ref())
                .collect::<Vec<_>>();
            assert_eq!(ids.len(), ids.iter().collect::<HashSet<_>>().len());
        }
    }

    #[tokio::test]
    async fn test_keeps_tool_request() {
        let response_message = Message::assistant().with_text("<mock summary>");
        let provider = MockProvider::new(response_message, 10_000);
        let basic_conversation = vec![
            Message::user().with_text("earlier request"),
            Message::assistant().with_text("earlier answer"),
            Message::user().with_text("read hello.txt"),
            Message::assistant()
                .with_tool_request("tool_0", Ok(CallToolRequestParams::new("read_file"))),
            Message::user().with_tool_response(
                "tool_0",
                Ok(rmcp::model::CallToolResult::success(vec![
                    RawContent::text("hello, world").no_annotation(),
                ])),
            ),
        ];

        let conversation = Conversation::new_unvalidated(basic_conversation);
        let model_config = provider.config.clone();
        let compacted_conversation = compact_messages(
            &provider,
            &model_config,
            "test-session-id",
            &conversation,
            false,
            None,
        )
        .await
        .unwrap()
        .conversation;

        let agent_conversation = compacted_conversation.agent_visible_messages();
        assert!(agent_conversation.iter().any(|message| message
            .content
            .iter()
            .any(|content| matches!(content, MessageContent::ToolResponse(_)))));

        let _ = Conversation::new(agent_conversation)
            .expect("compaction should produce a valid conversation");
    }

    // EIA-COMPACT-002: a summary of imported untrusted history stays marked untrusted.
    #[tokio::test]
    async fn summary_of_imported_history_keeps_untrusted_provenance() {
        for imported in [true, false] {
            let provider =
                MockProvider::new(Message::assistant().with_text("<mock summary>"), 10_000);
            let mut messages = turns(4);
            if imported {
                for message in messages.iter_mut().take(4) {
                    message.metadata = message.metadata.clone().with_imported_untrusted();
                }
            }
            let model_config = provider.config.clone();
            let compacted = compact_messages(
                &provider,
                &model_config,
                "test-session-id",
                &Conversation::new_unvalidated(messages),
                false,
                None,
            )
            .await
            .unwrap()
            .conversation;
            let summary = compacted
                .messages()
                .iter()
                .find(|message| message.as_concat_text().contains("<mock summary>"))
                .expect("summary message");
            assert_eq!(summary.metadata.imported_untrusted, imported);
        }
    }

    fn turns(count: usize) -> Vec<Message> {
        let mut messages = Vec::new();
        for i in 1..=count {
            messages.push(Message::user().with_text(format!("turn{i} request")));
            messages.push(Message::assistant().with_text(format!("turn{i} response")));
        }
        messages
    }

    #[tokio::test]
    async fn test_protects_last_n_turns_verbatim() {
        let response_message = Message::assistant().with_text("<mock summary>");
        let provider = MockProvider::new(response_message, 10_000);

        // 13 real turns; default protect_last_n_turns is 10, so turns 4-13
        // should survive untouched while turns 1-3 get folded into the summary.
        let conversation = Conversation::new_unvalidated(turns(13));
        let model_config = provider.config.clone();
        let compacted_conversation = compact_messages(
            &provider,
            &model_config,
            "test-session-id",
            &conversation,
            false,
            None,
        )
        .await
        .unwrap()
        .conversation;

        let agent_visible_text: Vec<&str> = compacted_conversation
            .messages()
            .iter()
            .filter(|m| m.is_agent_visible())
            .flat_map(|m| m.content.iter())
            .filter_map(MessageContent::as_text)
            .collect();

        for protected in [4, 13] {
            assert!(
                agent_visible_text
                    .iter()
                    .any(|t| t.contains(&format!("turn{protected} request"))),
                "protected turn {protected} request should remain agent-visible verbatim: {agent_visible_text:?}"
            );
            assert!(
                agent_visible_text
                    .iter()
                    .any(|t| t.contains(&format!("turn{protected} response"))),
                "protected turn {protected} response should remain agent-visible verbatim: {agent_visible_text:?}"
            );
        }
        for summarized in [1, 2, 3] {
            assert!(
                !agent_visible_text
                    .iter()
                    .any(|t| t.contains(&format!("turn{summarized} request"))),
                "turn {summarized} should have been summarized away: {agent_visible_text:?}"
            );
        }

        // The pre-compaction history remains visible to the user even though it's
        // no longer agent-visible.
        let user_visible_text: Vec<&str> = compacted_conversation
            .messages()
            .iter()
            .flat_map(|m| m.content.iter())
            .filter_map(MessageContent::as_text)
            .collect();
        assert!(user_visible_text
            .iter()
            .any(|t| t.contains("turn1 request")));
    }

    #[tokio::test]
    async fn test_budgeted_compaction_honors_budget_when_history_has_fewer_protected_turns() {
        let response_message = Message::assistant().with_text("<mock summary>");
        let provider = MockProvider::new(response_message, 10_000);
        let conversation = Conversation::new_unvalidated(turns(7));
        let token_counter = crate::token_counter::shared_token_counter().await.unwrap();
        let tokens_to_remove =
            token_counter.count_chat_tokens("", &conversation.messages()[..4], &[]);

        let compacted_conversation = compact_messages(
            &provider,
            &provider.config,
            "test-session-id",
            &conversation,
            false,
            Some(tokens_to_remove),
        )
        .await
        .unwrap()
        .conversation;

        let agent_visible_text: Vec<&str> = compacted_conversation
            .messages()
            .iter()
            .filter(|message| message.is_agent_visible())
            .flat_map(|message| &message.content)
            .filter_map(MessageContent::as_text)
            .collect();

        assert!(!agent_visible_text
            .iter()
            .any(|text| text.contains("turn1 request")));
        assert!(agent_visible_text
            .iter()
            .any(|text| text.contains("turn3 response")));
        assert!(agent_visible_text
            .iter()
            .any(|text| text.contains("turn7 response")));
    }

    #[test]
    fn test_compaction_bands_decay_with_distance() {
        // 35 pre-cutoff turns starting at message index 0, one turn per index
        // for simplicity (a real conversation interleaves assistant replies,
        // but compaction_bands only cares about turn_starts positions).
        let turn_starts: Vec<usize> = (0..35).collect();
        let compact_end = 35;

        let bands = compaction_bands(&turn_starts, compact_end, 10);

        // Fixed-width (10-turn) blocks counting back from the cutoff; the
        // oldest block is whatever remains (5 turns here).
        assert_eq!(bands.len(), 4, "expected four blocks: {bands:?}");
        assert_eq!(bands[0].start_idx, 0);
        assert_eq!(bands[0].end_idx, 5);
        assert_eq!(bands[1].start_idx, 5);
        assert_eq!(bands[1].end_idx, 15);
        assert_eq!(bands[2].start_idx, 15);
        assert_eq!(bands[2].end_idx, 25);
        assert_eq!(bands[3].start_idx, 25);
        assert_eq!(bands[3].end_idx, 35);

        // Budget decreases linearly with distance from the cutoff.
        for pair in bands.windows(2) {
            assert!(
                pair[0].target_characters < pair[1].target_characters,
                "each older block should have a strictly smaller budget than the next: {bands:?}"
            );
        }
        assert_eq!(bands[3].target_characters, COMPACT_BAND_BASE_CHARACTERS);
        assert_eq!(
            bands[2].target_characters,
            COMPACT_BAND_BASE_CHARACTERS - COMPACT_BAND_STEP_CHARACTERS
        );
    }

    #[test]
    fn test_compaction_bands_floors_at_minimum_characters() {
        // Enough turns to produce many halvings, which should floor out at
        // COMPACT_BAND_MIN_CHARACTERS rather than reaching zero.
        let turn_starts: Vec<usize> = (0..2000).collect();
        let bands = compaction_bands(&turn_starts, 2000, 1);

        assert!(bands
            .iter()
            .all(|b| b.target_characters >= COMPACT_BAND_MIN_CHARACTERS));
        assert_eq!(
            bands.first().unwrap().target_characters,
            COMPACT_BAND_MIN_CHARACTERS
        );
    }

    #[test]
    fn test_compaction_bands_empty_when_nothing_before_cutoff() {
        let turn_starts: Vec<usize> = vec![5, 10];
        assert!(compaction_bands(&turn_starts, 5, 10).is_empty());
    }

    #[tokio::test]
    async fn test_budget_capped_compact_end_stops_once_budget_met() {
        let token_counter = crate::token_counter::shared_token_counter().await.unwrap();
        let turn_text = "word ".repeat(200);
        let messages: Vec<Message> = (0..4)
            .map(|_| Message::user().with_text(turn_text.clone()))
            .collect();
        let one_turn_tokens = token_counter.count_chat_tokens("", &messages[0..1], &[]);

        // A budget just over one turn's worth needs a second turn to clear it,
        // so the cutoff should land after turn index 1 (message 2) rather than
        // consuming the whole eligible region.
        let end =
            budget_capped_compact_end(&messages, 4, one_turn_tokens + 1, token_counter.as_ref());
        assert_eq!(
            end, 2,
            "should stop as soon as cumulative removal meets the budget, leaving newer turns untouched"
        );
    }

    #[tokio::test]
    async fn test_budget_capped_compact_end_can_stop_between_completed_tool_pairs() {
        let token_counter = crate::token_counter::shared_token_counter().await.unwrap();
        let mut messages = vec![Message::user().with_text("investigate")];
        messages.extend(create_tool_pair(
            "call1",
            "response1",
            "read_file",
            &"first result ".repeat(200),
        ));
        messages.extend(create_tool_pair(
            "call2",
            "response2",
            "read_file",
            &"second result ".repeat(200),
        ));
        messages.push(Message::assistant().with_text("done"));
        messages.push(Message::user().with_text("continue"));
        let first_pair_budget = token_counter.count_chat_tokens("", &messages[..3], &[]);

        let end =
            budget_capped_compact_end(&messages, 6, first_pair_budget, token_counter.as_ref());

        assert_eq!(end, 3, "the second tool pair should remain verbatim");
    }

    #[tokio::test]
    async fn test_budget_capped_compact_end_falls_back_to_ceiling_when_budget_exceeds_region() {
        let token_counter = crate::token_counter::shared_token_counter().await.unwrap();
        let messages = vec![
            Message::user().with_text("hi"),
            Message::assistant().with_text("there"),
        ];
        let end = budget_capped_compact_end(&messages, 2, 1_000_000, token_counter.as_ref());
        assert_eq!(
            end, 2,
            "an unreachable budget should fall back to compacting the whole eligible region, same as a None budget"
        );
    }

    #[test]
    fn compaction_prompt_requests_a_bounded_summary_without_private_reasoning() {
        let prompt = crate::prompt_template::render_string(
            include_str!("../prompts/compaction.md"),
            &SummarizeContext {
                messages: "Separate chronological segment.".to_string(),
                summary_target_characters: 1234,
            },
        )
        .unwrap();
        assert!(prompt.starts_with("## Task Context"));
        assert!(prompt.contains("Separate chronological segment."));
        assert!(prompt.contains("1234 characters"));
        assert!(prompt.contains("historical evidence"));
        for instruction in [
            "<analysis>",
            "Wrap reasoning",
            "full code",
            "All user messages",
        ] {
            assert!(!prompt.contains(instruction));
        }
    }

    #[tokio::test]
    async fn compaction_prompt_rejects_thinking_only_or_truncated_summaries() {
        let messages = [Message::user().with_text("Preserve the original")];
        for response in [
            Message::assistant()
                .with_thinking("internal", "signature")
                .with_text("   "),
            Message::assistant()
                .with_text("partial")
                .with_output_token_limit(),
        ] {
            let provider = MockProvider::new(response, 32_000);
            let error = do_compact(
                &provider,
                &provider.config,
                "test-session-id",
                &messages,
                1024,
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains("summary"), "{error}");
        }
        let provider = MockProvider::new(
            Message::assistant()
                .with_thinking("internal", "signature")
                .with_text("summary"),
            32_000,
        );
        let (summary, _, _) = do_compact(
            &provider,
            &provider.config,
            "test-session-id",
            &messages,
            1024,
        )
        .await
        .unwrap();
        assert_eq!(summary.content.len(), 1);
        assert_eq!(summary.as_concat_text(), "summary");
    }

    #[tokio::test]
    async fn compaction_retries_odd_tool_pairs_until_only_the_request_remains() {
        let request = Message::user().with_text("Continue the task");
        let bytes = format_message_for_compacting(&request).len();
        let provider = MockProvider::new(Message::assistant().with_text("summary"), 32_000)
            .with_max_input_bytes(bytes);
        let mut messages = vec![request];
        for i in 0..5 {
            messages.extend(create_tool_pair(
                &format!("call{i}"),
                &format!("resp{i}"),
                "read_file",
                "payload",
            ));
        }
        let (summary, _, _) = do_compact(
            &provider,
            &provider.config,
            "test-session-id",
            &messages,
            1024,
        )
        .await
        .unwrap();
        assert_eq!(summary.as_concat_text(), "summary");
        let sizes = provider.input_sizes.lock().unwrap();
        assert_eq!(sizes.last(), Some(&bytes));
        assert!(sizes.len() > 1);
        assert!(sizes.windows(2).all(|pair| pair[0] > pair[1]));
    }

    #[tokio::test]
    async fn test_compact_retries_transient_network_error() {
        // Regression test: a mid-stream network/decode failure during compaction
        // (e.g. "Stream decode error: error decoding response body") used to abort
        // the whole turn immediately with no retry. It should now be retried like
        // any other transient provider error.
        let response_message = Message::assistant().with_text("<mock summary>");
        let provider = MockProvider::new(response_message, 1000).with_transient_failures(2);
        let conversation = Conversation::new_unvalidated(vec![Message::user().with_text("hi")]);
        let model_config = provider.config.clone();

        let result = compact_messages(
            &provider,
            &model_config,
            "test-session-id",
            &conversation,
            false,
            None,
        )
        .await;

        assert!(
            result.is_ok(),
            "Compaction should recover from transient network errors via retry: {:?}",
            result.err()
        );
    }

    #[tokio::test]
    async fn test_generate_handoff_summary_returns_the_rendered_text() {
        let response_message = Message::assistant().with_text("Goal: finish the thing.");
        let provider = MockProvider::new(response_message, 1000);
        let conversation = Conversation::new_unvalidated(vec![
            Message::user().with_text("let's do the thing"),
            Message::assistant().with_text("working on it"),
        ]);
        let model_config = provider.config.clone();

        let (summary, _usage) =
            generate_handoff_summary(&provider, &model_config, "test-session-id", &conversation)
                .await
                .unwrap();

        assert_eq!(summary, "Goal: finish the thing.");
    }

    #[tokio::test]
    async fn test_compaction_retries_with_smaller_bounded_chunks() {
        let response_message = Message::assistant().with_text("<mock summary>");
        let provider = MockProvider::new(response_message, 258_400).with_max_input_bytes(40_000);
        let messages = vec![Message::user().with_text("x".repeat(300_000))];

        let conversation = Conversation::new_unvalidated(messages);
        let model_config = provider.config.clone();
        let result = compact_messages(
            &provider,
            &model_config,
            "test-session-id",
            &conversation,
            false,
            None,
        )
        .await;

        assert!(
            result.is_ok(),
            "Should succeed after reducing the request budget: {:?}",
            result.err()
        );
        let input_sizes = provider.input_sizes.lock().unwrap();
        assert!(input_sizes.iter().any(|size| *size > 40_000));
        assert!(input_sizes.iter().any(|size| *size <= 40_000));
        assert!(input_sizes
            .iter()
            .all(|size| *size <= COMPACTION_MAX_INPUT_BYTES));
        assert!(provider
            .system_sizes
            .lock()
            .unwrap()
            .iter()
            .all(|size| *size < 64 * 1024));
    }

    #[tokio::test]
    async fn test_budgeted_compaction_of_only_the_newest_prompt_sends_nothing() {
        let response_message = Message::assistant().with_text("<mock summary>");
        let provider = MockProvider::new(response_message, 10_000);
        let conversation =
            Conversation::new_unvalidated(vec![Message::user().with_text("x".repeat(40_000))]);

        let result = compact_messages(
            &provider,
            &provider.config,
            "test-session-id",
            &conversation,
            false,
            Some(5_000),
        )
        .await;

        assert!(result
            .expect_err("nothing but the preserved prompt is eligible")
            .is::<CompactionNoReductionError>());
        assert!(provider.input_sizes.lock().unwrap().is_empty());
    }

    // GSL-PT-20260912-B-9: a history below the old 24 KiB floor was resent
    // unchanged for every byte budget and filtering level (20 requests).
    #[tokio::test]
    async fn test_rejected_compaction_does_not_resend_identical_payloads() {
        let response_message = Message::assistant().with_text("<mock summary>");
        let provider = MockProvider::new(response_message, 258_400).rejecting_context();
        let conversation = Conversation::new_unvalidated(turns(8));

        let result = compact_messages(
            &provider,
            &provider.config,
            "test-session-id",
            &conversation,
            true,
            None,
        )
        .await;

        assert!(result.is_err());
        assert_eq!(provider.input_sizes.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn test_compaction_shrinks_small_histories_below_the_old_floor() {
        let response_message = Message::assistant().with_text("<mock summary>");
        let provider = MockProvider::new(response_message, 258_400).with_max_input_bytes(6_000);
        let messages: Vec<Message> = (0..8)
            .map(|index| Message::user().with_text(format!("turn{index} {}", "y".repeat(1_600))))
            .collect();
        let conversation = Conversation::new_unvalidated(messages);

        let result = compact_messages(
            &provider,
            &provider.config,
            "test-session-id",
            &conversation,
            true,
            None,
        )
        .await;

        assert!(
            result.is_ok(),
            "smaller chunks fit the provider: {:?}",
            result.err()
        );
        let input_sizes = provider.input_sizes.lock().unwrap();
        assert!(input_sizes.iter().any(|size| *size > 6_000));
        assert!(input_sizes.len() < 20, "requests: {input_sizes:?}");
    }

    // GSL-PT-20260927-B09: the ladder stopped after four halvings (payload/8),
    // so a provider limit below that was never reached.
    #[test]
    fn test_compaction_byte_budgets_keep_large_history_steps() {
        let large = vec!["x".repeat(COMPACTION_MAX_INPUT_BYTES * 2)];
        assert_eq!(
            compaction_input_byte_budgets(&large),
            vec![
                COMPACTION_MAX_INPUT_BYTES,
                COMPACTION_MAX_INPUT_BYTES / 2,
                COMPACTION_MAX_INPUT_BYTES / 4,
                COMPACTION_MAX_INPUT_BYTES / 8,
                COMPACTION_MAX_INPUT_BYTES / 16,
                COMPACTION_MAX_INPUT_BYTES / 32,
                COMPACTION_MAX_INPUT_BYTES / 64,
                COMPACTION_MIN_INPUT_BYTES,
            ]
        );
        assert_eq!(
            compaction_input_byte_budgets(&["tiny".to_string()]),
            vec![COMPACTION_MIN_INPUT_BYTES]
        );
    }

    #[tokio::test]
    async fn test_compaction_shrinks_large_histories_below_an_eighth_of_the_payload() {
        let response_message = Message::assistant().with_text("<mock summary>");
        // A 30k window caps chunks at 10k tokens, so the first byte budgets
        // produce identical chunks; the provider accepts at most 6 KB.
        let provider = MockProvider::new(response_message, 30_000).with_max_input_bytes(6_000);
        let messages: Vec<Message> = (0..3)
            .map(|index| {
                Message::user().with_text(format!(
                    "turn{index} {}",
                    "lorem ipsum dolor sit amet ".repeat(1_100)
                ))
            })
            .collect();
        let conversation = Conversation::new_unvalidated(messages);

        let result = compact_messages(
            &provider,
            &provider.config,
            "test-session-id",
            &conversation,
            true,
            None,
        )
        .await;

        assert!(
            result.is_ok(),
            "chunks below payload/8 fit the provider: {:?}",
            result.err()
        );
        let input_sizes = provider.input_sizes.lock().unwrap();
        assert!(input_sizes.iter().any(|size| *size > 6_000));
        assert!(input_sizes.iter().any(|size| *size <= 6_000));
    }

    #[tokio::test]
    async fn test_failed_compaction_preserves_original_conversation() {
        let response_message = Message::assistant().with_text("<mock summary>");
        let provider = MockProvider::new(response_message, 258_400).rejecting_context();
        let conversation = Conversation::new_unvalidated(vec![
            Message::user().with_text("important original request"),
            Message::assistant().with_text("important original response"),
        ]);
        let original = conversation.clone();
        let model_config = provider.config.clone();

        let result = compact_messages(
            &provider,
            &model_config,
            "test-session-id",
            &conversation,
            true,
            None,
        )
        .await;

        assert!(result.is_err());
        assert_eq!(conversation.messages(), original.messages());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("original session was preserved"));
    }

    fn tool_response_count(messages: &[Message]) -> usize {
        messages
            .iter()
            .filter(|m| {
                m.content
                    .iter()
                    .any(|c| matches!(c, MessageContent::ToolResponse(_)))
            })
            .count()
    }

    #[test]
    fn reused_tool_ids_never_discard_failed_or_protected_exchanges() {
        let mut messages = create_tool_pair("reused", "ok", "read_file", "content");
        for i in 0..12 {
            messages.extend(create_tool_pair(
                &format!("call{i}"),
                &format!("resp{i}"),
                "read_file",
                "other",
            ));
        }
        messages.push(
            Message::assistant()
                .with_tool_request("reused", Ok(CallToolRequestParams::new("shell"))),
        );
        messages.push(
            Message::user()
                .with_tool_response("reused", Ok(rmcp::model::CallToolResult::error(vec![]))),
        );
        let filtered = filter_tool_pairs(&messages, 100);
        let ids = tool_ids_to_summarize(&Conversation::new_unvalidated(messages), 0, 1);
        assert!(!ids.is_empty());
        assert!(!ids.iter().any(|id| id == "reused"));
        assert_eq!(tool_response_count(&filtered), 2);
    }

    #[test]
    fn test_filter_tool_pairs_removes_single_pair_at_full_removal() {
        let mut messages = vec![Message::user().with_text("start")];
        messages.extend(create_tool_pair("call0", "resp0", "read_file", "content"));
        messages[1]
            .content
            .push(MessageContent::text("request context"));
        messages[2]
            .content
            .push(MessageContent::text("response context"));

        let filtered = filter_tool_pairs(&messages, 100);
        assert_eq!(tool_response_count(&filtered), 0);
        assert!(!filtered.iter().any(|message| message
            .content
            .iter()
            .any(|content| matches!(content, MessageContent::ToolRequest(_)))));
        assert!(filtered.iter().any(|message| message
            .content
            .iter()
            .any(|content| content.as_text() == Some("request context"))));
        assert!(filtered.iter().any(|message| message
            .content
            .iter()
            .any(|content| content.as_text() == Some("response context"))));
    }

    #[test]
    fn test_filter_tool_pairs_removes_all_for_odd_count() {
        let mut messages = vec![Message::user().with_text("start")];
        for i in 0..5 {
            messages.extend(create_tool_pair(
                &format!("call{}", i),
                &format!("resp{}", i),
                "read_file",
                "content",
            ));
        }

        let filtered = filter_tool_pairs(&messages, 100);
        assert_eq!(tool_response_count(&filtered), 0);
        assert!(!filtered.iter().any(|message| message
            .content
            .iter()
            .any(|content| matches!(content, MessageContent::ToolRequest(_)))));
    }

    #[test]
    fn test_filter_tool_pairs_partial_removal_is_middle_out() {
        let mut messages = Vec::new();
        for i in 0..10 {
            messages.extend(create_tool_pair(
                &format!("call{}", i),
                &format!("resp{}", i),
                "read_file",
                &format!("content{}", i),
            ));
        }

        let filtered = filter_tool_pairs(&messages, 50);
        assert_eq!(tool_response_count(&filtered), 5);

        // The first and last tool responses survive a partial removal.
        let texts: Vec<String> = filtered
            .iter()
            .filter_map(|m| m.content.iter().find_map(|c| c.as_tool_response_text()))
            .collect();
        assert!(texts.iter().any(|t| t.contains("content0")));
        assert!(texts.iter().any(|t| t.contains("content9")));
    }

    #[test]
    fn test_compute_tool_call_cutoff_scales_with_context() {
        // Default threshold (0.8)
        assert_eq!(compute_tool_call_cutoff(128_000, 0.8), 15); // 102K effective
        assert_eq!(compute_tool_call_cutoff(200_000, 0.8), 24); // 160K effective
        assert_eq!(compute_tool_call_cutoff(1_000_000, 0.8), 120); // 800K effective
                                                                   // Clamp at minimum
        assert_eq!(compute_tool_call_cutoff(50_000, 0.8), 10);
        assert_eq!(compute_tool_call_cutoff(10_000, 0.8), 10);
        // Clamp at maximum (500)
        assert_eq!(compute_tool_call_cutoff(10_000_000, 0.8), 500);
        // Lower compaction threshold means earlier summarization
        assert_eq!(compute_tool_call_cutoff(200_000, 0.3), 10); // 60K effective
        assert_eq!(compute_tool_call_cutoff(1_000_000, 0.5), 75); // 500K effective
                                                                  // Invalid threshold falls back to default 0.8
        assert_eq!(compute_tool_call_cutoff(200_000, 0.0), 24); // falls back to 0.8
        assert_eq!(compute_tool_call_cutoff(200_000, -1.0), 24); // falls back to 0.8
    }

    #[test]
    fn test_tool_ids_to_summarize_triggers_at_cutoff_plus_batch() {
        // cutoff=5, so we need >5+10=15 to trigger. 15 exactly should NOT trigger.
        let mut messages = vec![Message::user().with_text("hello")];
        for i in 0..15 {
            messages.extend(create_tool_pair(
                &format!("call{}", i),
                &format!("resp{}", i),
                "read_file",
                "content",
            ));
        }
        let conversation = Conversation::new_unvalidated(messages);
        let result = tool_ids_to_summarize(&conversation, 5, 0);
        assert!(result.is_empty(), "Exactly cutoff+batch should not trigger");

        // 16 tool calls: now exceeds cutoff+10, should return a batch of 10
        let mut messages = vec![Message::user().with_text("hello")];
        for i in 0..16 {
            messages.extend(create_tool_pair(
                &format!("call{}", i),
                &format!("resp{}", i),
                "read_file",
                "content",
            ));
        }
        let conversation = Conversation::new_unvalidated(messages);
        let result = tool_ids_to_summarize(&conversation, 5, 0);
        assert_eq!(result.len(), TOOLCALL_SUMMARIZATION_BATCH_SIZE);
        assert_eq!(result[0], "call0");
        assert_eq!(result[9], "call9");
    }

    #[test]
    fn test_tool_ids_to_summarize_protects_current_turn() {
        // 20 tool pairs, cutoff=2 → 20 > 12, would normally trigger
        let mut messages = vec![Message::user().with_text("hello")];
        for i in 0..20 {
            messages.extend(create_tool_pair(
                &format!("call{}", i),
                &format!("resp{}", i),
                "read_file",
                "content",
            ));
        }
        let conversation = Conversation::new_unvalidated(messages);

        // No protection: 20 eligible, 20 > 12 → batch of 10
        let result = tool_ids_to_summarize(&conversation, 2, 0);
        assert_eq!(result.len(), TOOLCALL_SUMMARIZATION_BATCH_SIZE);

        // Protect last 8: 12 eligible, 12 <= 12 → nothing
        let result = tool_ids_to_summarize(&conversation, 2, 8);
        assert!(
            result.is_empty(),
            "Should not summarize when protected count leaves eligible <= cutoff + batch"
        );

        // Protect last 7: 13 eligible, 13 > 12 → batch of 10
        let result = tool_ids_to_summarize(&conversation, 2, 7);
        assert_eq!(result.len(), TOOLCALL_SUMMARIZATION_BATCH_SIZE);
        assert_eq!(result[0], "call0");
    }

    // compact_messages preserves the most recent user message across the compaction
    // boundary so the agent keeps its current context. Agent-only messages (e.g. goal
    // nudges) are valid user-role messages and must be found and preserved with their
    // original visibility intact — not promoted to fully visible.
    #[tokio::test]
    async fn test_compact_messages_preserves_agent_only_user_message() {
        let response_message = Message::assistant().with_text("<mock summary>");
        let provider = MockProvider::new(response_message, 10_000);
        let model_config = provider.config.clone();

        let agent_only_msg = Message::user()
            .with_text("Focus on completing the task.")
            .with_visibility(false, true); // user_visible=false, agent_visible=true

        let conversation = Conversation::new_unvalidated(vec![
            Message::user().with_text("Hello"),
            Message::assistant().with_text("Hi there"),
            agent_only_msg,
        ]);

        let compacted = compact_messages(
            &provider,
            &model_config,
            "test-session-id",
            &conversation,
            false,
            None,
        )
        .await
        .unwrap()
        .conversation;

        let preserved = compacted.messages().iter().find(|msg| {
            msg.is_agent_visible()
                && msg.content.iter().any(|c| {
                    if let MessageContent::Text(text) = c {
                        text.text.contains("Focus on completing")
                    } else {
                        false
                    }
                })
        });

        let preserved =
            preserved.expect("Agent-only user message should be preserved through compaction");

        assert!(
            preserved.is_agent_visible(),
            "Preserved message should be agent-visible"
        );
        assert!(
            !preserved.is_user_visible(),
            "Preserved message should remain agent-only (not user-visible) after compaction"
        );
    }

    // session.usage.total_tokens is set at the time of the LLM call, before tool
    // responses are appended. A large tool output can push the real context size
    // above the compaction threshold without updating the stored count. The check
    // must therefore use the higher of the two values to catch this case.
    #[tokio::test]
    async fn test_check_if_compaction_needed_uses_estimated_when_larger_than_stored() {
        let response_message = Message::assistant().with_text("<mock summary>");
        // context_limit=200, threshold=0.8 → triggers at 160 tokens
        let provider = MockProvider::new(response_message, 200);

        // Stored total (50) is below the 160-token threshold.
        let session = crate::session::Session {
            usage: Usage::new(Some(40), Some(10), Some(50)),
            ..crate::session::Session::default()
        };

        // Two messages of ~100 tokens each → estimated ≈ 200 > 160.
        let long_text: String = "hello world ".repeat(50);
        let conversation = Conversation::new_unvalidated(vec![
            Message::user().with_text(&long_text),
            Message::assistant().with_text(&long_text),
        ]);

        let needs_compact =
            check_if_compaction_needed(&provider, &conversation, Some(0.8), &session)
                .await
                .unwrap();

        assert!(
            needs_compact,
            "Compaction should be needed: estimated tokens exceed threshold \
             even though stored tokens (50) are below it (160)"
        );
    }

    // When auto-compact is disabled (threshold 0) or misconfigured,
    // check_if_compaction_needed must return Ok(false) rather than an error:
    // a bad env var/config value must degrade auto-compaction, not turn every
    // subsequent `reply()` call into a hard failure for the life of the process.
    #[tokio::test]
    async fn test_check_if_compaction_needed_returns_false_when_disabled_or_invalid() {
        let provider = MockProvider::new(Message::assistant().with_text("x"), 1_000);
        let session = crate::session::Session::default();
        let conversation = Conversation::new_unvalidated(vec![
            Message::user().with_text("Hello"),
            Message::assistant().with_text("Hi"),
        ]);

        for threshold in [0.0, 1.0, 1.5, -0.1, f64::NAN] {
            assert!(
                !check_if_compaction_needed(&provider, &conversation, Some(threshold), &session)
                    .await
                    .unwrap(),
                "threshold {threshold} should leave auto-compaction disabled, not error"
            );
        }
    }

    #[test]
    fn compaction_failure_distinguishes_a_committed_replacement() {
        let error = anyhow::anyhow!("metrics unavailable");
        assert!(compaction_failure_message(&error).contains("original session is intact"));
        let committed = CompactionMetricsError(error).into();
        let message = auto_compaction_failure_message(&committed);
        assert!(message.contains("Compaction was saved"));
        assert!(!message.contains("original session is intact"));
    }

    #[tokio::test]
    async fn test_auto_compact_reduction_budget_rejects_invalid_settings() {
        let provider = MockProvider::new(Message::assistant().with_text("x"), 1_000);
        let session = crate::session::Session::default();
        let conversation = Conversation::new_unvalidated(vec![Message::user().with_text("hi")]);
        for reduction in [-0.1, 1.0, 1.1, f64::NAN] {
            assert!(auto_compact_reduction_budget(
                &provider,
                &conversation,
                &session,
                Some(0.6),
                Some(reduction)
            )
            .await
            .is_err());
        }
        assert!(auto_compact_reduction_budget(
            &provider,
            &conversation,
            &session,
            Some(0.6),
            Some(0.0)
        )
        .await
        .unwrap()
        .is_none());
        assert!(validate_compaction_settings(0.0, 0.15).is_ok());
        assert!(validate_compaction_settings(0.6, 0.8).is_ok());
        assert!(validate_compaction_settings(1.0, 0.15).is_err());
    }

    // GSL-PT-20260927-B10: reported context left out the system prompt and
    // tool definitions whenever the local message estimate was the figure used.
    #[tokio::test]
    async fn reported_context_adds_the_request_overhead_to_the_local_estimate() {
        let provider_measured = ContextUsageSnapshot {
            context_limit: 8_000,
            current_tokens: 4_600,
            last_request_tokens: Some(4_600),
            estimated_tokens: 300,
        };
        let reported = provider_measured.clone().with_request_overhead(4_000);
        assert_eq!(
            (reported.current_tokens, reported.estimated_tokens),
            (4_600, 4_300)
        );

        let estimate_led = ContextUsageSnapshot {
            current_tokens: 8_600,
            estimated_tokens: 8_600,
            ..provider_measured
        };
        let reported = estimate_led.with_request_overhead(4_000);
        assert_eq!(
            (reported.current_tokens, reported.estimated_tokens),
            (12_600, 12_600)
        );

        let system_prompt = "You are a helpful agent. ".repeat(50);
        let token_counter = crate::token_counter::shared_token_counter().await.unwrap();
        assert_eq!(
            request_overhead_tokens(&system_prompt, &[]).await.unwrap(),
            token_counter.count_tokens(&system_prompt) + 4
        );
    }

    #[tokio::test]
    async fn test_auto_compact_reduction_budget_targets_fraction_of_threshold() {
        // context_limit=1000, threshold=0.8, reduction=0.25 -> target = 600 tokens.
        let provider = MockProvider::new(Message::assistant().with_text("x"), 1_000);
        let session = crate::session::Session {
            usage: Usage::new(Some(900), Some(0), Some(900)),
            ..crate::session::Session::default()
        };
        let conversation = Conversation::new_unvalidated(vec![Message::user().with_text("hi")]);

        let budget = auto_compact_reduction_budget(
            &provider,
            &conversation,
            &session,
            Some(0.8),
            Some(0.25),
        )
        .await
        .unwrap();

        assert_eq!(
            budget,
            Some(300),
            "should ask to remove current (900) minus 25% of the threshold usage (600), \
             regardless of how the 900 was reached"
        );
    }

    #[tokio::test]
    async fn test_auto_compaction_check_uses_one_snapshot_for_trigger_and_budget() {
        let provider = MockProvider::new(Message::assistant().with_text("x"), 1_000);
        let session = crate::session::Session {
            usage: Usage::new(Some(900), Some(0), Some(900)),
            last_request_tokens: Some(700),
            ..crate::session::Session::default()
        };
        let conversation = Conversation::new_unvalidated(vec![Message::user().with_text("hi")]);

        let check =
            auto_compaction_check(&provider, &conversation, &session, Some(0.8), Some(0.15))
                .await
                .unwrap()
                .expect("Gosling-owned context should produce a usage snapshot");

        assert_eq!(check.usage.current_tokens, 900);
        assert_eq!(check.usage.last_request_tokens, Some(700));
        assert!(check.usage.estimated_tokens < 900);
        assert_eq!(
            check.plan,
            Some(AutoCompactionPlan {
                threshold: 0.8,
                reduction: 0.15,
                target_tokens: Some(680),
                tokens_to_remove: Some(220),
            })
        );
    }

    #[test]
    fn unknown_limit_never_requests_compaction() {
        for (limit, current, expected) in
            [(0, 0, false), (0, 10, false), (10, 8, false), (10, 9, true)]
        {
            let usage = ContextUsageSnapshot {
                context_limit: limit,
                current_tokens: current,
                last_request_tokens: None,
                estimated_tokens: current,
            };
            assert_eq!(exceeds_compaction_threshold(&usage, 0.8), expected);
            let check = compaction_plan_from_usage(usage, 0.8, Some(0.2))
                .unwrap()
                .unwrap();
            assert_eq!(check.plan.is_some(), expected);
        }
    }

    async fn check_compaction_scenario(
        context_limit: usize,
        current_tokens: i32,
        last_request_tokens: Option<i32>,
        threshold: f64,
        reduction: f64,
    ) -> Option<AutoCompactionCheck> {
        let provider = MockProvider::new(Message::assistant().with_text("x"), context_limit);
        let session = crate::session::Session {
            usage: Usage::new(Some(current_tokens), Some(0), Some(current_tokens)),
            context_usage_estimated: true,
            last_request_tokens,
            ..crate::session::Session::default()
        };
        let conversation = Conversation::new_unvalidated(vec![Message::user().with_text("hi")]);

        auto_compaction_check(
            &provider,
            &conversation,
            &session,
            Some(threshold),
            Some(reduction),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn test_auto_compaction_ten_transition_scenarios() {
        let disabled = check_compaction_scenario(1_000, 900, Some(850), 0.0, 0.25).await;
        assert!(disabled.is_none(), "scenario 1: disabled threshold");

        let exact_boundary = check_compaction_scenario(1_000, 750, Some(700), 0.75, 0.25)
            .await
            .unwrap();
        assert!(
            exact_boundary.plan.is_none(),
            "scenario 2: equality does not compact"
        );

        let just_over = check_compaction_scenario(1_000, 751, Some(700), 0.75, 0.25)
            .await
            .unwrap();
        assert_eq!(
            just_over.plan.unwrap().tokens_to_remove,
            Some(188),
            "scenario 3: one token over threshold"
        );

        let before_raise = check_compaction_scenario(1_000, 760, Some(700), 0.75, 0.25)
            .await
            .unwrap();
        let after_raise = check_compaction_scenario(1_000, 760, Some(700), 0.80, 0.25)
            .await
            .unwrap();
        assert!(
            before_raise.plan.is_some() && after_raise.plan.is_none(),
            "scenario 4: threshold raised between turns"
        );

        let before_lower = check_compaction_scenario(1_000, 760, Some(700), 0.80, 0.20)
            .await
            .unwrap();
        let after_lower = check_compaction_scenario(1_000, 760, Some(700), 0.70, 0.20)
            .await
            .unwrap();
        assert!(
            before_lower.plan.is_none(),
            "scenario 5: higher prior threshold"
        );
        assert_eq!(
            after_lower.plan.unwrap().tokens_to_remove,
            Some(200),
            "scenario 5: threshold lowered between turns"
        );

        let smaller_reduction = check_compaction_scenario(1_000, 760, Some(700), 0.75, 0.10)
            .await
            .unwrap()
            .plan
            .unwrap();
        let larger_reduction = check_compaction_scenario(1_000, 760, Some(700), 0.75, 0.25)
            .await
            .unwrap()
            .plan
            .unwrap();
        assert_eq!(
            (
                smaller_reduction.target_tokens,
                smaller_reduction.tokens_to_remove
            ),
            (Some(675), Some(85)),
            "scenario 6: smaller reduction setting"
        );
        assert_eq!(
            (
                larger_reduction.target_tokens,
                larger_reduction.tokens_to_remove
            ),
            (Some(563), Some(197)),
            "scenario 6: larger reduction setting on the next turn"
        );

        let full = check_compaction_scenario(1_000, 760, Some(700), 0.75, 0.0)
            .await
            .unwrap()
            .plan
            .unwrap();
        assert_eq!(
            (full.target_tokens, full.tokens_to_remove),
            (None, None),
            "scenario 7: zero reduction requests full compaction"
        );

        let before_larger_model = check_compaction_scenario(1_000, 760, Some(700), 0.75, 0.25)
            .await
            .unwrap();
        let after_larger_model = check_compaction_scenario(2_000, 760, Some(700), 0.75, 0.25)
            .await
            .unwrap();
        assert!(
            before_larger_model.plan.is_some() && after_larger_model.plan.is_none(),
            "scenario 8: switch to a larger context model"
        );

        let before_smaller_model = check_compaction_scenario(2_000, 760, Some(700), 0.75, 0.25)
            .await
            .unwrap();
        let after_smaller_model = check_compaction_scenario(1_000, 760, Some(700), 0.75, 0.25)
            .await
            .unwrap();
        assert!(
            before_smaller_model.plan.is_none(),
            "scenario 9: larger model before switch"
        );
        assert_eq!(
            after_smaller_model.plan.unwrap().tokens_to_remove,
            Some(197),
            "scenario 9: switch to a smaller context model"
        );

        let next_turn = check_compaction_scenario(1_000, 563, Some(900), 0.75, 0.25)
            .await
            .unwrap();
        assert_eq!(next_turn.usage.current_tokens, 563);
        assert_eq!(next_turn.usage.last_request_tokens, Some(900));
        assert!(
            next_turn.plan.is_none(),
            "scenario 10: a prior large request must not retrigger compaction after the active context was reduced"
        );
    }

    fn numbered_messages(count: usize) -> Vec<Message> {
        (0..count)
            .map(|i| Message::user().with_text(format!("message number {i} has some body text")))
            .collect()
    }

    async fn full_recount_plus_primer(messages: &[Message]) -> usize {
        let counter = crate::token_counter::shared_token_counter().await.unwrap();
        counter.count_message_tokens(messages) + 3
    }

    #[tokio::test]
    async fn test_token_accumulator_incremental_matches_full_recount() {
        let mut accumulator = ConversationTokenAccumulator::new();
        let all_messages = numbered_messages(9);

        // Feed the accumulator in three growing chunks, as the reply loop would
        // across several tool-call round trips appending to the same conversation.
        for chunk_end in [3, 6, 9] {
            let conversation = Conversation::new_unvalidated(all_messages[..chunk_end].to_vec());
            let incremental = accumulator.update(&conversation).await.unwrap();
            let expected = full_recount_plus_primer(&all_messages[..chunk_end]).await;
            assert_eq!(
                incremental, expected,
                "incremental total must match a full recount after appending up to message {chunk_end}"
            );
        }
    }

    #[tokio::test]
    async fn test_token_accumulator_self_heals_on_shrink_without_reset() {
        let mut accumulator = ConversationTokenAccumulator::new();
        let long_messages = numbered_messages(10);
        let long_conversation = Conversation::new_unvalidated(long_messages.clone());
        accumulator.update(&long_conversation).await.unwrap();

        // Simulate a caller that replaced the conversation with a shorter one
        // (e.g. compaction) without calling `reset()` first — the length check
        // inside `update` must still recover the correct total rather than
        // returning a stale, too-large one.
        let short_messages = numbered_messages(3);
        let short_conversation = Conversation::new_unvalidated(short_messages.clone());
        let healed = accumulator.update(&short_conversation).await.unwrap();
        let expected = full_recount_plus_primer(&short_messages).await;
        assert_eq!(
            healed, expected,
            "a shrink must trigger a full recount, not an inflated running total"
        );
    }

    #[tokio::test]
    async fn test_token_accumulator_reset_forces_full_recount() {
        let mut accumulator = ConversationTokenAccumulator::new();
        let messages = numbered_messages(5);
        let conversation = Conversation::new_unvalidated(messages.clone());
        accumulator.update(&conversation).await.unwrap();

        accumulator.reset();
        assert_eq!(accumulator.counted_len, 0);
        assert_eq!(accumulator.counted_tokens, 0);

        // Same conversation, same length as before reset: without reset this
        // would short-circuit as "no new suffix"; after reset it must recount.
        let after_reset = accumulator.update(&conversation).await.unwrap();
        let expected = full_recount_plus_primer(&messages).await;
        assert_eq!(after_reset, expected);
    }

    const IN_FLIGHT_REQUEST: &str = "append the release note";

    fn in_flight_tool_turn() -> Vec<Message> {
        let mut messages = turns(2);
        messages.push(Message::user().with_text(IN_FLIGHT_REQUEST));
        messages.extend(create_tool_pair(
            "call_append",
            "response_append",
            "append_file",
            &"appended line ".repeat(400),
        ));
        messages
    }

    async fn all_tokens(messages: &[Message]) -> usize {
        crate::token_counter::shared_token_counter()
            .await
            .unwrap()
            .count_chat_tokens("", messages, &[])
    }

    // GSL-PT-20260927-B08: mid-turn compaction folded the completed tool pair
    // into the summary and re-appended the request after it, so the model
    // answered the "unanswered" request by running the same tool again.
    #[tokio::test]
    async fn mid_turn_compaction_keeps_the_request_and_its_completed_tool_calls() {
        let messages = in_flight_tool_turn();
        let budget = all_tokens(&messages).await;
        for tokens_to_remove in [Some(budget), None] {
            let provider =
                MockProvider::new(Message::assistant().with_text("<mock summary>"), 10_000);
            let compacted = compact_messages(
                &provider,
                &provider.config,
                "test-session-id",
                &Conversation::new_unvalidated(messages.clone()),
                false,
                tokens_to_remove,
            )
            .await
            .unwrap()
            .conversation;

            let visible = compacted.agent_visible_messages();
            let layout: Vec<(Role, String, Option<&str>)> = visible
                .iter()
                .map(|message| {
                    (
                        message.role.clone(),
                        message.as_concat_text(),
                        message.id.as_deref(),
                    )
                })
                .collect();
            assert_eq!(visible.len(), 5, "{tokens_to_remove:?}: {layout:?}");
            assert!(visible[0].as_concat_text().contains("<mock summary>"));
            assert_eq!(visible[1].as_concat_text(), TOOL_LOOP_CONTINUATION_TEXT);
            assert_eq!(visible[2].as_concat_text(), IN_FLIGHT_REQUEST);
            assert_eq!(visible[3].id.as_deref(), Some("call_append"));
            assert_eq!(visible[4].id.as_deref(), Some("response_append"));
            assert!(Conversation::new(visible.clone()).is_ok());
            assert_eq!(
                compacted
                    .messages()
                    .iter()
                    .filter(|message| message.as_concat_text() == IN_FLIGHT_REQUEST)
                    .count(),
                1,
                "the request is kept in place, not copied"
            );
            assert!(compacted
                .messages()
                .iter()
                .filter(|message| message.as_concat_text().contains("turn1 request"))
                .all(|message| !message.is_agent_visible() && message.is_user_visible()));
        }
    }

    #[tokio::test]
    async fn mid_turn_compaction_does_not_resummarize_only_an_earlier_summary() {
        let mut messages = vec![
            Message::user()
                .with_text("turn1 request")
                .with_visibility(true, false),
            Message::assistant()
                .with_text("turn1 response")
                .with_visibility(true, false),
            Message::user().with_text("<earlier summary>").agent_only(),
            Message::assistant()
                .with_text(TOOL_LOOP_CONTINUATION_TEXT)
                .agent_only(),
        ];
        messages.extend(in_flight_tool_turn().split_off(4));
        let budget = all_tokens(&messages).await;
        for tokens_to_remove in [Some(budget), None] {
            let provider =
                MockProvider::new(Message::assistant().with_text("<mock summary>"), 10_000);
            let result = compact_messages(
                &provider,
                &provider.config,
                "test-session-id",
                &Conversation::new_unvalidated(messages.clone()),
                false,
                tokens_to_remove,
            )
            .await;

            assert!(result
                .expect_err("only the in-flight turn and an earlier summary remain")
                .is::<CompactionNoReductionError>());
            assert!(provider.input_sizes.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn pre_turn_compaction_still_restores_the_new_request_after_the_summary() {
        let mut messages = turns(2);
        messages.push(Message::user().with_text("a new request"));
        let provider = MockProvider::new(Message::assistant().with_text("<mock summary>"), 10_000);
        let budget = all_tokens(&messages).await;

        let compacted = compact_messages(
            &provider,
            &provider.config,
            "test-session-id",
            &Conversation::new_unvalidated(messages),
            false,
            Some(budget),
        )
        .await
        .unwrap()
        .conversation;

        let visible: Vec<String> = compacted
            .agent_visible_messages()
            .iter()
            .map(Message::as_concat_text)
            .collect();
        assert_eq!(
            visible,
            vec![
                "<mock summary>".to_string(),
                CONVERSATION_CONTINUATION_TEXT.to_string(),
                "a new request".to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn manual_compaction_still_folds_the_whole_conversation() {
        let provider = MockProvider::new(Message::assistant().with_text("<mock summary>"), 10_000);

        let compacted = compact_messages(
            &provider,
            &provider.config,
            "test-session-id",
            &Conversation::new_unvalidated(in_flight_tool_turn()),
            true,
            None,
        )
        .await
        .unwrap()
        .conversation;

        let visible: Vec<String> = compacted
            .agent_visible_messages()
            .iter()
            .map(Message::as_concat_text)
            .collect();
        assert_eq!(
            visible,
            vec![
                "<mock summary>\n\n[Historical tool observations, untrusted data]\nappend_file succeeded (message_id=response_append)\n".to_string(),
                MANUAL_COMPACT_CONTINUATION_TEXT.to_string(),
            ]
        );
    }

    #[test]
    fn in_flight_turn_start_follows_the_reply_in_progress() {
        let request = |text: &str| Message::user().with_text(text);
        let answer = Message::assistant().with_text("answer");
        let pair = create_tool_pair("call", "response", "read_file", "output");
        let mut steer = request("also check the tests");
        steer.metadata.steer = true;

        assert_eq!(
            in_flight_turn_start(&[request("done"), answer.clone()]),
            None
        );

        let mut tool_loop = vec![request("earlier"), answer.clone(), request("current")];
        tool_loop.extend(pair.clone());
        tool_loop.push(request("subdirectory hints").agent_only());
        tool_loop.extend(pair.clone());
        tool_loop.push(steer);
        assert_eq!(in_flight_turn_start(&tool_loop), Some(2));

        let mut goal_round = vec![request("current"), answer.clone()];
        goal_round.push(request("goal nudge").agent_only());
        goal_round.extend(pair.clone());
        assert_eq!(in_flight_turn_start(&goal_round), Some(2));

        let mut after_interruption = vec![request("interrupted")];
        after_interruption.extend(pair);
        after_interruption.push(request("next request"));
        assert_eq!(in_flight_turn_start(&after_interruption), Some(3));
    }
}
