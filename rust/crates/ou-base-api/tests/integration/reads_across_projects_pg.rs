//! A person's requests that name no project: reads of what is theirs in each of their projects, and
//! across them with the `is-multi-tenant-query` header, and changes, which are made in one project
//! (#17057; `OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use axum::body::Body;
use axum::Router;
use chrono::Utc;
use http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings, SubscriptionPlan};
use ou_db_pg::metadata::current_user_column;
use ou_db_pg::testing::{any_record, store_record};
use ou_db_pg::{PgServiceConfig, RbacEngine, SqlxPgExecutor};
use ou_schema_ir::{pg_tables, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ADA: Uuid = Uuid::from_u128(0xada0_0000_0000_4000_8000_0000_0000_0001);
const GRACE: Uuid = Uuid::from_u128(0x92ac_0000_0000_4000_8000_0000_0000_0002);
/// Ada's projects, one on the Growth plan and one on the Free plan. Grace is in the first too.
const GROWTH: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
const FREE: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);
/// A project Ada is not in any more.
const LEFT: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3333);

const SECRET: &str = concat!("across-", "projects-", "signing-", "value");
const PLANS: [(&str, &str); 2] = [
    (
        "SUBSCRIPTION_PLAN_FREE",
        "Free,plan_free,plan_free_yearly,0,0,1,0",
    ),
    (
        "SUBSCRIPTION_PLAN_GROWTH",
        "Growth,plan_growth,plan_growth_yearly,22,220,2,0",
    ),
];

/// A server that bills its projects, asked by Ada.
struct Server {
    pool: PgPool,
    app: Router,
    token: String,
}

impl Server {
    async fn new(pool: PgPool) -> TestResult<Self> {
        let store = |table: &'static str, row: Value| {
            let pool = pool.clone();
            async move { store_record(&pool, table, row.as_object().unwrap_or(&Map::new())).await }
        };
        for (project, plan) in [
            (GROWTH, "plan_growth"),
            (FREE, "plan_free"),
            (LEFT, "plan_growth"),
        ] {
            let named = json!({
                "_id": project, "version": 1, "name": project, "slug": project,
                "paymentProviderPlanId": plan, "paymentProviderSubscriptionStatus": "active",
            });
            store("Project", named).await?;
        }
        for person in [ADA, GRACE] {
            let named = json!({
                "_id": person, "version": 1, "name": "Someone", "slug": person,
                "email": format!("{person}@example.com"),
            });
            store("User", named).await?;
        }
        for (project, people) in [(GROWTH, vec![ADA, GRACE]), (FREE, vec![ADA])] {
            let team = Uuid::new_v4();
            let named = json!({
                "_id": team, "version": 1, "projectId": project, "name": "Owners", "slug": team,
            });
            store("Team", named).await?;
            let may = json!({
                "_id": Uuid::new_v4(), "version": 1, "projectId": project, "teamId": team,
                "permission": "ProjectOwner", "isBlockPermission": false, "scope": "All",
            });
            store("TeamPermission", may).await?;
            for person in people {
                let member = json!({
                    "_id": Uuid::new_v4(), "version": 1, "projectId": project, "teamId": team,
                    "userId": person, "hasAcceptedInvitation": true,
                });
                store("TeamMember", member).await?;
            }
        }
        let session = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken",
                "refreshTokenExpiresAt", "isRevoked")
               VALUES ($1, 1, $2, $3, now() + interval '1 day', false)"#,
        )
        .bind(session)
        .bind(ADA)
        .bind(session.to_string())
        .execute(&pool)
        .await?;
        let token = sign_session_token(
            SECRET,
            &SessionTokenFields {
                user_id: ADA.to_string(),
                email: format!("{ADA}@example.com"),
                name: "Someone".to_string(),
                timezone: None,
                is_master_admin: false,
                is_global_login: true,
                session_id: session.to_string(),
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            Utc::now().timestamp() - 1,
            900,
        );
        let settings = PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            billing_enabled: true,
            subscription_plans: SubscriptionPlan::from_env(
                PLANS.map(|(name, value)| (name.to_string(), value.to_string())),
            ),
            ..PgAuthSettings::default()
        };
        let resolver = PgAuthResolver::with_signing_key(pool.clone(), settings, SECRET.to_string());
        let app = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            auth_resolver: Arc::new(resolver),
            service_config: PgServiceConfig {
                rbac: RbacEngine::new().with_billing_enabled(true),
                ..PgServiceConfig::default()
            },
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        Ok(Self { pool, app, token })
    }

    async fn post(&self, path: &str, headers: Header, body: &Value) -> TestResult<Answer> {
        self.ask(Method::POST, path, headers, body).await
    }

    async fn ask(
        &self,
        method: Method,
        path: &str,
        headers: Header,
        body: &Value,
    ) -> TestResult<Answer> {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api{path}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {}", self.token));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Body::from(serde_json::to_vec(body)?))?;
        let answer = self.app.clone().oneshot(request).await?;
        let status = answer.status();
        let bytes = answer.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// A record of `table` in `project`, of `person` where the table keeps whose it is.
    async fn stored(
        &self,
        table: &PgTableDescriptor,
        project: Uuid,
        person: Uuid,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut row = any_record(table, id, project, |column| !column.nullable);
        if let Some(column) = current_user_column(table.table_name) {
            row.insert(column.to_string(), json!(person));
        }
        store_record(&self.pool, table.table_name, &row).await?;
        Ok(id)
    }
}

