//! THE SHORT-LIVED TOKENS A CODE FIX PUSHES WITH, WHERE THE HOST LETS ONEUPTIME MAKE ONE
//! (Node's `CodeRepositoryMintedTokens`, issue #8912).
//!
//! A Runner that pushes a fix's branch to a GitLab repository was handed the connection's
//! own token: long-lived, and as wide as the account it was made with - every project the
//! account reaches, and GitLab's whole API. Where GitLab lets it, OneUptime makes a
//! project access token for the run instead, with the connection's token, and hands the
//! Runner that:
//!
//! - on the one project the run works in, which is all a project access token can reach;
//! - with the `write_repository` scope alone, which pushes and pulls over Git and calls no
//!   API - OneUptime opens the run's merge request itself, as the connection's account, so
//!   the bot user GitLab makes for the token writes no merge request and revoking the token
//!   changes none;
//! - with the Developer role, which pushes to the branches the project does not protect;
//! - ending on its own at midnight UTC at least three hours from now, at most a day later
//!   ([`expiry`]), and revoked by OneUptime as soon as the run no longer needs it: when the
//!   Runner reports its end, or - when the Runner never says - once OneUptime sees the run
//!   ended or passed to another worker ([`MintedTokens::revoke_ended`], every minute).
//!
//! GitLab makes one only for the token of someone with the Maintainer or Owner role in the
//! project, with the `api` scope, and on GitLab.com only on Premium and Ultimate. Where it
//! refuses, the refusal is kept on the repository (`CodeRepository.mintedTokenRefusedAt`)
//! and the run falls back to the rule from before: its own Runner is handed the
//! connection's token, and a global Runner that is never handed one takes none of its
//! fixes.
//!
//! The token itself is never stored: a row keeps GitLab's id for it, its project and the
//! connection whose token revokes it.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use chrono::{DateTime, Duration, NaiveTime, TimeZone, Utc};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::connections::{read_connection, read_credentials, CodeRepositoryConnection};
use crate::hosts::gitlab::{GitLabApi, ProjectAccessTokenRequest};
use crate::hosts::http::{CodeHostHttpError, CodeHostHttpErrorKind, CodeHostTransport};
use crate::kind::CodeRepositoryType;
use crate::{millis_text, object, table, uuid_of};

/// The table the tokens are kept in.
pub const MINTED_TOKEN_TABLE: &str = "CodeRepositoryMintedToken";

/// The table repositories are kept in, which keeps GitLab's refusal.
const REPOSITORY_TABLE: &str = "CodeRepository";

/// The table runs are kept in.
const RUN_TABLE: &str = "AIRun";

/// What the token may do: push and pull over Git, and nothing else (`MINTED_TOKEN_SCOPES`).
pub const MINTED_TOKEN_SCOPES: [&str; 1] = ["write_repository"];

/// Its role: Developer, who pushes to the branches the project does not protect
/// (`MINTED_TOKEN_ACCESS_LEVEL`).
pub const MINTED_TOKEN_ACCESS_LEVEL: i64 = 30;

/// The least a token lives: longer than a run may take (two hours at most) and its push
/// after (`MINTED_TOKEN_SHORTEST_LIFE_IN_HOURS`).
pub const MINTED_TOKEN_SHORTEST_LIFE_IN_HOURS: i64 = 3;

/// How long a refusal holds before a run on one of the project's own Runners asks GitLab
/// again (a role given since, a plan that changed): such a run falls back to the
/// connection's token when GitLab refuses again, so asking costs it nothing. Replacing the
/// connection's token clears the refusal at once (`MINTED_TOKEN_REFUSAL_HOLDS_FOR_DAYS`).
pub const MINTED_TOKEN_REFUSAL_HOLDS_FOR_DAYS: i64 = 7;

/// How long after a revocation the host did not make the sweep asks again, rather than
/// every minute (`MINTED_TOKEN_REVOCATION_RETRY_IN_MINUTES`).
pub const MINTED_TOKEN_REVOCATION_RETRY_IN_MINUTES: i64 = 5;

