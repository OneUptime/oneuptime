//! Master-admin health remediation action handlers (`POST /api/admin/health/actions/{kind}`).

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::Extension;
use chrono::Utc;
use ou_log_redaction::scrub_secrets_from_message;
use ou_wire::ExceptionCode;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::answers::{exception_answer, request_id};
use crate::master_admin_auth::MasterAdminPrincipal;
use crate::AdminState;

use super::*;

// ---------------------------------------------------------------------------
// 18. Health Actions (`POST /api/admin/health/actions/{kind}`)
// ---------------------------------------------------------------------------

/// The fixes OneUptime Health runs itself, when a master admin presses them
/// (`App/API/AdminHealthActions.ts`): `POST /api/admin/health/actions/<kind>`
/// with the fields the page sends (`INSTALLATION_HEALTH_ACTION_FIELDS`),
/// answering `InstallationHealthActionAnswer` - `{kind, isDone, words,
/// values}` and what the fix did. As Node's `answerInstallationHealthAction`:
/// the request read, what this server cannot run refused, then the master
/// admin's own session confirmed it's theirs (their password again, unless
/// they confirmed lately), then the fix run. Each fix that ran, or failed, is
/// recorded in OneUptime Health > Instance Logs. The kill and end fixes are
/// the Enterprise Edition's.
pub(crate) async fn handle_post_health_action(
    State(state): State<AdminState>,
    Path(kind): Path<String>,
    Extension(principal): Extension<MasterAdminPrincipal>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let payload: Value = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => return bad_data(&headers, "Request body must be valid JSON."),
        }
    };
    let user_id = principal.user_id.as_deref();

    if !HEALTH_ACTION_KINDS.contains(&kind.as_str()) {
        return bad_data(
            &headers,
            &format!(
                "OneUptime Health runs no fix named {kind}. Name one of: {}.",
                HEALTH_ACTION_KINDS.join(", ")
            ),
        );
    }
    if matches!(
        kind.as_str(),
        "kill-clickhouse-mutation" | "terminate-postgres-backend"
    ) {
        if let Err(unavailable) = state
            .enterprise_features
            .feature_availability("instance-health")
        {
            return exception_answer(
                ExceptionCode::PaymentRequiredException,
                unavailable.message(),
                &request_id(&headers),
            );
        }
    }

    let request = match read_action_request(&kind, &payload) {
        Ok(request) => request,
        Err(message) => return bad_data(&headers, &message),
    };

    // What this server cannot run is refused before anyone is asked for a password.
    if let Err(message) = assert_action_runs_here(&state, &request) {
        return bad_data(&headers, &message);
    }

    // Their password again, unless their session confirmed it's them lately.
    if let Err(refusal) = assert_session_confirmed(&state, &principal).await {
        return crate::answers::exception_answer_with_details(
            refusal.code,
            &refusal.message,
            &refusal.details,
            &request_id(&headers),
        );
    }

    let answer = match request {
        ActionRequest::EnableClickhousePruning { trigger, target } => {
            turn_on_clickhouse_pruning(&state, trigger, target, user_id).await
        }
        ActionRequest::SendTestEmail => send_test_email(&state, user_id).await,
        ActionRequest::RetryFailedJobs { queue } => {
            retry_failed_jobs(&state, &queue, user_id).await
        }
        ActionRequest::RerunPendingMigrations => rerun_pending_migrations(&state, user_id).await,
        ActionRequest::AdoptEncryptionSecret => adopt_encryption_secret(&state, user_id).await,
        ActionRequest::KillClickhouseMutation {
            database,
            table,
            mutation,
        } => kill_clickhouse_mutation(&state, &database, &table, &mutation, user_id).await,
        ActionRequest::TerminatePostgresBackend { pid } => {
            terminate_postgres_backend(&state, pid, user_id).await
        }
    };

    let refusal = match answer {
        Ok(answer) => return json_ok(answer),
        Err(refusal) => refusal,
    };
    // What failed is recorded too: a retry's failure by its own trail.
    if kind != "retry-failed-jobs" {
        let label = crate::health_catalogue::catalogue()
            .action_words
            .get(kind.as_str())
            .map(|words| words.label.clone())
            .unwrap_or_else(|| kind.clone());
        let reason = scrub_secrets_from_message(refusal.message());
        record_health_action_with(
            &state,
            &kind,
            false,
            "failed",
            &[
                ("action", log_term(&label, false)),
                ("reason", Value::String(reason)),
            ],
            user_id,
        )
        .await;
    }
    match refusal {
        ActionRefusal::BadData(message) => bad_data(&headers, &message),
        ActionRefusal::NotAuthenticated(message) => exception_answer(
            ExceptionCode::NotAuthenticatedException,
            &message,
            &request_id(&headers),
        ),
        ActionRefusal::Failed(message) => server_error(&headers, &message),
    }
}

