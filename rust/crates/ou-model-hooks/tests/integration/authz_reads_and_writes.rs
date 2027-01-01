//! Who may read and write the tables whose Node services checked it themselves (#14521), asked
//! as the Dashboard asks: through the API (`BaseApiRouter`) over this crate's hooks, by people
//! signed in with sessions `PgAuthResolver` reads from rows written as Node writes them.
//!
//! - `VercelMarketplaceInstallation`: an installation's Vercel access token is never served,
//!   not even to a master admin.
//! - `UserNotificationEmailRollupBatch` and `UserNotificationEmailRollupItem`: only the server
//!   writes them, master admins included.
//! - `TelemetryExceptionActivity`: an exception's activity is shown only to those who can read
//!   the exception, and a read names at most 100 exceptions.
//! - `TelemetryException`: a list by the fingerprint of a merged exception finds the exception it
//!   was merged into, for those who may read that one.
//! - `StatusPageSubscriberNotificationTemplate` and its links to status pages: a template places
//!   incident labels or custom fields only for those who may read them for every incident.
//! - `ServiceLevelObjectiveOwnerUser` and `ServiceLevelObjectiveOwnerTeam`: an owner is of the
//!   SLO's project, and its adding and removing is in the SLO's feed.
//! - `SecurityPlaybook`: a containment step runs without approval only when a Security Admin says
//!   so, and steps name connections and case statuses that fit them.

use axum::body::Body;
use axum::Router;
use chrono::Utc;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings};
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_model_hooks::email_rollup::{EMAIL_ROLLUP_BATCH_REFUSAL, EMAIL_ROLLUP_ITEM_REFUSAL};
use ou_model_hooks::telemetry_exception_activity::NAME_THE_EXCEPTION_MESSAGE;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// What the server signs sessions and encrypts columns with, here.
const SECRET: &str = concat!("authz-", "reads-", "and-", "writes-", "secret");

/// The longest one request may take before the test gives up on it.
const ASK_BOUND: Duration = Duration::from_secs(60);

/// The API as the server mounts it, over this crate's hooks, and the service OneUptime writes
/// through.
struct Api {
    router: Router,
    service: PgService,
    pool: PgPool,
}

fn api_on(pool: &PgPool) -> TestResult<Api> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new().with_postgres(pool.clone()),
    )?;
    let service_config = PgServiceConfig {
        encryption_secret: SECRET.to_string(),
        hooks,
        ..PgServiceConfig::default()
    };
    let settings = PgAuthSettings {
        encryption_secret: Some(SECRET.to_string()),
        previous_encryption_secret: None,
        billing_enabled: false,
        subscription_plans: Vec::new(),
        mcp_oauth_enabled: false,
        enterprise_edition: false,
    };
    let router = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: Arc::new(PgAuthResolver::with_signing_key(
            pool.clone(),
            settings,
            SECRET.to_string(),
        )),
        service_config: service_config.clone(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        service_config,
    );
    Ok(Api {
        router,
        service,
        pool: pool.clone(),
    })
}

fn table(name: &str) -> TestResult<&'static PgTableDescriptor> {
    Ok(find_pg_table(name).ok_or_else(|| format!("no table {name}"))?)
}

fn row(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

impl Api {
    /// A project.
    async fn project(&self) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
        )
        .bind(id)
        .bind(format!("acme-{}", id.simple()))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A person, a master admin or not.
    async fn person(&self, is_master_admin: bool) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin")
            VALUES ($1, 1, 'Someone', $2, $3, $4)"#,
        )
        .bind(id)
        .bind(format!("{}@example.com", id.simple()))
        .bind(id.simple().to_string())
        .bind(is_master_admin)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// `user`, on a team of `project` of their own that is given `permission`, `scope`d.
    async fn member(&self, project: Uuid, user: Uuid, permission: &str, scope: &str) -> TestResult {
        let team = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Team', $3)"#,
        )
        .bind(team)
        .bind(project)
        .bind(team.simple().to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
            VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(user)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
            VALUES ($1, 1, $2, $3, $4, false, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(permission)
        .bind(scope)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// An access token of a live session of `user`'s.
    async fn signed_in(&self, user: Uuid, is_master_admin: bool) -> TestResult<String> {
        let session = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
            VALUES ($1, 1, $2, $3, now() + interval '1 day', false)"#,
        )
        .bind(session)
        .bind(user)
        .bind(session.to_string())
        .execute(&self.pool)
        .await?;
        Ok(sign_session_token(
            SECRET,
            &SessionTokenFields {
                user_id: user.to_string(),
                email: format!("{}@example.com", user.simple()),
                name: "Someone".to_string(),
                timezone: None,
                is_master_admin,
                is_global_login: true,
                session_id: session.to_string(),
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            Utc::now().timestamp() - 1,
            900,
        ))
    }

    /// What the API answers `token`'s `method` request of `uri` in `project`, with `body`.
    async fn ask(
        &self,
        method: Method,
        uri: &str,
        token: &str,
        project: Option<Uuid>,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json");
        if let Some(project) = project {
            request = request.header("tenantid", project.to_string());
        }
        let request = request.body(Body::from(serde_json::to_vec(&body)?))?;
        let response =
            tokio::time::timeout(ASK_BOUND, self.router.clone().oneshot(request)).await??;
        let status = response.status();
        let bytes = tokio::time::timeout(ASK_BOUND, response.into_body().collect())
            .await??
            .to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, body))
    }

    /// A row of `table_name` written as OneUptime writes it: its id.
    async fn written_by_oneuptime(&self, table_name: &str, data: Value) -> TestResult<Uuid> {
        let created = self
            .service
            .create(
                table(table_name)?,
                row(data),
                &InteractionProps::root(),
                vec![],
            )
            .await?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("the created row has no id")?;
        Ok(Uuid::parse_str(id)?)
    }

    async fn count_rows(&self, table_name: &str) -> TestResult<i64> {
        let sql = format!(r#"SELECT COUNT(*) FROM "{table_name}" WHERE "deletedAt" IS NULL"#);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&self.pool)
            .await?)
    }
}