/// How many tokens one sweep revokes at most (`MAX_TOKENS_PER_SWEEP`).
pub const MAX_TOKENS_PER_SWEEP: u32 = 100;

/// The longest error kept on a row (`revocationError` is a varchar(500)).
const MAX_REVOCATION_ERROR_LENGTH: usize = 500;

/// The run status a token is still needed in (`AIRunStatus.Running`).
const RUNNING: &str = "Running";

/// What a token's row is read with to revoke it (`MINTED_TOKEN_SELECT`).
const MINTED_TOKEN_COLUMNS: [&str; 10] = [
    "_id",
    "projectId",
    "aiRunId",
    "workerId",
    "codeRepositoryConnectionId",
    "provider",
    "hostProjectId",
    "hostTokenId",
    "expiresAt",
    "revocationAttemptedAt",
];

/// A token GitLab made for a run, as the Runner is handed it (`MintedRepositoryToken`).
/// The token itself is never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct MintedRepositoryToken {
    /// The token.
    pub token: String,
    /// When GitLab ends it on its own.
    pub expires_at: DateTime<Utc>,
}

impl fmt::Debug for MintedRepositoryToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MintedRepositoryToken")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// What asking GitLab for a token came to (`CodeRepositoryMintOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MintOutcome {
    /// The token, recorded so OneUptime revokes it.
    Minted(MintedRepositoryToken),
    /// GitLab will not make one for this repository: its words, and the refusal kept on
    /// the repository.
    Refused(String),
    /// GitLab could not be asked now (no answer, too many requests): nothing is kept, and
    /// the next run asks again.
    Unavailable(String),
}

/// Why no outcome could be said at all: GitLab refused the connection's own token (which
/// the caller marks on the connection), or the token GitLab made could not be recorded
/// (and was revoked at once, rather than handed out with nothing to revoke it).
#[derive(Debug)]
pub enum MintError {
    /// GitLab refused the connection's token itself (401).
    CredentialRefused(CodeHostHttpError),
    /// The token could not be recorded.
    Database(DbError),
}

impl fmt::Display for MintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CredentialRefused(error) => write!(f, "{error}"),
            Self::Database(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for MintError {}

/// The repository a token is made for: what of its row the mint reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MintRepository {
    /// Its id.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// GitLab's id for its project, when connected from Code.
    pub gitlab_project_id: Option<String>,
    /// Its owner's path.
    pub organization_name: Option<String>,
    /// Its own name.
    pub repository_name: Option<String>,
    /// When GitLab last refused to make a token for it.
    pub minted_token_refused_at: Option<DateTime<Utc>>,
}

impl MintRepository {
    /// The GitLab project a token is asked on: GitLab's id, else the project's path.
    pub fn gitlab_project(&self) -> String {
        if let Some(id) = self
            .gitlab_project_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            return id.to_string();
        }
        match (
            self.organization_name.as_deref().filter(|o| !o.is_empty()),
            self.repository_name.as_deref().filter(|n| !n.is_empty()),
        ) {
            (Some(owner), Some(name)) => format!("{owner}/{name}"),
            _ => String::new(),
        }
    }
}

/// One token's row, as read to revoke it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MintedTokenRow {
    /// Its id.
    pub id: Uuid,
    /// The project it was made in.
    pub project_id: Option<Uuid>,
    /// The run it was made for.
    pub ai_run_id: Option<Uuid>,
    /// The worker it was handed to.
    pub worker_id: Option<Uuid>,
    /// The connection whose token revokes it.
    pub connection_id: Option<Uuid>,
    /// GitLab's project it is on.
    pub host_project_id: String,
    /// GitLab's id for it.
    pub host_token_id: String,
    /// When it ends on its own.
    pub expires_at: Option<DateTime<Utc>>,
}

