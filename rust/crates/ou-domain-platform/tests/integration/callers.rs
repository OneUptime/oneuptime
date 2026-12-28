//! Who is calling a platform route: what the request's credentials prove, as
//! Node's `UserMiddleware` and `ProjectMiddleware` decide it, never what the
//! client writes in a header.
use crate::common;
use crate::common::{
    api_key_headers, bearer, master_api_key_headers, member_headers, outsider_headers, send,
    user_headers, TestResult,
};
use axum::http::{Method, StatusCode};
use ou_base_api::UserSessionClaims;
use ou_db_pg::{DatabaseRequestType, UserPermission, UserTenantAccessPermission};
use ou_domain_platform::slo;
use ou_domain_platform::state::{CallerPrincipal, CredentialKind, PlatformDomainState};
use ou_wire::UNEXPLAINED_SERVER_ERROR;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

/// A route only a signed-in member of the project may use.
const MEMBERS_ONLY: &str = "/api/on-call-calendar/feed/current";

#[tokio::test]
async fn identity_headers_a_client_writes_prove_nothing() -> TestResult {
    let router = common::router(Arc::new(PlatformDomainState::in_memory()));
    let project_id = Uuid::new_v4().to_string();
    let owner = user_headers("the-owner", &project_id);
    let allowed = send(&router, Method::GET, MEMBERS_ONLY, &owner, None).await?;
    assert_eq!(allowed.status, StatusCode::OK);

    let project = project_id.as_str();
    for forged in [
        vec![
            ("x-user-id", "the-owner"),
            ("tenantid", project),
            ("x-permissions", "ProjectOwner"),
            ("x-project-member", "true"),
        ],
        vec![("masterapikey", "any value"), ("tenantid", project)],
        vec![("x-master-api-key", "any value"), ("tenantid", project)],
    ] {
        let refused = send(&router, Method::GET, MEMBERS_ONLY, &forged, None).await?;
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{forged:?}");
        assert_eq!(
            refused.json()?["message"],
            "Authentication is required.",
            "{forged:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_caller_is_who_their_credential_proves() -> TestResult {
    let router = common::router(Arc::new(PlatformDomainState::in_memory()));
    let project_id = Uuid::new_v4().to_string();
    let project = project_id.as_str();
    let member = member_headers("a-member", project, "ProjectMember");
    assert_eq!(
        send(&router, Method::GET, MEMBERS_ONLY, &member, None)
            .await?
            .status,
        StatusCode::OK
    );

    for (headers, status, message) in [
        (
            outsider_headers("not-a-member", project),
            StatusCode::UNPROCESSABLE_ENTITY,
            "You are not a member of this project.",
        ),
        (
            api_key_headers(project),
            StatusCode::UNPROCESSABLE_ENTITY,
            "This action requires a signed-in user session; API keys are not permitted.",
        ),
        (
            vec![
                ("authorization", "Bearer not-a-session"),
                ("tenantid", project),
            ],
            StatusCode::UNAUTHORIZED,
            "AccessToken is invalid or expired. Please refresh your token.",
        ),
        (
            vec![("authorization", bearer("a-member"))],
            StatusCode::BAD_REQUEST,
            "tenantid header is required.",
        ),
        (
            Vec::new(),
            StatusCode::UNAUTHORIZED,
            "Authentication is required.",
        ),
    ] {
        let refused = send(&router, Method::GET, MEMBERS_ONLY, &headers, None).await?;
        assert_eq!(refused.status, status, "{message}");
        assert_eq!(refused.json()?["message"], message);
    }

    // The master API key acts as the master admin, who may use any project.
    let master = master_api_key_headers(project);
    let header_counts = send(
        &router,
        Method::POST,
        "/api/dashboard/header-counts",
        &master,
        None,
    )
    .await?;
    assert_eq!(header_counts.status, StatusCode::OK);
    Ok(())
}

/// A route mounted without the caller layer cannot learn its caller, and
/// refuses rather than guess.
#[tokio::test]
async fn a_route_served_without_its_caller_layer_refuses() -> TestResult {
    let router = slo::routes().with_state(Arc::new(PlatformDomainState::in_memory()));
    let project_id = Uuid::new_v4().to_string();
    let path = format!("/service-level-objective/{}/monthly-report", Uuid::new_v4());
    let refused = send(
        &router,
        Method::GET,
        &path,
        &user_headers("u", &project_id),
        None,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::INTERNAL_SERVER_ERROR);
    // Which layer is missing is for the log, not for the person.
    let told = refused.text()?;
    assert!(told.contains(UNEXPLAINED_SERVER_ERROR), "{told}");
    Ok(())
}

/// What a member may do is what Node's model allows (`assertCanReadTable`):
/// any permission the table accepts, or its operational wildcard, unless a
/// block row takes it away on every record. A master admin may do anything.
#[tokio::test]
async fn table_permissions_decide_as_nodes_models_do() -> TestResult {
    let router = common::router(Arc::new(PlatformDomainState::in_memory()));
    let project_id = Uuid::new_v4().to_string();
    let project = project_id.as_str();
    let report = format!(
        "/api/service-level-objective/{}/monthly-report",
        Uuid::new_v4()
    );
    let not_found = "Service Level Objective not found. Check the SLO's ID, and that it belongs to the project you are signed in to.";
    let refused = "Reading an SLO's monthly report takes a role that can read SLOs.";

    common::resolver().set_user_tenant_permissions(
        "blocked-viewer",
        project,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("Viewer"),
                UserPermission {
                    is_block_permission: true,
                    ..UserPermission::allow("Viewer")
                },
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let master_admin = UserSessionClaims {
        user_id: "the-master-admin".to_string(),
        session_id: None,
        is_master_admin: true,
        exp: None,
    };
    let master_token = format!(
        "Bearer {}",
        common::resolver().sign_user_jwt(&master_admin)?
    );

    for (headers, message) in [
        (member_headers("slo-viewer", project, "Viewer"), not_found),
        (
            member_headers("ops-reader", project, "ReadAllOperationalResources"),
            not_found,
        ),
        (
            member_headers("monitor-reader", project, "ReadProjectMonitor"),
            refused,
        ),
        (
            vec![
                ("authorization", common::bearer("blocked-viewer")),
                ("tenantid", project),
            ],
            refused,
        ),
        (
            vec![
                ("authorization", master_token.as_str()),
                ("tenantid", project),
            ],
            not_found,
        ),
    ] {
        let answer = send(&router, Method::GET, &report, &headers, None).await?;
        assert_eq!(answer.json()?["message"], message, "{headers:?}");
    }
    Ok(())
}

/// A table this build does not know is refused to everyone but a master
/// admin, who may do anything and reads every record of any table, as Node's
/// models let a master admin.
#[test]
fn a_table_this_build_does_not_know_is_refused_to_all_but_a_master_admin() {
    let owner: HashSet<String> = ["ProjectOwner".to_string()].into();
    let member = CallerPrincipal {
        kind: CredentialKind::HumanSession,
        user_id: Some("a-member".to_string()),
        user_name: None,
        project_id: Some(Uuid::new_v4().to_string()),
        permissions: owner.clone(),
        project_wide_permissions: owner,
        blocked_permissions: HashSet::new(),
        label_blocked_permissions: HashSet::new(),
        is_master_admin: false,
        is_project_member: true,
        is_read_only: false,
    };
    assert!(member.may("ScheduledMaintenance", DatabaseRequestType::Read));
    assert!(!member.may("NoSuchTable", DatabaseRequestType::Read));
    assert!(!member.reads_every_record_of("NoSuchTable"));
    let admin = CallerPrincipal {
        is_master_admin: true,
        ..member
    };
    assert!(admin.may("NoSuchTable", DatabaseRequestType::Delete));
    assert!(admin.reads_every_record_of("NoSuchTable"));
}
