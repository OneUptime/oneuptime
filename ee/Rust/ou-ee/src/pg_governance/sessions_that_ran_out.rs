//! Ends the sign-ins that ran out and that nobody ended yet (Node's
//! `UserSessionService.endSessionsThatRanOut`), so that each end is in the audit log within
//! minutes, and not whenever its browser or app comes back. Three kinds are past saving, and only
//! those are ended:
//!
//! - one whose refresh token ran out: 30 days without use;
//! - one past the session length of its kind of sign-in, however active its person is;
//! - one past the idle timeout of its kind of sign-in that no browser can still be using: its
//!   browser reports activity while somebody uses it, and has said nothing for the idle timeout
//!   and [`IDLE_TIMEOUT_SWEEP_MARGIN_MINUTES`] more.
//!
//! Any other idle one, such as the mobile app's, is decided at its next renewal, which says how
//! long its person was away.
//!
//! The database picks them. The job holds a page of those that ran out, however many people are
//! signed in.

use super::{gov_err_str, PgAuditLogRecorder, SESSION_EXPIRED_REVOKED_REASON};
use crate::license::EnterpriseFeature;
use crate::session_length_change::SESSIONS_ENDED_PER_BATCH;
use chrono::{DateTime, Utc};
use ou_auth::session_audit::{session_events, SessionKind};
use ou_auth::session_length::{SessionEndReason, SessionLengths};
use std::sync::atomic::Ordering;
use uuid::Uuid;

/// How many hours ago a session may have run out and still be ended
/// (`SESSIONS_RAN_OUT_LOOKBACK_IN_HOURS`): the first run after an upgrade records a day of them at
/// most, not everyone who stopped using OneUptime in the last month.
const SESSIONS_RAN_OUT_LOOKBACK_HOURS: i32 = 24;

/// For how many minutes more than its idle timeout nothing must have been heard of a session
/// (`IDLE_TIMEOUT_SWEEP_MARGIN_IN_MINUTES`).
const IDLE_TIMEOUT_SWEEP_MARGIN_MINUTES: i32 = 30;

/// The next page of the sessions that nobody ended and that ran out in the `$7` hours before `$1`:
/// what each ran out of, when, and its last activity. A session is held to the lengths of its kind
/// of sign-in: `$2` and `$3` minutes, or `$4` and `$5` through SSO. It ran out of the first of its
/// refresh token, its session length and its idle timeout that has passed, the last one by `$6`
/// minutes more.
const RAN_OUT: &str = r#"
    SELECT s."_id", "ran_out"."of", "ended"."at", s."lastActiveAt"
    FROM "UserSession" s
    JOIN (VALUES (false, $2::int, $3::int), (true, $4::int, $5::int))
        AS "rule" ("isSso", "length", "idle")
        ON "rule"."isSso" = ((s."additionalInfo" ->> 'isGlobalLogin') IS NOT DISTINCT FROM 'false')
    CROSS JOIN LATERAL (
        SELECT s."createdAt" + make_interval(mins => "rule"."length") AS "length",
               CASE WHEN (s."additionalInfo" ->> 'reportsActivityWhileInUse') = 'true'
                    THEN s."lastActiveAt" + make_interval(mins => "rule"."idle")
               END AS "idle"
    ) AS "until"
    CROSS JOIN LATERAL (
        SELECT CASE
                   WHEN s."refreshTokenExpiresAt" <= $1 THEN 'token'
                   WHEN "until"."length" <= $1 THEN 'length'
                   WHEN "until"."idle" <= $1 - make_interval(mins => $6) THEN 'idle'
               END AS "of"
    ) AS "ran_out"
    CROSS JOIN LATERAL (
        SELECT CASE "ran_out"."of"
                   WHEN 'token' THEN s."refreshTokenExpiresAt"
                   WHEN 'length' THEN "until"."length"
                   WHEN 'idle' THEN "until"."idle"
               END AS "at"
    ) AS "ended"
    WHERE s."deletedAt" IS NULL AND s."isRevoked" = false
        AND "ended"."at" > $1 - make_interval(hours => $7)
        AND s."_id" > $8
    ORDER BY s."_id"
    LIMIT $9"#;

