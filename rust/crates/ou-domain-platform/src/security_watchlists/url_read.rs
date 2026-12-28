//! Watchlists read from an address (`SecurityWatchlistSource.Url`, Node's
//! `SecurityWatchlistUrlImport`): `SecurityWatchlists:ReadListsFromUrls` and Read Now.
//!
//! A list can be what a file at an https address holds - a CSV an HR or a CMDB system publishes,
//! a team's own list in a repository - read again on its schedule (every hour, 6 hours or day).
//! Each read:
//!
//! 1. downloads the file through the egress guard, as a threat intel list feed's poll does: the
//!    address is checked and pinned, no redirect is followed, and the answer is capped in size and
//!    time;
//! 2. reads it as Import Values reads a file ([`super::import_file::parse_import`]);
//! 3. makes the list the file: values it no longer holds leave, new ones join, and those it keeps
//!    take the file's note and moment to leave ([`super::import::import_values`]);
//! 4. records what it did on the list (`lastImport*`), and when it reads next.
//!
//! A read that fails changes no value: a web page where a file was, a file with no value the list
//! takes, one past 4 MB or past the list's limits, an address that does not answer. The list
//! keeps the values of its last good read, says why on its page, and is tried again within the
//! hour.
//!
//! Every minute the job takes the projects with a list due, eight at a time, and each project's
//! due lists in turn, the longest overdue first, while the job has time; a list left over is still
//! due next minute. One list is read by one reader at a time: the scheduled read and Read Now
//! never write the same list at once.

