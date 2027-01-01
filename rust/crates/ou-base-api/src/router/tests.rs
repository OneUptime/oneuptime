use super::handlers::*;
use super::*;
use crate::auth::{
    InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims,
    HEADER_MCP_DELEGATION,
};
use crate::{MarkdownFile, MarkdownFileLeftOutReason, MarkdownFileReference, MarkdownFiles};
use axum::body::Body;
use http::{Method, Request};
use http_body_util::BodyExt as _;
use ou_db_pg::server_products::{
    product_off_message, OffProduct, ProductKey, ServerProductOffReason, ServerProducts,
};
use ou_db_pg::{
    HookContext, InMemoryPgExecutor, ModelHooks, OnFind, PermissionScope, PgHookRegistry, PgRow,
    PlanType, RbacEngine, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::find_pg_table;
use std::time::{Duration, Instant};
use tower::ServiceExt as _;

const P1: &str = "11111111-1111-4111-8111-111111111111";
const P2: &str = "22222222-2222-4222-8222-222222222222";
const U1: &str = "33333333-3333-4333-8333-333333333333";
const K1: &str = "44444444-4444-4444-8444-444444444444";
const MK: &str = "55555555-5555-4555-8555-555555555555";
const T1: &str = "66666666-6666-4666-8666-666666666666";
const L1: &str = "77777777-7777-4777-8777-777777777777";
const L2: &str = "88888888-8888-4888-8888-888888888888";

/// Every model whose routes are named with capitals is found by its name in lower case, and no
/// other model is taken for one.
#[test]
fn a_model_named_with_capitals_is_found_by_its_name_in_lower_case() {
    let mut named_with_capitals = Vec::new();
    for path in pg_tables().iter().filter_map(|table| table.crud_api_path) {
        let name = path.trim_start_matches('/');
        let lower = name.to_ascii_lowercase();
        let expected = (name != lower).then_some(name);
        assert_eq!(model_named_with_capitals(&lower), expected, "{path}");
        named_with_capitals.extend(expected);
    }
    // An on-call policy's people owners: Node's route, which the Dashboard and API keys call.
    assert_eq!(named_with_capitals, ["onCallDutyPolicy-owner-user"]);
}

#[test]
fn a_request_s_misc_data_keeps_its_own_keys_and_never_a_hook_s() {
    let sent = json!({
        "ownerUsers": [{"_id": U1}],
        "notifySubscribersOfIncidentCreatedOnPublish": true,
        "__ou_subscriber_update_notification_cols": {"title": "x"},
        "__incidentRoleChange": {},
        "_id": "one underscore is not a hook's",
    });
    let Some(sent) = sent.as_object() else {
        return;
    };
    let handed = request_misc_data_props(sent);
    let mut keys: Vec<&str> = handed.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "_id",
            "notifySubscribersOfIncidentCreatedOnPublish",
            "ownerUsers"
        ]
    );
    assert_eq!(handed.get("ownerUsers"), sent.get("ownerUsers"));
    assert!(request_misc_data_props(&Map::new()).is_empty());
}

/// Hands out every file whose token begins with `aa`, fails for one that begins with `ee`, and
/// finds no other. Of the custom fields, `Evidence` is Markdown.
struct StubMarkdownResolver;

#[async_trait]
impl MarkdownFilesResolver for StubMarkdownResolver {
    async fn markdown_custom_fields(
        &self,
        _definitions: &'static str,
        _project_id: Uuid,
    ) -> Result<Vec<String>, DbError> {
        Ok(vec!["Evidence".to_string()])
    }

    async fn hand_out(
        &self,
        references: Vec<MarkdownFileReference>,
        _project_id: Uuid,
        _props: &InteractionProps,
    ) -> Result<MarkdownFiles, DbError> {
        let mut answer = MarkdownFiles::default();
        for reference in references {
            if reference.token.starts_with("ee") {
                return Err(DbError::ServiceUnavailable(
                    "The file store is restarting.".into(),
                ));
            }
            if reference.token.starts_with("aa") {
                answer.files.push(MarkdownFile {
                    name: "diagram.png".into(),
                    mime_type: "image/png".into(),
                    size_in_bytes: 8,
                    base64: "iVBORw0KGgo=".into(),
                    content_id: format!("image-{}", reference.token),
                    urls: reference.urls,
                    fields: reference.fields,
                });
            } else {
                let reason = MarkdownFileLeftOutReason::NotFound;
                answer.left_out.push(reference.left_out(reason, None));
            }
        }
        Ok(answer)
    }
}

