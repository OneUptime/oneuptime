//! The crate's error type, how an error goes over the wire, and the guards
//! every route asks before it does anything: who is calling, for which
//! project, with what permissions, and whether the credential may write.

use crate::projects::FakeBilling;
use crate::support::*;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use http_body_util::BodyExt;
use ou_db_pg::{DbError, UserPermission};
use ou_domain_core::{build_api_router, CoreDomainConfig, DomainError, ProjectStore};
use ou_runtime::testing::{answered, unexplained};
use ou_wire::{ErrorField, ExceptionCode};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

#[test]
fn every_error_carries_its_oneuptime_exception_code_and_http_status() {
    let cases = [
        (
            DomainError::BadData(String::new()),
            ExceptionCode::BadDataException,
            400,
        ),
        (
            DomainError::NotAuthenticated(String::new()),
            ExceptionCode::NotAuthenticatedException,
            401,
        ),
        (
            DomainError::PaymentRequired(String::new()),
            ExceptionCode::PaymentRequiredException,
            402,
        ),
        (
            DomainError::Forbidden(String::new()),
            ExceptionCode::ForbiddenException,
            403,
        ),
        (
            DomainError::NotFound(String::new()),
            ExceptionCode::NotFoundException,
            404,
        ),
        (
            DomainError::TenantNotFound(String::new()),
            ExceptionCode::TenantNotFoundException,
            405,
        ),
        (
            DomainError::SsoRequired(String::new()),
            ExceptionCode::SsoAuthorizationException,
            406,
        ),
        (
            DomainError::Conflict(String::new()),
            ExceptionCode::ConflictException,
            409,
        ),
        (
            DomainError::NotAuthorized(String::new()),
            ExceptionCode::NotAuthorizedException,
            422,
        ),
        (
            DomainError::TooManyRequests(String::new()),
            ExceptionCode::TooManyRequestsException,
            429,
        ),
        (
            DomainError::Internal(String::new()),
            ExceptionCode::ServerException,
            500,
        ),
        (
            DomainError::Failed(String::new()),
            ExceptionCode::ServerException,
            500,
        ),
        (
            DomainError::ServiceUnavailable(String::new()),
            ExceptionCode::ServiceUnavailableException,
            503,
        ),
        (
            DomainError::QueryTimeout(String::new()),
            ExceptionCode::QueryTimeoutException,
            504,
        ),
    ];
    for (error, code, status) in cases {
        assert_eq!(error.exception_code(), code, "{error:?}");
        assert_eq!(error.status_code().as_u16(), status, "{error:?}");
    }
}

/// An error from the auth or database layer is answered with the status and
/// the words that layer gives it: the same answer Node sends for the same
/// exception.
#[test]
fn database_and_auth_errors_keep_their_status_and_their_words() {
    let taken = |message: &str| (message.to_string(), vec!["name".to_string()], None);
    let (name_message, name_columns, name_constraint) = taken("That name is taken.");
    let (value_message, value_columns, value_constraint) = taken("That value is taken.");
    let cases = [
        DbError::BadData("Bad data.".to_string()),
        DbError::NameTaken {
            message: name_message,
            key_columns: name_columns,
            constraint: name_constraint,
            taken_by: None,
        },
        DbError::ValueTaken {
            message: value_message,
            key_columns: value_columns,
            constraint: value_constraint,
            field: None,
            taken_by: None,
        },
        DbError::NotAuthenticated("Sign in.".to_string()),
        DbError::PaymentRequired("Pay.".to_string()),
        DbError::Forbidden("Blocked.".to_string()),
        DbError::NotFound("Gone.".to_string()),
        DbError::TenantNotFound("No such project.".to_string()),
        DbError::SsoRequired("Use SSO.".to_string()),
        DbError::Conflict("Conflict.".to_string()),
        DbError::NotAuthorized("Not yours.".to_string()),
        DbError::TooManyRequests("Slow down.".to_string()),
        DbError::Database("Broken.".to_string()),
        DbError::Failed("No owner could be made.".to_string()),
        DbError::ServiceUnavailable("Busy.".to_string()),
        DbError::QueryTimeout("That read took too long.".to_string()),
    ];
    for db_error in cases {
        let status = db_error.http_status();
        let message = db_error.to_string();
        let error = DomainError::from(db_error);
        assert_eq!(error.status_code().as_u16(), status, "{error:?}");
        assert_eq!(error.to_string(), message);
    }
}