/// The ids of the rows a list answered.
fn listed_ids(body: &Value) -> Vec<String> {
    body["data"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row["_id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn object_id(id: Uuid) -> Value {
    json!({ "_type": "ObjectID", "value": id.to_string() })
}

#[tokio::test]
async fn an_installations_vercel_token_is_never_served_not_even_to_a_master_admin() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let installation = api
        .written_by_oneuptime(
            "VercelMarketplaceInstallation",
            json!({
                "installationId": "icfg_authz",
                "accessToken": "vercel-token-of-the-installation",
                "status": "Active",
                "accountName": "Acme on Vercel",
            }),
        )
        .await?;
    // The token is kept, encrypted, and OneUptime reads it for its own calls to Vercel.
    let stored: Option<String> = sqlx::query_scalar(
        r#"SELECT "accessToken" FROM "VercelMarketplaceInstallation" WHERE "_id" = $1"#,
    )
    .bind(installation)
    .fetch_one(&pool)
    .await?;
    assert!(stored.is_some_and(|stored| !stored.contains("vercel-token-of-the-installation")));
    let as_oneuptime = api
        .service
        .find_one_by_id(
            table("VercelMarketplaceInstallation")?,
            installation,
            Some(&row(json!({ "accessToken": true }))),
            &InteractionProps::root(),
        )
        .await?
        .ok_or("OneUptime reads the installation")?;
    assert_eq!(
        as_oneuptime["accessToken"],
        json!("vercel-token-of-the-installation")
    );

    let admin = api.person(true).await?;
    let token = api.signed_in(admin, true).await?;
    let base = "/api/vercel-marketplace-installation";
    for select in [
        json!({ "installationId": true, "accessToken": true }),
        json!({ "accessToken": true }),
        json!({}),
    ] {
        let (status, body) = api
            .ask(
                Method::POST,
                &format!("{base}/get-list"),
                &token,
                None,
                json!({ "query": {}, "select": select }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let rows = body["data"].as_array().ok_or("a list")?;
        assert_eq!(rows.len(), 1, "{body}");
        assert!(rows[0].get("accessToken").is_none(), "{body}");
        assert_eq!(rows[0]["_id"], json!(installation.to_string()));
    }
    let (status, body) = api
        .ask(
            Method::POST,
            &format!("{base}/{installation}/get-item"),
            &token,
            None,
            json!({ "select": { "accountName": true, "accessToken": true } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["accountName"], json!("Acme on Vercel"), "{body}");
    assert!(body.get("accessToken").is_none(), "{body}");
    Ok(())
}

#[tokio::test]
async fn only_the_server_writes_email_rollup_batches_and_items() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let project = api.project().await?;
    // The person whose emails are rolled up, a member of the project as every owner is.
    let owner = api.person(false).await?;
    api.member(project, owner, "ProjectMember", "All").await?;
    let batch = json!({
        "projectId": project.to_string(),
        "userId": owner.to_string(),
        "toEmail": "owner@example.com",
        "status": "Claimed",
        "claimedAt": "2026-12-16T10:00:00.000Z",
        "claimEpochStartsAt": "2026-12-16T10:00:00.000Z",
    });
    let item = json!({
        "projectId": project.to_string(),
        "userId": owner.to_string(),
        "toEmail": "owner@example.com",
        "eventType": "IncidentCreated",
        "rollupCategory": "Incident",
        "subject": "An incident was declared",
    });
    // The server's own writers: the flush sweep's claim and the notification write path.
    let batch_id = api
        .written_by_oneuptime("UserNotificationEmailRollupBatch", batch.clone())
        .await?;
    let item_id = api
        .written_by_oneuptime("UserNotificationEmailRollupItem", item.clone())
        .await?;

    let admin = api.person(true).await?;
    let token = api.signed_in(admin, true).await?;
    for (table_name, path, data, id, refusal, changed) in [
        (
            "UserNotificationEmailRollupBatch",
            "/api/user-notification-email-rollup-batch",
            batch,
            batch_id,
            EMAIL_ROLLUP_BATCH_REFUSAL,
            json!({ "status": "Sent" }),
        ),
        (
            "UserNotificationEmailRollupItem",
            "/api/user-notification-email-rollup-item",
            item,
            item_id,
            EMAIL_ROLLUP_ITEM_REFUSAL,
            json!({ "subject": "Changed" }),
        ),
    ] {
        let refused = |(status, body): (StatusCode, Value)| {
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{table_name}: {body}"
            );
            assert_eq!(body["error"], json!(refusal), "{table_name}: {body}");
        };
        refused(
            api.ask(
                Method::POST,
                path,
                &token,
                Some(project),
                json!({ "data": data }),
            )
            .await?,
        );
        refused(
            api.ask(
                Method::PUT,
                &format!("{path}/{id}"),
                &token,
                Some(project),
                json!({ "data": changed }),
            )
            .await?,
        );
        refused(
            api.ask(
                Method::DELETE,
                &format!("{path}/{id}"),
                &token,
                Some(project),
                json!({}),
            )
            .await?,
        );
        // Nothing was written: the server's one row is there, as it wrote it.
        assert_eq!(api.count_rows(table_name).await?, 1, "{table_name}");
    }
    let status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "UserNotificationEmailRollupBatch" WHERE "_id" = $1"#,
    )
    .bind(batch_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "Claimed");
    let subject: String = sqlx::query_scalar(
        r#"SELECT "subject" FROM "UserNotificationEmailRollupItem" WHERE "_id" = $1"#,
    )
    .bind(item_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(subject, "An incident was declared");

    // The server itself still changes and removes them.
    api.service
        .update_by(
            table("UserNotificationEmailRollupBatch")?,
            ou_db_pg::UpdateBy::by_id(
                batch_id,
                row(json!({ "status": "Sent" })),
                InteractionProps::root(),
            ),
        )
        .await?;
    api.service
        .delete_by(
            table("UserNotificationEmailRollupItem")?,
            ou_db_pg::DeleteBy::by_id(item_id, InteractionProps::root()),
        )
        .await?;
    assert_eq!(api.count_rows("UserNotificationEmailRollupItem").await?, 0);
    Ok(())
}

/// A project with two services, an exception of each and an entry of activity on each, and a
/// person who may read exceptions of the services they own, owning the first.
struct Exceptions {
    project: Uuid,
    owned: Uuid,
    other: Uuid,
    owned_entry: Uuid,
    other_entry: Uuid,
    reader: String,
}

async fn exceptions_of_two_services(api: &Api) -> TestResult<Exceptions> {
    let project = api.project().await?;
    let reader = api.person(false).await?;
    api.member(project, reader, "ReadTelemetryException", "Owned")
        .await?;
    let mut exceptions = Vec::new();
    for (name, owned) in [("checkout", true), ("billing", false)] {
        let service = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(service)
        .bind(project)
        .bind(name)
        .bind(format!("{name}-{}", service.simple()))
        .execute(&api.pool)
        .await?;
        if owned {
            sqlx::query(
                r#"INSERT INTO "ServiceOwnerUser" ("_id", "version", "projectId", "serviceId", "userId")
                VALUES ($1, 1, $2, $3, $4)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(service)
            .bind(reader)
            .execute(&api.pool)
            .await?;
        }
        let exception = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "primaryEntityType", "message", "fingerprint")
            VALUES ($1, 1, $2, $3, 'Service', $4, $5)"#,
        )
        .bind(exception)
        .bind(project)
        .bind(service)
        .bind(format!("{name} failed"))
        .bind(format!("fingerprint-{name}"))
        .execute(&api.pool)
        .await?;
        let entry = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelemetryExceptionActivity" ("_id", "version", "projectId", "telemetryExceptionId", "activityType")
            VALUES ($1, 1, $2, $3, 'Resolved')"#,
        )
        .bind(entry)
        .bind(project)
        .bind(exception)
        .execute(&api.pool)
        .await?;
        exceptions.push((exception, entry));
    }
    let [(owned, owned_entry), (other, other_entry)] = exceptions[..] else {
        return Err("two exceptions".into());
    };
    Ok(Exceptions {
        project,
        owned,
        other,
        owned_entry,
        other_entry,
        reader: api.signed_in(reader, false).await?,
    })
}

#[tokio::test]
async fn an_exceptions_activity_is_shown_only_to_those_who_can_read_the_exception() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let seen = exceptions_of_two_services(&api).await?;
    let base = "/api/telemetry-exception-activity";
    let list = |query: Value| {
        api.ask(
            Method::POST,
            "/api/telemetry-exception-activity/get-list",
            &seen.reader,
            Some(seen.project),
            json!({ "query": query, "select": { "activityType": true, "telemetryExceptionId": true } }),
        )
    };

    // The exception's own page asks for its activity, as the Dashboard's ExceptionActivity does.
    let (status, body) = list(json!({ "telemetryExceptionId": object_id(seen.owned) })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(listed_ids(&body), vec![seen.owned_entry.to_string()]);
    assert_eq!(body["count"], json!(1), "{body}");

    // An exception of a service they do not own: they cannot read it, nor its activity.
    let (status, body) = list(json!({ "telemetryExceptionId": object_id(seen.other) })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(listed_ids(&body), Vec::<String>::new(), "{body}");
    assert_eq!(body["count"], json!(0), "{body}");
    let (status, body) = api
        .ask(
            Method::POST,
            &format!("/api/telemetry-exception/{}/get-item", seen.other),
            &seen.reader,
            Some(seen.project),
            json!({ "select": { "message": true } }),
        )
        .await?;
    assert!(
        status == StatusCode::NOT_FOUND || body.is_null() || body == json!({}),
        "they read no exception of a service they do not own: {status} {body}"
    );

    // Both at once: only the one they can read.
    let (status, body) = list(json!({
        "telemetryExceptionId": {
            "_type": "Includes",
            "value": [seen.owned.to_string(), seen.other.to_string()],
        },
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(listed_ids(&body), vec![seen.owned_entry.to_string()]);

    // One entry by its id is read as the exception it is on.
    let (status, body) = list(json!({ "_id": seen.other_entry.to_string() })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(listed_ids(&body), Vec::<String>::new(), "{body}");
    let (status, body) = list(json!({ "_id": seen.owned_entry.to_string() })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(listed_ids(&body), vec![seen.owned_entry.to_string()]);
    let (status, body) = api
        .ask(
            Method::POST,
            &format!("{base}/{}/get-item", seen.other_entry),
            &seen.reader,
            Some(seen.project),
            json!({ "select": { "activityType": true } }),
        )
        .await?;
    assert!(
        status == StatusCode::NOT_FOUND || body.is_null() || body == json!({}),
        "{status} {body}"
    );

    // A count counts what the list lists.
    let (status, body) = api
        .ask(
            Method::POST,
            &format!("{base}/count"),
            &seen.reader,
            Some(seen.project),
            json!({ "query": { "telemetryExceptionId": object_id(seen.other) } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["count"], json!(0), "{body}");

    // A master admin reads as asked.
    let admin = api.person(true).await?;
    let token = api.signed_in(admin, true).await?;
    let (status, body) = api
        .ask(
            Method::POST,
            &format!("{base}/get-list"),
            &token,
            Some(seen.project),
            json!({ "query": {}, "select": { "activityType": true } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut all = listed_ids(&body);
    all.sort();
    let mut both = vec![seen.owned_entry.to_string(), seen.other_entry.to_string()];
    both.sort();
    assert_eq!(all, both);
    Ok(())
}

/// Two exceptions of a service were merged, and one was moved to another service since. What it
/// says is read where it is now: the timeline of the first names it to those who can read it, and
/// tells the others of the merge alone.
#[tokio::test]
async fn a_merged_exception_moved_to_another_service_is_not_read_through_the_first() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let seen = exceptions_of_two_services(&api).await?;
    let owner = api.person(false).await?;
    api.member(seen.project, owner, "ProjectOwner", "All")
        .await?;
    let owner = api.signed_in(owner, false).await?;
    for statement in [
        r#"UPDATE "TelemetryException" SET "exceptionType" = 'CardDeclined', "environment" = 'production',
            "lastSeenInRelease" = 'v2' WHERE "_id" = $1"#,
        r#"UPDATE "TelemetryException" SET "mergedIntoTelemetryExceptionId" = $1 WHERE "_id" <> $1"#,
        r#"UPDATE "TelemetryExceptionActivity" SET "activityType" = 'Merged', "relatedTelemetryExceptionId" = $1
            WHERE "telemetryExceptionId" <> $1"#,
    ] {
        sqlx::query(statement)
            .bind(seen.other)
            .execute(&api.pool)
            .await?;
    }

    // As the timeline reads it (EXCEPTION_ACTIVITY_SELECT), and the exception's own link.
    let words = json!({
        "_id": true, "exceptionType": true, "message": true, "environment": true, "lastSeenInRelease": true,
    });
    let unnamed = json!({ "_id": seen.other.to_string() });
    let named = json!({
        "_id": seen.other.to_string(), "exceptionType": "CardDeclined", "message": "billing failed",
        "environment": "production", "lastSeenInRelease": "v2",
    });
    let on_first = json!({ "telemetryExceptionId": object_id(seen.owned) });
    for (path, query, relation) in [
        (
            "telemetry-exception-activity",
            &on_first,
            "relatedTelemetryException",
        ),
        (
            "telemetry-exception",
            &json!({ "_id": seen.owned.to_string() }),
            "mergedIntoTelemetryException",
        ),
    ] {
        for (token, shown) in [(&seen.reader, &unnamed), (&owner, &named)] {
            let (status, body) = api
                .ask(
                    Method::POST,
                    &format!("/api/{path}/get-list"),
                    token,
                    Some(seen.project),
                    json!({ "query": query, "select": { relation: words } }),
                )
                .await?;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(&body["data"][0][relation], shown, "{path}: {body}");
        }
    }

    // Nor do they find out what it says by looking for it.
    for (token, found) in [(&seen.reader, 0), (&owner, 1)] {
        let (status, body) = api
            .ask(
                Method::POST,
                "/api/telemetry-exception-activity/count",
                token,
                Some(seen.project),
                json!({ "query": {
                    "telemetryExceptionId": object_id(seen.owned),
                    "relatedTelemetryException": { "message": "billing failed" },
                } }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["count"], json!(found), "{body}");
    }

    // The exception of their own service is named as before.
    let (status, body) = api
        .ask(
            Method::POST,
            "/api/telemetry-exception-activity/get-list",
            &seen.reader,
            Some(seen.project),
            json!({ "query": on_first, "select": { "telemetryException": words } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["data"][0]["telemetryException"]["message"],
        json!("checkout failed"),
        "{body}"
    );
    Ok(())
}

/// The lists of the Exceptions page that look exceptions up by the occurrences that match a
/// filter: the occurrences of a merged exception keep the fingerprint they were recorded with,
/// and count on the exception it was merged into.
#[tokio::test]
async fn a_merged_exceptions_fingerprint_finds_the_exception_it_was_merged_into() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let seen = exceptions_of_two_services(&api).await?;
    let owner = api.person(false).await?;
    api.member(seen.project, owner, "ProjectOwner", "All")
        .await?;
    let owner = api.signed_in(owner, false).await?;

    // Three of the service the reader owns: one was merged into its exception, one only keeps
    // that exception's former fingerprint, and one was merged into the other service's.
    let mut merged = Vec::new();
    for (fingerprint, into, former_of) in [
        ("fingerprint-merged", seen.owned, None),
        ("fingerprint-former", seen.owned, Some(seen.owned)),
        ("fingerprint-moved", seen.other, None),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "primaryEntityType",
                "message", "fingerprint", "mergedIntoTelemetryExceptionId", "formerFingerprintOfTelemetryExceptionId")
            SELECT $1, 1, "projectId", "primaryEntityId", 'Service', 'checkout failed before', $3, $4, $5
            FROM "TelemetryException" WHERE "_id" = $2"#,
        )
        .bind(id)
        .bind(seen.owned)
        .bind(fingerprint)
        .bind(into)
        .bind(former_of)
        .execute(&api.pool)
        .await?;
        merged.push(id);
    }

    let includes = |fingerprints: &[&str]| json!({ "_type": "Includes", "value": fingerprints });
    for (who, token, query, expected) in [
        (
            "the reader, by a merged one's",
            &seen.reader,
            json!({ "fingerprint": includes(&["fingerprint-merged"]) }),
            vec![seen.owned],
        ),
        (
            "the reader, by a former one",
            &seen.reader,
            json!({ "fingerprint": includes(&["fingerprint-former"]) }),
            vec![seen.owned],
        ),
        (
            "the reader, by one text",
            &seen.reader,
            json!({ "fingerprint": "fingerprint-merged" }),
            vec![seen.owned],
        ),
        (
            "the reader, by all of them: each exception once",
            &seen.reader,
            json!({ "fingerprint": includes(&[
                "fingerprint-former", "fingerprint-merged", "fingerprint-moved", "fingerprint-checkout",
            ]) }),
            vec![seen.owned],
        ),
        (
            "the reader, who may not read what it was merged into",
            &seen.reader,
            json!({ "fingerprint": includes(&["fingerprint-moved"]) }),
            vec![],
        ),
        (
            "the owner of the project",
            &owner,
            json!({ "fingerprint": includes(&["fingerprint-moved"]) }),
            vec![seen.other],
        ),
        (
            "the other filters of the list hold",
            &owner,
            json!({
                "fingerprint": includes(&["fingerprint-merged", "fingerprint-moved"]),
                "message": "billing failed",
            }),
            vec![seen.other],
        ),
        (
            "what was merged into one, as its page asks",
            &owner,
            json!({
                "fingerprint": includes(&["fingerprint-moved"]),
                "mergedIntoTelemetryExceptionId": object_id(seen.other),
            }),
            vec![merged[2]],
        ),
        (
            "one by its id",
            &owner,
            json!({ "_id": merged[0].to_string(), "fingerprint": "fingerprint-merged" }),
            vec![merged[0]],
        ),
        (
            "one nobody has",
            &owner,
            json!({ "fingerprint": includes(&["fingerprint-of-nothing"]) }),
            vec![],
        ),
    ] {
        let expected: Vec<String> = expected.iter().map(Uuid::to_string).collect();
        let (api, project) = (&api, Some(seen.project));
        let ask = |path: &str, body: Value| {
            let uri = format!("/api/telemetry-exception/{path}");
            async move { api.ask(Method::POST, &uri, token, project, body).await }
        };

        let (status, body) = ask(
            "get-list",
            json!({ "query": query, "select": { "fingerprint": true } }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{who}: {body}");
        assert_eq!(listed_ids(&body), expected, "{who}: {body}");
        assert_eq!(body["count"], json!(expected.len()), "{who}: {body}");

        let (status, body) = ask("count", json!({ "query": query })).await?;
        assert_eq!(status, StatusCode::OK, "{who}: {body}");
        assert_eq!(body["count"], json!(expected.len()), "{who}: {body}");

        let (status, body) = ask(
            "count-by-group",
            json!({ "query": query, "groupBy": ["isResolved"] }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{who}: {body}");
        let groups = body["groups"].as_array().ok_or("no groups")?;
        let counted: u64 = groups
            .iter()
            .filter_map(|group| group["count"].as_u64())
            .sum();
        assert_eq!(counted, u64::try_from(expected.len())?, "{who}: {body}");
    }
    Ok(())
}

#[tokio::test]
async fn a_read_of_activity_names_its_exceptions_and_at_most_a_hundred() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let seen = exceptions_of_two_services(&api).await?;
    for (path, query) in [
        ("get-list", json!({})),
        ("get-list", json!({ "activityType": "Resolved" })),
        ("get-list", json!({ "telemetryExceptionId": "not-an-id" })),
        ("count", json!({})),
    ] {
        let (status, body) = api
            .ask(
                Method::POST,
                &format!("/api/telemetry-exception-activity/{path}"),
                &seen.reader,
                Some(seen.project),
                json!({ "query": query, "select": { "activityType": true } }),
            )
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
        assert_eq!(body["error"], json!(NAME_THE_EXCEPTION_MESSAGE), "{body}");
    }
    let hundred_and_one: Vec<String> = std::iter::once(seen.owned.to_string())
        .chain((0..100).map(|_| Uuid::new_v4().to_string()))
        .collect();
    let (status, body) = api
        .ask(
            Method::POST,
            "/api/telemetry-exception-activity/get-list",
            &seen.reader,
            Some(seen.project),
            json!({
                "query": { "telemetryExceptionId": { "_type": "Includes", "value": hundred_and_one } },
                "select": { "activityType": true },
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"],
        json!("Read the activity of at most 100 exceptions at once."),
        "{body}"
    );
    // A hundred is allowed.
    let hundred = &hundred_and_one[..100];
    let (status, body) = api
        .ask(
            Method::POST,
            "/api/telemetry-exception-activity/get-list",
            &seen.reader,
            Some(seen.project),
            json!({
                "query": { "telemetryExceptionId": { "_type": "Includes", "value": hundred } },
                "select": { "activityType": true },
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(listed_ids(&body), vec![seen.owned_entry.to_string()]);
    Ok(())
}

/// A project with a status page, its people, and two templates: one an admin wrote placing an
/// incident's labels and a custom field, and a plain one.
struct Templates {
    project: Uuid,
    status_page: Uuid,
    /// Placing `{{incidentLabels}}` and `{{incident.customFields.region}}`.
    placing: Uuid,
    /// Placing nothing of the incident records.
    plain: Uuid,
    /// A Status Page Admin, who may write templates but not read incidents.
    status_page_admin: String,
    /// A member reading incidents only where they own them.
    owned_reader: String,
    /// A Project Admin.
    admin: String,
}

async fn templates(api: &Api) -> TestResult<Templates> {
    let project = api.project().await?;
    let status_page = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Status', $3)"#,
    )
    .bind(status_page)
    .bind(project)
    .bind(format!("status-{}", status_page.simple()))
    .execute(&api.pool)
    .await?;
    let (status_page_admin, owned_reader, admin) = (
        api.person(false).await?,
        api.person(false).await?,
        api.person(false).await?,
    );
    api.member(project, status_page_admin, "StatusPageAdmin", "All")
        .await?;
    api.member(project, owned_reader, "StatusPageAdmin", "All")
        .await?;
    api.member(project, owned_reader, "ReadProjectIncident", "Owned")
        .await?;
    api.member(project, admin, "ProjectAdmin", "All").await?;
    let template = |name: &str, body: &str| {
        json!({
            "projectId": project.to_string(),
            "templateName": name,
            "templateBody": body,
            "emailSubject": "Update from Acme",
            "eventType": "Subscriber Incident Created",
            "notificationMethod": "Email",
        })
    };
    let placing = api
        .written_by_oneuptime(
            "StatusPageSubscriberNotificationTemplate",
            template(
                "Branded",
                "Labels: {{ incidentLabels }}. Region: {{incident.customFields.region}}.",
            ),
        )
        .await?;
    let plain = api
        .written_by_oneuptime(
            "StatusPageSubscriberNotificationTemplate",
            template("Plain", "{{incidentTitle}} was declared."),
        )
        .await?;
    Ok(Templates {
        project,
        status_page,
        placing,
        plain,
        status_page_admin: api.signed_in(status_page_admin, false).await?,
        owned_reader: api.signed_in(owned_reader, false).await?,
        admin: api.signed_in(admin, false).await?,
    })
}

const TEMPLATES: &str = "/api/status-page-subscriber-notification-template";
const TEMPLATE_LINKS: &str = "/api/status-page-subscriber-notification-template-status-page";

/// A refusal to place incident records: a 422 naming the placeholders and what to read.
fn refused_to_place(answer: &(StatusCode, Value), placeholders: &str, needs: &str) {
    let (status, body) = answer;
    assert_eq!(*status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let message = body["error"].as_str().unwrap_or_default();
    let expected = format!(
        "Placing {placeholders} in a subscriber notification template needs permission to {needs} for every incident in the project: these values come from your team's incident records, which the status page does not show. You need one of these permissions, not limited to some labels or to incidents you own: "
    );
    assert!(message.starts_with(&expected), "{message}");
    assert!(message.contains("Project Owner"), "{message}");
}

#[tokio::test]
async fn a_template_places_incident_records_only_for_who_may_read_them_for_every_incident(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let t = templates(&api).await?;
    let new = |body: &str| {
        json!({ "data": {
            "projectId": t.project.to_string(),
            "templateName": "Mine",
            "templateBody": body,
            "eventType": "Subscriber Incident Created",
            "notificationMethod": "Webhook",
        } })
    };
    let create = |token: String, body: Value| {
        let api = &api;
        async move {
            api.ask(Method::POST, TEMPLATES, &token, Some(t.project), body)
                .await
        }
    };

    // A Status Page Admin writes a template of the status page's own values...
    let answer = create(
        t.status_page_admin.clone(),
        new("{{incidentTitle}} at {{statusPageName}}"),
    )
    .await?;
    assert_eq!(answer.0, StatusCode::OK, "{}", answer.1);
    // ...but places no custom field, written either way, nor the incident's labels.
    refused_to_place(
        &create(
            t.status_page_admin.clone(),
            new("Region: {{ customFields.region }}"),
        )
        .await?,
        "{{customFields.region}}",
        "read incidents",
    );
    refused_to_place(
        &create(t.status_page_admin.clone(), new("{{incidentLabels}}")).await?,
        "{{incidentLabels}}",
        "read incidents",
    );
    // Reading incidents only where they own them is not reading them for every incident.
    refused_to_place(
        &create(t.owned_reader.clone(), new("{{incidentLabels}}")).await?,
        "{{incidentLabels}}",
        "read incidents",
    );
    // A Project Admin reads them all.
    let answer = create(
        t.admin.clone(),
        new("{{incidentLabels}} {{incident.customFields.region}}"),
    )
    .await?;
    assert_eq!(answer.0, StatusCode::OK, "{}", answer.1);
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPageSubscriberNotificationTemplate" WHERE "projectId" = $1"#,
    )
    .bind(t.project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        count, 4,
        "the two written, the Status Page Admin's and the admin's"
    );

    // An update is checked for what it adds.
    let update = |token: String, id: Uuid, data: Value| {
        let api = &api;
        async move {
            api.ask(
                Method::PUT,
                &format!("{TEMPLATES}/{id}"),
                &token,
                Some(t.project),
                json!({ "data": data }),
            )
            .await
        }
    };
    // A typo fixed in the admin's template, the same field written the other way, and the form's
    // channel and event type sent back as they were, go through.
    let answer = update(
        t.status_page_admin.clone(),
        t.placing,
        json!({
            "templateName": "Branded (fixed)",
            "templateBody": "Labels: {{incidentLabels}}. Region: {{customFields.region}}!",
            "eventType": "Subscriber Incident Created",
            "notificationMethod": "Email",
        }),
    )
    .await?;
    assert_eq!(answer.0, StatusCode::OK, "{}", answer.1);
    // A placeholder it did not hold is refused.
    refused_to_place(
        &update(
            t.status_page_admin.clone(),
            t.plain,
            json!({ "templateBody": "{{incidentTitle}}: {{incidentLabels}}" }),
        )
        .await?,
        "{{incidentLabels}}",
        "read incidents",
    );
    // Sending the admin's template somewhere else places everything it holds.
    refused_to_place(
        &update(
            t.status_page_admin.clone(),
            t.placing,
            json!({ "notificationMethod": "Webhook" }),
        )
        .await?,
        "{{customFields.region}}, {{incidentLabels}}",
        "read incidents",
    );
    let (body, method): (String, String) = sqlx::query_as(
        r#"SELECT "templateBody", "notificationMethod" FROM "StatusPageSubscriberNotificationTemplate" WHERE "_id" = $1"#,
    )
    .bind(t.placing)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (body.as_str(), method.as_str()),
        (
            "Labels: {{incidentLabels}}. Region: {{customFields.region}}!",
            "Email"
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_template_holding_incident_records_is_linked_or_moved_only_by_who_may_place_them(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let t = templates(&api).await?;
    let link = |template: Uuid| {
        json!({ "data": {
            "projectId": t.project.to_string(),
            "statusPageId": t.status_page.to_string(),
            "statusPageSubscriberNotificationTemplateId": template.to_string(),
        } })
    };
    refused_to_place(
        &api.ask(
            Method::POST,
            TEMPLATE_LINKS,
            &t.status_page_admin,
            Some(t.project),
            link(t.placing),
        )
        .await?,
        "{{incident.customFields.region}}, {{incidentLabels}}",
        "read incidents",
    );
    let (status, body) = api
        .ask(
            Method::POST,
            TEMPLATE_LINKS,
            &t.status_page_admin,
            Some(t.project),
            link(t.plain),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let plain_link = Uuid::parse_str(body["_id"].as_str().ok_or("a link id")?)?;
    // Moving the link to the template holding them is checked as linking it.
    refused_to_place(
        &api.ask(
            Method::PUT,
            &format!("{TEMPLATE_LINKS}/{plain_link}"),
            &t.status_page_admin,
            Some(t.project),
            json!({ "data": { "statusPageSubscriberNotificationTemplateId": t.placing.to_string() } }),
        )
        .await?,
        "{{incident.customFields.region}}, {{incidentLabels}}",
        "read incidents",
    );
    // A Project Admin links it.
    let (status, body) = api
        .ask(
            Method::POST,
            TEMPLATE_LINKS,
            &t.admin,
            Some(t.project),
            link(t.placing),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let placing_link = Uuid::parse_str(body["_id"].as_str().ok_or("a link id")?)?;
    let other_page = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Other', $3)"#,
    )
    .bind(other_page)
    .bind(t.project)
    .bind(format!("other-{}", other_page.simple()))
    .execute(&pool)
    .await?;
    // (A link's page is never changed by a person: the column takes no update.)
    let (status, body) = api
        .ask(
            Method::PUT,
            &format!("{TEMPLATE_LINKS}/{placing_link}"),
            &t.status_page_admin,
            Some(t.project),
            json!({ "data": { "statusPageId": other_page.to_string() } }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let linked: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "statusPageSubscriberNotificationTemplateId" FROM "StatusPageSubscriberNotificationTemplateStatusPage"
           WHERE "statusPageId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#,
    )
    .bind(t.status_page)
    .fetch_all(&pool)
    .await?;
    assert_eq!(linked, vec![t.plain, t.placing]);
    Ok(())
}

/// An SLO of `project` named `name`: its id.
async fn slo(api: &Api, project: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug", "targetPercentage")
           VALUES ($1, 1, $2, $3, $4, 99.9)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("slo-{}", id.simple()))
    .execute(&api.pool)
    .await?;
    Ok(id)
}

/// A team of `project` named `name`: its id.
async fn team(api: &Api, project: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("team-{}", id.simple()))
    .execute(&api.pool)
    .await?;
    Ok(id)
}

/// The SLO's feed, oldest first: each item's event type, what it says, and who did it.
async fn slo_feed(api: &Api, slo: Uuid) -> TestResult<Vec<(String, String, Option<Uuid>)>> {
    Ok(sqlx::query_as(
        r#"SELECT "serviceLevelObjectiveFeedEventType", "feedInfoInMarkdown", "userId"
           FROM "ServiceLevelObjectiveFeed" WHERE "serviceLevelObjectiveId" = $1 ORDER BY "createdAt""#,
    )
    .bind(slo)
    .fetch_all(&api.pool)
    .await?)
}

#[tokio::test]
async fn an_slo_owner_is_of_the_slos_project_and_its_adding_and_removing_is_in_the_feed(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let (project, elsewhere) = (api.project().await?, api.project().await?);
    let checkout = slo(&api, project, "Checkout availability").await?;
    let foreign_slo = slo(&api, elsewhere, "Their SLO").await?;
    let platform = team(&api, project, "Platform").await?;
    let foreign_team = team(&api, elsewhere, "Their team").await?;
    let (writer, owner, stranger) = (
        api.person(false).await?,
        api.person(false).await?,
        api.person(false).await?,
    );
    api.member(project, writer, "ProjectMember", "All").await?;
    api.member(project, owner, "ProjectMember", "All").await?;
    api.member(elsewhere, stranger, "ProjectMember", "All")
        .await?;
    let token = api.signed_in(writer, false).await?;
    let create = |path: &'static str, data: Value| {
        let (api, token) = (&api, token.clone());
        async move {
            api.ask(
                Method::POST,
                path,
                &token,
                Some(project),
                json!({ "data": data }),
            )
            .await
        }
    };
    let users = "/api/service-level-objective-owner-user";
    let teams = "/api/service-level-objective-owner-team";
    let refused = |(status, body): (StatusCode, Value), message: String| {
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], json!(message), "{body}");
    };

    // Another project's SLO: a person is told as of any record they may not read, before the
    // owners' own check, which holds what OneUptime itself writes.
    let on_foreign_slo = json!({ "projectId": project.to_string(), "serviceLevelObjectiveId": foreign_slo.to_string(), "userId": owner.to_string() });
    refused(
        create(users, on_foreign_slo.clone()).await?,
        format!("This service level objective user owner references records that are not in this project: Service Level Objective \"{foreign_slo}\". Please pick values from this project and try again."),
    );
    let by_oneuptime = api
        .service
        .create(
            table("ServiceLevelObjectiveOwnerUser")?,
            row(on_foreign_slo),
            &InteractionProps::root(),
            vec![],
        )
        .await;
    assert_eq!(
        by_oneuptime.map(|created| created.record),
        Err(DbError::BadData(format!("This SLO owner user references Service Level Objectives that do not exist in this project: \"{foreign_slo}\". Please pick SLOs from this project and try again.")))
    );
    // Someone who is not a member, another project's team.
    refused(
        create(
            users,
            json!({ "projectId": project.to_string(), "serviceLevelObjectiveId": checkout.to_string(), "userId": stranger.to_string() }),
        )
        .await?,
        format!("This SLO owner user names a user who is not a member of this project: \"{stranger}\". Please pick a user from this project and try again."),
    );
    refused(
        create(
            teams,
            json!({ "projectId": project.to_string(), "serviceLevelObjectiveId": checkout.to_string(), "teamId": foreign_team.to_string() }),
        )
        .await?,
        format!("This SLO owner team references a team that does not exist in this project: \"{foreign_team}\". Please pick a team from this project and try again."),
    );
    let none: i64 = sqlx::query_scalar(
        r#"SELECT (SELECT COUNT(*) FROM "ServiceLevelObjectiveOwnerUser") + (SELECT COUNT(*) FROM "ServiceLevelObjectiveOwnerTeam")"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(none, 0);
    assert_eq!(slo_feed(&api, checkout).await?, Vec::new());

    // The project's own: written, and said in the SLO's feed.
    let (status, body) = create(
        users,
        json!({ "projectId": project.to_string(), "serviceLevelObjectiveId": checkout.to_string(), "userId": owner.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let owner_row = body["_id"].as_str().ok_or("an owner row")?.to_string();
    let (status, body) = create(
        teams,
        json!({ "projectId": project.to_string(), "serviceLevelObjectiveId": checkout.to_string(), "teamId": platform.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let team_row = body["_id"].as_str().ok_or("a team row")?.to_string();
    for (path, id) in [(users, &owner_row), (teams, &team_row)] {
        let (status, body) = api
            .ask(
                Method::DELETE,
                &format!("{path}/{id}"),
                &token,
                Some(project),
                json!({}),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    let slo_link = format!(
        "[SLO Checkout availability](http://localhost/dashboard/{project}/slos/{checkout})"
    );
    let person = format!("[Someone](http://localhost/dashboard/{project}/users/{owner})");
    assert_eq!(
        slo_feed(&api, checkout).await?,
        vec![
            (
                "OwnerUserAdded".to_string(),
                format!("👨🏻‍💻 Added **{person}** as an owner of {slo_link}."),
                Some(writer),
            ),
            (
                "OwnerTeamAdded".to_string(),
                format!("👨🏻‍👩🏻‍👦🏻 Added team **Platform** as an owner of {slo_link}."),
                Some(writer),
            ),
            (
                "OwnerUserRemoved".to_string(),
                format!("👨🏻‍💻 Removed **{person}** as an owner of {slo_link}."),
                Some(writer),
            ),
            (
                "OwnerTeamRemoved".to_string(),
                format!("👨🏻‍👩🏻‍👦🏻 Removed team **Platform** as an owner of {slo_link}."),
                Some(writer),
            ),
        ]
    );
    let colors: Vec<String> = sqlx::query_scalar(
        r#"SELECT "displayColor" FROM "ServiceLevelObjectiveFeed" WHERE "serviceLevelObjectiveId" = $1 ORDER BY "createdAt""#,
    )
    .bind(checkout)
    .fetch_all(&pool)
    .await?;
    assert_eq!(colors, vec!["#6b7280", "#6b7280", "#ef4444", "#ef4444"]);
    Ok(())
}

/// A project with an Okta connection and a CrowdStrike connection, its case statuses, a Security
/// Admin and someone who may write playbooks but is no Security Admin.
struct Playbooks {
    project: Uuid,
    okta: Uuid,
    other_okta: Uuid,
    crowdstrike: Uuid,
    new_status: Uuid,
    investigating: Uuid,
    closed: Uuid,
    security_admin: (Uuid, String),
    editor: String,
}

async fn playbooks(api: &Api) -> TestResult<Playbooks> {
    let project = api.project().await?;
    let mut connections = Vec::new();
    for (name, provider) in [
        ("Okta", "okta"),
        ("Okta (staging)", "okta"),
        ("CrowdStrike", "crowdstrike-falcon"),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityEventConnection" ("_id", "version", "projectId", "name", "provider", "secrets")
               VALUES ($1, 1, $2, $3, $4, '')"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(provider)
        .execute(&api.pool)
        .await?;
        connections.push(id);
    }
    let mut statuses = Vec::new();
    for (name, order, flag) in [
        ("New", 1, "isNewStatus"),
        ("Investigating", 2, "isAcknowledgedStatus"),
        ("Contained", 3, "isContainedStatus"),
        ("Closed", 4, "isClosedStatus"),
    ] {
        let id = Uuid::new_v4();
        let statement = format!(
            r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order", "{flag}")
               VALUES ($1, 1, $2, $3, $4, '#000000', $5, true)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(format!("{}-{}", name.to_lowercase(), id.simple()))
            .bind(order)
            .execute(&api.pool)
            .await?;
        statuses.push(id);
    }
    let (security_admin, editor) = (api.person(false).await?, api.person(false).await?);
    api.member(project, security_admin, "SecurityAdmin", "All")
        .await?;
    for permission in [
        "CreateSecurityPlaybook",
        "EditSecurityPlaybook",
        "ReadSecurityPlaybook",
    ] {
        api.member(project, editor, permission, "All").await?;
    }
    let [okta, other_okta, crowdstrike] = connections[..] else {
        return Err("three connections".into());
    };
    let [new_status, investigating, _contained, closed] = statuses[..] else {
        return Err("four statuses".into());
    };
    Ok(Playbooks {
        project,
        okta,
        other_okta,
        crowdstrike,
        new_status,
        investigating,
        closed,
        security_admin: (security_admin, api.signed_in(security_admin, false).await?),
        editor: api.signed_in(editor, false).await?,
    })
}

const PLAYBOOKS: &str = "/api/security-playbook";

/// A playbook of `steps`, as the Dashboard's form sends one.
fn playbook(p: &Playbooks, steps: Value) -> Value {
    json!({ "data": {
        "projectId": p.project.to_string(),
        "name": "Contain a compromised account",
        "trigger": "Case Opened",
        "steps": steps,
    } })
}

fn suspend(connection: Uuid, requires_approval: bool) -> Value {
    json!({
        "id": "step-1",
        "action": "Suspend Okta User",
        "requiresApproval": requires_approval,
        "config": { "connectionId": connection.to_string() },
    })
}

/// The stored steps of the playbook `id`.
async fn stored_steps(api: &Api, id: &str) -> TestResult<Value> {
    let steps: Value =
        sqlx::query_scalar(r#"SELECT "steps" FROM "SecurityPlaybook" WHERE "_id" = $1::uuid"#)
            .bind(id)
            .fetch_one(&api.pool)
            .await?;
    Ok(steps)
}

#[tokio::test]
async fn a_containment_step_runs_without_approval_only_when_a_security_admin_says_so() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let p = playbooks(&api).await?;
    let refusal = "Step 1 (Suspend the user in Okta): a containment step waits for approval. Only a Security Admin can let it run without one.";

    // Someone who is no Security Admin may not turn approval off, nor send a stamp of their own.
    let (status, body) = api
        .ask(
            Method::POST,
            PLAYBOOKS,
            &p.editor,
            Some(p.project),
            playbook(&p, json!([suspend(p.okta, false)])),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], json!(refusal), "{body}");
    let mut stamped = suspend(p.okta, false);
    stamped["approvalTurnedOff"] =
        json!({ "byUserId": p.security_admin.0.to_string(), "at": "2026-01-01T00:00:00.000Z" });
    let (status, body) = api
        .ask(
            Method::POST,
            PLAYBOOKS,
            &p.editor,
            Some(p.project),
            playbook(&p, json!([stamped])),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], json!(refusal), "{body}");
    // With approval, they may.
    let (status, body) = api
        .ask(
            Method::POST,
            PLAYBOOKS,
            &p.editor,
            Some(p.project),
            playbook(&p, json!([suspend(p.okta, true)])),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A Security Admin turns it off: the step is stamped with who did, and when.
    let (status, body) = api
        .ask(
            Method::POST,
            PLAYBOOKS,
            &p.security_admin.1,
            Some(p.project),
            playbook(&p, json!([suspend(p.okta, false)])),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["_id"].as_str().ok_or("a playbook id")?.to_string();
    let steps = stored_steps(&api, &id).await?;
    assert_eq!(steps[0]["requiresApproval"], json!(false), "{steps}");
    assert_eq!(
        steps[0]["approvalTurnedOff"]["byUserId"],
        json!(p.security_admin.0.to_string()),
        "{steps}"
    );
    let at = steps[0]["approvalTurnedOff"]["at"].as_str().ok_or("when")?;
    assert!(chrono::DateTime::parse_from_rfc3339(at).is_ok(), "{at}");

    // Anyone may save the playbook with that step as it was; its stamp stays the admin's.
    let update = |steps: Value| {
        let (api, editor, id) = (&api, p.editor.clone(), id.clone());
        async move {
            api.ask(
                Method::PUT,
                &format!("{PLAYBOOKS}/{id}"),
                &editor,
                Some(p.project),
                json!({ "data": { "steps": steps } }),
            )
            .await
        }
    };
    let mut as_it_was = suspend(p.okta, false);
    as_it_was["approvalTurnedOff"] = json!({ "at": "2020-01-01T00:00:00.000Z" });
    let (status, body) = update(json!([as_it_was])).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let kept = stored_steps(&api, &id).await?;
    assert_eq!(
        kept[0]["approvalTurnedOff"], steps[0]["approvalTurnedOff"],
        "{kept}"
    );
    // But not with it pointed elsewhere.
    let (status, body) = update(json!([suspend(p.other_okta, false)])).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], json!(refusal), "{body}");
    assert_eq!(stored_steps(&api, &id).await?, kept);
    Ok(())
}

#[tokio::test]
async fn a_playbooks_steps_name_connections_and_statuses_that_fit_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let p = playbooks(&api).await?;
    let create = |steps: Value| {
        let (api, token) = (&api, p.security_admin.1.clone());
        let body = playbook(&p, steps);
        async move {
            api.ask(Method::POST, PLAYBOOKS, &token, Some(p.project), body)
                .await
        }
    };
    let refused = |(status, body): (StatusCode, Value), message: &str| {
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], json!(message), "{body}");
    };

    // A step acting through CrowdStrike names a CrowdStrike connection.
    refused(
        create(json!([{
            "id": "contain",
            "action": "Contain CrowdStrike Host",
            "config": { "connectionId": p.okta.to_string() },
        }]))
        .await?,
        "Step 1 (Contain the host in CrowdStrike): the connection \"Okta\" is not a connection to the product this step acts through. Choose another.",
    );
    let (status, body) = create(json!([{
        "id": "contain",
        "action": "Contain CrowdStrike Host",
        "config": { "connectionId": p.crowdstrike.to_string() },
    }]))
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Set status moves a case on, a closing status comes with a verdict, and another keeps none.
    let set_status = |status: Uuid, verdict: Option<&str>| {
        let mut config = json!({ "statusId": status.to_string() });
        if let Some(verdict) = verdict {
            config["verdict"] = json!(verdict);
        }
        json!([{ "id": "status", "action": "Set Case Status", "config": config }])
    };
    refused(
        create(set_status(p.new_status, None)).await?,
        "Step 1 (Set the status): every case starts in this status - choose one a case moves on to.",
    );
    refused(
        create(set_status(p.closed, None)).await?,
        "Step 1 (Set the status): a case is closed with a verdict - choose one.",
    );
    let (status, body) = create(set_status(p.closed, Some("True Positive"))).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = create(set_status(p.investigating, Some("True Positive"))).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["_id"].as_str().ok_or("a playbook id")?;
    let steps = stored_steps(&api, id).await?;
    assert_eq!(
        steps[0]["config"],
        json!({ "statusId": p.investigating.to_string() }),
        "{steps}"
    );
    Ok(())
}