/// Every fix OneUptime Health names (`InstallationHealthActionKind`).
const HEALTH_ACTION_KINDS: &[&str] = &[
    "enable-clickhouse-pruning",
    "send-test-email",
    "retry-failed-jobs",
    "rerun-pending-migrations",
    "adopt-encryption-secret",
    "kill-clickhouse-mutation",
    "terminate-postgres-backend",
];

/// Why "Run the migrations again" does not run here: a migrate Job applies them.
pub const MIGRATIONS_APPLIED_BY_A_JOB: &str = "This server does not apply the migrations: RUN_DATABASE_MIGRATIONS_ON_BOOT is false, so a migrate Job applies them. Run the Job again, as OneUptime Health's fix says.";

/// Why adopting ENCRYPTION_SECRET did not run: PostgreSQL is not connected
/// (`ADOPTION_REFUSED_UNCONNECTED`).
pub const ADOPTION_REFUSED_UNCONNECTED: &str =
    "PostgreSQL is not connected: the database's key was not changed.";

/// A fix, as its request asks it (`InstallationHealthActionRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ActionRequest {
    EnableClickhousePruning {
        trigger: u8,
        target: u8,
    },
    SendTestEmail,
    RetryFailedJobs {
        queue: String,
    },
    RerunPendingMigrations,
    AdoptEncryptionSecret,
    KillClickhouseMutation {
        database: String,
        table: String,
        mutation: String,
    },
    TerminatePostgresBackend {
        pid: i32,
    },
}

/// The fix `kind` asks, with the fields of its request
/// (`readInstallationHealthActionRequest`); what is wrong with them otherwise.
pub(super) fn read_action_request(kind: &str, payload: &Value) -> Result<ActionRequest, String> {
    match kind {
        "enable-clickhouse-pruning" => {
            let trigger = read_percent(payload.get("triggerPercent"), "pruning trigger")?;
            let target = read_percent(payload.get("targetPercent"), "pruning target")?;
            if target >= trigger {
                return Err(
                    "The pruning target must be lower than the pruning trigger.".to_string(),
                );
            }
            Ok(ActionRequest::EnableClickhousePruning { trigger, target })
        }
        "retry-failed-jobs" => payload
            .get("queue")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|queue| is_queue_name(queue))
            .map(|queue| ActionRequest::RetryFailedJobs {
                queue: queue.to_string(),
            })
            .ok_or_else(|| {
                "Name the queue whose failed jobs to retry, as the Background Queues page lists it."
                    .to_string()
            }),
        "kill-clickhouse-mutation" => Ok(ActionRequest::KillClickhouseMutation {
            database: read_clickhouse_name(payload.get("database"), "database")?,
            table: read_clickhouse_name(payload.get("table"), "table")?,
            mutation: read_clickhouse_name(payload.get("mutation"), "mutation")?,
        }),
        "terminate-postgres-backend" => read_pid(payload.get("pid"))
            .map(|pid| ActionRequest::TerminatePostgresBackend { pid })
            .ok_or_else(|| {
                "Name the PostgreSQL process to end by its process ID, as the PostgreSQL page lists it."
                    .to_string()
            }),
        "send-test-email" => Ok(ActionRequest::SendTestEmail),
        "rerun-pending-migrations" => Ok(ActionRequest::RerunPendingMigrations),
        "adopt-encryption-secret" => Ok(ActionRequest::AdoptEncryptionSecret),
        other => Err(format!("OneUptime Health runs no fix named {other}.")),
    }
}