/// A failure of the server's own tells the person nothing of the database, and gives the
/// reference by which its reason is found in the log. One in words meant for them keeps the words.
#[tokio::test]
async fn an_unexplained_failure_gives_a_reference_and_not_the_databases_words() -> TestResult {
    const WHY: &str = "error returned from database: canceling statement due to lock timeout";
    const SAID: &str = "The status could not be changed. Try again.";
    let failed = answered(|| DomainError::from(DbError::Database(WHY.to_string()))).await?;
    assert_eq!(failed.status, 500);
    assert_eq!(failed.body, unexplained(ErrorField::Message));
    let line = "ERROR [ref 0f1e2d3c] GET /api/asked was answered";
    assert_eq!(failed.log, [format!("{line} 500: {WHY}")]);

    let explained: [(fn() -> DbError, u16); 3] = [
        (|| DbError::Failed(SAID.to_string()), 500),
        (|| DbError::ServiceUnavailable(SAID.to_string()), 503),
        (|| DbError::QueryTimeout(SAID.to_string()), 504),
    ];
    for (error, status) in explained {
        let told = answered(move || DomainError::from(error())).await?;
        assert_eq!(told.status, status);
        assert_eq!(
            told.body,
            json!({ "message": SAID, "reference": "0f1e2d3c" })
        );
        assert_eq!(told.log, [format!("{line} {status}: {SAID}")]);
    }

    // A refusal is told as it was.
    let refused = answered(|| DomainError::TooManyRequestsWithRetryAfter {
        message: "Slow down.".to_string(),
        retry_after_secs: 0,
    })
    .await?;
    assert_eq!(
        (refused.status, refused.retry_after.as_deref()),
        (429, Some("1"))
    );
    assert_eq!(refused.body, json!({ "message": "Slow down." }));
    assert!(refused.log.is_empty(), "{:?}", refused.log);
    Ok(())
}

/// A taken name or value is answered as Node's `PostgresErrorTranslator`
/// answers a unique violation: 400 with the code a program tells it by
/// beside the message (`NameTakenException`, `ValueTakenException`), and,
/// for a value, the field the index holds beside the project.
#[tokio::test]
async fn a_taken_name_or_value_keeps_its_refusal_code() -> TestResult {
    let cases = [
        (
            DbError::NameTaken {
                message: "A Monitor with the same project ID, name already exists. Please use different values and try again.".to_string(),
                key_columns: vec!["projectId".to_string(), "name".to_string()],
                constraint: Some("UQ_monitor_name".to_string()),
                taken_by: None,
            },
            json!({
                "message": "A Monitor with the same project ID, name already exists. Please use different values and try again.",
                "refusalCode": "name_taken",
            }),
        ),
        (
            DbError::ValueTaken {
                message: "A Status Page Domain with the same project ID, full domain already exists. Please use different values and try again.".to_string(),
                key_columns: vec!["projectId".to_string(), "fullDomain".to_string()],
                constraint: None,
                field: Some("fullDomain".to_string()),
                taken_by: None,
            },
            json!({
                "message": "A Status Page Domain with the same project ID, full domain already exists. Please use different values and try again.",
                "refusalCode": "value_taken",
                "field": "fullDomain",
            }),
        ),
        (
            DbError::ValueTaken {
                message: "A record with these values already exists. Please use different values and try again.".to_string(),
                key_columns: vec!["host".to_string(), "port".to_string()],
                constraint: None,
                field: None,
                taken_by: None,
            },
            json!({
                "message": "A record with these values already exists. Please use different values and try again.",
                "refusalCode": "value_taken",
            }),
        ),
    ];
    for (db_error, expected) in cases {
        let response = DomainError::from(db_error).into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body: Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(body, expected);
    }
    Ok(())
}

