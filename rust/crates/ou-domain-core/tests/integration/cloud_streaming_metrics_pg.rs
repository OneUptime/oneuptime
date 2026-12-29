//! Live PostgreSQL integration tests for Wave 2 Group D (`#14158`, `#14159`, `#13942`):
//! - AWS/GCP `stream-key` issuance & 24h rotation (`streamKeyHashes`, never plaintext, `no-store`)
//! - GCP `pushServiceAccount` derivation (including domain-scoped project IDs)
//! - Azure-only `start-streaming` (`streamState` offset preservation) & `stop-streaming`
//! - Caller-scoped `CloudResource` label RBAC (`@AccessControlColumn("labels")` via `PgService::find_by`)
//! - Full `CloudAddedMetric` lifecycle (`/published` `canEdit`, `/add` 10-cap & type promotion, `/keep-for`, `/remove`)

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Body;
use axum::extract::State as AxumState;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::routing::any;
use axum::{Json, Router};
use base64::Engine as _;
use chrono::Utc;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_crypto::encrypt;
use ou_db_pg::{
    testing::fresh_pool, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::cloud_connections::{
    sha256_hex, ADDED_METRIC_ALREADY_READ, ADDED_METRIC_RESOURCE_FULL,
    AZURE_ONLY_STREAMING_MESSAGE, CLOUD_RESOURCE_NOT_FOUND_MESSAGE,
    GCP_MISSING_KEY_PROJECT_MESSAGE,
};
use ou_domain_core::cloud_reads::gcp_split::rank_key as gcp_rank_key;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_security::{Clock, ManualClock};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    jwt: &str,
    project_id: Uuid,
    body: Option<Value>,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", format!("user-token={jwt}"))
        .header(HEADER_PROJECT_ID, project_id.to_string());
    let req_body = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(b.to_string())
    } else {
        Body::empty()
    };
    let resp = app.clone().oneshot(builder.body(req_body)?).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, headers, val))
}