/// Refuses what this server cannot run, before anyone is asked for a
/// password (`assertInstallationHealthActionRunsHere`): the migrations,
/// where a migrate Job applies them; and adopting ENCRYPTION_SECRET while a
/// rotation is under way, which marks the database as the new key's itself.
pub(super) fn assert_action_runs_here(
    state: &AdminState,
    request: &ActionRequest,
) -> Result<(), String> {
    match request {
        ActionRequest::AdoptEncryptionSecret if state.encryption_secrets().previous().is_some() => {
            Err(ou_ops::encryption_secret::ADOPTION_REFUSED_WHILE_ROTATING_MESSAGE.to_string())
        }
        ActionRequest::RerunPendingMigrations if !state.applies_migrations() => {
            Err(MIGRATIONS_APPLIED_BY_A_JOB.to_string())
        }
        _ => Ok(()),
    }
}

/// The master admin's own session confirmed it's theirs lately
/// (`MasterAdminAuthorization.assertSessionConfirmed`): refused otherwise, and
/// when this server cannot ask - never a fix run unasked.
async fn assert_session_confirmed(
    state: &AdminState,
    principal: &MasterAdminPrincipal,
) -> Result<(), crate::health_actions::SessionRefusal> {
    let Some(confirmation) = state.session_confirmation() else {
        return Err(crate::health_actions::SessionRefusal {
            code: ExceptionCode::ServiceUnavailableException,
            message: crate::health_actions::SESSION_CONFIRMATION_UNAVAILABLE.to_string(),
            details: serde_json::Map::new(),
        });
    };
    confirmation
        .assert_confirmed(
            principal.user_id.as_deref(),
            principal.session_id.as_deref(),
        )
        .await
}

/// Why a fix did not run, or failed.
#[derive(Debug)]
enum ActionRefusal {
    /// This server cannot run it now (`BadDataException`).
    BadData(String),
    /// It needs the master admin signed in (`NotAuthenticatedException`).
    NotAuthenticated(String),
    /// It ran, and failed.
    Failed(String),
}

impl ActionRefusal {
    /// What the master admin is told.
    fn message(&self) -> &str {
        match self {
            Self::BadData(message) | Self::NotAuthenticated(message) | Self::Failed(message) => {
                message
            }
        }
    }
}

/// A whole number of percent from 1 to 100, as a number or as text (`readPercent`).
pub(super) fn read_percent(value: Option<&Value>, what: &str) -> Result<u8, String> {
    let percent = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !text.trim().is_empty() => text.trim().parse::<f64>().ok(),
        _ => None,
    };
    percent
        .filter(|percent| percent.fract() == 0.0 && (1.0..=100.0).contains(percent))
        .and_then(|percent| u8::try_from(percent as i64).ok())
        .ok_or_else(|| format!("The {what} must be a whole number of percent from 1 to 100."))
}

/// A name as the ClickHouse page lists it: text of at most 200 characters (`readName`).
pub(super) fn read_clickhouse_name(value: Option<&Value>, what: &str) -> Result<String, String> {
    match value.and_then(Value::as_str) {
        Some(name) if !name.trim().is_empty() && name.chars().count() <= 200 => {
            Ok(name.to_string())
        }
        _ => Err(format!(
            "Name the {what}, as the ClickHouse page lists it, in text of at most 200 characters."
        )),
    }
}

/// A PostgreSQL process ID, as a number or as text.
pub(super) fn read_pid(value: Option<&Value>) -> Option<i32> {
    let pid = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) if !text.trim().is_empty() => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    (pid.fract() == 0.0 && pid > 0.0 && pid <= f64::from(i32::MAX))
        .then(|| i32::try_from(pid as i64).ok())
        .flatten()
}

/// A queue's name, as the queues name themselves.
pub(super) fn is_queue_name(queue: &str) -> bool {
    !queue.is_empty()
        && queue.len() <= 100
        && queue
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'.'))
}

/// Text quoted for ClickHouse (`quoteClickhouseString`).
pub(super) fn quote_clickhouse_string(text: &str) -> String {
    ou_db_ch::quote_clickhouse_string(text)
}

