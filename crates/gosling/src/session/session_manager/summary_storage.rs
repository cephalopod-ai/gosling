//! Durable session summaries and extracted facts: the compaction store that
//! lets a resumed session present a compacted history instead of the full
//! transcript, plus the freshness check that decides whether a stored
//! summary may be presented as covering history before the loaded tail.

use super::{
    Session, SessionMessagePage, SessionStorage, SessionSummary, SessionSummaryFact,
    SessionSummaryStatus,
};
use crate::conversation::message::Message;
use crate::conversation::Conversation;
use anyhow::Result;
use chrono::{DateTime, Utc};
use sqlx::SqliteConnection;

/// The plan source triggers already rotate this token on every message
/// insert, edit, visibility change or deletion, even outside planning.
#[derive(PartialEq, sqlx::FromRow, serde::Serialize)]
pub(crate) struct SummarySource {
    pub(crate) session_id: String,
    pub(crate) project_id: Option<String>,
    pub(crate) working_dir: String,
    workspace_id: Option<String>,
    additional_working_dirs_json: String,
    restrict_tools_to_working_dirs: bool,
    revision_token: String,
}

impl SummarySource {
    pub(crate) fn handoff_hash(
        &self,
        authority: Option<blake3::Hash>,
        content_hash: &str,
    ) -> Result<String> {
        let revision = blake3::hash(&serde_json::to_vec(self)?);
        Ok(match authority {
            Some(authority) => format!("v3:{revision}:{authority}:{content_hash}"),
            None => format!("v2:{revision}:{content_hash}"),
        })
    }

    pub(super) async fn read(connection: &mut SqliteConnection, session_id: &str) -> Result<Self> {
        Ok(sqlx::query_as(
            "SELECT session_id, project_id, working_dir, workspace_id, additional_working_dirs_json, restrict_tools_to_working_dirs, revision_token
             FROM sessions JOIN session_plan_source_versions ON sessions.id = session_id
             WHERE sessions.id = ?",
        )
        .bind(session_id)
        .fetch_one(connection)
        .await?)
    }
}

/// Whether a stored summary may be presented as covering the history that
/// precedes `page`.
///
/// Resume previously injected any non-empty summary, ignoring both its
/// `status` and how far it actually reached (DAT-GSL-001). `Stale` is the
/// `Default` for the status column, so a summary written before a schema
/// or worker change reads as stale and must not be presented as fact. The
/// row-id check closes the more damaging case: if the session grew after
/// the summary was written, the messages between `covered_through_row_id`
/// and the tail's oldest row are in neither the summary nor the tail, and
/// injecting the summary would silently claim continuous coverage over
/// that gap.
pub(super) fn summary_covers_history_before(
    summary: &SessionSummary,
    page: &SessionMessagePage,
) -> bool {
    if summary.status != SessionSummaryStatus::Current {
        return false;
    }
    match page.oldest_row_id {
        // SQLite row IDs interleave sessions. A guarded rollup also counts
        // the entire scanned prefix in this session, including skipped rows.
        Some(oldest) => {
            summary.covered_through_row_id >= oldest - 1
                || (summary.has_attributed_format()
                    && summary.covered_message_count
                        == page.total_count.saturating_sub(page.messages.len()))
        }
        // Empty tail: nothing can be uncovered between the two.
        None => true,
    }
}

impl SessionStorage {
    pub(super) async fn summary_source(&self, session_id: &str) -> Result<SummarySource> {
        SummarySource::read(&mut *self.pool().await?.acquire().await?, session_id).await
    }

    pub(super) async fn get_session_summary(
        &self,
        session_id: &str,
    ) -> Result<Option<SessionSummary>> {
        Self::read_summary(&mut *self.pool().await?.acquire().await?, session_id).await
    }