type Header = &'static [(&'static str, &'static str)];
type Answer = (StatusCode, Value);

const NO_PROJECT: Header = &[];
const ACROSS: Header = &[("is-multi-tenant-query", "true")];

/// The IDs of the records a list answered with.
fn ids(answer: &Value) -> BTreeSet<Uuid> {
    let rows = answer["data"].as_array().into_iter().flatten();
    rows.filter_map(|row| row["_id"].as_str()?.parse().ok())
        .collect()
}

/// What a person reads as themselves - their notification methods, rules and settings, their
/// on-call log - they read of every project they are in when they name none: theirs alone, and
/// of a project whose plan does not include it nothing.
#[tokio::test]
async fn what_is_mine_is_read_without_naming_a_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(pool).await?;
    let kinds: Vec<&PgTableDescriptor> = pg_tables()
        .iter()
        .filter(|table| table.read_permissions().contains(&"CurrentUser"))
        .filter(|table| table.tenant_column.is_some() && table.table_name != "TeamMember")
        .collect();
    assert_eq!(kinds.len(), 20, "{kinds:?}");
    let on_the_growth_plan = [
        "UserOnCallCalendarFeed",
        "UserOnCallLog",
        "UserOnCallLogTimeline",
    ];
    for table in kinds {
        let name = table.table_name;
        let path = table.crud_api_path.ok_or(name)?;
        let mut mine = BTreeSet::from([server.stored(table, GROWTH, ADA).await?]);
        let free = server.stored(table, FREE, ADA).await?;
        if !on_the_growth_plan.contains(&name) {
            mine.insert(free);
        }
        let not_mine = server.stored(table, GROWTH, GRACE).await?;
        server.stored(table, LEFT, ADA).await?;

        let (status, list) = server
            .post(
                &format!("{path}/get-list"),
                NO_PROJECT,
                &json!({ "select": {} }),
            )
            .await?;
        assert_eq!(
            (status, ids(&list)),
            (StatusCode::OK, mine.clone()),
            "{name} {list}"
        );
        let (status, count) = server
            .post(&format!("{path}/count"), NO_PROJECT, &json!({}))
            .await?;
        assert_eq!(status, StatusCode::OK, "{name} {count}");
        assert_eq!(count["count"], json!(mine.len()), "{name}");
        let in_one = json!({ "query": { "projectId": GROWTH } });
        let (_, list) = server
            .post(&format!("{path}/get-list"), NO_PROJECT, &in_one)
            .await?;
        assert_eq!(ids(&list).len(), 1, "{name} {list}");
        for (id, expected) in mine
            .iter()
            .map(|id| (id, StatusCode::OK))
            .chain([(&not_mine, StatusCode::NOT_FOUND)])
        {
            let item = format!("{path}/{id}/get-item");
            let (status, answer) = server.post(&item, NO_PROJECT, &json!({})).await?;
            assert_eq!(status, expected, "{name} {answer}");
        }
        // Nobody else's by asking for them.
        if let Some(column) = current_user_column(name) {
            let hers = json!({ "query": { column: GRACE } });
            let list = format!("{path}/get-list");
            let (status, answer) = server.post(&list, NO_PROJECT, &hers).await?;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{name} {answer}");
        }
    }

    // Any other record is read in a project.
    let (status, answer) = server
        .post("/monitor/get-list", NO_PROJECT, &json!({}))
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    Ok(())
}

