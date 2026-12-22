//! Log sessions (`HostLogSession`, #9806): asked for on an Android device's host in OneUptime,
//! moved on by the device through the Android agent's exchange, and cancelled in OneUptime, as
//! Node's `HostLogSessionService` guards them. A person asks on an Android device, for a
//! duration and a level OneUptime offers, with a note the person at the device can read - one
//! line, at most 200 characters, with what must not reach a screen anyone can stand in front of
//! taken out (`android_redactor`) - while no other session of the device is waiting or running;
//! OneUptime sets everything else. A person's only change is to cancel a session that is
//! waiting or running.

use super::android_redactor;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::relation_id;
use ou_db_pg::{
    find_table, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// `NOT_AN_ANDROID_DEVICE_MESSAGE`.
pub const NOT_AN_ANDROID_DEVICE_MESSAGE: &str = "Log sessions are for Android devices that run the OneUptime Android agent. This host is not one.";
/// `SESSION_ALREADY_OPEN_MESSAGE`.
pub const SESSION_ALREADY_OPEN_MESSAGE: &str = "This device already has a log session waiting or running. Cancel it, or wait for it to end, before you ask for another.";
/// `ONLY_CANCEL_MESSAGE`.
pub const ONLY_CANCEL_MESSAGE: &str =
    "A log session can only be cancelled. The device moves it on by itself.";
/// `SESSION_OVER_MESSAGE`.
pub const SESSION_OVER_MESSAGE: &str =
    "This log session is already over, so there is nothing to cancel.";
/// `DURATION_NOT_OFFERED_MESSAGE`.
pub const DURATION_NOT_OFFERED_MESSAGE: &str =
    "A log session runs for 15, 30, 60, 120, 240 minutes. Pick one of those.";
/// `LEVEL_NOT_OFFERED_MESSAGE`.
pub const LEVEL_NOT_OFFERED_MESSAGE: &str =
    "A log session sends info, debug or verbose lines and above. Pick one of those.";
/// `NOTE_TOO_LONG_MESSAGE`.
pub const NOTE_TOO_LONG_MESSAGE: &str =
    "A note says why you ask in at most 200 characters. Shorten it.";
/// `CANCELLED_MESSAGE`: why a person's cancel ended a session.
pub const CANCELLED_MESSAGE: &str = "Cancelled in OneUptime.";

const DEVICE_SILENT_WHILE_REQUESTED_MESSAGE: &str =
    "The device did not fetch it before it expired. It may be switched off or offline.";
const NOBODY_ALLOWED_MESSAGE: &str = "Nobody at the device allowed it in time.";
const DEVICE_SILENT_WHILE_COLLECTING_MESSAGE: &str =
    "The device stopped reporting before the session ended.";

/// `HOST_LOG_SESSION_DURATIONS`: how long a session may send for, in minutes.
const DURATIONS: &[f64] = &[15.0, 30.0, 60.0, 120.0, 240.0];
/// `HOST_LOG_SESSION_DEFAULT_DURATION_MINUTES`.
const DEFAULT_DURATION_MINUTES: i64 = 30;
/// `HostLogSessionLevel`.
const LEVELS: &[&str] = &["info", "debug", "verbose"];
/// `HOST_LOG_SESSION_REQUEST_VALID_MINUTES`: how long a request waits for someone to allow it.
const REQUEST_VALID_MINUTES: i64 = 60;
/// `HOST_LOG_SESSION_SILENT_END_GRACE_MINUTES`.
const SILENT_END_GRACE_MINUTES: i64 = 10;
/// `HOST_LOG_SESSION_NOTE_MAX_LENGTH`, in characters as a person counts them.
const NOTE_MAX_LENGTH: usize = 200;
/// `MAX_KEPT_NOTE_LENGTH`: the note's column, which redaction stays within.
const MAX_KEPT_NOTE_LENGTH: usize = 500;
/// The most sessions of a device read at once (`MAX_SESSIONS_FOR_DEVICE`).
const MAX_SESSIONS_FOR_DEVICE: u32 = 10;

const REQUESTED: &str = "Requested";
const AWAITING_APPROVAL: &str = "AwaitingApproval";
const STARTING: &str = "Starting";
const COLLECTING: &str = "Collecting";
const CANCELLED: &str = "Cancelled";
const EXPIRED: &str = "Expired";
const ENDED: &str = "Ended";
/// `HOST_LOG_SESSION_ACTIVE_STATUSES`: waiting or running.
const ACTIVE_STATUSES: &[&str] = &[REQUESTED, AWAITING_APPROVAL, STARTING, COLLECTING];

fn timestamp(row: &PgRow, key: &str) -> Option<DateTime<Utc>> {
    row.get(key)
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|time| time.with_timezone(&Utc))
}

