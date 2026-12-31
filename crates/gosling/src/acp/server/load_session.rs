use super::*;

/// Clients reopen a chat in its own working folder, so a missing folder is named: it was
/// usually moved or deleted, and restoring it at that path is how the chat opens again.
fn validate_load_cwd(cwd: &std::path::Path) -> Result<(), agent_client_protocol::Error> {
    if cwd.is_absolute() && !cwd.is_dir() {
        return Err(agent_client_protocol::Error::invalid_params().data(format!(
            "working folder {} is missing or not a folder; restore it at that path and retry",
            cwd.display()
        )));
    }
    validate_absolute_cwd(cwd)
}

fn replay_audience_annotations(audience: &[Role]) -> Annotations {
    Annotations::new().audience(
        audience
            .iter()
            .map(|role| match role {
                Role::Assistant => agent_client_protocol::schema::v1::Role::Assistant,
                Role::User => agent_client_protocol::schema::v1::Role::User,
            })
            .collect::<Vec<_>>(),
    )
}

fn send_replay_content_chunk(
    cx: &ConnectionTo<Client>,
    session_id: &SessionId,
    message: &Message,
    content: ContentBlock,
) -> std::result::Result<(), agent_client_protocol::Error> {
    let chunk = ContentChunk::new(content).meta(replay_message_meta(message));
    let update = match message.role {
        Role::User => SessionUpdate::UserMessageChunk(chunk),
        Role::Assistant => SessionUpdate::AgentMessageChunk(chunk),
    };
    cx.send_notification(SessionNotification::new(session_id.clone(), update))
}

fn is_model_switch_notification(notification: &SystemNotificationContent) -> bool {
    notification.notification_type == SystemNotificationType::InlineMessage
        && notification
            .data
            .as_ref()
            .and_then(|data| data.get("kind"))
            .and_then(|kind| kind.as_str())
            == Some("modelSwitch")
}