/// The answer of a fix that ran.
pub(super) fn action_answer(
    kind: &str,
    is_done: bool,
    words: Option<&str>,
    values: &[(&str, &str)],
) -> Value {
    let values: serde_json::Map<String, Value> = values
        .iter()
        .map(|(key, value)| ((*key).to_string(), Value::String((*value).to_string())))
        .collect();
    json!({
        "kind": kind,
        "isDone": is_done,
        "words": words
            .map(|key| crate::health_catalogue::catalogue().action_done(key))
            .filter(|words| !words.is_empty()),
        "values": values,
    })
}

async fn turn_on_clickhouse_pruning(
    state: &AdminState,
    trigger: u8,
    target: u8,
    user_id: Option<&str>,
) -> Result<Value, ActionRefusal> {
    let Some(pool) = state.postgres_pool() else {
        return Err(ActionRefusal::BadData(
            "PostgreSQL is not connected: automatic pruning was not turned on.".to_string(),
        ));
    };
    let saved: Option<bool> = sqlx::query_scalar(
        r#"UPDATE "GlobalConfig"
           SET "clickhouseDataPruningEnabled" = true,
               "clickhouseDataPruningThresholdPercent" = $1,
               "clickhouseDataPruningTargetPercent" = $2,
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
           RETURNING "clickhouseDataPruningEnabled""#,
    )
    .bind(i32::from(trigger))
    .bind(i32::from(target))
    .fetch_optional(pool)
    .await
    .map_err(|err| {
        tracing::error!(error = %err, "could not turn on automatic ClickHouse pruning");
        ActionRefusal::Failed(
            "Automatic pruning could not be turned on: the server's settings were not saved."
                .to_string(),
        )
    })?;
    if saved != Some(true) {
        return Err(ActionRefusal::Failed("Automatic pruning could not be turned on: the server's settings were not saved. Turn it on under ClickHouse capacity policy on the ClickHouse page of OneUptime Health.".to_string()));
    }
    let (trigger, target) = (trigger.to_string(), target.to_string());
    let values = [("trigger", trigger.as_str()), ("target", target.as_str())];
    record_health_action(
        state,
        "enable-clickhouse-pruning",
        true,
        "pruningOn",
        &values,
        user_id,
    )
    .await;
    Ok(action_answer(
        "enable-clickhouse-pruning",
        true,
        Some("pruningOn"),
        &values,
    ))
}

async fn retry_failed_jobs(
    state: &AdminState,
    queue: &str,
    user_id: Option<&str>,
) -> Result<Value, ActionRefusal> {
    let Some(pool) = state.postgres_pool() else {
        return Err(ActionRefusal::BadData(
            "PostgreSQL is not connected: no failed job was retried.".to_string(),
        ));
    };
    let count = super::queues::retry_queue_dead_letters(pool, Some(queue), None)
        .await
        .map_err(|err| {
            tracing::error!(error = %err, queue, "could not retry the queue's failed jobs");
            ActionRefusal::Failed(format!(
                "The failed jobs of the {queue} queue could not be retried."
            ))
        })?;
    super::queues::record_failed_jobs_audit(state, "retry", queue, None, count, user_id).await;
    let mut answer = action_answer("retry-failed-jobs", true, None, &[("queue", queue)]);
    answer["failedJobs"] = json!({
        "queue": queue,
        "job": Value::Null,
        "action": "retry",
        "count": count,
    });
    Ok(answer)
}

