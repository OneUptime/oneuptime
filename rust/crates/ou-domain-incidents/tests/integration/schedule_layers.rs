//! `GET /on-call-duty-policy-schedule/:id/layers` and `POST .../save-layers`, pinned to
//! Node's `OnCallDutyPolicyScheduleAPI` and `Utils/OnCall/ScheduleLayersSave.ts`: the layers
//! read as a save that changes nothing, and a save that asks each change its own permission
//! and adds only the project's members. The refusals are the Node code's own
//! (`fixtures/golden_save_layers.json`).

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::{
    InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims,
    HEADER_MCP_DELEGATION, HEADER_PROJECT_ID,
};
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_db_pg::{
    AuditEvent, InMemoryPgExecutor, PermissionScope, PgExecutor, PgService, PgServiceConfig,
    PlanType, RecordingAuditEmitter, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::schedule_math::{
    LayerConfig, RestrictionTimes, RotationInterval, RotationUnit, ScheduleLayersSaveUtil,
};
use ou_domain_incidents::state::{
    schedule_layers_state_of, IncidentsDomainState, OnCallScheduleRecord, OnCallStore,
    ProjectRecord, StoredScheduleLayer, StoredScheduleLayerUser, READ_ONLY_CREDENTIAL_MESSAGE,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Answer = Result<(StatusCode, Value), Box<dyn std::error::Error>>;

const PROJ: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJ: &str = "12121212-1212-4212-8212-121212121212";
const SCHEDULE: &str = "33333333-3333-4333-8333-333333333333";
const MISSING: &str = "00000000-0000-4000-8000-000000000000";
const LAYER_1: &str = "44444444-4444-4444-8444-444444444441";
const LAYER_2: &str = "44444444-4444-4444-8444-444444444442";
const ROW_1: &str = "66666666-6666-4666-8666-666666666601";
const ROW_2: &str = "66666666-6666-4666-8666-666666666602";
const ROW_3: &str = "66666666-6666-4666-8666-666666666603";
/// People in the layers, members of the project.
const ALICE: &str = "a1a1a1a1-a1a1-4a1a-8a1a-a1a1a1a1a1a1";
const BOB: &str = "b2b2b2b2-b2b2-4b2b-8b2b-b2b2b2b2b2b2";
const CAROL: &str = "c3c3c3c3-c3c3-4c3c-8c3c-c3c3c3c3c3c3";
/// A member of the project in no layer.
const DAVE: &str = "d4d4d4d4-d4d4-4d4d-8d4d-d4d4d4d4d4d4";
/// Someone who is not a member of the project.
const STRANGER: &str = "e5e5e5e5-e5e5-4e5e-8e5e-e5e5e5e5e5e5";
const LABEL: &str = "77777777-7777-4777-8777-777777777777";
const READ_ONLY_MCP: &str = "read-only-mcp-delegation";
/// The project's API key "Terraform": what it sends, and its ID.
const TERRAFORM_KEY: &str = "88888888-8888-4888-8888-888888888888";
const TERRAFORM_KEY_ID: &str = "99999999-9999-4999-8999-999999999999";

/// What a schedule that is not there is answered with (`${singularName} not found.`).
const NOT_FOUND: &str = "On-Call Schedule not found.";
/// `ScheduleLayersSave.CONFLICT_MESSAGE`.
const CONFLICT: &str = "Someone else changed the layers of this schedule after you opened it, so your changes were not saved. Reload to see their changes, then make yours again.";

/// Who sends a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Who {
    Anonymous,
    /// Project Owner, with no project named.
    OwnerWithoutProject,
    Owner,
    Viewer,
    /// A member of another project only.
    Outsider,
    /// Reads schedules and their layers, and edits the layers.
    LayerEditor,
    /// Reads schedules and their layers, and deletes the layers.
    LayerDeleter,
    /// Reads schedules, and may edit and delete their layers without reading them.
    BlindEditor,
    /// Reads schedules and adds to their layers.
    LayerCreator,
    /// Reads schedules, but not their layers.
    ScheduleReader,
    /// An On-Call Member of the schedules they or their teams own.
    OwnedMember,
    /// Reads all schedules, but edits/creates/deletes only owned schedules.
    OwnedWriter,
    /// Reads all schedules, but edits/creates/deletes only schedules with `LABEL`.
    LabelMember,
    /// A Project Member whose permission to delete layers is blocked for a label.
    BlockedMember,
    MasterAdmin,
    /// The owner, through an MCP client that may not write.
    ReadOnlyMcp,
    /// The project's API key "Terraform", which may do what an owner may.
    ApiKey,
}

struct World {
    app: axum::Router,
    auth: Arc<InMemoryAuthResolver>,
    state: Arc<IncidentsDomainState>,
    store: Arc<dyn OnCallStore>,
    sessions: HashMap<Who, String>,
}

/// A row of `permission` that reaches every record of the project.
fn allow(permission: &str) -> UserPermission {
    UserPermission::allow(permission)
}

async fn world() -> Result<World, Box<dyn std::error::Error>> {
    let auth = Arc::new(InMemoryAuthResolver::new("layers-test-secret"));
    for project in [PROJ, OTHER_PROJ] {
        auth.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let owned_member = UserPermission {
        scope: Some(PermissionScope::Owned),
        ..allow("OnCallMember")
    };
    let roles: Vec<(Who, &str, &str, Vec<UserPermission>)> = vec![
        (
            Who::Owner,
            "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f001",
            PROJ,
            vec![allow("ProjectOwner")],
        ),
        (
            Who::Viewer,
            "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f002",
            PROJ,
            vec![allow("Viewer")],
        ),
        (
            Who::Outsider,
            "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f003",
            OTHER_PROJ,
            vec![allow("ProjectOwner")],
        ),
        (
            Who::LayerEditor,
            "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f004",
            PROJ,
            vec![
                allow("ReadProjectOnCallDutyPolicySchedule"),
                allow("ReadOnCallDutyPolicyScheduleLayer"),
                allow("EditOnCallDutyPolicyScheduleLayer"),
            ],
        ),
        (
            Who::LayerDeleter,
            "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f005",
            PROJ,
            vec![
                allow("ReadProjectOnCallDutyPolicySchedule"),
                allow("ReadOnCallDutyPolicyScheduleLayer"),
                allow("DeleteOnCallDutyPolicyScheduleLayer"),
            ],
        ),
        (
            Who::BlindEditor,
            "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f013",
            PROJ,
            vec![
                allow("ReadProjectOnCallDutyPolicySchedule"),
                allow("EditOnCallDutyPolicyScheduleLayer"),
                allow("DeleteOnCallDutyPolicyScheduleLayer"),
            ],
        ),
        (
            Who::LayerCreator,
            "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f006",
            PROJ,
            vec![
                allow("ReadProjectOnCallDutyPolicySchedule"),
                allow("CreateOnCallDutyPolicyScheduleLayer"),
            ],
        ),
        (
            Who::ScheduleReader,
            "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f007",
            PROJ,
            vec![allow("ReadProjectOnCallDutyPolicySchedule")],
        ),
        (
            Who::OwnedMember,
            "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f008",
            PROJ,
            vec![owned_member.clone()],
        ),
        (
            Who::OwnedWriter,
            "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f011",
            PROJ,
            vec![allow("ReadProjectOnCallDutyPolicySchedule"), owned_member],
        ),
        (
            Who::LabelMember,
            "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f012",
            PROJ,
            vec![
                allow("ReadProjectOnCallDutyPolicySchedule"),
                allow("OnCallMember").with_labels([LABEL]),
            ],
        ),
        (
            Who::BlockedMember,
            "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f009",
            PROJ,
            vec![
                allow("ProjectMember"),
                UserPermission::block("DeleteOnCallDutyPolicyScheduleLayer").with_labels([LABEL]),
            ],
        ),
    ];
    let mut sessions = HashMap::new();
    for (who, user, project, permissions) in roles {
        auth.set_user_global_permissions(
            user,
            UserGlobalAccessPermission {
                project_ids: vec![project.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        auth.set_user_tenant_permissions(
            user,
            project,
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let jwt = auth.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: Some(format!("session-{user}")),
            is_master_admin: false,
            exp: None,
        })?;
        sessions.insert(who, jwt);
    }
    let owner_jwt = sessions.get(&Who::Owner).cloned().ok_or("no owner")?;
    sessions.insert(Who::OwnerWithoutProject, owner_jwt);
    let master_admin = auth.sign_user_jwt(&UserSessionClaims {
        user_id: "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f010".to_string(),
        session_id: None,
        is_master_admin: true,
        exp: None,
    })?;
    sessions.insert(Who::MasterAdmin, master_admin);
    auth.set_mcp_oauth_enabled(true);
    auth.add_mcp_token(
        READ_ONLY_MCP,
        McpDelegationClaims {
            grant_id: "grant-1".to_string(),
            client_id: "client-1".to_string(),
            client_name: "Client".to_string(),
            user_id: "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f001".to_string(),
            project_id: PROJ.to_string(),
            can_write: false,
        },
    );
    auth.add_project_api_key(
        TERRAFORM_KEY.parse()?,
        PROJ,
        TERRAFORM_KEY_ID,
        "Terraform",
        UserTenantAccessPermission {
            permissions: vec![allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    let (state, incidents, store, _dispatcher, _transcripts, clock, members) =
        ou_domain_incidents::testing::bundle(auth.clone(), "enc-secret");
    clock.set(
        Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("t0")?,
    );
    for (project, name) in [(PROJ, "Acme"), (OTHER_PROJ, "Other")] {
        incidents
            .upsert_project(ProjectRecord::new(project, name))
            .await?;
    }
    for member in [
        ALICE,
        BOB,
        CAROL,
        DAVE,
        "f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f008",
    ] {
        members.add(PROJ, member).await?;
    }
    members.add(OTHER_PROJ, STRANGER).await?;
    store.upsert_schedule(schedule()).await?;
    let app = ou_domain_incidents::build_router(Arc::clone(&state));
    Ok(World {
        app,
        auth,
        state,
        store,
        sessions,
    })
}

/// A layer of the schedule, with its people in turn order.
fn layer(id: &str, order: i32, people: &[(&str, &str)]) -> StoredScheduleLayer {
    let start = Utc
        .with_ymd_and_hms(2026, 6, 1, 0, 0, 0)
        .single()
        .unwrap_or_default();
    StoredScheduleLayer {
        id: id.to_string(),
        name: format!("Layer {order}"),
        order,
        config: LayerConfig {
            start_date_time_of_layer: start,
            hand_off_time: start,
            rotation: RotationInterval::new(RotationUnit::Day, 1),
            restriction_times: RestrictionTimes::default(),
            timezone: Some("UTC".to_string()),
        },
        layer_users: (1..)
            .zip(people)
            .map(|(turn, (row, user))| StoredScheduleLayerUser {
                id: row.to_string(),
                user_id: user.to_string(),
                order: turn,
            })
            .collect(),
        holiday_calendar_id: None,
    }
}

/// The schedule: Alice then Bob in its first layer, Carol in its second.
fn schedule() -> OnCallScheduleRecord {
    OnCallScheduleRecord {
        id: SCHEDULE.to_string(),
        project_id: PROJ.to_string(),
        name: "Primary".to_string(),
        timezone: Some("UTC".to_string()),
        layers: vec![
            layer(LAYER_1, 1, &[(ROW_1, ALICE), (ROW_2, BOB)]),
            layer(LAYER_2, 2, &[(ROW_3, CAROL)]),
        ],
        owner_team_ids: Vec::new(),
        covers_only_active_hours: false,
        roster_off_hours_until: None,
        ..OnCallScheduleRecord::default()
    }
}

/// The layers of [`schedule`] and their people as Node's tables hold them.
fn layer_rows() -> Vec<(&'static str, Value)> {
    let mut rows = Vec::new();
    for layer in schedule().layers {
        for person in &layer.layer_users {
            let row = json!({
                "_id": person.id, "projectId": PROJ, "onCallDutyPolicyScheduleId": SCHEDULE,
                "onCallDutyPolicyScheduleLayerId": layer.id, "userId": person.user_id,
                "order": person.order,
            });
            rows.push(("OnCallDutyPolicyScheduleLayerUser", row));
        }
        let row = json!({
            "_id": layer.id, "projectId": PROJ, "onCallDutyPolicyScheduleId": SCHEDULE,
            "name": layer.name, "order": layer.order,
        });
        rows.push(("OnCallDutyPolicyScheduleLayer", row));
    }
    rows
}

/// A person of a save: someone in the layer by their row, or someone added.
fn person(row: Option<&str>, user: &str) -> Value {
    match row {
        Some(row) => json!({ "layerUserId": row, "userId": user }),
        None => json!({ "userId": user }),
    }
}

/// A save of `layers` (each with its people), deleting `deleted`, made to `version`.
fn save(version: &str, layers: &[(&str, Vec<Value>)], deleted: &[&str]) -> Value {
    let layers: Vec<Value> = layers
        .iter()
        .map(|(id, users)| json!({ "layerId": id, "users": users }))
        .collect();
    json!({ "basedOnVersion": version, "layers": layers, "deletedLayerIds": deleted })
}

/// The people of the schedule's first layer as they are: Alice then Bob.
fn alice_and_bob() -> Vec<Value> {
    vec![person(Some(ROW_1), ALICE), person(Some(ROW_2), BOB)]
}

/// The schedule's second layer as it is: Carol.
fn carol() -> Vec<Value> {
    vec![person(Some(ROW_3), CAROL)]
}

/// What a save did (`resultToJSON`).
fn result(version: &str, counts: [u64; 5]) -> Value {
    json!({
        "version": version,
        "deletedLayers": counts[0],
        "movedLayers": counts[1],
        "addedLayerUsers": counts[2],
        "removedLayerUsers": counts[3],
        "movedLayerUsers": counts[4],
    })
}

/// A refusal the Node code gave (`fixtures/golden_save_layers.json`).
fn node_refusal(name: &str) -> Result<String, Box<dyn std::error::Error>> {
    let golden: Value =
        serde_json::from_str(include_str!("../../fixtures/golden_save_layers.json"))?;
    Ok(golden["refusals"][name]
        .as_str()
        .ok_or_else(|| format!("no {name} refusal in the fixture"))?
        .to_string())
}

fn message_of(body: &Value) -> &str {
    body["message"].as_str().unwrap_or_default()
}

const SAVE: &str = "/on-call-duty-policy-schedule/33333333-3333-4333-8333-333333333333/save-layers";
const READ: &str = "/on-call-duty-policy-schedule/33333333-3333-4333-8333-333333333333/layers";

impl World {
    async fn send(&self, method: Method, uri: &str, who: Who, body: Option<Value>) -> Answer {
        let mut builder = Request::builder().method(method).uri(uri);
        match who {
            Who::Anonymous => {}
            Who::ReadOnlyMcp => {
                builder = builder
                    .header(HEADER_MCP_DELEGATION, READ_ONLY_MCP)
                    .header(HEADER_PROJECT_ID, PROJ)
            }
            Who::ApiKey => {
                builder = builder
                    .header("apikey", TERRAFORM_KEY)
                    .header(HEADER_PROJECT_ID, PROJ)
            }
            Who::OwnerWithoutProject => {
                let jwt = self.sessions.get(&who).ok_or("no session")?;
                builder = builder.header("authorization", format!("Bearer {jwt}"));
            }
            person => {
                let jwt = self.sessions.get(&person).ok_or("no session")?;
                builder = builder
                    .header("authorization", format!("Bearer {jwt}"))
                    .header(HEADER_PROJECT_ID, PROJ);
            }
        }
        let request = match body {
            Some(json_body) => builder
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&json_body)?))?,
            None => builder.body(Body::empty())?,
        };
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, value))
    }

    async fn get(&self, uri: &str, who: Who) -> Answer {
        self.send(Method::GET, uri, who, None).await
    }

    async fn post(&self, uri: &str, who: Who, body: Value) -> Answer {
        self.send(Method::POST, uri, who, Some(body)).await
    }

    /// Has the server keep an audit log: over the run's database, or over rows like the
    /// in-memory store's.
    fn audited(&self) -> Result<Arc<RecordingAuditEmitter>, Box<dyn std::error::Error>> {
        let audit = Arc::new(RecordingAuditEmitter::default());
        let rows: Arc<dyn PgExecutor> = match ou_domain_incidents::testing::pool() {
            Some(pool) => Arc::new(SqlxPgExecutor::new(pool, None)),
            None => {
                let rows = InMemoryPgExecutor::new();
                for (table, row) in layer_rows() {
                    let row = row.as_object().cloned().ok_or("not a row")?;
                    rows.seed_row(table, row);
                }
                Arc::new(rows)
            }
        };
        let config = PgServiceConfig {
            audit_emitter: Some(audit.clone()),
            ..PgServiceConfig::default()
        };
        self.state
            .set_record_service(Arc::new(PgService::new(rows, config)));
        self.state.set_audit_emitter(audit.clone());
        Ok(audit)
    }

    /// The version the schedule's layers are at.
    async fn version(&self) -> Result<String, Box<dyn std::error::Error>> {
        let schedule = self
            .store
            .get_schedule(SCHEDULE)
            .await?
            .ok_or("no schedule")?;
        Ok(ScheduleLayersSaveUtil::get_version(
            &schedule_layers_state_of(&schedule),
        ))
    }
}

async fn the_layers_are_read_as_a_save_that_changes_nothing() -> TestResult {
    let w = world().await?;
    let version = w.version().await?;
    let (status, body) = w.get(READ, Who::Viewer).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        save(
            &version,
            &[(LAYER_1, alice_and_bob()), (LAYER_2, carol())],
            &[]
        )
    );

    // The schedule, then its layers, as the caller reads them.
    let (status, body) = w.get(READ, Who::ScheduleReader).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), node_refusal("layerRead")?);
    let (status, body) = w
        .get(
            &format!("/on-call-duty-policy-schedule/{MISSING}/layers"),
            Who::ScheduleReader,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&body), NOT_FOUND);
    let (status, body) = w.get(READ, Who::Outsider).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), node_refusal("scheduleRead")?);
    let (status, body) = w
        .get(
            &format!("/on-call-duty-policy-schedule/{MISSING}/layers"),
            Who::Viewer,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&body), NOT_FOUND);

    // Asked of a caller signed in, in a project, about a schedule named by its id.
    let (status, _) = w.get(READ, Who::Anonymous).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = w.get(READ, Who::OwnerWithoutProject).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "Project ID is required. Please pass the project ID in the 'tenantid' header."
    );
    let (status, body) = w
        .get("/on-call-duty-policy-schedule/nope/layers", Who::Viewer)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "Invalid ID format: \"nope\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."
    );
    // A long one is repeated as `refusedValue` cuts it: 80 UTF-16 units, no half character.
    let long = format!("{}{}", "x".repeat(79), "%F0%9F%98%80".repeat(3));
    let (status, body) = w
        .get(
            &format!("/on-call-duty-policy-schedule/{long}/layers"),
            Who::Viewer,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        format!(
            "Invalid ID format: \"{}\u{2026}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
            "x".repeat(79)
        )
    );
    Ok(())
}

