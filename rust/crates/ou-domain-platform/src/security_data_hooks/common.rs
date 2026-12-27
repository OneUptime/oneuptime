//! What the hooks of this module share: what they reach beside their `PgService`, the tables
//! and columns they read, the moments and callers they weigh as Node does, and the jobs they
//! queue on the worker queue.

use crate::data_security::linked_fixes::DataSecurityLinkedFixStarter;
use crate::security_case_pull_request_follower::ShippedLinkDeploys;
use crate::security_protected_addresses::ProtectedAddresses;
use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use ou_cache::CacheBackend;
use ou_code_host::linked_pull_requests::LinkedPullRequestStates;
use ou_db_pg::{DbError, HeldPermissions, InteractionProps, PgRow, UpdateBy, UserType};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_http_kit::ssrf::SsrfPolicy;
use ou_jobs::{runbook_execution_job, EnqueueJob, JobError, PgJobQueue};
use ou_model_hooks::DashboardUrl;
use ou_schema_ir::PgTableDescriptor;
use ou_security::log_parsers::js::js_trim;
use ou_security::log_parsers::ocsf::OcsfSeverity;
use ou_workers::queues::QueueName;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use std::time::Duration;

/// What the hooks reach beside the database their `PgService` runs on: the PostgreSQL pool the
/// worker queue (`ou_jobs`) and Node's writes without hooks use, and Valkey, where Node's
/// `GlobalCache` keeps what the other processes read. Either may be absent - a test, a process
/// with no Valkey - and what needs it is then left undone, as Node leaves it when its queue or
/// cache cannot be reached.
#[derive(Clone, Default)]
pub struct SecurityDataHookDeps {
    /// The PostgreSQL pool.
    pub postgres: Option<PgPool>,
    /// Valkey.
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// Where the dashboard is, for the links a feed item writes.
    pub dashboard_url: DashboardUrl,
    /// What a project protects, which no block may touch; `None` without PostgreSQL, when a
    /// block of an address is refused as one whose protection could not be read.
    pub protected_addresses: Option<Arc<ProtectedAddresses>>,
    /// What reads the state of a pull request a person links to a security case
    /// (`LinkedPullRequestReader`); without it no link can be followed, and each is refused
    /// saying so.
    pub linked_pull_requests: Option<Arc<dyn LinkedPullRequestStates>>,
    /// What finds the deploy that shipped a pull request linked to a security case
    /// (`FixProductionVerifier.findDeployContainingFix`); without it one linked merged already is
    /// followed to its deploy by the job alone.
    pub linked_fix_deploys: Option<Arc<dyn ShippedLinkDeploys>>,
    /// What starts following a pull request linked to a Data Security issue once it is kept
    /// (`DataSecurityLinkedFixes.startFollowing`): takes a leak's baseline at once and checks an
    /// already-merged fix immediately.
    pub data_security_linked_fixes: Option<Arc<dyn DataSecurityLinkedFixStarter>>,
    /// Cloud API client (`AWS`, `Azure`, `GCP`) for Cloud WAF access checks in model hooks.
    pub clouds: Option<Arc<Clouds>>,
    /// Primary `ENCRYPTION_SECRET` for decrypting `CloudConnection.secrets`.
    pub encryption_secret: String,
    /// Optional previous `ENCRYPTION_SECRET_PREVIOUS`.
    pub previous_encryption_secret: Option<String>,
}

impl SecurityDataHookDeps {
    /// The hooks' reach: `postgres` and `cache`, with the dashboard where Node's is when nothing
    /// is set, and what a project protects read from `postgres` with no OneUptime Cloud probe
    /// addresses.
    pub fn new(postgres: Option<PgPool>, cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self {
            protected_addresses: postgres.clone().map(|pool| {
                Arc::new(ProtectedAddresses::new(
                    pool,
                    String::new(),
                    SsrfPolicy::default(),
                ))
            }),
            postgres,
            cache,
            dashboard_url: DashboardUrl::default(),
            linked_pull_requests: None,
            linked_fix_deploys: None,
            data_security_linked_fixes: None,
            clouds: None,
            encryption_secret: String::new(),
            previous_encryption_secret: None,
        }
    }

