//! What the option editor asks while a dropdown custom field is edited
//! (#14411, #14518): `GET` or `POST /api/<field route>/:id/option-usage`, as
//! Node's `CustomFieldDefinitionAPI` answered it, on a live PostgreSQL. How
//! many of the project's records hold each value of the field, counted on
//! the records themselves, the most held first; which fields of other
//! resources copy it, each resource's in the order Node reads them; and only
//! for whoever may edit the project's fields of that kind.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use chrono::{DateTime, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Res<T> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
const SIZE: &str = "cf000000-0000-4000-8000-000000000001";
const TIER: &str = "cf000000-0000-4000-8000-000000000002";
const NOTES: &str = "cf000000-0000-4000-8000-000000000003";
const GONE: &str = "cf000000-0000-4000-8000-000000000004";
const NAMELESS: &str = "cf000000-0000-4000-8000-000000000005";
const THEIRS: &str = "cf000000-0000-4000-8000-000000000006";
const MISSING: &str = "cf000000-0000-4000-8000-000000000099";

const NOT_FOUND: &str = "Custom field not found.";
const MAY_NOT_READ: &str = "You do not have permission to read team custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Settings Admin, Settings Member, Settings Viewer, Read Team Custom Field.";
const MAY_NOT_EDIT: &str = "You do not have permission to update team custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Edit Team Custom Field.";
const EDITING_IS_BLOCKED: &str = "You are not authorized to update Team Custom Field because Edit Team Custom Field is in the \"Ops\" team's permission block list.";

fn id(raw: &str) -> Result<Uuid, uuid::Error> {
    Uuid::parse_str(raw)
}

fn time(raw: &str) -> Res<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(raw)?.with_timezone(&Utc))
}

/// The two projects, as `ProjectService` keeps them.
async fn projects(pool: &PgPool) -> TestResult {
    for (project, name) in [(PROJECT, "Acme"), (OTHER_PROJECT, "Other Co")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, $2, $3, 1)"#,
        )
        .bind(id(project)?)
        .bind(name)
        .bind(format!(
            "{}-{project}",
            name.to_lowercase().replace(' ', "-")
        ))
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// A custom field of `table` as its definition service keeps one: copying
/// the monitor field `copies`, at `sort_order` in an ordered list, made
/// `created` and maybe deleted since.
struct Field<'a> {
    table: &'a str,
    id: Option<&'a str>,
    project: &'a str,
    name: &'a str,
    kind: &'a str,
    copies: Option<&'a str>,
    sort_order: Option<i32>,
    created: &'a str,
    deleted: bool,
}

impl<'a> Field<'a> {
    fn new(table: &'a str, name: &'a str, kind: &'a str) -> Self {
        Self {
            table,
            id: None,
            project: PROJECT,
            name,
            kind,
            copies: None,
            sort_order: None,
            created: "2026-01-01T00:00:00Z",
            deleted: false,
        }
    }

    fn copying(table: &'a str, name: &'a str, copies: &'a str, created: &'a str) -> Self {
        Self {
            copies: Some(copies),
            created,
            ..Self::new(table, name, "Dropdown")
        }
    }

    async fn insert(self, pool: &PgPool) -> TestResult {
        let ordered = if self.table == "IncidentCustomField" {
            r#", "sortOrder""#
        } else {
            ""
        };
        let ordered_value = if ordered.is_empty() { "" } else { ", $8" };
        let mut query = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "name", "customFieldType",
               "mapFromResourceType", "mapFromCustomFieldName", "version", "createdAt",
               "deletedAt"{ordered})
               VALUES (COALESCE($1, gen_random_uuid()), $2, $3, $4,
               CASE WHEN $5::text IS NOT NULL THEN 'Monitor' END, $5, 1, $6,
               CASE WHEN $7 THEN now() END{ordered_value})"#,
            table = self.table,
        )))
        .bind(self.id.map(id).transpose()?)
        .bind(id(self.project)?)
        .bind(self.name)
        .bind(self.kind)
        .bind(self.copies)
        .bind(time(self.created)?)
        .bind(self.deleted);
        if !ordered.is_empty() {
            query = query.bind(self.sort_order);
        }
        query.execute(pool).await?;
        Ok(())
    }
}

