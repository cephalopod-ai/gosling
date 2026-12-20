use anyhow::Result;
use rmcp::model::ElicitationAction;
use serde_json::Value;

use crate::action_required_manager::{ActionRequiredManager, ElicitationOutcome};
use crate::conversation::message::{Message, MessageContent};
use crate::session::SessionManager;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "name")]
pub enum ElicitationRequester {
    Extension(String),
    Provider(String),
}

/// Only a matching, live request can vouch for the destination of an answer.
/// Messages, stored history and peer-supplied metadata carry no such authority.
pub async fn elicitation_requester(
    session_id: &str,
    request_id: &str,
) -> Option<ElicitationRequester> {
    let requester = ActionRequiredManager::global()
        .requester(session_id, request_id)
        .await?;
    let name = match &requester {
        ElicitationRequester::Extension(name) | ElicitationRequester::Provider(name) => name,
    };
    if name.trim().is_empty()
        || name.len() > 256
        || name.chars().any(char::is_control)
        || crate::utils::contains_unicode_tags(name)
    {
        return None;
    }
    Some(requester)
}

fn elicitation_response_user_data(response: &ElicitationOutcome) -> Value {
    match response {
        ElicitationOutcome::Accept(user_data) => user_data.clone(),
        ElicitationOutcome::Decline | ElicitationOutcome::Cancel => serde_json::json!({}),
    }
}

fn elicitation_response_action(response: &ElicitationOutcome) -> ElicitationAction {
    match response {
        ElicitationOutcome::Accept(_) => ElicitationAction::Accept,
        ElicitationOutcome::Decline => ElicitationAction::Decline,
        ElicitationOutcome::Cancel => ElicitationAction::Cancel,
    }
}

fn generated_elicitation_response_message(
    elicitation_id: &str,
    response: &ElicitationOutcome,
) -> Message {
    Message::user()
        .with_generated_id()
        .with_content(MessageContent::action_required_elicitation_response(
            elicitation_id.to_string(),
            elicitation_response_user_data(response),
            elicitation_response_action(response),
        ))
        .agent_only()
}

pub(crate) async fn complete_elicitation_with_message(
    session_manager: &SessionManager,
    session_id: &str,
    elicitation_id: &str,
    response: ElicitationOutcome,
    response_message: &Message,
) -> Result<()> {
    let claim = ActionRequiredManager::global()
        .claim_response(session_id, elicitation_id)
        .await?;

    session_manager
        .add_message(session_id, response_message)
        .await?;

    claim.submit(response)
}

pub(crate) async fn complete_elicitation_with_generated_message(
    session_manager: &SessionManager,
    session_id: &str,
    elicitation_id: &str,
    response: ElicitationOutcome,
) -> Result<()> {
    let response_message = generated_elicitation_response_message(elicitation_id, &response);
    complete_elicitation_with_message(
        session_manager,
        session_id,
        elicitation_id,
        response,
        &response_message,
    )
    .await
}