async fn a_save_that_changes_nothing_asks_no_permission_to_change_the_layers() -> TestResult {
    let w = world().await?;
    let version = w.version().await?;
    let (_, unchanged) = w.get(READ, Who::Viewer).await?;
    for who in [Who::Viewer, Who::ReadOnlyMcp] {
        let (status, body) = w.post(SAVE, who, unchanged.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{who:?}: {body}");
        assert_eq!(body, result(&version, [0, 0, 0, 0, 0]));
    }
    assert_eq!(w.version().await?, version);
    Ok(())
}

async fn layers_moved_and_deleted_take_the_permissions_to_edit_and_delete_layers() -> TestResult {
    let w = world().await?;
    // Moved: an edit of each layer's order.
    let moved = save(
        &w.version().await?,
        &[(LAYER_2, carol()), (LAYER_1, alice_and_bob())],
        &[],
    );
    for who in [Who::Viewer, Who::LayerDeleter] {
        let (status, body) = w.post(SAVE, who, moved.clone()).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{who:?}");
        assert_eq!(message_of(&body), node_refusal("layerUpdate")?);
    }
    let (status, body) = w.post(SAVE, Who::LayerEditor, moved).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let version = w.version().await?;
    assert_eq!(body, result(&version, [0, 2, 0, 0, 0]));
    let (_, read) = w.get(READ, Who::Viewer).await?;
    assert_eq!(
        read,
        save(
            &version,
            &[(LAYER_2, carol()), (LAYER_1, alice_and_bob())],
            &[]
        )
    );

    // Deleted: a delete of the layer, which moves the one after it up without asking.
    let deleted = save(&version, &[(LAYER_1, alice_and_bob())], &[LAYER_2]);
    let (status, body) = w.post(SAVE, Who::LayerEditor, deleted.clone()).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), node_refusal("layerDelete")?);
    let (status, body) = w.post(SAVE, Who::LayerDeleter, deleted).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let version = w.version().await?;
    assert_eq!(body, result(&version, [1, 0, 0, 0, 0]));
    let (_, read) = w.get(READ, Who::Viewer).await?;
    assert_eq!(read, save(&version, &[(LAYER_1, alice_and_bob())], &[]));
    Ok(())
}