#[test]
fn a_cryptographic_failure_is_a_server_error() {
    let error = DomainError::from(ou_crypto::CryptoError::InvalidPasswordInput(
        "salt is required".to_string(),
    ));
    assert_eq!(error.status_code(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        error.to_string(),
        "invalid password hash input: salt is required"
    );
}

#[tokio::test]
async fn an_error_is_answered_with_its_status_and_a_message_body() -> TestResult {
    let response = DomainError::Conflict("Somebody changed it first.".to_string()).into_response();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(response.headers().get("retry-after").is_none());
    let body: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    assert_eq!(body, json!({ "message": "Somebody changed it first." }));
    Ok(())
}

#[tokio::test]
async fn the_api_router_serves_the_api_routes_without_the_prefix_or_the_root_routes() -> TestResult
{
    let fx = Fixture::new()?;
    let app = build_api_router(Arc::clone(&fx.state));

    let request = Request::builder()
        .uri("/project-can-send")
        .header("authorization", format!("Bearer {}", fx.owner))
        .header("projectid", PROJECT)
        .body(Body::empty())?;
    let response = app.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    assert_eq!(body, json!({ "email": true, "sms": true, "call": true }));

    let request = Request::builder()
        .uri("/.well-known/acme-challenge/some-token")
        .body(Body::empty())?;
    assert_eq!(app.oneshot(request).await?.status(), StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn a_project_route_needs_credentials_a_project_and_access_to_it() -> TestResult {
    let fx = Fixture::new()?;

    fx.get("/api/project-can-send")
        .project(PROJECT)
        .send()
        .await?
        .assert_error(
            StatusCode::UNAUTHORIZED,
            "Authentication required. Please sign in to access this resource.",
        );

    let owner = fx.owner.clone();
    fx.get("/api/project-can-send")
        .bearer(&owner)
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Project ID is required. Please pass the project ID in the 'tenantid' header.",
        );

    fx.get("/api/project-can-send")
        .bearer(&owner)
        .project("not-a-uuid")
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Invalid ID for \"projectId\" in the query: the ObjectID \"not-a-uuid\". An ID is a UUID, such as \"550e8400-e29b-41d4-a716-446655440000\".",
        );

    fx.get("/api/project-can-send")
        .by_outsider()
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You are not authorized to access this project's data.",
        );

    // Node asks for a signed-in member: a key, or a master admin who is
    // not in the project, is somebody outside it.
    for call in [
        fx.get("/api/project-can-send").by_master(),
        fx.get("/api/project-can-send").with_api_key(),
    ] {
        call.send().await?.assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You are not authorized to access this project's data.",
        );
    }
    for call in [
        fx.get("/api/project-can-send").by_owner(),
        fx.get("/api/project-can-send").by_member(),
    ] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({
                "email": true,
                "sms": true,
                "call": true,
            })
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_signed_in_member_route_refuses_keys_nameless_admins_and_non_members() -> TestResult {
    let fx = Fixture::new()?;
    let pins = || json!({ "pinned": ["incidents"] });

    fx.post("/api/project-products/pins")
        .with_api_key()
        .json(pins())
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You are not authorized to access this project's data.",
        );

    // The master API key names no one while the instance has no master admin,
    // and Node refuses it before any route (`ProjectMiddleware`).
    fx.resolver
        .set_master_api_key(Uuid::parse_str(MASTER_API_KEY)?, None);
    fx.post("/api/project-products/pins")
        .with_master_api_key()
        .project(PROJECT)
        .json(pins())
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Master Admin user not found. Please make sure you have created a master admin user.",
        );

    fx.post("/api/project-products/pins")
        .by_outsider()
        .json(pins())
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You are not authorized to access this project's data.",
        );

    // Being a master admin makes nobody a member (Node's
    // `assertAuthenticatedProjectMember` asks for the project's permissions):
    // neither a signed-in master admin outside the project, nor the master
    // API key, which holds none.
    fx.resolver
        .set_master_api_key(Uuid::parse_str(MASTER_API_KEY)?, Some(MASTER.to_string()));
    for call in [
        fx.post("/api/project-products/pins").by_master(),
        fx.post("/api/project-products/pins")
            .with_master_api_key()
            .project(PROJECT),
    ] {
        call.json(pins()).send().await?.assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You are not authorized to access this project's data.",
        );
    }
    // A master admin who is a member pins as a member does.
    grant(&fx.resolver, MASTER, PROJECT, &["ProjectMember"]);
    fx.post("/api/project-products/pins")
        .by_master()
        .json(pins())
        .send()
        .await?
        .assert_ok();
    Ok(())
}

