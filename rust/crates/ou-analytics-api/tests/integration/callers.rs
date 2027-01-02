//! Routes served with the shipped caller resolver: a caller is who its
//! credentials say, never who its headers claim to be, and reads what its
//! grants reach in Postgres.
use crate::common::{ndjson, profile_window, send_json, MockClickHouse, TEST_TENANT_ID};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::reads::{
    function_focus, function_list, profile_types, read_rows, stream_rows_as, RowsAsk,
};
use ou_analytics_api::scope::{
    authorize_and_scope_query, check_table_billing_permissions, CallerContext, OperationKind,
    ScopeError,
};
use ou_analytics_api::{analytics_router, AnalyticsApiError, AnalyticsApiState};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, SortOrder};
use ou_db_pg::{
    InteractionProps, PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission, PLAN_UNKNOWN_MESSAGE,
};
use ou_schema_ir::find_ch_table;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const USER: &str = "22222222-2222-2222-2222-222222222222";

/// A second project the user can be a member of.
const OTHER_PROJECT: &str = "33333333-3333-3333-3333-333333333333";

fn resolver() -> Arc<InMemoryAuthResolver> {
    let resolver = InMemoryAuthResolver::new(concat!("analytics", "-callers-", "signing"));
    for project_id in [TEST_TENANT_ID, OTHER_PROJECT] {
        resolver.add_project(ProjectAuthState {
            project_id: project_id.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    Arc::new(resolver)
}

/// A pool that never connects: for callers whose grants name nothing to look
/// up, and lookups that fail - soon, not after retrying for half a minute.
fn no_database() -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(500))
        .connect_lazy("postgres://127.0.0.1:1/none")
}

fn router_with(
    mock: &MockClickHouse,
    resolver: Arc<InMemoryAuthResolver>,
) -> Result<Router, Box<dyn std::error::Error>> {
    router_over(mock, resolver, no_database()?)
}

/// The routes, looking up what grants reach in `pool`.
fn router_over(
    mock: &MockClickHouse,
    resolver: Arc<InMemoryAuthResolver>,
    pool: PgPool,
) -> Result<Router, Box<dyn std::error::Error>> {
    let client = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
    let callers = Arc::new(AuthenticatedCallers::new(
        resolver,
        Arc::new(PgResourceScopeStore::new(pool)),
    ));
    Ok(analytics_router(Arc::new(AnalyticsApiState::new(
        client, callers,
    ))))
}

fn grant(permission: &str, label_ids: &[&str]) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: label_ids.iter().map(ToString::to_string).collect(),
        is_block_permission: false,
        scope: None,
        team_id: None,
        team_name: None,
    }
}

fn access(rows: Vec<UserPermission>) -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions: rows,
        is_sso_sign_in_awaited: false,
    }
}

/// A member of the test project holding `rows`, and their bearer header.
fn member_session(
    resolver: &InMemoryAuthResolver,
    rows: Vec<UserPermission>,
) -> Result<String, Box<dyn std::error::Error>> {
    member_of(resolver, vec![(TEST_TENANT_ID, rows)])
}

/// A member of each of `projects`, holding its rows there, and their bearer
/// header.
fn member_of(
    resolver: &InMemoryAuthResolver,
    projects: Vec<(&str, Vec<UserPermission>)>,
) -> Result<String, Box<dyn std::error::Error>> {
    resolver.set_user_global_permissions(
        USER,
        UserGlobalAccessPermission {
            project_ids: projects.iter().map(|(p, _)| p.to_string()).collect(),
            ..UserGlobalAccessPermission::default()
        },
    );
    for (project, rows) in projects {
        resolver.set_user_tenant_permissions(USER, project, access(rows), Vec::new());
    }
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: USER.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok(format!("Bearer {token}"))
}

fn path_of(table: &str) -> Result<&'static str, Box<dyn std::error::Error>> {
    Ok(find_ch_table(table)
        .and_then(|t| t.crud_api_path)
        .ok_or("the table has a route")?)
}