/// A row of [`RAN_OUT`].
type RanOutRow = (Uuid, String, DateTime<Utc>, Option<DateTime<Utc>>);

/// A session that ran out, as it was read.
struct RanOut {
    id: Uuid,
    /// The words it is revoked with.
    reason: &'static str,
    at: DateTime<Utc>,
    last_active_at: Option<DateTime<Utc>>,
}

impl PgAuditLogRecorder {
    /// Ends every sign-in that ran out in the last day, and records each as having ended when it
    /// ran out. Returns how many it ended: none where no audit log is kept, as each is refused at
    /// its next refresh all the same.
    pub async fn end_sessions_that_ran_out(
        &self,
        lengths: Option<SessionLengths>,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let is_recording = self.is_billing_enabled.load(Ordering::Relaxed)
            || self
                .license
                .is_feature_active(EnterpriseFeature::AuditLogs, now)
                .await;
        if !is_recording {
            return Ok(0);
        }
        let lengths = lengths.unwrap_or_default();
        self.end_them_by_the_page(lengths, now, SESSIONS_ENDED_PER_BATCH)
            .await
    }

    /// Reads and ends `per_page` of them at a time, until a page is not full.
    async fn end_them_by_the_page(
        &self,
        lengths: SessionLengths,
        now: DateTime<Utc>,
        per_page: usize,
    ) -> Result<u64, String> {
        let mut ended = 0;
        let mut after = Uuid::nil();
        loop {
            let page = self
                .sessions_that_ran_out(lengths, now, after, per_page)
                .await
                .map_err(gov_err_str)?;
            for session in &page {
                ended += u64::from(self.end_one(session, now).await?);
            }
            match page.last() {
                Some(last) if page.len() == per_page => after = last.id,
                _ => return Ok(ended),
            }
        }
    }

