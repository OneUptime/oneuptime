//! A change to the session lengths ends, at once, the sessions it has already ended (Node's
//! `GlobalConfigService.applySessionLengthsChange` and `UserSessionService.endSessionsPastLengths`):
//! each is revoked with its reason as a renewal would have revoked it, its end is announced to
//! every server and recorded in the audit log, and the Admin Dashboard's preview of the change
//! counted the same sessions. A failure to end them never fails the change.
//!
//! The sessions are written through the service the server writes with, its hooks registered as
//! the app and the Enterprise Edition register them, on PostgreSQL.

use async_trait::async_trait;
use ou_auth::session_length::{SessionEndReason, SessionLengthRule, SessionLengths};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::session_audit::{SessionAuditAction, SessionAuditEvent};
use ou_db_pg::{
    find_table, AccessChange, AccessChangeAnnouncer, AccessChangeRelay, AuditEmitter, AuditEvent,
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_ee::pg_governance::PgGovernanceStore;
use ou_ee::session_length_change::{
    end_sessions_past_lengths, past_length_conditions, register_session_length_hooks,
    sessions_ended_message, writes_session_lengths, PastLengthCondition, SessionEndBatches,
    SessionLengthChangeHooks, LIVE_SESSIONS_SQL, MAX_SESSION_END_BATCHES, SESSIONS_ENDED_PER_BATCH,
    SESSIONS_NOT_ENDED_MESSAGE,
};
use ou_model_hooks::ModelHookDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The zero `GlobalConfig` row the lengths are kept in.
const GLOBAL_CONFIG: &str = "00000000-0000-0000-0000-000000000000";

/// What the server announced and recorded.
#[derive(Default)]
struct Heard {
    ended: Mutex<Vec<String>>,
    audited: Mutex<Vec<SessionAuditEvent>>,
}

#[async_trait]
impl AccessChangeAnnouncer for Heard {
    async fn announce(&self, change: AccessChange) {
        if let AccessChange::SessionsEnded {
            session_ids: Some(ids),
            ..
        } = change
        {
            self.ended.lock().extend(ids);
        }
    }
}

#[async_trait]
impl AuditEmitter for Heard {
    async fn emit_audit(&self, _event: AuditEvent) {}

    async fn record_session_events(&self, events: Vec<SessionAuditEvent>) {
        self.audited.lock().extend(events);
    }
}

/// The service the server writes with over `pool`: core's hooks, the sessions' audit and the
/// Enterprise Edition's, telling `heard` what it announces and records.
fn service(pool: &PgPool, heard: &Arc<Heard>) -> TestResult<PgService> {
    let access_changes = AccessChangeRelay::new();
    access_changes.relay_to(heard.clone());
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_access_changes(access_changes);
    ou_model_hooks::register_model_hooks(&mut hooks, &deps)?;
    ou_auth::session_audit::register_session_audit_hooks(&mut hooks)?;
    register_session_length_hooks(&mut hooks)?;
    let config = PgServiceConfig {
        hooks,
        audit_emitter: Some(heard.clone()),
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    Ok(PgService::new(executor, config))
}

/// Somebody, to own the sessions.
async fn person(pool: &PgPool) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
           VALUES ($1, 1, 'Ada', $1::text || '@example.com', $1::text, false, false)"#,
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A session of `user`'s that signed in `signed_in` minutes ago - through SSO or not - and was
/// last active `active` minutes ago (never, without), revoked as `revoked` says, with a refresh
/// token that runs out in `expires_in` minutes.
#[derive(Clone, Copy)]
struct Session {
    signed_in: i32,
    active: Option<i32>,
    is_sso: bool,
    revoked: Option<&'static str>,
    expires_in: i32,
}

const LIVE: Session = Session {
    signed_in: 5,
    active: Some(1),
    is_sso: false,
    revoked: None,
    expires_in: 60 * 24,
};

async fn sign_in(pool: &PgPool, user: Uuid, session: Session) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken",
               "refreshTokenExpiresAt", "createdAt", "lastActiveAt", "additionalInfo",
               "isRevoked", "revokedReason")
           VALUES ($1, 1, $2, $1::text, now() + make_interval(mins => $3),
               now() - make_interval(mins => $4),
               now() - make_interval(mins => $5),
               jsonb_build_object('isGlobalLogin', NOT $6), $7 IS NOT NULL, $7)"#,
    )
    .bind(id)
    .bind(user)
    .bind(session.expires_in)
    .bind(session.signed_in)
    .bind(session.active)
    .bind(session.is_sso)
    .bind(session.revoked)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Whether each session is revoked, and why.