#[tokio::test]
async fn group_d_cloud_streaming_rotation_azure_state_label_rbac_and_added_metrics() -> TestResult {
    let (_pg_db, pool) = or_skip!(fresh_pool().await?);

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let scoped_reader_id = Uuid::new_v4();
    let label_public = Uuid::new_v4();
    let label_secret = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Cloud Parity Co', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("cloud-parity-{project_id}"))
    .execute(&pool)
    .await?;

    for (uid, email, name) in [
        (owner_id, "owner@cloud-parity.test", "Owner"),
        (
            scoped_reader_id,
            "scoped@cloud-parity.test",
            "Scoped Reader",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version")
               VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(name)
        .bind(format!("user-{uid}"))
        .execute(&pool)
        .await?;
    }

    for (lid, name, color) in [
        (label_public, "Public", "#2ecc71"),
        (label_secret, "Restricted", "#e74c3c"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
               VALUES ($1, $2, $3, $4, $5, 1)"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(format!("lbl-{lid}"))
        .bind(color)
        .execute(&pool)
        .await?;
    }

    let aws_conn = Uuid::new_v4();
    let gcp_conn = Uuid::new_v4();
    let gcp_no_proj_conn = Uuid::new_v4();
    let azure_conn = Uuid::new_v4();

    for (cid, name, provider, config) in [
        (
            aws_conn,
            "AWS Prod",
            "aws",
            // As the Dashboard's form saves it.
            Some(json!({ "readIntervalInMinutes": "30" })),
        ),
        (
            gcp_conn,
            "GCP Prod",
            "gcp",
            Some(json!({ "keyProjectId": "example.com:prod-cloud-99" })),
        ),
        (gcp_no_proj_conn, "GCP Legacy", "gcp", None),
        (azure_conn, "Azure Prod", "azure", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "config",
               "secrets", "isEnabled", "version")
               VALUES ($1, $2, $3, $4, $5, '{}', true, 1)"#,
        )
        .bind(cid)
        .bind(project_id)
        .bind(name)
        .bind(provider)
        .bind(config)
        .execute(&pool)
        .await?;
    }

    let cr_visible = Uuid::new_v4();
    let cr_restricted = Uuid::new_v4();
    for (crid, name, inst, label_id) in [
        (cr_visible, "public-vm", "i-pub001", label_public),
        (cr_restricted, "secret-vm", "i-sec002", label_secret),
    ] {
        let arn = format!("arn:aws:ec2:us-east-1:123456789012:instance/{inst}");
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug",
               "resourceIdentifier", "cloudProvider", "cloudResourceType",
               "cloudAccountId", "cloudRegion", "providerResourceId",
               "cloudConnectionId", "version")
               VALUES ($1, $2, $3, $4, $5, 'aws', 'AWS::EC2::Instance',
               '123456789012', 'us-east-1', $5, $6, 1)"#,
        )
        .bind(crid)
        .bind(project_id)
        .bind(name)
        .bind(format!("cr-{crid}"))
        .bind(arn)
        .bind(aws_conn)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResourceLabel" ("cloudResourceId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(crid)
        .bind(label_id)
        .execute(&pool)
        .await?;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new("cloud-parity-pg-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        owner_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );
    resolver.set_user_global_permissions(
        scoped_reader_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        scoped_reader_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission {
                label_ids: vec![label_public.to_string()],
                ..UserPermission::allow("ReadCloudResource")
            }],
        },
        Vec::new(),
    );
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    let scoped_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: scoped_reader_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;

    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        store,
    ));
    let app = build_router(state);

    // -----------------------------------------------------------------------
    // 1. #14158 — AWS stream-key issuance & 24h rotation
    // -----------------------------------------------------------------------
    let (st, hdrs, k1_json) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/{aws_conn}/stream-key"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "aws stream-key 1 failed: {k1_json}");
    assert_eq!(
        hdrs.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let key1 = k1_json["streamKey"].as_str().ok_or("no key1")?;
    assert!(key1.starts_with(&format!("oucs_{aws_conn}_")));
    assert_eq!(k1_json["previousKeyWorksUntil"], Value::Null);
    assert_eq!(k1_json["pushServiceAccount"], Value::Null);

    let (st, _, k2_json) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/{aws_conn}/stream-key"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "aws stream-key 2 failed: {k2_json}");
    let key2 = k2_json["streamKey"].as_str().ok_or("no key2")?;
    assert_ne!(key1, key2);
    assert!(k2_json["previousKeyWorksUntil"].is_string());

    let pg_hashes: Value =
        sqlx::query_scalar(r#"SELECT "streamKeyHashes" FROM "CloudConnection" WHERE "_id" = $1"#)
            .bind(aws_conn)
            .fetch_one(&pool)
            .await?;
    assert_eq!(pg_hashes["current"]["hash"], sha256_hex(key2));
    assert_eq!(pg_hashes["previous"][0]["hash"], sha256_hex(key1));
    assert!(!pg_hashes.to_string().contains(key1));
    assert!(!pg_hashes.to_string().contains(key2));

    // -----------------------------------------------------------------------
    // 2. #14158 — GCP stream-key with domain-scoped keyProjectId + missing refusal
    // -----------------------------------------------------------------------
    let (st, _, gcp_json) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/{gcp_conn}/stream-key"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "gcp stream-key failed: {gcp_json}");
    let expected_sa = format!(
        "oneuptime-push-{}@prod-cloud-99.example.com.iam.gserviceaccount.com",
        &gcp_conn.to_string().replace('-', "")[..8]
    );
    assert_eq!(gcp_json["pushServiceAccount"], expected_sa);

    let (st, _, gcp_err) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/{gcp_no_proj_conn}/stream-key"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(gcp_err["message"], GCP_MISSING_KEY_PROJECT_MESSAGE);

    // -----------------------------------------------------------------------
    // 3. #14158 — Azure start-streaming (offset preservation) & stop-streaming
    // -----------------------------------------------------------------------
    let sub1 = Uuid::new_v4();
    let sub2 = Uuid::new_v4();

    let (st, _, aws_start_err) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/{aws_conn}/start-streaming"),
        &owner_jwt,
        project_id,
        Some(json!({ "hostSubscriptionId": sub1 })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(aws_start_err["message"], AZURE_ONLY_STREAMING_MESSAGE);

    sqlx::query(r#"UPDATE "CloudConnection" SET "streamState" = $2 WHERE "_id" = $1"#)
        .bind(azure_conn)
        .bind(json!({ "hostSubscriptionId": sub1.to_string(), "offsets": { "logs/0": "99" } }))
        .execute(&pool)
        .await?;

    let (st, _, start_json) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/{azure_conn}/start-streaming"),
        &owner_jwt,
        project_id,
        Some(json!({ "hostSubscriptionId": sub1 })),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "azure start-streaming failed: {start_json}"
    );
    assert!(start_json["startedAt"].is_string());

    let kept_state: Value =
        sqlx::query_scalar(r#"SELECT "streamState" FROM "CloudConnection" WHERE "_id" = $1"#)
            .bind(azure_conn)
            .fetch_one(&pool)
            .await?;
    assert_eq!(kept_state["offsets"]["logs/0"], "99");

    // Switching subscriptions resets offsets.
    let (st, _, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/{azure_conn}/start-streaming"),
        &owner_jwt,
        project_id,
        Some(json!({ "hostSubscriptionId": sub2 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let reset_state: Value =
        sqlx::query_scalar(r#"SELECT "streamState" FROM "CloudConnection" WHERE "_id" = $1"#)
            .bind(azure_conn)
            .fetch_one(&pool)
            .await?;
    assert_eq!(reset_state["hostSubscriptionId"], sub2.to_string());
    assert_eq!(reset_state["offsets"], json!({}));

    // stop-streaming clears streamKeyHashes & streamKeyCreatedAt while KEEPING streamState!
    let (st, _, stop_json) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/{azure_conn}/stop-streaming"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stop_json, json!({ "stopped": true }));
    let after_stop = sqlx::query(
        r#"SELECT "streamKeyHashes", "streamKeyCreatedAt", "streamState"
           FROM "CloudConnection" WHERE "_id" = $1"#,
    )
    .bind(azure_conn)
    .fetch_one(&pool)
    .await?;
    assert!(after_stop
        .try_get::<Option<Value>, _>("streamKeyHashes")?
        .is_none());
    assert!(after_stop
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("streamKeyCreatedAt")?
        .is_none());
    assert!(after_stop
        .try_get::<Option<Value>, _>("streamState")?
        .is_some());

    // -----------------------------------------------------------------------
    // 4. #14159 + #13942 — Caller-scoped CloudResource label RBAC & Added Metrics
    // -----------------------------------------------------------------------
    let (st, _, vis_pub) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{cr_visible}/published"),
        &scoped_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "scoped visible published failed: {vis_pub}"
    );
    assert_eq!(vis_pub["canEdit"], false);
    assert_eq!(vis_pub["resourcesOfType"], 2);
    assert_eq!(vis_pub["readIntervalInMinutes"], 30);

    // Label-scoped reader CANNOT see cr_restricted (different label)!
    let (st, _, blocked_pub) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{cr_restricted}/published"),
        &scoped_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "expected label refusal: {blocked_pub}"
    );
    assert_eq!(blocked_pub["message"], CLOUD_RESOURCE_NOT_FOUND_MESSAGE);

    // Owner gets canEdit: true, adds CPUUtilization, promotes to type-wide, keep-for, hits 10-cap, removes.
    let (st, _, owner_pub) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{cr_visible}/published"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(owner_pub["canEdit"], true);

    let (st, _, add_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{cr_visible}/add"),
        &owner_jwt,
        project_id,
        Some(json!({
            "name": "CPUUtilization",
            "scope": "resource",
            "namespace": "AWS/EC2",
            "aggregation": "Average",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "add resource metric failed: {add_res}");
    assert_eq!(add_res["addedMetrics"].as_array().map(Vec::len), Some(1));

    // Duplicate refusal.
    let (st, _, dup_err) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{cr_visible}/add"),
        &owner_jwt,
        project_id,
        Some(json!({
            "name": "CPUUtilization",
            "scope": "resource",
            "namespace": "AWS/EC2",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(dup_err["message"], ADDED_METRIC_ALREADY_READ);

    // Promote to type-wide -> replaces resource-scoped entry.
    let (st, _, add_type) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{cr_visible}/add"),
        &owner_jwt,
        project_id,
        Some(json!({
            "name": "CPUUtilization",
            "scope": "type",
            "namespace": "AWS/EC2",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "add type metric failed: {add_type}");
    assert_eq!(add_type["addedMetrics"].as_array().map(Vec::len), Some(1));
    let type_key = add_type["added"]["key"]
        .as_str()
        .ok_or("no type key")?
        .to_string();

    // keep-for converts type-wide to resource-scoped for cr_visible alone.
    let (st, _, keep_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{cr_visible}/keep-for"),
        &owner_jwt,
        project_id,
        Some(json!({ "key": type_key, "cloudResourceIds": [cr_visible] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "keep-for failed: {keep_res}");
    assert_eq!(keep_res["addedMetrics"][0]["scope"], "resource");
    let res_key = keep_res["addedMetrics"][0]["key"]
        .as_str()
        .ok_or("no kept key")?
        .to_string();

    // Fill remaining 9 slots for cr_visible -> 11th rejected with exact 10-cap message!
    for i in 1..10 {
        let (st, _, m) = send_json(
            &app,
            Method::POST,
            &format!("/api/cloud-connection/resource-metrics/{cr_visible}/add"),
            &owner_jwt,
            project_id,
            Some(json!({
                "name": format!("ExtraMetric{i}"),
                "scope": "resource",
                "namespace": "AWS/EC2",
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "add metric {i} failed: {m}");
    }
    let (st, _, cap_err) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{cr_visible}/add"),
        &owner_jwt,
        project_id,
        Some(json!({
            "name": "OverflowMetric11",
            "scope": "resource",
            "namespace": "AWS/EC2",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(cap_err["message"], ADDED_METRIC_RESOURCE_FULL);

    // What reads an added metric (#15682) returns real reader results for added metrics and
    // refuses unknown keys.
    let (st, _, readers) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{cr_visible}/readers"),
        &owner_jwt,
        project_id,
        Some(json!({ "key": res_key })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{readers}");
    assert_eq!(readers["readers"], json!([]));
    assert_eq!(readers["hidden"], json!(0));
    assert_eq!(readers["uncheckedKinds"], json!([]));
    assert_eq!(readers["hiddenByKind"], json!({}));

    let (st, _, not_added) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{cr_visible}/readers"),
        &owner_jwt,
        project_id,
        Some(json!({ "key": "resource|aws::ec2::instance|nowhere|aws/ec2|nothing" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{not_added}");
    assert_eq!(
        not_added["message"],
        "This metric is not added to what this resource's cloud connection reads."
    );

    // Why a key metric did not report (#15682) explains catalog key metrics of the resource.
    let (st, _, unreported) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{cr_visible}/unreported"),
        &owner_jwt,
        project_id,
        Some(json!({ "keys": ["aws/ec2|cpuutilization"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{unreported}");
    assert_eq!(
        unreported["metrics"].as_array().map(Vec::len),
        Some(1),
        "{unreported}"
    );
    assert_eq!(unreported["metrics"][0]["key"], "aws/ec2|cpuutilization");
    assert_eq!(unreported["metrics"][0]["name"], "CPUUtilization");

    // Remove CPUUtilization by key -> 9 remain persisted in Postgres CloudConnection.addedMetrics!
    let (st, _, rem_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{cr_visible}/remove"),
        &owner_jwt,
        project_id,
        Some(json!({ "key": res_key })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "remove failed: {rem_res}");
    assert_eq!(rem_res["addedMetrics"].as_array().map(Vec::len), Some(9));

    let pg_added: Value =
        sqlx::query_scalar(r#"SELECT "addedMetrics" FROM "CloudConnection" WHERE "_id" = $1"#)
            .bind(aws_conn)
            .fetch_one(&pool)
            .await?;
    assert_eq!(pg_added["metrics"].as_array().map(Vec::len), Some(9));

    Ok(())
}

fn mock_gcp_service_account_json(gcp_project: &str) -> Result<String, Box<dyn std::error::Error>> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'static> = key.as_der()?;
    let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        body.as_bytes()
            .chunks(64)
            .map(|c| String::from_utf8_lossy(c).to_string())
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(json!({
        "type": "service_account",
        "project_id": gcp_project,
        "private_key_id": "0123456789abcdef0123",
        "client_email": format!("reader@{gcp_project}.iam.gserviceaccount.com"),
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

#[derive(Default)]
struct MockCloudCounters {
    aws_list_calls: AtomicUsize,
    aws_data_calls: AtomicUsize,
    azure_def_calls: AtomicUsize,
    gcp_desc_calls: AtomicUsize,
}

async fn mock_cloud_handler(
    AxumState(counters): AxumState<Arc<MockCloudCounters>>,
    req: Request<Body>,
) -> (StatusCode, Json<Value>) {
    let path = req.uri().path().to_string();
    let target = req
        .headers()
        .get("x-amz-target")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if path.starts_with("/aws/monitoring/") {
        if target.ends_with(".ListMetrics") {
            counters.aws_list_calls.fetch_add(1, Ordering::Relaxed);
            return (
                StatusCode::OK,
                Json(json!({
                    "Metrics": [
                        {
                            "Namespace": "AWS/RDS",
                            "MetricName": "CPUUtilization",
                            "Dimensions": [{ "Name": "DBInstanceIdentifier", "Value": "orders-db" }]
                        },
                        {
                            "Namespace": "AWS/RDS",
                            "MetricName": "SwapUsage",
                            "Dimensions": [{ "Name": "DBInstanceIdentifier", "Value": "orders-db" }]
                        },
                        {
                            "Namespace": "AWS/RDS",
                            "MetricName": "CustomAdded",
                            "Dimensions": [{ "Name": "DBInstanceIdentifier", "Value": "orders-db" }]
                        },
                        {
                            "Namespace": "AWS/RDS",
                            "MetricName": "PerAzLatency",
                            "Dimensions": [
                                { "Name": "DBInstanceIdentifier", "Value": "orders-db" },
                                { "Name": "AvailabilityZone", "Value": "us-east-1a" }
                            ]
                        },
                        {
                            "Namespace": "AWS/RDS",
                            "MetricName": "PerAzLatency",
                            "Dimensions": [
                                { "Name": "DBInstanceIdentifier", "Value": "orders-db" },
                                { "Name": "AvailabilityZone", "Value": "us-east-1b" }
                            ]
                        }
                    ]
                })),
            );
        }
        if target.ends_with(".GetMetricData") {
            counters.aws_data_calls.fetch_add(1, Ordering::Relaxed);
            return (
                StatusCode::OK,
                Json(json!({
                    "MetricDataResults": [
                        { "Id": "u3", "Timestamps": [1700000000], "Values": [42.0] }
                    ]
                })),
            );
        }
    }

    if path.starts_with("/azure-login/") {
        return (
            StatusCode::OK,
            Json(json!({ "access_token": "az-tok", "expires_in": 3600 })),
        );
    }
    if path.contains("/providers/Microsoft.Insights/metricDefinitions") {
        counters.azure_def_calls.fetch_add(1, Ordering::Relaxed);
        return (
            StatusCode::OK,
            Json(json!({
                "value": [
                    {
                        "name": { "value": "Percentage CPU", "localizedValue": "Percentage CPU" },
                        "unit": "Percent",
                        "primaryAggregationType": "Average",
                        "supportedAggregationTypes": ["Average", "Maximum"],
                        "metricAvailabilities": [{ "timeGrain": "PT1M" }]
                    },
                    {
                        "name": { "value": "Data Disk Queue Depth", "localizedValue": "Data Disk Queue Depth" },
                        "displayDescription": "Current queue depth on data disks",
                        "unit": "Count",
                        "primaryAggregationType": "Average",
                        "supportedAggregationTypes": ["Average"],
                        "metricAvailabilities": [{ "timeGrain": "PT1M" }],
                        "dimensions": [{ "value": "LUN", "localizedValue": "Disk LUN" }]
                    },
                    {
                        "name": { "value": "CoarseMetric", "localizedValue": "Coarse Metric" },
                        "unit": "Count",
                        "primaryAggregationType": "Total",
                        "metricAvailabilities": [{ "timeGrain": "P1D" }]
                    },
                    {
                        "name": { "value": "DimRequiredNoValid", "localizedValue": "Dim Required" },
                        "unit": "Count",
                        "primaryAggregationType": "Total",
                        "isDimensionRequired": true,
                        "metricAvailabilities": [{ "timeGrain": "PT1M" }],
                        "dimensions": []
                    }
                ]
            })),
        );
    }

    if path == "/gcp-token" {
        return (
            StatusCode::OK,
            Json(json!({ "access_token": "gcp-tok", "expires_in": 3600 })),
        );
    }
    if path.contains("/metricDescriptors") {
        counters.gcp_desc_calls.fetch_add(1, Ordering::Relaxed);
        return (
            StatusCode::OK,
            Json(json!({
                "metricDescriptors": [
                    {
                        "type": "cloudsql.googleapis.com/database/cpu/utilization",
                        "displayName": "CPU utilization",
                        "unit": "10^2.%",
                        "metricKind": "GAUGE",
                        "valueType": "DOUBLE",
                        "launchStage": "GA",
                        "monitoredResourceTypes": ["cloudsql_database"]
                    },
                    {
                        "type": "cloudsql.googleapis.com/database/postgresql/num_backends",
                        "displayName": "Backends",
                        "unit": "By",
                        "metricKind": "DELTA",
                        "valueType": "INT64",
                        "launchStage": "GA",
                        "monitoredResourceTypes": ["cloudsql_database"],
                        "labels": [{ "key": "protocol", "valueType": "STRING" }]
                    },
                    {
                        "type": "cloudsql.googleapis.com/database/old_metric",
                        "displayName": "Old Metric",
                        "unit": "1",
                        "metricKind": "GAUGE",
                        "valueType": "DOUBLE",
                        "launchStage": "DEPRECATED",
                        "monitoredResourceTypes": ["cloudsql_database"]
                    },
                    {
                        "type": "cloudsql.googleapis.com/database/text_metric",
                        "displayName": "Text Metric",
                        "unit": "",
                        "metricKind": "GAUGE",
                        "valueType": "STRING",
                        "launchStage": "GA",
                        "monitoredResourceTypes": ["cloudsql_database"]
                    }
                ]
            })),
        );
    }

    (StatusCode::NOT_FOUND, Json(json!({ "error": path })))
}

#[tokio::test]
async fn live_published_metrics_discovers_aws_azure_gcp_enforces_rate_limit_and_persists_learned_units(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let counters = Arc::new(MockCloudCounters::default());
    let mock_router = Router::new()
        .route("/{*path}", any(mock_cloud_handler))
        .with_state(Arc::clone(&counters));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });
    let base_url = format!("http://{addr}");

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let enc_secret = "published-metrics-enc-secret";
    let jwt_secret = "published-metrics-jwt-secret";

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'CloudPub', $2)"#,
    )
    .bind(project_id)
    .bind(format!("cloud-pub-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Owner', $2, $3)"#,
    )
    .bind(owner_id)
    .bind(format!("owner-{owner_id}@acme.test"))
    .bind(format!("owner-{owner_id}"))
    .execute(&pool)
    .await?;

    let auth = Arc::new(InMemoryAuthResolver::new(jwt_secret));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        owner_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        owner_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );
    let owner_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;

    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: enc_secret.to_string(),
            ..CoreDomainConfig::default()
        },
        auth,
        Arc::new(PgCoreStore::new(pool.clone())),
    );
    state.clouds = Some(Clouds::local(
        &base_url,
        AwsKeys {
            access_key_id: "AKIATEST".to_string(),
            secret_access_key: "SECRETTEST".to_string(),
            session_token: None,
        },
    )?);
    // The reads of a minute are counted: this one lasts until the test says otherwise.
    let clock = Arc::new(ManualClock::new(u64::try_from(
        Utc::now().timestamp_millis(),
    )?));
    state.set_clock(Arc::clone(&clock) as Arc<dyn Clock>);
    let app = build_router(Arc::new(state));

    // -------------------------------------------------------------------------
    // 1. AWS CloudWatch: ListMetrics + unit probe + learned-unit persistence + sorting
    // -------------------------------------------------------------------------
    let aws_conn = Uuid::new_v4();
    let aws_res = Uuid::new_v4();
    let aws_added_key = format!("resource|aws::rds::dbinstance|{aws_res}|aws/rds|customadded");
    let aws_secrets = encrypt(
        &json!({ "accessKeyId": "AKIATEST", "secretAccessKey": "SECRETTEST" }).to_string(),
        enc_secret,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" (
               "_id", "version", "projectId", "name", "provider",
               "isEnabled", "config", "secrets", "addedMetrics"
           ) VALUES ($1, 1, $2, 'AWS', 'aws', true, $3, $4, $5)"#,
    )
    .bind(aws_conn)
    .bind(project_id)
    .bind(json!({ "authMethod": "aws-access-key", "pollIntervalInMinutes": 5 }))
    .bind(&aws_secrets)
    .bind(json!({
        "metrics": [{
            "key": aws_added_key,
            "provider": "aws",
            "scope": "resource",
            "resourceType": "AWS::RDS::DBInstance",
            "cloudResourceId": aws_res.to_string(),
            "namespace": "AWS/RDS",
            "name": "CustomAdded",
            "aggregation": "Average",
            "unit": "",
            "addedAt": "2026-01-01T00:00:00.000Z"
        }]
    }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudResource" (
               "_id", "version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudProvider", "cloudResourceType", "cloudAccountId", "cloudRegion",
               "cloudConnectionId", "telemetryAttributes"
           ) VALUES ($1, 1, $2, 'orders-db', $3, 'aws:111122223333:us-east-1:orders-db',
                     'aws', 'AWS::RDS::DBInstance', '111122223333', 'us-east-1', $4, $5)"#,
    )
    .bind(aws_res)
    .bind(project_id)
    .bind(format!("orders-db-{aws_res}"))
    .bind(aws_conn)
    .bind(json!({
        "aws.cloudwatch.namespace": "AWS/RDS",
        "aws.cloudwatch.dimension.DBInstanceIdentifier": "orders-db"
    }))
    .execute(&pool)
    .await?;

    let (st, _, aws_pub) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{aws_res}/published"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "aws published failed: {aws_pub}");
    assert_eq!(aws_pub["addedForResource"], 1);
    assert_eq!(aws_pub["canEdit"], true);
    let aws_metrics = aws_pub["metrics"].as_array().ok_or("metrics array")?;
    let aws_names: Vec<&str> = aws_metrics
        .iter()
        .filter_map(|m| m["name"].as_str())
        .collect();
    assert_eq!(
        aws_names,
        vec!["CustomAdded", "PerAzLatency", "SwapUsage", "CPUUtilization"],
        "must sort added -> available -> key: {aws_pub}"
    );
    assert_eq!(aws_metrics[0]["status"], "added");
    assert_eq!(aws_metrics[0]["unit"], "Bytes", "unit learned via probe");
    assert_eq!(aws_metrics[1]["isSplitRequired"], true);
    assert_eq!(
        aws_metrics[1]["splits"],
        json!([{ "name": "AvailabilityZone", "values": 2 }])
    );
    assert_eq!(aws_metrics[2]["unit"], "Bytes", "AWS documented unit");
    assert_eq!(aws_metrics[3]["status"], "key");
    assert_eq!(counters.aws_data_calls.load(Ordering::Relaxed), 1);

    // Learned unit must be persisted back to CloudConnection.addedMetrics in PostgreSQL.
    let saved_added: Value =
        sqlx::query_scalar(r#"SELECT "addedMetrics" FROM "CloudConnection" WHERE "_id" = $1"#)
            .bind(aws_conn)
            .fetch_one(&pool)
            .await?;
    assert_eq!(saved_added["metrics"][0]["unit"], "Bytes");

    // -------------------------------------------------------------------------
    // 2. Azure Monitor: metricDefinitions + azureMetricsInCall + blocks/splits
    // -------------------------------------------------------------------------
    let az_conn = Uuid::new_v4();
    let az_res = Uuid::new_v4();
    let az_secrets = encrypt(
        &json!({ "clientSecret": "az-secret" }).to_string(),
        enc_secret,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" (
               "_id", "version", "projectId", "name", "provider",
               "isEnabled", "config", "secrets"
           ) VALUES ($1, 1, $2, 'Azure', 'azure', true, $3, $4)"#,
    )
    .bind(az_conn)
    .bind(project_id)
    .bind(json!({
        "cloud": "public",
        "tenantId": "11111111-1111-4111-8111-111111111111",
        "clientId": "22222222-2222-4222-8222-222222222222"
    }))
    .bind(&az_secrets)
    .execute(&pool)
    .await?;
    let arm_id =
        "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm-1";
    sqlx::query(
        r#"INSERT INTO "CloudResource" (
               "_id", "version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudProvider", "cloudResourceType", "providerResourceId", "cloudConnectionId"
           ) VALUES ($1, 1, $2, 'vm-1', $3, $4, 'azure', 'Microsoft.Compute/virtualMachines', $4, $5)"#,
    )
    .bind(az_res)
    .bind(project_id)
    .bind(format!("vm-1-{az_res}"))
    .bind(arm_id)
    .bind(az_conn)
    .execute(&pool)
    .await?;

    let (st, _, az_pub) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{az_res}/published"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "azure published failed: {az_pub}");
    assert_eq!(az_pub["addedForResource"], 0);
    assert_eq!(az_pub["azureMetricsInCall"], 1);
    let az_metrics = az_pub["metrics"].as_array().ok_or("azure metrics array")?;
    let az_names: Vec<&str> = az_metrics
        .iter()
        .filter_map(|m| m["name"].as_str())
        .collect();
    assert_eq!(
        az_names,
        vec![
            "Data Disk Queue Depth",
            "CoarseMetric",
            "DimRequiredNoValid",
            "Percentage CPU",
        ]
    );
    assert_eq!(
        az_metrics[0]["splits"],
        json!([{ "name": "LUN", "displayName": "Disk LUN" }])
    );
    assert_eq!(az_metrics[1]["block"], "coarse-grain");
    assert_eq!(az_metrics[2]["block"], "needs-dimension");
    assert_eq!(az_metrics[3]["status"], "key");

    // -------------------------------------------------------------------------
    // 3. GCP Cloud Monitoring: metricDescriptors + aligner/unit + gcpSplitUnranked
    // -------------------------------------------------------------------------
    let gcp_conn = Uuid::new_v4();
    let gcp_res = Uuid::new_v4();
    let gcp_project = "acme-prod-123";
    let sa_json = mock_gcp_service_account_json(gcp_project)?;
    let gcp_secrets = encrypt(
        &json!({ "serviceAccountJson": sa_json }).to_string(),
        enc_secret,
    );
    let unranked_key = gcp_rank_key(
        gcp_project,
        "cloudsql.googleapis.com/database/postgresql/num_backends",
        "ALIGN_RATE",
        "protocol",
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" (
               "_id", "version", "projectId", "name", "provider",
               "isEnabled", "config", "secrets", "pullState"
           ) VALUES ($1, 1, $2, 'GCP', 'gcp', true, $3, $4, $5)"#,
    )
    .bind(gcp_conn)
    .bind(project_id)
    .bind(json!({ "projectId": gcp_project }))
    .bind(&gcp_secrets)
    .bind(json!({
        "gcpSplitUnranked": {
            unranked_key: {
                "at": "2026-01-01T00:00:00.000Z",
                "valuesPerResource": 12,
                "metricType": "cloudsql.googleapis.com/database/postgresql/num_backends",
                "aligner": "ALIGN_RATE",
                "label": "protocol",
                "projectId": gcp_project
            }
        }
    }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudResource" (
               "_id", "version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudProvider", "cloudResourceType", "cloudAccountId", "cloudConnectionId"
           ) VALUES ($1, 1, $2, 'sql-1', $3, 'gcp:acme-prod-123:sql-1',
                     'gcp', 'cloudsql_database', $4, $5)"#,
    )
    .bind(gcp_res)
    .bind(project_id)
    .bind(format!("sql-1-{gcp_res}"))
    .bind(gcp_project)
    .bind(gcp_conn)
    .execute(&pool)
    .await?;

    let (st, _, gcp_pub) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{gcp_res}/published"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "gcp published failed: {gcp_pub}");
    assert_eq!(gcp_pub["addedForResource"], 0);
    let gcp_metrics = gcp_pub["metrics"].as_array().ok_or("gcp metrics array")?;
    let gcp_names: Vec<&str> = gcp_metrics
        .iter()
        .filter_map(|m| m["name"].as_str())
        .collect();
    assert_eq!(
        gcp_names,
        vec![
            "cloudsql.googleapis.com/database/postgresql/num_backends",
            "cloudsql.googleapis.com/database/old_metric",
            "cloudsql.googleapis.com/database/text_metric",
            "cloudsql.googleapis.com/database/cpu/utilization",
        ]
    );
    assert_eq!(gcp_metrics[0]["aggregation"], "ALIGN_RATE");
    assert_eq!(gcp_metrics[0]["unit"], "By/s");
    assert_eq!(
        gcp_metrics[0]["splits"],
        json!([{
            "name": "protocol",
            "isLearnedFromEveryValue": true,
            "learnedValuesPerResource": 12
        }])
    );
    assert_eq!(gcp_metrics[1]["block"], "deprecated");
    assert_eq!(gcp_metrics[2]["block"], "unreadable");
    assert_eq!(gcp_metrics[3]["status"], "key");

    // -------------------------------------------------------------------------
    // 4. Per-connection CloudLiveReadRateLimit (30/min): 31st request returns 400
    // -------------------------------------------------------------------------
    for _ in 0..29 {
        let (st, _, body) = send_json(
            &app,
            Method::POST,
            &format!("/api/cloud-connection/resource-metrics/{aws_res}/published"),
            &owner_jwt,
            project_id,
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "expected OK before limit: {body}");
    }
    let (st, _, limited) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{aws_res}/published"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "expected 400 rate limit: {limited}"
    );
    assert_eq!(
        limited["message"],
        "This cloud connection was asked for resources' metrics many times in the last minute. Try again in a minute."
    );
    clock.advance_ms(60_000);
    let (st, _, body) = send_json(
        &app,
        Method::POST,
        &format!("/api/cloud-connection/resource-metrics/{aws_res}/published"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "a minute later: {body}");

    server.abort();
    Ok(())
}
