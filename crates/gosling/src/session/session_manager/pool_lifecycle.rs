//! Session store construction and lazy first-use initialization: pool
//! creation with owner-only directory permissions, and the one-time
//! schema-create-or-migrate-then-legacy-import sequence gated behind a
//! `tokio::sync::OnceCell`.
//!
//! Extracted from `crate::session::session_manager` in a behavior-preserving
//! modularization (see `docs/logs/session/2026-08-22-modularize-session-manager.md`).
//! Orchestrates the schema (`schema.rs`), migrations (`migrations.rs`), and
//! legacy-import (`legacy_import.rs`) submodules extracted earlier in this
//! run — all reachable via `Self::` regardless of file, since those
//! functions are `pub(super)` (visible throughout `session_manager` and its
//! descendants, which includes this module). `new` and `create` stay `pub`
//! and `pool` stays `pub(crate)`, matching their pre-extraction visibility.

use super::{SessionStorage, DB_NAME, SESSIONS_FOLDER};
use anyhow::Result;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Pool, Sqlite};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use tracing::warn;

static FIRST_INIT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const INIT_LOCK_FILE: &str = ".sessions-init.lock";
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(unix)]
fn prepare_session_directory_with<F>(path: &Path, set_permissions: F) -> std::io::Result<()>
where
    F: FnOnce(&Path, fs::Permissions) -> std::io::Result<()>,
{
    use std::os::unix::fs::PermissionsExt;

    fs::create_dir_all(path)?;
    set_permissions(path, fs::Permissions::from_mode(0o700))
}

fn prepare_session_directory(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        prepare_session_directory_with(path, |directory, permissions| {
            fs::set_permissions(directory, permissions)
        })
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path)
    }
}

fn open_init_lock(session_dir: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(session_dir.join(INIT_LOCK_FILE))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        lock.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(lock)
}

async fn acquire_cross_process_init_lock(session_dir: PathBuf) -> Result<File> {
    tokio::task::spawn_blocking(move || {
        let lock = open_init_lock(&session_dir)?;
        fs2::FileExt::lock_exclusive(&lock)?;
        Ok::<File, std::io::Error>(lock)
    })
    .await
    .map_err(|error| anyhow::anyhow!("session database initialization lock task failed: {error}"))?
    .map_err(Into::into)
}

impl SessionStorage {
    fn create_pool(path: &Path) -> Pool<Sqlite> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .busy_timeout(std::time::Duration::from_secs(30))
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            // WAL + NORMAL is the standard pairing: commits skip the
            // per-commit WAL fsync (a large cost on macOS where fsync is
            // F_FULLFSYNC) while remaining corruption-safe; at most the last
            // commit is lost on power failure.
            .synchronous(sqlx::sqlite::SqliteSynchronous::Normal);

