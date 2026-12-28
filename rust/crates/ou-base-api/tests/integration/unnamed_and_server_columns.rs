//! What a request does not name is never read, and what is OneUptime's to set
//! is never taken from a request: swept over every table the API serves,
//! through its own routes.
//!
//! A read checks the columns its select names against what the caller may
//! read, so one that names none reads the record's `_id` alone (Node's
//! `DatabaseService._findBy`); a create refuses a value for a column whose
//! create list is empty, or that is for a role the caller does not hold
//! (`ColumnPermission.checkDataColumnPermissions`).

use axum::body::Body;
use axum::Router;
use http::{header, request, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::router::TABLES_WITHOUT_ROUTES;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::metadata::{
    is_replaced_on_create, is_server_owned_on_create, SYSTEM_SERVER_OWNED_COLUMNS,
};
use ou_db_pg::rbac::{
    answer_of_create, answer_of_create_to_administrator, effective_column_permissions,
    effective_relation_permissions,
};
use ou_db_pg::{
    DatabaseRequestType, InMemoryPgExecutor, PgRow, PgServiceConfig, PlanType,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission, LAST_MODIFIED_COLUMNS,
};
use ou_schema_ir::{find_pg_table, pg_tables, PgColumnDescriptor, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
const MEMBER: &str = "55555555-5555-4555-8555-555555555555";
const RECORD: &str = "66666666-6666-4666-8666-666666666666";
/// The instance's master key, and the server admin it acts as.
const MASTER_KEY: &str = "77777777-7777-4777-8777-777777777777";
const ADMIN: &str = "88888888-8888-4888-8888-888888888888";
/// What every text column of a seeded record holds: no answer may hold it.
const KEPT: &str = "kept-back-from-whoever-asks";

/// The server over `exec`, where `MEMBER` signs in with `user-token` and
/// belongs to `PROJECT` alone, holding `permissions`.
async fn server(
    exec: &Arc<InMemoryPgExecutor>,
    permissions: Vec<UserPermission>,
) -> Result<(Router, String), Box<dyn std::error::Error>> {
    let resolver = InMemoryAuthResolver::new("unnamed-columns-secret");
    for project in [PROJECT, OTHER_PROJECT] {
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    resolver.set_user_global_permissions(
        MEMBER,
        UserGlobalAccessPermission {
            project_ids: vec![PROJECT.to_string()],
            global_permissions: ["Public", "User", "CurrentUser"].map(String::from).to_vec(),
        },
    );
    resolver.set_user_tenant_permissions(
        MEMBER,
        PROJECT,
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_master_api_key(Uuid::parse_str(MASTER_KEY)?, Some(ADMIN.to_string()));
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: MEMBER.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let router = BaseApiRouter::build(BaseApiConfig {
        executor: exec.clone(),
        auth_resolver: Arc::new(resolver),
        service_config: PgServiceConfig::default(),
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    Ok((router, token))
}

/// A request as `token`'s session in `project`, or with no credential.
async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    signed_in: Option<(&str, &str)>,
    body: Option<Value>,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some((token, project)) = signed_in {
        request = request
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header("tenantid", project);
    }
    answered(app, request, body).await
}

/// What the server answers `request` with `body`.
async fn answered(
    app: &Router,
    request: request::Builder,
    body: Option<Value>,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let body = match body {
        Some(body) => Body::from(serde_json::to_vec(&body)?),
        None => Body::empty(),
    };
    let answer = app.clone().oneshot(request.body(body)?).await?;
    let status = answer.status();
    let bytes = answer.into_body().collect().await?.to_bytes();
    Ok((status, String::from_utf8(bytes.to_vec())?))
}

/// The path the API serves `table`'s CRUD routes under, `None` for a table it serves none of:
/// one with no CRUD path, or one of [`TABLES_WITHOUT_ROUTES`], whose rows OneUptime alone writes
/// (the sessions people and readers sign in with, a license's access links), as Node served none.
fn crud_path(table: &PgTableDescriptor) -> Option<String> {
    if TABLES_WITHOUT_ROUTES.contains(&table.table_name) {
        return None;
    }
    table.crud_api_path.map(|path| format!("/api{path}"))
}

/// A record of `table` in `PROJECT`, of `MEMBER`'s, whose text columns all
/// hold `KEPT`.
fn record_of(table: &PgTableDescriptor) -> Map<String, Value> {
    let mut row: Map<String, Value> = table
        .columns()
        .iter()
        .filter(|column| !matches!(column.sql_type, "uuid" | "bytea"))
        .map(|column| (column.name.to_string(), json!(KEPT)))
        .collect();
    row.insert("_id".to_string(), json!(RECORD));
    row.insert("deletedAt".to_string(), Value::Null);
    for (column, id) in [("projectId", PROJECT), ("userId", MEMBER)] {
        if table.columns().iter().any(|c| c.name == column) {
            row.insert(column.to_string(), json!(id));
        }
    }
    if table.tenant_column == Some("_id") {
        row.insert("_id".to_string(), json!(PROJECT));
    }
    if table.table_name == "User" {
        row.insert("_id".to_string(), json!(MEMBER));
    }
    row
}

/// Every way to ask a list, or one record, without naming a column to read.
fn bodies_that_name_nothing(table: &PgTableDescriptor) -> Vec<Option<Value>> {
    let unreadable: Option<&str> = table
        .columns()
        .iter()
        .find(|c| effective_column_permissions(table, c, DatabaseRequestType::Read).is_empty())
        .map(|c| c.name);
    let mut bodies = vec![
        None,
        Some(json!({})),
        Some(json!({ "select": {} })),
        Some(json!({ "select": null })),
        Some(json!({ "select": { "_id": false } })),
        // Columns no model has any more are answered as null, and name nothing.
        Some(json!({ "select": { "deletedByUserId": true } })),
    ];
    if let Some(column) = unreadable {
        // Asked to leave out what its caller may not read, of which there is
        // nothing else.
        bodies.push(Some(json!({
            "select": { column: true },
            "readableColumnsOnly": true,
        })));
    }
    bodies
}

fn assert_holds_only_ids(answer: &str, asked: &str) {
    assert!(!answer.contains(KEPT), "{asked} answered {answer}");
}

#[tokio::test]
async fn a_read_that_names_no_column_reads_the_id_alone() -> TestResult {
    let exec = Arc::new(InMemoryPgExecutor::new());
    for table in pg_tables() {
        exec.seed_row(table.table_name, record_of(table));
    }
    let mut answered = BTreeSet::new();
    for role in ["Viewer", "ProjectOwner"] {
        let (app, token) = server(&exec, vec![UserPermission::allow(role)]).await?;
        for table in pg_tables() {
            let Some(path) = crud_path(table) else {
                continue;
            };
            let id = record_of(table)["_id"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            for body in bodies_that_name_nothing(table) {
                let reads = [
                    format!("{path}/get-list"),
                    format!("{path}/{id}/get-item"),
                    format!("{path}/get-list?output-type=csv"),
                ];
                for uri in reads {
                    let method = if body.is_some() {
                        Method::POST
                    } else {
                        Method::GET
                    };
                    let signed_in = Some((token.as_str(), PROJECT));
                    let (status, answer) =
                        send(&app, method, &uri, signed_in, body.clone()).await?;
                    assert_holds_only_ids(&answer, &format!("{role} {uri} {body:?}"));
                    if status == StatusCode::OK && answer.contains(&id) {
                        answered.insert(table.table_name);
                    }
                }
            }
        }
    }
    // The sweep reached the tables that hold credentials, and was answered.
    for table in [
        "ProjectSMTPConfig",
        "ProjectCallSMSConfig",
        "WorkspaceProjectAuthToken",
        "Probe",
        "LlmProvider",
        "StatusPagePrivateUser",
        "MonitorSecret",
        "User",
    ] {
        assert!(answered.contains(table), "{table} was not read");
    }
    assert!(answered.len() > 300, "{} tables read", answered.len());
    Ok(())
}

/// The sign-up page reads a reseller's name without a session; nothing else
/// of the reseller, or of any other table, is read that way by naming nothing.
/// Outside a project nothing is left out of what is asked for either: a column
/// nobody may read is refused (Node's `withoutUnreadableColumns`).
#[tokio::test]
async fn somebody_not_signed_in_reads_only_what_they_name() -> TestResult {
    let exec = Arc::new(InMemoryPgExecutor::new());
    for table in pg_tables() {
        exec.seed_row(table.table_name, record_of(table));
    }
    let (app, _) = server(&exec, Vec::new()).await?;
    let mut reseller = Vec::new();
    for table in pg_tables() {
        let Some(path) = crud_path(table) else {
            continue;
        };
        for body in bodies_that_name_nothing(table) {
            let method = if body.is_some() {
                Method::POST
            } else {
                Method::GET
            };
            let uri = format!("{path}/get-list");
            let (status, answer) = send(&app, method, &uri, None, body.clone()).await?;
            assert_holds_only_ids(&answer, &format!("{uri} {body:?}"));
            if table.table_name == "Reseller" {
                let names_one = body.is_some_and(|body| body.get("readableColumnsOnly").is_some());
                reseller.push((names_one, status));
            }
        }
    }
    let expected = [false, false, false, false, false, false, true].map(|names_one| {
        let status = if names_one {
            StatusCode::UNAUTHORIZED
        } else {
            StatusCode::OK
        };
        (names_one, status)
    });
    assert_eq!(reseller, expected);
    Ok(())
}

/// A value of a kind a column of `sql_type` might hold. An id is sent as `null`: the records a
/// create names are held to its project before its columns are, as Node's services asked them
/// before its column check, and `null` names none - it is still a value the column refuses.
fn value_for(sql_type: &str) -> Value {
    match sql_type {
        "boolean" | "bool" => json!(true),
        "uuid" => Value::Null,
        "jsonb" | "json" => json!({ "a": 1 }),
        "timestamptz" | "date" => json!("2026-12-17T00:00:00.000Z"),
        kind if kind.contains("int") || kind.contains("numeric") || kind.contains("double") => {
            json!(987_654)
        }
        _ => json!("sent by a request"),
    }
}

/// Columns nobody may read that OneUptime fills in, and whose value a create leaves out all the
/// same: clients send a project's id with every create, and the others say what is sent is
/// replaced.
const LEFT_OUT_ALL_THE_SAME: [(&str, &str); 4] = [
    ("File", "projectId"),
    ("Form", "shareKey"),
    ("LlmProvider", "hasAdditionalParams"),
    ("PacketCapture", "name"),
];

/// Whether a create goes on without the value it is sent for a column only the server sets: one
/// its caller may read, as a record read and sent back whole carries it. One nobody may read is
/// refused, but for what every record carries.
fn is_left_out(table: &PgTableDescriptor, column: &PgColumnDescriptor) -> bool {
    let readers = effective_column_permissions(table, column, DatabaseRequestType::Read);
    let is_made_up = column.computed
        && readers.is_empty()
        && column.server_owned != Some("always")
        && !SYSTEM_SERVER_OWNED_COLUMNS.contains(&column.name)
        && !LEFT_OUT_ALL_THE_SAME.contains(&(table.table_name, column.name));
    is_server_owned_on_create(column) && !is_made_up
}

#[tokio::test]
async fn a_create_takes_no_value_for_a_column_only_the_server_sets() -> TestResult {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let everything = [
        "ProjectOwner",
        "ProjectAdmin",
        "ProjectMember",
        "SettingsAdmin",
        "RunbookAdmin",
    ];
    let (app, token) = server(&exec, everything.map(UserPermission::allow).to_vec()).await?;
    let mut refused = BTreeSet::new();
    for table in pg_tables() {
        let Some(path) = crud_path(table) else {
            continue;
        };
        let lists = table.create_permissions();
        let may_create = lists
            .iter()
            .any(|p| everything.contains(p) || ["User", "CurrentUser"].contains(p));
        if !may_create {
            continue;
        }
        for column in table.columns() {
            let may_set = effective_column_permissions(table, column, DatabaseRequestType::Create);
            let is_left_out = is_left_out(table, column)
                || is_replaced_on_create(table.table_name, column)
                || table.tenant_column == Some(column.name);
            if !may_set.is_empty() || is_left_out {
                continue;
            }
            let body = json!({ "data": { column.name: value_for(column.sql_type) } });
            let signed_in = Some((token.as_str(), PROJECT));
            let (status, answer) = send(&app, Method::POST, &path, signed_in, Some(body)).await?;
            let asked = format!("{path} {}: {answer}", column.name);
            assert_eq!(status, StatusCode::BAD_REQUEST, "{asked}");
            let words = format!(
                "User is not allowed to create on {} column of {}. No permission allows it: the column is set by the server, not by a request.",
                column.name, table.singular_name
            );
            assert!(answer.contains(&words), "{asked}");
            refused.insert((table.table_name, column.name));
        }
        assert!(exec.all_rows(table.table_name).is_empty(), "{path}");
    }
    for expected in [
        ("Project", "smsOrCallCurrentBalanceInUSDCents"),
        ("Project", "aiCurrentBalanceInUSDCents"),
        ("Project", "discountPercent"),
        ("Project", "trialEndsAt"),
        ("Project", "paymentProviderCustomerId"),
        ("Project", "paymentProviderSubscriptionStatus"),
        ("Project", "gitHubAppInstallationId"),
        ("UserSMS", "isVerified"),
        ("UserCall", "isVerified"),
        ("UserEmail", "isVerified"),
        ("UserPush", "isVerified"),
        ("UserWebAuthn", "isPasskey"),
        ("Runner", "canRunAiCommands"),
        ("LlmProvider", "isGlobalLlm"),
        ("Probe", "isGlobalProbe"),
        ("StatusPageDomain", "isCnameVerified"),
        ("StatusPageDomain", "cnameVerificationToken"),
        ("StatusPageSubscriber", "unsubscribeToken"),
        ("StatusPage", "masterPasswordSalt"),
        ("ApiKey", "apiKey"),
        ("UserSMS", "verificationCode"),
        ("Workflow", "webhookSecretKeyHash"),
    ] {
        assert!(refused.contains(&expected), "{expected:?} was not asked");
    }
    assert!(refused.len() > 900, "{} columns asked", refused.len());
    Ok(())
}

/// What a create answers holds no column nobody may read, whatever its record holds, but for the
/// keys OneUptime makes and answers once, to the create (#17081).
#[test]
fn the_answer_of_a_create_holds_no_column_nobody_may_read() {
    let read = DatabaseRequestType::Read;
    let mut unreadable = Vec::new();
    let mut taken_out = BTreeSet::new();
    for table in pg_tables() {
        let columns = table.columns().iter().map(|column| column.name);
        let relations = table
            .relations()
            .iter()
            .map(|relation| relation.property_name);
        let record: Map<String, Value> = columns
            .chain(relations)
            .chain(["of a hook's own"])
            .map(|name| (name.to_string(), json!(KEPT)))
            .collect();
        let answer = answer_of_create(table, record);
        assert!(answer.contains_key("of a hook's own"));
        let readers_of_columns = table.columns().iter().map(|column| {
            (
                column.name,
                effective_column_permissions(table, column, read),
            )
        });
        let readers_of_relations = table.relations().iter().map(|relation| {
            let readers = effective_relation_permissions(table, relation, read);
            (relation.property_name, readers)
        });
        for (name, readers) in readers_of_columns.chain(readers_of_relations) {
            let is_answered = answer.contains_key(name);
            if !readers.is_empty() {
                assert!(is_answered, "{}.{name}", table.table_name);
            } else if !is_answered {
                taken_out.insert((table.table_name, name));
            } else if name != "_id" {
                unreadable.push((table.table_name, name));
            }
        }
    }
    unreadable.sort_unstable();
    assert_eq!(
        unreadable,
        [
            ("ApiKey", "apiKey"),
            ("ProjectSCIM", "bearerToken"),
            ("SecurityBlocklistFeed", "secret"),
            ("StatusPageSCIM", "bearerToken"),
        ]
    );
    for secret in [
        ("StatusPageSubscriber", "unsubscribeToken"),
        ("StatusPageSubscriber", "subscriptionConfirmationToken"),
        ("StatusPageSubscriber", "slackIncomingWebhookUrl"),
        ("StatusPagePrivateUser", "resetPasswordToken"),
        ("ProjectSMTPConfig", "password"),
        ("ProjectCallSMSConfig", "providerSecrets"),
        ("CodeRepository", "secretToken"),
    ] {
        assert!(taken_out.contains(&secret), "{secret:?} is answered");
    }
}

/// An administrator of the installation is also answered every switch, and what a record holds
/// that only administrators create (#20030), but no secret and no code or salt OneUptime made.
#[test]
fn an_administrator_is_answered_what_only_they_may_read_but_no_secret() {
    let mut besides = BTreeSet::new();
    for table in pg_tables() {
        let columns = table.columns().iter().map(|column| column.name);
        let record: Map<String, Value> = columns
            .map(|name| (name.to_string(), json!(KEPT)))
            .collect();
        let to_others = answer_of_create(table, record.clone());
        let answer = answer_of_create_to_administrator(table, record);
        for column in table.columns() {
            let is_answered = answer.contains_key(column.name);
            if to_others.contains_key(column.name) {
                assert!(is_answered, "{}.{}", table.table_name, column.name);
            } else if is_answered {
                let is_secret = column.is_kept_secret();
                assert!(!is_secret, "{}.{}", table.table_name, column.name);
                besides.insert((table.table_name, column.name));
            }
        }
    }
    for theirs in [
        ("AIAgent", "isGlobalAIAgent"),
        ("GlobalOIDC", "clientId"),
        ("GlobalSSO", "createdAt"),
        ("GlobalSSO", "name"),
        ("LlmProvider", "isGlobalLlm"),
        ("Probe", "isGlobalProbe"),
        ("ResellerPlan", "name"),
    ] {
        assert!(besides.contains(&theirs), "{theirs:?} is left out");
    }
    for nobodys in [
        ("GlobalOIDC", "clientSecret"),
        ("StatusPageDomain", "cnameVerificationToken"),
        ("User", "passwordSalt"),
        ("UserSMS", "verificationCode"),
        ("WorkflowVariable", "content"),
    ] {
        assert!(!besides.contains(&nobodys), "{nobodys:?} is answered");
    }
}

/// Whether a field says who did something to a record, or when they turned one of its switches:
/// `createdByUserId`, `archivedByUser`, `lastModifiedAt`.
fn says_who(field: &str) -> bool {
    field.trim_end_matches("Id").ends_with("ByUser")
        || field.starts_with("createdByActor")
        || field.starts_with("lastModified")
        || ["archivedAt", "markedAsResolvedAt", "markedAsArchivedAt"].contains(&field)
}

/// A column of words that takes any, and is kept as it is sent.
fn takes_any_words(column: &PgColumnDescriptor) -> bool {
    matches!(column.column_type, Some("Text" | "Long Text" | "Name"))
        && column.allowed_values().is_empty()
        && !says_who(column.name)
        && !(column.encrypted || column.hashed || column.unique)
}

/// A record goes on naming whoever created it, archived it or answered it, whoever says
/// otherwise: the instance's master key too. Beside a change such a field is left out, and
/// alone it is refused, by its name (Node's `decideUserAttributionOnUpdate`).
#[tokio::test]
async fn nobody_changes_who_did_something_to_a_record() -> TestResult {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let owner = vec![UserPermission::allow("ProjectOwner")];
    let (app, token) = server(&exec, owner).await?;
    let mut changed = 0;
    for table in pg_tables() {
        let Some(path) = crud_path(table) else {
            continue;
        };
        let fields = table.field_order().iter().copied();
        let said: Vec<&str> = fields.filter(|field| says_who(field)).collect();
        let mut record = PgRow::new();
        for column in table.columns() {
            let stands = match column.name {
                "_id" if table.tenant_column == Some("_id") => json!(PROJECT),
                "_id" => json!(RECORD),
                "projectId" => json!(PROJECT),
                "userId" => json!(MEMBER),
                "createdByActorType" => json!("User"),
                name if says_who(name) && column.sql_type == "uuid" => json!(MEMBER),
                _ => Value::Null,
            };
            record.insert(column.name.to_string(), stands);
        }
        let uri = format!("{path}/{}", record["_id"].as_str().ok_or("no ID")?);
        exec.seed_row(table.table_name, record.clone());

        let somebody_else = |field: &&str| ((*field).to_string(), json!(OTHER_PROJECT));
        let mut sent: PgRow = said.iter().map(somebody_else).collect();
        let master_key = || {
            Request::builder()
                .method(Method::PUT)
                .uri(&uri)
                .header("apikey", MASTER_KEY)
        };
        let alone = Some(json!({ "data": sent }));
        let (status, answer) = answered(&app, master_key(), alone).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {answer}");
        let words = format!(
            "{} are recorded by OneUptime and cannot be changed.",
            said.join(", ")
        );
        assert!(answer.contains(&words), "{uri}: {answer}");
        assert_eq!(exec.all_rows(table.table_name), [record.clone()], "{uri}");

        let Some(column) = table
            .columns()
            .iter()
            .find(|column| takes_any_words(column))
        else {
            continue;
        };
        sent.insert(column.name.to_string(), json!("Changed"));
        let beside = Some(json!({ "data": sent }));
        let (status, answer) = answered(&app, master_key(), beside).await?;
        assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
        let rows = exec.all_rows(table.table_name);
        let row = rows.first().ok_or("the record is gone")?;
        assert_eq!(row[column.name], json!("Changed"), "{uri}");
        for field in table.columns().iter().map(|column| column.name) {
            if says_who(field) && !LAST_MODIFIED_COLUMNS.contains(&field) {
                assert_eq!(row[field], record[field], "{uri} {field}");
            }
        }
        // The admin the key acts as changed it, and that is what it says.
        assert_eq!(
            row["lastModifiedByActorType"],
            json!("MasterAdmin"),
            "{uri}"
        );
        assert_eq!(row["lastModifiedByUserId"], json!(ADMIN), "{uri}");
        changed += 1;
    }
    assert!(changed > 450, "{changed} kinds of records changed");

    // A person's request is answered the same.
    let label = format!("/api/label/{RECORD}");
    let signed_in = Some((token.as_str(), PROJECT));
    let creator = json!({ "createdByUserId": OTHER_PROJECT });
    let sent = Some(json!({ "data": creator }));
    let (status, answer) = send(&app, Method::PUT, &label, signed_in, sent).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let words = "createdByUserId is recorded by OneUptime and cannot be changed.";
    assert!(answer.contains(words), "{answer}");
    let sent = json!({ "data": { "name": "Renamed", "createdByUserId": OTHER_PROJECT } });
    let (status, answer) = send(&app, Method::PUT, &label, signed_in, Some(sent)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let rows = exec.all_rows("Label");
    let row = rows.first().ok_or("the label is gone")?;
    assert_eq!(row["name"], json!("Renamed"));
    assert_eq!(row["createdByUserId"], json!(MEMBER));
    Ok(())
}

/// A script or a relay that sends more than OneUptime knows still gets its
/// incident: a field the record does not have is left out of a create. A read
/// that names one says which it is, in the words the Terraform provider reads.
#[tokio::test]
async fn a_field_no_record_has_is_left_out_of_a_create_and_refused_in_a_read() -> TestResult {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let (app, token) = server(&exec, vec![UserPermission::allow("ProjectOwner")]).await?;
    let signed_in = Some((token.as_str(), PROJECT));
    for (path, table) in [("/api/incident", "Incident"), ("/api/alert", "Alert")] {
        let sent = json!({ "data": { "title": "Checkout is down", "nope": "x", "source": {} } });
        let (status, answer) = send(&app, Method::POST, path, signed_in, Some(sent)).await?;
        assert_eq!(status, StatusCode::OK, "{path} {answer}");
        assert!(!answer.contains("nope"), "{path} {answer}");
        let rows = exec.all_rows(table);
        assert_eq!(rows.len(), 1, "{path}");
        assert_eq!(rows[0]["title"], json!("Checkout is down"), "{path}");
        assert!(!rows[0].contains_key("nope"), "{path} {:?}", rows[0]);

        let asked = json!({ "select": { "title": true, "nope": true } });
        let list = format!("{path}/get-list");
        let (status, answer) = send(&app, Method::POST, &list, signed_in, Some(asked)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {answer}");
        let refusal: Value = serde_json::from_str(&answer)?;
        let words = format!(
            "Invalid select clause. Cannot select on \"nope\". This column does not exist on {table}. Here are the columns you can select on instead: _id, "
        );
        let said = refusal["error"].as_str().unwrap_or_default();
        assert!(said.starts_with(&words), "{path} {answer}");
    }
    Ok(())
}

/// A filter, an order or a choice of fields written as text or as a list is refused, where it
/// was passed over and every record answered. Nothing in their place asks for nothing.
#[tokio::test]
async fn a_filter_an_order_or_a_select_that_names_no_field_is_refused() -> TestResult {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let label = json!({ "_id": RECORD, "projectId": PROJECT, "name": "Production" });
    exec.seed_row("Label", label.as_object().cloned().ok_or("row")?);
    let (app, token) = server(&exec, vec![UserPermission::allow("ProjectOwner")]).await?;
    let signed_in = Some((token.as_str(), PROJECT));
    let (list, count) = ("/api/label/get-list", "/api/label/count");
    let item = format!("/api/label/{RECORD}/get-item");
    let query = "Invalid column on Label - 0. Column does not exist.";
    let sort = "Labels have no field \"0\" to sort by.";
    let select =
        "Invalid select clause. Cannot select on \"0\". This column does not exist on Label.";
    for (path, part, words) in [
        (list, "query", query),
        (count, "query", query),
        (list, "sort", sort),
        (list, "select", select),
        (&item, "select", select),
    ] {
        for unread in [json!("name = Production"), json!(["name"])] {
            let asked = Some(json!({ part: unread }));
            let (status, answer) = send(&app, Method::POST, path, signed_in, asked).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {part} {answer}");
            let refusal: Value = serde_json::from_str(&answer)?;
            let said = refusal["error"].as_str().unwrap_or_default();
            assert!(said.starts_with(words), "{path} {part} {answer}");
        }
        for nothing in [
            json!(""),
            json!([]),
            json!({}),
            json!(5),
            json!(true),
            json!(null),
        ] {
            let asked = Some(json!({ part: nothing }));
            let (status, answer) = send(&app, Method::POST, path, signed_in, asked).await?;
            assert_eq!(status, StatusCode::OK, "{path} {part} {nothing} {answer}");
        }
    }
    Ok(())
}

/// Who may read incidents and not monitors sees which monitors an incident names, and not when they
/// were made or how often they changed (#17317).
#[tokio::test]
async fn the_times_of_a_related_record_are_for_who_may_read_it() -> TestResult {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let times = json!({
        "createdAt": "2026-03-01T08:00:00.000Z", "updatedAt": "2026-03-02T08:00:00.000Z",
        "deletedAt": null, "version": 7,
    });
    let times = times.as_object().ok_or("times")?;
    for table in ["Incident", "Monitor"] {
        let mut record = record_of(find_pg_table(table).ok_or(table)?);
        record.extend(times.clone());
        exec.seed_row(table, record);
    }
    let id = Uuid::parse_str(RECORD)?;
    exec.seed_m2m("IncidentMonitor", id, id);

    let incidents = UserPermission::allow("ReadProjectIncident");
    let monitors = UserPermission::allow("ReadProjectMonitor");
    let named = json!({ "_id": true, "name": true });
    for (permissions, may_read_monitors) in [
        (vec![incidents.clone()], false),
        (vec![incidents, monitors], true),
    ] {
        let (app, token) = server(&exec, permissions).await?;
        let signed_in = Some((token.as_str(), PROJECT));
        let mut all = named.clone();
        for time in times.keys() {
            all[time] = json!(true);
            let select = json!({ "select": { "monitors": { time: true } } });
            let path = "/api/incident/get-list";
            let (status, answer) = send(&app, Method::POST, path, signed_in, Some(select)).await?;
            if may_read_monitors {
                assert_eq!(status, StatusCode::OK, "{answer}");
                continue;
            }
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
            let words = format!(
                "You do not have permissions to read {time} of Monitor through monitors on Incident."
            );
            assert!(answer.contains(&words), "{answer}");
        }
        let readable = json!({ "select": { "monitors": all }, "readableColumnsOnly": true });
        let path = format!("/api/incident/{RECORD}/get-item");
        let (status, answer) = send(&app, Method::POST, &path, signed_in, Some(readable)).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let incident: Value = serde_json::from_str(&answer)?;
        let monitor = incident["monitors"][0].as_object().ok_or("no monitor")?;
        assert_eq!(monitor["name"], KEPT);
        for time in times.keys() {
            assert_eq!(
                monitor.contains_key(time),
                may_read_monitors,
                "{time}: {answer}"
            );
        }
    }
    Ok(())
}

/// A person's own rows - the ways to reach them, their rules and settings -
/// go into projects they belong to, and no other.
#[tokio::test]
async fn somebody_adds_their_own_rows_only_to_projects_they_are_a_member_of() -> TestResult {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let membership = json!({
        "_id": RECORD, "projectId": PROJECT, "userId": MEMBER, "hasAcceptedInvitation": true
    });
    exec.seed_row("TeamMember", membership.as_object().cloned().ok_or("row")?);
    let (app, token) = server(&exec, vec![UserPermission::allow("Viewer")]).await?;
    let rows = [
        ("/api/user-push", "UserPush"),
        ("/api/user-email", "UserEmail"),
        ("/api/user-sms", "UserSMS"),
        ("/api/user-notification-rule", "UserNotificationRule"),
        ("/api/user-notification-setting", "UserNotificationSetting"),
        (
            "/api/user-on-call-shift-reminder",
            "UserOnCallShiftReminder",
        ),
    ];
    for (path, table) in rows {
        let body = || Some(json!({ "data": { "userId": MEMBER } }));
        let elsewhere = Some((token.as_str(), OTHER_PROJECT));
        let (status, answer) = send(&app, Method::POST, path, elsewhere, body()).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path} {answer}");
        let words = "You are not authorized to access this project's data.";
        assert!(answer.contains(words), "{path} {answer}");
        assert!(exec.all_rows(table).is_empty(), "{table}");

        let own = Some((token.as_str(), PROJECT));
        let (status, answer) = send(&app, Method::POST, path, own, body()).await?;
        assert_eq!(status, StatusCode::OK, "{path} {answer}");
        assert_eq!(exec.all_rows(table).len(), 1, "{table}");
    }
    Ok(())
}