async fn kill_clickhouse_mutation(
    state: &AdminState,
    database: &str,
    table: &str,
    mutation: &str,
    user_id: Option<&str>,
) -> Result<Value, ActionRefusal> {
    let Some(ch) = state.clickhouse_client() else {
        return Err(ActionRefusal::BadData(
            "ClickHouse is not connected, so no mutation could be killed.".to_string(),
        ));
    };
    let filter = format!(
        "database = {} AND table = {} AND mutation_id = {}",
        quote_clickhouse_string(database),
        quote_clickhouse_string(table),
        quote_clickhouse_string(mutation)
    );
    let values = [
        ("mutation", mutation),
        ("database", database),
        ("table", table),
    ];
    #[derive(Deserialize)]
    struct Failing {
        #[serde(default)]
        failing: Value,
    }
    let failing = ch
        .query_json_rows::<Failing>(&format!(
            "SELECT count() AS failing FROM system.mutations WHERE {filter} AND is_done = 0 AND latest_fail_reason != ''"
        ))
        .await
        .map_err(|err| ActionRefusal::Failed(format!("ClickHouse did not say whether the mutation is failing: {err}")))?
        .first()
        .map(|row| parse_u64_json(&row.failing))
        .unwrap_or(0);
    if failing == 0 {
        return Ok(action_answer(
            "kill-clickhouse-mutation",
            false,
            Some("mutationNotFailing"),
            &values,
        ));
    }
    ch.execute(&format!("KILL MUTATION WHERE {filter}"))
        .await
        .map_err(|err| {
            ActionRefusal::Failed(format!("ClickHouse did not kill the mutation: {err}"))
        })?;
    record_health_action(
        state,
        "kill-clickhouse-mutation",
        true,
        "mutationKilled",
        &values,
        user_id,
    )
    .await;
    Ok(action_answer(
        "kill-clickhouse-mutation",
        true,
        Some("mutationKilled"),
        &values,
    ))
}

async fn terminate_postgres_backend(
    state: &AdminState,
    pid: i32,
    user_id: Option<&str>,
) -> Result<Value, ActionRefusal> {
    let Some(pool) = state.postgres_pool() else {
        return Err(ActionRefusal::BadData(
            "PostgreSQL is not connected, so no process could be ended.".to_string(),
        ));
    };
    let pid_text = pid.to_string();
    let values = [("pid", pid_text.as_str())];
    let blocking: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
             SELECT 1 FROM pg_stat_activity w
             WHERE w.pid <> pg_backend_pid() AND $1::int = ANY(pg_blocking_pids(w.pid))
           ) AND $1::int <> pg_backend_pid()"#,
    )
    .bind(pid)
    .fetch_one(pool)
    .await
    .map_err(|err| {
        ActionRefusal::Failed(format!(
            "PostgreSQL did not say whether the process blocks others: {err}"
        ))
    })?;
    let ended = blocking
        && sqlx::query_scalar::<_, bool>("SELECT pg_terminate_backend($1::int)")
            .bind(pid)
            .fetch_one(pool)
            .await
            .map_err(|err| {
                ActionRefusal::Failed(format!("PostgreSQL did not end the process: {err}"))
            })?;
    if !ended {
        return Ok(action_answer(
            "terminate-postgres-backend",
            false,
            Some("processNotBlocking"),
            &values,
        ));
    }
    record_health_action(
        state,
        "terminate-postgres-backend",
        true,
        "processEnded",
        &values,
        user_id,
    )
    .await;
    Ok(action_answer(
        "terminate-postgres-backend",
        true,
        Some("processEnded"),
        &values,
    ))
}

/// Records a fix in OneUptime Health > Instance Logs and the server's log
/// (`InstallationHealthActionAudit.record`), with values that are text.
async fn record_health_action(
    state: &AdminState,
    kind: &str,
    is_succeeded: bool,
    words: &str,
    values: &[(&str, &str)],
    user_id: Option<&str>,
) {
    let values: Vec<(&str, Value)> = values
        .iter()
        .map(|(key, value)| (*key, Value::String((*value).to_string())))
        .collect();
    record_health_action_with(state, kind, is_succeeded, words, &values, user_id).await;
}

/// A term of Instance Logs' words, translated with the sentence it goes into
/// (`getInstanceHealthLogTerm`): `{translatableTerm, inSentence}`.
fn log_term(text: &str, in_sentence: bool) -> Value {
    crate::instance_health_log::term(text, in_sentence)
}