#[tokio::test]
async fn headers_that_claim_a_caller_are_not_believed() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[json!({"_id": "row-1"})]))).await?;
    let router = router_with(&mock, resolver())?;
    let logs = format!("{}/get-list", path_of("LogItemV3")?);
    for claimed in [
        vec![("tenantid", TEST_TENANT_ID), ("x-ou-is-root", "true")],
        vec![
            ("tenantid", TEST_TENANT_ID),
            ("x-ou-is-master-admin", "true"),
        ],
        vec![
            ("tenantid", TEST_TENANT_ID),
            ("x-ou-user-id", USER),
            ("x-ou-permissions", "ProjectOwner"),
        ],
    ] {
        let (status, body) = send_json(
            &router,
            Method::POST,
            &logs,
            &claimed,
            Some(json!({"query": {}})),
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
        let body: Value = serde_json::from_str(&body)?;
        // The analytics database refuses it, and Node's next(err) answers in "error".
        assert_eq!(
            body["error"],
            json!("Authenticated user or a valid API key is needed to read record of Log.")
        );
    }
    assert_eq!(mock.request_count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_project_api_key_reads_its_project_and_a_read_only_one_writes_nothing() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[json!({"_id": "row-1"})]))).await?;
    let resolver = resolver();
    let key = Uuid::new_v4();
    resolver.add_project_api_key(
        key,
        TEST_TENANT_ID,
        Uuid::new_v4().to_string(),
        "Grafana",
        access(vec![grant("ProjectMember", &[])]),
        true,
    );
    let router = router_with(&mock, resolver)?;
    let key_text = key.to_string();
    let logs = path_of("LogItemV3")?;

    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("{logs}/get-list"),
        &[("apikey", key_text.as_str())],
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = mock.last_request().ok_or("the read reached ClickHouse")?;
    assert!(sent.contains(TEST_TENANT_ID), "{sent}");

    // Sent as a bearer token, as Grafana sends it, the key is the same caller.
    let bearer = format!("Bearer {key_text}");
    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("{logs}/count"),
        &[("authorization", bearer.as_str())],
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    let before = mock.request_count();
    let (status, body) = send_json(
        &router,
        Method::DELETE,
        &format!("{logs}/row-1"),
        &[("apikey", key_text.as_str())],
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(mock.request_count(), before);
    Ok(())
}

#[tokio::test]
async fn an_unknown_api_key_is_refused_as_node_refuses_it() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[]))).await?;
    let router = router_with(&mock, resolver())?;
    let key = Uuid::new_v4().to_string();
    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("{}/get-list", path_of("LogItemV3")?),
        &[("apikey", key.as_str()), ("x-ou-is-root", "true")],
        Some(json!({"query": {}})),
    )
    .await?;
    assert!(status.is_client_error(), "{status}: {body}");
    // The route's own refusal, in "error", as every other resource's route words it.
    let body: Value = serde_json::from_str(&body)?;
    assert!(body["error"].is_string(), "{body}");
    assert!(body.get("message").is_none(), "{body}");
    assert_eq!(mock.request_count(), 0);
    Ok(())
}

fn labelled_grant(permission: &str, label_ids: &[&str]) -> UserPermission {
    grant(permission, label_ids)
}

fn owned_grant(permission: &str, team_id: &str) -> UserPermission {
    UserPermission {
        scope: Some(PermissionScope::Owned),
        team_id: Some(team_id.to_string()),
        ..grant(permission, &[])
    }
}

fn label_block(permission: &str, label_ids: &[&str]) -> UserPermission {
    UserPermission {
        is_block_permission: true,
        ..grant(permission, label_ids)
    }
}

const LABEL_1: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const LABEL_2: &str = "aaaaaaaa-0000-4000-8000-000000000002";
/// A label since deleted, still on a service.
const DELETED_LABEL: &str = "aaaaaaaa-0000-4000-8000-000000000003";
const TEAM_1: &str = "bbbbbbbb-0000-4000-8000-000000000001";
const TEAM_2: &str = "bbbbbbbb-0000-4000-8000-000000000002";
/// Services of the test project: carrying the first label, the second, none,
/// and the first while deleted.
const SERVICE_1: &str = "cccccccc-0000-4000-8000-000000000001";
const SERVICE_2: &str = "cccccccc-0000-4000-8000-000000000002";
const SERVICE_3: &str = "cccccccc-0000-4000-8000-000000000003";
const DELETED_SERVICE: &str = "cccccccc-0000-4000-8000-000000000004";
/// A host of the test project carrying the first label.
const HOST_1: &str = "dddddddd-0000-4000-8000-000000000001";
/// A service of another project carrying the first label.
const FOREIGN_SERVICE: &str = "eeeeeeee-0000-4000-8000-000000000001";