async fn send_req(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for &(k, v) in headers {
        builder = builder.header(k, v);
    }
    let req_body = match body {
        Some(v) => Body::from(serde_json::to_vec(&v)?),
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(builder.body(req_body)?).await?;
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((status, resp_headers, bytes))
}

struct TestApp {
    app: Router,
    summary: MountedRouteSummary,
    exec: Arc<InMemoryPgExecutor>,
    auth: Arc<InMemoryAuthResolver>,
}

fn build_test_app() -> Result<TestApp, Box<dyn std::error::Error>> {
    build_test_app_on(Arc::new(InMemoryPgExecutor::new()), PgHookRegistry::new())
}

fn build_test_app_on(
    exec: Arc<InMemoryPgExecutor>,
    hooks: PgHookRegistry,
) -> Result<TestApp, Box<dyn std::error::Error>> {
    let auth = Arc::new(InMemoryAuthResolver::new("test-secret"));
    auth.add_project(ProjectAuthState {
        project_id: P1.into(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.add_project(ProjectAuthState {
        project_id: P2.into(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_master_api_key(Uuid::parse_str(MK)?, Some(U1.into()));
    auth.add_project_api_key(
        Uuid::parse_str(K1)?,
        P1,
        "99999999-9999-4999-8999-999999999999",
        "Owner Key",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    auth.set_user_global_permissions(
        U1,
        UserGlobalAccessPermission {
            project_ids: vec![P1.into(), P2.into()],
            global_permissions: vec!["CurrentUser".into()],
        },
    );
    auth.set_user_tenant_permissions(
        U1,
        P1,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        vec![T1.into()],
    );
    auth.add_mcp_token(
        "mcp-ro",
        McpDelegationClaims {
            grant_id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into(),
            client_id: "mcp-cli".into(),
            client_name: "MCP Client".into(),
            user_id: U1.into(),
            project_id: P1.into(),
            can_write: false,
        },
    );

    let cfg = BaseApiConfig {
        executor: exec.clone(),
        auth_resolver: auth.clone(),
        service_config: PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
        markdown_files_resolver: Some(Arc::new(StubMarkdownResolver)),
        mount_prefix: "/api".to_string(),
    };
    let _ = format!("{cfg:?}");
    let (app, summary) = BaseApiRouter::build_with_summary(cfg);
    Ok(TestApp {
        app,
        summary,
        exec,
        auth,
    })
}

#[tokio::test]
async fn mounts_all_654_crud_models_and_exercises_every_http_route(
) -> Result<(), Box<dyn std::error::Error>> {
    let TestApp {
        app,
        summary,
        exec,
        auth,
    } = build_test_app()?;
    // The labels the incidents name are the project's own: Rust CRUD, as Node's, refuses
    // a label of no project or another.
    for label in [L1, L2] {
        let row = json!({"_id": label, "projectId": P1, "name": label});
        exec.seed_row("Label", row.as_object().cloned().ok_or("obj")?);
    }
    assert_eq!(summary.total_pg_models, 707);
    assert_eq!(summary.mounted_crud_models, 651);
    assert_eq!(summary.markdown_files_models, 80);
    assert!(summary.record_ownership_models >= 42);
    assert_eq!(summary.move_in_list_models, 45);

    let jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: U1.into(),
        session_id: Some("s-1".into()),
        is_master_admin: false,
        exp: Some(chrono::Utc::now().timestamp() + 3600),
    })?;
    let bearer = format!("Bearer {jwt}");
    let user_hdrs = [("authorization", bearer.as_str()), ("tenantid", P1)];

    // 1. POST /api/incident — prototype pollution stripped, retired/server-owned reported in X-OneUptime-Fields-Left-Out, Cache-Control: no-store
    let (st, hdrs, raw) = send_req(
        &app,
        Method::POST,
        "/api/incident",
        &user_hdrs,
        Some(json!({
            "__proto__": {"polluted": true},
            "data": {
                "_id": "ignored-on-create",
                "title": "API Latency, Spike \"Severe\"",
                "description": "See ![img](/file/image/access-token/aa112233) and ![miss](/file/image/access-token/bb445566)",
                "createdAt": "2020-01-01T00:00:00Z",
                "deletedByUserId": U1,
                "labels": [L1]
            }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let left_out = hdrs
        .get("x-oneuptime-fields-left-out")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(left_out.contains("createdAt") && left_out.contains("deletedByUserId"));
    let created: Value = serde_json::from_slice(&raw)?;
    let inc_id = created["_id"].as_str().ok_or("inc_id")?.to_string();

    // 2. POST /api/incident/get-list (parallel find + count, countUpTo, skipCount, readableColumnsOnly, CSV)
    let (st, _, raw) = send_req(
        &app,
        Method::POST,
        "/api/incident/get-list?countUpTo=10",
        &user_hdrs,
        Some(json!({
            "select": {"title": true, "deletedByUserId": true},
            "limit": 10,
            "skip": 0
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let list_json: Value = serde_json::from_slice(&raw)?;
    assert_eq!(list_json["count"], json!(1));
    assert_eq!(list_json["data"][0]["deletedByUserId"], Value::Null);

    // POST /api/incident/get-list?output-type=csv&skipCount=true
    let (st, hdrs, raw) = send_req(
        &app,
        Method::POST,
        "/api/incident/get-list?output-type=csv&skipCount=true",
        &user_hdrs,
        Some(json!({"select": {"title": true}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(hdrs
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("text/csv")));
    let csv = String::from_utf8(raw)?;
    assert!(csv.contains("\"API Latency, Spike \"\"Severe\"\"\""));

    // Invalid limit > 10_000 refused with 400
    let (st, _, _) = send_req(
        &app,
        Method::POST,
        "/api/incident/get-list?limit=10001",
        &user_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. POST /api/incident/count & POST /api/incident/count-by-group
    let (st, _, raw) = send_req(
        &app,
        Method::POST,
        "/api/incident/count",
        &user_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&raw)?["count"], json!(1));

    let (st, _, raw) = send_req(
        &app,
        Method::POST,
        "/api/incident/count-by-group",
        &user_hdrs,
        Some(json!({"groupBy": ["isVisibleOnStatusPage"]})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let cbg: Value = serde_json::from_slice(&raw)?;
    assert_eq!(cbg["hasMore"], json!(false));
    assert_eq!(cbg["groups"][0]["count"], json!(1));

    // 4. GET & POST /api/incident/{id}/get-item (200 found vs 404 missing)
    let (st, _, raw) = send_req(
        &app,
        Method::GET,
        &format!("/api/incident/{inc_id}/get-item"),
        &user_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&raw)?["_id"], json!(inc_id));

    let (st, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/api/incident/{}/get-item", Uuid::new_v4()),
        &user_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 5. Conditional: GET /api/incident/{id}/markdown-files (401 anonymous, 200 authenticated with files & leftOut)
    let (st, _, _) = send_req(
        &app,
        Method::GET,
        &format!("/api/incident/{inc_id}/markdown-files"),
        &[],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, _, raw) = send_req(
        &app,
        Method::POST,
        &format!("/api/incident/{inc_id}/markdown-files"),
        &user_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let md_json: Value = serde_json::from_slice(&raw)?;
    assert_eq!(md_json["files"][0]["contentId"], json!("image-aa112233"));
    let left_out = json!(["/file/image/access-token/bb445566"]);
    assert_eq!(md_json["leftOut"][0]["urls"], left_out);

    // 6. Conditional: POST /api/incident/record-ownership
    exec.seed_row(
        "IncidentOwnerUser",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": inc_id, "userId": U1})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    let (st, _, raw) = send_req(
        &app,
        Method::POST,
        "/api/incident/record-ownership",
        &user_hdrs,
        Some(json!({"ids": [inc_id]})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["records"][&inc_id],
        json!({ "isOwnedByCaller": true, "teamIds": [] })
    );

    // 7. PUT /api/incident/{id} with ListChanges & POST /api/incident/{id}/update-item + 422 on MCP read-only
    let (st, _, _) = send_req(
        &app,
        Method::PUT,
        &format!("/api/incident/{inc_id}"),
        &user_hdrs,
        Some(json!({"addToList": {"labels": [L2]}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/api/incident/{inc_id}/update-item"),
        &[(HEADER_MCP_DELEGATION, "mcp-ro")],
        Some(json!({"data": {"title": "Blocked write"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 8. Conditional: POST /api/status-page-group/{id}/move (MoveInList)
    let sp_id = Uuid::new_v4().to_string();
    // The status page the groups are of, the project's own.
    let page = json!({"_id": sp_id, "projectId": P1, "name": "Status", "slug": "status"});
    exec.seed_row("StatusPage", page.as_object().cloned().ok_or("obj")?);
    let (_, _, r1) = send_req(
        &app,
        Method::POST,
        "/api/status-page-group",
        &[("apikey", K1)],
        Some(json!({"data": {"name": "G1", "statusPageId": sp_id, "order": 1}})),
    )
    .await?;
    let (_, _, r2) = send_req(
        &app,
        Method::POST,
        "/api/status-page-group",
        &[("apikey", K1)],
        Some(json!({"data": {"name": "G2", "statusPageId": sp_id, "order": 2}})),
    )
    .await?;
    let g1_id = serde_json::from_slice::<Value>(&r1)?["_id"]
        .as_str()
        .ok_or("g1")?
        .to_string();
    let g2_id = serde_json::from_slice::<Value>(&r2)?["_id"]
        .as_str()
        .ok_or("g2")?
        .to_string();
    let (st, _, raw) = send_req(
        &app,
        Method::POST,
        &format!("/api/status-page-group/{g2_id}/move"),
        &[("apikey", K1)],
        Some(json!({"placeOfId": g1_id})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["changedRows"][0]["_id"],
        json!(g2_id)
    );

    // 9. DELETE /api/incident/{id} -> 200 {}, second DELETE -> 404 NotFound
    let (st, _, _) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/incident/{inc_id}"),
        &user_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/api/incident/{inc_id}/delete-item"),
        &user_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 10. Viewer readableColumnsOnly=true strips secretToken on CodeRepository without 422
    auth.set_user_tenant_permissions(
        U1,
        P2,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("Viewer")],
            is_sso_sign_in_awaited: false,
        },
        vec![],
    );
    let (st, _, _) = send_req(
        &app,
        Method::POST,
        "/api/code-repository/get-list?readableColumnsOnly=true",
        &[("authorization", bearer.as_str()), ("tenantid", P2)],
        Some(json!({"select": {"name": true, "secretToken": true}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 11. Label-scoped write refusal surfaces 422 when readable, 404 when unreadable
    let (_, _, new_inc_raw) = send_req(
        &app,
        Method::POST,
        "/api/incident",
        &[("apikey", K1)],
        Some(json!({"data": {"title": "Protected"}})),
    )
    .await?;
    let prot_id = serde_json::from_slice::<Value>(&new_inc_raw)?["_id"]
        .as_str()
        .ok_or("pid")?
        .to_string();
    let limited_key = Uuid::new_v4();
    auth.add_project_api_key(
        limited_key,
        P1,
        Uuid::new_v4().to_string(),
        "Limited Editor",
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadProjectIncident"),
                UserPermission::allow("EditProjectIncident")
                    .with_scope(PermissionScope::Labels)
                    .with_labels([L1]),
            ],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    let (st, _, _) = send_req(
        &app,
        Method::PUT,
        &format!("/api/incident/{prot_id}"),
        &[("apikey", &limited_key.to_string())],
        Some(json!({"data": {"title": "No permission"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    Ok(())
}

#[tokio::test]
async fn base_api_error_envelopes_validation_hooks_and_default_resolvers(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let auth = Arc::new(InMemoryAuthResolver::new("secret-2"));
    auth.add_project(ProjectAuthState {
        project_id: P1.into(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.add_project_api_key(
        Uuid::parse_str(K1)?,
        P1,
        Uuid::new_v4().to_string(),
        "Full Key",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: exec.clone(),
        auth_resolver: auth.clone(),
        service_config: PgServiceConfig::default(),
        markdown_files_resolver: Some(Arc::new(StubMarkdownResolver)),
        mount_prefix: String::new(),
    });
    let key_hdrs = [("apikey", K1), ("x-request-id", "abcdef12-9999")];

    // 1. Invalid JSON body & non-object JSON body -> 400
    let bad_json_req = Request::builder()
        .method(Method::POST)
        .uri("/incident")
        .header("apikey", K1)
        .body(Body::from("{broken-json"))?;
    let bad_resp = app.clone().oneshot(bad_json_req).await?;
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

    let arr_body = send_req(
        &app,
        Method::POST,
        "/incident",
        &key_hdrs,
        Some(json!([1, 2])),
    )
    .await?;
    assert_eq!(arr_body.0, StatusCode::BAD_REQUEST);

    // Missing "data" wrapper on create & update -> 400; empty update data -> 400
    let (st, _, _) = send_req(
        &app,
        Method::POST,
        "/incident",
        &key_hdrs,
        Some(json!({"title": "flat"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let fake_id = Uuid::new_v4().to_string();
    let (st, _, _) = send_req(
        &app,
        Method::PUT,
        &format!("/incident/{fake_id}"),
        &key_hdrs,
        Some(json!({"title": "flat"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = send_req(
        &app,
        Method::PUT,
        &format!("/incident/{fake_id}"),
        &key_hdrs,
        Some(json!({"data": {}})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Bad UUID on get-item / update / delete / move / markdown-files (404) / record-ownership (400)
    for (method, path) in [
        (Method::GET, "/incident/not-a-uuid/get-item"),
        (Method::PUT, "/incident/not-a-uuid"),
        (Method::DELETE, "/incident/not-a-uuid"),
        (Method::POST, "/status-page-group/not-a-uuid/move"),
    ] {
        let (st, _, _) = send_req(
            &app,
            method,
            path,
            &key_hdrs,
            Some(json!({"data": {"title": "x"}})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _, _) = send_req(
        &app,
        Method::GET,
        "/incident/not-a-uuid/markdown-files",
        &key_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _, _) = send_req(
        &app,
        Method::GET,
        &format!("/incident/{fake_id}/markdown-files"),
        &key_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Record ownership: a body that names no records in the shape the route takes is refused
    // in RecordOwnershipRoute's words; text that is no id is left out of the ask.
    for body in [
        json!({}),
        json!({"ids": null}),
        json!({"ids": "not a list"}),
        json!({"ids": [123]}),
        json!({"ids": [fake_id, null]}),
    ] {
        let (st, _, raw) = send_req(
            &app,
            Method::POST,
            "/incident/record-ownership",
            &key_hdrs,
            Some(body.clone()),
        )
        .await?;
        assert_eq!(
            (st, serde_json::from_slice::<Value>(&raw)?),
            (
                StatusCode::BAD_REQUEST,
                json!({ "error": RECORD_OWNERSHIP_IDS_MESSAGE })
            ),
            "{body}"
        );
    }
    let (st, hdrs, raw) = send_req(
        &app,
        Method::POST,
        "/incident/record-ownership",
        &key_hdrs,
        Some(json!({"ids": ["bad-uuid", "", fake_id.to_uppercase()]})),
    )
    .await?;
    let incident = pg_tables()
        .iter()
        .find(|table| table.table_name == "Incident")
        .ok_or("no Incident table")?;
    let tables: Vec<Value> = ou_db_pg::tables_owned_through(incident)
        .iter()
        .map(ou_db_pg::TableOwnedThrough::to_json)
        .collect();
    assert_eq!(
        (st, serde_json::from_slice::<Value>(&raw)?),
        (
            StatusCode::OK,
            json!({ "tableName": "Incident", "tables": tables, "records": {} })
        )
    );
    assert_eq!(
        hdrs.get(header::CACHE_CONTROL),
        Some(&HeaderValue::from_static(
            "no-store, no-cache, must-revalidate"
        ))
    );
    assert_eq!(
        hdrs.get(header::PRAGMA),
        Some(&HeaderValue::from_static("no-cache"))
    );
    assert_eq!(
        hdrs.get(header::EXPIRES),
        Some(&HeaderValue::from_static("0"))
    );
    // A person asking in no project: CommonAPI.assertTenantScoped.
    let unscoped = auth.sign_user_jwt(&UserSessionClaims {
        user_id: U1.into(),
        session_id: Some("s-unscoped".into()),
        is_master_admin: false,
        exp: Some(chrono::Utc::now().timestamp() + 3600),
    })?;
    let unscoped = format!("Bearer {unscoped}");
    let (st, _, raw) = send_req(
        &app,
        Method::POST,
        "/incident/record-ownership",
        &[("authorization", unscoped.as_str())],
        Some(json!({"ids": [fake_id]})),
    )
    .await?;
    assert_eq!(
        (st, serde_json::from_slice::<Value>(&raw)?),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": PROJECT_ID_REQUIRED_MESSAGE })
        )
    );
    // Asked by no one: requireUserAuthentication answers it.
    let (st, _, _) = send_req(
        &app,
        Method::POST,
        "/incident/record-ownership",
        &[],
        Some(json!({"ids": [fake_id]})),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // List pagination & countUpTo & countByGroup validation errors
    let (st, _, _) = send_req(
        &app,
        Method::GET,
        "/incident/get-list?skip=-1",
        &key_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = send_req(
        &app,
        Method::GET,
        "/incident/get-list?countUpTo=0",
        &key_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = send_req(
        &app,
        Method::POST,
        "/incident/count-by-group",
        &key_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = send_req(
        &app,
        Method::POST,
        "/incident/count-by-group",
        &key_hdrs,
        Some(json!({"groupBy": [123]})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // MoveInList anonymous (401), tenantless (400), missing placeOfId (400), bad placeOfId (400)
    let (st, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/status-page-group/{fake_id}/move"),
        &[],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let u_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: U1.into(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let bearer = format!("Bearer {u_jwt}");
    let (st, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/status-page-group/{fake_id}/move"),
        &[("authorization", bearer.as_str())],
        Some(json!({"placeOfId": fake_id})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/status-page-group/{fake_id}/move"),
        &key_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/status-page-group/{fake_id}/move"),
        &key_hdrs,
        Some(json!({"placeOfId": "bad"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // A picture no file is found for is left out with the reason + readableColumnsOnly on get-item
    let (_, _, created_raw) = send_req(
        &app,
        Method::POST,
        "/incident",
        &key_hdrs,
        Some(json!({"data": {"title": "MD test", "description": "img /file/image/access-token/deadbeef"}})),
    )
    .await?;
    let inc_id = serde_json::from_slice::<Value>(&created_raw)?["_id"]
        .as_str()
        .ok_or("id")?
        .to_string();
    let (st, _, md_raw) = send_req(
        &app,
        Method::GET,
        &format!("/incident/{inc_id}/markdown-files"),
        &key_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let answer: Value = serde_json::from_slice(&md_raw)?;
    assert_eq!(answer["leftOut"][0]["reason"], json!("NotFound"));
    let (st, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/incident/{inc_id}/get-item?readableColumnsOnly=true"),
        &key_hdrs,
        Some(json!({"select": {"title": true}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 5xx error envelope attaches 8-hex X-Request-Id reference
    exec.inject_next_driver_error(ou_db_pg::PgDriverErrorInfo {
        code: Some("XX000".into()),
        message: "internal pg failure".into(),
        ..ou_db_pg::PgDriverErrorInfo::default()
    });
    let (st, _, err_raw) = send_req(
        &app,
        Method::POST,
        "/incident/count",
        &key_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        serde_json::from_slice::<Value>(&err_raw)?["reference"],
        json!("abcdef12")
    );

    // CSV helper with empty slice & mixed value types
    assert_eq!(render_rows_as_csv(&[]), "");
    let csv_rows = vec![json!({"a": 1, "b": true, "c": null, "d": {"k": "v"}})
        .as_object()
        .cloned()
        .ok_or("obj")?];
    assert_eq!(
        render_rows_as_csv(&csv_rows),
        "\"a\",\"b\",\"c\",\"d\"\n1,true,,\"{\"\"k\"\":\"\"v\"\"}\""
    );

    // BaseApiState Debug impl + 503 Retry-After header emission via error_response
    let debug_state = BaseApiState {
        service: Arc::new(PgService::new(exec.clone(), PgServiceConfig::default())),
        auth_resolver: auth.clone(),
        markdown_resolver: None,
        write_warnings: None,
        create_gate: None,
        before_send: None,
        request_origins: RequestOriginReader::default(),
    };
    assert!(format!("{debug_state:?}").contains("BaseApiState"));
    let resp_503 = error_response(
        &DbError::ServiceUnavailable("restarting".into()),
        Some("abcdef12"),
    );
    assert_eq!(resp_503.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        resp_503
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok()),
        Some("5")
    );

    // markdown-files find_one_by_id error (authenticated key with zero Incident read permission -> 422)
    let no_read_key = Uuid::new_v4();
    auth.add_project_api_key(
        no_read_key,
        P1,
        Uuid::new_v4().to_string(),
        "NoRead",
        UserTenantAccessPermission::default(),
        false,
    );
    let nr_hdrs = [("apikey", no_read_key.to_string())];
    let (st, _, _) = send_req(
        &app,
        Method::GET,
        &format!("/incident/{inc_id}/markdown-files"),
        &[("apikey", nr_hdrs[0].1.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    Ok(())
}

/// A user of P1 owning every incident there, with the app serving them.
async fn app_with_incidents(
    titles: &[&str],
) -> Result<(TestApp, Vec<(&'static str, String)>), Box<dyn std::error::Error>> {
    let test_app = build_test_app()?;
    let jwt = test_app.auth.sign_user_jwt(&UserSessionClaims {
        user_id: U1.into(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let headers = vec![
        ("authorization", format!("Bearer {jwt}")),
        ("tenantid", P1.to_string()),
    ];
    for title in titles {
        let (status, _, _) = send_req(
            &test_app.app,
            Method::POST,
            "/api/incident",
            &borrowed(&headers),
            Some(json!({"data": {"title": title}})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
    }
    Ok((test_app, headers))
}

fn borrowed<'a>(headers: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    headers.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

/// POSTs `body` to `uri` and answers the status and the JSON answer.
async fn post_json(
    app: &Router,
    uri: &str,
    headers: &[(&'static str, String)],
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, _, raw) = send_req(app, Method::POST, uri, &borrowed(headers), Some(body)).await?;
    Ok((status, serde_json::from_slice(&raw)?))
}

#[tokio::test]
async fn a_list_reads_skip_and_limit_as_base_api_get_list_does(
) -> Result<(), Box<dyn std::error::Error>> {
    let (test_app, headers) = app_with_incidents(&["one", "two", "three"]).await?;
    let app = &test_app.app;
    let rows = |answer: &Value| answer["data"].as_array().map_or(0, Vec::len);

    // `parseInt(value, 10) || fallback`, query string first, and no `offset`.
    for (uri, body, skip, limit, served) in [
        ("/api/incident/get-list", json!({}), 0, 10, 3),
        ("/api/incident/get-list?limit=0", json!({}), 0, 10, 3),
        ("/api/incident/get-list?skip=1abc", json!({}), 1, 10, 2),
        ("/api/incident/get-list?skip=%201.9", json!({}), 1, 10, 2),
        (
            "/api/incident/get-list?skip=abc",
            json!({"skip": 2}),
            0,
            10,
            3,
        ),
        ("/api/incident/get-list?skip=", json!({"skip": 2}), 2, 10, 1),
        ("/api/incident/get-list", json!({"skip": "2"}), 2, 10, 1),
        ("/api/incident/get-list", json!({"limit": 1.9}), 0, 1, 1),
        ("/api/incident/get-list", json!({"limit": [2]}), 0, 2, 2),
        ("/api/incident/get-list", json!({"limit": true}), 0, 10, 3),
        ("/api/incident/get-list", json!({"skip": null}), 0, 10, 3),
        ("/api/incident/get-list", json!({"offset": 2}), 0, 10, 3),
        (
            "/api/incident/get-list?limit=10000",
            json!({}),
            0,
            10_000,
            3,
        ),
    ] {
        let (status, answer) = post_json(app, uri, &headers, body.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{uri} {body}");
        assert_eq!(answer["skip"], json!(skip), "{uri} {body}");
        assert_eq!(answer["limit"], json!(limit), "{uri} {body}");
        assert_eq!(rows(&answer), served, "{uri} {body}");
        assert_eq!(answer["count"], json!(3), "{uri} {body}");
    }

    for (uri, body, message) in [
        (
            "/api/incident/get-list?skip=-1",
            json!({}),
            "positiveNumber cannot be less than 0",
        ),
        (
            "/api/incident/get-list",
            json!({"limit": -5}),
            "positiveNumber cannot be less than 0",
        ),
        (
            "/api/incident/get-list?limit=10001",
            json!({}),
            "Limit should be less than 10000",
        ),
    ] {
        let (status, answer) = post_json(app, uri, &headers, body.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri} {body}");
        assert_eq!(answer["error"], json!(message), "{uri} {body}");
    }
    Ok(())
}

#[tokio::test]
async fn a_list_reads_count_up_to_as_base_api_does() -> Result<(), Box<dyn std::error::Error>> {
    let (test_app, headers) = app_with_incidents(&["one", "two", "three", "four"]).await?;
    let app = &test_app.app;

    // `Number(...)` of the value: a whole number of at least 1 caps the count (never below
    // skip + limit), and says so.
    for (uri, body, count, capped) in [
        (
            "/api/incident/get-list?countUpTo=2&limit=1",
            json!({}),
            2,
            true,
        ),
        (
            "/api/incident/get-list?countUpTo=%202%20&limit=1",
            json!({}),
            2,
            true,
        ),
        (
            "/api/incident/get-list?countUpTo=2e0&limit=1",
            json!({}),
            2,
            true,
        ),
        (
            "/api/incident/get-list?countUpTo=0x2&limit=1",
            json!({}),
            2,
            true,
        ),
        (
            "/api/incident/get-list?limit=1",
            json!({"countUpTo": 2.0}),
            2,
            true,
        ),
        (
            "/api/incident/get-list?limit=1",
            json!({"countUpTo": "2"}),
            2,
            true,
        ),
        (
            "/api/incident/get-list?limit=1",
            json!({"countUpTo": [2]}),
            2,
            true,
        ),
        (
            "/api/incident/get-list?countUpTo=2&limit=3",
            json!({}),
            3,
            true,
        ),
        ("/api/incident/get-list?countUpTo=10", json!({}), 4, false),
        // None at all: null, empty, or not sent.
        (
            "/api/incident/get-list?countUpTo=",
            json!({"countUpTo": 2}),
            4,
            false,
        ),
        (
            "/api/incident/get-list?limit=1",
            json!({"countUpTo": null}),
            4,
            false,
        ),
        (
            "/api/incident/get-list?limit=1",
            json!({"countUpTo": ""}),
            4,
            false,
        ),
        ("/api/incident/get-list?limit=1", json!({}), 4, false),
    ] {
        let (status, answer) = post_json(app, uri, &headers, body.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{uri} {body}");
        assert_eq!(answer["count"], json!(count), "{uri} {body}");
        assert_eq!(
            answer.get("isCountCapped").is_some(),
            capped,
            "{uri} {body}"
        );
    }

    for (uri, body) in [
        ("/api/incident/get-list?countUpTo=0", json!({})),
        ("/api/incident/get-list?countUpTo=%20%20", json!({})),
        ("/api/incident/get-list?countUpTo=1.5", json!({})),
        ("/api/incident/get-list?countUpTo=abc", json!({})),
        ("/api/incident/get-list?countUpTo=Infinity", json!({})),
        ("/api/incident/get-list", json!({"countUpTo": true})),
        (
            "/api/incident/get-list",
            json!({"countUpTo": 9_007_199_254_740_992_u64}),
        ),
        ("/api/incident/get-list", json!({"countUpTo": {"value": 2}})),
    ] {
        let (status, answer) = post_json(app, uri, &headers, body.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri} {body}");
        assert_eq!(answer["error"], json!(COUNT_UP_TO_MESSAGE), "{uri} {body}");
        assert!(COUNT_UP_TO_MESSAGE.ends_with("or leave it out to count every record."));
    }
    Ok(())
}

#[test]
fn a_csv_export_is_written_as_json_to_csv_writes_it() -> Result<(), Box<dyn std::error::Error>> {
    let row = |value: Value| value.as_object().cloned().ok_or("not an object");
    // What Node's JsonToCsv.ToCsv answers for the same rows (their keys sorted, as here).
    let rows = vec![
        row(json!({
            "_id": "a1", "arr": [1, "two"], "at": "@x", "big": 1e21, "comma": "a,b",
            "count": 3, "f": "=SUM(A1)", "neg": "-5", "nl": "l1\nl2", "none": null,
            "num": -2.5, "obj": {"_type": "ObjectID", "value": "x"}, "ok": true,
            "plus": "+1", "quote": "say \"hi\"", "tab": "\tx", "cr": "\rx"
        }))?,
        row(json!({"_id": "a2", "count": 0, "extra": "only in the second row"}))?,
        row(json!({"none": null}))?,
        row(json!({"other": "nothing in any column"}))?,
    ];
    assert_eq!(
        render_rows_as_csv(&rows),
        concat!(
            "\"_id\",\"arr\",\"at\",\"big\",\"comma\",\"count\",\"cr\",\"f\",\"neg\",\"nl\",",
            "\"none\",\"num\",\"obj\",\"ok\",\"plus\",\"quote\",\"tab\"\n",
            "\"a1\",\"[1,\"\"two\"\"]\",\"'@x\",1e+21,\"a,b\",3,\"'\rx\",\"'=SUM(A1)\",\"'-5\",",
            "\"l1\nl2\",,-2.5,\"{\"\"_type\"\":\"\"ObjectID\"\",\"\"value\"\":\"\"x\"\"}\",true,\"'+1\",",
            "\"say \"\"hi\"\"\",\"'\tx\"\n",
            "\"a2\",,,,,0,,,,,,,,,,,"
        )
    );
    // A row with no field at all is no column, and no line; nor is a row with nothing in it.
    assert_eq!(render_rows_as_csv(&[row(json!({}))?]), "");
    assert_eq!(
        render_rows_as_csv(&[row(json!({"a": "x"}))?, row(json!({"a": null}))?]),
        "\"a\"\n\"x\""
    );
    assert_eq!(render_rows_as_csv(&[row(json!({"a": null}))?]), "\"a\"");
    assert_eq!(
        render_rows_as_csv(&[row(json!({"a": ""}))?, row(json!({"a": false}))?]),
        "\"a\"\n\"\"\nfalse"
    );
    Ok(())
}

#[tokio::test]
async fn a_csv_export_uses_the_models_field_order_not_alphabetical(
) -> Result<(), Box<dyn std::error::Error>> {
    let incident_table = find_pg_table("Incident").ok_or("Incident table missing")?;
    let row = json!({
        "_id": "inc-1",
        "description": "Details here",
        "title": "Outage",
        "slug": "outage",
        "projectId": "proj-1",
        "extraComputed": "kept"
    })
    .as_object()
    .cloned()
    .ok_or("object")?;
    let rendered = render_rows_as_csv_for_table(incident_table, &[row]);
    let header = rendered.lines().next().ok_or("missing csv header")?;
    // Model field order puts `_id`, then `projectId`, `title`, `description`, `slug`, then any
    // extra key (never alphabetical `description` before `title`).
    assert_eq!(
        header,
        "\"_id\",\"projectId\",\"title\",\"description\",\"slug\",\"extraComputed\""
    );

    // End-to-end `/api/incident/get-list?output-type=csv` returns `"_id","title","description"`.
    let (test_app, headers) = app_with_incidents(&["Disk full"]).await?;
    let (status, _, raw) = send_req(
        &test_app.app,
        Method::POST,
        "/api/incident/get-list?output-type=csv&skipCount=true",
        &borrowed(&headers),
        Some(json!({"select": {"description": true, "title": true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let csv_text = std::str::from_utf8(&raw)?;
    assert_eq!(
        csv_text.lines().next(),
        Some("\"_id\",\"title\",\"description\"")
    );
    Ok(())
}

#[tokio::test]
async fn a_csv_export_is_answered_as_node_answers_it() -> Result<(), Box<dyn std::error::Error>> {
    let (test_app, headers) = app_with_incidents(&["=HYPERLINK(\"http://x\")"]).await?;
    let (status, answer_headers, raw) = send_req(
        &test_app.app,
        Method::POST,
        "/api/incident/get-list?output-type=csv&skipCount=true",
        &borrowed(&headers),
        Some(json!({"select": {"title": true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    for (name, value) in [
        ("content-type", "text/csv; charset=utf-8"),
        ("content-disposition", "attachment; filename=\"export.csv\""),
        ("x-content-type-options", "nosniff"),
        (
            "content-security-policy",
            "sandbox; default-src 'none'; frame-ancestors 'none'",
        ),
    ] {
        assert_eq!(
            answer_headers.get(name).and_then(|v| v.to_str().ok()),
            Some(value),
            "{name}"
        );
    }
    let csv = String::from_utf8(raw)?;
    assert!(csv.contains("\"'=HYPERLINK(\"\"http://x\"\")\""), "{csv}");

    // Only `csv`, as Node compares it, asks for one.
    let (status, answer_headers, _) = send_req(
        &test_app.app,
        Method::GET,
        "/api/incident/get-list?output-type=CSV&skipCount=true",
        &borrowed(&headers),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        answer_headers
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/json; charset=utf-8")
    );
    Ok(())
}

/// A driver error the in-memory executor answers its next call with: a statement timeout.
fn timed_out() -> ou_db_pg::PgDriverErrorInfo {
    ou_db_pg::PgDriverErrorInfo {
        code: Some("57014".into()),
        message: "canceling statement due to statement timeout".into(),
        detail: None,
        table: None,
        constraint: None,
    }
}

/// Times out the read that follows a list's: its count.
struct TimesOutTheCount(Arc<InMemoryPgExecutor>);

#[async_trait]
impl ModelHooks for TimesOutTheCount {
    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        _on_find: &mut OnFind,
        rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        self.0.inject_next_driver_error(timed_out());
        Ok(rows)
    }
}

#[tokio::test]
async fn every_route_answers_a_bad_body_a_bad_key_and_a_failed_statement(
) -> Result<(), Box<dyn std::error::Error>> {
    let (test_app, user) = app_with_incidents(&["one"]).await?;
    let app = &test_app.app;
    let id = Uuid::new_v4().to_string();
    let routes: Vec<(Method, String, Value)> = vec![
        (
            Method::POST,
            "/api/incident".into(),
            json!({"data": {"title": "t"}}),
        ),
        (Method::POST, "/api/incident/get-list".into(), json!({})),
        (Method::POST, "/api/incident/count".into(), json!({})),
        (
            Method::POST,
            "/api/incident/count-by-group".into(),
            json!({"groupBy": ["isVisibleOnStatusPage"]}),
        ),
        (
            Method::POST,
            format!("/api/incident/{id}/get-item"),
            json!({}),
        ),
        (
            Method::PUT,
            format!("/api/incident/{id}"),
            json!({"data": {"title": "t"}}),
        ),
        (Method::DELETE, format!("/api/incident/{id}"), json!({})),
        (
            Method::POST,
            "/api/incident/record-ownership".into(),
            json!({"ids": [id]}),
        ),
        (
            Method::POST,
            format!("/api/status-page-group/{id}/move"),
            json!({"placeOfId": Uuid::new_v4().to_string()}),
        ),
    ];

    for (method, uri, body) in &routes {
        // A body that is not JSON.
        let mut builder = Request::builder().method(method.clone()).uri(uri.as_str());
        for (name, value) in borrowed(&user) {
            builder = builder.header(name, value);
        }
        let answer = app
            .clone()
            .oneshot(builder.body(Body::from("{\"data\":"))?)
            .await?;
        assert_eq!(answer.status(), StatusCode::BAD_REQUEST, "{method} {uri}");
        let raw = answer.into_body().collect().await?.to_bytes();
        let message = serde_json::from_slice::<Value>(&raw)?["error"].clone();
        assert!(
            message
                .as_str()
                .is_some_and(|m| m.starts_with("The request body is not valid JSON, ")),
            "{method} {uri} {message}"
        );

        // A key that is no key.
        let (status, _, raw) = send_req(
            app,
            method.clone(),
            uri,
            &[("apikey", "not-a-key")],
            Some(body.clone()),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {uri}");
        assert_eq!(
            serde_json::from_slice::<Value>(&raw)?["error"],
            json!("Invalid API Key"),
            "{method} {uri}"
        );

        // A statement that times out.
        test_app.exec.inject_next_driver_error(timed_out());
        let (status, _, raw) = send_req(
            app,
            method.clone(),
            uri,
            &[("apikey", K1)],
            Some(body.clone()),
        )
        .await?;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{method} {uri}");
        assert_eq!(
            serde_json::from_slice::<Value>(&raw)?["error"],
            json!("Database query timed out."),
            "{method} {uri}"
        );
    }

    // The markdown files of a record: a bad key, then a statement that times out.
    let md = format!("/api/incident/{id}/markdown-files");
    let (status, _, _) = send_req(app, Method::GET, &md, &[("apikey", "not-a-key")], None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    test_app.exec.inject_next_driver_error(timed_out());
    let (status, _, _) = send_req(app, Method::GET, &md, &[("apikey", K1)], None).await?;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);

    // A list whose count times out after the list was read answers the count's failure.
    let exec = Arc::new(InMemoryPgExecutor::new());
    let mut hooks = PgHookRegistry::new();
    hooks.register("Incident", Arc::new(TimesOutTheCount(exec.clone())))?;
    let counted = build_test_app_on(exec, hooks)?;
    let (status, answer) = post_json(
        &counted.app,
        "/api/incident/get-list",
        &[("apikey", K1.to_string())],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(answer["error"], json!("Database query timed out."));
    Ok(())
}

#[tokio::test]
async fn a_body_of_null_is_an_empty_one_and_a_bad_wire_value_is_refused(
) -> Result<(), Box<dyn std::error::Error>> {
    let (test_app, user) = app_with_incidents(&["one"]).await?;
    let (status, headers, raw) = send_req(
        &test_app.app,
        Method::POST,
        "/api/incident/count",
        &borrowed(&user),
        Some(Value::Null),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&raw)?["count"], json!(1));
    // Express's res.json type, sent once.
    let types: Vec<_> = headers.get_all(header::CONTENT_TYPE).iter().collect();
    assert_eq!(types, ["application/json; charset=utf-8"]);

    let (status, answer) = post_json(
        &test_app.app,
        "/api/incident/count",
        &user,
        json!({"query": {"title": {"_type": "Port", "value": 70000}}}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer["error"],
        json!("Invalid wire payload: invalid wire payload for Port: port 70000 out of range 0..=65535")
    );

    // A body that is JSON, but not an object.
    let (status, answer) =
        post_json(&test_app.app, "/api/incident/count", &user, json!([1])).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer["error"],
        json!("Request body must be a JSON object.")
    );
    Ok(())
}

#[tokio::test]
async fn readable_columns_only_without_a_select_reads_the_id(
) -> Result<(), Box<dyn std::error::Error>> {
    let (test_app, user) = app_with_incidents(&["one"]).await?;
    let (status, list) = post_json(
        &test_app.app,
        "/api/incident/get-list?readableColumnsOnly=true",
        &user,
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let id = list["data"][0]["_id"]
        .as_str()
        .ok_or("no incident")?
        .to_string();
    assert_eq!(list["data"], json!([{ "_id": id }]));
    let (status, item) = post_json(
        &test_app.app,
        &format!("/api/incident/{id}/get-item"),
        &user,
        json!({"readableColumnsOnly": true}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(item, json!({ "_id": id }));

    // An update whose list changes are not an object is refused before anything is written.
    let (status, answer) = post_json(
        &test_app.app,
        &format!("/api/incident/{id}/update-item"),
        &user,
        json!({"addToList": "labels"}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer["error"],
        json!(
            "addToList lists the entries of each list by its field, such as { \"labels\": [\"<label id>\"] }. Send an object."
        )
    );
    Ok(())
}

#[tokio::test]
async fn markdown_files_name_each_file_once_and_pass_on_the_store_failing(
) -> Result<(), Box<dyn std::error::Error>> {
    let (test_app, user) = app_with_incidents(&[]).await?;
    let mut ids = Vec::new();
    let shown = "![a](/file/image/access-token/aa0001)";
    for data in [
        // The same file in two of the record's Markdown columns, and two in its custom fields,
        // of which one is no Markdown.
        json!({
            "title": "t",
            "description": shown,
            "rootCause": shown,
            "customFields": {
                "Evidence": "![b](/file/image/access-token/aa0002)",
                "Ticket": "/file/image/access-token/aa0003"
            }
        }),
        json!({"title": "t", "description": "![e](/file/image/access-token/ee0001)"}),
    ] {
        let (status, created) = post_json(
            &test_app.app,
            "/api/incident",
            &user,
            json!({ "data": data }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        ids.push(created["_id"].as_str().ok_or("no id")?.to_string());
    }

    let (status, headers, raw) = send_req(
        &test_app.app,
        Method::GET,
        &format!("/api/incident/{}/markdown-files", ids[0]),
        &borrowed(&user),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let kept = headers.get(header::CACHE_CONTROL).ok_or("no header")?;
    assert_eq!(kept, "no-store, no-cache, must-revalidate");
    let picture = |content_id: &str, url: &str, fields: Value| {
        json!({
            "name": "diagram.png",
            "mimeType": "image/png",
            "sizeInBytes": 8,
            "base64": "iVBORw0KGgo=",
            "contentId": content_id,
            "urls": [url],
            "fields": fields
        })
    };
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?,
        json!({
            "files": [
                picture(
                    "image-aa0001",
                    "/file/image/access-token/aa0001",
                    json!(["description", "rootCause"])
                ),
                picture(
                    "image-aa0002",
                    "/file/image/access-token/aa0002",
                    json!(["Evidence"])
                ),
            ],
            "leftOut": []
        })
    );

    let (status, headers, _) = send_req(
        &test_app.app,
        Method::GET,
        &format!("/api/incident/{}/markdown-files", ids[1]),
        &borrowed(&user),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        headers
            .get(header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok()),
        Some("5")
    );
    Ok(())
}

#[tokio::test]
async fn crud_responses_encode_typed_columns_in_wire_format_and_keep_csv_plain(
) -> Result<(), Box<dyn std::error::Error>> {
    let (test_app, user) = app_with_incidents(&[]).await?;

    // Create a Label: `_id` and `name` stay plain strings; `projectId`, `color`,
    // and `createdAt` carry OneUptime's `{ "_type", "value" }` envelopes.
    let (status, label) = post_json(
        &test_app.app,
        "/api/label",
        &user,
        json!({
            "data": {
                "name": "Production",
                "color": "#16a34a"
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let label_id = label["_id"].as_str().ok_or("label _id")?.to_string();
    assert_eq!(label["name"], json!("Production"));
    assert_eq!(
        label["color"],
        json!({ "_type": "Color", "value": "#16a34a" })
    );
    assert_eq!(label["projectId"]["_type"], json!("ObjectID"));
    assert_eq!(label["createdAt"]["_type"], json!("DateTime"));

    // `get-item` matches Crossplane's `.color.value == "#16a34a"` contract.
    let (status, fetched) = post_json(
        &test_app.app,
        &format!("/api/label/{label_id}/get-item"),
        &user,
        json!({ "select": { "_id": true, "name": true, "color": true } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["_id"], json!(label_id));
    assert_eq!(
        fetched["color"],
        json!({ "_type": "Color", "value": "#16a34a" })
    );

    // `get-list` JSON wraps typed columns while `?output-type=csv` keeps bare scalars.
    let (status, list) = post_json(
        &test_app.app,
        "/api/label/get-list",
        &user,
        json!({ "select": { "_id": true, "name": true, "color": true } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        list["data"][0]["color"],
        json!({ "_type": "Color", "value": "#16a34a" })
    );

    let (status, _, csv_bytes) = send_req(
        &test_app.app,
        Method::POST,
        "/api/label/get-list?output-type=csv",
        &borrowed(&user),
        Some(json!({ "select": { "name": true, "color": true } })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let csv_text = std::str::from_utf8(&csv_bytes)?;
    assert!(csv_text.contains("\"#16a34a\""), "csv={csv_text}");
    assert!(!csv_text.contains("\"_type\""), "csv={csv_text}");

    // `POST /api/api-key` sets `Cache-Control: no-store` for `shown_once` columns.
    let (status, headers, raw) = send_req(
        &test_app.app,
        Method::POST,
        "/api/api-key",
        &borrowed(&user),
        Some(json!({
            "data": {
                "name": "CI Key",
                "description": "E2E",
                "expiresAt": "2027-12-14T00:00:00.000Z"
            }
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let created_key: Value = serde_json::from_slice(&raw)?;
    assert_eq!(created_key["projectId"]["_type"], json!("ObjectID"));
    assert_eq!(created_key["expiresAt"]["_type"], json!("DateTime"));
    assert_eq!(
        created_key["expiresAt"]["value"],
        json!("2027-12-14T00:00:00.000Z")
    );

    // Empty `{id}` path segment (`POST /api/label//get-item`, sent by Crossplane/Upjet when
    // observing a resource with no external-name yet) must return 404 (matching Express),
    // while a non-empty invalid UUID still returns 400 Bad Request.
    let (empty_status, _, _) = send_req(
        &test_app.app,
        Method::POST,
        "/api/label//get-item",
        &borrowed(&user),
        Some(json!({ "select": { "_id": true } })),
    )
    .await?;
    assert_eq!(empty_status, StatusCode::NOT_FOUND);

    let (invalid_status, _, _) = send_req(
        &test_app.app,
        Method::POST,
        "/api/label/not-a-uuid/get-item",
        &borrowed(&user),
        Some(json!({ "select": { "_id": true } })),
    )
    .await?;
    assert_eq!(invalid_status, StatusCode::BAD_REQUEST);
    Ok(())
}

#[test]
fn parse_sanitized_body_rejects_non_object_and_error_response_maps_all_db_errors() {
    let non_obj = parse_sanitized_body(&Bytes::from_static(b"[1, 2, 3]"));
    assert!(matches!(non_obj, Err(DbError::BadData(_))));

    for (err, want_status) in [
        (
            DbError::ReauthenticationRequired {
                message: "confirm".to_string(),
                purpose: "OwnSignIn".to_string(),
            },
            StatusCode::BAD_REQUEST,
        ),
        (
            DbError::NameTaken {
                message: "name taken".to_string(),
                key_columns: vec!["name".to_string()],
                constraint: None,
                taken_by: None,
            },
            StatusCode::BAD_REQUEST,
        ),
        (
            DbError::ValueTaken {
                message: "value taken".to_string(),
                field: Some("email".to_string()),
                key_columns: vec!["email".to_string()],
                constraint: None,
                taken_by: None,
            },
            StatusCode::BAD_REQUEST,
        ),
        (
            DbError::Conflict("conflict".to_string()),
            StatusCode::CONFLICT,
        ),
        (
            DbError::Database("connection reset".to_string()),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ] {
        let resp = error_response(&err, Some("req-123"));
        assert_eq!(resp.status(), want_status, "{err:?}");
    }
}

/// A column the caller may not write is counted with the refusals, on a create and on an update,
/// and answered as bad data.
#[test]
fn a_refused_column_is_counted_as_a_refusal() {
    for operation in ["create", "update"] {
        let refused = DbError::BadData(format!(
            "User is not allowed to {operation} on name column of Monitor. You need one of these permissions: Project Owner."
        ));
        assert_eq!(
            fault_of_db_error(&refused),
            (FaultClass::ExpectedDenial, "ColumnWriteRefusedException")
        );
        assert_eq!(
            error_response(&refused, None).status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        fault_of_db_error(&DbError::BadData("The name is too long.".to_string())),
        (FaultClass::UserError, "BadDataException")
    );
}

/// What a body holds is copied once while it is read.
#[cfg(target_os = "linux")]
#[test]
fn a_nested_body_takes_as_much_memory_as_a_flat_one() -> Result<(), Box<dyn std::error::Error>> {
    let (levels, values) = (40, vec![r#"{"b":1}"#; 20_000].join(","));
    let (opened, closed) = (r#"{"a":"#.repeat(levels), "}".repeat(levels));
    let body = format!("{opened}[{values}]{closed}");
    let before = ou_testkit::most_memory_kb()?;

    let read = parse_sanitized_body(&Bytes::from(body.clone()))?;

    let taken = ou_testkit::most_memory_kb()? - before;
    assert!(taken < 100_000, "{taken} kB");
    assert_eq!(serde_json::to_string(&read)?, body);
    Ok(())
}

/// A filter is not copied for each group it is nested in while its columns are checked: groups hold
/// no groups, and a request nobody has signed in for is told so before they are followed.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_nested_filter_takes_no_more_memory_than_its_body(
) -> Result<(), Box<dyn std::error::Error>> {
    let app = build_test_app()?.app;
    let filter = vec![r#"{"":{"":{"":0}}}"#; 8_000].join(",");
    let nested_in = |levels: usize| {
        let (opened, closed) = (
            r#"{"filterGroups":{"_type":"FilterGroups","groups":["#.repeat(levels),
            "]}}".repeat(levels),
        );
        format!(r#"{{"query":{opened}{{"note":[{filter}]}}{closed}}}"#)
    };
    let count = async |body: String| -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let request = Request::post("/api/reseller/count").body(Body::from(body))?;
        let response = app.clone().oneshot(request).await?;
        let status = response.status();
        let body = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&body)?))
    };
    // The same filter in the one group it may stand in, its column refused by the compiler.
    let (status, refusal) = count(nested_in(1)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    let flat = ou_testkit::most_memory_kb()?;

    let (status, refusal) = count(nested_in(40)).await?;

    let taken = ou_testkit::most_memory_kb()? - flat;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert_eq!(
        refusal["error"],
        "FilterGroups cannot be nested inside another FilterGroups or relation filter."
    );
    assert!(taken < 50_000, "{taken} kB");
    Ok(())
}

/// Nor is a name of a filter looked for among all those that stand before it.
#[tokio::test]
async fn a_filter_by_many_unknown_fields_is_refused_at_once(
) -> Result<(), Box<dyn std::error::Error>> {
    let app = build_test_app()?.app;
    let names: Vec<String> = (0..50_000).map(|field| format!("field{field}")).collect();
    let by_each: Map<String, Value> = names.iter().cloned().map(|name| (name, json!(0))).collect();
    let searched = json!({ "_type": "MultiSearch", "value": "a", "fields": names });
    let in_a_group = json!({ "_type": "FilterGroups", "groups": [by_each] });
    for (path, body) in [
        ("count", json!({ "query": { "search": searched } })),
        ("count", json!({ "query": { "filterGroups": in_a_group } })),
        ("count", json!({ "query": by_each })),
        ("count-by-group", json!({ "query": {}, "groupBy": names })),
    ] {
        let path = format!("/api/reseller/{path}");
        let started = Instant::now();
        let (status, _, answer) = send_req(&app, Method::POST, &path, &[], Some(body)).await?;
        let took = started.elapsed();
        let answer = String::from_utf8_lossy(&answer);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert!(took < Duration::from_secs(2), "{took:?}: {answer}");
    }
    Ok(())
}

/// The bytes of a file are held as text, and not as a value for each.
#[test]
fn an_upload_is_read_in_little_more_memory_than_its_file() -> Result<(), Box<dyn std::error::Error>>
{
    let file = |bytes: Value| json!({ "data": { "name": "a.bin", "file": bytes } });
    let bytes = vec![200_u8; 3_000_000];
    let numbers = vec!["200"; bytes.len()].join(",");
    let sent = format!(r#"{{"_type":"Buffer","value":{{"type":"Buffer","data":[{numbers}]}}}}"#);
    drop(numbers);
    let body = Bytes::from(format!(r#"{{"data":{{"name":"a.bin","file":{sent}}}}}"#));
    drop(sent);
    let table = find_pg_table("File").ok_or("File")?;
    #[cfg(target_os = "linux")]
    let before = ou_testkit::most_memory_kb()?;

    let read = parse_record_body(table, &body)?;

    #[cfg(target_os = "linux")]
    {
        let taken = ou_testkit::most_memory_kb()? - before;
        assert!(taken < 40_000, "{taken} kB");
    }
    assert_eq!(Value::Object(read), file(ou_wire::hold_bytes(&bytes)));

    // Everywhere else a body stands as it was sent.
    let label = find_pg_table("Label").ok_or("Label")?;
    let sent = r#"{"data":{"file":{"_type":"Buffer","value":{"type":"Buffer","data":[1,2]}}}}"#;
    let read = parse_record_body(label, &Bytes::from(sent))?;
    assert_eq!(Value::Object(read), serde_json::from_str::<Value>(sent)?);
    Ok(())
}

/// What takes a value for each of its numbers is held to as many of them as any other request.
#[test]
fn numbers_that_are_no_file_are_refused_before_they_take_memory(
) -> Result<(), Box<dyn std::error::Error>> {
    let table = find_pg_table("File").ok_or("File")?;
    for number in ["0", "256"] {
        let numbers = vec![number; 3_000_000].join(",");
        let body = Bytes::from(format!(r#"{{"data":{{"file":[{numbers}]}}}}"#));
        drop(numbers);
        #[cfg(target_os = "linux")]
        let before = ou_testkit::most_memory_kb()?;

        let read = parse_record_body(table, &body);

        #[cfg(target_os = "linux")]
        {
            let taken = ou_testkit::most_memory_kb()? - before;
            assert!(taken < 100_000, "{taken} kB");
        }
        assert!(matches!(
            read,
            Err(DbError::BadData(why)) if why.starts_with("The request body holds more than 1,000,000 JSON values")
        ));
    }
    Ok(())
}

/// `A4-T8-01`: `BaseApiRouter` enforces `ServerProducts` `ProductWriteRefusal` across
/// create, update-item, delete-item, and move-item when a product is switched off, while
/// reads (`get-list`, `count`) remain allowed.
#[tokio::test]
async fn base_api_router_enforces_server_products_write_refusal(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let auth = Arc::new(InMemoryAuthResolver::new("test-secret"));
    auth.add_project(ProjectAuthState {
        project_id: P1.into(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        U1,
        UserGlobalAccessPermission {
            project_ids: vec![P1.into()],
            global_permissions: vec!["CurrentUser".into()],
        },
    );
    auth.set_user_tenant_permissions(
        U1,
        P1,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        vec![T1.into()],
    );

    // Seed an existing IncidentState directly in the executor so reads/updates/deletes/moves target it.
    let state_table = ou_db_pg::find_table("IncidentState").ok_or("IncidentState")?;
    let state_id = Uuid::new_v4().to_string();
    let seed_service = Arc::new(PgService::new(exec.clone(), PgServiceConfig::default()));
    seed_service
        .create(
            state_table,
            json!({
                "_id": state_id,
                "projectId": P1,
                "name": "Investigating",
                "color": "#ff0000",
                "order": 1
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;

    // Keep only `monitors` on -> `Incidents` is switched off.
    let server_products = ServerProducts::new(seed_service, "monitors", false);
    let service_config = PgServiceConfig {
        rbac: RbacEngine::new().with_server_products(server_products),
        ..PgServiceConfig::default()
    };

    let cfg = BaseApiConfig {
        executor: exec,
        auth_resolver: auth.clone(),
        service_config,
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    };
    let app = BaseApiRouter::build(cfg);
    let jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: U1.into(),
        is_master_admin: true,
        session_id: None,
        exp: Some(4_000_000_000),
    })?;
    let user_hdrs = vec![
        ("authorization", format!("Bearer {jwt}")),
        ("tenantid", P1.to_string()),
    ];

    // Reads succeed while product is off.
    let (status, list) =
        post_json(&app, "/api/incident-state/get-list", &user_hdrs, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["count"], json!(1));

    let expected_error = product_off_message(OffProduct {
        product: ProductKey::Incidents,
        reason: ServerProductOffReason::SwitchedOff,
    });

    // Create, update-item, delete-item, and move are refused (even for master admin!).
    let (status, body) = post_json(
        &app,
        "/api/incident-state",
        &user_hdrs,
        json!({ "data": { "name": "Resolved", "color": "#00ff00", "order": 2 } }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"], json!(expected_error));

    let (status, body) = post_json(
        &app,
        &format!("/api/incident-state/{state_id}/update-item"),
        &user_hdrs,
        json!({ "data": { "name": "Renamed" } }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"], json!(expected_error));

    let (status, body) = post_json(
        &app,
        &format!("/api/incident-state/{state_id}/move"),
        &user_hdrs,
        json!({ "order": 1 }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"], json!(expected_error));

    let (status, body) = post_json(
        &app,
        &format!("/api/incident-state/{state_id}/delete-item"),
        &user_hdrs,
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"], json!(expected_error));

    Ok(())
}

#[test]
fn parse_bodies_accept_utf8_bom_lone_surrogates_and_overflow_numbers(
) -> Result<(), Box<dyn std::error::Error>> {
    let bom_body = Bytes::from_static(b"\xef\xbb\xbf{\"data\":{\"name\":\"L1\"}}");
    let parsed = parse_sanitized_body(&bom_body)?;
    assert_eq!(parsed["data"]["name"], json!("L1"));

    let surrogate_body = Bytes::from_static(br#"{"data":{"description":"cut \ud83d"}}"#);
    let parsed = parse_sanitized_body(&surrogate_body)?;
    assert_eq!(parsed["data"]["description"], json!("cut \u{fffd}"));

    let overflow_body = Bytes::from_static(br#"{"data":{"score":1e400}}"#);
    let parsed = parse_sanitized_body(&overflow_body)?;
    assert_eq!(parsed["data"]["score"], Value::Null);

    // Tables with `bytea` columns go through `parse_record_body` and must accept the same shapes.
    let file_table = find_pg_table("File").ok_or("File table missing")?;
    let file_bom = Bytes::from_static(b"\xef\xbb\xbf{\"data\":{\"name\":\"cut \\ud83d\"}}");
    let parsed_file = parse_record_body(file_table, &file_bom)?;
    assert_eq!(parsed_file["data"]["name"], json!("cut \u{fffd}"));

    // Invalid raw UTF-8 bytes are still refused.
    assert!(parse_sanitized_body(&Bytes::from_static(b"{\"a\":\"\xff\"}")).is_err());
    Ok(())
}

#[test]
fn many_ids_of_an_ownership_request_are_read_in_a_time_in_line_with_their_number() {
    let ids = ou_testkit::very_many_ids();
    let body = Map::from_iter([("ids".to_string(), json!(ids))]);
    let asked = record_ownership_ids(&body).unwrap_or_default();
    let asked: Vec<String> = asked.iter().map(Uuid::to_string).collect();
    assert_eq!(asked, ids[..200]);
}