#[tokio::test]
async fn an_administrator_route_refuses_everybody_but_master_administrators() -> TestResult {
    let fx = Fixture::build(CoreDomainConfig::default(), |state| {
        state.billing_provider = Some(FakeBilling::new(true));
    })?;
    let mut project = fx.store.get_project(PROJECT).await?.ok_or("project")?;
    project.payment_provider_subscription_id = Some("sub_stub".to_string());
    project.payment_provider_metered_subscription_id = Some("sub_metered_stub".to_string());
    fx.store.upsert_project(project).await?;
    let uri = format!("/api/project/{PROJECT}/extend-trial");
    let body = || json!({ "trialEndsAt": "2030-01-15T00:00:00Z" });

    // No access token: Node's isAuthorizedMasterAdminMiddleware asks for one.
    for call in [fx.put(&uri), fx.put(&uri).with_api_key()] {
        call.json(body()).send().await?.assert_error(
            StatusCode::UNAUTHORIZED,
            "Unauthorized: Access token is required.",
        );
    }
    fx.put(&uri)
        .by_owner()
        .json(body())
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Unauthorized: Only master admins can perform this action.",
        );
    // The master API key is no master administrator's session (Node's
    // isAuthorizedMasterAdminMiddleware reads an access token).
    fx.put(&uri)
        .with_master_api_key()
        .json(body())
        .send()
        .await?
        .assert_error(
            StatusCode::UNAUTHORIZED,
            "Unauthorized: Access token is required.",
        );
    fx.put(&uri)
        .by_master()
        .json(body())
        .send()
        .await?
        .assert_ok();
    Ok(())
}

#[tokio::test]
async fn a_read_only_credential_cannot_write() -> TestResult {
    let fx = Fixture::new()?;
    // Node's words for a read-only MCP grant
    // (`DatabaseCommonInteractionPropsUtil.READ_ONLY_CREDENTIAL_MESSAGE`);
    // Node has no read-only API keys, so theirs are the Rust server's own.
    for (call, refusal) in [
        (
            fx.post("/api/project-products/visibility")
                .with_read_only_api_key(),
            "This credential is read-only and cannot perform write operations.",
        ),
        (
            fx.post("/api/project-products/visibility")
                .through_read_only_mcp(),
            "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.",
        ),
    ] {
        call.json(json!({ "visibleProducts": ["incidents"] }))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, refusal);
    }
    Ok(())
}

/// A permission is held when an allow row grants it and no table-wide block
/// row takes it away; a block row narrowed to labels takes nothing away from
/// a project-wide question. A table-wide block on any one of the
/// permissions a question accepts refuses it, whatever else is allowed
/// (Node's `HeldPermissionsUtil.holdsAnyOf`).
#[tokio::test]
async fn a_table_wide_block_row_takes_a_permission_away_and_a_labelled_one_does_not() -> TestResult
{
    let fx = Fixture::new()?;
    let refused = "Only someone who may edit the project can choose the products it shows.";
    let cases = [
        (vec![UserPermission::allow("ProjectMember")], false),
        (
            vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::block("ProjectOwner"),
            ],
            false,
        ),
        (
            vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::block("ProjectOwner")
                    .with_labels(["0c000000-0000-4000-8000-000000000001"]),
            ],
            true,
        ),
        (
            vec![
                UserPermission::block("ProjectOwner"),
                UserPermission::allow("ProjectAdmin"),
            ],
            false,
        ),
        (
            vec![
                UserPermission::block("ProjectOwner")
                    .with_labels(["0c000000-0000-4000-8000-000000000001"]),
                UserPermission::allow("ProjectAdmin"),
            ],
            true,
        ),
        (
            vec![
                UserPermission::block("ProjectMember"),
                UserPermission::allow("ProjectAdmin"),
            ],
            true,
        ),
        (vec![UserPermission::block("ProjectAdmin")], false),
    ];
    for (rows, allowed) in cases {
        grant_rows(&fx.resolver, MEMBER, PROJECT, rows.clone());
        let reply = fx
            .post("/api/project-products/visibility")
            .by_member()
            .json(json!({ "hidden": ["logs"] }))
            .send()
            .await?;
        if allowed {
            reply.assert_ok();
            assert_eq!(reply.json["hidden"], json!(["logs"]));
        } else {
            reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, refused);
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_body_must_be_a_json_object_and_an_empty_one_is_an_empty_object() -> TestResult {
    let fx = Fixture::new()?;
    fx.post("/api/project-products/visibility")
        .by_owner()
        .raw(b"{not json")
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid JSON request body.");
    fx.post("/api/project-products/visibility")
        .by_owner()
        .raw(b"[\"incidents\"]")
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object.",
        );
    fx.post("/api/project-products/visibility")
        .by_owner()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Choose one of the products, by its key, such as logs or status-pages.",
        );
    Ok(())
}