/// Records a fix in OneUptime Health > Instance Logs and the server's log
/// (`InstallationHealthActionAudit.record`): its sentence of
/// `INSTALLATION_HEALTH_ACTION_AUDIT_WORDS` with who ran it, in English in
/// the message and the server's log, and as template and values for the
/// reader's language; what it is about - each value that is text or a
/// number, and the action - in its metadata. A record that fails is said in
/// the server's log, and the fix's answer stands.
async fn record_health_action_with(
    state: &AdminState,
    kind: &str,
    is_succeeded: bool,
    words: &str,
    values: &[(&str, Value)],
    user_id: Option<&str>,
) {
    let event_type = match kind {
        "enable-clickhouse-pruning" => "ClickHousePruningTurnedOn",
        "send-test-email" => "TestEmailSent",
        "rerun-pending-migrations" => "PendingMigrationsRun",
        "kill-clickhouse-mutation" => "ClickHouseMutationKilled",
        "terminate-postgres-backend" => "PostgresProcessEnded",
        "adopt-encryption-secret" => "EncryptionSecretAdopted",
        _ => "",
    };
    let mut message_values = serde_json::Map::new();
    let mut metadata = serde_json::Map::new();
    for (key, value) in values {
        message_values.insert((*key).to_string(), value.clone());
        if value.is_string() || value.is_number() {
            metadata.insert((*key).to_string(), value.clone());
        }
    }
    message_values.insert("who".to_string(), crate::instance_health_log::who(user_id));
    metadata.insert("action".to_string(), Value::String(kind.to_string()));
    metadata.insert(
        "byUserId".to_string(),
        user_id.map_or(Value::Null, |id| Value::String(id.to_string())),
    );
    let entry = crate::instance_health_log::InstanceHealthLogEntry {
        event_type,
        status: if is_succeeded { "Succeeded" } else { "Failed" },
        template: crate::health_catalogue::catalogue()
            .action_audit(words)
            .to_string(),
        values: message_values,
        metadata: Value::Object(metadata),
        completed_at: Some(Utc::now()),
    };
    let message = entry.message();
    tracing::info!(operator_notice = true, action = kind, "{message}");

    if event_type.is_empty() {
        return;
    }
    let Some(pool) = state.postgres_pool() else {
        return;
    };
    if let Err(err) = entry.write(pool).await {
        tracing::error!(error = %err, "Could not record in OneUptime Health > Instance Logs that a master admin ran {kind}: the server's log above says so.");
    }
}

/// The test email, to the master admin who pressed it - never an address a
/// request names - through the server's email settings, as Settings >
/// Emails sends it (`sendTestEmail`): done once the mail server took it.
async fn send_test_email(
    state: &AdminState,
    user_id: Option<&str>,
) -> Result<Value, ActionRefusal> {
    let Some(user_id) = user_id else {
        return Err(ActionRefusal::NotAuthenticated(
            "Sign in again to send a test email to your own address.".to_string(),
        ));
    };
    let Some(pool) = state.postgres_pool() else {
        return Err(ActionRefusal::BadData(
            "PostgreSQL is not connected: no test email was sent.".to_string(),
        ));
    };
    let Some(test_email) = state.test_email() else {
        return Err(ActionRefusal::BadData(
            "This server cannot send email: no test email was sent. Send one from Settings > Emails."
                .to_string(),
        ));
    };
    let email: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "email" FROM "User" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| ActionRefusal::Failed(format!("Your account could not be read: {err}")))?;
    let email = email.flatten().filter(|email| !email.trim().is_empty());
    let Some(email) = email else {
        return Err(ActionRefusal::BadData(
            "Your account has no email address to send the test to. Send one to any address from Settings > Emails."
                .to_string(),
        ));
    };

    let test_send = test_email.send_test_email(&email).await;
    let test_send = test_send.map_err(ActionRefusal::Failed)?;
    let result = test_send
        .get("result")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let is_done = result == "accepted";
    let to = test_send
        .get("to")
        .and_then(Value::as_str)
        .unwrap_or(&email)
        .to_string();
    let catalogue = crate::health_catalogue::catalogue();
    let sent_through = test_send
        .get("sentThrough")
        .and_then(Value::as_str)
        .filter(|through| !through.is_empty())
        .map_or_else(
            || log_term(catalogue.action_audit("theMailServer"), true),
            |through| Value::String(through.to_string()),
        );
    let reason = test_send
        .get("message")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
        .map_or_else(
            || log_term(catalogue.action_audit("noReason"), false),
            |message| Value::String(message.to_string()),
        );
    let words = if is_done {
        "testEmailAccepted"
    } else if result == "not-set-up" {
        "testEmailNotSetUp"
    } else {
        "testEmailRefused"
    };
    record_health_action_with(
        state,
        "send-test-email",
        is_done,
        words,
        &[
            ("email", Value::String(to.clone())),
            ("sentThrough", sent_through),
            ("reason", reason),
        ],
        Some(user_id),
    )
    .await;
    let mut answer = action_answer(
        "send-test-email",
        is_done,
        (!is_done).then_some("testEmailNotSent"),
        &[("email", to.as_str())],
    );
    answer["testSend"] = test_send;
    Ok(answer)
}