        SqlitePoolOptions::new().connect_lazy_with(options)
    }

    pub fn new(data_dir: PathBuf) -> Self {
        let session_dir = data_dir.join(SESSIONS_FOLDER);
        let db_path = session_dir.join(DB_NAME);
        let (plan_updates, _) = tokio::sync::broadcast::channel(128);
        Self {
            pool: Self::create_pool(&db_path),
            initialized: tokio::sync::OnceCell::new(),
            write_gate: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            session_dir,
            owner_id: uuid::Uuid::new_v4().to_string(),
            active_tool_operations: std::sync::Mutex::new(HashSet::new()),
            local_turn_claims: std::sync::Mutex::new(HashSet::new()),
            plan_updates,
            plan_source_hash_cache: std::sync::Mutex::new(std::collections::HashMap::new()),
            lease_releases_in_flight: tokio::sync::watch::channel(0).0,
        }
    }

    pub(crate) async fn acquire_write_guard(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.write_gate.clone().lock_owned().await
    }

    pub(crate) async fn pool(&self) -> Result<&Pool<Sqlite>> {
        self.initialized
            .get_or_try_init(|| async {
                // The in-process mutex orders ACP connections; the file lock
                // extends that ordering to concurrent Gosling processes before
                // SQLite switches WAL mode or creates/migrates the schema.
                let _init_guard = FIRST_INIT_LOCK.lock().await;
                prepare_session_directory(&self.session_dir).map_err(|error| {
                    anyhow::anyhow!(
                        "cannot secure session database directory {:?}: {error}",
                        self.session_dir
                    )
                })?;
                let _process_init_guard =
                    acquire_cross_process_init_lock(self.session_dir.clone()).await?;
                // Propagate probe failures (e.g. SQLITE_BUSY past the timeout
                // while another process holds the write lock). Treating an
                // error as "no schema" would stamp an existing older DB with
                // the current version and permanently skip its migrations.
                let schema_exists = sqlx::query_scalar::<_, bool>(
                    r#"SELECT EXISTS (SELECT name FROM sqlite_master WHERE type='table' AND name='schema_version')"#,
                )
                .fetch_one(&self.pool)
                .await?;

                if schema_exists {
                    Self::run_migrations(&self.pool, &self.session_dir.join(DB_NAME)).await?;
                } else {
                    Self::create_schema(&self.pool).await?;
                }

                // Gated independently of schema creation/migration above: on a
                // brand-new database `legacy_import_status` starts unmarked, so
                // if the process is killed mid-import the next startup retries
                // it rather than treating the (already-committed) schema as
                // proof the import also finished. Databases that predate this
                // marker get it backfilled as already-complete by migration 21
                // (see `apply_migration`), so upgrading installs never get
                // silently re-imported.
                if !Self::legacy_import_completed(&self.pool).await? {
                    // The completion marker used to be written even when the
                    // import failed, so anything that did not make it across
                    // was never retried and the failure survived only as a log
                    // line (DAT-GSL-005). A failed import now leaves the
                    // marker unset so the next start tries again.
                    match Self::import_legacy(&self.pool, &self.session_dir).await {
                        Ok(()) => Self::mark_legacy_import_complete(&self.pool).await?,
                        Err(e) => warn!(
                            "Failed to import some legacy sessions; will retry on next start: {}",
                            e
                        ),
                    }
                }
                if let Err(error) = Self::recover_interrupted_handoffs(&self.pool, None).await {
                    warn!(%error, "Could not reconcile interrupted handoffs during startup");
                }
                let Ok(compaction_policy) = super::CompactionHistoryPolicyV1::configured_result() else {
                    warn!("Skipping compaction history cleanup. Correct GOSLING_COMPACTION_HISTORY_POLICY and restart to resume cleanup.");
                    return Ok::<(), anyhow::Error>(());
                };
                let mut cleanup = self.pool.begin_with("BEGIN IMMEDIATE").await?;
                Self::reconcile_compaction_expiration_in_tx(
                    &mut cleanup,
                    &compaction_policy,
                )
                .await?;
                Self::cleanup_compaction_history_in_tx(&mut cleanup, &compaction_policy).await?;
                cleanup.commit().await?;
                Ok::<(), anyhow::Error>(())
            })
            .await?;
        Ok(&self.pool)
    }

    pub async fn create(session_dir: &Path) -> Result<Self> {
        let storage = Self::new(session_dir.to_path_buf());
        storage.pool().await?;
        Ok(storage)
    }

    /// Graceful-exit flush. Waits (bounded) for turn-lease releases that are
    /// still running, so the process does not exit and leave its lease rows
    /// behind, then moves the write-ahead log into `sessions.db` and closes
    /// the pool. Without this, everything a short-lived process wrote stayed
    /// in `sessions.db-wal`, and a copy of `sessions.db` alone had no schema.
    pub(crate) async fn shutdown(&self) {
        let mut releases = self.lease_releases_in_flight.subscribe();
        let _ = tokio::time::timeout(
            SHUTDOWN_GRACE,
            releases.wait_for(|in_flight| *in_flight == 0),
        )
        .await;
        if self.initialized.get().is_none() {
            return;
        }
        let flush = async {
            if let Err(error) = self.checkpoint_without_waiting().await {
                warn!("session store checkpoint on shutdown failed: {error}");
            }
            self.pool.close().await;
        };
        let _ = tokio::time::timeout(SHUTDOWN_GRACE, flush).await;
    }

    /// Another process may still be using the store; with no busy wait, a
    /// checkpoint it blocks copies what it can instead of stalling the exit.
    async fn checkpoint_without_waiting(&self) -> Result<()> {
        let mut connection = self.pool.acquire().await?;
        sqlx::query("PRAGMA busy_timeout = 0")
            .execute(&mut *connection)
            .await?;
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(&mut *connection)
            .await?;
        connection.close().await?;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn session_directory_permission_failure_is_returned() {
        let temp = tempfile::tempdir().unwrap();
        let error = prepare_session_directory_with(temp.path(), |_, _| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "simulated chmod failure",
            ))
        })
        .unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[tokio::test]
    async fn invalid_compaction_policy_skips_cleanup_without_blocking_sessions() {
        use crate::config::{
            paths::{Paths, RuntimePaths},
            Config,
        };

        let temp = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::new(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("state"),
        );
        Paths::scope(paths, async {
            Config::global()
                .set_param(
                    "GOSLING_COMPACTION_HISTORY_POLICY",
                    serde_json::json!({"typo": 1}),
                )
                .unwrap();
            assert!(super::super::CompactionHistoryPolicyV1::configured_result().is_err());
            let storage = SessionStorage::create(temp.path()).await.unwrap();
            let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
                .fetch_one(storage.pool().await.unwrap())
                .await
                .unwrap();
            assert_eq!(count, 0);
        })
        .await;
    }

    #[tokio::test]
    async fn initialization_lock_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let storage = SessionStorage::create(temp.path()).await.unwrap();
        let lock_path = storage.session_dir.join(INIT_LOCK_FILE);
        let mode = fs::metadata(lock_path).unwrap().permissions().mode() & 0o777;

        assert_eq!(mode, 0o600);
    }
}