async fn ends(pool: &PgPool) -> TestResult<BTreeMap<Uuid, Option<String>>> {
    let rows: Vec<(Uuid, bool, Option<String>)> =
        sqlx::query_as(r#"SELECT "_id", "isRevoked", "revokedReason" FROM "UserSession""#)
            .fetch_all(pool)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(id, revoked, reason)| (id, reason.filter(|_| revoked)))
        .collect())
}

/// `data` saved on the server's settings by a master admin's write.
async fn save(service: &PgService, data: Value) -> TestResult {
    let table = find_table("GlobalConfig").ok_or("GlobalConfig")?;
    let query = Map::from_iter([("_id".to_string(), json!(GLOBAL_CONFIG))]);
    let data = data.as_object().cloned().ok_or("an object")?;
    let saved = service
        .update_by(table, UpdateBy::new(query, data, InteractionProps::root()))
        .await?;
    assert_eq!(saved, 1);
    Ok(())
}

fn rule(length: Option<i64>, idle: Option<i64>) -> SessionLengthRule {
    SessionLengthRule {
        length_in_minutes: length,
        idle_timeout_in_minutes: idle,
    }
}

const LENGTH_REACHED: &str = "Session length reached";
const INACTIVE: &str = "Idle timeout reached";

#[tokio::test]
async fn sessions_past_newly_saved_lengths_are_ended_at_once_with_their_reasons() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let heard = Arc::new(Heard::default());
    let service = service(&pool, &heard)?;
    let (ada, grace) = (person(&pool).await?, person(&pool).await?);
    let at = |signed_in, active| Session {
        signed_in,
        active,
        ..LIVE
    };
    let sso = |signed_in, active| Session {
        is_sso: true,
        ..at(signed_in, active)
    };
    // Every sign-in may last an hour and go half an hour idle; SSO sign-ins two hours, and as
    // long idle as they like.
    let over_an_hour = sign_in(&pool, ada, at(120, Some(1))).await?;
    let idle = sign_in(&pool, ada, at(40, Some(35))).await?;
    let never_active_over_an_hour = sign_in(&pool, ada, at(120, None)).await?;
    let never_active_idle = sign_in(&pool, grace, at(40, None)).await?;
    let fresh = sign_in(&pool, grace, at(10, Some(0))).await?;
    let sso_within_its_length = sign_in(&pool, grace, sso(90, Some(0))).await?;
    let sso_over_its_length = sign_in(&pool, grace, sso(180, Some(0))).await?;
    let sso_idle = sign_in(&pool, grace, sso(100, Some(95))).await?;
    let signed_out = Session {
        revoked: Some("User logout"),
        ..at(120, Some(1))
    };
    let signed_out = sign_in(&pool, ada, signed_out).await?;
    let ran_out = Session {
        expires_in: -1,
        ..at(120, Some(1))
    };
    let ran_out = sign_in(&pool, ada, ran_out).await?;
    let before = ends(&pool).await?;

    // The lengths saved straight to the row, as an upgrade finds them, then a write of another
    // setting: nothing ends.
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "sessionLengthInMinutes" = 60, "sessionIdleTimeoutInMinutes" = 30 WHERE "_id" = $1::uuid"#,
    )
    .bind(GLOBAL_CONFIG)
    .execute(&pool)
    .await?;
    save(&service, json!({ "disableSignup": false })).await?;
    assert_eq!(ends(&pool).await?, before);

    // A master admin had the Admin Dashboard count who the change signs out first.
    // The preview reads PostgreSQL alone.
    let clickhouse =
        ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:9".to_string()))?;
    let store = PgGovernanceStore::new(pool.clone(), clickhouse, None);
    let lengths = SessionLengths {
        standard: rule(Some(60), Some(30)),
        sso: rule(Some(120), None),
    };
    let preview = store.preview_session_length_with_lengths(&lengths, Some(fresh), None);
    assert_eq!(preview.await?, (2, false));
    let preview = store.preview_session_length_with_lengths(&lengths, Some(idle), None);
    assert_eq!(preview.await?, (2, true));
    let preview = store.preview_session_length_with_lengths(&lengths, None, Some(grace));
    assert_eq!(preview.await?, (2, true));

    save(
        &service,
        json!({
            "sessionLengthInMinutes": 60,
            "sessionIdleTimeoutInMinutes": 30,
            "useSeparateSsoSessionLengths": true,
            "ssoSessionLengthInMinutes": 120,
            "ssoSessionIdleTimeoutInMinutes": null,
        }),
    )
    .await?;
    let mut expected = before.clone();
    let ended = [
        (over_an_hour, LENGTH_REACHED),
        (never_active_over_an_hour, LENGTH_REACHED),
        (idle, INACTIVE),
        (never_active_idle, INACTIVE),
        (sso_over_its_length, LENGTH_REACHED),
    ];
    for (session, reason) in ended {
        expected.insert(session, Some(reason.to_string()));
    }
    assert_eq!(ends(&pool).await?, expected);
    for untouched in [fresh, sso_within_its_length, sso_idle, ran_out] {
        assert_eq!(expected[&untouched], None);
    }
    assert_eq!(expected[&signed_out].as_deref(), Some("User logout"));

    // Each end was announced to every server, and recorded as a timeout, for its reason.
    let mut announced = heard.ended.lock().clone();
    announced.sort();
    let mut ended_ids: Vec<String> = ended.iter().map(|(id, _)| id.to_string()).collect();
    ended_ids.sort();
    assert_eq!(announced, ended_ids);
    let mut audited: Vec<(Uuid, &str, Option<String>)> = heard
        .audited
        .lock()
        .iter()
        .map(|event| {
            (
                event.session_id,
                event.action.as_str(),
                event.reason.clone(),
            )
        })
        .collect();
    audited.sort();
    let timeout = SessionAuditAction::SessionTimeout.as_str();
    let mut timeouts: Vec<(Uuid, &str, Option<String>)> = ended
        .iter()
        .map(|(id, reason)| (*id, timeout, Some(reason.to_string())))
        .collect();
    timeouts.sort();
    assert_eq!(audited, timeouts);

    // The preview now finds nobody, and saving the lengths again ends nothing more.
    let preview = store.preview_session_length_with_lengths(&lengths, None, Some(ada));
    assert_eq!(preview.await?, (0, false));
    save(&service, json!({ "sessionLengthInMinutes": 60 })).await?;
    assert_eq!(ends(&pool).await?, expected);
    assert_eq!(heard.ended.lock().len(), ended.len());
    Ok(())
}