    /// The same, reading what a project protects with `protected_addresses`: the server's.
    #[must_use]
    pub fn with_protected_addresses(
        mut self,
        protected_addresses: Arc<ProtectedAddresses>,
    ) -> Self {
        self.protected_addresses = Some(protected_addresses);
        self
    }

    /// The same, with the dashboard at `dashboard_url`.
    pub fn with_dashboard_url(mut self, dashboard_url: DashboardUrl) -> Self {
        self.dashboard_url = dashboard_url;
        self
    }

    /// The same, reading linked pull requests with `reader`.
    pub fn with_linked_pull_requests(mut self, reader: Arc<dyn LinkedPullRequestStates>) -> Self {
        self.linked_pull_requests = Some(reader);
        self
    }

    /// The same, finding the deploys of linked pull requests with `deploys`.
    pub fn with_linked_fix_deploys(mut self, deploys: Arc<dyn ShippedLinkDeploys>) -> Self {
        self.linked_fix_deploys = Some(deploys);
        self
    }

    /// The same, starting production follow-up for Data Security linked fixes with `starter`.
    pub fn with_data_security_linked_fixes(
        mut self,
        starter: Arc<dyn DataSecurityLinkedFixStarter>,
    ) -> Self {
        self.data_security_linked_fixes = Some(starter);
        self
    }

    /// The same, calling AWS / Azure / Google Cloud APIs with `clouds`.
    pub fn with_clouds(mut self, clouds: Arc<Clouds>) -> Self {
        self.clouds = Some(clouds);
        self
    }

    /// The same, decrypting cloud connection secrets with `encryption_secret` (and optional previous secret).
    pub fn with_encryption_secrets(
        mut self,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        self.encryption_secret = encryption_secret.into();
        self.previous_encryption_secret = previous_encryption_secret;
        self
    }
}

impl std::fmt::Debug for SecurityDataHookDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecurityDataHookDeps")
            .field("postgres", &self.postgres.is_some())
            .field("cache", &self.cache.is_some())
            .field("dashboard_url", &self.dashboard_url.as_str())
            .field("linked_pull_requests", &self.linked_pull_requests.is_some())
            .field("linked_fix_deploys", &self.linked_fix_deploys.is_some())
            .field(
                "data_security_linked_fixes",
                &self.data_security_linked_fixes.is_some(),
            )
            .finish()
    }
}

/// The table `name`, which a hook reads or writes beside its own.
pub fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    ou_db_pg::metadata::find_table(name)
        .ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

/// A select of `columns`.
pub fn select(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

/// An object of `entries`: a query, or a record.
pub fn object<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

/// The id `row` holds under `column`, if any.
pub fn id_of(row: &PgRow, column: &str) -> Option<String> {
    row.get(column).and_then(ou_db_pg::relation_id::read)
}

/// Whether an update that names the record `new` changes the column `column` of `row`.
pub fn is_another(new: Option<&str>, row: &PgRow, column: &str) -> bool {
    new.map(str::to_ascii_lowercase) != id_of(row, column).map(|id| id.to_ascii_lowercase())
}

/// The text `row` holds under `column`, if any.
pub fn text_of<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    row.get(column).and_then(Value::as_str)
}

/// The text `row` holds under `column`, when JavaScript reads it as true: neither absent, `null`
/// nor empty.
pub fn truthy_text_of<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    text_of(row, column).filter(|text| !text.is_empty())
}

/// The moment `value` holds as Node's `new Date(value)` reads what a request or a row holds:
/// text with its offset, or in UTC without one; a number of milliseconds; a `Date` or
/// `DateTime` on the wire. `None` for anything else, Node's invalid date.
pub fn date_of(value: &Value) -> Option<DateTime<Utc>> {
    let text = match value {
        Value::String(text) => text.as_str(),
        Value::Number(ms) => return DateTime::from_timestamp_millis(ms.as_i64()?),
        Value::Object(wire)
            if matches!(
                wire.get("_type").and_then(Value::as_str),
                Some("Date" | "DateTime")
            ) =>
        {
            wire.get("value")?.as_str()?
        }
        _ => return None,
    };
    let text = text.trim();
    let at = DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            ["%Y-%m-%d %H:%M:%S%.f%#z", "%Y-%m-%dT%H:%M:%S%.f%#z"]
                .iter()
                .find_map(|format| DateTime::parse_from_str(text, format).ok())
                .map(|at| at.with_timezone(&Utc))
        })
        .or_else(|| {
            [
                "%Y-%m-%d %H:%M:%S%.f",
                "%Y-%m-%dT%H:%M:%S%.f",
                "%Y-%m-%dT%H:%M",
            ]
            .iter()
            .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
            .or_else(|| {
                NaiveDate::parse_from_str(text, "%Y-%m-%d")
                    .ok()
                    .and_then(|day| day.and_hms_opt(0, 0, 0))
            })
            .map(|at| at.and_utc())
        })?;
    // A JavaScript Date holds whole milliseconds.
    DateTime::from_timestamp_millis(at.timestamp_millis())
}