/// A save takes what each of its changes takes when it is made on its own: whoever changes or
/// deletes a layer, or somebody's place in it, may read it too.
async fn whoever_may_not_read_the_layers_changes_none() -> TestResult {
    let w = world().await?;
    let version = w.version().await?;
    let swapped = vec![person(Some(ROW_2), BOB), person(Some(ROW_1), ALICE)];
    for (change, records) in [
        (
            save(
                &version,
                &[(LAYER_2, carol()), (LAYER_1, alice_and_bob())],
                &[],
            ),
            "update on-call schedule layers",
        ),
        (
            save(&version, &[(LAYER_1, alice_and_bob())], &[LAYER_2]),
            "delete on-call schedule layers",
        ),
        (
            save(&version, &[(LAYER_1, swapped), (LAYER_2, carol())], &[]),
            "update on-call schedule layer users",
        ),
        (
            save(
                &version,
                &[
                    (LAYER_1, vec![person(Some(ROW_1), ALICE)]),
                    (LAYER_2, carol()),
                ],
                &[],
            ),
            "delete on-call schedule layer users",
        ),
    ] {
        let (status, body) = w.post(SAVE, Who::BlindEditor, change).await?;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{records}: {body}"
        );
        let refusal = format!(
            "You do not have permission to {records}: changing or deleting a record needs permission to read it too."
        );
        assert!(message_of(&body).starts_with(&refusal), "{records}: {body}");
    }
    assert_eq!(w.version().await?, version);
    Ok(())
}