use super::import::{import_values, ImportMode, ImportRequest, ImportSummary, SOURCE_URL};
use super::import_file::{parse_import, ImportResult, IMPORT_MAX_CHARACTERS};
use crate::security_data_hooks::common::{date_text, id_of, now as js_now, select, table, text_of};
use crate::security_data_hooks::security_watchlist::{
    import_url_problem, messages as list_messages,
};
use crate::security_project_turns::{give_turns_every, Turn};
use axum::http::Method;
use chrono::{DateTime, Duration, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_config::should_block_private_addresses;
use ou_db_pg::{DbError, InteractionProps, PgRow};
use ou_http_kit::outbound_user_agent;
use ou_runtime::job_failures::one_failed;
use ou_security::log_parsers::js::{is_js_whitespace, js_lower, js_prefix, js_trim};
use ou_security_connectors::redaction::short_error_text;
use ou_security_connectors::transport::{GuardedTransport, HttpRequest, MAX_QUOTED_BODY_LENGTH};
use ou_security_connectors::ConnectorTransport;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use tokio::time::Instant;
use uuid::Uuid;

/// How many projects' lists are read at once (`maxConcurrentProjects`).
pub const MAX_CONCURRENT_PROJECTS: usize = 8;
/// How long one download may take: a list file, not a feed
/// (`SECURITY_WATCHLIST_URL_REQUEST_TIMEOUT_IN_MS`).
pub const REQUEST_TIMEOUT: StdDuration = StdDuration::from_secs(60);
/// How long one list's read may hold it: the download, then up to 5,000 values written.
const READ_LOCK_TIMEOUT: StdDuration = StdDuration::from_secs(5 * 60);
/// The lock one list's read holds.
const READ_LOCK_NAMESPACE: &str = "security-watchlist-url-read";
/// What the egress guard calls the address in its refusals (`targetLabel`).
pub const TARGET_LABEL: &str = "Watchlist file";
/// What a download asks for.
const ACCEPT: &str = "text/csv, text/plain;q=0.9, */*;q=0.5";

/// When a read that failed is tried again, at the latest (`SECURITY_WATCHLIST_IMPORT_RETRY_IN_MINUTES`).
const RETRY_IN_MINUTES: i64 = 60;

/// The words a read says on its list (`SECURITY_WATCHLIST_MESSAGES`).
pub mod messages {
    /// An address that answered with a web page (`urlFileIsWebPage`).
    pub const URL_FILE_IS_WEB_PAGE: &str = "The address answered with a web page, not a file of values. Check that it downloads a text or CSV file, one value a line.";
    /// A file holding no value the list takes (`urlFileHasNoValues`).
    pub const URL_FILE_HAS_NO_VALUES: &str = "The file at the address holds no value the list can take, so the list keeps the values it had.";
    /// A file past 4 MB (`urlFileTooLarge`).
    pub const URL_FILE_TOO_LARGE: &str = "The file at the address is larger than 4 MB, so the list keeps the values it had. Split the list into smaller files.";
    /// An address that did not answer (`urlNotRead`).
    pub const URL_NOT_READ: &str = "OneUptime could not download the file at the address, so the list keeps the values it had. Check that the address answers from the internet.";
    /// Read Now of a list not read from an address.
    pub const NOT_READ_FROM_URL: &str = "Only a watchlist read from an address is read from one.";
    /// Read Now while another read of the list runs.
    pub const BEING_READ: &str =
        "This list is being read right now. Its page shows what the read did when it ends.";
}

/// How many minutes apart a list's reads are: its schedule's, else every hour's
/// (`getSecurityWatchlistImportIntervalInMinutes`).
pub fn interval_in_minutes(schedule: Option<&str>) -> i64 {
    match schedule {
        Some("Every 6 Hours") => 6 * 60,
        Some("Every Day") => 24 * 60,
        _ => 60,
    }
}

/// When a list that was just read is read next: one interval on (`getNextSecurityWatchlistImportAt`).
pub fn next_read_at(schedule: Option<&str>, now: DateTime<Utc>) -> DateTime<Utc> {
    now + Duration::minutes(interval_in_minutes(schedule))
}

/// When a list whose read failed is tried again: within the hour, or the list's own interval when
/// that is shorter (`getSecurityWatchlistImportRetryAt`).
pub fn retry_at(schedule: Option<&str>, now: DateTime<Utc>) -> DateTime<Utc> {
    now + Duration::minutes(interval_in_minutes(schedule).min(RETRY_IN_MINUTES))
}

/// Whether a list's address answered with a web page rather than a file (`looksLikeWebPage`): a
/// sign-in page or an error page would otherwise read as a list.
pub fn looks_like_web_page(text: &str) -> bool {
    let start = js_lower(js_prefix(text, 512).trim_start_matches(is_js_whitespace));
    start.starts_with("<!doctype html") || start.starts_with("<html")
}

/// A read that cannot be made: the words its list shows, and what the address said
/// (`SecurityWatchlistUrlReadError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadError {
    /// Why, in the shared words.
    pub message: String,
    /// What the address said, when it said something.
    pub detail: Option<String>,
}

impl ReadError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            detail: None,
        }
    }

    fn with_detail(message: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            detail: Some(detail.into()),
        }
    }
}

/// What one read of a list did, as its page and Read Now say it (`SecurityWatchlistUrlReadOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadOutcome {
    /// When the read worked: what it did to the list.
    pub summary: Option<ImportSummary>,
    /// When it did not: why, in the shared words.
    pub error: Option<String>,
    /// And what the address said.
    pub error_detail: Option<String>,
    /// False when another read of the list was running: this one read nothing.
    pub is_read: bool,
}

impl ReadOutcome {
    /// Read Now's answer (`error`, `errorDetail`, `added`, `removed`, `unchanged`,
    /// `problemCount`, `valueCount`).
    pub fn to_json(&self) -> Value {
        let summary = self.summary.clone().unwrap_or_default();
        json!({
            "error": self.error,
            "errorDetail": self.error_detail,
            "added": summary.added,
            "removed": summary.removed,
            "unchanged": summary.unchanged,
            "problemCount": summary.problem_count,
            "valueCount": summary.value_count,
        })
    }
}

/// A list as a read reads it (`URL_READ_SELECT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlList {
    /// The list.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// What it holds.
    pub entity_type: Option<String>,
    /// Where its values come from.
    pub source: Option<String>,
    /// Its address.
    pub import_url: Option<String>,
    /// How often it is read.
    pub import_schedule: Option<String>,
}

