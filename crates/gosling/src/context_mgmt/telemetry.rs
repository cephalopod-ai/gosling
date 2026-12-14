use std::time::Instant;

use gosling_providers::conversation::token_usage::Usage;
use serde::Serialize;
use serde_json::json;
use tracing::debug;

use super::packet::ContextPacket;
use super::policy::ContextManagerMode;
use super::summarizer::SummarizerMode;

pub(super) enum SummarizerTask {
    PacketDigest(SummarizerMode),
    SessionRollup(SummarizerMode),
    Direct,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum WorkerOutcome {
    Cancelled,
    SetupFailed,
    TimedOut,
    ProviderFailed,
    Malformed,
    Succeeded,
}

/// One logical worker invocation, including any transport retries. A dropped
/// future still counts once. No provider model, endpoint or content is retained.
pub(super) struct SummarizerAttempt {
    task: SummarizerTask,
    started: Instant,
    pub outcome: WorkerOutcome,
    pub usage: Usage,
}

impl SummarizerAttempt {
    pub fn start(task: SummarizerTask) -> Self {
        Self {
            task,
            started: Instant::now(),
            outcome: WorkerOutcome::Cancelled,
            usage: Usage::default(),
        }
    }

    fn payload(&self) -> serde_json::Value {
        let (kind, mode) = match self.task {
            SummarizerTask::PacketDigest(mode) => ("packet_digest", Some(mode.as_str())),
            SummarizerTask::SessionRollup(mode) => ("session_rollup", Some(mode.as_str())),
            SummarizerTask::Direct => ("direct", None),
        };
        let input = self.usage.input_tokens.filter(|n| *n >= 0);
        let output = self.usage.output_tokens.filter(|n| *n >= 0);
        let total = self.usage.total_tokens.filter(|n| *n >= 0);
        // Usage::new can substitute the only available component as the total.
        // Do not present that lower bound as the cost of a whole request.
        let total = match (input, output) {
            (Some(n), None) | (None, Some(n)) => total.filter(|t| *t > n),
            _ => total,
        };
        json!({
            "kind": kind,
            "mode": mode,
            "attempts": 1,
            "outcome": self.outcome,
            "elapsed_ms": self.started.elapsed().as_millis(),
            "usage": match (input, output, total) {
                (None, None, None) => "unknown",
                (Some(_), Some(_), _) => "reported",
                _ => "partial",
            },
            "input_tokens": input,
            "output_tokens": output,
            "total_tokens": total,
        })
    }
}

impl Drop for SummarizerAttempt {
    fn drop(&mut self) {
        debug!(
            target: "gosling::context_mgmt",
            auxiliary_summarizer = %self.payload(),
            "context manager auxiliary inference"
        );
    }
}

/// Renders a packet's metadata into the debug JSON shape documented for the
/// Context Manager MVP, e.g.:
///
/// ```json
/// {
///   "context_manager_mode": "shadow",
///   "estimated_tokens_before": 104000,
///   "estimated_tokens_after": 62000,
///   "context_limit": 128000,
///   "reserved_response_tokens": 8000,
///   "strategy": "recent_plus_summary",
///   "slots": { "system": 3000, "...": 0 },
///   "summarized": ["older_conversation_summary"],
///   "dropped": ["duplicate_tool_output"]
/// }
/// ```
pub fn context_packet_debug_json(
    mode: ContextManagerMode,
    packet: &ContextPacket,
) -> serde_json::Value {
    let slots: serde_json::Map<String, serde_json::Value> = packet
        .metadata
        .slots
        .iter()
        .map(|s| {
            (
                s.slot.as_str().to_string(),
                serde_json::Value::from(s.estimated_tokens),
            )
        })
        .collect();

    let summarized: Vec<&'static str> = packet
        .metadata
        .summarized_blocks
        .iter()
        .map(|r| r.slot.as_str())
        .collect();
    let dropped: Vec<String> = packet
        .metadata
        .dropped_blocks
        .iter()
        .map(|d| d.reason.clone())
        .collect();

    json!({
        "context_manager_mode": mode.as_str(),
        "estimated_tokens_before": packet.metadata.estimated_tokens_before,
        "estimated_tokens_after": packet.metadata.estimated_tokens_after,
        "context_limit": packet.metadata.context_limit,
        "reserved_response_tokens": packet.metadata.reserved_response_tokens,
        "strategy": packet.metadata.strategy.as_str(),
        "slots": slots,
        "summarized": summarized,
        "pending_digests": packet.metadata.pending_summaries.len(),
        "digest_cache_hits": summarized.len().saturating_sub(packet.metadata.pending_summaries.len()),
        "dropped": dropped,
        "retrieved_memory_empty": packet.metadata.retrieved_memory_empty,
        "diagnostic_count": packet.metadata.diagnostic_count,
        "repeated_operations": packet.metadata.repeated_operations,
        "reduced_observations": packet.metadata.reduced_observations,
        "recovery_requests": packet.metadata.recovery_requests,
    })
}

/// Logs the packet's metadata as structured debug output. Called in both
/// `shadow` and `on` mode so the packet is always inspectable regardless of
/// whether it actually drives the provider call.
pub fn log_context_packet(mode: ContextManagerMode, packet: &ContextPacket) {
    let payload = context_packet_debug_json(mode, packet);
    debug!(
        target: "gosling::context_mgmt",
        context_packet = %payload,
        "context manager packet built"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_mgmt::packet::{ContextBuildRequest, ContextManager};
    use crate::conversation::message::Message;
    use crate::token_counter::create_token_counter;

    #[tokio::test]
    async fn debug_json_has_expected_shape() {
        let token_counter = create_token_counter().await.unwrap();
        let packet = ContextManager::build_with_counter(
            ContextBuildRequest {
                system_prompt: "system".to_string(),
                project_instructions: None,
                conversation_messages: vec![Message::user().with_text("hi")],
                context_limit: 128_000,
                reserved_response_tokens: 4_000,
                retrieved_memory: Vec::new(),
            },
            &token_counter,
        );

        let json = context_packet_debug_json(ContextManagerMode::Shadow, &packet);
        assert_eq!(json["context_manager_mode"], "shadow");
        assert!(json["slots"]["system"].as_u64().is_some());
        assert!(json["slots"]["retrieved_memory"].as_u64() == Some(0));
    }
}