async fn people_taken_out_and_moved_take_the_permissions_to_delete_and_edit_them() -> TestResult {
    let w = world().await?;
    // Taken out: a delete of their row.
    let removed = save(
        &w.version().await?,
        &[
            (LAYER_1, vec![person(Some(ROW_2), BOB)]),
            (LAYER_2, carol()),
        ],
        &[],
    );
    let (status, body) = w.post(SAVE, Who::LayerEditor, removed.clone()).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), node_refusal("layerUserDelete")?);
    let (status, body) = w.post(SAVE, Who::LayerDeleter, removed).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let version = w.version().await?;
    // Bob moves up to the first turn with Alice gone: no move of anyone's.
    assert_eq!(body, result(&version, [0, 0, 0, 1, 0]));
    Ok(())
}

async fn people_put_in_another_turn_order_take_the_permission_to_edit_them() -> TestResult {
    // Put in another turn order: an edit of each one's order.
    let w = world().await?;
    let swapped = save(
        &w.version().await?,
        &[
            (
                LAYER_1,
                vec![person(Some(ROW_2), BOB), person(Some(ROW_1), ALICE)],
            ),
            (LAYER_2, carol()),
        ],
        &[],
    );
    let (status, body) = w.post(SAVE, Who::LayerDeleter, swapped.clone()).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), node_refusal("layerUserUpdate")?);
    let (status, body) = w.post(SAVE, Who::LayerEditor, swapped).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let version = w.version().await?;
    assert_eq!(body, result(&version, [0, 0, 0, 0, 2]));
    let (_, read) = w.get(READ, Who::Viewer).await?;
    assert_eq!(
        read,
        save(
            &version,
            &[
                (
                    LAYER_1,
                    vec![person(Some(ROW_2), BOB), person(Some(ROW_1), ALICE)]
                ),
                (LAYER_2, carol()),
            ],
            &[]
        )
    );
    Ok(())
}

