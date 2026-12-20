use super::*;

static SYSTEM_PROMPT_EXTRAS_PERSIST_LOCK: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

impl GoslingAcpAgent {
    pub(super) async fn with_idle_session_edit<T>(
        &self,
        session_id: &str,
        edit: impl std::future::Future<Output = Result<T, agent_client_protocol::Error>>,
    ) -> Result<T, agent_client_protocol::Error> {
        // Unloaded sessions have no gate. The turn lease also covers other
        // connections and stays held through extension refresh or rollback.
        let _gate = self
            .sessions
            .lock()
            .await
            .get(session_id)
            .map(|session| session.operation_gate.queue_provider_transition(None, true))
            .transpose()?;
        let _claim = self
            .session_manager
            .claim_local_turn(session_id)
            .ok_or_else(|| {
                agent_client_protocol::Error::invalid_params()
                    .data("Cannot edit a session with an active turn")
            })?;
        let lease = self
            .session_manager
            .acquire_session_turn_lease(session_id, None)
            .await
            .map_err(|error| {
                if error.is::<crate::session::SessionNotFound>() {
                    agent_client_protocol::Error::resource_not_found(Some(session_id.to_owned()))
                } else {
                    agent_client_protocol::Error::invalid_params().data(error.to_string())
                }
            })?;
        let result = lease.scope(edit).await;
        lease
            .release()
            .await
            .internal_err_ctx("Failed to release session edit")?;
        result
    }

    pub(super) async fn on_update_working_dir(
        &self,
        req: UpdateWorkingDirRequest,
    ) -> Result<EmptyResponse, agent_client_protocol::Error> {
        self.with_idle_session_edit(&req.session_id, self.update_working_dir(&req))
            .await
    }

    async fn update_working_dir(
        &self,
        req: &UpdateWorkingDirRequest,
    ) -> Result<EmptyResponse, agent_client_protocol::Error> {
        let working_dir = req.working_dir.trim().to_string();
        if working_dir.is_empty() {
            return Err(agent_client_protocol::Error::invalid_params()
                .data("working directory cannot be empty"));
        }
        let path = std::path::PathBuf::from(&working_dir);
        validate_absolute_cwd(&path)?;
        let session_id = &req.session_id;

        let session = self
            .session_manager
            .get_session(session_id, false)
            .await
            .map_err(|_| {
                agent_client_protocol::Error::resource_not_found(Some(session_id.to_string()))
                    .data(format!("Session not found: {}", session_id))
            })?;
        reject_workspace_folder_policy_mutation(&session)?;

        if path == session.working_dir {
            return Ok(EmptyResponse {});
        }

        let agent = self.get_session_agent(session_id).await?;

        self.session_manager
            .update(session_id)
            .working_dir(path)
            .apply()
            .await
            .internal_err_ctx("Failed to update session working directory")?;

        let updated_session = self
            .session_manager
            .get_session(session_id, false)
            .await
            .internal_err_ctx("Failed to reload session")?;

        let transition_error =
            if let Err(error) = agent.restore_provider_from_session(&updated_session).await {
                Some(format!("failed to refresh provider: {error}"))
            } else if let Err(error) = agent
                .extension_manager
                .update_working_dirs(
                    &updated_session.working_dir,
                    &updated_session.additional_working_dirs,
                )
                .await
            {
                Some(format!(
                    "failed to update extension working directories: {error}"
                ))
            } else {
                None
            };

        if let Some(transition_error) = transition_error {
            return Err(self
                .rollback_working_dir_transition(&agent, &session, transition_error)
                .await);
        }

        Ok(EmptyResponse {})
    }

    async fn rollback_working_dir_transition(
        &self,
        agent: &Arc<Agent>,
        previous_session: &Session,
        transition_error: String,
    ) -> agent_client_protocol::Error {
        let mut rollback_errors = Vec::new();
        if let Err(error) = self
            .session_manager
            .update(&previous_session.id)
            .working_dir(previous_session.working_dir.clone())
            .additional_working_dirs(previous_session.additional_working_dirs.clone())
            .workspace_context(previous_session.workspace_context.clone())
            .apply()
            .await
        {
            rollback_errors.push(format!("session: {error}"));
        }
        if let Err(error) = agent.restore_provider_from_session(previous_session).await {
            rollback_errors.push(format!("provider: {error}"));
        }
        if let Err(error) = agent
            .extension_manager
            .update_working_dirs(
                &previous_session.working_dir,
                &previous_session.additional_working_dirs,
            )
            .await
        {
            rollback_errors.push(format!("extensions: {error}"));
        }

        let rollback_detail = if rollback_errors.is_empty() {
            "rollback completed".to_string()
        } else {
            format!("rollback errors: {}", rollback_errors.join("; "))
        };
        agent_client_protocol::Error::internal_error().data(format!(
            "Working directory transition failed: {transition_error}; {rollback_detail}"
        ))
    }

