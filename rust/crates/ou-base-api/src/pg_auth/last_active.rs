//! When a person, or a project, was last active (`UserService.updateLastActive`,
//! `ProjectService.updateLastActive`): what an administrator goes by when removing accounts
//! that nobody uses. Written at most once in five minutes, however many servers a person's
//! requests reach, beside the request and without any of the steps of an edit: no hook runs,
//! no workflow or audit entry follows, and the record's "updated at" stays.

use super::PgAuthResolver;
use chrono::Duration;
use uuid::Uuid;

/// How long a date is good enough (`LAST_ACTIVE_THROTTLE_MS`).
const GOOD_FOR_MS: i64 = 5 * 60 * 1_000;

/// Whose date it is.
#[derive(Debug, Clone, Copy)]
pub(super) enum Whose {
    Person,
    Project,
}

impl Whose {
    /// Writes the date `$1` to `$2`, unless one after `$3` is there: another server's.
    fn statement(self) -> &'static str {
        match self {
            Self::Person => {
                r#"UPDATE "User" SET "lastActive" = $1 WHERE "_id" = $2 AND "deletedAt" IS NULL
                   AND ("lastActive" IS NULL OR "lastActive" <= $3)"#
            }
            Self::Project => {
                r#"UPDATE "Project" SET "lastActive" = $1 WHERE "_id" = $2 AND "deletedAt" IS NULL
                   AND ("lastActive" IS NULL OR "lastActive" <= $3)"#
            }
        }
    }
}