/// A team of `project` holding `custom_fields`, as `TeamService` keeps one.
async fn team(pool: &PgPool, project: &str, custom_fields: Value, deleted: bool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Team" ("projectId", "name", "slug", "customFields", "version",
           "deletedAt") VALUES ($1, 'Team', $2, $3, 1, CASE WHEN $4 THEN now() END)"#,
    )
    .bind(id(project)?)
    .bind(format!("team-{}", Uuid::new_v4()))
    .bind(custom_fields)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

/// The fields and the records whose values they count.
async fn seed(pool: &PgPool) -> TestResult {
    projects(pool).await?;
    Field {
        id: Some(SIZE),
        ..Field::new("TeamCustomField", "Size", "Dropdown")
    }
    .insert(pool)
    .await?;
    Field {
        id: Some(GONE),
        deleted: true,
        ..Field::new("TeamCustomField", "Gone", "Dropdown")
    }
    .insert(pool)
    .await?;
    Field {
        id: Some(NAMELESS),
        ..Field::new("TeamCustomField", "", "Dropdown")
    }
    .insert(pool)
    .await?;
    Field {
        id: Some(THEIRS),
        project: OTHER_PROJECT,
        ..Field::new("TeamCustomField", "Size", "Dropdown")
    }
    .insert(pool)
    .await?;
    for (project, custom_fields, deleted) in [
        (PROJECT, json!({ "Size": "Large" }), false),
        // A list holds each value once, whatever it holds besides.
        (
            PROJECT,
            json!({ "Size": ["Large", "Small", "Large", { "no": 1 }] }),
            false,
        ),
        (PROJECT, json!({ "Size": "Medium" }), false),
        (PROJECT, json!({ "Size": 3 }), false),
        // A value that is no longer one of the options is counted too.
        (PROJECT, json!({ "Size": "Old" }), false),
        (PROJECT, json!({ "Size": "" }), false),
        (PROJECT, json!({ "Size": null }), false),
        (PROJECT, json!({ "Other": "Large" }), false),
        (PROJECT, json!(["not", "a", "bag"]), false),
        (PROJECT, json!({ "Size": "Large" }), true),
        (OTHER_PROJECT, json!({ "Size": "Large" }), false),
    ] {
        team(pool, project, custom_fields, deleted).await?;
    }

    Field {
        id: Some(TIER),
        ..Field::new("MonitorCustomField", "Tier", "MultiSelectDropdown")
    }
    .insert(pool)
    .await?;
    Field {
        id: Some(NOTES),
        ..Field::new("MonitorCustomField", "Notes", "Text")
    }
    .insert(pool)
    .await?;
    for field in [
        Field::copying(
            "AlertCustomField",
            "Alert tier",
            "Tier",
            "2026-01-01T00:00:00Z",
        ),
        Field::copying(
            "AlertCustomField",
            "Alert tier too",
            "Tier",
            "2026-01-03T00:00:00Z",
        ),
        // An incident's fields are a list kept in order, read in it, the
        // oldest first where two share a place.
        Field {
            sort_order: Some(2),
            ..Field::copying(
                "IncidentCustomField",
                "Second",
                "Tier",
                "2026-01-05T00:00:00Z",
            )
        },
        Field {
            sort_order: Some(1),
            ..Field::copying(
                "IncidentCustomField",
                "First",
                "Tier",
                "2026-01-02T00:00:00Z",
            )
        },
        Field {
            sort_order: Some(3),
            ..Field::copying(
                "IncidentCustomField",
                "Tied later",
                "Tier",
                "2026-01-04T00:00:00Z",
            )
        },
        Field {
            sort_order: Some(3),
            ..Field::copying(
                "IncidentCustomField",
                "Tied",
                "Tier",
                "2026-01-03T00:00:00Z",
            )
        },
        Field {
            sort_order: Some(4),
            deleted: true,
            ..Field::copying(
                "IncidentCustomField",
                "Deleted",
                "Tier",
                "2026-01-01T00:00:00Z",
            )
        },
        Field {
            sort_order: Some(5),
            project: OTHER_PROJECT,
            ..Field::copying(
                "IncidentCustomField",
                "Theirs",
                "Tier",
                "2026-01-01T00:00:00Z",
            )
        },
        Field {
            sort_order: Some(6),
            ..Field::copying(
                "IncidentCustomField",
                "Of notes",
                "Notes",
                "2026-01-01T00:00:00Z",
            )
        },
        Field::copying(
            "ScheduledMaintenanceCustomField",
            "Window tier",
            "Tier",
            "2026-01-01T00:00:00Z",
        ),
        Field::copying(
            "ScheduledMaintenanceCustomField",
            "",
            "Tier",
            "2026-01-06T00:00:00Z",
        ),
    ] {
        field.insert(pool).await?;
    }
    Ok(())
}

