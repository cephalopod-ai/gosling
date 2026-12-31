//! Turn-local presentation metadata. The transcript remains the source of answer text.
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Started,
    QuickRunning,
    QuickComplete,
    QuickFailed,
    DeepRunning,
    DeepStreaming,
    DeepComplete,
    DeepFailed,
    Reconciling,
    Completed,
    PartialFailure,
    Cancelled,
}

impl Status {
    pub fn terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::PartialFailure | Self::Cancelled
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Worker {
    Pending,
    Running,
    Streaming,
    Complete,
    Failed,
    Cancelled,
    Suppressed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    Coordinator,
    Quick,
    Deep,
    Reviewer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Segment {
    Progress,
    QuickAnswer,
    DetailedAnswer,
    Reconciliation,
    Notice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Consistent,
    Expanded,
    Qualified,
    Corrected,
    Contradicted,
    Unresolved,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Difference {
    pub category: Category,
    pub original: String,
    pub revised: String,
    pub difference: String,
    pub evidence: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Reconciliation {
    pub category: Category,
    pub differences: Vec<Difference>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProgressiveEvent {
    pub parent_turn_id: String,
    pub sequence: u64,
    pub role: AgentRole,
    pub segment: Segment,
    pub status: Status,
    pub quick: Worker,
    pub deep: Worker,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub effort_unsupported: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub section_start: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconciliation: Option<Reconciliation>,
}

impl ProgressiveEvent {
    pub fn heading(&self) -> Option<&'static str> {
        match self.segment {
            Segment::QuickAnswer => Some("Quick answer — Preliminary"),
            Segment::DetailedAnswer if self.section_start => Some("Detailed answer"),
            Segment::Reconciliation => Some("Reconciliation"),
            _ => None,
        }
    }

    pub fn cancelled(&self) -> Self {
        let stop = |state| match state {
            Worker::Pending | Worker::Running | Worker::Streaming => Worker::Cancelled,
            other => other,
        };
        Self {
            sequence: self.sequence.saturating_add(1),
            role: AgentRole::Coordinator,
            segment: Segment::Notice,
            status: Status::Cancelled,
            quick: stop(self.quick),
            deep: stop(self.deep),
            error: None,
            reconciliation: None,
            ..self.clone()
        }
    }
}