/// Across their projects a person's memberships are their own, though a project shows its members
/// to each other.
#[tokio::test]
async fn my_memberships_are_mine_across_my_projects() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(pool).await?;
    let asked = json!({ "select": { "userId": true, "teamId": true, "projectId": true } });
    let in_growth: Header = &[("tenantid", "11111111-1111-4111-8111-111111111111")];
    let both = BTreeSet::from([ADA.to_string(), GRACE.to_string()]);
    let alone = BTreeSet::from([ADA.to_string()]);
    for (headers, people, members) in [(ACROSS, &alone, 2), (in_growth, &both, 2)] {
        let (status, list) = server
            .post("/team-member/get-list", headers, &asked)
            .await?;
        assert_eq!(status, StatusCode::OK, "{list}");
        let rows: Vec<&Value> = list["data"].as_array().into_iter().flatten().collect();
        let told: BTreeSet<String> = rows
            .iter()
            .filter_map(|row| row["userId"]["value"].as_str().map(str::to_string))
            .collect();
        assert_eq!((&told, rows.len()), (people, members), "{list}");
        let (_, count) = server
            .post("/team-member/count", headers, &json!({}))
            .await?;
        assert_eq!(count["count"], json!(members));
    }
    Ok(())
}

/// A read across projects that asks for what its caller may read answers with it, for every kind
/// that may be read so. It answered with the bare IDs.
#[tokio::test]
async fn a_read_across_projects_keeps_the_columns_its_caller_may_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(pool).await?;
    let mut asked = 0;
    for table in pg_tables()
        .iter()
        .filter(|table| table.is_multi_tenant_query_allowed)
    {
        let name = table.table_name;
        let path = table.crud_api_path.ok_or(name)?;
        if !matches!(name, "Project" | "TeamMember") {
            for project in [GROWTH, FREE] {
                server.stored(table, project, ADA).await?;
            }
        }
        // As a member of the project reads it, or, of a membership, the person it is.
        let reader = if name == "TeamMember" {
            "CurrentUser"
        } else {
            "ProjectOwner"
        };
        let mut select: Map<String, Value> = table
            .columns()
            .iter()
            .filter(|column| {
                column
                    .declared_read_permissions()
                    .is_some_and(|readers| readers.contains(&reader))
            })
            .map(|column| (column.name.to_string(), json!(true)))
            .collect();
        assert!(select.len() > 3, "{name}");
        if name.ends_with("Incident") {
            select.insert("currentIncidentState".to_string(), json!({ "name": true }));
        }
        let list = format!("{path}/get-list");
        let all = json!({ "select": select });
        let readable = json!({ "select": select, "readableColumnsOnly": true });
        let (status, all) = server.post(&list, ACROSS, &all).await?;
        assert_eq!(status, StatusCode::OK, "{name} {all}");
        let projects = if name == "ScheduledMaintenanceTemplate" {
            1
        } else {
            2
        };
        assert_eq!(all["count"], json!(projects), "{name} {all}");
        let (status, readable) = server.post(&list, ACROSS, &readable).await?;
        assert_eq!((status, &readable), (StatusCode::OK, &all), "{name}");
        let first = all["data"][0].as_object().ok_or(name)?;
        assert!(first.len() > 3, "{name} {first:?}");
        asked += 1;
    }
    assert_eq!(asked, 8);
    Ok(())
}