/// A database of the test's own, holding the resources the tests' grants
/// name: written as Node's services write them, with the foreign keys to rows
/// the tests do not need left unchecked.
async fn seeded_database(
) -> Result<Option<(ou_testkit::TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project = TEST_TENANT_ID;
    let other = OTHER_PROJECT;
    let statements = [
        format!(
            r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color, "deletedAt") VALUES
               ('{LABEL_1}', 1, '{project}', 'l1', 'l1', '#000000', NULL),
               ('{LABEL_2}', 1, '{project}', 'l2', 'l2', '#000000', NULL),
               ('{DELETED_LABEL}', 1, '{project}', 'l3', 'l3', '#000000', now())"#
        ),
        format!(
            r#"INSERT INTO "Service" (_id, version, "projectId", name, slug, "deletedAt") VALUES
               ('{SERVICE_1}', 1, '{project}', 's1', 's1', NULL),
               ('{SERVICE_2}', 1, '{project}', 's2', 's2', NULL),
               ('{SERVICE_3}', 1, '{project}', 's3', 's3', NULL),
               ('{DELETED_SERVICE}', 1, '{project}', 's4', 's4', now()),
               ('{FOREIGN_SERVICE}', 1, '{other}', 's9', 's9', NULL)"#
        ),
        format!(
            r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES
               ('{SERVICE_1}', '{LABEL_1}'), ('{SERVICE_2}', '{LABEL_2}'),
               ('{SERVICE_3}', '{DELETED_LABEL}'),
               ('{DELETED_SERVICE}', '{LABEL_1}'), ('{FOREIGN_SERVICE}', '{LABEL_1}')"#
        ),
        format!(
            r#"INSERT INTO "Host" (_id, version, "projectId", name, slug, "hostIdentifier") VALUES
               ('{HOST_1}', 1, '{project}', 'h1', 'h1', 'h1')"#
        ),
        format!(
            r#"INSERT INTO "HostLabel" ("hostId", "labelId") VALUES ('{HOST_1}', '{LABEL_1}')"#
        ),
        format!(
            r#"INSERT INTO "ServiceOwnerUser" (version, "projectId", "userId", "serviceId", "deletedAt") VALUES
               (1, '{project}', '{USER}', '{SERVICE_1}', NULL),
               (1, '{project}', '{USER}', '{SERVICE_3}', now()),
               (1, '{other}', '{USER}', '{FOREIGN_SERVICE}', NULL)"#
        ),
        format!(
            r#"INSERT INTO "ServiceOwnerTeam" (version, "projectId", "teamId", "serviceId") VALUES
               (1, '{project}', '{TEAM_1}', '{SERVICE_2}'),
               (1, '{project}', '{TEAM_2}', '{SERVICE_3}')"#
        ),
        // A company AI tool restricted to admins, one everyone reads, a
        // provider's account, and a deleted connection, which Node still reads.
        format!(
            r#"INSERT INTO "LlmObservabilityConnection" (version, "projectId", name, provider, secrets, "conversationReaders", "serviceId", "deletedAt") VALUES
               (1, '{project}', 'claude', 'claude-enterprise', '', 'admins', '{SERVICE_1}', NULL),
               (1, '{project}', 'copilot', 'microsoft-365-copilot', '', 'everyone', '{SERVICE_2}', NULL),
               (1, '{project}', 'openai', 'openai', '', 'admins', '{SERVICE_3}', NULL),
               (1, '{project}', 'old', 'claude-enterprise', '', 'admins', '{DELETED_SERVICE}', now()),
               (1, '{project}', 'unbound', 'claude-enterprise', '', 'admins', NULL, NULL)"#
        ),
    ];
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    for statement in &statements {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Some((db, pool)))
}