async fn people_added_take_the_permission_to_add_them_and_are_members_of_the_project() -> TestResult
{
    let w = world().await?;
    let version = w.version().await?;
    let adding = |user: &str| {
        save(
            &version,
            &[
                (LAYER_1, alice_and_bob()),
                (
                    LAYER_2,
                    vec![person(Some(ROW_3), CAROL), person(None, user)],
                ),
            ],
            &[],
        )
    };
    let (status, body) = w.post(SAVE, Who::LayerEditor, adding(DAVE)).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), node_refusal("layerUserCreate")?);

    // Someone of another project only, or of none, is no one to add.
    let upper = STRANGER.to_uppercase();
    for (user, refused) in [
        (STRANGER, STRANGER),
        (upper.as_str(), STRANGER),
        (
            "aaaaaaaa-0000-4000-8000-000000000003",
            "aaaaaaaa-0000-4000-8000-000000000003",
        ),
    ] {
        let (status, body) = w.post(SAVE, Who::LayerCreator, adding(user)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{user}");
        assert_eq!(
            message_of(&body),
            node_refusal("notMember")?.replace("aaaaaaaa-0000-4000-8000-000000000003", refused)
        );
    }
    assert_eq!(w.version().await?, version);

    let (status, body) = w.post(SAVE, Who::LayerCreator, adding(DAVE)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let version = w.version().await?;
    assert_eq!(body, result(&version, [0, 0, 1, 0, 0]));
    let (_, read) = w.get(READ, Who::Viewer).await?;
    let added = &read["layers"][1]["users"][1];
    assert_eq!(added["userId"], DAVE);
    let row = added["layerUserId"].as_str().unwrap_or_default();
    assert!(uuid::Uuid::parse_str(row).is_ok(), "{read}");
    assert_ne!(row, ROW_3);
    assert_eq!(
        read,
        save(
            &version,
            &[
                (LAYER_1, alice_and_bob()),
                (
                    LAYER_2,
                    vec![person(Some(ROW_3), CAROL), person(Some(row), DAVE)]
                ),
            ],
            &[]
        )
    );

    // Someone added twice to a layer is asked about once; the server's admin is asked
    // nothing but whether they are a member.
    let twice = save(
        &version,
        &[
            (
                LAYER_1,
                vec![
                    person(Some(ROW_1), ALICE),
                    person(Some(ROW_2), BOB),
                    person(None, CAROL),
                    person(None, CAROL),
                ],
            ),
            (
                LAYER_2,
                vec![person(Some(ROW_3), CAROL), person(Some(row), DAVE)],
            ),
        ],
        &[],
    );
    let (status, body) = w.post(SAVE, Who::MasterAdmin, twice).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, result(&w.version().await?, [0, 0, 2, 0, 0]));
    let (status, body) = w
        .post(
            SAVE,
            Who::MasterAdmin,
            save(
                &w.version().await?,
                &[(LAYER_1, vec![person(None, STRANGER)])],
                &[LAYER_2],
            ),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        node_refusal("notMember")?.replace("aaaaaaaa-0000-4000-8000-000000000003", STRANGER)
    );
    Ok(())
}