fn replay_conversation_to_client(
    cx: &ConnectionTo<Client>,
    session: &Session,
    supports_gosling_custom_notifications: bool,
) -> Result<HashMap<String, crate::conversation::message::ToolRequest>, agent_client_protocol::Error>
{
    let session_id = SessionId::new(session.id.clone());
    let sid = sid_short(session_id.0.as_ref());

    let messages = session
        .conversation
        .as_ref()
        .map(|c| c.messages().to_vec())
        .unwrap_or_default();
    debug!(
        target: "perf",
        sid = %sid,
        messages = messages.len(),
            "perf: load_session messages loaded"
    );

    let mut replay_tool_requests =
        HashMap::<String, crate::conversation::message::ToolRequest>::new();

    for message in &messages {
        if !message.metadata.user_visible {
            continue;
        }

        if let Some(update) = message_projection::progressive_update(
            message,
            supports_gosling_custom_notifications,
            true,
        ) {
            cx.send_notification(SessionNotification::new(session_id.clone(), update))?;
        }
        for content_item in &message.content {
            match content_item {
                MessageContent::Text(_) | MessageContent::Thinking(_)
                    if message.metadata.progressive.is_some() => {}
                MessageContent::Text(text) => {
                    let mut tc = TextContent::new(presentation::project_live_text(
                        &text.text,
                        "Message text",
                    ));
                    if let Some(audience) = text.audience() {
                        tc = tc.annotations(replay_audience_annotations(audience));
                    }
                    send_replay_content_chunk(cx, &session_id, message, ContentBlock::Text(tc))?;
                }
                MessageContent::Image(image) => {
                    if !presentation::live_image_fits(&image.data) {
                        send_replay_content_chunk(
                            cx,
                            &session_id,
                            message,
                            ContentBlock::Text(TextContent::new(format!(
                                "[Image omitted from ACP replay: {} bytes total]",
                                image.data.len()
                            ))),
                        )?;
                        continue;
                    }
                    let mut image_content =
                        ImageContent::new(image.data.clone(), image.mime_type.clone());
                    if let Some(audience) = image.audience() {
                        image_content =
                            image_content.annotations(replay_audience_annotations(audience));
                    }
                    send_replay_content_chunk(
                        cx,
                        &session_id,
                        message,
                        ContentBlock::Image(image_content),
                    )?;
                }
                MessageContent::ToolRequest(tool_request) => {
                    replay_tool_requests.insert(tool_request.id.clone(), tool_request.clone());

                    let pending_tool_call = pending_tool_call_from_request(tool_request);
                    let mut meta = pending_tool_call.identity_meta;
                    if let Some(chain_summary) = tool_request.persisted_chain_summary() {
                        meta = with_tool_chain_summary_meta(
                            meta,
                            &chain_summary.summary,
                            chain_summary.count,
                        );
                    }
                    let tool_call = pending_tool_call
                        .tool_call
                        .meta(merge_replay_message_meta(meta, message));

                    cx.send_notification(SessionNotification::new(
                        session_id.clone(),
                        SessionUpdate::ToolCall(tool_call),
                    ))?;
                }
                MessageContent::ToolResponse(tool_response) => {
                    let status = match &tool_response.tool_result {
                        Ok(result) if result.is_error == Some(true) => ToolCallStatus::Failed,
                        Ok(_) => ToolCallStatus::Completed,
                        Err(_) => ToolCallStatus::Failed,
                    };

                    let mut presented_response = tool_response.clone();
                    presented_response.tool_result =
                        presentation::project_tool_result_for_update(&tool_response.tool_result);

                    let mut fields = ToolCallUpdateFields::new().status(status);
                    if let Some(raw_output) =
                        extract_tool_raw_output(&presented_response.tool_result)
                    {
                        fields = fields.raw_output(raw_output);
                    }
                    if !presented_response
                        .tool_result
                        .as_ref()
                        .is_ok_and(|r| r.is_acp_aware())
                    {
                        let content = build_tool_call_content(&presented_response.tool_result);
                        fields = fields.content(content);

                        let locations =
                            extract_locations_from_meta(tool_response).unwrap_or_else(|| {
                                if let Some(tool_request) =
                                    replay_tool_requests.get(&tool_response.id)
                                {
                                    extract_tool_locations(tool_request, tool_response)
                                } else {
                                    Vec::new()
                                }
                            });
                        if !locations.is_empty() {
                            fields = fields.locations(locations);
                        }
                    }

                    let update = ToolCallUpdate::new(
                        ToolCallId::new(presentation::project_identifier(&tool_response.id)),
                        fields,
                    )
                    .meta(merge_replay_message_meta(
                        extract_tool_call_update_meta(&presented_response),
                        message,
                    ));
                    cx.send_notification(SessionNotification::new(
                        session_id.clone(),
                        SessionUpdate::ToolCallUpdate(update),
                    ))?;
                }
                MessageContent::Thinking(thinking) if !thinking.thinking.is_empty() => {
                    cx.send_notification(SessionNotification::new(
                        session_id.clone(),
                        SessionUpdate::AgentThoughtChunk(
                            ContentChunk::new(ContentBlock::Text(TextContent::new(
                                presentation::project_live_text(
                                    &thinking.thinking,
                                    "Thinking content",
                                ),
                            )))
                            .meta(replay_message_meta(message)),
                        ),
                    ))?;
                }
                MessageContent::SystemNotification(notification)
                    if is_model_switch_notification(notification) =>
                {
                    send_status_message_update(
                        cx,
                        supports_gosling_custom_notifications,
                        session_id.0.as_ref(),
                        notification,
                    )?;
                }
                MessageContent::SystemNotification(_) => {}
                _ => {}
            }
        }
    }

    Ok(replay_tool_requests)
}