/// The pending migrations, run now as a start of this server runs them -
/// under the locks every server takes for them, each asked about again under
/// them (`rerunPendingMigrations`). Only where this server applies the
/// migrations as it starts. Started, and answered at once: on a large
/// database they can take hours. The Migrations page shows how they go, and
/// a failure is recorded where it shows, as at a start.
async fn rerun_pending_migrations(
    state: &AdminState,
    user_id: Option<&str>,
) -> Result<Value, ActionRefusal> {
    let Some(runner) = state.migrations_runner() else {
        return Err(ActionRefusal::BadData(
            MIGRATIONS_APPLIED_BY_A_JOB.to_string(),
        ));
    };
    if !state.migration_run().start(runner) {
        return Ok(action_answer(
            "rerun-pending-migrations",
            true,
            Some("migrationsAlreadyRunning"),
            &[],
        ));
    }
    record_health_action(
        state,
        "rerun-pending-migrations",
        true,
        "migrationsStarted",
        &[],
        user_id,
    )
    .await;
    Ok(action_answer(
        "rerun-pending-migrations",
        true,
        Some("migrationsRunning"),
        &[],
    ))
}

/// How long the Health page's button reads stored values before it answers
/// (`ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS`): on a large database
/// the list may be longer, and the dry run in a terminal reads them all.
pub const ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS: u64 = 20;

/// Makes the ENCRYPTION_SECRET this server runs with the database's key
/// (#13026, `adoptEncryptionSecret`): the database's key check written with
/// it, and what still does not decrypt with it read - for
/// [`ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS`] at most, so the page
/// gets its answer - and listed in the answer. Recorded once it wrote the
/// check; a key that already was the database's changes nothing.
async fn adopt_encryption_secret(
    state: &AdminState,
    user_id: Option<&str>,
) -> Result<Value, ActionRefusal> {
    let Some(pool) = state.postgres_pool() else {
        return Err(ActionRefusal::BadData(
            ADOPTION_REFUSED_UNCONNECTED.to_string(),
        ));
    };
    let secrets = state.encryption_secrets();
    let result = ou_ops::encryption_secret::adopt_encryption_secret(
        pool,
        secrets.current(),
        secrets.previous(),
        true,
        Some(std::time::Duration::from_secs(
            ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS,
        )),
    )
    .await
    .map_err(ActionRefusal::Failed)?;
    if let Some(refusal) = result.refusal {
        return Err(ActionRefusal::BadData(refusal));
    }
    if result.is_written {
        let undecryptable: u64 = result.undecryptable.iter().map(|column| column.count).sum();
        record_health_action_with(
            state,
            "adopt-encryption-secret",
            true,
            "encryptionSecretAdopted",
            &[("undecryptable", json!(undecryptable))],
            user_id,
        )
        .await;
    }
    let seconds = ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS.to_string();
    let mut answer = action_answer(
        "adopt-encryption-secret",
        result.is_written,
        Some(if result.is_written {
            "encryptionSecretAdopted"
        } else {
            "encryptionSecretAlreadyTheKey"
        }),
        &[("seconds", seconds.as_str())],
    );
    answer["adoption"] = json!({
        "isWritten": result.is_written,
        "undecryptable": result.undecryptable,
        "isComplete": result.is_complete,
    });
    Ok(answer)
}