    pub(super) async fn on_add_session_working_dir(
        &self,
        req: AddSessionWorkingDirRequest,
    ) -> Result<SessionWorkingDirsResponse, agent_client_protocol::Error> {
        self.with_idle_session_edit(&req.session_id, self.add_session_working_dir(&req))
            .await
    }

    async fn add_session_working_dir(
        &self,
        req: &AddSessionWorkingDirRequest,
    ) -> Result<SessionWorkingDirsResponse, agent_client_protocol::Error> {
        let working_dir = req.working_dir.trim().to_string();
        if working_dir.is_empty() {
            return Err(agent_client_protocol::Error::invalid_params()
                .data("working directory cannot be empty"));
        }
        let requested_path = std::path::PathBuf::from(&working_dir);
        validate_absolute_cwd(&requested_path)?;
        let path = std::fs::canonicalize(&requested_path).map_err(|_| {
            agent_client_protocol::Error::invalid_params().data("invalid directory path")
        })?;
        let session_id = &req.session_id;

        let session = self
            .session_manager
            .get_session(session_id, false)
            .await
            .map_err(|_| {
                agent_client_protocol::Error::resource_not_found(Some(session_id.to_string()))
                    .data(format!("Session not found: {}", session_id))
            })?;
        let mut additional_working_dirs = session.additional_working_dirs.clone();
        if path != session.working_dir && !additional_working_dirs.contains(&path) {
            additional_working_dirs.push(path.clone());
        }
        let workspace_context = session.workspace_context_with_added_root(&path);

        let agent = self.get_session_agent(session_id).await?;

        let mut update = self
            .session_manager
            .update(session_id)
            .additional_working_dirs(additional_working_dirs.clone());
        if let Some(workspace_context) = &workspace_context {
            update = update.workspace_context(Some(workspace_context.clone()));
        }
        update
            .apply()
            .await
            .internal_err_ctx("Failed to add session working directory")?;

        if let Err(error) = agent
            .extension_manager
            .update_working_dirs(&session.working_dir, &additional_working_dirs)
            .await
        {
            return Err(self
                .rollback_working_dir_transition(
                    &agent,
                    &session,
                    format!("failed to update extension working directories: {error}"),
                )
                .await);
        }

        if let Some(workspace_id) = &session.workspace_id {
            if let Err(error) = self
                .workspace_service
                .remember_working_folder(workspace_id, &path)
                .await
            {
                return Err(self
                    .rollback_working_dir_transition(
                        &agent,
                        &session,
                        format!("failed to remember workspace working directory: {error}"),
                    )
                    .await);
            }
        }

        if let Some(context) = &workspace_context {
            agent
                .extend_system_prompt(
                    "workspace".to_string(),
                    WorkspaceService::render_session_context(context),
                )
                .await;
        }

        Ok(session_working_dirs_response(
            &session.working_dir,
            &additional_working_dirs,
            workspace_context.as_ref(),
        ))
    }

    pub(super) async fn on_remove_session_working_dir(
        &self,
        req: RemoveSessionWorkingDirRequest,
    ) -> Result<SessionWorkingDirsResponse, agent_client_protocol::Error> {
        self.with_idle_session_edit(&req.session_id, self.remove_session_working_dir(&req))
            .await
    }

    async fn remove_session_working_dir(
        &self,
        req: &RemoveSessionWorkingDirRequest,
    ) -> Result<SessionWorkingDirsResponse, agent_client_protocol::Error> {
        let working_dir = req.working_dir.trim().to_string();
        if working_dir.is_empty() {
            return Err(agent_client_protocol::Error::invalid_params()
                .data("working directory cannot be empty"));
        }
        let path = std::path::PathBuf::from(&working_dir);
        if !path.is_absolute() {
            return Err(agent_client_protocol::Error::invalid_params()
                .data("working directory must be an absolute path"));
        }
        let session_id = &req.session_id;

        let session = self
            .session_manager
            .get_session(session_id, false)
            .await
            .map_err(|_| {
                agent_client_protocol::Error::resource_not_found(Some(session_id.to_string()))
                    .data(format!("Session not found: {}", session_id))
            })?;
        reject_workspace_folder_policy_mutation(&session)?;

        let additional_working_dirs: Vec<_> = session
            .additional_working_dirs
            .iter()
            .filter(|&dir| dir != &path)
            .cloned()
            .collect();

        let agent = self.get_session_agent(session_id).await?;

        self.session_manager
            .update(session_id)
            .additional_working_dirs(additional_working_dirs.clone())
            .apply()
            .await
            .internal_err_ctx("Failed to remove session working directory")?;

        if let Err(error) = agent
            .extension_manager
            .update_working_dirs(&session.working_dir, &additional_working_dirs)
            .await
        {
            return Err(self
                .rollback_working_dir_transition(
                    &agent,
                    &session,
                    format!("failed to update extension working directories: {error}"),
                )
                .await);
        }

        Ok(session_working_dirs_response(
            &session.working_dir,
            &additional_working_dirs,
            session.workspace_context.as_ref(),
        ))
    }