/// A change is made in one project, and one that names none, or asks across projects, is told so
/// in the words the API reference has. What belongs to the person is changed without one.
#[tokio::test]
async fn a_change_that_names_no_project_is_told_to_name_one() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(pool).await?;
    for (kind, records) in [("Monitor", "monitors"), ("Label", "labels")] {
        let table = ou_schema_ir::find_pg_table(kind).ok_or(kind)?;
        let id = server.stored(table, GROWTH, ADA).await?;
        let path = format!("{}/{id}", table.crud_api_path.ok_or(kind)?);
        let refusal = format!(
            "Changes to {records} are made in one project at a time. Please pass the project ID in the 'tenantid' header."
        );
        let renamed = json!({ "data": { "name": "Renamed" } });
        for headers in [NO_PROJECT, ACROSS] {
            for (method, body) in [(Method::PUT, &renamed), (Method::DELETE, &json!({}))] {
                let (status, answer) = server.ask(method, &path, headers, body).await?;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
                assert_eq!(answer["error"], json!(refusal));
            }
        }
        let list = format!("{}/get-list", table.crud_api_path.ok_or(kind)?);
        let in_growth: Header = &[("tenantid", "11111111-1111-4111-8111-111111111111")];
        let named = json!({ "select": { "name": true } });
        let (_, list) = server.post(&list, in_growth, &named).await?;
        assert_eq!(ids(&list), BTreeSet::from([id]), "{list}");
        assert_ne!(list["data"][0]["name"], json!("Renamed"));
    }
    Ok(())
}