/// `HostLogSessionNote.clean`: one line of plain text - line breaks, tabs and runs of spaces
/// become one space; control characters and the characters that reorder text around them go.
fn clean_note(value: &str) -> String {
    let is_js_space = |c: char| js::is_space(c) || matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}');
    let mut spaced = String::with_capacity(value.len());
    let mut in_space = false;
    for c in value.chars() {
        if is_js_space(c) {
            if !in_space {
                spaced.push(' ');
            }
            in_space = true;
        } else {
            spaced.push(c);
            in_space = false;
        }
    }
    let shown: String = spaced
        .chars()
        .filter(|c| {
            let code = u32::from(*c);
            !(code <= 0x1f
                || (0x7f..=0x9f).contains(&code)
                || (0x202a..=0x202e).contains(&code)
                || (0x2066..=0x2069).contains(&code))
        })
        .collect();
    let mut single = String::with_capacity(shown.len());
    for c in shown.chars() {
        if c == ' ' && single.ends_with(' ') {
            continue;
        }
        single.push(c);
    }
    js::trim(&single).to_string()
}

/// `HostLogSessionNote.prepare`: the note as kept and shown - cleaned, held to its length as
/// typed, then redacted - `Ok(None)` when nothing is left, or the refusal of one too long.
pub fn prepare_note(value: Option<&Value>) -> Result<Option<String>, &'static str> {
    let Some(text) = value.and_then(Value::as_str) else {
        return Ok(None);
    };
    let cleaned = clean_note(text);
    if cleaned.is_empty() {
        return Ok(None);
    }
    if cleaned.chars().count() > NOTE_MAX_LENGTH {
        return Err(NOTE_TOO_LONG_MESSAGE);
    }
    let redacted = android_redactor::redact(&cleaned);
    Ok(Some(redacted.chars().take(MAX_KEPT_NOTE_LENGTH).collect()))
}

/// What the clock ends of a session its device stopped telling OneUptime about
/// (`AndroidAgentLogSessions.staleChange`): a request nobody allowed well after it expired, a
/// session well past its end.
fn stale_change(session: &PgRow, now: DateTime<Utc>) -> Option<(&'static str, &'static str)> {
    let grace = ChronoDuration::minutes(SILENT_END_GRACE_MINUTES);
    let status = session.get("status").and_then(Value::as_str)?;
    match status {
        REQUESTED | AWAITING_APPROVAL => {
            let expires = timestamp(session, "expiresAt")?;
            (now >= expires + grace).then_some((
                EXPIRED,
                if status == REQUESTED {
                    DEVICE_SILENT_WHILE_REQUESTED_MESSAGE
                } else {
                    NOBODY_ALLOWED_MESSAGE
                },
            ))
        }
        STARTING | COLLECTING => {
            let duration = ChronoDuration::minutes(
                session
                    .get("durationMinutes")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
            );
            let ends = timestamp(session, "endsAt")
                .or_else(|| timestamp(session, "expiresAt").map(|expires| expires + duration))?;
            (now >= ends + grace).then_some((ENDED, DEVICE_SILENT_WHILE_COLLECTING_MESSAGE))
        }
        _ => None,
    }
}

