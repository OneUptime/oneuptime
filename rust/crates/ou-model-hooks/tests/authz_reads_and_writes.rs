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

use axum::body::Body;
use axum::Router;
use chrono::Utc;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings};
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::email_rollup::{EMAIL_ROLLUP_BATCH_REFUSAL, EMAIL_ROLLUP_ITEM_REFUSAL};
use ou_model_hooks::telemetry_exception_activity::NAME_THE_EXCEPTION_MESSAGE;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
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
        hooks: HashMap::new(),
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