    pub(super) async fn on_set_session_working_dir_restriction(
        &self,
        req: SetSessionWorkingDirRestrictionRequest,
    ) -> Result<EmptyResponse, agent_client_protocol::Error> {
        self.with_idle_session_edit(
            &req.session_id,
            self.set_session_working_dir_restriction(&req),
        )
        .await
    }

    async fn set_session_working_dir_restriction(
        &self,
        req: &SetSessionWorkingDirRestrictionRequest,
    ) -> Result<EmptyResponse, agent_client_protocol::Error> {
        let session_id = &req.session_id;
        // The working-directory *set* stays pinned for workspace sessions (see the
        // other endpoints), but the restriction flag is intentionally togglable:
        // turning it off is the opt-in that lets providers which run their own
        // tools (Claude Code CLI, Codex CLI, …) be used in a workspace. The
        // workspace folder-policy inspector still enforces the boundary for any
        // tool Gosling routes through its own pipeline.
        self.session_manager
            .get_session(session_id, false)
            .await
            .map_err(|_| {
                agent_client_protocol::Error::resource_not_found(Some(session_id.to_string()))
                    .data(format!("Session not found: {}", session_id))
            })?;

        self.session_manager
            .update(session_id)
            .restrict_tools_to_working_dirs(req.restrict)
            .apply()
            .await
            .internal_err_ctx("Failed to update working directory restriction")?;

        Ok(EmptyResponse {})
    }

    pub(super) async fn on_set_session_system_prompt(
        &self,
        req: SetSessionSystemPromptRequest,
    ) -> Result<EmptyResponse, agent_client_protocol::Error> {
        let session_id = req.session_id.trim();
        if session_id.is_empty() {
            return Err(
                agent_client_protocol::Error::invalid_params().data("sessionId cannot be empty")
            );
        }

        let agent = self.get_session_agent(session_id).await?;
        match req.mode {
            SessionSystemPromptMode::Set => {
                if req.text.trim().is_empty() {
                    agent.clear_system_prompt_override().await;
                } else {
                    agent.override_system_prompt(req.text).await;
                }
            }
            SessionSystemPromptMode::Append => {
                let key = req
                    .key
                    .as_deref()
                    .map(str::trim)
                    .filter(|key| !key.is_empty())
                    .ok_or_else(|| {
                        agent_client_protocol::Error::invalid_params()
                            .data("key cannot be empty for append mode")
                    })?;
                // Persistence is a read-modify-write of the whole extras map,
                // so concurrent appends would otherwise drop each other's keys.
                let _persist_guard = SYSTEM_PROMPT_EXTRAS_PERSIST_LOCK.lock().await;
                if req.text.trim().is_empty() {
                    agent.remove_system_prompt_extra(key).await;
                } else {
                    agent
                        .extend_system_prompt(key.to_string(), req.text.clone())
                        .await;
                }
                self.persist_system_prompt_extra(session_id, key, req.text)
                    .await?;
            }
        }

        Ok(EmptyResponse {})
    }

    async fn persist_system_prompt_extra(
        &self,
        session_id: &str,
        key: &str,
        text: String,
    ) -> Result<(), agent_client_protocol::Error> {
        let session = self
            .session_manager
            .get_session(session_id, false)
            .await
            .internal_err_ctx("Failed to load session")?;
        let mut state =
            crate::session::SystemPromptExtrasState::from_extension_data(&session.extension_data)
                .unwrap_or_default();
        if text.trim().is_empty() {
            state.remove(key);
        } else {
            state.upsert(key, text);
        }
        let value = state
            .to_value()
            .internal_err_ctx("Failed to serialize system prompt extras")?;
        self.session_manager
            .merge_extension_state(
                session_id,
                &crate::session::SystemPromptExtrasState::state_key(),
                value,
            )
            .await
            .internal_err_ctx("Failed to persist system prompt extras")
    }

    pub(super) async fn on_delete_session(
        &self,
        req: DeleteSessionRequest,
    ) -> Result<EmptyResponse, agent_client_protocol::Error> {
        let session_id = &req.session_id;
        let gate = self
            .sessions
            .lock()
            .await
            .get(session_id)
            .map(|session| Arc::clone(&session.operation_gate));
        let transition = gate
            .as_ref()
            .map(|gate| gate.queue_provider_transition(None, false))
            .transpose()?;
        if let Some(token) = self
            .active_prompt_runs
            .lock()
            .await
            .get(session_id)
            .map(|run| run.cancel_token())
        {
            token.cancel();
        }
        if let Some(transition) = &transition {
            tokio::time::timeout(std::time::Duration::from_secs(30), transition.wait_until_idle()).await
                .map_err(|_| agent_client_protocol::Error::invalid_params().data("The response has not stopped yet; session was not deleted. Retry after it finishes."))?;
        }
        let _turn_claim = self
            .session_manager
            .claim_local_turn(session_id)
            .ok_or_else(|| {
                agent_client_protocol::Error::invalid_params().data(
                    "This session is busy in another connection; stop it there before deleting.",
                )
            })?;
        self.agent_manager
            .remove_session_if_loaded(session_id)
            .await
            .internal_err_ctx("Failed to stop in-memory agent before deletion")?;
        // A rejected database delete must not leave a shut-down agent cached as usable.
        self.closed_session_ids
            .lock()
            .await
            .insert(session_id.clone());
        self.sessions.lock().await.remove(session_id);
        self.session_manager
            .delete_session(session_id)
            .await
            .internal_err_ctx("Session was not deleted; reload it before continuing")?;
        Ok(EmptyResponse {})
    }