/// What a member holding `rows` sends ClickHouse when they list `table`.
async fn sent_for(
    pool: &PgPool,
    table: &str,
    rows: Vec<UserPermission>,
) -> Result<String, Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[json!({"_id": "row-1"})]))).await?;
    let resolver = resolver();
    let bearer = member_session(&resolver, rows)?;
    let router = router_over(&mock, resolver, pool.clone())?;
    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("{}/get-list", path_of(table)?),
        &[
            ("authorization", bearer.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(mock.last_request().ok_or("the read reached ClickHouse")?)
}

#[tokio::test]
async fn a_grant_limited_to_labels_reads_the_resources_carrying_them() -> TestResult {
    let Some((_db, pool)) = seeded_database().await? else {
        return Ok(());
    };
    let sent = sent_for(
        &pool,
        "LogItemV3",
        vec![labelled_grant(
            "ReadTelemetryServiceLog",
            &[LABEL_1, DELETED_LABEL],
        )],
    )
    .await?;
    // Every kind of resource that can own telemetry, in this project, alive,
    // carrying a label that is still there.
    for read in [SERVICE_1, HOST_1] {
        assert!(sent.contains(read), "{read}: {sent}");
    }
    for unread in [SERVICE_2, SERVICE_3, DELETED_SERVICE, FOREIGN_SERVICE] {
        assert!(!sent.contains(unread), "{unread}: {sent}");
    }
    Ok(())
}

#[tokio::test]
async fn rows_read_for_a_person_are_the_rows_they_would_read_themselves() -> TestResult {
    let Some((_db, pool)) = seeded_database().await? else {
        return Ok(());
    };
    let mock = MockClickHouse::start(|_| {
        (
            200,
            ndjson(&[json!({"spanId": "a1", "durationUnixNano": "5000000"})]),
        )
    })
    .await?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
    let callers = Arc::new(AuthenticatedCallers::new(
        resolver(),
        Arc::new(PgResourceScopeStore::new(pool.clone())),
    ));
    let state = AnalyticsApiState::new(client.clone(), callers);
    let person = |rows: Vec<UserPermission>| {
        let mut props = InteractionProps::for_user(USER, Some(TEST_TENANT_ID));
        props
            .user_tenant_access_permission
            .insert(TEST_TENANT_ID.to_string(), access(rows));
        props
    };
    let ask = || RowsAsk {
        table: "SpanItemV3",
        query: Map::from_iter([("traceId".to_string(), json!("4bf92f3577b34da6"))]),
        select: &["spanId", "durationUnixNano"],
        sort: ("startTimeUnixNano", SortOrder::Asc),
        limit: 500,
    };

    let labelled = person(vec![labelled_grant(
        "ReadTelemetryServiceTraces",
        &[LABEL_1],
    )]);
    let rows = read_rows(&state, &labelled, ask()).await?;
    assert_eq!(
        rows,
        vec![json!({"spanId": "a1", "durationUnixNano": 5_000_000})]
    );
    // Read one by one as ClickHouse sends them, they are the same rows of the same read.
    let sent = mock.last_request().ok_or("the read reached ClickHouse")?;
    let mut one_by_one = stream_rows_as(&client, &pool, &labelled, ask()).await?;
    assert_eq!(
        one_by_one.next_row().await?,
        Some(json!({"spanId": "a1", "durationUnixNano": "5000000"}))
    );
    assert_eq!(one_by_one.next_row().await?, None);
    assert_eq!(mock.last_request().as_ref(), Some(&sent));
    // The first label's host, as the person's own Traces page reads it - and not the first
    // label's service, which sends what a company's people wrote to its AI tool: those
    // conversations are read by owners and admins only.
    assert!(
        sent.contains(HOST_1) && sent.contains("4bf92f3577b34da6"),
        "{sent}"
    );
    for unread in [SERVICE_1, SERVICE_2, SERVICE_3, FOREIGN_SERVICE] {
        assert!(!sent.contains(unread), "{unread}: {sent}");
    }

    // A role that reads no traces is refused before anything is asked.
    let asked = mock.request_count();
    let stranger = person(vec![labelled_grant("ReadTelemetryServiceLog", &[LABEL_1])]);
    let refused = read_rows(&state, &stranger, ask()).await;
    assert!(
        matches!(refused, Err(AnalyticsApiError::NotAuthorized(_))),
        "{refused:?}"
    );
    let refused = stream_rows_as(&client, &pool, &stranger, ask()).await;
    assert!(
        matches!(refused, Err(AnalyticsApiError::NotAuthorized(_))),
        "{refused:?}"
    );
    assert_eq!(mock.request_count(), asked);
    Ok(())
}

#[tokio::test]
async fn a_profile_read_for_a_person_is_held_to_what_their_profiler_reads() -> TestResult {
    let Some((_db, pool)) = seeded_database().await? else {
        return Ok(());
    };
    let mock = MockClickHouse::start(|statement| {
        profile_window(statement, &[], 0).unwrap_or_else(|| (200, ndjson(&[])))
    })
    .await?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
    let callers = Arc::new(AuthenticatedCallers::new(
        resolver(),
        Arc::new(PgResourceScopeStore::new(pool)),
    ));
    let state = AnalyticsApiState::new(client, callers);
    let person = |rows: Vec<UserPermission>| {
        let mut props = InteractionProps::for_user(USER, Some(TEST_TENANT_ID));
        props
            .user_tenant_access_permission
            .insert(TEST_TENANT_ID.to_string(), access(rows));
        props
    };
    let window = json!({
        "startTime": "2026-12-10T09:00:00.000Z", "endTime": "2026-12-10T10:00:00.000Z",
        "profileTypes": ["cpu"],
    });
    let labelled = person(vec![labelled_grant(
        "ReadTelemetryServiceProfiles",
        &[LABEL_1],
    )]);

    // The functions of the services the first label reaches.
    let list = function_list(&state, &labelled, &window).await?;
    assert_eq!(list["functions"], json!([]));
    let sent = mock.last_request().ok_or("the read reached ClickHouse")?;
    assert!(sent.contains(SERVICE_1), "{sent}");
    for unread in [SERVICE_2, SERVICE_3, FOREIGN_SERVICE] {
        assert!(!sent.contains(unread), "{unread}: {sent}");
    }

    // One function, and the kinds of profile, the same way.
    let mut one = window.clone();
    one["functionName"] = json!("parse");
    let focus = function_focus(&state, &labelled, &one).await?;
    assert_eq!(focus["totalValue"], json!(0));
    let sent = mock.last_request().ok_or("the read reached ClickHouse")?;
    assert!(
        sent.contains(SERVICE_1) && !sent.contains(SERVICE_2),
        "{sent}"
    );
    let types = profile_types(&state, &labelled, &window).await?;
    assert_eq!(types["profileTypes"], json!([]));
    let sent = mock.last_request().ok_or("the read reached ClickHouse")?;
    assert!(
        sent.contains(SERVICE_1) && !sent.contains(SERVICE_2),
        "{sent}"
    );

    // A role that reads no profiles is refused before anything is asked.
    let asked = mock.request_count();
    let stranger = person(vec![labelled_grant("ReadTelemetryServiceLog", &[LABEL_1])]);
    for refused in [
        function_list(&state, &stranger, &window).await,
        function_focus(&state, &stranger, &one).await,
        profile_types(&state, &stranger, &window).await,
    ] {
        assert!(
            matches!(refused, Err(AnalyticsApiError::NotAuthorized(_))),
            "{refused:?}"
        );
    }
    assert_eq!(mock.request_count(), asked);
    Ok(())
}

#[tokio::test]
async fn an_owned_grant_reads_what_the_caller_and_its_team_own() -> TestResult {
    let Some((_db, pool)) = seeded_database().await? else {
        return Ok(());
    };
    let sent = sent_for(
        &pool,
        "LogItemV3",
        vec![owned_grant("ReadTelemetryServiceLog", TEAM_1)],
    )
    .await?;
    // The user's service, its team's, and the project's own telemetry.
    for read in [SERVICE_1, SERVICE_2] {
        assert!(sent.contains(read), "{read}: {sent}");
    }
    let ids = sent.matches(TEST_TENANT_ID).count();
    assert!(ids >= 2, "the project's own telemetry is read: {sent}");
    for unread in [SERVICE_3, FOREIGN_SERVICE] {
        assert!(!sent.contains(unread), "{unread}: {sent}");
    }
    Ok(())
}

#[tokio::test]
async fn a_block_limited_to_labels_takes_its_resources_away() -> TestResult {
    let Some((_db, pool)) = seeded_database().await? else {
        return Ok(());
    };
    let sent = sent_for(
        &pool,
        "LogItemV3",
        vec![
            grant("ProjectMember", &[]),
            label_block("ReadTelemetryServiceLog", &[LABEL_2]),
        ],
    )
    .await?;
    assert!(sent.contains(SERVICE_2), "{sent}");
    for other in [SERVICE_1, SERVICE_3, HOST_1] {
        assert!(!sent.contains(other), "{other}: {sent}");
    }
    Ok(())
}

#[tokio::test]
async fn company_ai_tool_conversations_are_read_by_owners_and_admins_only() -> TestResult {
    let Some((_db, pool)) = seeded_database().await? else {
        return Ok(());
    };
    let sent = sent_for(&pool, "SpanItemV3", vec![grant("ProjectMember", &[])]).await?;
    for restricted in [SERVICE_1, DELETED_SERVICE] {
        assert!(sent.contains(restricted), "{restricted}: {sent}");
    }
    for open in [SERVICE_2, SERVICE_3] {
        assert!(!sent.contains(open), "{open}: {sent}");
    }

    for admin in ["ProjectOwner", "ProjectAdmin"] {
        let sent = sent_for(&pool, "SpanItemV3", vec![grant(admin, &[])]).await?;
        for service in [SERVICE_1, DELETED_SERVICE] {
            assert!(!sent.contains(service), "{admin}: {sent}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_table_is_read_with_the_permissions_nodes_model_lists() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[json!({"_id": "row-1"})]))).await?;
    let resolver = resolver();
    let router = router_with(&mock, Arc::clone(&resolver))?;
    let logs = format!("{}/get-list", path_of("LogItemV3")?);
    for (permission, expected) in [
        ("TelemetryViewer", StatusCode::OK),
        ("ReadTelemetryServiceLog", StatusCode::OK),
        ("ReadAllOperationalResources", StatusCode::OK),
        ("ReadLog", StatusCode::UNPROCESSABLE_ENTITY),
        ("ReadProjectLog", StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let bearer = member_session(&resolver, vec![grant(permission, &[])])?;
        let (status, body) = send_json(
            &router,
            Method::POST,
            &logs,
            &[
                ("authorization", bearer.as_str()),
                ("tenantid", TEST_TENANT_ID),
            ],
            Some(json!({"query": {}})),
        )
        .await?;
        assert_eq!(status, expected, "{permission}: {body}");
    }
    Ok(())
}

#[tokio::test]
async fn the_body_names_the_project_when_nothing_else_does() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[json!({"_id": "row-1"})]))).await?;
    let resolver = resolver();
    let bearer = member_of(
        &resolver,
        vec![
            (TEST_TENANT_ID, vec![grant("ProjectMember", &[])]),
            (OTHER_PROJECT, vec![grant("ProjectMember", &[])]),
        ],
    )?;
    let router = router_with(&mock, resolver)?;
    let logs = format!("{}/get-list", path_of("LogItemV3")?);

    let (status, body) = send_json(
        &router,
        Method::POST,
        &logs,
        &[("authorization", bearer.as_str())],
        Some(json!({"query": {}, "projectId": TEST_TENANT_ID})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = mock.last_request().ok_or("the read reached ClickHouse")?;
    assert!(sent.contains(TEST_TENANT_ID), "{sent}");

    // A header names the project before the body does.
    let (status, body) = send_json(
        &router,
        Method::POST,
        &logs,
        &[
            ("authorization", bearer.as_str()),
            ("tenantid", OTHER_PROJECT),
        ],
        Some(json!({"query": {}, "projectId": TEST_TENANT_ID})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = mock.last_request().ok_or("the read reached ClickHouse")?;
    assert!(sent.contains(OTHER_PROJECT), "{sent}");
    assert!(!sent.contains(TEST_TENANT_ID), "{sent}");
    Ok(())
}

#[tokio::test]
async fn a_read_across_projects_reads_the_projects_that_let_it() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[json!({"_id": "row-1"})]))).await?;
    let resolver = resolver();
    let bearer = member_of(
        &resolver,
        vec![
            (TEST_TENANT_ID, vec![grant("TelemetryViewer", &[])]),
            (OTHER_PROJECT, vec![grant("ReadIncident", &[])]),
        ],
    )?;
    let router = router_with(&mock, resolver)?;
    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("{}/get-list", path_of("LogItemV3")?),
        &[
            ("authorization", bearer.as_str()),
            ("is-multi-tenant-query", "true"),
        ],
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = mock.last_request().ok_or("the read reached ClickHouse")?;
    assert!(sent.contains(TEST_TENANT_ID), "{sent}");
    assert!(!sent.contains(OTHER_PROJECT), "{sent}");
    Ok(())
}

#[tokio::test]
async fn a_lookup_that_failed_is_the_servers_fault() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[json!({"_id": "row-1"})]))).await?;
    let resolver = resolver();
    let router = router_with(&mock, Arc::clone(&resolver))?;
    // Each lookup, against a database that is not there: the resources a
    // label is on, those the caller owns, and the restricted AI services.
    for (table, rows) in [
        (
            "LogItemV3",
            vec![labelled_grant("ReadTelemetryServiceLog", &[LABEL_1])],
        ),
        (
            "LogItemV3",
            vec![owned_grant("ReadTelemetryServiceLog", TEAM_1)],
        ),
        ("SpanItemV3", vec![grant("ProjectMember", &[])]),
    ] {
        let bearer = member_session(&resolver, rows)?;
        let (status, body) = send_json(
            &router,
            Method::POST,
            &format!("{}/get-list", path_of(table)?),
            &[
                ("authorization", bearer.as_str()),
                ("tenantid", TEST_TENANT_ID),
            ],
            Some(json!({"query": {}})),
        )
        .await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert!(!body.contains("127.0.0.1"), "{body}");
    }
    assert_eq!(mock.request_count(), 0);
    Ok(())
}

