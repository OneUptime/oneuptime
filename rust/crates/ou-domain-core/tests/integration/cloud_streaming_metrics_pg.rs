//! Live PostgreSQL integration tests for Wave 2 Group D (`#14158`, `#14159`, `#13942`):
//! - AWS/GCP `stream-key` issuance & 24h rotation (`streamKeyHashes`, never plaintext, `no-store`)
//! - GCP `pushServiceAccount` derivation (including domain-scoped project IDs)
//! - Azure-only `start-streaming` (`streamState` offset preservation) & `stop-streaming`
//! - Caller-scoped `CloudResource` label RBAC (`@AccessControlColumn("labels")` via `PgService::find_by`)
//! - Full `CloudAddedMetric` lifecycle (`/published` `canEdit`, `/add` 10-cap & type promotion, `/keep-for`, `/remove`)

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{
    testing::fresh_pool, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::cloud_parity::{
    sha256_hex, ADDED_METRIC_ALREADY_READ, ADDED_METRIC_RESOURCE_FULL,
    AZURE_ONLY_STREAMING_MESSAGE, CLOUD_RESOURCE_NOT_FOUND_MESSAGE,
    GCP_MISSING_KEY_PROJECT_MESSAGE,
};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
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
            Some(json!({ "pollIntervalInMinutes": 5 })),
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
    assert_eq!(vis_pub["readIntervalInMinutes"], 5);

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