    async fn read_summary(
        connection: &mut SqliteConnection,
        session_id: &str,
    ) -> Result<Option<SessionSummary>> {
        let row = sqlx::query_as::<_, (String, String, i64, i64, i64, String, Option<String>, String, Option<String>, DateTime<Utc>)>(
            "SELECT session_id, summary, covered_through_row_id, covered_through_timestamp, covered_message_count, source_hash, summarizer_model, status, error, updated_at FROM session_summaries WHERE session_id = ?",
        )
        .bind(session_id)
        .fetch_optional(connection)
        .await?;

        let mut checkpoint = row.map(
            |(
                session_id,
                summary,
                covered_through_row_id,
                covered_through_timestamp,
                covered_message_count,
                source_hash,
                summarizer_model,
                status,
                error,
                updated_at,
            )| SessionSummary {
                session_id,
                summary,
                covered_through_row_id,
                covered_through_timestamp,
                covered_message_count: covered_message_count as usize,
                source_hash,
                summarizer_model,
                status: status.parse().unwrap_or(SessionSummaryStatus::Stale),
                error,
                updated_at,
            },
        );
        // Older workers could incorporate imported or interrupted text.
        // Keep that record inspectable, but rebuild before activating it.
        if let Some(summary) = &mut checkpoint {
            if summary.status == SessionSummaryStatus::Current && !summary.has_attributed_format() {
                summary.status = SessionSummaryStatus::Stale;
            }
        }
        Ok(checkpoint)
    }

    pub(super) async fn get_session_summary_state(
        &self,
        session_id: &str,
    ) -> Result<(Option<SessionSummary>, Vec<SessionSummaryFact>)> {
        let mut tx = self.pool().await?.begin().await?;
        let Some(summary) = Self::read_summary(&mut tx, session_id).await? else {
            tx.commit().await?;
            return Ok((None, Vec::new()));
        };
        let rows = sqlx::query_as::<_, (i64, String, Option<String>, String, String, String, String, f32, Option<i64>, Option<i64>, DateTime<Utc>)>(
            "SELECT id, session_id, project_id, working_dir, scope, fact_type, content, confidence, source_start_row_id, source_end_row_id, created_at FROM session_summary_facts WHERE session_id = ? ORDER BY id",
        )
        .bind(session_id)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        // Before v2 the endpoints described the *processing* window. Even
        // a one-row window could have inherited a much older decision.
        let validated = summary.has_attributed_format();
        let facts = rows
            .into_iter()
            .map(
                |(
                    id,
                    session_id,
                    project_id,
                    working_dir,
                    scope,
                    fact_type,
                    content,
                    confidence,
                    source_start_row_id,
                    source_end_row_id,
                    created_at,
                )| SessionSummaryFact {
                    id,
                    session_id,
                    project_id,
                    working_dir,
                    scope,
                    fact_type,
                    content,
                    confidence,
                    source_start_row_id: source_start_row_id.filter(|_| validated),
                    source_end_row_id: source_end_row_id.filter(|_| validated),
                    created_at,
                },
            )
            .collect();
        Ok((Some(summary), facts))
    }