impl GoslingAcpAgent {
    pub(super) async fn handle_load_session(
        &self,
        cx: &ConnectionTo<Client>,
        args: LoadSessionRequest,
    ) -> Result<LoadSessionResponse, agent_client_protocol::Error> {
        debug!(?args, "load session request");
        validate_load_cwd(&args.cwd)?;

        let session_id_str = args.session_id.0.to_string();
        let sid = sid_short(&session_id_str);
        let t_start = std::time::Instant::now();
        let load_options = compacted_load_options_from_meta(args.meta.as_ref())?;

        self.session_manager
            .recover_tool_operations(&session_id_str)
            .await
            .internal_err_ctx("Failed to recover interrupted tool operations")?;
        self.session_manager
            .close_interrupted_turn(&session_id_str)
            .await
            .internal_err_ctx("Failed to close the interrupted turn")?;

        let mut session = self
            .session_manager
            .get_session(&session_id_str, !load_options.compacted)
            .await
            .map_err(|_| {
                agent_client_protocol::Error::resource_not_found(Some(session_id_str.clone()))
                    .data(format!("Session not found: {}", session_id_str))
            })?;

        session = self
            .prepare_session_for_activation(
                session,
                args.cwd.clone(),
                args.mcp_servers,
                !load_options.compacted,
            )
            .await?;
        if load_options.compacted {
            session = self
                .session_manager
                .get_session_for_compacted_resume(&session_id_str, load_options.tail_limit)
                .await
                .internal_err_ctx("Failed to load compacted session")?;
        }

        let replay_tool_requests = replay_conversation_to_client(
            cx,
            &session,
            self.supports_gosling_custom_notifications(),
        )?;
        let (agent, extension_results) = self.prepare_acp_session_agent(cx, &session).await?;
        self.register_acp_session(
            session_id_str.clone(),
            agent.clone(),
            replay_tool_requests,
            load_options.compacted,
            load_options.tail_limit,
        )
        .await;

        session = if load_options.compacted {
            self.session_manager
                .get_session_for_compacted_resume(&session_id_str, load_options.tail_limit)
                .await
                .internal_err_ctx("Failed to reload compacted session")?
        } else {
            self.session_manager
                .get_session(&session_id_str, true)
                .await
                .internal_err_ctx("Failed to reload session")?
        };

        agent
            .extension_manager
            .update_working_dirs(&session.working_dir, &session.additional_working_dirs)
            .await
            .internal_err_ctx("Failed to update extension working directories")?;

        let (mode_state, config_options) =
            build_session_setup_config(&self.provider_inventory, &session).await?;
        let context_limit = resolve_active_context_limit(&agent, &session).await;

        send_session_setup_notifications(
            cx,
            &session,
            self.supports_gosling_custom_notifications(),
            context_limit,
        )?;

        let mut response = LoadSessionResponse::new().modes(mode_state);
        if let Some(co) = config_options {
            response = response.config_options(co);
        }

        self.current_workspace_names().apply(&mut session);
        let mut response_meta = session_response_meta(&session, &extension_results);
        if load_options.compacted {
            let page = self
                .session_manager
                .get_session_tail_page(&session_id_str, load_options.tail_limit)
                .await
                .internal_err_ctx("Failed to load session history metadata")?;
            response_meta.insert(
                "historyLoad".to_string(),
                serde_json::json!({
                    "mode": "compacted",
                    "tailLimit": load_options.tail_limit,
                    "totalCount": page.total_count,
                    "loadedCount": page.messages.len(),
                    "oldestRowId": page.oldest_row_id,
                    "newestRowId": page.newest_row_id,
                    "nextBeforeCursor": page.next_before_cursor,
                }),
            );
            if let Some(summary) = self
                .session_manager
                .get_session_summary(&session_id_str)
                .await
                .internal_err_ctx("Failed to load session summary metadata")?
            {
                response_meta.insert(
                    "summary".to_string(),
                    serde_json::json!({
                        "status": summary.status.to_string(),
                        "coveredThroughRowId": summary.covered_through_row_id,
                        "coveredThroughTimestamp": summary.covered_through_timestamp,
                        "coveredMessageCount": summary.covered_message_count,
                        "updatedAt": summary.updated_at,
                    }),
                );
            }
        }
        response = response.meta(response_meta);

        debug!(
            target: "perf",
            sid = %sid,
            ms = t_start.elapsed().as_millis() as u64,
            "perf: load_session_refactor done"
        );
        self.closed_session_ids.lock().await.remove(&session_id_str);
        super::presentation::ensure_response_fits(response, "Load session")
    }
}