/// The columns a read reads of a list (`URL_READ_SELECT`).
const URL_READ_COLUMNS: [&str; 8] = [
    "_id",
    "projectId",
    "name",
    "entityType",
    "source",
    "importUrl",
    "importSchedule",
    "nextImportAt",
];

impl UrlList {
    fn of(row: &PgRow) -> Option<Self> {
        Some(Self {
            id: Uuid::parse_str(&id_of(row, "_id")?).ok()?,
            project_id: Uuid::parse_str(&id_of(row, "projectId")?).ok()?,
            entity_type: text_of(row, "entityType").map(str::to_string),
            source: text_of(row, "source").map(str::to_string),
            import_url: text_of(row, "importUrl").map(str::to_string),
            import_schedule: text_of(row, "importSchedule").map(str::to_string),
        })
    }
}

/// What a pass over the due lists did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadsPass {
    /// The projects with a list due.
    pub projects: u64,
    /// The lists read, whatever the read came to.
    pub read: u64,
    /// The reads that failed, the list keeping its values.
    pub failed: u64,
    /// The lists another read held.
    pub busy: u64,
    /// The due lists left for the next minute, the job's time being up.
    pub left: u64,
}

impl ReadsPass {
    fn add(&mut self, other: Self) {
        self.read += other.read;
        self.failed += other.failed;
        self.busy += other.busy;
        self.left += other.left;
    }
}

/// Reading lists from their addresses: the server's stores, the way out to the addresses, and the
/// locks every server of the installation shares.
#[derive(Clone)]
pub struct WatchlistUrlReads {
    deps: ExecutorDeps,
    transport: Arc<dyn ConnectorTransport>,
}

impl std::fmt::Debug for WatchlistUrlReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchlistUrlReads")
            .field("transport", &self.transport)
            .finish_non_exhaustive()
    }
}

impl WatchlistUrlReads {
    /// Over the server's stores, reaching addresses as its settings let it: private networks are
    /// kept off where `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` says so, and always on a server that
    /// bills its projects.
    pub fn new(deps: ExecutorDeps) -> Self {
        let mut warnings = Vec::new();
        let block_private =
            should_block_private_addresses(&deps.env, deps.billing_enabled, &mut warnings);
        let user_agent = outbound_user_agent(&deps.env.app_version());
        Self {
            deps,
            transport: Arc::new(GuardedTransport::new(block_private, user_agent)),
        }
    }

    /// The same, downloading through `transport`: a test's fake addresses.
    #[must_use]
    pub fn with_transport(mut self, transport: Arc<dyn ConnectorTransport>) -> Self {
        self.transport = transport;
        self
    }

