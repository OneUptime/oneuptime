//! What an API key may do with a blocklist feed's secret and with a data source, over PostgreSQL:
//! what its permissions say, as for a session holding the same ones, and nothing more.

use crate::common::{
    api_key_headers, api_key_holding, master_api_key_headers, mcp_member_headers,
    project_api_key_headers, send, send_json, HttpResponse, TestResult,
};
use crate::hooked_platform::HookedPlatform;
use axum::http::{header, Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_crypto::legacy_hash_bare;
use ou_db_pg::UserPermission;
use ou_domain_platform::state::PlatformConfig;
use ou_domain_platform::testing::ensure_project;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const FEEDS: &str = "SecurityBlocklistFeed";
const DATA_SOURCE_NOT_FOUND: &str = "Data source not found, or you do not have access to it.";

type Headers = Vec<(&'static str, &'static str)>;

/// A feed's secrets, as its row holds them.
#[derive(Debug, PartialEq)]
struct StoredSecrets {
    secret: Option<String>,
    secret_hint: Option<String>,
    previous_secret: Option<String>,
    previous_secret_expires_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
    version: i32,
}

fn hash(secret: &str) -> String {
    legacy_hash_bare(secret, &PlatformConfig::default().encryption_secret)
}

/// Headers that outlive what they were made of.
fn kept(headers: Vec<(&str, &str)>) -> Headers {
    let keep = |text: &str| -> &'static str { Box::leak(text.to_string().into_boxed_str()) };
    headers
        .into_iter()
        .map(|(name, value)| (keep(name), keep(value)))
        .collect()
}

/// `headers` without the project they name.
fn naming_no_project(headers: Headers) -> Headers {
    headers
        .into_iter()
        .filter(|(name, _)| *name != "tenantid")
        .collect()
}

/// A key of `project` holding `permissions`.
fn key_of(project: &str, permissions: &[UserPermission]) -> Headers {
    let id = Uuid::new_v4().to_string();
    kept(api_key_holding(project, &id, permissions.to_vec(), false))
}

struct Served {
    platform: HookedPlatform,
    project: String,
    other_project: String,
}

impl Served {
    async fn over(pool: &PgPool) -> TestResult<Self> {
        let (project_id, other_project_id) = (Uuid::new_v4(), Uuid::new_v4());
        ensure_project(pool, project_id).await?;
        ensure_project(pool, other_project_id).await?;
        Ok(Self {
            platform: HookedPlatform::over(pool)?,
            project: project_id.to_string(),
            other_project: other_project_id.to_string(),
        })
    }

    /// A feed of the project whose secret is `secret`.
    async fn feed(&self, secret: &str) -> TestResult<Uuid> {
        let feed_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityBlocklistFeed" (
                   "_id", "version", "projectId", "name", "firewall", "family", "secret",
                   "secretHint", "secretMadeAt", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2::uuid, $3, 'Nftables', 'Both', $4, 'hint', NOW(), NOW(), NOW())"#,
        )
        .bind(feed_id)
        .bind(&self.project)
        .bind(format!("Edge firewall {}", feed_id.simple()))
        .bind(hash(secret))
        .execute(&self.platform.pool)
        .await?;
        Ok(feed_id)
    }

    async fn secrets_of(&self, feed_id: Uuid) -> TestResult<StoredSecrets> {
        let (secret, secret_hint, previous_secret, previous_secret_expires_at, revoked_at, version) =
            sqlx::query_as(
                r#"SELECT "secret", "secretHint", "previousSecret", "previousSecretExpiresAt",
                          "revokedAt", "version"
                   FROM "SecurityBlocklistFeed" WHERE "_id" = $1"#,
            )
            .bind(feed_id)
            .fetch_one(&self.platform.pool)
            .await?;
        Ok(StoredSecrets {
            secret,
            secret_hint,
            previous_secret,
            previous_secret_expires_at,
            revoked_at,
            version,
        })
    }

    async fn change_secret(
        &self,
        headers: &[(&str, &str)],
        feed_id: Uuid,
        action: &str,
    ) -> TestResult<HttpResponse> {
        let uri = format!("/api/security-blocklist-feed/{feed_id}/{action}-secret");
        send(&self.platform.router, Method::POST, &uri, headers, None).await
    }

    /// A data source of the project.
    async fn data_source(&self) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataSource" (
                   "_id", "version", "projectId", "name", "slug", "dataSourceType", "databaseHost",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2::uuid, 'Warehouse', $3, 'PostgreSQL', 'db.internal', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(&self.project)
        .bind(format!("warehouse-{}", id.simple()))
        .execute(&self.platform.pool)
        .await?;
        Ok(id)
    }

    async fn test(&self, headers: &[(&str, &str)], source: &Value) -> TestResult<HttpResponse> {
        let body = json!({ "dataSourceId": source });
        let uri = "/api/data-source/test";
        send_json(&self.platform.router, Method::POST, uri, headers, &body).await
    }

    async fn query(&self, headers: &[(&str, &str)], source: &Value) -> TestResult<HttpResponse> {
        let body = json!({
            "dataSourceId": source,
            "query": "up",
            "startDate": "2026-03-01T00:00:00Z",
            "endDate": "2026-03-01T01:00:00Z",
        });
        let uri = "/api/data-source/query";
        send_json(&self.platform.router, Method::POST, uri, headers, &body).await
    }
}