    /// The first `per_page` sessions past `after` that ran out ([`RAN_OUT`]).
    async fn sessions_that_ran_out(
        &self,
        lengths: SessionLengths,
        now: DateTime<Utc>,
        after: Uuid,
        per_page: usize,
    ) -> Result<Vec<RanOut>, sqlx::Error> {
        let rows: Vec<RanOutRow> = sqlx::query_as(RAN_OUT)
            .bind(now)
            .bind(lengths.standard.length_in_minutes)
            .bind(lengths.standard.idle_timeout_in_minutes)
            .bind(lengths.sso.length_in_minutes)
            .bind(lengths.sso.idle_timeout_in_minutes)
            .bind(IDLE_TIMEOUT_SWEEP_MARGIN_MINUTES)
            .bind(SESSIONS_RAN_OUT_LOOKBACK_HOURS)
            .bind(after)
            .bind(i64::try_from(per_page).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await?;
        let page = rows.into_iter().map(|(id, of, at, last_active_at)| RanOut {
            id,
            reason: match of.as_str() {
                "token" => SESSION_EXPIRED_REVOKED_REASON,
                "length" => SessionEndReason::LengthReached.revoked_reason(),
                _ => SessionEndReason::Inactive.revoked_reason(),
            },
            at,
            last_active_at,
        });
        Ok(page.collect())
    }

    /// Ends `session` as it was read, and records it. One that was used or ended since then is left
    /// alone. Returns whether it ended it.
    async fn end_one(&self, session: &RanOut, now: DateTime<Utc>) -> Result<bool, String> {
        let ended = sqlx::query(
            r#"UPDATE "UserSession"
               SET "isRevoked" = true, "revokedAt" = $2, "revokedReason" = $3, "updatedAt" = NOW()
               WHERE "_id" = $1 AND "isRevoked" = false
                 AND "lastActiveAt" IS NOT DISTINCT FROM $4"#,
        )
        .bind(session.id)
        .bind(now)
        .bind(session.reason)
        .bind(session.last_active_at)
        .execute(&self.pool)
        .await
        .map_err(gov_err_str)?;
        if ended.rows_affected() == 0 {
            return Ok(false);
        }
        let events = session_events(&self.pool, SessionKind::User, &[session.id], None, true)
            .await
            .map_err(gov_err_str)?;
        for mut event in events {
            event.ended_at = Some(session.at);
            self.record_session_event(&event, now).await?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::license::{
        InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider, TrustedLicenseKeyRing,
    };
    use chrono::{Duration as ChronoDuration, SecondsFormat};
    use ou_auth::session_length::SessionLengthRule;
    use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
    use ou_jobs::PgJobQueue;
    use serde_json::{json, Value};
    use sqlx::PgPool;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const HOUR: i64 = 60;
    const DAY: i64 = 24 * HOUR;

    /// A sign-in lasts two days and may be idle for a quarter of an hour. One through SSO lasts an
    /// hour, idle or not.
    const LENGTHS: SessionLengths = SessionLengths {
        standard: SessionLengthRule {
            length_in_minutes: Some(2 * DAY),
            idle_timeout_in_minutes: Some(15),
        },
        sso: SessionLengthRule {
            length_in_minutes: Some(HOUR),
            idle_timeout_in_minutes: None,
        },
    };

    /// What a session is revoked with, and what the audit log calls that.
    const UNUSED: (&str, &str) = ("Refresh token expired", "Not used for 30 days");
    const TOO_LONG: (&str, &str) = ("Session length reached", "Session length reached");
    const IDLE: (&str, &str) = ("Idle timeout reached", "Idle timeout reached");

    /// A sign-in of Ada's, by how many minutes ago each happened.
    #[derive(Clone, Copy)]
    struct SignIn {
        made: i64,
        last_active: Option<i64>,
        token_ran_out: i64,
        is_sso: bool,
        /// Whether its browser reports activity while somebody uses it: the mobile app does not.
        reports_activity: bool,
    }

    /// One in use, whose refresh token lasts for another month.
    const LIVE: SignIn = SignIn {
        made: 90,
        last_active: Some(1),
        token_ran_out: -30 * DAY,
        is_sso: false,
        reports_activity: true,
    };

    /// An entry of the audit log about a session: its action, its reason and when it ended.
    type Entry = (String, String, String);

    /// A server at one moment, and Ada, whose project keeps an audit log.
    struct Server {
        pool: PgPool,
        recorder: PgAuditLogRecorder,
        ada: Uuid,
        now: DateTime<Utc>,
    }

    impl Server {
        async fn new(pool: PgPool) -> TestResult<Self> {
            PgJobQueue::new(pool.clone()).ensure_schema().await?;
            let (project, ada) = (Uuid::new_v4(), Uuid::new_v4());
            sqlx::query(
                r#"INSERT INTO "Project" (_id, version, name, slug, "planName", "enableAuditLogs")
                   VALUES ($1, 1, 'Payments', 'payments', 'Enterprise', true)"#,
            )
            .bind(project)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "User" (_id, version, name, email, slug)
                   VALUES ($1, 1, 'Ada', 'ada@example.com', 'ada')"#,
            )
            .bind(ada)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TeamMember" (_id, version, "projectId", "userId",
                       "hasAcceptedInvitation")
                   VALUES (gen_random_uuid(), 1, $1, $2, true)"#,
            )
            .bind(project)
            .bind(ada)
            .execute(&pool)
            .await?;
            let license = LicenseProvider::new(
                Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs::default())),
                TrustedLicenseKeyRing::empty(),
            );
            let clickhouse = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
            Ok(Self {
                recorder: PgAuditLogRecorder::new(
                    pool.clone(),
                    clickhouse,
                    Arc::new(license),
                    true,
                ),
                pool,
                ada,
                now: "2026-10-16T10:05:00Z".parse()?,
            })
        }

        fn ago(&self, minutes: i64) -> DateTime<Utc> {
            self.now - ChronoDuration::minutes(minutes)
        }

        async fn sign_in(&self, sign_in: SignIn) -> TestResult<Uuid> {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "UserSession" (_id, version, "userId", "refreshToken", "createdAt",
                       "lastActiveAt", "refreshTokenExpiresAt", "additionalInfo")
                   VALUES ($1, 1, $2, $1::text, $3, $4, $5, $6)"#,
            )
            .bind(id)
            .bind(self.ada)
            .bind(self.ago(sign_in.made))
            .bind(sign_in.last_active.map(|minutes| self.ago(minutes)))
            .bind(self.ago(sign_in.token_ran_out))
            .bind(json!({
                "isGlobalLogin": !sign_in.is_sso,
                "reportsActivityWhileInUse": sign_in.reports_activity,
            }))
            .execute(&self.pool)
            .await?;
            Ok(id)
        }

        async fn sign_out(&self, session: Uuid) -> TestResult {
            sqlx::query(
                r#"UPDATE "UserSession" SET "isRevoked" = true, "revokedReason" = 'User logout'
                   WHERE _id = $1"#,
            )
            .bind(session)
            .execute(&self.pool)
            .await?;
            Ok(())
        }

        /// The sessions that have ended, each with the words it was revoked with.
        async fn ended(&self) -> TestResult<BTreeMap<Uuid, String>> {
            let ended: Vec<(Uuid, String)> = sqlx::query_as(
                r#"SELECT _id, "revokedReason" FROM "UserSession" WHERE "isRevoked""#,
            )
            .fetch_all(&self.pool)
            .await?;
            Ok(BTreeMap::from_iter(ended))
        }

        /// Every entry of the audit log, with the session it is about.
        async fn entries(&self) -> TestResult<Vec<(Uuid, Entry)>> {
            let rows: Vec<Value> = sqlx::query_scalar(
                r#"SELECT "entry" FROM "ou_jobs",
                       jsonb_array_elements("payload"::jsonb -> 'data' -> 'rows') "entry"
                   WHERE "queue" = 'AuditLogWrite'"#,
            )
            .fetch_all(&self.pool)
            .await?;
            let mut entries = Vec::new();
            for row in rows {
                let text = |field: &str| row[field].as_str().unwrap_or_default().to_string();
                let changes: Vec<Value> = serde_json::from_str(&text("changes"))?;
                let said = |field: &str| {
                    let change = changes.iter().find(|change| change["field"] == field);
                    let value = change.and_then(|change| change["newValue"].as_str());
                    value.unwrap_or_default().to_string()
                };
                let entry = (text("action"), said("reason"), said("endedAt"));
                entries.push((text("resourceId").parse()?, entry));
            }
            Ok(entries)
        }
    }

    /// The job runs every five minutes, however many people are signed in, and reads only the
    /// sessions it has to end (#18861).
    #[tokio::test]
    async fn only_the_sign_ins_that_just_ran_out_are_read_and_each_is_ended_once() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let server = Server::new(pool).await?;
        let sso = SignIn {
            is_sso: true,
            ..LIVE
        };
        let idle = SignIn {
            last_active: Some(50),
            ..LIVE
        };
        let mut names = BTreeMap::new();
        let mut just_ran_out = BTreeMap::new();
        for (name, sign_in, ran_out) in [
            ("in use", LIVE, None),
            ("in use through SSO", SignIn { made: 55, ..sso }, None),
            (
                "idle through SSO",
                SignIn {
                    made: 55,
                    is_sso: true,
                    ..idle
                },
                None,
            ),
            (
                "idle in the mobile app",
                SignIn {
                    reports_activity: false,
                    ..idle
                },
                None,
            ),
            (
                "idle, but not by the margin more",
                SignIn {
                    last_active: Some(44),
                    ..LIVE
                },
                None,
            ),
            (
                "not active since it signed in",
                SignIn {
                    last_active: None,
                    ..LIVE
                },
                None,
            ),
            (
                "unused, more than a day ago",
                SignIn {
                    token_ran_out: DAY + 1,
                    ..LIVE
                },
                None,
            ),
            (
                "too long, more than a day ago",
                SignIn {
                    made: 3 * DAY + 1,
                    ..LIVE
                },
                None,
            ),
            (
                "idle, more than a day ago",
                SignIn {
                    made: DAY + HOUR,
                    last_active: Some(DAY + 16),
                    ..LIVE
                },
                None,
            ),
            (
                "unused",
                SignIn {
                    token_ran_out: 5,
                    ..LIVE
                },
                Some((UNUSED, 5)),
            ),
            (
                "unused for almost a day",
                SignIn {
                    token_ran_out: DAY - 1,
                    ..LIVE
                },
                Some((UNUSED, DAY - 1)),
            ),
            (
                "too long",
                SignIn {
                    made: 2 * DAY + 30,
                    ..LIVE
                },
                Some((TOO_LONG, 30)),
            ),
            ("too long for SSO", sso, Some((TOO_LONG, 30))),
            ("idle", idle, Some((IDLE, 35))),
        ] {
            names.insert(server.sign_in(sign_in).await?, name);
            if let Some((reason, minutes)) = ran_out {
                just_ran_out.insert(name, (reason, server.ago(minutes)));
            }
        }
        let unused = SignIn {
            token_ran_out: 5,
            ..LIVE
        };
        let signed_out = server.sign_in(unused).await?;
        server.sign_out(signed_out).await?;
        names.insert(signed_out, "signed out");

        // Two of them at a time.
        let recorder = &server.recorder;
        let mut read = BTreeMap::new();
        let mut after = Uuid::nil();
        loop {
            let page = recorder
                .sessions_that_ran_out(LENGTHS, server.now, after, 2)
                .await?;
            let Some(last) = page.last() else { break };
            after = last.id;
            read.extend(page.iter().map(|it| (names[&it.id], (it.reason, it.at))));
        }
        let to_read: BTreeMap<_, _> = just_ran_out
            .iter()
            .map(|(name, ((reason, _), at))| (*name, (*reason, *at)))
            .collect();
        assert_eq!(read, to_read);

        let ended = recorder.end_them_by_the_page(LENGTHS, server.now, 2);
        assert_eq!(ended.await?, 5);
        let ended = server.ended().await?;
        let ended = ended
            .iter()
            .map(|(id, reason)| (names[id], reason.as_str()));
        let mut to_end: BTreeMap<_, _> = just_ran_out
            .iter()
            .map(|(name, ((reason, _), _))| (*name, *reason))
            .collect();
        to_end.insert("signed out", "User logout");
        assert_eq!(BTreeMap::from_iter(ended), to_end);

        // The audit log says of each that it ended when it ran out, and says so once, also when the
        // job runs again.
        let again = recorder.end_them_by_the_page(LENGTHS, server.now, 2);
        assert_eq!(again.await?, 0);
        let entries = server.entries().await?;
        assert_eq!(entries.len(), 5, "{entries:?}");
        let entries = entries.into_iter().map(|(id, entry)| (names[&id], entry));
        let to_say = just_ran_out.into_iter().map(|(name, ((_, says), at))| {
            let at = at.to_rfc3339_opts(SecondsFormat::Millis, true);
            (name, ("SessionTimeout".to_string(), says.to_string(), at))
        });
        assert_eq!(BTreeMap::from_iter(entries), BTreeMap::from_iter(to_say));
        Ok(())
    }

    #[tokio::test]
    async fn a_sign_in_that_is_used_or_ended_before_its_turn_is_left_alone() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let server = Server::new(pool).await?;
        let idle = SignIn {
            last_active: Some(50),
            ..LIVE
        };
        let used = server.sign_in(idle).await?;
        let signed_out = server.sign_in(idle).await?;
        let recorder = &server.recorder;
        let page = recorder
            .sessions_that_ran_out(LENGTHS, server.now, Uuid::nil(), 10)
            .await?;
        assert_eq!(page.len(), 2);

        // Ada comes back to one and signs out of the other before the job comes to them.
        sqlx::query(r#"UPDATE "UserSession" SET "lastActiveAt" = $2 WHERE _id = $1"#)
            .bind(used)
            .bind(server.now)
            .execute(&server.pool)
            .await?;
        server.sign_out(signed_out).await?;
        for session in &page {
            assert!(!recorder.end_one(session, server.now).await?);
        }
        let ended = BTreeMap::from([(signed_out, "User logout".to_string())]);
        assert_eq!(server.ended().await?, ended);
        assert!(server.entries().await?.is_empty());
        Ok(())
    }
}