#[tokio::test]
async fn a_long_list_is_ended_a_batch_at_a_time_and_a_pass_stops() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let heard = Arc::new(Heard::default());
    let service = service(&pool, &heard)?;
    let ada = person(&pool).await?;
    let over = Session {
        signed_in: 120,
        ..LIVE
    };
    for _ in 0..3 {
        sign_in(&pool, ada, over).await?;
    }
    let lengths = SessionLengths {
        standard: rule(Some(60), None),
        sso: rule(None, None),
    };
    // One batch of two: the third is left for the sessions' next refresh.
    let batches = SessionEndBatches {
        per_batch: 2,
        max_batches: 1,
    };
    let ended = end_sessions_past_lengths(&service, &pool, &lengths, batches).await?;
    assert_eq!(ended, 2);
    let left = ends(&pool).await?;
    assert_eq!(left.values().filter(|reason| reason.is_none()).count(), 1);
    // Node's batches end it.
    let batches = SessionEndBatches::default();
    assert_eq!(
        batches,
        SessionEndBatches {
            per_batch: SESSIONS_ENDED_PER_BATCH,
            max_batches: MAX_SESSION_END_BATCHES,
        }
    );
    let ended = end_sessions_past_lengths(&service, &pool, &lengths, batches).await?;
    assert_eq!(ended, 1);
    let all = ends(&pool).await?;
    assert!(all
        .values()
        .all(|reason| reason.as_deref() == Some(LENGTH_REACHED)));
    Ok(())
}