/// What a route threw: its status and `{ error }`.
fn thrown(response: &HttpResponse) -> TestResult<(StatusCode, Value)> {
    Ok((response.status, response.json()?["error"].clone()))
}

#[tokio::test]
async fn a_key_that_may_edit_feeds_changes_a_feeds_secret() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let key_id = Uuid::new_v4().to_string();
    let key = api_key_holding(
        &served.project,
        &key_id,
        ["ReadSecurityBlocklistFeed", "EditSecurityBlocklistFeed"]
            .map(UserPermission::allow)
            .to_vec(),
        false,
    );
    let feed = served.feed("the first secret").await?;

    let rotated = served.change_secret(&key, feed, "rotate").await?;
    assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.text()?);
    assert_eq!(
        rotated.header(header::CACHE_CONTROL.as_str()),
        Some("no-store")
    );
    let answer = rotated.json()?;
    let secret = answer["secret"].as_str().ok_or("a secret")?;
    let stored = served.secrets_of(feed).await?;
    assert_eq!(stored.secret, Some(hash(secret)));
    assert_eq!(stored.previous_secret, Some(hash("the first secret")));
    assert_eq!(stored.secret_hint.as_deref(), answer["secretHint"].as_str());
    assert_eq!(stored.revoked_at, None);
    // The secret it replaced works for a day more, as the answer says.
    let until = stored.previous_secret_expires_at.ok_or("an end")?;
    let told: DateTime<Utc> = serde_json::from_value(answer["previousSecretExpiresAt"].clone())?;
    assert_eq!(until, told);
    let grace = until - Utc::now();
    assert!(grace <= Duration::hours(24) && grace > Duration::hours(23));

    let revoked = served.change_secret(&key, feed, "revoke").await?;
    assert_eq!(revoked.status, StatusCode::OK, "{}", revoked.text()?);
    assert_eq!(revoked.json()?, json!({}));
    let stored = served.secrets_of(feed).await?;
    assert_eq!(stored.secret, None);
    assert_eq!(stored.secret_hint, None);
    assert_eq!(stored.previous_secret, None);
    assert_eq!(stored.previous_secret_expires_at, None);
    assert!(stored.revoked_at.is_some());

    // Each is in the audit log under the key's name.
    let audited = served.platform.audited(FEEDS);
    assert_eq!(audited.len(), 2, "{audited:?}");
    for entry in &audited {
        assert_eq!(entry.operation, "update");
        assert_eq!(entry.record_id, feed.to_string());
        assert_eq!(entry.actor_type, "APIKey");
        assert_eq!(entry.actor_id.as_deref(), Some(key_id.as_str()));
        assert_eq!(entry.api_key_name.as_deref(), Some("Test API key"));
    }

    // The secret of a feed that had none replaces none.
    let answer = served.change_secret(&key, feed, "rotate").await?.json()?;
    assert_eq!(answer["previousSecretExpiresAt"], Value::Null);
    let stored = served.secrets_of(feed).await?;
    assert_eq!((stored.previous_secret, stored.revoked_at), (None, None));

    // A feed carries no labels, so what is allowed for some of them is allowed for every feed
    // (`ReadPermission.getGrantedLabelsCondition`).
    let label = Uuid::new_v4().to_string();
    let of_a_label = key_of(
        &served.project,
        &["ReadSecurityBlocklistFeed", "EditSecurityBlocklistFeed"]
            .map(|permission| UserPermission::allow(permission).with_labels([label.as_str()])),
    );
    let rotated = served.change_secret(&of_a_label, feed, "rotate").await?;
    assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.text()?);

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn who_may_not_edit_a_feed_leaves_its_secret_alone() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let feed = served.feed("the first secret").await?;
    let before = served.secrets_of(feed).await?;
    let allow = UserPermission::allow;

    let mut pointed_here = naming_no_project(kept(api_key_headers(&served.other_project)));
    pointed_here.extend(kept(vec![("tenantid", served.project.as_str())]));
    let unknown_key = Uuid::new_v4().to_string();
    let user = Uuid::new_v4().to_string();
    for (who, headers, status) in [
        (
            "a key that reads feeds",
            key_of(&served.project, &[allow("ReadSecurityBlocklistFeed")]),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "a key kept from editing feeds",
            key_of(
                &served.project,
                &[
                    allow("ProjectOwner"),
                    UserPermission::block("EditSecurityBlocklistFeed"),
                ],
            ),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "a key that only reads, of an owner",
            kept(project_api_key_headers(&served.project, true)),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "a key of another project",
            kept(api_key_headers(&served.other_project)),
            StatusCode::NOT_FOUND,
        ),
        (
            "a key of another project that names this one",
            pointed_here,
            StatusCode::NOT_FOUND,
        ),
        (
            "the master key in another project",
            kept(master_api_key_headers(&served.other_project)),
            StatusCode::NOT_FOUND,
        ),
        (
            "an assistant that only reads",
            mcp_member_headers(&user, &served.project, "ProjectOwner", false),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "a key there is none of",
            kept(vec![
                ("apikey", unknown_key.as_str()),
                ("tenantid", served.project.as_str()),
            ]),
            StatusCode::BAD_REQUEST,
        ),
        ("nobody", Headers::new(), StatusCode::UNAUTHORIZED),
    ] {
        for action in ["rotate", "revoke"] {
            let refused = served.change_secret(&headers, feed, action).await?;
            let answer = refused.text()?;
            assert_eq!(refused.status, status, "{who}, {action}: {answer}");
            assert!(!answer.contains("\"secret\""), "{who}, {action}: {answer}");
            assert_eq!(served.secrets_of(feed).await?, before, "{who}, {action}");
        }
    }
    assert!(served.platform.audited(FEEDS).is_empty());

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn the_master_key_changes_the_secret_of_any_projects_feed() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let feed = served.feed("the first secret").await?;

    let in_project = kept(master_api_key_headers(&served.project));
    let mut current = hash("the first secret");
    for headers in [in_project.clone(), naming_no_project(in_project)] {
        let rotated = served.change_secret(&headers, feed, "rotate").await?;
        assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.text()?);
        let stored = served.secrets_of(feed).await?;
        let secret = rotated.json()?["secret"].as_str().map(hash);
        assert_eq!(stored.secret, secret);
        assert_eq!(stored.previous_secret, Some(current));
        current = secret.ok_or("a secret")?;

        let revoked = served.change_secret(&headers, feed, "revoke").await?;
        assert_eq!(revoked.status, StatusCode::OK, "{}", revoked.text()?);
        assert!(served.secrets_of(feed).await?.revoked_at.is_some());
        sqlx::query(r#"UPDATE "SecurityBlocklistFeed" SET "secret" = $2 WHERE "_id" = $1"#)
            .bind(feed)
            .bind(&current)
            .execute(&pool)
            .await?;
    }

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn two_rotations_at_once_keep_the_earlier_ones_secret_working() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let key = api_key_headers(&served.project);
    for _ in 0..5 {
        let feed = served.feed("the first secret").await?;
        let (one, other) = tokio::try_join!(
            served.change_secret(&key, feed, "rotate"),
            served.change_secret(&key, feed, "rotate"),
        )?;
        let mut answered = Vec::new();
        for rotated in [one, other] {
            assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.text()?);
            answered.push(rotated.json()?["secret"].as_str().map(hash));
        }
        let stored = served.secrets_of(feed).await?;
        let mut working = vec![stored.secret, stored.previous_secret];
        answered.sort();
        working.sort();
        assert_eq!(working, answered);
    }

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn a_key_reads_a_data_source_as_its_permissions_say() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let source = json!(served.data_source().await?);
    let allow = UserPermission::allow;
    let master = kept(master_api_key_headers(&served.project));

    for (who, headers) in [
        (
            "a key that reads data sources",
            key_of(&served.project, &[allow("ReadDataSource")]),
        ),
        // Asking a data source changes nothing of the project.
        (
            "a key that only reads, of an owner",
            kept(project_api_key_headers(&served.project, true)),
        ),
        ("the master key", master.clone()),
        (
            "the master key, naming no project",
            naming_no_project(master.clone()),
        ),
    ] {
        let tested = served.test(&headers, &source).await?;
        assert_eq!(tested.status, StatusCode::OK, "{who}: {}", tested.text()?);
        assert_eq!(tested.json()?["ok"], true, "{who}");
        let queried = served.query(&headers, &source).await?;
        assert_eq!(queried.status, StatusCode::OK, "{who}: {}", queried.text()?);
        assert_eq!(queried.json()?["resultKind"], "TimeSeries", "{who}");
    }

    let mut pointed_here = naming_no_project(kept(api_key_headers(&served.other_project)));
    pointed_here.extend(kept(vec![("tenantid", served.project.as_str())]));
    for (who, headers, status, message) in [
        (
            "a key that reads no data source",
            key_of(&served.project, &[allow("StatusPageAdmin")]),
            StatusCode::UNPROCESSABLE_ENTITY,
            None,
        ),
        (
            "a key that edits data sources, and reads none",
            key_of(&served.project, &[allow("EditDataSource")]),
            StatusCode::UNPROCESSABLE_ENTITY,
            None,
        ),
        (
            "a key kept from reading data sources",
            key_of(
                &served.project,
                &[
                    allow("ProjectOwner"),
                    UserPermission::block("ReadDataSource"),
                ],
            ),
            StatusCode::UNPROCESSABLE_ENTITY,
            None,
        ),
        (
            "a key of another project",
            kept(api_key_headers(&served.other_project)),
            StatusCode::BAD_REQUEST,
            Some(DATA_SOURCE_NOT_FOUND),
        ),
        (
            "a key of another project that names this one",
            pointed_here,
            StatusCode::BAD_REQUEST,
            Some(DATA_SOURCE_NOT_FOUND),
        ),
        (
            "the master key in another project",
            kept(master_api_key_headers(&served.other_project)),
            StatusCode::BAD_REQUEST,
            Some(DATA_SOURCE_NOT_FOUND),
        ),
    ] {
        for answer in [
            served.test(&headers, &source).await?,
            served.query(&headers, &source).await?,
        ] {
            let (told_status, told) = thrown(&answer)?;
            assert_eq!(told_status, status, "{who}: {}", answer.text()?);
            assert!(told.is_string(), "{who}: {}", answer.text()?);
            if let Some(message) = message {
                assert_eq!(told, message, "{who}");
            }
        }
    }
    for answer in [
        served.test(&[], &source).await?,
        served.query(&[], &source).await?,
    ] {
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    }

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn a_key_reads_its_projects_metrics_as_its_permissions_say() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let metrics = json!("oneuptime-metrics");
    let master = kept(master_api_key_headers(&served.project));

    for headers in [
        key_of(
            &served.project,
            &[UserPermission::allow("ReadTelemetryServiceMetrics")],
        ),
        master.clone(),
    ] {
        let answer = served.query(&headers, &metrics).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    }

    let blind = key_of(&served.project, &[UserPermission::allow("ReadDataSource")]);
    let refused = served.query(&blind, &metrics).await?;
    assert_eq!(
        thrown(&refused)?,
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!("You do not have permission to read this project's metrics. Ask a Project Owner or Project Admin for a role that reads telemetry."),
        )
    );
    // The metrics are a project's: a request that names none has none to read.
    let nowhere = served.query(&naming_no_project(master), &metrics).await?;
    assert_eq!(
        thrown(&nowhere)?,
        (
            StatusCode::BAD_REQUEST,
            json!("This request names no project. Open the dashboard from its project, and try again."),
        )
    );

    pool.close().await;
    Ok(())
}