impl PgAuthResolver {
    /// Writes that `id` is active now, on a task of its own: the request neither waits for it
    /// nor fails with it.
    pub(super) fn mark_active(&self, whose: Whose, id: &str) {
        let Ok(id) = Uuid::parse_str(id.trim()) else {
            return;
        };
        let (key, now_ms) = (format!("{whose:?} {id}"), self.now_ms());
        {
            // Of many requests at once, the first writes.
            let mut written = self.last_active.lock();
            if written.get(&key, now_ms).is_some() {
                return;
            }
            written.set(&key, (), GOOD_FOR_MS, now_ms);
        }
        let (pool, now, kept) = (self.pool.clone(), self.now(), self.last_active.clone());
        self.activity.run(async move {
            let written = sqlx::query(whose.statement())
                .bind(now)
                .bind(id)
                .bind(now - Duration::milliseconds(GOOD_FOR_MS))
                .execute(&pool)
                .await;
            if let Err(error) = written {
                kept.lock().delete(&key);
                tracing::warn!(%error, "Could not write that {key} was active.");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{
        authenticate_request, AuthRequestInput, HEADER_MCP_DELEGATION, HEADER_PROJECT_ID,
    };
    use crate::pg_auth::{AuthClock, PgAuthSettings};
    use crate::session_token::{sign_session_token, SessionTokenFields};
    use chrono::{DateTime, Utc};
    use http::HeaderValue;
    use ou_db_pg::testing::fresh_pool;
    use ou_security::auth_middleware::{sign_mcp_delegation_token, McpDelegationClaims};
    use ou_testkit::or_skip;
    use ou_wire::HEADER_API_KEY;
    use serde_json::Value;
    use sqlx::PgPool;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SECRET: &str = concat!("last-", "active-", "signing-", "value");
    /// Alice, her session, Acme, where she works, and its API key: rows of
    /// `tests/fixtures/pg_auth_rows.sql`, where nobody was ever active.
    const ALICE: &str = "a0000000-0000-4000-8000-000000000001";
    const SESSION: &str = "60000000-0000-4000-8000-000000000001";
    const ACME: &str = "b0000000-0000-4000-8000-000000000001";
    const KEY: &str = "5e000000-0000-4000-8000-000000000001";

    /// The time, moved by hand: the servers of a test go by the same.
    struct Time(AtomicI64);

    impl AuthClock for Time {
        fn now_ms(&self) -> i64 {
            self.0.load(Ordering::Relaxed)
        }
    }

    impl Time {
        /// 2026-12-01T00:00:00Z.
        fn start() -> Arc<Self> {
            Arc::new(Self(AtomicI64::new(1_796_083_200_000)))
        }

        fn at(&self, minute: i64) -> DateTime<Utc> {
            DateTime::from_timestamp_millis(1_796_083_200_000).unwrap_or_default()
                + Duration::minutes(minute)
        }

        fn set(&self, minute: i64) {
            let now = self.at(minute).timestamp_millis();
            self.0.store(now, Ordering::Relaxed);
        }
    }

    async fn seeded(
    ) -> Result<Option<(ou_testkit::TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
        let Some((db, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let rows = include_str!("../../tests/fixtures/pg_auth_rows.sql")
            .replace("{{ENCRYPTION_SECRET}}", SECRET);
        sqlx::raw_sql(sqlx::AssertSqlSafe(rows))
            .execute(&pool)
            .await?;
        Ok(Some((db, pool)))
    }

    fn server(pool: &PgPool, time: &Arc<Time>) -> PgAuthResolver {
        let settings = PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            mcp_oauth_enabled: true,
            ..PgAuthSettings::default()
        };
        PgAuthResolver::with_signing_key(pool.clone(), settings, SECRET.to_string())
            .with_clock(time.clone())
    }

    /// Alice's access token.
    fn signed_in(time: &Time) -> String {
        let token = sign_session_token(
            SECRET,
            &SessionTokenFields {
                user_id: ALICE.into(),
                email: "alice@example.com".into(),
                name: "Alice".into(),
                timezone: None,
                is_master_admin: false,
                is_global_login: true,
                session_id: SESSION.into(),
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            time.now_ms() / 1000,
            86_400,
        );
        format!("Bearer {token}")
    }

    /// `server` lets a request with these headers in, and has written what follows from it.
    async fn asks(server: &PgAuthResolver, headers: &[(&'static str, &str)]) -> TestResult {
        let mut request = AuthRequestInput::default();
        for (name, value) in headers {
            let value = HeaderValue::from_str(value)?;
            request.headers.insert(*name, value);
        }
        authenticate_request(server, &request).await?;
        server.activity.wait().await;
        Ok(())
    }

    /// When Alice and Acme were last active.
    async fn dates(
        pool: &PgPool,
    ) -> Result<[Option<DateTime<Utc>>; 2], Box<dyn std::error::Error>> {
        let (alice, acme) = sqlx::query_as(
            r#"SELECT (SELECT "lastActive" FROM "User" WHERE "_id" = $1::uuid),
                      (SELECT "lastActive" FROM "Project" WHERE "_id" = $2::uuid)"#,
        )
        .bind(ALICE)
        .bind(ACME)
        .fetch_one(pool)
        .await?;
        Ok([alice, acme])
    }

    /// Alice's and Acme's rows but for that date.
    async fn all_else(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT to_jsonb(u) - 'lastActive' FROM "User" u WHERE "_id" = $1::uuid
               UNION ALL
               SELECT to_jsonb(p) - 'lastActive' FROM "Project" p WHERE "_id" = $2::uuid"#,
        )
        .bind(ALICE)
        .bind(ACME)
        .fetch_all(pool)
        .await
    }

    /// Requests of one person to two servers, minute by minute: the date is written once in
    /// five minutes, whichever server they reach, and nothing else of either row changes.
    #[tokio::test]
    async fn the_date_is_written_once_in_five_minutes_whatever_server_is_asked() -> TestResult {
        let (_db, pool) = or_skip!(seeded().await?);
        let time = Time::start();
        let servers = [server(&pool, &time), server(&pool, &time)];
        let before = all_else(&pool).await?;
        let session = signed_in(&time);
        let alone: &[(&str, &str)] = &[("authorization", &session)];
        let in_acme: &[(&str, &str)] = &[("authorization", &session), (HEADER_PROJECT_ID, ACME)];
        for (minute, asked, headers, alice, acme) in [
            (0, 0, alone, 0, None),
            (1, 0, in_acme, 0, Some(1)),
            (2, 1, in_acme, 0, Some(1)),
            (4, 0, in_acme, 0, Some(1)),
            (7, 0, in_acme, 7, Some(7)),
            (8, 1, in_acme, 7, Some(7)),
            (14, 1, alone, 14, Some(7)),
        ] {
            time.set(minute);
            asks(&servers[asked], headers).await?;
            assert_eq!(
                dates(&pool).await?,
                [Some(time.at(alice)), acme.map(|minute| time.at(minute))],
                "in minute {minute}"
            );
        }
        assert_eq!(all_else(&pool).await?, before);
        Ok(())
    }

    /// An API key works in its project as nobody; an MCP client as the person who connected it.
    #[tokio::test]
    async fn a_key_dates_its_project_and_an_mcp_client_its_person_too() -> TestResult {
        let (_db, pool) = or_skip!(seeded().await?);
        let time = Time::start();
        let server = server(&pool, &time);
        asks(&server, &[(HEADER_API_KEY, KEY)]).await?;
        assert_eq!(dates(&pool).await?, [None, Some(time.at(0))]);

        time.set(6);
        let claims = McpDelegationClaims {
            user_id: ALICE.into(),
            user_email: "alice@example.com".into(),
            user_name: "Alice".into(),
            project_id: ACME.into(),
            grant_id: "77777777-7777-4777-8777-777777777777".into(),
            client_id: "client".into(),
            client_name: "Client".into(),
            can_write: true,
        };
        let token = sign_mcp_delegation_token(&claims, SECRET, time.now_ms(), 60);
        let token = token.ok_or("the token is signed")?;
        asks(&server, &[(HEADER_MCP_DELEGATION, &token)]).await?;
        assert_eq!(dates(&pool).await?, [Some(time.at(6)); 2]);
        Ok(())
    }

    /// The request goes on when the date cannot be written, and the next one writes it.
    #[tokio::test]
    async fn a_date_that_could_not_be_written_is_written_by_the_next_request() -> TestResult {
        let (_db, pool) = or_skip!(seeded().await?);
        let time = Time::start();
        let server = server(&pool, &time);
        let session = signed_in(&time);
        let refuse = r#"ALTER TABLE "User" ADD CONSTRAINT "refused" CHECK ("lastActive" IS NULL)"#;
        let mend = r#"ALTER TABLE "User" DROP CONSTRAINT "refused""#;
        for (change, alice) in [(refuse, None), (mend, Some(time.at(0)))] {
            sqlx::query(change).execute(&pool).await?;
            asks(&server, &[("authorization", &session)]).await?;
            assert_eq!(dates(&pool).await?, [alice, None]);
        }
        Ok(())
    }
}
