//! Message read/write/paging/search and conversation replace/truncate: the
//! session transcript's storage layer, independent of session metadata,
//! tool operations, artifacts, or the library/summary side stores.
//!
//! Extracted from `crate::session::session_manager` in a behavior-preserving
//! modularization (see `docs/logs/session/2026-08-22-modularize-session-manager.md`).
//! Kept as one file despite exceeding the ~400-line seam-size guideline:
//! `add_message`/`upsert_message_in_tx` share near-identical bodies that must
//! not be pulled apart into separate files (that would manufacture copy-drift
//! risk for the next maintainer, per the hazard catalog). `pub(super)` on
//! most methods matches their pre-extraction (private, same-module)
//! visibility; `replace_conversation` stays `pub` (external callers reach it
//! through `SessionManager::replace_conversation`, itself unchanged).

use super::{
    role_to_string, SessionMessagePage, SessionMessageSearchMatch, SessionMessageSearchResults,
    SessionStorage, MAX_SESSION_MESSAGE_PAGE_LIMIT,
};
use crate::conversation::message::{Message, MessageContent};
use crate::conversation::Conversation;
use anyhow::Result;
use gosling_providers::conversation::token_usage::Usage;
use rmcp::model::Role;
use sqlx::Sqlite;
use std::collections::{HashMap, HashSet};

const SEARCH_SNIPPET_CHARS: usize = 500;
const SEARCH_SNIPPET_LEADING_CONTEXT_CHARS: usize = 160;

fn relevant_search_snippet(text: &str, query: &str) -> String {
    // Redact before windowing: the window offset is derived from the caller's
    // query, so cutting raw text first lets a window that opens inside a secret
    // drop the key the patterns anchor on.
    let text = &crate::session::handoff::redact_session_history_for_agent(text, usize::MAX);
    let lowered = text.to_ascii_lowercase();
    let query = query.to_lowercase();
    let match_byte = lowered.find(&query).or_else(|| {
        query
            .split_whitespace()
            .filter_map(|term| lowered.find(term))
            .min()
    });
    let match_char = match_byte
        .and_then(|index| lowered.get(..index))
        .map(|prefix| prefix.chars().count())
        .unwrap_or(0);
    text.chars()
        .skip(match_char.saturating_sub(SEARCH_SNIPPET_LEADING_CONTEXT_CHARS))
        .take(SEARCH_SNIPPET_CHARS)
        .collect()
}

/// Moves each tool-call summary to just after the message it stands in for.
/// Summaries finish after the turn's reply is saved, so ledger order alone
/// would show the model old tool results as if they followed that reply.
fn place_tool_summaries(messages: Vec<Message>) -> Vec<Message> {
    let known: HashSet<String> = messages.iter().filter_map(|m| m.id.clone()).collect();
    let mut summaries: HashMap<String, Vec<Message>> = HashMap::new();
    let mut ordered = Vec::with_capacity(messages.len());
    for message in messages {
        match message.metadata.summarizes_message_id.clone() {
            Some(anchor) if known.contains(&anchor) && message.id.as_ref() != Some(&anchor) => {
                summaries.entry(anchor).or_default().push(message);
            }
            _ => ordered.push(message),
        }
    }
    if summaries.is_empty() {
        return ordered;
    }
    let mut placed = Vec::with_capacity(known.len());
    for message in ordered {
        let own = message.id.as_ref().and_then(|id| summaries.remove(id));
        placed.push(message);
        placed.extend(own.into_iter().flatten());
    }
    // Only an anchor that is itself a moved summary is left; never drop it.
    placed.extend(summaries.into_values().flatten());
    placed
}

impl SessionStorage {
    /// Appends can reuse the previous rollup as a prefix. An edit inside
    /// that prefix invalidates its cursor and every fact derived from it.
    pub(super) async fn invalidate_edited_summary(
        tx: &mut sqlx::Transaction<'_, Sqlite>,
        session_id: &str,
        row_id: i64,
    ) -> Result<()> {
        let removed = sqlx::query(
            "DELETE FROM session_summaries WHERE session_id = ? AND covered_through_row_id >= ?",
        )
        .bind(session_id)
        .bind(row_id)
        .execute(&mut **tx)
        .await?;
        if removed.rows_affected() != 0 {
            sqlx::query("DELETE FROM session_summary_facts WHERE session_id = ?")
                .bind(session_id)
                .execute(&mut **tx)
                .await?;
        }
        Ok(())
    }

    async fn stale_open_plan_if_affected_in_tx(
        tx: &mut sqlx::Transaction<'_, Sqlite>,
        session_id: &str,
        affected: bool,
        reason: &str,
    ) -> Result<bool> {
        if !affected {
            return Ok(false);
        }
        Ok(Self::stale_open_plan_in_tx(tx, session_id, reason).await?)
    }