/// Who asks, each by the session the dashboard sends.
struct People {
    resolver: Arc<InMemoryAuthResolver>,
    jwts: HashMap<&'static str, String>,
}

impl People {
    fn new() -> Res<Self> {
        let resolver = Arc::new(InMemoryAuthResolver::new(
            "custom-field-option-usage-pg-secret",
        ));
        for project in [PROJECT, OTHER_PROJECT] {
            resolver.add_project(ProjectAuthState {
                project_id: project.to_string(),
                is_blocked: false,
                current_plan: Some(PlanType::Enterprise),
                is_subscription_unpaid: false,
                requires_sso: false,
            });
        }
        let members: [(&'static str, Vec<UserPermission>); 5] = [
            ("owner", vec![UserPermission::allow("ProjectOwner")]),
            (
                "editor",
                vec![
                    UserPermission::allow("ReadTeamCustomField"),
                    UserPermission::allow("EditTeamCustomField"),
                ],
            ),
            ("member", vec![UserPermission::allow("ProjectMember")]),
            ("writer", vec![UserPermission::allow("EditTeamCustomField")]),
            (
                "blocked",
                vec![
                    UserPermission::allow("ProjectOwner"),
                    UserPermission::block("EditTeamCustomField").with_team(PROJECT, Some("Ops")),
                ],
            ),
        ];
        let mut jwts = HashMap::new();
        for (who, permissions) in members {
            let user = Uuid::new_v4().to_string();
            resolver.set_user_global_permissions(
                user.clone(),
                UserGlobalAccessPermission {
                    project_ids: vec![PROJECT.to_string()],
                    global_permissions: vec!["User".to_string()],
                },
            );
            resolver.set_user_tenant_permissions(
                user.clone(),
                PROJECT.to_string(),
                UserTenantAccessPermission {
                    is_sso_sign_in_awaited: false,
                    permissions,
                },
                Vec::new(),
            );
            jwts.insert(who, sign(&resolver, user, false)?);
        }
        for (who, is_master_admin) in [("outsider", false), ("admin", true)] {
            jwts.insert(
                who,
                sign(&resolver, Uuid::new_v4().to_string(), is_master_admin)?,
            );
        }
        Ok(Self { resolver, jwts })
    }

    fn jwt(&self, who: &str) -> Option<&str> {
        self.jwts.get(who).map(String::as_str)
    }
}

fn sign(resolver: &InMemoryAuthResolver, user_id: String, is_master_admin: bool) -> Res<String> {
    Ok(resolver.sign_user_jwt(&UserSessionClaims {
        user_id,
        is_master_admin,
        session_id: None,
        exp: None,
    })?)
}

/// An answer: its status, its `Cache-Control` and its body.
struct Answer {
    status: StatusCode,
    cache_control: Option<String>,
    json: Value,
}

async fn ask(
    app: &axum::Router,
    method: &str,
    uri: &str,
    jwt: Option<&str>,
    project: Option<&str>,
) -> Res<Answer> {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(project) = project {
        request = request.header(HEADER_PROJECT_ID, project);
    }
    if let Some(jwt) = jwt {
        request = request.header("cookie", format!("user-token={jwt}"));
    }
    let response = app.clone().oneshot(request.body(Body::empty())?).await?;
    let status = response.status();
    let cache_control = response
        .headers()
        .get(header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let bytes = response.into_body().collect().await?.to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok(Answer {
        status,
        cache_control,
        json,
    })
}

fn usage(route: &str, field: &str) -> String {
    format!("/api/{route}/{field}/option-usage")
}

/// What a refusal says, with its status.
fn said(answer: &Answer) -> (StatusCode, Value) {
    (answer.status, answer.json["message"].clone())
}

fn refusal(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!(message))
}

#[tokio::test]
async fn a_dropdowns_option_usage_is_counted_on_its_records_for_whoever_may_edit_it() -> TestResult
{
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let people = People::new()?;
    let app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        people.resolver.clone(),
        Arc::new(PgCoreStore::new(pool.clone())),
    )));
    let size = usage("team-custom-field", SIZE);
    let counted = json!({
        "values": [
            { "value": "Large", "count": 2 },
            { "value": "3", "count": 1 },
            { "value": "Medium", "count": 1 },
            { "value": "Old", "count": 1 },
            { "value": "Small", "count": 1 },
        ],
        "copiedBy": [],
    });

    // Whoever may read and edit the project's team fields is told, by GET
    // or POST, never from a cache.
    for (method, who, uri) in [
        ("GET", "owner", size.clone()),
        ("POST", "owner", size.clone()),
        ("GET", "editor", size.clone()),
        ("POST", "editor", size.clone()),
        ("GET", "admin", size.clone()),
        (
            "GET",
            "owner",
            usage("team-custom-field", &SIZE.to_uppercase()),
        ),
    ] {
        let answer = ask(&app, method, &uri, people.jwt(who), Some(PROJECT)).await?;
        assert_eq!(
            (answer.status, &answer.json),
            (StatusCode::OK, &counted),
            "{method} {uri} by {who}"
        );
        assert_eq!(
            answer.cache_control.as_deref(),
            Some("no-store, no-cache, must-revalidate"),
            "{method} {uri} by {who}"
        );
    }

    // A monitor's field names the fields copying it: each resource's in the
    // order Node lists them, those deleted, of another project, copying
    // another field or with no name left out.
    let tier = ask(
        &app,
        "GET",
        &usage("monitor-custom-field", TIER),
        people.jwt("owner"),
        Some(PROJECT),
    )
    .await?;
    let copier = |resource: &str, name: &str| json!({ "resource": resource, "fieldName": name });
    assert_eq!(
        (tier.status, tier.json),
        (
            StatusCode::OK,
            json!({
                "values": [],
                "copiedBy": [
                    copier("Alert", "Alert tier too"),
                    copier("Alert", "Alert tier"),
                    copier("Incident", "First"),
                    copier("Incident", "Second"),
                    copier("Incident", "Tied"),
                    copier("Incident", "Tied later"),
                    copier("Scheduled Maintenance", "Window tier"),
                ],
            })
        )
    );
    // A field that is not a dropdown has no options to count or to copy.
    let notes = ask(
        &app,
        "GET",
        &usage("monitor-custom-field", NOTES),
        people.jwt("owner"),
        Some(PROJECT),
    )
    .await?;
    assert_eq!(
        (notes.status, notes.json),
        (StatusCode::OK, json!({ "values": [], "copiedBy": [] }))
    );
    // Another project's field counts that project's records, for whoever
    // may ask in it.
    let theirs = ask(
        &app,
        "GET",
        &usage("team-custom-field", THEIRS),
        people.jwt("admin"),
        Some(OTHER_PROJECT),
    )
    .await?;
    assert_eq!(
        (theirs.status, theirs.json),
        (
            StatusCode::OK,
            json!({ "values": [{ "value": "Large", "count": 1 }], "copiedBy": [] })
        )
    );

    // Who may not read the project's team fields is refused before the
    // field is looked for; who may read but not edit them is told the field
    // is not there when it is not, and refused when it is.
    let refused = [
        (
            "writer",
            size.clone(),
            StatusCode::UNPROCESSABLE_ENTITY,
            MAY_NOT_READ,
        ),
        (
            "outsider",
            size.clone(),
            StatusCode::UNPROCESSABLE_ENTITY,
            MAY_NOT_READ,
        ),
        (
            "outsider",
            usage("team-custom-field", MISSING),
            StatusCode::UNPROCESSABLE_ENTITY,
            MAY_NOT_READ,
        ),
        (
            "member",
            size.clone(),
            StatusCode::UNPROCESSABLE_ENTITY,
            MAY_NOT_EDIT,
        ),
        (
            "blocked",
            size.clone(),
            StatusCode::UNPROCESSABLE_ENTITY,
            EDITING_IS_BLOCKED,
        ),
        (
            "member",
            usage("team-custom-field", MISSING),
            StatusCode::NOT_FOUND,
            NOT_FOUND,
        ),
        (
            "member",
            usage("team-custom-field", THEIRS),
            StatusCode::NOT_FOUND,
            NOT_FOUND,
        ),
    ];
    for (who, uri, status, message) in refused {
        let answer = ask(&app, "GET", &uri, people.jwt(who), Some(PROJECT)).await?;
        assert_eq!(said(&answer), refusal(status, message), "{uri} by {who}");
    }

    // A field that is gone, has no name, is another project's or another
    // resource's is not found, even by a master admin.
    for (who, uri) in [
        ("owner", usage("team-custom-field", GONE)),
        ("owner", usage("team-custom-field", NAMELESS)),
        ("owner", usage("team-custom-field", MISSING)),
        ("owner", usage("team-custom-field", THEIRS)),
        ("owner", usage("monitor-custom-field", SIZE)),
        ("admin", usage("team-custom-field", THEIRS)),
    ] {
        let answer = ask(&app, "GET", &uri, people.jwt(who), Some(PROJECT)).await?;
        assert_eq!(
            said(&answer),
            refusal(StatusCode::NOT_FOUND, NOT_FOUND),
            "{uri} by {who}"
        );
    }

    // Nobody, no project, no field ID.
    let nobody = ask(&app, "GET", &size, None, Some(PROJECT)).await?;
    assert_eq!(
        said(&nobody),
        refusal(
            StatusCode::UNAUTHORIZED,
            "Authentication required. Please sign in to access this resource."
        )
    );
    let unscoped = ask(&app, "GET", &size, people.jwt("owner"), None).await?;
    assert_eq!(
        said(&unscoped),
        refusal(
            StatusCode::BAD_REQUEST,
            "Project ID is required. Please pass the project ID in the 'tenantid' header."
        )
    );
    let not_an_id = ask(
        &app,
        "GET",
        &usage("team-custom-field", "not-a-field"),
        None,
        Some(PROJECT),
    )
    .await?;
    assert_eq!(
        said(&not_an_id),
        refusal(
            StatusCode::BAD_REQUEST,
            r#"Invalid ID format: "not-a-field". Expected a valid UUID (e.g., "550e8400-e29b-41d4-a716-446655440000")."#
        )
    );
    Ok(())
}