impl MintedTokenRow {
    fn from_row(row: &PgRow) -> Option<Self> {
        let text = |column: &str| {
            row.get(column)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Some(Self {
            id: uuid_of(row.get("_id"))?,
            project_id: uuid_of(row.get("projectId")),
            ai_run_id: uuid_of(row.get("aiRunId")),
            worker_id: uuid_of(row.get("workerId")),
            connection_id: uuid_of(row.get("codeRepositoryConnectionId")),
            host_project_id: text("hostProjectId"),
            host_token_id: text("hostTokenId"),
            expires_at: moment(row.get("expiresAt")),
        })
    }
}

/// What of a run says whether its token is still needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MintedTokenRun {
    /// Its status.
    pub status: Option<String>,
    /// The worker that holds it.
    pub ai_agent_id: Option<Uuid>,
}

/// The date a token made `now` is asked to end on, and when that is (`getExpiry`): GitLab
/// ends a token at midnight UTC at the start of its expiry date, so the day after the
/// earliest end it may have - at least [`MINTED_TOKEN_SHORTEST_LIFE_IN_HOURS`] from now, at
/// most a day more.
pub fn expiry(now: DateTime<Utc>) -> (String, DateTime<Utc>) {
    let earliest_end = now + Duration::hours(MINTED_TOKEN_SHORTEST_LIFE_IN_HOURS);
    let day_after = earliest_end.date_naive() + Duration::days(1);
    let ends_at = Utc.from_utc_datetime(&day_after.and_time(NaiveTime::MIN));
    (day_after.format("%Y-%m-%d").to_string(), ends_at)
}

/// Whether a repository's refusal still holds for a run on one of its project's own
/// Runners, which asks GitLab again once it is older than
/// [`MINTED_TOKEN_REFUSAL_HOLDS_FOR_DAYS`] (`isRefusalHolding`).
pub fn is_refusal_holding(refused_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    refused_at.is_some_and(|refused_at| {
        now - refused_at < Duration::days(MINTED_TOKEN_REFUSAL_HOLDS_FOR_DAYS)
    })
}

/// Whether a token is still the one its run's worker works with (`isStillNeeded`): the run
/// is there, Running, held by the worker it was handed to, and the token has not ended on
/// its own.
pub fn is_still_needed(
    row: &MintedTokenRow,
    run: Option<&MintedTokenRun>,
    now: DateTime<Utc>,
) -> bool {
    if row.expires_at.is_none_or(|expires_at| expires_at <= now) {
        return false;
    }
    run.is_some_and(|run| {
        run.status.as_deref() == Some(RUNNING)
            && run.ai_agent_id.is_some()
            && run.ai_agent_id == row.worker_id
    })
}

/// The tokens OneUptime makes for code fixes, and their revocation: over the database, as
/// OneUptime, reaching GitLab through `transport` (the guarded one in production).
#[derive(Clone)]
pub struct MintedTokens {
    db: Arc<PgService>,
    transport: Arc<dyn CodeHostTransport>,
}

impl fmt::Debug for MintedTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MintedTokens")
            .field("transport", &self.transport)
            .finish_non_exhaustive()
    }
}

impl MintedTokens {
    /// The tokens over `db`, reaching GitLab through `transport`.
    pub fn new(db: Arc<PgService>, transport: Arc<dyn CodeHostTransport>) -> Self {
        Self { db, transport }
    }