    async fn stale_open_plan_if_source_changed_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, Sqlite>,
        session_id: &str,
        source_binding: Option<(Option<i64>, String)>,
        affected_row_id: i64,
        reason: &str,
    ) -> Result<bool> {
        let Some((Some(boundary), expected_hash)) = source_binding else {
            return Ok(false);
        };
        if affected_row_id > boundary {
            return Ok(false);
        }
        let (_, current_hash) = self.current_source_hash_in_tx(tx, session_id).await?;
        if current_hash == expected_hash {
            return Ok(false);
        }
        Ok(Self::stale_open_plan_in_tx(tx, session_id, reason).await?)
    }

    pub(super) async fn publish_stale_plan_update(&self, session_id: &str, staled: bool) {
        if !staled {
            return;
        }
        match self.plan_snapshot(session_id).await {
            Ok(Some(snapshot)) => self.publish_plan_update(&snapshot),
            Ok(None) => {}
            Err(error) => tracing::warn!(
                session.id = session_id,
                plan.error = %error,
                "plan was staled but its post-commit update could not be published"
            ),
        }
    }

    async fn reset_current_usage_in_tx(
        tx: &mut sqlx::Transaction<'_, Sqlite>,
        session_id: &str,
    ) -> Result<()> {
        sqlx::query(
            r#"
            UPDATE sessions
            SET total_tokens = NULL,
                input_tokens = NULL,
                output_tokens = NULL,
                cache_read_tokens = NULL,
                cache_write_tokens = NULL,
                context_usage_estimated = FALSE,
                last_request_tokens = NULL
            WHERE id = ?
            "#,
        )
        .bind(session_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub(super) async fn get_conversation(&self, session_id: &str) -> Result<Conversation> {
        let pool = self.pool().await?;
        let rows = sqlx::query_as::<_, (String, String, i64, Option<String>, Option<String>)>(
            // Compaction inserts a new summary before retained messages with older
            // creation times. Ledger order preserves that context root and its tool pairs.
            "SELECT role, content_json, created_timestamp, metadata_json, message_id FROM messages WHERE session_id = ? ORDER BY id",
        )
            .bind(session_id)
            .fetch_all(pool)
            .await?;

        let mut messages = Vec::new();
        for (role_str, content_json, created_timestamp, metadata_json, message_id) in
            rows.into_iter()
        {
            let role = match role_str.as_str() {
                "user" => Role::User,
                "assistant" => Role::Assistant,
                _ => continue,
            };

            let content = serde_json::from_str(&content_json)?;
            let metadata = metadata_json
                .and_then(|json| serde_json::from_str(&json).ok())
                .unwrap_or_default();

            let mut message = Message::new(role, created_timestamp, content);
            message.metadata = metadata;
            if let Some(id) = message_id {
                message = message.with_id(id);
            }
            messages.push(message);
        }

        Ok(Conversation::new_unvalidated(place_tool_summaries(
            messages,
        )))
    }

    pub(super) async fn get_conversation_in_tx(
        tx: &mut sqlx::Transaction<'_, Sqlite>,
        session_id: &str,
    ) -> Result<Conversation> {
        let rows = sqlx::query_as::<_, (String, String, i64, Option<String>, Option<String>)>(
            "SELECT role, content_json, created_timestamp, metadata_json, message_id FROM messages WHERE session_id = ? ORDER BY id",
        )
        .bind(session_id)
        .fetch_all(&mut **tx)
        .await?;
        let messages = rows
            .into_iter()
            .map(|(role, content, created, metadata, message_id)| {
                Self::row_to_message(role, content, created, metadata, message_id)
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect();
        Ok(Conversation::new_unvalidated(place_tool_summaries(
            messages,
        )))
    }

    pub(super) fn row_to_message(
        role_str: String,
        content_json: String,
        created_timestamp: i64,
        metadata_json: Option<String>,
        message_id: Option<String>,
    ) -> Result<Option<Message>> {
        let role = match role_str.as_str() {
            "user" => Role::User,
            "assistant" => Role::Assistant,
            _ => return Ok(None),
        };
        let content = serde_json::from_str(&content_json)?;
        let metadata = metadata_json
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        let mut message = Message::new(role, created_timestamp, content);
        message.metadata = metadata;
        if let Some(id) = message_id {
            message = message.with_id(id);
        }
        Ok(Some(message))
    }

    pub(super) async fn get_message_page_rows(
        &self,
        session_id: &str,
        before_row_id: Option<i64>,
        limit: usize,
    ) -> Result<Vec<(i64, Message)>> {
        let pool = self.pool().await?;
        let page_limit = limit.clamp(1, MAX_SESSION_MESSAGE_PAGE_LIMIT);
        let rows = if let Some(before_row_id) = before_row_id {
            sqlx::query_as::<_, (i64, String, String, i64, Option<String>, Option<String>)>(
                    "SELECT id, role, content_json, created_timestamp, metadata_json, message_id FROM messages WHERE session_id = ? AND id < ? ORDER BY id DESC LIMIT ?",
                )
                .bind(session_id)
                .bind(before_row_id)
                .bind((page_limit + 1) as i64)
                .fetch_all(pool)
                .await?
        } else {
            sqlx::query_as::<_, (i64, String, String, i64, Option<String>, Option<String>)>(
                    "SELECT id, role, content_json, created_timestamp, metadata_json, message_id FROM messages WHERE session_id = ? ORDER BY id DESC LIMIT ?",
                )
                .bind(session_id)
                .bind((page_limit + 1) as i64)
                .fetch_all(pool)
                .await?
        };

        let mut messages = Vec::new();
        for (row_id, role, content_json, created, metadata_json, message_id) in rows {
            if let Some(message) =
                Self::row_to_message(role, content_json, created, metadata_json, message_id)?
            {
                messages.push((row_id, message));
            }
        }
        Ok(messages)
    }

    pub(super) async fn get_session_message_page(
        &self,
        session_id: &str,
        before_cursor: Option<&str>,
        limit: usize,
    ) -> Result<SessionMessagePage> {
        let before_row_id = before_cursor
            .map(|cursor| cursor.parse::<i64>())
            .transpose()
            .map_err(|_| anyhow::anyhow!("Invalid before cursor"))?;
        let page_limit = limit.clamp(1, MAX_SESSION_MESSAGE_PAGE_LIMIT);
        let total_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE session_id = ?")
                .bind(session_id)
                .fetch_one(self.pool().await?)
                .await?;
        let mut rows = self
            .get_message_page_rows(session_id, before_row_id, page_limit)
            .await?;
        let has_more = rows.len() > page_limit;
        if has_more {
            rows.truncate(page_limit);
        }
        rows.reverse();

        let oldest_row_id = rows.first().map(|(row_id, _)| *row_id);
        let newest_row_id = rows.last().map(|(row_id, _)| *row_id);
        let next_before_cursor = if has_more {
            oldest_row_id.map(|row_id| row_id.to_string())
        } else {
            None
        };
        Ok(SessionMessagePage {
            messages: rows.into_iter().map(|(_, message)| message).collect(),
            next_before_cursor,
            total_count: total_count as usize,
            oldest_row_id,
            newest_row_id,
        })
    }

    pub(super) async fn get_session_tail_page(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<SessionMessagePage> {
        let mut page_limit = limit.clamp(1, MAX_SESSION_MESSAGE_PAGE_LIMIT);
        loop {
            let page = self
                .get_session_message_page(session_id, None, page_limit)
                .await?;
            if !has_orphaned_tool_responses(&page.messages)
                || page_limit >= MAX_SESSION_MESSAGE_PAGE_LIMIT
                || page.messages.len() >= page.total_count
            {
                return Ok(page);
            }
            page_limit = (page_limit * 2).min(MAX_SESSION_MESSAGE_PAGE_LIMIT);
        }
    }

    pub(super) async fn get_session_tail_rows(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<(Vec<(i64, Message)>, usize)> {
        let page_limit = limit.clamp(1, MAX_SESSION_MESSAGE_PAGE_LIMIT);
        let total_count =
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM messages WHERE session_id = ?")
                .bind(session_id)
                .fetch_one(self.pool().await?)
                .await? as usize;
        let mut rows = self
            .get_message_page_rows(session_id, None, page_limit)
            .await?;
        rows.truncate(page_limit);
        rows.reverse();
        Ok((rows, total_count))
    }

    pub(super) async fn get_session_message_rows_between(
        &self,
        session_id: &str,
        after_row_id: i64,
        before_row_id: i64,
        limit: usize,
    ) -> Result<Vec<(i64, Message)>> {
        let page_limit = limit.clamp(1, MAX_SESSION_MESSAGE_PAGE_LIMIT);
        let rows = sqlx::query_as::<_, (i64, String, String, i64, Option<String>, Option<String>)>(
            "SELECT id, role, content_json, created_timestamp, metadata_json, message_id FROM messages WHERE session_id = ? AND id > ? AND id < ? ORDER BY id ASC LIMIT ?",
        )
        .bind(session_id)
        .bind(after_row_id)
        .bind(before_row_id)
        .bind(page_limit as i64)
        .fetch_all(self.pool().await?)
        .await?;

        let mut messages = Vec::new();
        for (row_id, role, content_json, created, metadata_json, message_id) in rows {
            if let Some(message) =
                Self::row_to_message(role, content_json, created, metadata_json, message_id)?
            {
                messages.push((row_id, message));
            }
        }
        Ok(messages)
    }

    pub(super) async fn get_session_message_window(
        &self,
        session_id: &str,
        message_id: &str,
        before: usize,
        after: usize,
    ) -> Result<Vec<Message>> {
        let pool = self.pool().await?;
        let Some((center_row_id,)) = sqlx::query_as::<_, (i64,)>(
            "SELECT id FROM messages WHERE session_id = ? AND message_id = ? ORDER BY id LIMIT 1",
        )
        .bind(session_id)
        .bind(message_id)
        .fetch_optional(pool)
        .await?
        else {
            return Ok(Vec::new());
        };

        let before = before.min(MAX_SESSION_MESSAGE_PAGE_LIMIT.saturating_sub(1));
        let after = after.min(MAX_SESSION_MESSAGE_PAGE_LIMIT.saturating_sub(1));
        let mut leading =
            sqlx::query_as::<_, (i64, String, String, i64, Option<String>, Option<String>)>(
                "SELECT id, role, content_json, created_timestamp, metadata_json, message_id \
             FROM messages WHERE session_id = ? AND id <= ? ORDER BY id DESC LIMIT ?",
            )
            .bind(session_id)
            .bind(center_row_id)
            .bind((before + 1) as i64)
            .fetch_all(pool)
            .await?;
        leading.reverse();
        let trailing =
            sqlx::query_as::<_, (i64, String, String, i64, Option<String>, Option<String>)>(
                "SELECT id, role, content_json, created_timestamp, metadata_json, message_id \
             FROM messages WHERE session_id = ? AND id > ? ORDER BY id ASC LIMIT ?",
            )
            .bind(session_id)
            .bind(center_row_id)
            .bind(after as i64)
            .fetch_all(pool)
            .await?;
        leading.extend(trailing);

        let mut messages = Vec::with_capacity(leading.len());
        for (_row_id, role, content_json, created, metadata_json, stored_message_id) in leading {
            if let Some(message) = Self::row_to_message(
                role,
                content_json,
                created,
                metadata_json,
                stored_message_id,
            )? {
                messages.push(message);
            }
        }
        Ok(messages)
    }

    pub(super) async fn search_session_messages(
        &self,
        session_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<SessionMessageSearchResults> {
        self.search_session_messages_scoped(session_id, query, limit, false)
            .await
    }

    pub(super) async fn search_session_messages_before_current_turn(
        &self,
        session_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<SessionMessageSearchResults> {
        self.search_session_messages_scoped(session_id, query, limit, true)
            .await
    }

    async fn search_session_messages_scoped(
        &self,
        session_id: &str,
        query: &str,
        limit: usize,
        exclude_current_turn: bool,
    ) -> Result<SessionMessageSearchResults> {
        let terms = super::session_listing::keyword_terms(Some(query))?;
        if terms.is_empty() {
            return Ok(SessionMessageSearchResults {
                matches: Vec::new(),
                total_matches: 0,
            });
        }

        let mut sql = String::from(
            r#"
            SELECT id, message_id, role, content_json, created_timestamp
            FROM messages
            WHERE session_id = ?
            "#,
        );
        if exclude_current_turn {
            sql.push_str(
                " AND id < COALESCE((SELECT MAX(current_turn.id) FROM messages current_turn \
                 WHERE current_turn.session_id = ? AND current_turn.role = 'user' \
                 AND COALESCE(json_extract(current_turn.metadata_json, '$.steer'), 0) = 0 \
                 AND EXISTS (SELECT 1 FROM json_each(current_turn.content_json) WHERE json_extract(value, '$.type') = 'text') \
                 AND NOT EXISTS (SELECT 1 FROM json_each(current_turn.content_json) WHERE json_extract(value, '$.type') = 'toolResponse')), 0)",
            );
        }
        sql.push_str(
            r#"
              AND EXISTS (
                SELECT 1
                FROM json_each(content_json)
                WHERE json_extract(value, '$.type') = 'text'
                  AND (
            "#,
        );
        for idx in 0..terms.len() {
            if idx > 0 {
                sql.push_str(" OR ");
            }
            sql.push_str("instr(LOWER(json_extract(value, '$.text')), ?) > 0");
        }
        sql.push_str(")) ORDER BY id DESC LIMIT ?");

        let mut q =
            sqlx::query_as::<_, (i64, Option<String>, String, String, i64)>(&sql).bind(session_id);
        if exclude_current_turn {
            q = q.bind(session_id);
        }
        for term in &terms {
            q = q.bind(term);
        }
        q = q.bind(limit.clamp(1, MAX_SESSION_MESSAGE_PAGE_LIMIT) as i64);
        let rows = q.fetch_all(self.pool().await?).await?;

        let mut matches = Vec::new();
        for (row_id, message_id, role, content_json, created) in rows {
            let content: Vec<MessageContent> = serde_json::from_str(&content_json)?;
            let text = content
                .iter()
                .filter_map(|content| content.as_text())
                .collect::<Vec<_>>()
                .join("\n");
            matches.push(SessionMessageSearchMatch {
                row_id,
                message_id,
                role,
                snippet: relevant_search_snippet(&text, query),
                created,
                before_cursor: Some((row_id + 1).to_string()),
            });
        }
        let total_matches = matches.len();
        Ok(SessionMessageSearchResults {
            matches,
            total_matches,
        })
    }

    pub(super) async fn add_message(&self, session_id: &str, message: &Message) -> Result<()> {
        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        self.ensure_turn_write_in_tx(&mut tx, session_id).await?;

        let metadata_json = serde_json::to_string(&message.metadata)?;

        let message_id = message
            .id
            .clone()
            .unwrap_or_else(|| format!("msg_{}_{}", session_id, uuid::Uuid::new_v4()));

        if message_id.starts_with("client_") {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE session_id = ? AND message_id = ?)",
            )
            .bind(session_id)
            .bind(&message_id)
            .fetch_one(&mut *tx)
            .await?;
            anyhow::ensure!(
                !exists,
                "Client message ID already exists in this conversation"
            );
        }

        sqlx::query(
            r#"
            INSERT INTO messages (message_id, session_id, role, content_json, created_timestamp, metadata_json)
            VALUES (?, ?, ?, ?, ?, ?)
        "#,
        )
        .bind(message_id)
        .bind(session_id)
        .bind(role_to_string(&message.role))
        .bind(serde_json::to_string(&message.content)?)
        .bind(message.created)
        .bind(metadata_json)
        .execute(&mut *tx)
        .await
        .map_err(super::missing_session_as_not_found)?;

        sqlx::query("UPDATE sessions SET updated_at = datetime('now') WHERE id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await?;

        sqlx::query("UPDATE session_summaries SET status = 'stale', updated_at = datetime('now') WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await?;

        Self::discover_message_artifacts_in_tx(&mut tx, session_id, message).await?;

        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn upsert_message(&self, session_id: &str, message: &Message) -> Result<()> {
        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        self.ensure_turn_write_in_tx(&mut tx, session_id).await?;

        let plan_staled = self
            .upsert_message_in_tx(&mut tx, session_id, message)
            .await?;

        tx.commit().await?;
        self.publish_stale_plan_update(session_id, plan_staled)
            .await;
        Ok(())
    }

    pub(super) async fn upsert_message_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, Sqlite>,
        session_id: &str,
        message: &Message,
    ) -> Result<bool> {
        let role = role_to_string(&message.role);
        let content_json = serde_json::to_string(&message.content)?;
        let metadata_json = serde_json::to_string(&message.metadata)?;
        let mut updated = false;
        let mut updated_row_id: Option<i64> = None;
        let source_binding = Self::open_plan_source_binding_in_tx(tx, session_id).await?;

        if let Some(message_id) = message.id.as_deref() {
            updated_row_id = sqlx::query_scalar(
                "SELECT id FROM messages WHERE session_id = ? AND message_id = ?
                 AND (role IS NOT ? OR content_json IS NOT ? OR created_timestamp IS NOT ? OR metadata_json IS NOT ?)
                 ORDER BY id LIMIT 1",
            )
            .bind(session_id)
            .bind(message_id)
            .bind(role)
            .bind(&content_json)
            .bind(message.created)
            .bind(&metadata_json)
            .fetch_optional(&mut **tx)
            .await?;
            let result = sqlx::query(
                r#"
                UPDATE messages
                SET role = ?, content_json = ?, created_timestamp = ?, metadata_json = ?
                WHERE session_id = ? AND message_id = ?
            "#,
            )
            .bind(role)
            .bind(&content_json)
            .bind(message.created)
            .bind(&metadata_json)
            .bind(session_id)
            .bind(message_id)
            .execute(&mut **tx)
            .await?;
            updated = result.rows_affected() > 0;
        }

        if !updated {
            let message_id = message
                .id
                .clone()
                .unwrap_or_else(|| format!("msg_{}_{}", session_id, uuid::Uuid::new_v4()));
            sqlx::query(
                r#"
                INSERT INTO messages (message_id, session_id, role, content_json, created_timestamp, metadata_json)
                VALUES (?, ?, ?, ?, ?, ?)
            "#,
            )
            .bind(message_id)
            .bind(session_id)
            .bind(role)
            .bind(content_json)
            .bind(message.created)
            .bind(metadata_json)
            .execute(&mut **tx)
            .await
            .map_err(super::missing_session_as_not_found)?;
        }

        sqlx::query("UPDATE sessions SET updated_at = datetime('now') WHERE id = ?")
            .bind(session_id)
            .execute(&mut **tx)
            .await?;

        if !updated {
            sqlx::query("UPDATE session_summaries SET status = 'stale', updated_at = datetime('now') WHERE session_id = ?")
                .bind(session_id)
                .execute(&mut **tx)
                .await?;
        }

        Self::discover_message_artifacts_in_tx(tx, session_id, message).await?;

        let plan_staled = match updated_row_id {
            Some(row_id) => {
                Self::invalidate_edited_summary(tx, session_id, row_id).await?;
                self.stale_open_plan_if_source_changed_in_tx(
                    tx,
                    session_id,
                    source_binding,
                    row_id,
                    "a message at or before the plan source boundary was edited",
                )
                .await?
            }
            None => false,
        };

        Ok(plan_staled)
    }

    pub(super) async fn replace_conversation_in_tx(
        tx: &mut sqlx::Transaction<'_, Sqlite>,
        session_id: &str,
        conversation: &Conversation,
    ) -> Result<()> {
        sqlx::query("DELETE FROM messages WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM session_summary_facts WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM session_summaries WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut **tx)
            .await?;

        for message in conversation.messages() {
            let metadata_json = serde_json::to_string(&message.metadata)?;

            let message_id = message
                .id
                .clone()
                .unwrap_or_else(|| format!("msg_{}_{}", session_id, uuid::Uuid::new_v4()));

            sqlx::query(
                r#"
            INSERT INTO messages (message_id, session_id, role, content_json, created_timestamp, metadata_json)
            VALUES (?, ?, ?, ?, ?, ?)
        "#,
            )
            .bind(message_id)
            .bind(session_id)
            .bind(role_to_string(&message.role))
            .bind(serde_json::to_string(&message.content)?)
            .bind(message.created)
            .bind(metadata_json)
            .execute(&mut **tx)
            .await?;
        }

        Ok(())
    }

    pub async fn replace_conversation(
        &self,
        session_id: &str,
        conversation: &Conversation,
    ) -> Result<()> {
        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        self.ensure_turn_write_in_tx(&mut tx, session_id).await?;
        let affected = match Self::open_plan_source_boundary_in_tx(&mut tx, session_id).await? {
            Some(boundary) => {
                sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM messages WHERE session_id = ? AND id <= ?)",
                )
                .bind(session_id)
                .bind(boundary)
                .fetch_one(&mut *tx)
                .await?
            }
            None => false,
        };
        let staled = Self::stale_open_plan_if_affected_in_tx(
            &mut tx,
            session_id,
            affected,
            "conversation history was cleared or edited",
        )
        .await?;
        sqlx::query("DELETE FROM session_compaction_revisions WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await?;
        Self::replace_conversation_in_tx(&mut tx, session_id, conversation).await?;
        tx.commit().await?;
        self.publish_stale_plan_update(session_id, staled).await;
        Ok(())
    }

    /// Like `replace_conversation`, but also applies a `sessions` usage
    /// update in the same transaction. Compaction call sites use this
    /// instead of a separate `replace_conversation` + `record_usage` pair so
    /// a crash between the two can't leave the messages table already
    /// reflecting the compacted conversation while `sessions.total_tokens`
    /// still reflects the pre-compaction one (see `record_usage_in_tx`).
    pub async fn replace_conversation_and_record_usage(
        &self,
        session_id: &str,
        conversation: &Conversation,
        current_usage: Usage,
        accumulated_delta: Usage,
        cost_delta: Option<f64>,
    ) -> Result<()> {
        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        self.ensure_turn_write_in_tx(&mut tx, session_id).await?;
        Self::ensure_compaction_allowed_in_tx(&mut tx, session_id).await?;
        let source_binding = Self::open_plan_source_binding_in_tx(&mut tx, session_id).await?;
        Self::replace_conversation_in_tx(&mut tx, session_id, conversation).await?;
        let plan_staled = if let Some((_, expected_hash)) = source_binding {
            let (_, current_hash) = self.current_source_hash_in_tx(&mut tx, session_id).await?;
            if current_hash != expected_hash {
                Self::stale_open_plan_in_tx(
                    &mut tx,
                    session_id,
                    "conversation compaction changed the plan source ledger",
                )
                .await?
            } else {
                false
            }
        } else {
            false
        };
        Self::record_usage_in_tx(
            &mut tx,
            session_id,
            current_usage,
            accumulated_delta,
            cost_delta,
        )
        .await?;
        tx.commit().await?;
        self.publish_stale_plan_update(session_id, plan_staled)
            .await;
        Ok(())
    }

    pub(super) async fn truncate_conversation(
        &self,
        session_id: &str,
        timestamp: i64,
    ) -> Result<()> {
        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        self.ensure_turn_write_in_tx(&mut tx, session_id).await?;
        let affected = match Self::open_plan_source_boundary_in_tx(&mut tx, session_id).await? {
            Some(boundary) => sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE session_id = ? AND created_timestamp >= ? AND id <= ?)",
            )
            .bind(session_id)
            .bind(timestamp)
            .bind(boundary)
            .fetch_one(&mut *tx)
            .await?,
            None => false,
        };
        let staled = Self::stale_open_plan_if_affected_in_tx(
            &mut tx,
            session_id,
            affected,
            "conversation history was truncated through the plan source boundary",
        )
        .await?;
        sqlx::query("DELETE FROM messages WHERE session_id = ? AND created_timestamp >= ?")
            .bind(session_id)
            .bind(timestamp)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM session_summary_facts WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM session_summaries WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await?;
        Self::reset_current_usage_in_tx(&mut tx, session_id).await?;

        tx.commit().await?;
        self.publish_stale_plan_update(session_id, staled).await;
        Ok(())
    }

    pub(super) async fn message_boundary_in_tx(
        tx: &mut sqlx::Transaction<'_, Sqlite>,
        session_id: &str,
        message_id: &str,
    ) -> Result<i64> {
        let rows = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM messages WHERE session_id = ? AND message_id = ? ORDER BY id LIMIT 2",
        )
        .bind(session_id)
        .bind(message_id)
        .fetch_all(&mut **tx)
        .await?;
        match rows.as_slice() {
            [id] => Ok(*id),
            [] => anyhow::bail!("Message is no longer present in this conversation"),
            _ => anyhow::bail!("Message ID is ambiguous in this conversation"),
        }
    }

    pub(super) async fn truncate_conversation_from_message(
        &self,
        session_id: &str,
        message_id: &str,
        exact: bool,
    ) -> Result<()> {
        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        self.ensure_turn_write_in_tx(&mut tx, session_id).await?;

        let boundary = if exact {
            Some(Self::message_boundary_in_tx(&mut tx, session_id, message_id).await?)
        } else {
            sqlx::query_scalar::<_, i64>(
                "SELECT id FROM messages WHERE session_id = ? AND message_id = ? ORDER BY id LIMIT 1",
            )
            .bind(session_id)
            .bind(message_id)
            .fetch_optional(&mut *tx)
            .await?
        };

        if let Some(boundary_id) = boundary {
            let affects_plan = match Self::open_plan_source_boundary_in_tx(&mut tx, session_id).await?
            {
                Some(plan_boundary) => sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM messages WHERE session_id = ? AND id >= ? AND id <= ?)",
                )
                .bind(session_id)
                .bind(boundary_id)
                .bind(plan_boundary)
                .fetch_one(&mut *tx)
                .await?,
                None => false,
            };
            let staled = Self::stale_open_plan_if_affected_in_tx(
                &mut tx,
                session_id,
                affects_plan,
                "conversation history was truncated through the plan source boundary",
            )
            .await?;
            sqlx::query("DELETE FROM messages WHERE session_id = ? AND id >= ?")
                .bind(session_id)
                .bind(boundary_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM session_summary_facts WHERE session_id = ?")
                .bind(session_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM session_summaries WHERE session_id = ?")
                .bind(session_id)
                .execute(&mut *tx)
                .await?;
            Self::reset_current_usage_in_tx(&mut tx, session_id).await?;
            tx.commit().await?;
            self.publish_stale_plan_update(session_id, staled).await;
            return Ok(());
        }

        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn truncate_conversation_after_message(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<()> {
        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        self.ensure_turn_write_in_tx(&mut tx, session_id).await?;

        let boundary = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM messages WHERE session_id = ? AND message_id = ? ORDER BY id LIMIT 1",
        )
        .bind(session_id)
        .bind(message_id)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(boundary_id) = boundary {
            let affects_plan = match Self::open_plan_source_boundary_in_tx(&mut tx, session_id).await?
            {
                Some(plan_boundary) => sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM messages WHERE session_id = ? AND id > ? AND id <= ?)",
                )
                .bind(session_id)
                .bind(boundary_id)
                .bind(plan_boundary)
                .fetch_one(&mut *tx)
                .await?,
                None => false,
            };
            let staled = Self::stale_open_plan_if_affected_in_tx(
                &mut tx,
                session_id,
                affects_plan,
                "conversation history was truncated through the plan source boundary",
            )
            .await?;
            sqlx::query("DELETE FROM messages WHERE session_id = ? AND id > ?")
                .bind(session_id)
                .bind(boundary_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM session_summary_facts WHERE session_id = ?")
                .bind(session_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM session_summaries WHERE session_id = ?")
                .bind(session_id)
                .execute(&mut *tx)
                .await?;
            Self::reset_current_usage_in_tx(&mut tx, session_id).await?;
            tx.commit().await?;
            self.publish_stale_plan_update(session_id, staled).await;
            return Ok(());
        }

        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn update_message_metadata<F>(
        &self,
        session_id: &str,
        message_id: &str,
        f: F,
    ) -> Result<()>
    where
        F: FnOnce(
            crate::conversation::message::MessageMetadata,
        ) -> crate::conversation::message::MessageMetadata,
    {
        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        self.ensure_turn_write_in_tx(&mut tx, session_id).await?;
        let source_binding = Self::open_plan_source_binding_in_tx(&mut tx, session_id).await?;

        // No-op when the row is gone: another writer (session truncation or
        // deletion from the desktop app) may race the background tasks that
        // patch metadata, and losing that race must not abort an agent turn.
        let Some((row_id, current_metadata_json)) = sqlx::query_as::<_, (i64, String)>(
            "SELECT id, metadata_json FROM messages WHERE message_id = ? AND session_id = ?",
        )
        .bind(message_id)
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(());
        };

        let current_metadata: crate::conversation::message::MessageMetadata =
            serde_json::from_str(&current_metadata_json)?;

        let new_metadata = f(current_metadata);
        let metadata_json = serde_json::to_string(&new_metadata)?;
        if metadata_json != current_metadata_json {
            Self::invalidate_edited_summary(&mut tx, session_id, row_id).await?;
        }

        sqlx::query(
            "UPDATE messages SET metadata_json = ? WHERE message_id = ? AND session_id = ?",
        )
        .bind(metadata_json)
        .bind(message_id)
        .bind(session_id)
        .execute(&mut *tx)
        .await?;

        let plan_staled = self
            .stale_open_plan_if_source_changed_in_tx(
                &mut tx,
                session_id,
                source_binding,
                row_id,
                "message visibility at or before the plan source boundary changed",
            )
            .await?;
        tx.commit().await?;
        self.publish_stale_plan_update(session_id, plan_staled)
            .await;

        Ok(())
    }

    /// Patch `tool_meta` on a specific `ToolRequest` within a stored message's
    /// `content_json`. Finds the row(s) with matching `message_id`, scans each
    /// row's content for a `ToolRequest` with the given `tool_call_id`, and
    /// merges `patch` into its `tool_meta`. Uses `BEGIN IMMEDIATE` so
    /// concurrent writers serialize correctly.
    pub(super) async fn update_tool_request_meta(
        &self,
        session_id: &str,
        message_id: &str,
        tool_call_id: &str,
        patch: serde_json::Value,
    ) -> Result<()> {
        use crate::conversation::message::MessageContent;

        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        self.ensure_turn_write_in_tx(&mut tx, session_id).await?;
        let source_binding = Self::open_plan_source_binding_in_tx(&mut tx, session_id).await?;

        let rows = sqlx::query_as::<_, (i64, String)>(
            "SELECT id, content_json FROM messages \
             WHERE session_id = ? AND message_id = ? \
             ORDER BY id ASC",
        )
        .bind(session_id)
        .bind(message_id)
        .fetch_all(&mut *tx)
        .await?;

        for (row_id, content_json) in rows {
            let mut content: Vec<MessageContent> = serde_json::from_str(&content_json)?;
            let mut found = false;
            for block in &mut content {
                if let MessageContent::ToolRequest(tr) = block {
                    if tr.id == tool_call_id {
                        tr.tool_meta = Some(merge_tool_meta(tr.tool_meta.take(), &patch));
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                continue;
            }

            let updated_json = serde_json::to_string(&content)?;
            sqlx::query("UPDATE messages SET content_json = ? WHERE id = ?")
                .bind(updated_json)
                .bind(row_id)
                .execute(&mut *tx)
                .await?;
            let plan_staled = self
                .stale_open_plan_if_source_changed_in_tx(
                    &mut tx,
                    session_id,
                    source_binding,
                    row_id,
                    "tool metadata at or before the plan source boundary changed",
                )
                .await?;
            tx.commit().await?;
            self.publish_stale_plan_update(session_id, plan_staled)
                .await;
            return Ok(());
        }

        tx.commit().await?;
        Ok(())
    }
}

fn has_orphaned_tool_responses(messages: &[Message]) -> bool {
    let request_ids = messages
        .iter()
        .flat_map(|message| message.content.iter())
        .filter_map(|content| match content {
            MessageContent::ToolRequest(request) => Some(request.id.as_str()),
            _ => None,
        })
        .collect::<HashSet<_>>();

    messages
        .iter()
        .flat_map(|message| message.content.iter())
        .any(|content| match content {
            MessageContent::ToolResponse(response) => !request_ids.contains(response.id.as_str()),
            _ => false,
        })
}

/// Merge a JSON object `patch` into an existing optional object value,
/// preserving keys not present in the patch.
fn merge_tool_meta(
    existing: Option<serde_json::Value>,
    patch: &serde_json::Value,
) -> serde_json::Value {
    let mut base = match existing {
        Some(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    if let serde_json::Value::Object(patch_map) = patch {
        for (k, v) in patch_map {
            base.insert(k.clone(), v.clone());
        }
    }
    serde_json::Value::Object(base)
}