    pub(super) async fn on_export_session(
        &self,
        req: ExportSessionRequest,
    ) -> Result<ExportSessionResponse, agent_client_protocol::Error> {
        let data = self
            .session_manager
            .export_session(&req.session_id)
            .await
            .internal_err()?;
        let data = crate::session::redact_exported_session_json(&data)
            .await
            .internal_err()?;
        Ok(ExportSessionResponse { data })
    }

    pub(super) async fn on_import_session(
        &self,
        req: ImportSessionRequest,
    ) -> Result<ImportSessionResponse, agent_client_protocol::Error> {
        let is_nostr = match req.source {
            SessionImportSource::Auto => is_nostr_session_link(&req.input),
            SessionImportSource::Json => false,
            SessionImportSource::Nostr => true,
        };
        let (data, session_type, transport) = if is_nostr {
            (
                import_nostr_session_json(&req.input).await?,
                Some(SessionType::User),
                crate::session::import_formats::SessionImportTransport::Nostr,
            )
        } else {
            (
                req.input,
                None,
                crate::session::import_formats::SessionImportTransport::Json,
            )
        };

        let outcome = self
            .session_manager
            .import_session(
                &data,
                session_type,
                std::path::PathBuf::from(req.working_dir),
                transport,
            )
            .await
            .internal_err()?;

        // `SourceChanged` cannot occur here: this request never carries a
        // local source path, so the storage layer never runs that check.
        // Treat it the same as `AlreadyImported` rather than assume it is
        // unreachable, in case that invariant ever changes upstream.
        let (session, already_imported) = match outcome {
            SessionImportOutcome::Imported(session) => (session, false),
            SessionImportOutcome::AlreadyImported(session)
            | SessionImportOutcome::SourceChanged(session) => (session, true),
        };
        let msg_count = session.message_count as u64;

        Ok(ImportSessionResponse {
            session_id: session.id,
            title: Some(session.name),
            updated_at: Some(session.updated_at.to_rfc3339()),
            message_count: msg_count,
            already_imported,
        })
    }

    pub(super) async fn on_share_session_nostr(
        &self,
        req: ShareSessionNostrRequest,
    ) -> Result<ShareSessionNostrResponse, agent_client_protocol::Error> {
        let data = self
            .session_manager
            .export_session(&req.session_id)
            .await
            .internal_err()?;
        let data = crate::session::redact_exported_session_json(&data)
            .await
            .internal_err()?;

        let share = publish_session_to_nostr(&data, req.relays).await?;

        Ok(ShareSessionNostrResponse {
            deeplink: share.deeplink,
            nevent: share.nevent,
            event_id: share.event_id,
            relays: share.relays,
        })
    }

    pub(super) async fn on_get_session_info(
        &self,
        req: GetSessionInfoRequest,
    ) -> Result<GetSessionInfoResponse, agent_client_protocol::Error> {
        let session_id = req.session_id.trim();
        if session_id.is_empty() {
            return Err(
                agent_client_protocol::Error::invalid_params().data("sessionId cannot be empty")
            );
        }

        let mut session = self
            .session_manager
            .get_session(session_id, false)
            .await
            .map_err(|_| {
                agent_client_protocol::Error::resource_not_found(Some(session_id.to_string()))
                    .data(format!("Session not found: {}", session_id))
            })?;
        self.current_workspace_names().apply(&mut session);

        let resume_integrity = if AcpPromptRunState::from_extension_data(&session.extension_data)
            .is_some_and(|state| state.has_terminal_outcome())
        {
            "clean"
        } else {
            "uncertain"
        };
        let mut info = build_session_info(session);
        let mut meta = info.meta.take().unwrap_or_default();
        meta.insert(
            "gosling".to_string(),
            serde_json::json!({
                "resumeIntegrity": resume_integrity,
                "activeRunId": self.prompt_run_shutdown.active_id(session_id),
            }),
        );
        info.meta = Some(meta);

        Ok(GetSessionInfoResponse { session: info })
    }