async fn a_grant_limited_to_some_schedules_changes_no_layer_of_another() -> TestResult {
    let w = world().await?;
    let version = w.version().await?;
    // A permission scoped to Owned reads the schedules its holder does not own, with their layers.
    for who in [Who::OwnedMember, Who::OwnedWriter] {
        let (status, body) = w.get(READ, who).await?;
        assert_eq!(status, StatusCode::OK, "{who:?}: {body}");
        assert_eq!(body["layers"].as_array().map(Vec::len), Some(2), "{body}");
    }

    // It changes none of them, and the save says what is missing.
    let added = save(
        &version,
        &[
            (LAYER_1, alice_and_bob()),
            (
                LAYER_2,
                vec![person(Some(ROW_3), CAROL), person(None, DAVE)],
            ),
        ],
        &[],
    );
    for who in [Who::OwnedMember, Who::OwnedWriter] {
        let (status, body) = w.post(SAVE, who, added.clone()).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{who:?}");
        assert_eq!(message_of(&body), node_refusal("ownedCreate")?);
    }
    for (change, refusal) in [
        (
            save(
                &version,
                &[(LAYER_2, carol()), (LAYER_1, alice_and_bob())],
                &[],
            ),
            "You do not have permission to change the priority of this schedule's layers.",
        ),
        (
            save(&version, &[(LAYER_1, alice_and_bob())], &[LAYER_2]),
            "You do not have permission to delete the layers of this schedule.",
        ),
        (
            save(
                &version,
                &[
                    (LAYER_1, vec![person(Some(ROW_1), ALICE)]),
                    (LAYER_2, carol()),
                ],
                &[],
            ),
            "You do not have permission to take people out of this schedule's layers.",
        ),
        (
            save(
                &version,
                &[
                    (
                        LAYER_1,
                        vec![person(Some(ROW_2), BOB), person(Some(ROW_1), ALICE)],
                    ),
                    (LAYER_2, carol()),
                ],
                &[],
            ),
            "You do not have permission to change the turn order of this schedule's layers.",
        ),
    ] {
        for who in [Who::OwnedMember, Who::OwnedWriter] {
            let (status, body) = w.post(SAVE, who, change.clone()).await?;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{who:?}: {refusal}"
            );
            assert_eq!(message_of(&body), refusal);
        }
    }

    // Label-limited create refusal uses Node's label sentence (#13928).
    let (status, body) = w.post(SAVE, Who::LabelMember, added.clone()).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        message_of(&body),
        format!(
            "Your access lets you create On-Call Schedule Layer Users only for records with one of these labels: {LABEL}."
        )
    );

    // Once the caller owns the schedule, owned-scoped read AND save succeed (#13928).
    let mut owned_sched = schedule();
    owned_sched.owner_user_ids = vec!["f0f0f0f0-f0f0-4f0f-8f0f-f0f0f0f0f008".to_string()];
    w.store.upsert_schedule(owned_sched).await?;
    let (status, _) = w.get(READ, Who::OwnedMember).await?;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = w.post(SAVE, Who::OwnedMember, added).await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A block of a label refuses deletes only when the schedule carries that label, and allows moves.
    let v_after = w.version().await?;
    let (_, cur_read) = w.get(READ, Who::Viewer).await?;
    let layer2_users = cur_read["layers"][1]["users"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let (status, body) = w
        .post(
            SAVE,
            Who::BlockedMember,
            save(
                &v_after,
                &[(LAYER_2, layer2_users), (LAYER_1, alice_and_bob())],
                &[],
            ),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

/// Regression test for #13928:
/// - Project on Free plan is refused with 402 PaymentRequired naming Growth.
/// - After a successful save: audit events are recorded, `currentUserIdOnRoster` is refreshed,
///   `shiftConfigVersion` bumps, and the Valkey calendar feed cache key is purged.
/// - Two saves racing concurrently produce one 200 OK and one 409 Conflict.
async fn save_layers_enforces_plan_runs_after_save_steps_and_handles_racing_saves() -> TestResult {
    let w = world().await?;
    let cache = Arc::new(LocalCacheBackend::new(256));
    w.state.set_cache(cache.clone(), cache.clone());
    let audit = w.audited()?;
    let feed_key = format!("on-call-calendar-feed-schedule-{SCHEDULE}");
    cache
        .set(
            &feed_key,
            "cached-ics".to_string(),
            std::time::Duration::from_secs(60),
        )
        .await?;

    let version = w.version().await?;
    let swap_users = save(
        &version,
        &[
            (
                LAYER_1,
                vec![person(Some(ROW_2), BOB), person(Some(ROW_1), ALICE)],
            ),
            (LAYER_2, carol()),
        ],
        &[],
    );

    // 1. Free plan refuses creates/updates with 402 PaymentRequired naming Growth.
    w.auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Free),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let (status, body) = w.post(SAVE, Who::Owner, swap_users.clone()).await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert!(
        message_of(&body).contains("Growth"),
        "expected Growth plan refusal, got {body}"
    );

    // Restore Growth plan.
    w.auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    // 2. Two saves racing on the same version -> one 200 OK, one 409 Conflict!
    let alt_save = save(
        &version,
        &[(LAYER_2, carol()), (LAYER_1, alice_and_bob())],
        &[],
    );
    let (r1, r2) = tokio::join!(
        w.post(SAVE, Who::Owner, swap_users),
        w.post(SAVE, Who::Owner, alt_save),
    );
    let (s1, b1) = r1?;
    let (s2, b2) = r2?;
    let mut statuses = [s1, s2];
    statuses.sort_by_key(|s| s.as_u16());
    assert_eq!(
        statuses,
        [StatusCode::OK, StatusCode::CONFLICT],
        "r1=({s1}, {b1}), r2=({s2}, {b2})"
    );
    let conflict_body = if s1 == StatusCode::CONFLICT { &b1 } else { &b2 };
    assert_eq!(message_of(conflict_body), CONFLICT);

    // 3. After-save steps ran: audit events recorded, roster refreshed, shiftConfigVersion bumped,
    // and calendar feed cache purged.
    let audited = audit.updates();
    assert!(
        audited.iter().any(|update| update
            .event
            .table_name
            .starts_with("OnCallDutyPolicyScheduleLayer")),
        "expected the layers' audit events after save, got {audited:?}"
    );
    let refreshed = w
        .store
        .get_schedule(SCHEDULE)
        .await?
        .ok_or("schedule missing")?;
    assert!(
        refreshed.current_user_id_on_roster.is_some(),
        "expected currentUserIdOnRoster to be refreshed"
    );
    assert!(
        refreshed.shift_config_version >= 1,
        "expected shiftConfigVersion to be bumped, got {}",
        refreshed.shift_config_version
    );
    assert!(
        cache.get(&feed_key).await?.is_none(),
        "expected calendar feed cache key to be purged"
    );
    Ok(())
}

/// Whoever is taken off a rotation is not paged any more, so the audit log says who that was, of
/// which schedule and by whom - an API key by its name (#17283): a person taken out and a layer
/// deleted with what the row held, a person moved with their place before and after, a person added.
async fn a_save_tells_the_audit_log_who_was_taken_off_and_who_moved() -> TestResult {
    let w = world().await?;
    let audit = w.audited()?;
    let version = w.version().await?;
    // Alice off the first layer, Bob first in it and Dave after him; Carol's layer deleted.
    let changed = save(
        &version,
        &[(LAYER_1, vec![person(Some(ROW_2), BOB), person(None, DAVE)])],
        &[LAYER_2],
    );
    let (status, body) = w.post(SAVE, Who::ApiKey, changed).await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    let by_the_key = |event: &AuditEvent| {
        assert_eq!(event.tenant_id.as_deref(), Some(PROJ), "{event:?}");
        assert_eq!(event.actor_type, "ApiKey", "{event:?}");
        assert_eq!(event.actor_id.as_deref(), Some(TERRAFORM_KEY_ID));
        assert_eq!(event.api_key_name.as_deref(), Some("Terraform"));
        (event.table_name.clone(), event.record_id.clone())
    };
    let mut deleted = Vec::new();
    for (event, row) in audit.deletes() {
        assert_eq!(row["onCallDutyPolicyScheduleId"], SCHEDULE, "{event:?}");
        let held =
            ["userId", "name", "order"].map(|column| row.get(column).cloned().unwrap_or_default());
        deleted.push((by_the_key(&event), held));
    }
    let of = |table: &str, id: &str| {
        (
            format!("OnCallDutyPolicyScheduleLayer{table}"),
            id.to_string(),
        )
    };
    assert_eq!(
        deleted,
        [
            (of("User", ROW_1), [json!(ALICE), Value::Null, json!(1)]),
            (of("", LAYER_2), [Value::Null, json!("Layer 2"), json!(2)]),
        ]
    );

    let moved: Vec<_> = audit
        .updates()
        .into_iter()
        .map(|update| {
            let change = (Value::Object(update.before), Value::Object(update.after));
            (by_the_key(&update.event), change)
        })
        .collect();
    let first_now = (json!({ "order": 2 }), json!({ "order": 1 }));
    assert_eq!(moved, [(of("User", ROW_2), first_now)]);

    let schedule = w.store.get_schedule(SCHEDULE).await?.ok_or("no schedule")?;
    let dave = schedule
        .layers
        .iter()
        .flat_map(|layer| &layer.layer_users)
        .find(|row| row.user_id == DAVE)
        .ok_or("Dave was not added")?;
    let events = audit.events();
    let added: Vec<_> = events
        .iter()
        .filter(|event| event.operation == "create")
        .map(by_the_key)
        .collect();
    assert_eq!(added, [of("User", &dave.id)]);
    Ok(())
}

async fn a_save_is_refused_before_anything_is_written() -> TestResult {
    let w = world().await?;
    let version = w.version().await?;
    let moved = save(
        &version,
        &[(LAYER_2, carol()), (LAYER_1, alice_and_bob())],
        &[],
    );

    // Not a save Node reads.
    let (status, body) = w.post(SAVE, Who::Owner, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "Send basedOnVersion: the version of the layers your changes were made to. Read the layers again and send the version they are at."
    );
    let (status, body) = w.send(Method::POST, SAVE, Who::Owner, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "Send basedOnVersion: the version of the layers your changes were made to. Read the layers again and send the version they are at."
    );
    // Not a save of these layers.
    let (status, body) = w
        .post(
            SAVE,
            Who::Owner,
            save(&version, &[(LAYER_1, alice_and_bob())], &[]),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        format!("Name every layer of the schedule, in layers or in deletedLayerIds: layer {LAYER_2} is not named.")
    );
    // Made to layers that changed since.
    let stale = save(
        "1-2-3-stale",
        &[(LAYER_2, carol()), (LAYER_1, alice_and_bob())],
        &[],
    );
    let (status, body) = w.post(SAVE, Who::Viewer, stale).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(message_of(&body), CONFLICT);
    // Of no schedule the caller reads.
    let (status, body) = w
        .post(
            &format!("/on-call-duty-policy-schedule/{MISSING}/save-layers"),
            Who::Owner,
            moved.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&body), NOT_FOUND);
    let (status, body) = w.post(SAVE, Who::Outsider, moved.clone()).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), node_refusal("scheduleRead")?);
    let (status, body) = w
        .post(
            "/on-call-duty-policy-schedule/nope/save-layers",
            Who::Owner,
            moved.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message_of(&body).starts_with("Invalid ID format: \"nope\"."));
    // With a credential that may not write.
    let (status, body) = w.post(SAVE, Who::ReadOnlyMcp, moved.clone()).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), READ_ONLY_CREDENTIAL_MESSAGE);
    // By nobody, or with no project named.
    let (status, _) = w.post(SAVE, Who::Anonymous, moved.clone()).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = w
        .post(SAVE, Who::OwnerWithoutProject, moved.clone())
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "Project ID is required. Please pass the project ID in the 'tenantid' header."
    );
    // While On-Call is switched off on the server - to anyone signed in.
    w.state
        .server_disabled_products
        .write()
        .insert("OnCall".to_string());
    let (status, body) = w.post(SAVE, Who::Owner, moved.clone()).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        message_of(&body),
        "On-Call is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted."
    );
    let (status, _) = w.post(SAVE, Who::Anonymous, moved.clone()).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // The layers are still read.
    let (status, _) = w.get(READ, Who::Viewer).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(w.version().await?, version);
    Ok(())
}

