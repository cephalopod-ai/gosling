use anyhow::Result;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, Mutex, OwnedMutexGuard};
use tokio::time::timeout;
use tracing::warn;
use uuid::Uuid;

use crate::conversation::message::{Message, MessageContent};
use crate::elicitation::ElicitationRequester;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ElicitationOutcome {
    Accept(Value),
    Decline,
    Cancel,
}

struct PendingRequest {
    session_id: String,
    requester: Option<ElicitationRequester>,
    response_tx: Option<tokio::sync::oneshot::Sender<ElicitationOutcome>>,
}

pub(crate) struct PendingResponseClaim {
    request_id: String,
    pending: OwnedMutexGuard<PendingRequest>,
}

impl PendingResponseClaim {
    pub(crate) fn submit(mut self, response: ElicitationOutcome) -> Result<()> {
        let tx = self
            .pending
            .response_tx
            .take()
            .ok_or_else(|| anyhow::anyhow!("Request already completed: {}", self.request_id))?;
        drop(self.pending);

        if tx.send(response).is_err() {
            return Err(anyhow::anyhow!("Response channel closed"));
        }

        Ok(())
    }
}

type PendingRequests = std::sync::Mutex<HashMap<String, Arc<Mutex<PendingRequest>>>>;

pub(crate) struct PendingElicitation {
    requests: Arc<PendingRequests>,
    id: String,
    request: Arc<Mutex<PendingRequest>>,
    rx: tokio::sync::oneshot::Receiver<ElicitationOutcome>,
}

// A provider may be dropped just after it yields a question, before
// wait_for_pending is ever polled. The registration owns its cleanup.
impl Drop for PendingElicitation {
    fn drop(&mut self) {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}

impl PendingElicitation {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }
}

pub(crate) struct ActionRequiredManager {
    pending: Arc<PendingRequests>,
    action_required_senders: Mutex<HashMap<(String, String), mpsc::Sender<Message>>>,
}