    pub(super) async fn on_get_context_window(
        &self,
        req: GetContextWindowRequest,
    ) -> Result<GetContextWindowResponse, agent_client_protocol::Error> {
        let session_id = req.session_id.trim();
        if session_id.is_empty() {
            return Err(
                agent_client_protocol::Error::invalid_params().data("sessionId cannot be empty")
            );
        }
        // get_session_agent would activate unloaded sessions and their extensions.
        let active = self.sessions.lock().await.get(session_id).map(|session| {
            (
                session.agent.clone(),
                session.compacted_context.then_some(session.tail_limit),
            )
        });
        let tail = active.as_ref().and_then(|(_, tail)| *tail);
        let (session, omitted) = self
            .session_manager
            .get_session_context_window(session_id, tail)
            .await
            .map_err(|error| {
                if error.is::<crate::session::SessionNotFound>() {
                    agent_client_protocol::Error::resource_not_found(Some(session_id.to_owned()))
                } else {
                    agent_client_protocol::Error::internal_error()
                        .data("Could not read session context")
                }
            })?;
        let counter = crate::token_counter::shared_token_counter()
            .await
            .map_err(|_| {
                agent_client_protocol::Error::internal_error().data("Token counter unavailable")
            })?;
        let mut report = tokio::task::spawn_blocking(move || {
            crate::context_mgmt::inspection::saved_window(&counter, &session, omitted)
        })
        .await
        .map_err(|_| agent_client_protocol::Error::internal_error())?;
        if let Some((agent, _)) = active {
            let last = agent.last_context_check.lock().await;
            if let Some(check) = last.as_ref().filter(|check| check.session_id == session_id) {
                report.last_budget = check.budget;
                report.last_selection = check.selection;
            }
        }
        Ok(report)
    }

    pub(super) async fn on_record_session_model_switch(
        &self,
        req: RecordSessionModelSwitchRequest,
    ) -> Result<RecordSessionModelSwitchResponse, agent_client_protocol::Error> {
        let session_id = req.session_id.trim();
        if session_id.is_empty() {
            return Err(
                agent_client_protocol::Error::invalid_params().data("sessionId cannot be empty")
            );
        }

        let message_text = req.message.trim();
        if message_text.is_empty() {
            return Err(
                agent_client_protocol::Error::invalid_params().data("message cannot be empty")
            );
        }

        self.session_manager
            .get_session(session_id, false)
            .await
            .map_err(|_| {
                agent_client_protocol::Error::resource_not_found(Some(session_id.to_string()))
                    .data(format!("Session not found: {}", session_id))
            })?;

        let message = self
            .session_manager
            .add_model_switch_record(session_id, message_text)
            .await
            .internal_err_ctx("Failed to record model switch")?;

        Ok(RecordSessionModelSwitchResponse {
            message: serde_json::to_value(message).internal_err()?,
        })
    }

    pub(super) async fn on_list_session_messages(
        &self,
        req: ListSessionMessagesRequest,
    ) -> Result<ListSessionMessagesResponse, agent_client_protocol::Error> {
        let session_id = req.session_id.trim();
        if session_id.is_empty() {
            return Err(
                agent_client_protocol::Error::invalid_params().data("sessionId cannot be empty")
            );
        }
        let limit = req
            .limit
            .unwrap_or(DEFAULT_SESSION_TAIL_LIMIT)
            .min(presentation::ACP_HISTORY_PAGE_LIMIT);
        let page = self
            .session_manager
            .get_session_message_page(session_id, req.before_cursor.as_deref(), limit)
            .await
            .map_err(|error| {
                if error.to_string().contains("Invalid before cursor") {
                    agent_client_protocol::Error::invalid_params().data(error.to_string())
                } else {
                    agent_client_protocol::Error::internal_error().data(error.to_string())
                }
            })?;
        let messages = presentation::project_history_page(page.messages)
            .into_iter()
            .map(|message| serde_json::to_value(message).unwrap_or(serde_json::Value::Null))
            .collect();
        Ok(ListSessionMessagesResponse {
            messages,
            next_before_cursor: page.next_before_cursor,
            total_count: page.total_count,
            oldest_row_id: page.oldest_row_id,
            newest_row_id: page.newest_row_id,
        })
    }

    pub(super) async fn on_list_session_artifacts(
        &self,
        req: ListSessionArtifactsRequest,
    ) -> Result<ListSessionArtifactsResponse, agent_client_protocol::Error> {
        let session_id = req.session_id.trim();
        if session_id.is_empty() {
            return Err(
                agent_client_protocol::Error::invalid_params().data("sessionId cannot be empty")
            );
        }
        let page = self
            .session_manager
            .list_session_artifacts(session_id, req.cursor.as_deref(), req.limit.unwrap_or(100))
            .await
            .map_err(|error| {
                if error.to_string().contains("invalid digit") {
                    agent_client_protocol::Error::invalid_params().data("invalid artifact cursor")
                } else {
                    agent_client_protocol::Error::internal_error().data(error.to_string())
                }
            })?;
        Ok(ListSessionArtifactsResponse {
            artifacts: page
                .artifacts
                .into_iter()
                .map(session_artifact_dto)
                .collect(),
            next_cursor: page.next_cursor,
            total_count: page.total_count,
        })
    }