/// The device's sessions OneUptime still has as waiting or running, the newest first.
async fn active_sessions(ctx: HookContext<'_>, host: &str) -> Result<Vec<PgRow>, DbError> {
    let query =
        json!({ "hostId": host, "status": { "_type": "Includes", "value": ACTIVE_STATUSES } });
    let select: Map<String, Value> = [
        "_id",
        "status",
        "createdAt",
        "expiresAt",
        "startedAt",
        "endsAt",
        "durationMinutes",
    ]
    .iter()
    .map(|column| ((*column).to_string(), Value::Bool(true)))
    .collect();
    let sort = Map::from_iter([("createdAt".to_string(), Value::String("DESC".to_string()))]);
    let found = ctx
        .service
        .find_by(
            ctx.table,
            query.as_object().cloned().unwrap_or_default(),
            Some(&select),
            Some(&sort),
            0,
            MAX_SESSIONS_FOR_DEVICE,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    Ok(found.rows)
}

/// `settleStaleSessions`: ends what the device stopped telling OneUptime about.
async fn settle_stale_sessions(ctx: HookContext<'_>, host: &str) -> Result<(), DbError> {
    let now = Utc::now();
    for session in active_sessions(ctx, host).await? {
        let (Some((status, message)), Some(id)) = (
            stale_change(&session, now),
            session
                .get("_id")
                .and_then(relation_id::read)
                .and_then(|id| Uuid::parse_str(&id).ok()),
        ) else {
            continue;
        };
        let data =
            json!({ "status": status, "statusMessage": message, "endedAt": now.to_rfc3339() });
        ctx.service
            .update_by(
                ctx.table,
                UpdateBy::by_id(
                    id,
                    data.as_object().cloned().unwrap_or_default(),
                    InteractionProps::root(),
                ),
            )
            .await?;
    }
    Ok(())
}

/// The hooks of `HostLogSession`.
#[derive(Debug, Default)]
pub struct HostLogSessionHooks;

#[async_trait]
impl ModelHooks for HostLogSessionHooks {
    /// A person asks: on an Android device, for a duration and a level OneUptime offers, while
    /// no other session of the device is waiting or running.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let refuse = |message: &str| DbError::BadData(message.to_string());
        let project = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id());
        let host =
            relation_id::read_into_id_column(&mut create_by.data, &["hostId", "host"], "Host")?;
        let (Some(project), Some(host)) = (project, host) else {
            return Err(refuse(
                "Choose the Android device whose logs the session reads.",
            ));
        };
        let host_table = find_table("Host")
            .ok_or_else(|| DbError::Database("Host table metadata missing.".to_string()))?;
        let query = json!({ "_id": host, "projectId": project });
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("osType".to_string(), Value::Bool(true)),
        ]);
        let found = ctx
            .service
            .find_by(
                host_table,
                query.as_object().cloned().unwrap_or_default(),
                Some(&select),
                None,
                0,
                1,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?;
        let Some(device) = found.rows.first() else {
            return Err(refuse(
                "The device this log session is for was not found in this project.",
            ));
        };
        let is_android = device
            .get("osType")
            .and_then(Value::as_str)
            .is_some_and(|os| js::trim(os).to_lowercase() == "android");
        if !is_android {
            return Err(refuse(NOT_AN_ANDROID_DEVICE_MESSAGE));
        }
        let duration = match create_by.data.get("durationMinutes") {
            None | Some(Value::Null) => DEFAULT_DURATION_MINUTES,
            Some(Value::Number(n)) if n.as_f64().is_some_and(|n| DURATIONS.contains(&n)) => {
                n.as_f64().map_or(DEFAULT_DURATION_MINUTES, |n| n as i64)
            }
            Some(_) => return Err(refuse(DURATION_NOT_OFFERED_MESSAGE)),
        };
        let level = match create_by.data.get("minimumLevel") {
            Some(value) if !js::is_falsy(Some(value)) => match value.as_str() {
                Some(level) if LEVELS.contains(&level) => level.to_string(),
                _ => return Err(refuse(LEVEL_NOT_OFFERED_MESSAGE)),
            },
            _ => "info".to_string(),
        };
        let note = prepare_note(create_by.data.get("note")).map_err(refuse)?;
        // A session the device stopped telling OneUptime about does not hold the device: only
        // read here, and ended once the new session is saved.
        let now = Utc::now();
        let open = active_sessions(ctx, &host)
            .await?
            .into_iter()
            .any(|session| stale_change(&session, now).is_none());
        if open {
            return Err(refuse(SESSION_ALREADY_OPEN_MESSAGE));
        }
        let data = &mut create_by.data;
        data.insert("projectId".to_string(), Value::String(project));
        data.insert("durationMinutes".to_string(), json!(duration));
        data.insert("minimumLevel".to_string(), Value::String(level));
        match note {
            Some(note) => {
                data.insert("note".to_string(), Value::String(note));
            }
            None => {
                data.remove("note");
            }
        }
        Ok(OnCreate::new(create_by))
    }

    /// What OneUptime sets on a new session - Requested, and how long the person at the device
    /// has to allow it - once the request passed its permission checks: nobody may write
    /// either column.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let data = &mut on_create.create_by.data;
        data.insert("status".to_string(), Value::String(REQUESTED.to_string()));
        data.insert(
            "expiresAt".to_string(),
            Value::String(
                (Utc::now() + ChronoDuration::minutes(REQUEST_VALID_MINUTES)).to_rfc3339(),
            ),
        );
        Ok(())
    }

    /// The new session is saved: the device's sessions the clock has ended are ended in their
    /// rows too. The device's next exchange ends them as well, so a failure here is logged and
    /// the request stands.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(host) = created.get("hostId").and_then(relation_id::read) {
            if let Err(error) = settle_stale_sessions(ctx, &host).await {
                tracing::error!(%error, "Could not end a device's stale log sessions.");
            }
        }
        Ok(created)
    }

    /// A person's only change is to cancel a session that is waiting or running; OneUptime's
    /// own writes go through as they are.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.is_root {
            return Ok(OnUpdate::new(update_by));
        }
        if update_by.data.get("status").and_then(Value::as_str) != Some(CANCELLED) {
            return Err(DbError::BadData(ONLY_CANCEL_MESSAGE.to_string()));
        }
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("status".to_string(), Value::Bool(true)),
        ]);
        let sessions = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let over = sessions.iter().any(|session| {
            !session
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|status| ACTIVE_STATUSES.contains(&status))
        });
        if over {
            return Err(DbError::BadData(SESSION_OVER_MESSAGE.to_string()));
        }
        Ok(OnUpdate::new(update_by))
    }

    /// When a person's cancel ended the session, and why, in OneUptime's words, written once
    /// the cancel passed its permission checks.
    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.props.is_root {
            return Ok(());
        }
        update_by.data.insert(
            "endedAt".to_string(),
            Value::String(Utc::now().to_rfc3339()),
        );
        update_by.data.insert(
            "statusMessage".to_string(),
            Value::String(CANCELLED_MESSAGE.to_string()),
        );
        Ok(())
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    #[tokio::test]
    async fn host_log_sessions_hooks_and_note_cleaning_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. prepare_note & clean_note edge cases
        assert_eq!(prepare_note(None), Ok(None));
        assert_eq!(
            prepare_note(Some(&json!("  \t\n\u{202e}\u{0007}  "))),
            Ok(None)
        );
        assert_eq!(
            prepare_note(Some(&json!("line1\n\t  line2\u{2066}ok"))),
            Ok(Some("line1 line2ok".to_string()))
        );
        assert_eq!(
            prepare_note(Some(&json!("a".repeat(NOTE_MAX_LENGTH + 1)))),
            Err(NOTE_TOO_LONG_MESSAGE)
        );

        // 2. stale_change all statuses
        let now = Utc::now();
        let old = (now - ChronoDuration::minutes(30)).to_rfc3339();
        let fresh = (now + ChronoDuration::minutes(30)).to_rfc3339();
        assert_eq!(
            stale_change(
                &Map::from_iter([
                    ("status".into(), json!(REQUESTED)),
                    ("expiresAt".into(), json!(&old)),
                ]),
                now
            )
            .map(|(s, _)| s),
            Some(EXPIRED)
        );
        assert_eq!(
            stale_change(
                &Map::from_iter([
                    ("status".into(), json!(AWAITING_APPROVAL)),
                    ("expiresAt".into(), json!(&old)),
                ]),
                now
            )
            .map(|(s, _)| s),
            Some(EXPIRED)
        );
        assert_eq!(
            stale_change(
                &Map::from_iter([
                    ("status".into(), json!(COLLECTING)),
                    ("endsAt".into(), json!(&old)),
                ]),
                now
            )
            .map(|(s, _)| s),
            Some(ENDED)
        );
        assert_eq!(
            stale_change(
                &Map::from_iter([
                    ("status".into(), json!(STARTING)),
                    ("expiresAt".into(), json!(&old)),
                    ("durationMinutes".into(), json!(5)),
                ]),
                now
            )
            .map(|(s, _)| s),
            Some(ENDED)
        );
        assert!(stale_change(
            &Map::from_iter([
                ("status".into(), json!(REQUESTED)),
                ("expiresAt".into(), json!(&fresh)),
            ]),
            now
        )
        .is_none());
        assert!(stale_change(&Map::from_iter([("status".into(), json!(ENDED))]), now).is_none());

        // 3. PG lifecycle via PgService with HostLogSessionHooks registered
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let mut hooks = PgHookRegistry::new();
        hooks.register("HostLogSession", Arc::new(HostLogSessionHooks))?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let pid = Uuid::new_v4();
        let linux_host = Uuid::new_v4();
        let android_host = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'LogSess', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("ls-{}", pid.simple()))
        .execute(&pool)
        .await?;
        for (hid, name, slug, os) in [
            (
                linux_host,
                "srv-1",
                format!("l-{}", linux_host.simple()),
                "Linux",
            ),
            (
                android_host,
                "pos-1",
                format!("a-{}", android_host.simple()),
                "Android",
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "osType", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, $4, $5, NOW(), NOW(), 1)"#,
            )
            .bind(hid)
            .bind(pid)
            .bind(name)
            .bind(slug)
            .bind(os)
            .execute(&pool)
            .await?;
        }

        let tbl = find_table("HostLogSession").ok_or("HostLogSession table")?;
        let root = InteractionProps::root();

        // Missing host, nonexistent host, non-android host, bad duration, bad level -> refused
        assert!(service
            .create(
                tbl,
                Map::from_iter([("projectId".into(), json!(pid.to_string()))]),
                &root,
                Vec::new()
            )
            .await
            .is_err());
        assert!(service
            .create(
                tbl,
                Map::from_iter([
                    ("projectId".into(), json!(pid.to_string())),
                    ("hostId".into(), json!(Uuid::new_v4().to_string())),
                ]),
                &root,
                Vec::new(),
            )
            .await
            .is_err());
        assert!(service
            .create(
                tbl,
                Map::from_iter([
                    ("projectId".into(), json!(pid.to_string())),
                    ("hostId".into(), json!(linux_host.to_string())),
                ]),
                &root,
                Vec::new(),
            )
            .await
            .is_err());
        assert!(service
            .create(
                tbl,
                Map::from_iter([
                    ("projectId".into(), json!(pid.to_string())),
                    ("hostId".into(), json!(android_host.to_string())),
                    ("durationMinutes".into(), json!(99)),
                ]),
                &root,
                Vec::new(),
            )
            .await
            .is_err());
        assert!(service
            .create(
                tbl,
                Map::from_iter([
                    ("projectId".into(), json!(pid.to_string())),
                    ("hostId".into(), json!(android_host.to_string())),
                    ("minimumLevel".into(), json!("trace")),
                ]),
                &root,
                Vec::new(),
            )
            .await
            .is_err());

        // Seed a stale active session so creating a new session succeeds and settles the stale one!
        sqlx::query(
            r#"INSERT INTO "HostLogSession" (
                   "_id", "projectId", "hostId", "status", "durationMinutes", "minimumLevel",
                   "expiresAt", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, 'Requested', 30, 'info', NOW() - INTERVAL '2 hours', NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(android_host)
        .execute(&pool)
        .await?;

        let created = service
            .create(
                tbl,
                Map::from_iter([
                    ("projectId".into(), json!(pid.to_string())),
                    ("hostId".into(), json!(android_host.to_string())),
                    ("durationMinutes".into(), json!(60)),
                    ("minimumLevel".into(), json!("debug")),
                    ("note".into(), json!("Investigating crash")),
                ]),
                &root,
                Vec::new(),
            )
            .await?;
        let sid = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("sid")?
            .to_string();

        // Second active session on same device is refused
        assert!(service
            .create(
                tbl,
                Map::from_iter([
                    ("projectId".into(), json!(pid.to_string())),
                    ("hostId".into(), json!(android_host.to_string())),
                ]),
                &root,
                Vec::new(),
            )
            .await
            .is_err());

        // Non-root update: non-cancel refused, cancel allowed, second cancel on Ended refused
        let mut person = InteractionProps {
            user_id: Some(Uuid::new_v4().to_string()),
            tenant_id: Some(pid.to_string()),
            ..Default::default()
        };
        person.user_tenant_access_permission.insert(
            pid.to_string(),
            ou_db_pg::UserTenantAccessPermission {
                permissions: vec![ou_db_pg::UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        assert!(service
            .update_one_by(
                tbl,
                Map::from_iter([("_id".into(), json!(&sid))]),
                Map::from_iter([("status".into(), json!(COLLECTING))]),
                &person,
            )
            .await
            .is_err());
        service
            .update_one_by(
                tbl,
                Map::from_iter([("_id".into(), json!(&sid))]),
                Map::from_iter([("status".into(), json!(CANCELLED))]),
                &person,
            )
            .await?;
        assert!(service
            .update_one_by(
                tbl,
                Map::from_iter([("_id".into(), json!(&sid))]),
                Map::from_iter([("status".into(), json!(CANCELLED))]),
                &person,
            )
            .await
            .is_err());
        Ok(())
    }
}