impl ActionRequiredManager {
    fn new() -> Self {
        Self {
            pending: Arc::default(),
            action_required_senders: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn global() -> &'static Self {
        static INSTANCE: once_cell::sync::Lazy<ActionRequiredManager> =
            once_cell::sync::Lazy::new(ActionRequiredManager::new);
        &INSTANCE
    }

    /// Opens a pending elicitation whose action-required message the caller
    /// delivers itself (a provider that streams its own messages, for
    /// example). The user's answer still arrives through `claim_response`.
    pub(crate) fn open_pending(
        &self,
        session_id: String,
        requester: Option<ElicitationRequester>,
    ) -> PendingElicitation {
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let request = Arc::new(Mutex::new(PendingRequest {
            session_id,
            requester,
            response_tx: Some(tx),
        }));
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), Arc::clone(&request));
        PendingElicitation {
            id,
            request,
            rx,
            requests: Arc::clone(&self.pending),
        }
    }

    pub(crate) async fn requester(
        &self,
        session_id: &str,
        request_id: &str,
    ) -> Option<ElicitationRequester> {
        let request = self.pending_request(request_id).ok()?;
        let pending = request.lock().await;
        if pending.session_id != session_id || pending.response_tx.as_ref()?.is_closed() {
            return None;
        }
        pending.requester.clone()
    }

    pub(crate) async fn wait_for_pending(
        &self,
        mut pending: PendingElicitation,
        timeout_duration: Duration,
    ) -> Result<ElicitationOutcome> {
        self.wait_for_response(
            &pending.id,
            &pending.request,
            &mut pending.rx,
            timeout_duration,
        )
        .await
    }

    pub(crate) async fn request_and_wait(
        &self,
        session_id: String,
        tool_call_request_id: String,
        message: String,
        schema: Value,
        requester: Option<ElicitationRequester>,
        timeout_duration: Duration,
    ) -> Result<ElicitationOutcome> {
        let pending = self.open_pending(session_id.clone(), requester);

        let action_required_message = Message::assistant().with_content(
            MessageContent::action_required_elicitation(pending.id.clone(), message, schema),
        );

        let sender = self
            .action_required_senders
            .lock()
            .await
            .get(&(session_id, tool_call_request_id.clone()))
            .cloned();

        let Some(sender) = sender else {
            return Err(anyhow::anyhow!(
                "Tool call request not found for elicitation: {}",
                tool_call_request_id
            ));
        };

        if sender.send(action_required_message).await.is_err() {
            return Err(anyhow::anyhow!(
                "Tool call action-required stream closed: {}",
                tool_call_request_id
            ));
        }

        self.wait_for_pending(pending, timeout_duration).await
    }

    pub(crate) async fn claim_response(
        &self,
        session_id: &str,
        request_id: &str,
    ) -> Result<PendingResponseClaim> {
        let pending_arc = self.pending_request(request_id)?;
        let mut pending = pending_arc.lock_owned().await;

        if pending.session_id != session_id {
            return Err(anyhow::anyhow!(
                "Request {} belongs to session {}, not {}",
                request_id,
                pending.session_id,
                session_id
            ));
        }

        let tx = pending
            .response_tx
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Request already completed: {}", request_id))?;
        if tx.is_closed() {
            pending.response_tx.take();
            return Err(anyhow::anyhow!("Response channel closed"));
        }

        Ok(PendingResponseClaim {
            request_id: request_id.to_string(),
            pending,
        })
    }

    fn pending_request(&self, request_id: &str) -> Result<Arc<Mutex<PendingRequest>>> {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending
            .get(request_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Request not found: {}", request_id))
    }

    async fn wait_for_response(
        &self,
        request_id: &str,
        pending_request: &Mutex<PendingRequest>,
        rx: &mut tokio::sync::oneshot::Receiver<ElicitationOutcome>,
        timeout_duration: Duration,
    ) -> Result<ElicitationOutcome> {
        match timeout(timeout_duration, &mut *rx).await {
            Ok(response) => Self::finish_waiting(request_id, response),
            Err(_) => {
                let mut pending = pending_request.lock().await;
                if pending.response_tx.is_some() {
                    pending.response_tx.take();
                    warn!("Timeout waiting for response: {}", request_id);
                    return Err(anyhow::anyhow!("Timeout waiting for user response"));
                }
                drop(pending);

                Self::finish_waiting(request_id, rx.await)
            }
        }
    }

    fn finish_waiting(
        request_id: &str,
        response: Result<ElicitationOutcome, tokio::sync::oneshot::error::RecvError>,
    ) -> Result<ElicitationOutcome> {
        match response {
            Ok(user_data) => Ok(user_data),
            Err(_) => {
                warn!("Response channel closed for request: {}", request_id);
                Err(anyhow::anyhow!("Response channel closed"))
            }
        }
    }

    pub(crate) async fn register_action_required_stream(
        &self,
        session_id: String,
        tool_call_request_id: String,
    ) -> mpsc::Receiver<Message> {
        let (tx, rx) = mpsc::channel(8);
        self.action_required_senders
            .lock()
            .await
            .insert((session_id, tool_call_request_id), tx);
        rx
    }

    pub(crate) async fn has_action_required_stream(
        &self,
        session_id: &str,
        tool_call_request_id: &str,
    ) -> bool {
        self.action_required_senders
            .lock()
            .await
            .contains_key(&(session_id.to_string(), tool_call_request_id.to_string()))
    }

    pub(crate) async fn unregister_action_required_stream(
        &self,
        session_id: &str,
        tool_call_request_id: &str,
    ) {
        self.action_required_senders
            .lock()
            .await
            .remove(&(session_id.to_string(), tool_call_request_id.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::message::ActionRequiredData;
    use serde_json::json;

    fn elicitation_id(message: &Message) -> String {
        match &message.content[0] {
            MessageContent::ActionRequired(action_required) => match &action_required.data {
                ActionRequiredData::Elicitation { id, .. } => id.clone(),
                _ => panic!("expected elicitation action-required message"),
            },
            _ => panic!("expected action-required message"),
        }
    }

    async fn recv_elicitation_message(rx: &mut mpsc::Receiver<Message>) -> Message {
        tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("timed out waiting for elicitation message")
            .expect("action-required stream closed")
    }

    #[tokio::test]
    async fn abandoned_questions_release_their_registration_before_and_during_wait() {
        let manager = ActionRequiredManager::new();
        let pending = manager.open_pending("child".into(), None);
        let id = pending.id().to_owned();
        drop(pending);
        assert!(manager.pending_request(&id).is_err());

        let pending = manager.open_pending("child".into(), None);
        let id = pending.id().to_owned();
        let mut wait = Box::pin(manager.wait_for_pending(pending, Duration::from_secs(30)));
        assert!(futures::poll!(&mut wait).is_pending());
        assert!(manager.pending_request(&id).is_ok());
        drop(wait);
        assert!(manager.pending_request(&id).is_err());
    }

    #[tokio::test]
    async fn wrong_session_does_not_consume_pending_response() {
        let manager = Arc::new(ActionRequiredManager::new());
        let mut action_required_rx = manager
            .register_action_required_stream("session-a".to_string(), "tool-call-a".to_string())
            .await;
        let waiter = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .request_and_wait(
                        "session-a".to_string(),
                        "tool-call-a".to_string(),
                        "Need input".to_string(),
                        json!({ "type": "object" }),
                        None,
                        Duration::from_secs(5),
                    )
                    .await
            })
        };

        let message = recv_elicitation_message(&mut action_required_rx).await;
        let request_id = elicitation_id(&message);

        let err = match manager.claim_response("session-b", &request_id).await {
            Ok(_) => panic!("wrong session should not claim pending response"),
            Err(error) => error,
        };
        assert!(err.to_string().contains("belongs to session session-a"));

        manager
            .claim_response("session-a", &request_id)
            .await
            .unwrap()
            .submit(ElicitationOutcome::Accept(json!({ "answer": "right" })))
            .unwrap();

        let response = waiter.await.unwrap().unwrap();
        assert_eq!(
            response,
            ElicitationOutcome::Accept(json!({ "answer": "right" }))
        );
    }

    #[tokio::test]
    async fn streams_only_requested_tool_call() {
        let manager = Arc::new(ActionRequiredManager::new());
        let mut stream_a = manager
            .register_action_required_stream("session-a".to_string(), "tool-call-a".to_string())
            .await;
        let mut stream_b = manager
            .register_action_required_stream("session-b".to_string(), "tool-call-b".to_string())
            .await;
        let waiter_a = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .request_and_wait(
                        "session-a".to_string(),
                        "tool-call-a".to_string(),
                        "Need input A".to_string(),
                        json!({ "type": "object" }),
                        None,
                        Duration::from_secs(5),
                    )
                    .await
            })
        };
        let waiter_b = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .request_and_wait(
                        "session-b".to_string(),
                        "tool-call-b".to_string(),
                        "Need input B".to_string(),
                        json!({ "type": "object" }),
                        None,
                        Duration::from_secs(5),
                    )
                    .await
            })
        };

        let message_a = recv_elicitation_message(&mut stream_a).await;
        let request_id_a = elicitation_id(&message_a);
        assert!(stream_a.try_recv().is_err());

        let message_b = recv_elicitation_message(&mut stream_b).await;
        let request_id_b = elicitation_id(&message_b);

        manager
            .claim_response("session-a", &request_id_a)
            .await
            .unwrap()
            .submit(ElicitationOutcome::Accept(json!({ "answer": "a" })))
            .unwrap();
        manager
            .claim_response("session-b", &request_id_b)
            .await
            .unwrap()
            .submit(ElicitationOutcome::Accept(json!({ "answer": "b" })))
            .unwrap();

        assert_eq!(
            waiter_a.await.unwrap().unwrap(),
            ElicitationOutcome::Accept(json!({ "answer": "a" }))
        );
        assert_eq!(
            waiter_b.await.unwrap().unwrap(),
            ElicitationOutcome::Accept(json!({ "answer": "b" }))
        );
    }

    #[tokio::test]
    async fn streams_are_namespaced_by_session() {
        let manager = Arc::new(ActionRequiredManager::new());
        let mut stream_a = manager
            .register_action_required_stream("session-a".to_string(), "tool-call-a".to_string())
            .await;
        let mut stream_b = manager
            .register_action_required_stream("session-b".to_string(), "tool-call-a".to_string())
            .await;
        let waiter_a = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .request_and_wait(
                        "session-a".to_string(),
                        "tool-call-a".to_string(),
                        "Need input A".to_string(),
                        json!({ "type": "object" }),
                        None,
                        Duration::from_secs(5),
                    )
                    .await
            })
        };
        let waiter_b = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .request_and_wait(
                        "session-b".to_string(),
                        "tool-call-a".to_string(),
                        "Need input B".to_string(),
                        json!({ "type": "object" }),
                        None,
                        Duration::from_secs(5),
                    )
                    .await
            })
        };

        let message_a = recv_elicitation_message(&mut stream_a).await;
        let request_id_a = elicitation_id(&message_a);
        let message_b = recv_elicitation_message(&mut stream_b).await;
        let request_id_b = elicitation_id(&message_b);

        manager
            .claim_response("session-a", &request_id_a)
            .await
            .unwrap()
            .submit(ElicitationOutcome::Accept(json!({ "answer": "a" })))
            .unwrap();
        manager
            .claim_response("session-b", &request_id_b)
            .await
            .unwrap()
            .submit(ElicitationOutcome::Accept(json!({ "answer": "b" })))
            .unwrap();

        assert_eq!(
            waiter_a.await.unwrap().unwrap(),
            ElicitationOutcome::Accept(json!({ "answer": "a" }))
        );
        assert_eq!(
            waiter_b.await.unwrap().unwrap(),
            ElicitationOutcome::Accept(json!({ "answer": "b" }))
        );
    }

    #[tokio::test]
    async fn claimed_response_can_complete_after_timeout_deadline() {
        let manager = Arc::new(ActionRequiredManager::new());
        let mut action_required_rx = manager
            .register_action_required_stream("session-a".to_string(), "tool-call-a".to_string())
            .await;
        let waiter = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .request_and_wait(
                        "session-a".to_string(),
                        "tool-call-a".to_string(),
                        "Need input".to_string(),
                        json!({ "type": "object" }),
                        None,
                        Duration::from_millis(25),
                    )
                    .await
            })
        };

        let message = recv_elicitation_message(&mut action_required_rx).await;
        let request_id = elicitation_id(&message);

        let claim = manager
            .claim_response("session-a", &request_id)
            .await
            .unwrap();

        tokio::time::sleep(Duration::from_millis(50)).await;

        claim
            .submit(ElicitationOutcome::Accept(json!({ "answer": "late" })))
            .unwrap();

        assert_eq!(
            waiter.await.unwrap().unwrap(),
            ElicitationOutcome::Accept(json!({ "answer": "late" }))
        );
    }

    #[tokio::test]
    async fn request_and_wait_returns_decline_and_cancel_actions() {
        let manager = Arc::new(ActionRequiredManager::new());
        let mut decline_rx = manager
            .register_action_required_stream("session-a".to_string(), "tool-call-a".to_string())
            .await;
        let mut cancel_rx = manager
            .register_action_required_stream("session-b".to_string(), "tool-call-b".to_string())
            .await;
        let decline_waiter = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .request_and_wait(
                        "session-a".to_string(),
                        "tool-call-a".to_string(),
                        "Need input A".to_string(),
                        json!({ "type": "object" }),
                        None,
                        Duration::from_secs(5),
                    )
                    .await
            })
        };
        let cancel_waiter = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .request_and_wait(
                        "session-b".to_string(),
                        "tool-call-b".to_string(),
                        "Need input B".to_string(),
                        json!({ "type": "object" }),
                        None,
                        Duration::from_secs(5),
                    )
                    .await
            })
        };

        let decline_message = recv_elicitation_message(&mut decline_rx).await;
        let decline_request_id = elicitation_id(&decline_message);
        let cancel_message = recv_elicitation_message(&mut cancel_rx).await;
        let cancel_request_id = elicitation_id(&cancel_message);

        manager
            .claim_response("session-a", &decline_request_id)
            .await
            .unwrap()
            .submit(ElicitationOutcome::Decline)
            .unwrap();
        manager
            .claim_response("session-b", &cancel_request_id)
            .await
            .unwrap()
            .submit(ElicitationOutcome::Cancel)
            .unwrap();

        assert_eq!(
            decline_waiter.await.unwrap().unwrap(),
            ElicitationOutcome::Decline
        );
        assert_eq!(
            cancel_waiter.await.unwrap().unwrap(),
            ElicitationOutcome::Cancel
        );
    }

    #[tokio::test]
    async fn missing_tool_call_stream_errors() {
        let manager = Arc::new(ActionRequiredManager::new());

        let result = manager
            .request_and_wait(
                "session-a".to_string(),
                "missing-tool-call".to_string(),
                "Need input".to_string(),
                json!({ "type": "object" }),
                None,
                Duration::from_secs(5),
            )
            .await;

        let err = result.expect_err("request should fail without a registered stream");
        assert!(err
            .to_string()
            .contains("Tool call request not found for elicitation"));
    }

    #[tokio::test]
    async fn closed_tool_call_stream_errors() {
        let manager = Arc::new(ActionRequiredManager::new());
        let rx = manager
            .register_action_required_stream("session-a".to_string(), "tool-call-a".to_string())
            .await;
        drop(rx);

        let result = manager
            .request_and_wait(
                "session-a".to_string(),
                "tool-call-a".to_string(),
                "Need input".to_string(),
                json!({ "type": "object" }),
                None,
                Duration::from_secs(5),
            )
            .await;

        let err = result.expect_err("request should fail when stream is closed");
        assert!(err
            .to_string()
            .contains("Tool call action-required stream closed"));
    }
}