/// A moment as Node writes a `Date` to JSON: UTC, to the millisecond.
pub fn date_text(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Has an update that turns a security source on read from now, never what arrived before, and
/// takes the error of before off it. A source that is on already goes on where it was.
pub(super) fn read_from_now_once_on(update_by: &mut UpdateBy) {
    if update_by.data.get("isEnabled") != Some(&Value::Bool(true)) {
        return;
    }
    let now = date_text(Utc::now());
    for (column, value) in [
        (
            "cursor",
            format!(r#"CASE WHEN "isEnabled" THEN "cursor" ELSE '{now}' END"#),
        ),
        (
            "lastError",
            r#"CASE WHEN "isEnabled" THEN "lastError" END"#.to_string(),
        ),
    ] {
        update_by.row_write_sql.insert(column.to_string(), value);
    }
}

/// Now, as a JavaScript `Date` holds it: whole milliseconds.
pub(crate) fn now() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_millis(now.timestamp_millis()).unwrap_or(now)
}

/// The severities a connected product's alert, or a threat in the project's logs, may open cases
/// from.
const CASE_SEVERITIES: [OcsfSeverity; 4] = [
    OcsfSeverity::Low,
    OcsfSeverity::Medium,
    OcsfSeverity::High,
    OcsfSeverity::Critical,
];
/// What a write that names another one is told.
const CASE_SEVERITY_REFUSED: &str =
    "Open Cases From Severity must be Low, Medium, High or Critical. Leave it empty to open no cases.";

/// Holds the severity a write has cases open from to those four, and spells it as the Dashboard
/// does. Empty or null opens none.
pub(super) fn settle_case_minimum_severity(data: &mut PgRow) -> Result<(), DbError> {
    let Some(severity) = data
        .get_mut("caseMinimumSeverity")
        .filter(|severity| !severity.is_null())
    else {
        return Ok(());
    };
    let given = severity.as_str().map(js_trim);
    if given == Some("") {
        return Ok(());
    }
    let known = CASE_SEVERITIES
        .into_iter()
        .find(|known| given.is_some_and(|given| given.eq_ignore_ascii_case(known.as_str())))
        .ok_or_else(|| DbError::BadData(CASE_SEVERITY_REFUSED.to_string()))?;
    *severity = json!(known.as_str());
    Ok(())
}

/// Whether a person makes the write: a signed-in user or a master admin, never OneUptime itself
/// nor an API key or a workflow (Node's `isPerson`).
pub(crate) fn is_person(props: &InteractionProps) -> bool {
    !props.is_root && matches!(props.user_type, UserType::User | UserType::MasterAdmin)
}

/// The person who makes the write, when a person does.
pub(crate) fn person_of(props: &InteractionProps) -> Option<&str> {
    props.user_id.as_deref().filter(|_| is_person(props))
}

/// Whether the caller holds one of `accepted` in `project_id`: an allow row or a global
/// permission for one of them, and no block with no labels on any of them; a project awaiting
/// the session's SSO sign-in is weighed with its own rows alone. Never a bypass for OneUptime or
/// a master admin, which each caller weighs itself (Node's `CallerPermission.holdsAnyOf`).
pub(crate) fn holds_any_of(props: &InteractionProps, project_id: &str, accepted: &[&str]) -> bool {
    let access = props.tenant_access(project_id);
    let rows = access.map_or(&[][..], |access| access.permissions.as_slice());
    let global = match &props.user_global_access_permission {
        Some(global) if !access.is_some_and(|access| access.is_sso_sign_in_awaited) => {
            global.global_permissions.as_slice()
        }
        _ => &[],
    };
    let held = HeldPermissions::from_rows(rows, global);
    held.find_table_wide_block(accepted).is_none() && held.is_granted_any(accepted, None)
}

/// A job for Node's worker queue, as Node's `Queue.addJob(QueueName.Worker, ...)` queues it and
/// the Rust worker reads it (`WorkerRuntime::enqueue_named_job`'s envelope): `name` with `data`,
/// due after `delay`. Of one `key` one job waits at most and one runs at a time: asked for while
/// it waits, it adds nothing; asked for while it runs, it runs once more after that, for the one
/// that runs has read already how things were (`deduplication: { id, keepLastIfActive: true }`).
pub fn worker_job(name: &str, data: Value, delay: Duration, key: Option<String>) -> EnqueueJob {
    let due_at = chrono::Duration::from_std(delay)
        .ok()
        .and_then(|delay| Utc::now().checked_add_signed(delay))
        .unwrap_or_else(Utc::now);
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": name,
            "isScheduledRun": false,
            "dueAt": due_at.to_rfc3339(),
            "data": data,
        }),
    );
    job.max_attempts = QueueName::Worker.policy().retry.max_attempts;
    job.delay = delay;
    job.waiting_dedup_key = key;
    job
}