/// When billing is on, reads across projects (`is-multi-tenant-query: true` and tenantless
/// self-reads) leave out projects whose subscription is unpaid or whose plan cannot be read on
/// every table that does not allow access while unpaid, while keeping unpaid-allowed tables
/// (`Project`, `UserEmail`) readable.
#[tokio::test]
async fn unpaid_and_unknown_plan_projects_are_left_out_of_reads_across_projects() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(pool).await?;

    let unpaid = Uuid::from_u128(0x4444_4444_4444_4444_8444_4444_4444_4444);
    let unknown_plan = Uuid::from_u128(0x5555_5555_5555_4555_8555_5555_5555_5555);
    for (project, plan, status) in [
        (unpaid, Some("plan_growth"), "unpaid"),
        (unknown_plan, None, "active"),
    ] {
        let mut row = json!({
            "_id": project,
            "version": 1,
            "name": project,
            "slug": project,
            "paymentProviderSubscriptionStatus": status,
        });
        if let Some(plan) = plan {
            row["paymentProviderPlanId"] = json!(plan);
        }
        store_record(&server.pool, "Project", row.as_object().ok_or("project")?).await?;
        let team = Uuid::new_v4();
        store_record(
            &server.pool,
            "Team",
            json!({
                "_id": team, "version": 1, "projectId": project, "name": "Owners", "slug": team,
            })
            .as_object()
            .ok_or("team")?,
        )
        .await?;
        store_record(
            &server.pool,
            "TeamPermission",
            json!({
                "_id": Uuid::new_v4(), "version": 1, "projectId": project, "teamId": team,
                "permission": "ProjectOwner", "isBlockPermission": false, "scope": "All",
            })
            .as_object()
            .ok_or("perm")?,
        )
        .await?;
        store_record(
            &server.pool,
            "TeamMember",
            json!({
                "_id": Uuid::new_v4(), "version": 1, "projectId": project, "teamId": team,
                "userId": ADA, "hasAcceptedInvitation": true,
            })
            .as_object()
            .ok_or("member")?,
        )
        .await?;
    }

    // Multi-tenant tables locked while unpaid (`Incident`, `Alert`, `IncidentEpisode`,
    // `AlertEpisode`, `ScheduledMaintenance`): return only GROWTH + FREE records.
    for name in [
        "Incident",
        "Alert",
        "IncidentEpisode",
        "AlertEpisode",
        "ScheduledMaintenance",
    ] {
        let table = ou_schema_ir::find_pg_table(name).ok_or(name)?;
        let path = table.crud_api_path.ok_or(name)?;
        let expected = BTreeSet::from([
            server.stored(table, GROWTH, ADA).await?,
            server.stored(table, FREE, ADA).await?,
        ]);
        let unpaid_id = server.stored(table, unpaid, ADA).await?;
        let unknown_id = server.stored(table, unknown_plan, ADA).await?;

        let (status, list) = server
            .post(
                &format!("{path}/get-list"),
                ACROSS,
                &json!({ "select": {} }),
            )
            .await?;
        assert_eq!(
            (status, ids(&list)),
            (StatusCode::OK, expected.clone()),
            "{name} {list}"
        );
        let (status, count) = server
            .post(&format!("{path}/count"), ACROSS, &json!({}))
            .await?;
        assert_eq!(
            (status, &count["count"]),
            (StatusCode::OK, &json!(2)),
            "{name}"
        );
        for blocked_id in [unpaid_id, unknown_id] {
            let (status, answer) = server
                .post(&format!("{path}/{blocked_id}/get-item"), ACROSS, &json!({}))
                .await?;
            assert_eq!(status, StatusCode::NOT_FOUND, "{name} {answer}");
        }
    }

    // `Project` (`allow_access_if_subscription_is_unpaid = true`) still lists all 4 projects.
    let (status, projects) = server
        .post("/project/get-list", ACROSS, &json!({ "select": {} }))
        .await?;
    assert_eq!(
        (status, ids(&projects)),
        (
            StatusCode::OK,
            BTreeSet::from([GROWTH, FREE, unpaid, unknown_plan])
        ),
        "{projects}"
    );

    // Tenantless `reads_as_oneself` on an unpaid-locked table (`UserNotificationRule`) leaves out
    // unpaid and unknown-plan projects, while `UserEmail` (`allow_access_if_subscription_is_unpaid`)
    // keeps all 4.
    let rule = ou_schema_ir::find_pg_table("UserNotificationRule").ok_or("UserNotificationRule")?;
    let expected_rules = BTreeSet::from([
        server.stored(rule, GROWTH, ADA).await?,
        server.stored(rule, FREE, ADA).await?,
    ]);
    server.stored(rule, unpaid, ADA).await?;
    server.stored(rule, unknown_plan, ADA).await?;
    let (status, rules) = server
        .post(
            "/user-notification-rule/get-list",
            NO_PROJECT,
            &json!({ "select": {} }),
        )
        .await?;
    assert_eq!(
        (status, ids(&rules)),
        (StatusCode::OK, expected_rules),
        "{rules}"
    );

    let email = ou_schema_ir::find_pg_table("UserEmail").ok_or("UserEmail")?;
    let expected_emails = BTreeSet::from([
        server.stored(email, GROWTH, ADA).await?,
        server.stored(email, FREE, ADA).await?,
        server.stored(email, unpaid, ADA).await?,
        server.stored(email, unknown_plan, ADA).await?,
    ]);
    let (status, emails) = server
        .post("/user-email/get-list", NO_PROJECT, &json!({ "select": {} }))
        .await?;
    assert_eq!(
        (status, ids(&emails)),
        (StatusCode::OK, expected_emails),
        "{emails}"
    );
    Ok(())
}