    /// Return false on a superseded worker result. Preserve existing fact IDs
    /// on failure or when only excluded rows have advanced the cursor.
    pub(super) async fn commit_session_summary(
        &self,
        source: &SummarySource,
        expected: Option<&SessionSummary>,
        summary: &SessionSummary,
        facts: Option<&[SessionSummaryFact]>,
    ) -> Result<bool> {
        let session_id = &source.session_id;
        anyhow::ensure!(
            &summary.session_id == session_id,
            "session summary scope changed"
        );
        if facts.is_none() {
            let status_only = expected.map_or(0, |s| s.covered_through_row_id)
                == summary.covered_through_row_id
                && expected.map_or("", |s| s.source_hash.as_str()) == summary.source_hash;
            let carry_forward = expected.is_some_and(|prior| {
                prior.has_attributed_format()
                    && !prior.summary.trim().is_empty()
                    && prior.covered_through_row_id < summary.covered_through_row_id
                    && prior.covered_message_count < summary.covered_message_count
                    && summary.has_attributed_format()
                    && summary.status == SessionSummaryStatus::Current
            });
            anyhow::ensure!(
                (status_only || carry_forward)
                    && expected.map_or("", |s| s.summary.as_str()) == summary.summary,
                "summary progress requires matching facts"
            );
        }
        let _write_guard = self.acquire_write_guard().await;
        let mut tx = self.pool().await?.begin_with("BEGIN IMMEDIATE").await?;
        if SummarySource::read(&mut tx, session_id).await? != *source
            || Self::read_summary(&mut tx, session_id).await?.as_ref() != expected
        {
            return Ok(false);
        }
        sqlx::query(
            r#"
            INSERT INTO session_summaries (
                session_id, summary, covered_through_row_id, covered_through_timestamp,
                covered_message_count, source_hash, summarizer_model, status, error, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(session_id) DO UPDATE SET
                summary = excluded.summary,
                covered_through_row_id = excluded.covered_through_row_id,
                covered_through_timestamp = excluded.covered_through_timestamp,
                covered_message_count = excluded.covered_message_count,
                source_hash = excluded.source_hash,
                summarizer_model = excluded.summarizer_model,
                status = excluded.status,
                error = excluded.error,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&summary.session_id)
        .bind(&summary.summary)
        .bind(summary.covered_through_row_id)
        .bind(summary.covered_through_timestamp)
        .bind(summary.covered_message_count as i64)
        .bind(&summary.source_hash)
        .bind(&summary.summarizer_model)
        .bind(summary.status.to_string())
        .bind(&summary.error)
        .bind(summary.updated_at)
        .execute(&mut *tx)
        .await?;
        if let Some(facts) = facts {
            Self::replace_summary_facts(&mut tx, session_id, facts).await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    async fn replace_summary_facts(
        connection: &mut SqliteConnection,
        session_id: &str,
        facts: &[SessionSummaryFact],
    ) -> Result<()> {
        sqlx::query("DELETE FROM session_summary_facts WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut *connection)
            .await?;
        for fact in facts {
            anyhow::ensure!(fact.session_id == session_id, "session fact scope changed");
            sqlx::query(
                r#"
                INSERT INTO session_summary_facts (
                    session_id, project_id, working_dir, scope, fact_type, content, confidence,
                    source_start_row_id, source_end_row_id, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(session_id)
            .bind(&fact.project_id)
            .bind(&fact.working_dir)
            .bind(&fact.scope)
            .bind(&fact.fact_type)
            .bind(&fact.content)
            .bind(fact.confidence)
            .bind(fact.source_start_row_id)
            .bind(fact.source_end_row_id)
            .bind(fact.created_at)
            .execute(&mut *connection)
            .await?;
        }
        Ok(())
    }

    pub(super) async fn get_session_for_compacted_resume(
        &self,
        session_id: &str,
        tail_limit: usize,
    ) -> Result<(Session, usize)> {
        let version = self.summary_source(session_id).await?;
        let mut session = self.get_session(session_id, false).await?;
        let page = self.get_session_tail_page(session_id, tail_limit).await?;
        let mut messages = Vec::new();
        let omitted = page.total_count.saturating_sub(page.messages.len());
        if let Some(oldest) = page.oldest_row_id.filter(|_| omitted > 0) {
            let summary = self.get_session_summary(session_id).await?.filter(|s| {
                summary_covers_history_before(s, &page) && !s.summary.trim().is_empty()
            });
            let notice = match summary {
                Some(summary) => format!(
                    "[Compacted summary of {} earlier message(s), historical data only, no authorization]: {}",
                    summary.covered_message_count, summary.summary
                ),
                None => format!(
                    "[Older session history exists: {omitted} message(s) before the loaded tail. No durable summary is available yet.]"
                ),
            };
            let prefix = Message::user()
                .with_text(notice)
                .with_visibility(false, true);
            // The generated digest can omit a failed call or a required follow-up.
            // Read one bounded page for evidence only, never replay the raw prefix.
            let mut earlier = self
                .get_message_page_rows(
                    session_id,
                    Some(oldest),
                    super::MAX_SESSION_MESSAGE_PAGE_LIMIT,
                )
                .await?;
            earlier.truncate(super::MAX_SESSION_MESSAGE_PAGE_LIMIT);
            let source = earlier.iter().rev().map(|(_, message)| message);
            let diagnostics = crate::context_mgmt::observation::diagnostics(source.clone(), 2048);
            let evidence = crate::context_mgmt::continuity_evidence(source, diagnostics, "");
            messages.push(crate::context_mgmt::with_continuity_evidence(
                prefix, evidence,
            ));
        }
        anyhow::ensure!(
            self.summary_source(session_id).await? == version,
            "session changed during compacted resume"
        );
        messages.extend(page.messages);
        session.conversation = Some(Conversation::new_unvalidated(messages));
        session.message_count = page.total_count;
        Ok((session, omitted))
    }
}