    pub(super) async fn on_search_session_messages(
        &self,
        req: SearchSessionMessagesRequest,
    ) -> Result<SearchSessionMessagesResponse, agent_client_protocol::Error> {
        let session_id = req.session_id.trim();
        if session_id.is_empty() {
            return Err(
                agent_client_protocol::Error::invalid_params().data("sessionId cannot be empty")
            );
        }
        let results = self
            .session_manager
            .search_session_messages(session_id, req.query.trim(), req.limit.unwrap_or(20))
            .await
            .internal_err()?;
        Ok(SearchSessionMessagesResponse {
            matches: results
                .matches
                .into_iter()
                .map(|m| SessionMessageSearchMatch {
                    row_id: m.row_id,
                    message_id: m.message_id,
                    role: m.role,
                    snippet: m.snippet,
                    created: m.created,
                    before_cursor: m.before_cursor,
                })
                .collect(),
            total_matches: results.total_matches,
        })
    }

    pub(super) async fn on_get_session_summary(
        &self,
        req: GetSessionSummaryRequest,
    ) -> Result<GetSessionSummaryResponse, agent_client_protocol::Error> {
        let session_id = req.session_id.trim();
        if session_id.is_empty() {
            return Err(
                agent_client_protocol::Error::invalid_params().data("sessionId cannot be empty")
            );
        }
        let (summary, facts) = self
            .session_manager
            .get_session_summary_state(session_id)
            .await
            .internal_err()?;
        let summary = summary.map(|summary| SessionSummaryDto {
            summary: summary.summary,
            covered_through_row_id: summary.covered_through_row_id,
            covered_through_timestamp: summary.covered_through_timestamp,
            covered_message_count: summary.covered_message_count,
            status: summary.status.to_string(),
            error: summary.error,
            updated_at: summary.updated_at.to_rfc3339(),
        });
        let facts = facts
            .into_iter()
            .map(|fact| SessionSummaryFactDto {
                id: fact.id,
                scope: fact.scope,
                fact_type: fact.fact_type,
                content: fact.content,
                confidence: fact.confidence,
            })
            .collect();
        Ok(GetSessionSummaryResponse { summary, facts })
    }

    pub(super) async fn on_truncate_session_conversation(
        &self,
        req: TruncateSessionConversationRequest,
    ) -> Result<EmptyResponse, agent_client_protocol::Error> {
        let session_id = req.session_id.trim();
        if session_id.is_empty() {
            return Err(
                agent_client_protocol::Error::invalid_params().data("sessionId cannot be empty")
            );
        }

        self.with_idle_session_edit(session_id, async {
            use gosling_sdk_types::custom_requests::ConversationBoundary;
            match req.truncate_from {
                ConversationBoundary::MessageId(id) => {
                    self.session_manager
                        .truncate_conversation_at_message(session_id, &id)
                        .await
                }
                ConversationBoundary::Timestamp(timestamp) => {
                    self.session_manager
                        .truncate_conversation(session_id, timestamp)
                        .await
                }
            }
            .internal_err()?;
            Ok(EmptyResponse {})
        })
        .await
    }

    pub(super) async fn on_update_session_project(
        &self,
        req: UpdateSessionProjectRequest,
    ) -> Result<EmptyResponse, agent_client_protocol::Error> {
        self.session_manager
            .update(&req.session_id)
            .project_id(req.project_id)
            .apply()
            .await
            .internal_err()?;
        Ok(EmptyResponse {})
    }

    pub(super) async fn on_rename_session(
        &self,
        req: RenameSessionRequest,
    ) -> Result<EmptyResponse, agent_client_protocol::Error> {
        self.session_manager
            .update(&req.session_id)
            .user_provided_name(req.title)
            .apply()
            .await
            .map_err(|e| agent_client_protocol::Error::internal_error().data(e.to_string()))?;
        Ok(EmptyResponse {})
    }

    pub(super) async fn on_archive_session(
        &self,
        req: ArchiveSessionRequest,
    ) -> Result<EmptyResponse, agent_client_protocol::Error> {
        self.session_manager
            .update(&req.session_id)
            .archived_at(Some(chrono::Utc::now()))
            .apply()
            .await
            .internal_err()?;
        self.sessions.lock().await.remove(&req.session_id);
        self.agent_manager
            .remove_session_if_loaded(&req.session_id)
            .await
            .internal_err_ctx("Failed to remove in-memory agent")?;
        Ok(EmptyResponse {})
    }

    pub(super) async fn on_unarchive_session(
        &self,
        req: UnarchiveSessionRequest,
    ) -> Result<EmptyResponse, agent_client_protocol::Error> {
        self.session_manager
            .update(&req.session_id)
            .archived_at(None)
            .apply()
            .await
            .internal_err()?;
        Ok(EmptyResponse {})
    }
}

fn session_working_dirs_response(
    working_dir: &std::path::Path,
    additional_working_dirs: &[std::path::PathBuf],
    workspace_context: Option<&crate::workspace::WorkspaceSessionContext>,
) -> SessionWorkingDirsResponse {
    SessionWorkingDirsResponse {
        working_dir: working_dir.to_string_lossy().to_string(),
        additional_working_dirs: additional_working_dirs
            .iter()
            .map(|dir| dir.to_string_lossy().to_string())
            .collect(),
        workspace_folder_roots: workspace_context
            .map(|context| context.effective_folder_policy().roots)
            .unwrap_or_default(),
    }
}