/// The calendar feeds of a schedule are cached where every replica reads them - Valkey, as
/// a server builds its state - and a save of the schedule's layers purges them there, so
/// no replica serves the old rota; and the save is written to the audit log the server
/// was built with.
#[tokio::test]
async fn a_save_purges_the_feeds_every_replica_reads_and_writes_the_servers_audit_log() -> TestResult
{
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let w = world().await?;
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    w.state.set_cache(valkey.clone(), valkey);
    assert!(w.state.wiring().contains(&("cache_in_valkey", true)));
    let audit = w.audited()?;
    assert!(w.state.wiring().contains(&("has_audit_emitter", true)));

    // Another replica cached the schedule's feed.
    let other_replica = ValkeyCacheBackend::connect(&url).await?;
    let feed_key = format!("on-call-calendar-feed-schedule-{SCHEDULE}");
    let cached = format!("feed-cached-by-{}", uuid::Uuid::new_v4());
    other_replica
        .set(
            &feed_key,
            cached.clone(),
            std::time::Duration::from_secs(60),
        )
        .await?;
    let version = w.version().await?;
    let swap_users = save(
        &version,
        &[
            (
                LAYER_1,
                vec![person(Some(ROW_2), BOB), person(Some(ROW_1), ALICE)],
            ),
            (LAYER_2, carol()),
        ],
        &[],
    );
    let (status, body) = w.post(SAVE, Who::Owner, swap_users).await?;
    let left = other_replica.get(&feed_key).await?;
    if left.as_deref() == Some(cached.as_str()) {
        other_replica.delete(&feed_key).await?;
    }
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ne!(
        left.as_deref(),
        Some(cached.as_str()),
        "the feed another replica cached is still served"
    );
    let audited = audit.updates();
    assert!(
        audited.iter().any(|update| update
            .event
            .table_name
            .starts_with("OnCallDutyPolicyScheduleLayer")),
        "expected the layers' audit events after save, got {audited:?}"
    );
    Ok(())
}

ou_domain_incidents::twin_tests!(
    the_layers_are_read_as_a_save_that_changes_nothing,
    a_save_that_changes_nothing_asks_no_permission_to_change_the_layers,
    layers_moved_and_deleted_take_the_permissions_to_edit_and_delete_layers,
    whoever_may_not_read_the_layers_changes_none,
    people_taken_out_and_moved_take_the_permissions_to_delete_and_edit_them,
    people_put_in_another_turn_order_take_the_permission_to_edit_them,
    people_added_take_the_permission_to_add_them_and_are_members_of_the_project,
    a_grant_limited_to_some_schedules_changes_no_layer_of_another,
    a_save_is_refused_before_anything_is_written,
    save_layers_enforces_plan_runs_after_save_steps_and_handles_racing_saves,
    a_save_tells_the_audit_log_who_was_taken_off_and_who_moved,
);