    /// Projects with at least one URL watchlist due by `now`, the longest overdue first.
    async fn projects_with_due_lists(&self, now: DateTime<Utc>) -> Result<Vec<Uuid>, String> {
        sqlx::query_scalar(
            r#"SELECT "projectId" FROM "SecurityWatchlist"
               WHERE "deletedAt" IS NULL AND "source" = $1 AND "nextImportAt" <= $2
               GROUP BY "projectId"
               ORDER BY MIN("nextImportAt") ASC, "projectId" ASC"#,
        )
        .bind(SOURCE_URL)
        .bind(now)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("The watchlists due to be read could not be read: {error}"))
    }

    /// `enqueueProjectsWithDueLists` and `runDueListsForProject`: the due lists of every project,
    /// [`MAX_CONCURRENT_PROJECTS`] projects at a time, the longest overdue first, while `budget`
    /// lasts. Shares turns across projects via [`give_turns_every`], looking for newly due
    /// projects every minute so one slow server never stalls other projects.
    ///
    /// # Errors
    ///
    /// When the due lists cannot be read.
    pub async fn read_due_lists(
        &self,
        now: DateTime<Utc>,
        budget: StdDuration,
    ) -> Result<ReadsPass, String> {
        self.read_due_lists_with_look_interval(now, budget, StdDuration::from_secs(60))
            .await
    }

    /// Same as [`Self::read_due_lists`] with an explicit look interval for newly due projects.
    ///
    /// # Errors
    ///
    /// When the due lists cannot be read.
    pub async fn read_due_lists_with_look_interval(
        &self,
        now: DateTime<Utc>,
        budget: StdDuration,
        look_every: StdDuration,
    ) -> Result<ReadsPass, String> {
        let started = Instant::now();
        let deadline = started + budget;
        let time = || now + Duration::from_std(started.elapsed()).unwrap_or_default();
        let turns = give_turns_every(
            "SecurityWatchlistUrlImport",
            MAX_CONCURRENT_PROJECTS,
            deadline,
            look_every,
            || self.projects_with_due_lists(time()),
            |project_id, turn_until| async move {
                match self
                    .read_project(project_id, time(), turn_until, deadline)
                    .await
                {
                    Ok((pass, has_more)) => Turn {
                        done: (project_id, pass),
                        has_more,
                    },
                    Err(error) => {
                        tracing::error!("SecurityWatchlistUrlImport: {error}");
                        one_failed("projects", &error);
                        Turn {
                            done: (project_id, ReadsPass::default()),
                            has_more: false,
                        }
                    }
                }
            },
        )
        .await?;
        let mut seen_projects = HashSet::new();
        let mut pass = ReadsPass::default();
        for (project_id, turn) in turns {
            seen_projects.insert(project_id);
            pass.add(turn);
        }
        pass.projects = seen_projects.len() as u64;
        Ok(pass)
    }

    /// One project's turn: its due lists, the longest overdue first, while the turn and job have
    /// time (`runDueListsForProject`).
    async fn read_project(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
        turn_until: Instant,
        deadline: Instant,
    ) -> Result<(ReadsPass, bool), String> {
        let lists = self.due_lists(project_id, now).await.map_err(|error| {
            format!("The due watchlists of project {project_id} could not be read: {error}")
        })?;
        let mut pass = ReadsPass::default();
        let count = lists.len() as u64;
        let mut has_more = false;
        for (index, list) in lists.iter().enumerate() {
            let current = Instant::now();
            if current >= deadline {
                pass.left = count - index as u64;
                break;
            }
            if index > 0 && current >= turn_until {
                has_more = true;
                break;
            }
            let outcome = self.read_list(list, js_now()).await;
            if !outcome.is_read {
                pass.busy += 1;
                continue;
            }
            pass.read += 1;
            if outcome.error.is_some() {
                pass.failed += 1;
            }
        }
        Ok((pass, has_more))
    }

    /// A project's lists read from an address that are due by `now`, the longest overdue first.
    async fn due_lists(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<UrlList>, DbError> {
        let by_due = Map::from_iter([("nextImportAt".to_string(), json!("ASC"))]);
        let rows = self
            .deps
            .service
            .find_by(
                table("SecurityWatchlist")?,
                Map::from_iter([
                    ("projectId".to_string(), json!(project_id.to_string())),
                    ("source".to_string(), json!(SOURCE_URL)),
                    (
                        "nextImportAt".to_string(),
                        json!({ "_type": "LessThanOrEqual", "value": date_text(now) }),
                    ),
                ]),
                Some(&select(&URL_READ_COLUMNS)),
                Some(&by_due),
                0,
                10_000,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        Ok(rows.iter().filter_map(UrlList::of).collect())
    }

    /// The file at a list's address, as text (`download`).
    ///
    /// # Errors
    ///
    /// The address did not answer, or answered with an error: the list keeps its values.
    pub async fn download(&self, url: &str) -> Result<String, ReadError> {
        let request = HttpRequest::new(Method::GET, url, REQUEST_TIMEOUT)
            .labelled(TARGET_LABEL)
            .header("Accept", ACCEPT);
        let response = self.transport.send(request).await.map_err(|error| {
            ReadError::with_detail(messages::URL_NOT_READ, short_error_text(&error.message))
        })?;
        if !response.is_success() {
            // What the egress guard's fetch throws for an answer outside 2xx.
            let said = js_prefix(&response.body_text, MAX_QUOTED_BODY_LENGTH);
            return Err(ReadError::with_detail(
                messages::URL_NOT_READ,
                short_error_text(&format!(
                    "Data source responded with HTTP {}: {said}",
                    response.status
                )),
            ));
        }
        Ok(response.body_text)
    }

    /// One read of one list (see the module), as OneUptime: the list is made the file, or keeps
    /// its values and says why. Recorded on the list either way, with when it is read next.
    /// Never fails: a read another reader holds the list for reads nothing (`is_read` false).
    pub async fn read_list(&self, list: &UrlList, now: DateTime<Utc>) -> ReadOutcome {
        let mut outcome = ReadOutcome::default();
        let semaphore = Semaphore::from_backend(self.deps.valkey.as_deref());
        let mut request = LockRequest::new(READ_LOCK_NAMESPACE, list.id.to_string());
        request.lock_timeout = Some(READ_LOCK_TIMEOUT);
        request.acquire_attempts_limit = Some(1);
        let Ok(held) = semaphore.lock(request).await else {
            // Another read of this list is running: its record is the one that counts.
            return outcome;
        };
        outcome.is_read = true;
        match self.read_and_import(list, now).await {
            Ok(summary) => outcome.summary = Some(summary),
            Err(error) => {
                outcome.error = Some(error.message);
                outcome.error_detail = error.detail;
            }
        }
        self.record(list, &outcome, now).await;
        if let Err(error) = semaphore.release(&held).await {
            tracing::debug!(
                watchlist_id = %list.id,
                error = %error,
                "SecurityWatchlistUrlImport: the read lock of the watchlist could not be given back"
            );
        }
        outcome
    }

    /// The read itself: the address, the file and the import.
    async fn read_and_import(
        &self,
        list: &UrlList,
        now: DateTime<Utc>,
    ) -> Result<ImportSummary, ReadError> {
        if list.source.as_deref() != Some(SOURCE_URL) {
            return Err(ReadError::new(list_messages::ENTER_URL));
        }
        let url = js_trim(list.import_url.as_deref().unwrap_or_default());
        if let Some(problem) = import_url_problem(url) {
            return Err(ReadError::new(problem));
        }
        let text = self
            .download(list.import_url.as_deref().unwrap_or_default())
            .await?;
        let parsed = read_file(&text, list.entity_type.as_deref(), now)?;
        let root = InteractionProps::root();
        import_values(
            &self.deps.service,
            &self.deps.pool,
            ImportRequest {
                watchlist_id: list.id,
                text: &text,
                mode: ImportMode::Replace,
                props: &root,
                from_url: true,
                now,
                parsed: Some(parsed),
            },
        )
        .await
        .map_err(|error| match error {
            // Past the list's limits: the shared words say which.
            DbError::BadData(message) => ReadError::new(message),
            other => {
                tracing::error!(
                    watchlist_id = %list.id,
                    error = %other,
                    "SecurityWatchlistUrlImport: the watchlist could not be read"
                );
                ReadError::with_detail(messages::URL_NOT_READ, short_error_text(&other.to_string()))
            }
        })
    }

    /// `record`: what a read did, on its list - when it read, whether it worked and why not, how
    /// many lines it left out, and when the list is read next: one interval on, or within the hour
    /// after a failure. Recording never fails the read.
    async fn record(&self, list: &UrlList, outcome: &ReadOutcome, now: DateTime<Utc>) {
        let schedule = list.import_schedule.as_deref();
        let data: Map<String, Value> = match &outcome.error {
            Some(error) => Map::from_iter([
                ("lastImportAt".to_string(), json!(date_text(now))),
                ("lastImportError".to_string(), json!(error)),
                (
                    "lastImportErrorDetail".to_string(),
                    outcome
                        .error_detail
                        .as_deref()
                        .map_or(Value::Null, |detail| json!(short_error_text(detail))),
                ),
                (
                    "nextImportAt".to_string(),
                    json!(date_text(retry_at(schedule, now))),
                ),
            ]),
            None => Map::from_iter([
                ("lastImportAt".to_string(), json!(date_text(now))),
                ("lastImportSucceededAt".to_string(), json!(date_text(now))),
                ("lastImportError".to_string(), Value::Null),
                ("lastImportErrorDetail".to_string(), Value::Null),
                (
                    "lastImportLinesLeftOut".to_string(),
                    json!(outcome
                        .summary
                        .as_ref()
                        .map_or(0, |summary| summary.problem_count)),
                ),
                (
                    "nextImportAt".to_string(),
                    json!(date_text(next_read_at(schedule, now))),
                ),
            ]),
        };
        let written = match table("SecurityWatchlist") {
            Ok(lists) => {
                self.deps
                    .service
                    .update_one_by_id(lists, list.id, data, None, &InteractionProps::root())
                    .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = written {
            tracing::error!(
                watchlist_id = %list.id,
                error = %error,
                "SecurityWatchlistUrlImport: what the read of the watchlist did could not be recorded"
            );
        }
    }

    /// Read Now: a list read from an address, read at once rather than at its next turn - after
    /// its address changes, or to see a fix take. The list is read as `props` may read it; the
    /// read itself is OneUptime's, as a scheduled one is (`readNow`).
    ///
    /// # Errors
    ///
    /// A list they cannot read, one not read from an address, or one being read right now.
    pub async fn read_now(
        &self,
        watchlist_id: Uuid,
        props: &InteractionProps,
    ) -> Result<ReadOutcome, DbError> {
        let row = self
            .deps
            .service
            .find_one_by_id(
                table("SecurityWatchlist")?,
                watchlist_id,
                Some(&select(&URL_READ_COLUMNS)),
                props,
            )
            .await?;
        let list = row
            .as_ref()
            .and_then(UrlList::of)
            .ok_or_else(|| DbError::BadData(super::import::WATCHLIST_NOT_FOUND.to_string()))?;
        if list.source.as_deref() != Some(SOURCE_URL) {
            return Err(DbError::BadData(messages::NOT_READ_FROM_URL.to_string()));
        }
        let outcome = self.read_list(&list, js_now()).await;
        if !outcome.is_read {
            return Err(DbError::BadData(messages::BEING_READ.to_string()));
        }
        Ok(outcome)
    }
}

/// `readFile`: what a file's text is as a list of this kind, or why it is not one: no larger than
/// an import, not a web page, and with at least one value the list takes.
///
/// # Errors
///
/// Why the file is no list, in the words its list shows.
pub fn read_file(
    text: &str,
    entity_type: Option<&str>,
    now: DateTime<Utc>,
) -> Result<ImportResult, ReadError> {
    if text.encode_utf16().count() > IMPORT_MAX_CHARACTERS {
        return Err(ReadError::new(messages::URL_FILE_TOO_LARGE));
    }
    if looks_like_web_page(text) {
        return Err(ReadError::new(messages::URL_FILE_IS_WEB_PAGE));
    }
    let parsed = parse_import(text, entity_type, now);
    if parsed.values.is_empty() {
        let first_problem = parsed
            .problems
            .first()
            .map(|problem| format!("Line {}: {}", problem.line, problem.message));
        return Err(ReadError {
            message: messages::URL_FILE_HAS_NO_VALUES.to_string(),
            detail: first_problem,
        });
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use ou_cache::LocalCacheBackend;
    use ou_config::EnvSource;
    use ou_db_pg::{InMemoryPgExecutor, PgService, PgServiceConfig};
    use sqlx::postgres::PgPoolOptions;

    #[test]
    fn a_list_is_read_again_on_its_schedule_and_within_the_hour_after_a_failure() {
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .unwrap_or_default();
        assert_eq!(
            next_read_at(Some("Every Hour"), now),
            now + Duration::hours(1)
        );
        assert_eq!(
            next_read_at(Some("Every 6 Hours"), now),
            now + Duration::hours(6)
        );
        assert_eq!(
            next_read_at(Some("Every Day"), now),
            now + Duration::days(1)
        );
        assert_eq!(next_read_at(Some("Hourly"), now), now + Duration::hours(1));
        assert_eq!(next_read_at(None, now), now + Duration::hours(1));
        assert_eq!(retry_at(Some("Every Day"), now), now + Duration::hours(1));
        assert_eq!(retry_at(Some("Every Hour"), now), now + Duration::hours(1));
    }

    #[test]
    fn a_web_page_is_no_list() {
        assert!(looks_like_web_page("\n  <!DOCTYPE html><html>"));
        assert!(looks_like_web_page("<HTML lang=en>"));
        assert!(!looks_like_web_page("alice\nbob\n"));
        assert!(!looks_like_web_page(&format!("{}<html>", "x".repeat(600))));
    }

    #[test]
    fn a_file_is_a_list_only_with_a_value_the_list_takes() {
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .unwrap_or_default();
        assert_eq!(
            read_file("<!doctype html>", Some("User"), now)
                .err()
                .map(|error| error.message),
            Some(messages::URL_FILE_IS_WEB_PAGE.to_string())
        );
        assert_eq!(
            read_file("not an address\n", Some("IP Address"), now).err(),
            Some(ReadError {
                message: messages::URL_FILE_HAS_NO_VALUES.to_string(),
                detail: Some(
                    "Line 1: Enter an IP address, a range such as 10.20.0.0/16, or a pattern with *."
                        .to_string()
                ),
            })
        );
        assert_eq!(
            read_file("# nothing\n", Some("User"), now).err(),
            Some(ReadError {
                message: messages::URL_FILE_HAS_NO_VALUES.to_string(),
                detail: None,
            })
        );
        let large = "a\n".repeat(IMPORT_MAX_CHARACTERS / 2 + 1);
        assert_eq!(
            read_file(&large, Some("User"), now)
                .err()
                .map(|error| error.message),
            Some(messages::URL_FILE_TOO_LARGE.to_string())
        );
        assert_eq!(
            read_file("alice\n", Some("User"), now).map(|parsed| parsed.values.len()),
            Ok(1)
        );
    }

    #[test]
    fn read_nows_answer_names_what_the_read_did() {
        let outcome = ReadOutcome {
            summary: None,
            error: Some(messages::URL_NOT_READ.to_string()),
            error_detail: Some("Could not reach data source: Timeout Error.".to_string()),
            is_read: true,
        };
        assert_eq!(
            outcome.to_json(),
            json!({
                "error": messages::URL_NOT_READ,
                "errorDetail": "Could not reach data source: Timeout Error.",
                "added": 0, "removed": 0, "unchanged": 0, "problemCount": 0, "valueCount": 0,
            })
        );
    }

    #[tokio::test]
    async fn watchlist_url_reads_blocks_private_addresses_when_billing_enabled_even_if_env_false(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPoolOptions::new().connect_lazy("postgres://127.0.0.1:1/unused")?;
        let service = Arc::new(PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        ));
        let cloud_env = Arc::new(EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]));
        let cloud = WatchlistUrlReads::new(
            ExecutorDeps::new(
                pool.clone(),
                Arc::clone(&service),
                Arc::new(LocalCacheBackend::new(64)),
            )
            .with_env(cloud_env)
            .with_billing_enabled(true),
        );
        for url in ["http://10.0.0.1/", "http://192.168.1.10/"] {
            assert!(
                cloud.transport.assert_url_allowed(url).await.is_err(),
                "cloud WatchlistUrlReads must block {url}"
            );
        }

        let self_hosted_env = Arc::new(EnvSource::from_pairs([
            ("BILLING_ENABLED", "false"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]));
        let self_hosted = WatchlistUrlReads::new(
            ExecutorDeps::new(pool, service, Arc::new(LocalCacheBackend::new(64)))
                .with_env(self_hosted_env)
                .with_billing_enabled(false),
        );
        for url in ["http://10.0.0.1/", "http://192.168.1.10/"] {
            assert!(
                self_hosted.transport.assert_url_allowed(url).await.is_ok(),
                "self-hosted WatchlistUrlReads must allow {url}"
            );
        }
        Ok(())
    }
}