fn reject_workspace_folder_policy_mutation(
    session: &Session,
) -> Result<(), agent_client_protocol::Error> {
    if session.workspace_id.is_some() {
        return Err(agent_client_protocol::Error::invalid_params().data(
            "workspace session folder policy is pinned; edit the workspace and start a new session",
        ));
    }
    Ok(())
}

fn is_nostr_session_link(input: &str) -> bool {
    #[cfg(feature = "nostr")]
    {
        crate::session::nostr_share::is_session_share_deeplink(input)
    }
    #[cfg(not(feature = "nostr"))]
    {
        let _ = input;
        false
    }
}

#[cfg(feature = "nostr")]
async fn import_nostr_session_json(deeplink: &str) -> Result<String, agent_client_protocol::Error> {
    crate::session::nostr_share::import_session_json_from_deeplink(deeplink)
        .await
        .invalid_params_err()
}

#[cfg(not(feature = "nostr"))]
async fn import_nostr_session_json(
    _deeplink: &str,
) -> Result<String, agent_client_protocol::Error> {
    Err(agent_client_protocol::Error::invalid_params()
        .data("Nostr session import is not available in this build"))
}

#[cfg(feature = "nostr")]
async fn publish_session_to_nostr(
    data: &str,
    relays: Vec<String>,
) -> Result<NostrSessionShare, agent_client_protocol::Error> {
    let relays = crate::session::nostr_share::resolve_relays(relays, Config::global());
    let share = crate::session::nostr_share::publish_session_json(data, relays)
        .await
        .internal_err()?;
    Ok(NostrSessionShare {
        deeplink: share.deeplink,
        nevent: share.nevent,
        event_id: share.event_id,
        relays: share.relays,
    })
}

#[cfg(not(feature = "nostr"))]
async fn publish_session_to_nostr(
    _data: &str,
    _relays: Vec<String>,
) -> Result<NostrSessionShare, agent_client_protocol::Error> {
    Err(agent_client_protocol::Error::invalid_params()
        .data("Nostr session sharing is not available in this build"))
}

struct NostrSessionShare {
    deeplink: String,
    nevent: String,
    event_id: String,
    relays: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn session_edits_respect_peer_turn_lease_and_release_after_success() {
        use crate::acp::server_factory::{AcpServer, AcpServerFactoryConfig};
        use gosling_sdk_types::custom_requests::ConversationBoundary;

        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let server = AcpServer::new(AcpServerFactoryConfig {
            builtins: vec![],
            state_dir: temp.path().join("state"),
            data_dir: data.clone(),
            platform_data_dir: data.clone(),
            config_dir: temp.path().join("config"),
            gosling_platform: GoslingPlatform::GoslingCli,
            additional_source_roots: vec![],
            shell_runtime: Default::default(),
        });
        let agent = server.create_agent().await.unwrap();
        let manager = &agent.session_manager;
        let session = manager
            .create_session(
                temp.path().to_path_buf(),
                "editing".into(),
                SessionType::User,
                GoslingMode::default(),
            )
            .await
            .unwrap();
        manager
            .add_message(&session.id, &Message::user().with_text("Keep this"))
            .await
            .unwrap();
        manager
            .update(&session.id)
            .provider_name("ollama")
            .model_config(gosling_providers::model::ModelConfig::new("local"))
            .apply()
            .await
            .unwrap();
        let reload = |session| {
            agent.prepare_session_for_activation(
                session,
                temp.path().join("reloaded"),
                vec![],
                false,
            )
        };
        let snapshot = crate::session::handoff::SessionHandoffBuilder::new(manager)
            .build(
                &session.id,
                "other",
                "model",
                128_000,
                crate::providers::base::ProviderCapabilities::gosling_managed(),
                SessionHandoffTriggerDto::SessionFork,
            )
            .await
            .unwrap();
        let restrict = || {
            agent.on_set_session_working_dir_restriction(SetSessionWorkingDirRestrictionRequest {
                session_id: session.id.clone(),
                restrict: !session.restrict_tools_to_working_dirs,
            })
        };
        let peer = SessionManager::new(data);
        let lease = peer
            .acquire_session_turn_lease(&session.id, None)
            .await
            .unwrap();
        assert!(restrict().await.is_err());
        assert!(
            reload(manager.get_session(&session.id, false).await.unwrap())
                .await
                .unwrap_err()
                .to_string()
                .contains("active turn")
        );
        assert!(agent
            .on_truncate_session_conversation(TruncateSessionConversationRequest {
                session_id: session.id.clone(),
                truncate_from: ConversationBoundary::Timestamp(0),
            })
            .await
            .is_err());
        assert!(manager
            .create_handoff_session(
                &session.id,
                "target".into(),
                "other".into(),
                gosling_providers::model::ModelConfig::new("model"),
                snapshot.clone()
            )
            .await
            .unwrap_err()
            .to_string()
            .contains("active turn"));
        let unchanged = manager.get_session(&session.id, false).await.unwrap();
        assert_eq!(unchanged.message_count, 1);
        assert_eq!(unchanged.working_dir, session.working_dir);
        assert_eq!(
            unchanged.restrict_tools_to_working_dirs,
            session.restrict_tools_to_working_dirs
        );

        lease.release().await.unwrap();
        let changed = reload(unchanged).await.unwrap();
        assert_eq!(changed.working_dir, temp.path().join("reloaded"));
        restrict().await.unwrap();
        assert!(manager
            .create_handoff_session(
                &session.id,
                "target".into(),
                "other".into(),
                gosling_providers::model::ModelConfig::new("model"),
                snapshot
            )
            .await
            .unwrap_err()
            .to_string()
            .contains("session changed"));
        peer.acquire_session_turn_lease(&session.id, None)
            .await
            .unwrap()
            .release()
            .await
            .unwrap();
        server.shutdown().await;
    }