    /// Makes a project access token for one run in one GitLab repository, with the
    /// connection's token, and records it so OneUptime revokes it (`mintForRun`). The
    /// caller has decided the worker holds the run and may work in the repository, and that
    /// the connection is the repository's and usable.
    ///
    /// A token the run was handed before in this repository is revoked first: a run holds
    /// one at a time. A token that could not be recorded is revoked at once and never handed
    /// out - nothing would revoke it.
    pub async fn mint_for_run(
        &self,
        repository: &MintRepository,
        connection: &CodeRepositoryConnection,
        run_id: Uuid,
        worker_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<MintOutcome, MintError> {
        let credentials = read_credentials(connection.credentials.as_deref());
        let host_url = connection
            .host_url
            .clone()
            .filter(|host_url| !host_url.is_empty());
        let project = repository.gitlab_project();
        let (Some(credentials), Some(host_url), Some(connection_id)) =
            (credentials, host_url, connection.id)
        else {
            return Ok(MintOutcome::Refused(
                "OneUptime does not know which GitLab project this is.".to_string(),
            ));
        };
        if project.is_empty() {
            return Ok(MintOutcome::Refused(
                "OneUptime does not know which GitLab project this is.".to_string(),
            ));
        }

        // On the clock this token is made on: one the run was handed is judged ended -
        // marked, not revoked - only once it has ended by that clock.
        self.revoke_for_run(run_id, Some(repository.id), now).await;

        let (expires_on, ends_at) = expiry(now);
        let run_text = run_id.to_string();
        let gitlab = GitLabApi::new(&host_url, &credentials.token, self.transport.clone());
        let name = format!(
            "OneUptime AI fix {}",
            run_text.chars().take(8).collect::<String>()
        );
        let description = format!(
            "Made by OneUptime for one AI code fix (run {run_text}) to push its branch. OneUptime revokes it when the fix ends."
        );
        let made = match gitlab
            .create_project_access_token(&ProjectAccessTokenRequest {
                project: &project,
                name: &name,
                description: &description,
                scopes: &MINTED_TOKEN_SCOPES,
                access_level: MINTED_TOKEN_ACCESS_LEVEL,
                expires_at: &expires_on,
            })
            .await
        {
            Ok(made) => made,
            Err(error) if error.is_credential_refusal() => {
                return Err(MintError::CredentialRefused(error));
            }
            Err(error)
                if matches!(
                    error.kind,
                    CodeHostHttpErrorKind::Unavailable
                        | CodeHostHttpErrorKind::RateLimited
                        | CodeHostHttpErrorKind::NotAllowed
                ) =>
            {
                return Ok(MintOutcome::Unavailable(error.message));
            }
            Err(error) => {
                self.remember_refusal(repository.id, now).await;
                return Ok(MintOutcome::Refused(error.message));
            }
        };

        let row = object([
            ("projectId", json!(repository.project_id.to_string())),
            ("aiRunId", json!(run_text)),
            ("workerId", json!(worker_id.to_string())),
            ("codeRepositoryId", json!(repository.id.to_string())),
            (
                "codeRepositoryConnectionId",
                json!(connection_id.to_string()),
            ),
            ("provider", json!(CodeRepositoryType::GitLab.as_str())),
            ("hostProjectId", json!(project)),
            ("hostTokenId", json!(made.id)),
            ("expiresAt", json!(millis_text(&ends_at))),
        ]);
        let recorded = match table(MINTED_TOKEN_TABLE) {
            Ok(minted) => self
                .db
                .create(minted, row, &InteractionProps::root(), Vec::new())
                .await
                .map(|_| ()),
            Err(error) => Err(error),
        };
        if let Err(error) = recorded {
            tracing::error!(
                "Could not record the token GitLab made for run {run_text}; revoking it rather than handing it out: {error}"
            );
            if let Err(revoke_error) = gitlab.revoke_project_access_token(&project, &made.id).await
            {
                tracing::error!(
                    "Could not revoke the token GitLab made for run {run_text} either; it ends on its own on {expires_on}: {revoke_error}"
                );
            }
            return Err(MintError::Database(error));
        }

        if repository.minted_token_refused_at.is_some() {
            self.clear_refusal(repository.id).await;
        }

        Ok(MintOutcome::Minted(MintedRepositoryToken {
            token: made.token,
            expires_at: ends_at,
        }))
    }

    /// Revokes every token a run was handed that may still be good - in one repository, or
    /// in all of them (`revokeForRun`). The number revoked; never fails: a token not revoked
    /// now is the sweep's ([`Self::revoke_ended`]), and ends on its own by the end of the
    /// next day in UTC.
    pub async fn revoke_for_run(
        &self,
        run_id: Uuid,
        code_repository_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> usize {
        let mut query = object([
            ("aiRunId", json!(run_id.to_string())),
            ("revokedAt", json!({"_type": "IsNull"})),
        ]);
        if let Some(repository_id) = code_repository_id {
            query.insert(
                "codeRepositoryId".to_string(),
                json!(repository_id.to_string()),
            );
        }
        match self.read_rows(query, None).await {
            Ok(rows) => self.revoke_rows(&rows, now).await,
            Err(error) => {
                tracing::error!(
                    "Could not revoke the tokens run {run_id} was handed; the sweep will: {error}"
                );
                0
            }
        }
    }

    /// The sweep (`revokeEnded`): revokes every token whose run no longer needs it - the run
    /// ended, was queued again, is held by another worker, or is gone - and marks the ones
    /// that ended on their own. A token the host did not revoke is asked about again
    /// [`MINTED_TOKEN_REVOCATION_RETRY_IN_MINUTES`] later. The number revoked or found
    /// ended; never fails.
    #[cfg(any(test, feature = "testing"))]
    pub async fn revoke_ended(&self, now: DateTime<Utc>) -> usize {
        match self.try_revoke_ended(now).await {
            Ok(revoked) => revoked,
            Err(error) => {
                tracing::error!("Could not sweep the tokens code fixes were handed: {error}");
                0
            }
        }
    }

    /// [`Self::revoke_ended`], failing when the tokens cannot be read: what the job runs, so
    /// a sweep that read nothing is not counted as one that found nothing to revoke.
    pub async fn try_revoke_ended(&self, now: DateTime<Utc>) -> Result<usize, DbError> {
        // The tokens it may ask the host about now, oldest first: never asked, or not in
        // the last few minutes, so the tokens the host just failed to revoke do not take
        // the sweep's hundred and keep the ones after them from being read.
        let retry_after = now - Duration::minutes(MINTED_TOKEN_REVOCATION_RETRY_IN_MINUTES);
        let due = self
            .read_rows(
                object([
                    ("revokedAt", json!({"_type": "IsNull"})),
                    (
                        "revocationAttemptedAt",
                        json!({"_type": "LessThanOrNull", "value": millis_text(&(retry_after + Duration::milliseconds(1)))}),
                    ),
                ]),
                Some(object([("createdAt", json!("ASC"))])),
            )
            .await?;
        if due.is_empty() {
            return Ok(0);
        }
        let mut run_ids: Vec<String> = Vec::new();
        for row in &due {
            if let Some(run_id) = row.ai_run_id {
                let id = run_id.to_string();
                if !run_ids.contains(&id) {
                    run_ids.push(id);
                }
            }
        }
        let mut runs: HashMap<Uuid, MintedTokenRun> = HashMap::new();
        if !run_ids.is_empty() {
            let limit = u32::try_from(run_ids.len()).unwrap_or(MAX_TOKENS_PER_SWEEP);
            let found = self
                .db
                .find_by(
                    table(RUN_TABLE)?,
                    object([("_id", json!({"_type": "Includes", "value": run_ids}))]),
                    Some(&select(&["_id", "status", "aiAgentId"])),
                    None,
                    0,
                    limit,
                    &InteractionProps::root(),
                    false,
                )
                .await?;
            for run in &found.rows {
                if let Some(id) = uuid_of(run.get("_id")) {
                    runs.insert(
                        id,
                        MintedTokenRun {
                            status: run
                                .get("status")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                            ai_agent_id: uuid_of(run.get("aiAgentId")),
                        },
                    );
                }
            }
        }
        let ended: Vec<MintedTokenRow> = due
            .into_iter()
            .filter(|row| {
                let run = row.ai_run_id.and_then(|id| runs.get(&id));
                !is_still_needed(row, run, now)
            })
            .collect();
        Ok(self.revoke_rows(&ended, now).await)
    }

    async fn read_rows(
        &self,
        query: Map<String, Value>,
        sort: Option<Map<String, Value>>,
    ) -> Result<Vec<MintedTokenRow>, DbError> {
        let found = self
            .db
            .find_by(
                table(MINTED_TOKEN_TABLE)?,
                query,
                Some(&select(&MINTED_TOKEN_COLUMNS)),
                sort.as_ref(),
                0,
                MAX_TOKENS_PER_SWEEP,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(found
            .rows
            .iter()
            .filter_map(MintedTokenRow::from_row)
            .collect())
    }

    async fn revoke_rows(&self, rows: &[MintedTokenRow], now: DateTime<Utc>) -> usize {
        let mut revoked = 0usize;
        let mut connections: HashMap<Option<Uuid>, Option<CodeRepositoryConnection>> =
            HashMap::new();
        for row in rows {
            // A token that ended on its own needs nothing but saying so.
            match row.expires_at {
                Some(expires_at) if expires_at > now => {}
                ended => {
                    self.mark_revoked(row.id, ended.unwrap_or(now)).await;
                    revoked += 1;
                    continue;
                }
            }
            if let Entry::Vacant(slot) = connections.entry(row.connection_id) {
                let connection = match (row.connection_id, row.project_id) {
                    (Some(connection_id), Some(project_id)) => {
                        read_connection(&self.db, project_id, connection_id)
                            .await
                            .unwrap_or_else(|error| {
                                tracing::error!(
                                    "Could not read the connection {connection_id} a token is revoked with: {error}"
                                );
                                None
                            })
                    }
                    _ => None,
                };
                slot.insert(connection);
            }
            let Some(connection) = connections.get(&row.connection_id).cloned().flatten() else {
                self.mark_attempt(
                    row.id,
                    now,
                    "Its connection is gone, so OneUptime has no token to revoke it with: it ends on its own at its expiry.",
                )
                .await;
                continue;
            };
            match self.revoke_with_gitlab(&connection, row).await {
                Ok(_) => {
                    self.mark_revoked(row.id, now).await;
                    revoked += 1;
                }
                Err(message) => {
                    tracing::warn!(
                        "GitLab did not revoke the token code-fix run {} was handed; asking again later, and it ends on its own at its expiry: {message}",
                        row.ai_run_id
                            .map_or_else(|| "(deleted)".to_string(), |id| id.to_string())
                    );
                    self.mark_attempt(row.id, now, &message).await;
                }
            }
        }
        revoked
    }

    /// Revokes one token with the connection's own token (`revokeWithGitLab`): `true` once
    /// GitLab revoked it, `false` when GitLab has no such token any more.
    async fn revoke_with_gitlab(
        &self,
        connection: &CodeRepositoryConnection,
        row: &MintedTokenRow,
    ) -> Result<bool, String> {
        let credentials = read_credentials(connection.credentials.as_deref());
        let host_url = connection
            .host_url
            .as_deref()
            .filter(|host_url| !host_url.is_empty());
        let (Some(credentials), Some(host_url)) = (credentials, host_url) else {
            return Err("its connection holds no token to revoke it with".to_string());
        };
        GitLabApi::new(host_url, &credentials.token, self.transport.clone())
            .revoke_project_access_token(&row.host_project_id, &row.host_token_id)
            .await
            .map_err(|error| error.message)
    }

    async fn mark_revoked(&self, id: Uuid, at: DateTime<Utc>) {
        self.update(
            MINTED_TOKEN_TABLE,
            id,
            object([
                ("revokedAt", json!(millis_text(&at))),
                ("revocationError", Value::Null),
            ]),
        )
        .await;
    }

    async fn mark_attempt(&self, id: Uuid, now: DateTime<Utc>, error: &str) {
        let error: String = error.chars().take(MAX_REVOCATION_ERROR_LENGTH).collect();
        self.update(
            MINTED_TOKEN_TABLE,
            id,
            object([
                ("revocationAttemptedAt", json!(millis_text(&now))),
                ("revocationError", json!(error)),
            ]),
        )
        .await;
    }

    async fn remember_refusal(&self, repository_id: Uuid, now: DateTime<Utc>) {
        self.update(
            REPOSITORY_TABLE,
            repository_id,
            object([("mintedTokenRefusedAt", json!(millis_text(&now)))]),
        )
        .await;
    }

    async fn clear_refusal(&self, repository_id: Uuid) {
        self.update(
            REPOSITORY_TABLE,
            repository_id,
            object([("mintedTokenRefusedAt", Value::Null)]),
        )
        .await;
    }

    /// Writes `data` into the row `id` of `table_name`, as OneUptime; a write that fails is
    /// logged, as Node logs it.
    async fn update(&self, table_name: &str, id: Uuid, data: PgRow) {
        let written = match table(table_name) {
            Ok(descriptor) => {
                self.db
                    .update_one_by_id(descriptor, id, data, None, &InteractionProps::root())
                    .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = written {
            tracing::error!("Could not write {table_name} {id}: {error}");
        }
    }
}

fn select(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect()
}

fn moment(raw: Option<&Value>) -> Option<DateTime<Utc>> {
    raw.and_then(Value::as_str)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_token_ends_at_the_midnight_after_its_shortest_life() {
        // 10:00 + 3 hours is the same day: it ends at the next midnight.
        let (date, ends_at) = expiry(at("2026-12-16T10:00:00Z"));
        assert_eq!(date, "2026-12-17");
        assert_eq!(ends_at, at("2026-12-17T00:00:00Z"));
        // 22:30 + 3 hours is past midnight: it ends at the midnight after that.
        let (date, ends_at) = expiry(at("2026-12-16T22:30:00Z"));
        assert_eq!(date, "2026-12-18");
        assert_eq!(ends_at, at("2026-12-18T00:00:00Z"));
        // The end of a year rolls over.
        assert_eq!(expiry(at("2026-12-31T23:00:00Z")).0, "2027-01-02");
    }

    #[test]
    fn a_refusal_holds_for_seven_days() {
        let now = at("2026-12-16T10:00:00Z");
        assert!(!is_refusal_holding(None, now));
        assert!(is_refusal_holding(Some(at("2026-12-10T10:00:01Z")), now));
        assert!(!is_refusal_holding(Some(at("2026-12-09T10:00:00Z")), now));
    }

    #[test]
    fn a_token_is_needed_only_by_its_running_worker_before_it_ends() {
        let now = at("2026-12-16T10:00:00Z");
        let worker = Uuid::new_v4();
        let row = MintedTokenRow {
            id: Uuid::new_v4(),
            project_id: None,
            ai_run_id: Some(Uuid::new_v4()),
            worker_id: Some(worker),
            connection_id: None,
            host_project_id: "101".to_string(),
            host_token_id: "7".to_string(),
            expires_at: Some(at("2026-12-17T00:00:00Z")),
        };
        let running = MintedTokenRun {
            status: Some("Running".to_string()),
            ai_agent_id: Some(worker),
        };
        assert!(is_still_needed(&row, Some(&running), now));
        // Gone, ended, or held by another worker: not needed.
        assert!(!is_still_needed(&row, None, now));
        let ended = MintedTokenRun {
            status: Some("Completed".to_string()),
            ..running.clone()
        };
        assert!(!is_still_needed(&row, Some(&ended), now));
        let elsewhere = MintedTokenRun {
            ai_agent_id: Some(Uuid::new_v4()),
            ..running.clone()
        };
        assert!(!is_still_needed(&row, Some(&elsewhere), now));
        // Ended on its own.
        let expired = MintedTokenRow {
            expires_at: Some(now),
            ..row.clone()
        };
        assert!(!is_still_needed(&expired, Some(&running), now));
    }

    #[test]
    fn the_gitlab_project_is_its_id_else_its_path() {
        let repository = MintRepository {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            gitlab_project_id: Some("101".to_string()),
            organization_name: Some("acme/backend".to_string()),
            repository_name: Some("api".to_string()),
            minted_token_refused_at: None,
        };
        assert_eq!(repository.gitlab_project(), "101");
        let by_path = MintRepository {
            gitlab_project_id: None,
            ..repository.clone()
        };
        assert_eq!(by_path.gitlab_project(), "acme/backend/api");
        let unknown = MintRepository {
            gitlab_project_id: None,
            repository_name: None,
            ..repository
        };
        assert_eq!(unknown.gitlab_project(), "");
    }

    #[test]
    fn a_minted_token_is_never_printed() {
        let minted = MintedRepositoryToken {
            token: "glpat-secret-value".to_string(),
            expires_at: Utc::now(),
        };
        assert!(!format!("{minted:?}").contains("glpat-secret-value"));
    }
}