/// Queues `job` on the worker queue in `postgres`, or logs why it could not be under `what`:
/// whether it is queued - or waits already, under its key. What queues a job never fails for
/// its queue, as Node's never does.
pub async fn enqueue(postgres: Option<&PgPool>, job: &EnqueueJob, what: &str) -> bool {
    let Some(pool) = postgres else {
        tracing::error!("{what} the worker queue is not reachable from this process");
        return false;
    };
    match PgJobQueue::new(pool.clone()).enqueue(job).await {
        Ok(_) => true,
        Err(error) => {
            tracing::error!(error = %error, "{what}");
            false
        }
    }
}

/// Queues `job` in the transaction that `connection` is in: once what that writes is there, so is
/// the job, whatever happens to the server next. Nothing is queued in a database that has no queue,
/// as that of a test of something else.
///
/// # Errors
///
/// When it cannot be queued. The transaction is to be taken back then: whoever writes that again
/// queues the job with it.
pub async fn enqueue_with(connection: &mut PgConnection, job: &EnqueueJob) -> Result<(), JobError> {
    let has_queue: bool = sqlx::query_scalar(r#"SELECT to_regclass('ou_jobs') IS NOT NULL"#)
        .fetch_one(&mut *connection)
        .await?;
    if !has_queue {
        tracing::warn!(queue = %job.queue, "there is no table of jobs, so what was written has none");
        return Ok(());
    }
    PgJobQueue::enqueue_on(connection, job).await
}

/// Enqueues a single-attempt `Runbook:Execute` job on the `Runbook` queue for `execution_id`
/// (`RunbookStarter.enqueueExecution`).
///
/// # Errors
///
/// When the `ou_jobs` row cannot be written.
pub async fn enqueue_runbook_execution_job(
    pool: &PgPool,
    execution_id: uuid::Uuid,
    now: DateTime<Utc>,
) -> Result<(), String> {
    PgJobQueue::new(pool.clone())
        .enqueue(&runbook_execution_job(execution_id, now, Duration::ZERO))
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";

    fn at(text: &str) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|at| at.with_timezone(&Utc))
    }

    #[test]
    fn a_moment_is_read_as_a_javascript_date_reads_it() {
        assert_eq!(
            date_of(&json!(" 2026-01-05T10:00:00+01:00 ")),
            at("2026-01-05T09:00:00Z")
        );
        assert_eq!(
            date_of(&json!("2026-01-05T10:00:00.123456Z")),
            at("2026-01-05T10:00:00.123Z")
        );
        assert_eq!(
            date_of(&json!("2026-01-05T10:00:00.25+00")),
            at("2026-01-05T10:00:00.250Z")
        );
        assert_eq!(
            date_of(&json!("2026-01-05 10:00:00.250")),
            at("2026-01-05T10:00:00.250Z")
        );
        assert_eq!(
            date_of(&json!("2026-01-05T10:00")),
            at("2026-01-05T10:00:00Z")
        );
        assert_eq!(date_of(&json!("2026-01-05")), at("2026-01-05T00:00:00Z"));
        assert_eq!(
            date_of(&json!(1_767_607_200_000_i64)),
            at("2026-01-05T10:00:00Z")
        );
        assert_eq!(
            date_of(&json!({"_type": "DateTime", "value": "2026-01-05T10:00:00Z"})),
            at("2026-01-05T10:00:00Z")
        );
        assert_eq!(
            date_of(&json!({"_type": "Name", "value": "2026-01-05"})),
            None
        );
        assert_eq!(date_of(&json!({"_type": "Date", "value": 5})), None);
        assert_eq!(date_of(&json!("soon")), None);
        assert_eq!(date_of(&json!(true)), None);
        assert_eq!(date_of(&json!(1.5)), None);
        assert_eq!(
            at("2026-01-05T10:00:00.120Z").map(date_text).as_deref(),
            Some("2026-01-05T10:00:00.120Z")
        );
    }

    #[test]
    fn a_person_is_a_signed_in_user_or_a_master_admin() {
        let person = InteractionProps::for_user("u", Some(PROJECT));
        assert!(is_person(&person));
        assert_eq!(person_of(&person), Some("u"));
        let key = InteractionProps::for_api_key(PROJECT, "k", None::<&str>);
        assert!(!is_person(&key));
        assert_eq!(person_of(&key), None);
        assert!(!is_person(&InteractionProps::root()));
    }

    #[test]
    fn a_permission_is_held_by_a_row_or_a_global_permission_and_lost_to_a_block() {
        let mut props = InteractionProps::for_user("u", Some(PROJECT));
        let with = |props: &mut InteractionProps, rows: Vec<UserPermission>, awaited: bool| {
            props.user_tenant_access_permission.insert(
                PROJECT.to_string(),
                UserTenantAccessPermission {
                    permissions: rows,
                    is_sso_sign_in_awaited: awaited,
                },
            );
        };
        assert!(!holds_any_of(&props, PROJECT, &["SecurityAdmin"]));
        with(
            &mut props,
            vec![UserPermission::allow("SecurityAdmin")],
            false,
        );
        assert!(holds_any_of(
            &props,
            PROJECT,
            &["ProjectOwner", "SecurityAdmin"]
        ));
        with(
            &mut props,
            vec![
                UserPermission::allow("SecurityAdmin"),
                UserPermission::block("ProjectOwner"),
            ],
            false,
        );
        assert!(!holds_any_of(
            &props,
            PROJECT,
            &["ProjectOwner", "SecurityAdmin"]
        ));
        with(&mut props, Vec::new(), false);
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![PROJECT.to_string()],
            global_permissions: vec!["SecurityAdmin".to_string()],
        });
        assert!(holds_any_of(&props, PROJECT, &["SecurityAdmin"]));
        with(&mut props, Vec::new(), true);
        assert!(!holds_any_of(&props, PROJECT, &["SecurityAdmin"]));
    }

    #[test]
    fn a_job_is_queued_in_the_envelope_the_worker_reads() {
        let job = worker_job(
            "Some:Job",
            json!({"projectId": PROJECT}),
            Duration::from_secs(5),
            Some("some-job".to_string()),
        );
        assert_eq!(job.queue, "Worker");
        assert_eq!(job.payload["jobName"], "Some:Job");
        assert_eq!(job.payload["isScheduledRun"], false);
        assert_eq!(job.payload["data"]["projectId"], PROJECT);
        assert!(job.payload["dueAt"]
            .as_str()
            .and_then(|due| DateTime::parse_from_rfc3339(due).ok())
            .is_some());
        assert_eq!(job.delay, Duration::from_secs(5));
        assert_eq!(job.waiting_dedup_key.as_deref(), Some("some-job"));
        assert_eq!(job.idempotency_key, None);
        assert_eq!(
            job.max_attempts,
            QueueName::Worker.policy().retry.max_attempts
        );
    }

    #[test]
    fn the_deps_say_what_they_reach_and_a_table_is_found_by_name() {
        assert_eq!(
            format!("{:?}", SecurityDataHookDeps::default()),
            "SecurityDataHookDeps { postgres: false, cache: false, dashboard_url: \"http://localhost/dashboard\", linked_pull_requests: false, linked_fix_deploys: false, data_security_linked_fixes: false }"
        );
        assert!(table("SecurityBlock").is_ok());
        assert!(
            matches!(table("NoSuchTable"), Err(DbError::Database(message)) if message == "No table is named NoSuchTable.")
        );
    }
}