    #[test]
    fn workspace_session_folder_policy_replacement_remains_blocked() {
        let mut session = Session::default();
        assert!(reject_workspace_folder_policy_mutation(&session).is_ok());
        session.workspace_id = Some("workspace".to_string());
        assert!(reject_workspace_folder_policy_mutation(&session).is_err());
    }

    #[test]
    fn adding_a_root_changes_only_the_selected_workspace_session_context() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let private = root.path().join("private");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&private).unwrap();
        let context = crate::workspace::WorkspaceSessionContext {
            workspace_id: "workspace".into(),
            workspace_name: "Workspace".into(),
            instructions: None,
            primary_working_folder: project.to_string_lossy().to_string(),
            folders: Vec::new(),
            product_output_folders: Vec::new(),
            folder_policy: crate::workspace::WorkspaceFolderPolicy {
                roots: vec![crate::workspace::WorkspaceFolderPolicyRoot {
                    path: project.to_string_lossy().to_string(),
                    access: crate::workspace::WorkspaceFolderAccess::ReadWrite,
                }],
            },
        };
        let mut selected = Session {
            workspace_context: Some(context.clone()),
            ..Session::default()
        };
        let sibling = Session {
            workspace_context: Some(context),
            ..Session::default()
        };

        selected.workspace_context = selected.workspace_context_with_added_root(&private);

        let response = session_working_dirs_response(
            &project,
            std::slice::from_ref(&private),
            selected.workspace_context.as_ref(),
        );
        assert!(response.workspace_folder_roots.iter().any(|root| {
            std::path::Path::new(&root.path) == private
                && root.access == crate::workspace::WorkspaceFolderAccess::ReadWrite
        }));
        let standalone = session_working_dirs_response(&project, &[], None);
        assert!(standalone.workspace_folder_roots.is_empty());
        assert!(serde_json::to_value(standalone)
            .unwrap()
            .get("workspaceFolderRoots")
            .is_none());

        assert!(selected
            .workspace_context
            .unwrap()
            .effective_folder_policy()
            .roots
            .iter()
            .any(|root| std::path::Path::new(&root.path) == private));
        assert!(!sibling
            .workspace_context
            .unwrap()
            .effective_folder_policy()
            .roots
            .iter()
            .any(|root| std::path::Path::new(&root.path) == private));
    }

    #[test]
    fn adding_an_existing_workspace_root_does_not_upgrade_its_access() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let reference = root.path().join("reference");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&reference).unwrap();
        let session = Session {
            workspace_context: Some(crate::workspace::WorkspaceSessionContext {
                workspace_id: "workspace".into(),
                workspace_name: "Workspace".into(),
                instructions: None,
                primary_working_folder: project.to_string_lossy().to_string(),
                folders: Vec::new(),
                product_output_folders: Vec::new(),
                folder_policy: crate::workspace::WorkspaceFolderPolicy {
                    roots: vec![
                        crate::workspace::WorkspaceFolderPolicyRoot {
                            path: project.to_string_lossy().to_string(),
                            access: crate::workspace::WorkspaceFolderAccess::ReadWrite,
                        },
                        crate::workspace::WorkspaceFolderPolicyRoot {
                            path: reference.to_string_lossy().to_string(),
                            access: crate::workspace::WorkspaceFolderAccess::Read,
                        },
                    ],
                },
            }),
            ..Session::default()
        };

        let updated = session
            .workspace_context_with_added_root(&reference)
            .unwrap();

        let response = session_working_dirs_response(&project, &[], Some(&updated));
        assert_eq!(
            response.workspace_folder_roots,
            updated.effective_folder_policy().roots
        );

        assert_eq!(
            updated
                .effective_folder_policy()
                .roots
                .iter()
                .find(|root| std::path::Path::new(&root.path) == reference)
                .unwrap()
                .access,
            crate::workspace::WorkspaceFolderAccess::Read
        );
    }
}