#[tokio::test]
async fn sessions_that_cannot_be_ended_never_fail_the_change() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let heard = Arc::new(Heard::default());
    let service = service(&pool, &heard)?;
    // Nowhere to read the sessions from: the change is saved all the same.
    sqlx::query(r#"DROP TABLE "UserSession" CASCADE"#)
        .execute(&pool)
        .await?;
    save(&service, json!({ "sessionLengthInMinutes": 90 })).await?;
    let saved: Option<i32> = sqlx::query_scalar(
        r#"SELECT "sessionLengthInMinutes" FROM "GlobalConfig" WHERE "_id" = $1::uuid"#,
    )
    .bind(GLOBAL_CONFIG)
    .fetch_one(&pool)
    .await?;
    assert_eq!(saved, Some(90));
    assert!(heard.ended.lock().is_empty());
    Ok(())
}

#[test]
fn the_conditions_are_nodes() {
    let lengths = SessionLengths {
        standard: rule(Some(60), Some(30)),
        sso: rule(None, Some(15)),
    };
    let condition = |is_sso_sign_in, reason, minutes| PastLengthCondition {
        is_sso_sign_in,
        reason,
        minutes,
    };
    assert_eq!(
        past_length_conditions(&lengths),
        [
            condition(false, SessionEndReason::LengthReached, 60),
            condition(false, SessionEndReason::Inactive, 30),
            condition(true, SessionEndReason::Inactive, 15),
        ]
    );
    assert!(past_length_conditions(&SessionLengths::default()).is_empty());
    let sso_idle = condition(true, SessionEndReason::Inactive, 15);
    assert_eq!(
        sso_idle.sql(3),
        r#"("additionalInfo" ->> 'isGlobalLogin') = 'false' AND COALESCE("lastActiveAt", "createdAt") <= NOW() - make_interval(mins => $3::int)"#
    );
    let standard_length = condition(false, SessionEndReason::LengthReached, 60);
    assert_eq!(
        standard_length.sql(1),
        r#"("additionalInfo" ->> 'isGlobalLogin') IS DISTINCT FROM 'false' AND "createdAt" <= NOW() - make_interval(mins => $1::int)"#
    );
    assert_eq!(standard_length.bound_minutes(), 60);
    assert_eq!(
        condition(false, SessionEndReason::LengthReached, i64::MAX).bound_minutes(),
        i32::MAX
    );
    assert_eq!(
        LIVE_SESSIONS_SQL,
        r#""deletedAt" IS NULL AND "isRevoked" = false AND "refreshTokenExpiresAt" > NOW()"#
    );
    assert_eq!(
        sessions_ended_message(3),
        "GlobalConfigService: the session lengths changed; 3 session(s) past them were ended."
    );
    assert!(SESSIONS_NOT_ENDED_MESSAGE.ends_with("each is refused at its next request instead."));
    let written = |columns: &[&str]| {
        let data: Map<String, Value> = columns
            .iter()
            .map(|column| (column.to_string(), Value::Null))
            .collect();
        writes_session_lengths(&data)
    };
    for column in [
        "sessionLengthInMinutes",
        "sessionIdleTimeoutInMinutes",
        "useSeparateSsoSessionLengths",
        "ssoSessionLengthInMinutes",
        "ssoSessionIdleTimeoutInMinutes",
    ] {
        assert!(written(&[column]), "{column}");
    }
    assert!(!written(&["disableSignup", "name"]));
    assert!(format!("{sso_idle:?}").contains("Inactive"));
    assert!(format!("{:?}", SessionEndBatches::default()).contains("500"));
    assert_eq!(
        format!("{SessionLengthChangeHooks:?}"),
        "SessionLengthChangeHooks"
    );
}
