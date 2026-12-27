pub mod artifacts;
mod chat_history_search;
mod diagnostics;
pub mod export_bundle;
pub mod extension_data;
pub mod handoff;
pub mod import_formats;
mod last_message_snippet;
mod legacy;
pub mod library;
#[cfg(feature = "nostr")]
pub mod nostr_share;
pub mod output_revisions;
pub mod plans;
mod redaction;
pub mod research;
pub mod session_manager;
mod session_naming;

/// Returns whether an input is a Gosling Nostr session-share deeplink.
pub fn is_session_share_deeplink(input: &str) -> bool {
    input.trim_start().starts_with("gosling://sessions/nostr")
}

pub use artifacts::{
    DiscoveredArtifact, SessionArtifact, SessionArtifactProvenance, SessionArtifactRelation,
};
pub use diagnostics::{
    config_path, generate_diagnostics, get_system_info, latest_llm_log_path,
    latest_server_log_path, read_capped, read_tail, DiagnosticsConfig, DiagnosticsError,
    DiagnosticsExtensions, DiagnosticsLevel, DiagnosticsLogs, DiagnosticsPrompt, DiagnosticsReport,
    DiagnosticsTextFile, SystemInfo,
};
pub use extension_data::{
    removed_from_config_message, AcpPromptRunState, DeepResearchState, EnabledExtensionsState,
    ExtensionData, ExtensionState, ResumedExtensions, ShellSkillSelectionState, SystemPromptExtra,
    SystemPromptExtrasState, TodoState,
};
pub use library::{
    NewSessionLibraryContent, SessionLibraryItem, SessionLibraryItemKind, SessionLibraryScope,
};
pub use plans::{
    approved_plan_implementation_reference, InteractionPolicy, NewPlanFeedback, NewPlanRevision,
    OpenPlanDisposition, PlanError, PlanExpectation, PlanResult, PlanRevisionIdentity, PlanService,
    PlanSnapshot, PlanStatus, PlanUpdate, SessionPlan, SessionPlanEvent, SessionPlanFeedback,
    SessionPlanRevision,
};
pub(crate) use redaction::installation_secret_redactor_blocking;
pub use redaction::{
    installation_secret_redactor, redact_exported_session_json, redact_session_export,
    try_installation_secret_redactor,
};
pub use session_manager::{
    CompactionHistoryError, CompactionHistoryPolicyV1, CompactionRevision, CompactionRevisionDraft,
    Session, SessionArtifactPage, SessionImportOutcome, SessionInsights, SessionManager,
    SessionNameUpdate, SessionNotFound, SessionSummary, SessionSummaryFact, SessionSummaryStatus,
    SessionType, SessionUpdateBuilder, DEFAULT_SESSION_TAIL_LIMIT, MAX_SESSION_MESSAGE_PAGE_LIMIT,
};
pub(crate) use session_manager::{LocalTurnClaim, SkillScopeGate, ToolOperationStart};
pub use session_naming::branch_session_name;

#[cfg(test)]
mod tests {
    use super::is_session_share_deeplink;

    #[test]
    fn detects_session_share_deeplinks_without_transport_features() {
        assert!(is_session_share_deeplink(
            "gosling://sessions/nostr?nevent=abc&key=def"
        ));
        assert!(!is_session_share_deeplink(
            "goose://sessions/nostr?nevent=abc&key=def"
        ));
    }
}

pub mod client_tool_policy;