#[tokio::test]
async fn live_multi_project_mixed_scope_and_column_denials_match_node() -> TestResult {
    let Some((_pg_db, pool)) = seeded_database().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch_client)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };

    // Seed logs across TEST_TENANT_ID (SERVICE_1 has LABEL_1, SERVICE_2 has LABEL_2)
    // and OTHER_PROJECT (FOREIGN_SERVICE + another unlabelled service).
    let other_svc_2 = "eeeeeeee-0000-4000-8000-000000000002";
    let rows_ndjson = [
        json!({
            "_id": "log-p1-s1",
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": SERVICE_1,
            "primaryEntityType": "Service",
            "time": "2026-05-14 10:00:00.000000000",
            "timeUnixNano": 1778752800000000000_i64,
            "severityText": "INFO",
            "severityNumber": 9,
            "body": "p1 service 1",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:00:00"
        }),
        json!({
            "_id": "log-p1-s2",
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": SERVICE_2,
            "primaryEntityType": "Service",
            "time": "2026-05-14 10:01:00.000000000",
            "timeUnixNano": 1778752860000000000_i64,
            "severityText": "INFO",
            "severityNumber": 9,
            "body": "p1 service 2",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:01:00"
        }),
        json!({
            "_id": "log-p2-s1",
            "projectId": OTHER_PROJECT,
            "primaryEntityId": FOREIGN_SERVICE,
            "primaryEntityType": "Service",
            "time": "2026-05-14 10:02:00.000000000",
            "timeUnixNano": 1778752920000000000_i64,
            "severityText": "INFO",
            "severityNumber": 9,
            "body": "p2 service 1",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:02:00"
        }),
        json!({
            "_id": "log-p2-s2",
            "projectId": OTHER_PROJECT,
            "primaryEntityId": other_svc_2,
            "primaryEntityType": "Service",
            "time": "2026-05-14 10:03:00.000000000",
            "timeUnixNano": 1778752980000000000_i64,
            "severityText": "INFO",
            "severityNumber": 9,
            "body": "p2 service 2",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:03:00"
        }),
    ]
    .iter()
    .map(ToString::to_string)
    .collect::<Vec<_>>()
    .join("\n")
        + "\n";
    ch_client
        .insert_json_each_row_bytes("LogItemV3", rows_ndjson.as_bytes())
        .await?;

    let resolver = resolver();
    // Narrowed to LABEL_1 in TEST_TENANT_ID, whole-project member in OTHER_PROJECT!
    let bearer = member_of(
        &resolver,
        vec![
            (
                TEST_TENANT_ID,
                vec![labelled_grant("ReadTelemetryServiceLog", &[LABEL_1])],
            ),
            (OTHER_PROJECT, vec![grant("ProjectMember", &[])]),
        ],
    )?;

    let callers = Arc::new(AuthenticatedCallers::new(
        resolver,
        Arc::new(PgResourceScopeStore::new(pool)),
    ));
    let state = Arc::new(AnalyticsApiState::new(ch_client, callers));
    let router = analytics_router(state);
    let logs_path = format!("{}/get-list", path_of("LogItemV3")?);

    // Default empty select across both projects: returns log-p1-s1 + BOTH p2 logs,
    // excludes log-p1-s2, and never leaks `retentionDate`.
    let (status, body) = send_json(
        &router,
        Method::POST,
        &logs_path,
        &[
            ("authorization", bearer.as_str()),
            ("is-multi-tenant-query", "true"),
        ],
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parsed: Value = serde_json::from_str(&body)?;
    let data = parsed["data"].as_array().ok_or("expected data array")?;
    let mut ids: Vec<&str> = data
        .iter()
        .filter_map(|r| r["_id"]["value"].as_str().or_else(|| r["_id"].as_str()))
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, vec!["log-p1-s1", "log-p2-s1", "log-p2-s2"]);
    for row in data {
        assert!(
            row.get("retentionDate").is_none(),
            "retentionDate must not leak in default select: {row}"
        );
    }

    // Explicitly requesting `retentionDate` in select or query returns 422 with
    // Node's ColumnRefusalMessage.
    let (status, body) = send_json(
        &router,
        Method::POST,
        &logs_path,
        &[
            ("authorization", bearer.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        Some(json!({"query": {}, "select": {"retentionDate": true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        body.contains("You do not have permissions to select on - retentionDate. No permission allows it: the column is not readable through the API."),
        "{body}"
    );

    Ok(())
}

/// ClickHouse keeps a JSON column as text, and every read answers it as JSON, to a person and to a
/// key: of a row Node wrote, of one this server writes, and of one it wrote when it stored a span
/// event's time without its zone, which is read as UTC.
#[tokio::test]
async fn json_columns_are_answered_as_json() -> TestResult {
    let Some((_ch_db, client)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let events = |time: &str| {
        json!([{
            "name": "exception", "time": time, "timeUnixNano": "1798034576200000000",
            "attributes": { "i": "1" }
        }])
    };
    let links = json!([{ "traceId": "bb", "spanId": "22", "attributes": { "l": "1" } }]);
    let log_body = json!({ "responseStatusCode": 200, "isOnline": true });
    let row = |id: &str, columns: Value| {
        let mut row = json!({
            "_id": id, "projectId": TEST_TENANT_ID, "createdAt": "2026-12-23 14:02:57",
            "retentionDate": "2099-01-01 00:00:00"
        });
        if let (Some(row), Value::Object(columns)) = (row.as_object_mut(), columns) {
            row.extend(columns);
        }
        row
    };
    let span = |id: &str, events: &Value, links: &Value| {
        let columns = json!({
            "primaryEntityId": SERVICE_1, "primaryEntityType": "Service", "traceId": "aa",
            "spanId": id, "name": "pay", "startTime": "2026-12-23 14:02:56.000000",
            "events": events.to_string(), "links": links.to_string()
        });
        row(id, columns)
    };
    let in_utc = events("2026-12-23T14:02:56.200Z");
    let spans = [
        span("1-now", &in_utc, &links),
        span("2-before", &events("2026-12-23 14:02:56.200000"), &links),
        span("3-none", &json!([]), &json!([])),
    ];
    let log = row(
        "check",
        json!({
            "monitorId": Uuid::new_v4(), "time": "2026-12-23 14:02:56.000000",
            "logBody": log_body.to_string()
        }),
    );
    client
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;
    client
        .insert_json_each_row_bytes("MonitorLogV4", ndjson(&[log]).as_bytes())
        .await?;

    let resolver = resolver();
    let key = Uuid::new_v4().to_string();
    resolver.add_project_api_key(
        key.parse()?,
        TEST_TENANT_ID,
        Uuid::new_v4().to_string(),
        "Reports",
        access(vec![grant("ProjectOwner", &[])]),
        true,
    );
    let bearer = member_session(&resolver, vec![grant("ProjectOwner", &[])])?;
    let callers = Arc::new(AuthenticatedCallers::new(
        resolver,
        Arc::new(PgResourceScopeStore::new(no_database()?)),
    ));
    let router = analytics_router(Arc::new(AnalyticsApiState::new(client, callers)));

    let person = [
        ("authorization", bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let program = [("apikey", key.as_str())];
    let id = |id: &str| json!({ "_type": "ObjectID", "value": id });
    for (caller, headers) in [("a person", &person[..]), ("a key", &program[..])] {
        for (table, select, rows) in [
            (
                "SpanItemV3",
                json!({ "events": true, "links": true }),
                vec![
                    json!({ "_id": id("1-now"), "events": in_utc, "links": links }),
                    json!({ "_id": id("2-before"), "events": in_utc, "links": links }),
                    json!({ "_id": id("3-none"), "events": [], "links": [] }),
                ],
            ),
            (
                "MonitorLogV4",
                json!({ "logBody": true }),
                vec![json!({ "_id": id("check"), "logBody": log_body })],
            ),
        ] {
            let path = path_of(table)?;
            let ask = json!({ "query": {}, "select": select, "sort": { "_id": "ASC" } });
            let list = format!("{path}/get-list");
            let (status, body) =
                send_json(&router, Method::POST, &list, headers, Some(ask)).await?;
            assert_eq!(status, StatusCode::OK, "{caller}, {table}: {body}");
            let answer: Value = serde_json::from_str(&body)?;
            assert_eq!(answer["data"], json!(rows), "{caller}, {table}");

            for expected in &rows {
                let id = expected["_id"]["value"].as_str().ok_or("no id")?;
                let item = format!("{path}/{id}/get-item");
                let ask = json!({ "select": select });
                let (status, body) =
                    send_json(&router, Method::POST, &item, headers, Some(ask)).await?;
                assert_eq!(status, StatusCode::OK, "{caller}, {table}, {id}: {body}");
                let answer: Value = serde_json::from_str(&body)?;
                assert_eq!(&answer, expected, "{caller}, {table}, {id}");
            }
        }
    }
    Ok(())
}

/// A project whose subscription is unpaid stores and reads no telemetry, whichever route it asks:
/// each answers 402, and nothing is asked of ClickHouse.
#[tokio::test]
async fn a_project_that_has_not_paid_is_refused_by_every_kind_of_route() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[json!({"_id": "row-1"})]))).await?;
    let resolver = resolver();
    resolver.add_project(ProjectAuthState {
        project_id: TEST_TENANT_ID.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: true,
        requires_sso: false,
    });
    let bearer = member_session(&resolver, vec![grant("ProjectOwner", &[])])?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
    let callers = Arc::new(AuthenticatedCallers::new(
        resolver,
        Arc::new(PgResourceScopeStore::new(no_database()?)),
    ));
    let state = AnalyticsApiState::new(client, callers).with_billing_enabled(true);
    let router = analytics_router(Arc::new(state));
    let person = [
        ("authorization", bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    let log = json!({ "data": { "body": "a line", "time": "2026-12-14T00:00:00.000Z" } });
    let average = json!({ "aggregateBy": {
        "query": { "name": "cpu" },
        "aggregationType": "Avg",
        "aggregateColumnName": "value",
        "aggregationTimestampColumnName": "time",
        "startTimestamp": "2026-12-14T00:00:00.000Z",
        "endTimestamp": "2026-12-14T01:00:00.000Z",
        "limit": 10,
        "skip": 0,
    } });
    let any = || Some(json!({}));
    for (method, path, body) in [
        (Method::POST, "/logs", Some(log)),
        (Method::POST, "/logs/get-list", any()),
        (Method::POST, "/metrics/aggregate", Some(average)),
        (Method::POST, "/telemetry/logs/export", any()),
        (Method::POST, "/telemetry/traces/histogram", any()),
        (Method::POST, "/telemetry/profiles/flamegraph", any()),
        (Method::POST, "/telemetry/llm/usage", any()),
        (Method::POST, "/telemetry/rum/session-replay/list", any()),
        (
            Method::POST,
            "/telemetry/rum/product-analytics/event-names",
            any(),
        ),
        (Method::POST, "/telemetry-exception/list-stats", any()),
        (Method::POST, "/network-traffic/summary", any()),
        (Method::GET, "/prometheus/api/v1/query?query=up", None),
        (
            Method::GET,
            "/loki/loki/api/v1/query_range?query=%7Bapp%3D%22shop%22%7D",
            None,
        ),
    ] {
        let (status, answer) = send_json(&router, method, path, &person, body).await?;
        assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{path}: {answer}");
    }
    assert_eq!(mock.request_count(), 0);
    Ok(())
}

#[test]
fn billing_check_fails_closed_when_plan_is_unknown_on_unpaid_locked_tables() -> TestResult {
    let logs = find_ch_table("LogItemV3").ok_or("LogItemV3 missing")?;
    assert!(!logs.allow_access_if_subscription_is_unpaid);

    // Unknown plan (None) on a table with allow_access_if_subscription_is_unpaid = false must
    // fail closed when billing is enabled, even when the table has no non-Free required plan.
    let err =
        check_table_billing_permissions(true, false, true, None, false, logs, OperationKind::Read)
            .err()
            .ok_or("expected fail-closed NotAuthorized for unknown plan")?;
    assert!(
        matches!(err, ScopeError::NotAuthorized(ref msg) if msg == PLAN_UNKNOWN_MESSAGE),
        "unexpected error: {err:?}"
    );

    // Multi-tenant read: a project whose plan lookup failed (`(None, false)`) is skipped while
    // a paid project survives, and an unpaid project is skipped too.
    let mut caller = CallerContext {
        is_billing_enabled: true,
        is_multi_tenant_query: true,
        user_id: Some("user-1".into()),
        allowed_project_ids: vec![
            "proj-paid".into(),
            "proj-unknown".into(),
            "proj-unpaid".into(),
        ],
        permissions: BTreeSet::from(["ProjectOwner".into()]),
        ..CallerContext::default()
    };
    caller
        .project_plans
        .insert("proj-paid".into(), (Some(PlanType::Growth), false));
    caller
        .project_plans
        .insert("proj-unknown".into(), (None, false));
    caller
        .project_plans
        .insert("proj-unpaid".into(), (Some(PlanType::Growth), true));
    let mut query = Map::new();
    authorize_and_scope_query(&caller, logs, OperationKind::Read, &mut query, &[])?;
    assert_eq!(
        query.get("projectId"),
        Some(&json!({ "_type": "Includes", "value": ["proj-paid"] }))
    );

    // If every project is unpaid or unknown-plan, the multi-tenant read is refused.
    caller.allowed_project_ids = vec!["proj-unknown".into(), "proj-unpaid".into()];
    let mut query2 = Map::new();
    let err = authorize_and_scope_query(&caller, logs, OperationKind::Read, &mut query2, &[])
        .err()
        .ok_or("expected multi-tenant refusal when all projects fail billing check")?;
    assert!(matches!(err, ScopeError::NotAuthorized(_)), "{err:?}");
    Ok(())
}
