//! The project routes: billing and the master administrator's tools,
//! numbering and retention, saved sign-in settings, deletion and the
//! caller's own projects; the companion routers (can-send, products, SSO
//! listings, member onboarding); and the team-member routes.

use crate::support::*;
use axum::http::StatusCode;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::invitation_sso_sign_in::verify_expiring_invitation_token;
use ou_base_api::ProjectAuthState;
use ou_db_pg::PlanType;
use ou_domain_core::projects::{
    CLEAR_PROJECT_SIGN_IN_NEEDS_MANAGED_SSO_MESSAGE, CLEAR_PROJECT_SIGN_IN_OWNERS_ONLY_MESSAGE,
    INVITATION_NOT_IN_PROJECT_MESSAGE, LAST_TEAM_MEMBER_ERROR_MESSAGE,
};
use ou_domain_core::state::ProjectInvoice;
use ou_domain_core::{ProjectRecord, TeamRecord, UserRecord, UserTotpAuthenticator};
use serde_json::{json, Value};

const READ_ONLY: &str = "This credential is read-only and cannot perform write operations.";
/// Node's refusal of a write through a read-only MCP grant.
const READ_ONLY_MCP: &str = "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.";
const NO_ACCESS: &str = "You are not authorized to access this project's data.";
const NOT_A_MEMBER: &str = "You are not authorized to access this project's data.";
const MASTER_ONLY: &str = "Unauthorized: Only master admins can perform this action.";
/// Node's refusal, on a master admin's route, of a request with no access
/// token: anonymous, or with an API key.
const ACCESS_TOKEN_REQUIRED: &str = "Unauthorized: Access token is required.";
const TOO_SHORT: &str = "Type at least 2 letters to search the project's members.";
const NEEDS_SESSION: &str = "A logged-in user session is required.";

const SUPPORT_TEAM: &str = "0e000000-0000-4000-8000-000000000011";
const PENDING_MEMBERSHIP: &str = "0e000000-0000-4000-8000-000000000012";
const SUPPORT_MEMBERSHIP: &str = "0e000000-0000-4000-8000-000000000013";
const ELSEWHERE_MEMBERSHIP: &str = "0e000000-0000-4000-8000-000000000014";

async fn project(fx: &Fixture, id: &str) -> Res<ProjectRecord> {
    fx.store
        .get_project(id)
        .await?
        .ok_or_else(|| "no such project".into())
}

async fn user(fx: &Fixture, id: &str) -> Res<UserRecord> {
    fx.store
        .get_user(id)
        .await?
        .ok_or_else(|| "no such user".into())
}

/// Makes `UNKNOWN_PROJECT` a project the sign-in layer knows - as it knows
/// one deleted a moment ago - with no record behind it.
fn known_but_gone(fx: &Fixture) {
    fx.resolver.add_project(ProjectAuthState {
        project_id: UNKNOWN_PROJECT.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
}

fn edit_project(fx: &Fixture, id: &str, name: &str, change: impl FnOnce(&mut ProjectRecord)) {
    let mut record = ProjectRecord::new(id, name);
    change(&mut record);
    fx.store.insert_project(record);
}

/// A team that may be left empty, holding `MEMBER`, and a pending
/// invitation to it for somebody who has not signed up.
fn seed_support_team(fx: &Fixture) {
    fx.store.insert_team(TeamRecord {
        id: SUPPORT_TEAM.to_string(),
        project_id: PROJECT.to_string(),
        name: "Support".to_string(),
        should_have_at_least_one_member: false,
    });
    fx.store.insert_team_member(membership(
        SUPPORT_MEMBERSHIP,
        SUPPORT_TEAM,
        MEMBER,
        "member@acme.test",
    ));
    let mut pending = membership(PENDING_MEMBERSHIP, SUPPORT_TEAM, OUTSIDER, "new@acme.test");
    pending.user_id = None;
    pending.name = "Nina New".to_string();
    pending.has_accepted_invitation = false;
    pending.has_signed_up = false;
    pending.invitation_email_sent = false;
    fx.store.insert_team_member(pending);
}

#[tokio::test]
async fn a_billing_owner_changes_the_projects_plan() -> TestResult {
    let fx = Fixture::new()?;
    known_but_gone(&fx);
    let uri = format!("/api/project/{PROJECT}/change-plan");
    let reply = fx
        .put(&uri)
        .by_owner()
        .json(json!({ "planName": " scale ", "isYearly": true }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "plan": "Scale", "isYearly": true })
    );

    grant(&fx.resolver, MEMBER, PROJECT, &["ManageProjectBilling"]);
    let reply = fx
        .put(&uri)
        .by_member()
        .json(json!({ "plan": "FREE" }))
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "plan": "Free", "isYearly": true })
    );
    let saved = project(&fx, PROJECT).await?;
    assert_eq!((saved.plan.as_str(), saved.is_yearly), ("Free", true));

    for (body, message) in [
        (json!({}), "planName is required."),
        (json!({ "planName": 3 }), "planName is required."),
        (json!({ "planName": "gold" }), "Unknown plan 'gold'."),
    ] {
        fx.put(&uri)
            .by_owner()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    grant(&fx.resolver, MEMBER, PROJECT, &["ProjectMember"]);
    fx.put(&uri)
        .by_member()
        .json(json!({ "planName": "scale" }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to change this project's billing plan.",
        );
    fx.put(&uri)
        .with_read_only_api_key()
        .json(json!({ "planName": "scale" }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_ONLY);
    fx.put("/api/project/nope/change-plan")
        .by_owner()
        .json(json!({ "planName": "scale" }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid project ID.");
    fx.put(&format!("/api/project/{UNKNOWN_PROJECT}/change-plan"))
        .by_master()
        .json(json!({ "planName": "scale" }))
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    Ok(())
}

/// A trial is extended from its end, or from now if it has ended or never
/// started.
#[tokio::test]
async fn a_master_administrator_extends_a_trial_from_the_later_of_its_end_and_now() -> TestResult {
    let fx = Fixture::new()?;
    let uri = format!("/api/project/{PROJECT}/extend-trial");
    let day = 86_400_000_i64;
    let extend = |days: Value| {
        fx.put(&uri)
            .by_master()
            .json(json!({ "days": days }))
            .send()
    };

    let reply = extend(json!(7)).await?;
    reply.assert_ok();
    let first_end = fx.now_ms() + 7 * day;
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "trialEndsAtMs": first_end })
    );
    let reply = extend(json!(365)).await?;
    assert_eq!(reply.json["trialEndsAtMs"], first_end + 365 * day);

    edit_project(&fx, PROJECT, "Acme Prod", |p| {
        p.trial_ends_at_ms = Some(START_MS as i64 - day);
    });
    let reply = extend(json!(1)).await?;
    assert_eq!(reply.json["trialEndsAtMs"], fx.now_ms() + day);
    assert_eq!(
        project(&fx, PROJECT).await?.trial_ends_at_ms,
        Some(fx.now_ms() + day)
    );

    for days in [json!(0), json!(366), json!(-1), json!("7"), Value::Null] {
        extend(days)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "days must be between 1 and 365.");
    }
    fx.put(&uri)
        .by_owner()
        .json(json!({ "days": 7 }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    fx.put(&format!("/api/project/{UNKNOWN_PROJECT}/extend-trial"))
        .by_master()
        .json(json!({ "days": 7 }))
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    Ok(())
}

#[tokio::test]
async fn a_master_administrator_changes_a_plan_and_adjusts_the_balance() -> TestResult {
    let fx = Fixture::new()?;
    let plan = format!("/api/project/{PROJECT}/admin-change-plan");
    let reply = fx
        .put(&plan)
        .by_master()
        .json(json!({ "plan": "enterprise" }))
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "plan": "Enterprise" })
    );
    for (body, message) in [
        (json!({}), "planName is required."),
        (
            json!({ "planName": "platinum" }),
            "Unknown plan 'platinum'.",
        ),
    ] {
        fx.put(&plan)
            .by_master()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }

    let balance = format!("/api/project/{PROJECT}/adjust-balance");
    let reply = fx
        .put(&balance)
        .by_master()
        .json(json!({ "amountInCents": 1_500 }))
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "balanceInCents": 6_500 })
    );
    let reply = fx
        .put(&balance)
        .by_master()
        .json(json!({ "deltaCents": -7_000 }))
        .send()
        .await?;
    assert_eq!(reply.json["balanceInCents"], -500);
    // The most Node's `integer` column holds, which a top-up stops at.
    edit_project(&fx, PROJECT, "Acme Prod", |p| {
        p.sms_or_call_balance_cents = i64::from(i32::MAX)
    });
    let reply = fx
        .put(&balance)
        .by_master()
        .json(json!({ "amountInCents": 1 }))
        .send()
        .await?;
    assert_eq!(reply.json["balanceInCents"], i32::MAX);
    fx.put(&balance)
        .by_master()
        .json(json!({ "amountInCents": "10" }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "amountInCents is required.");

    for uri in [&plan, &balance] {
        fx.put(uri)
            .by_owner()
            .json(json!({ "planName": "free", "amountInCents": 1 }))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    }
    for uri in [
        format!("/api/project/{UNKNOWN_PROJECT}/admin-change-plan"),
        format!("/api/project/{UNKNOWN_PROJECT}/adjust-balance"),
    ] {
        fx.put(&uri)
            .by_master()
            .json(json!({ "planName": "free", "amountInCents": 1 }))
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    }
    Ok(())
}

#[tokio::test]
async fn a_master_administrator_lists_and_voids_invoices() -> TestResult {
    let fx = Fixture::new()?;
    edit_project(&fx, PROJECT, "Acme Prod", |p| {
        p.invoices = vec![
            ProjectInvoice {
                id: "in_1".to_string(),
                amount_cents: 1_200,
                status: "open".to_string(),
            },
            ProjectInvoice {
                id: "in_2".to_string(),
                amount_cents: 900,
                status: "paid".to_string(),
            },
        ];
    });
    let list = format!("/api/project/{PROJECT}/admin-invoices");
    let reply = fx.get(&list).by_master().send().await?;
    assert_eq!(
        reply.json,
        json!({
            "projectId": PROJECT,
            "invoices": [
                { "id": "in_1", "amountCents": 1_200, "status": "open" },
                { "id": "in_2", "amountCents": 900, "status": "paid" },
            ],
        })
    );

    let void = format!("/api/project/{PROJECT}/admin-void-invoice");
    let reply = fx
        .put(&void)
        .by_master()
        .json(json!({ "invoiceId": " in_1 " }))
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "invoiceId": "in_1", "status": "void" })
    );
    let saved = project(&fx, PROJECT).await?;
    assert_eq!(saved.invoices[0].status, "void");
    assert_eq!(saved.invoices[1].status, "paid");

    for (body, status, message) in [
        (json!({}), StatusCode::BAD_REQUEST, "invoiceId is required."),
        (
            json!({ "invoiceId": "  " }),
            StatusCode::BAD_REQUEST,
            "invoiceId is required.",
        ),
        (
            json!({ "invoiceId": "in_9" }),
            StatusCode::NOT_FOUND,
            "Invoice not found.",
        ),
    ] {
        fx.put(&void)
            .by_master()
            .json(body)
            .send()
            .await?
            .assert_error(status, message);
    }
    fx.get(&list)
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    fx.put(&void)
        .by_owner()
        .json(json!({ "invoiceId": "in_2" }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    fx.get(&format!("/api/project/{UNKNOWN_PROJECT}/admin-invoices"))
        .by_master()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    fx.put(&format!(
        "/api/project/{UNKNOWN_PROJECT}/admin-void-invoice"
    ))
    .by_master()
    .json(json!({ "invoiceId": "in_1" }))
    .send()
    .await?
    .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    Ok(())
}

/// Numbering and retention are read by anyone of the project, people and
/// keys alike, and by nobody else.
#[tokio::test]
async fn numbering_and_retention_are_read_by_the_projects_principals() -> TestResult {
    let fx = Fixture::new()?;
    known_but_gone(&fx);
    grant(&fx.resolver, OWNER, UNKNOWN_PROJECT, &["ProjectOwner"]);
    edit_project(&fx, PROJECT, "Acme Prod", |p| {
        p.numbering.incident_counter = 42;
        p.numbering.incident_prefix = "OPS-".to_string();
        p.retention.incident_days = 30;
        p.retention.server_max_days = Some(400);
        p.retention.eligible_incidents = 3;
        p.retention.eligible_alerts = 4;
        p.telemetry_limits.logs_max_days = 7;
    });

    let numbering = fx
        .get(&format!("/api/project/{PROJECT}/numbering"))
        .by_member()
        .send()
        .await?;
    assert_eq!(numbering.json["projectId"], PROJECT);
    assert_eq!(numbering.json["numbering"]["incidentCounter"], 42);
    assert_eq!(numbering.json["numbering"]["incidentPrefix"], "OPS-");
    assert_eq!(numbering.json["numbering"]["alertPrefix"], "ALT-");

    let retention = fx
        .get(&format!("/api/project/{PROJECT}/resolved-record-retention"))
        .with_api_key()
        .send()
        .await?;
    assert_eq!(
        retention.json["retention"],
        json!({
            "incidentDays": 30,
            "alertDays": 180,
            "scheduledMaintenanceDays": 365,
            "serverMaxDays": 400,
            "eligibleIncidents": 3,
            "eligibleAlerts": 4,
        })
    );
    let count = fx
        .post(&format!(
            "/api/project/{PROJECT}/resolved-record-retention/count"
        ))
        .by_member()
        .json(json!({}))
        .send()
        .await?;
    assert_eq!(
        count.json,
        json!({ "projectId": PROJECT, "incidents": 3, "alerts": 4, "total": 7 })
    );
    let limits = fx
        .get(&format!(
            "/api/project/{PROJECT}/telemetry-retention-limits"
        ))
        .by_member()
        .send()
        .await?;
    assert_eq!(
        limits.json["limits"],
        json!({ "logsMaxDays": 7, "metricsMaxDays": 90, "tracesMaxDays": 30, "exceptionsMaxDays": 90 })
    );

    for (get, uri) in [
        (true, format!("/api/project/{PROJECT}/numbering")),
        (
            true,
            format!("/api/project/{PROJECT}/resolved-record-retention"),
        ),
        (
            false,
            format!("/api/project/{PROJECT}/resolved-record-retention/count"),
        ),
        (
            true,
            format!("/api/project/{PROJECT}/telemetry-retention-limits"),
        ),
    ] {
        let call = if get { fx.get(&uri) } else { fx.post(&uri) };
        call.by_outsider()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);
        // Node asks for a principal of the project, which a master admin
        // outside it is not.
        let call = if get { fx.get(&uri) } else { fx.post(&uri) };
        call.by_master()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);
        let gone = uri.replace(PROJECT, UNKNOWN_PROJECT);
        let call = if get { fx.get(&gone) } else { fx.post(&gone) };
        call.bearer(&fx.owner)
            .project(UNKNOWN_PROJECT)
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    }
    Ok(())
}

/// Two people of a project that manages sign-in with SSO saved a way in of
/// their own; the master administrator and the owner asking are never
/// counted, nor is a membership whose account is gone.
fn seed_saved_sign_in(fx: &Fixture, managed: bool) {
    edit_project(fx, PROJECT, "Acme Prod", |p| {
        p.require_sso_for_login = managed;
        p.manage_sign_in_with_sso = managed;
    });
    seed_support_team(fx);
    let mut member = UserRecord::new(MEMBER, "member@acme.test", "Milo Member");
    member.password_hash = Some("hash".to_string());
    member.password_salt = Some("salt".to_string());
    member.enable_two_factor_auth = true;
    member.totp_authenticators = vec![UserTotpAuthenticator {
        id: "0f000000-0000-4000-8000-0000000000c1".to_string(),
        name: "Phone".to_string(),
        secret: "secret".to_string(),
        is_verified: true,
    }];
    member.backup_code_hashes = vec!["b".to_string()];
    fx.store.insert_user(member);
    let mut owner = UserRecord::new(OWNER, "owner@acme.test", "Olive Owner");
    owner.has_local_sign_in = true;
    fx.store.insert_user(owner);
    let mut admin = UserRecord::new(MASTER, "master@oneuptime.test", "Mara Master");
    admin.is_master_admin = true;
    admin.has_local_sign_in = true;
    fx.store.insert_user(admin);
    fx.store.insert_team_member(membership(
        "0e000000-0000-4000-8000-000000000021",
        OWNERS_TEAM,
        MASTER,
        "master@oneuptime.test",
    ));
    // Somebody whose only way in is SSO already has nothing to clear.
    let mut sso_only = UserRecord::new(OUTSIDER, "sso@acme.test", "Sam Sso");
    sso_only.has_local_sign_in = false;
    fx.store.insert_user(sso_only);
    fx.store.insert_team_member(membership(
        "0e000000-0000-4000-8000-000000000022",
        SUPPORT_TEAM,
        OUTSIDER,
        "sso@acme.test",
    ));
    fx.store.insert_team_member(membership(
        "0e000000-0000-4000-8000-000000000023",
        SUPPORT_TEAM,
        "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
        "gone@acme.test",
    ));
}

#[tokio::test]
async fn saved_sign_in_settings_are_counted_only_where_sso_manages_sign_in() -> TestResult {
    let fx = Fixture::new()?;
    seed_saved_sign_in(&fx, false);
    let uri = format!("/api/project/{PROJECT}/saved-sign-in-settings");
    let reply = fx.get(&uri).by_owner().send().await?;
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "managedWithSso": false, "clearableUserCount": 0 })
    );
    fx.post(&format!("{uri}/clear"))
        .by_owner()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            CLEAR_PROJECT_SIGN_IN_NEEDS_MANAGED_SSO_MESSAGE,
        );
    fx.post(&format!("{uri}/people/{MEMBER}/clear"))
        .by_owner()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            CLEAR_PROJECT_SIGN_IN_NEEDS_MANAGED_SSO_MESSAGE,
        );

    seed_saved_sign_in(&fx, true);
    let reply = fx.get(&uri).by_owner().send().await?;
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "managedWithSso": true, "clearableUserCount": 1 })
    );
    let people = fx
        .post(&format!("{uri}/people"))
        .by_owner()
        .json(json!({}))
        .send()
        .await?;
    assert_eq!(
        people.json,
        json!({
            "projectId": PROJECT,
            "people": [{
                "userId": MEMBER,
                "hasPassword": true,
                "hasTwoFactorAuth": true,
                "passkeyCount": 0,
            }],
        })
    );
    let filtered = fx
        .post(&format!("{uri}/people"))
        .by_owner()
        .json(json!({ "userIds": [OUTSIDER.to_uppercase()] }))
        .send()
        .await?;
    assert_eq!(filtered.json["people"], json!([]));
    let named = fx
        .post(&format!("{uri}/people"))
        .by_owner()
        .json(json!({ "userIds": [format!(" {} ", MEMBER.to_uppercase())] }))
        .send()
        .await?;
    assert_eq!(named.json["people"][0]["userId"], MEMBER);
    Ok(())
}

#[tokio::test]
async fn an_owner_clears_the_sign_in_people_saved() -> TestResult {
    let fx = Fixture::new()?;
    seed_saved_sign_in(&fx, true);
    let uri = format!("/api/project/{PROJECT}/saved-sign-in-settings");

    fx.post(&format!("{uri}/people/{OUTSIDER}/clear"))
        .by_owner()
        .send()
        .await?
        .assert_error(
            StatusCode::NOT_FOUND,
            "No clearable saved sign-in settings found for this member.",
        );
    let reply = fx
        .post(&format!("{uri}/people/{MEMBER}/clear"))
        .by_owner()
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "userId": MEMBER, "cleared": true })
    );
    let cleared = user(&fx, MEMBER).await?;
    assert_eq!(cleared.password_hash, None);
    assert!(!cleared.enable_two_factor_auth && cleared.totp_authenticators.is_empty());
    assert!(cleared.backup_code_hashes.is_empty());

    seed_saved_sign_in(&fx, true);
    let reply = fx.post(&format!("{uri}/clear")).by_owner().send().await?;
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "clearedUserCount": 1 })
    );
    assert!(!user(&fx, MEMBER).await?.has_local_sign_in);
    assert!(
        user(&fx, OWNER).await?.has_local_sign_in,
        "the caller keeps theirs"
    );
    assert!(
        user(&fx, MASTER).await?.has_local_sign_in,
        "so does a master admin"
    );
    Ok(())
}

#[tokio::test]
async fn saved_sign_in_settings_are_for_signed_in_project_owners() -> TestResult {
    let fx = Fixture::new()?;
    known_but_gone(&fx);
    seed_saved_sign_in(&fx, true);
    let base = format!("/api/project/{PROJECT}/saved-sign-in-settings");
    let routes = [
        (true, base.clone()),
        (false, format!("{base}/clear")),
        (false, format!("{base}/people")),
        (false, format!("{base}/people/{MEMBER}/clear")),
    ];
    for (get, uri) in &routes {
        let call = if *get { fx.get(uri) } else { fx.post(uri) };
        call.by_member().send().await?.assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            CLEAR_PROJECT_SIGN_IN_OWNERS_ONLY_MESSAGE,
        );
        let call = if *get { fx.get(uri) } else { fx.post(uri) };
        call.with_api_key()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NEEDS_SESSION);
    }
    for uri in [
        format!("{base}/clear"),
        format!("{base}/people/{MEMBER}/clear"),
    ] {
        fx.post(&uri)
            .through_read_only_mcp()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_ONLY_MCP);
    }
    fx.post(&format!("{base}/people/nope/clear"))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid user ID.");
    for uri in [
        format!("/api/project/{UNKNOWN_PROJECT}/saved-sign-in-settings"),
        format!("/api/project/{UNKNOWN_PROJECT}/saved-sign-in-settings/clear"),
        format!("/api/project/{UNKNOWN_PROJECT}/saved-sign-in-settings/people/{MEMBER}/clear"),
    ] {
        let call = if uri.ends_with("settings") {
            fx.get(&uri)
        } else {
            fx.post(&uri)
        };
        call.by_master()
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    }
    Ok(())
}

#[tokio::test]
async fn an_owner_deletes_the_project_and_it_is_gone() -> TestResult {
    let fx = Fixture::new()?;
    let uri = format!("/api/project/{PROJECT}/delete-project");
    fx.post(&uri).by_member().send().await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Only Project Owners can delete a project.",
    );
    fx.post(&uri)
        .with_read_only_api_key()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_ONLY);

    let reply = fx.post(&uri).by_owner().send().await?;
    assert_eq!(reply.json, json!({ "projectId": PROJECT, "deleted": true }));
    assert!(fx.store.get_project(PROJECT).await?.is_none());
    fx.get(&format!("/api/project/{PROJECT}/numbering"))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    fx.post(&uri)
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Project not found.");

    grant(&fx.resolver, MEMBER, OTHER_PROJECT, &["DeleteProject"]);
    let reply = fx
        .post(&format!("/api/project/{OTHER_PROJECT}/delete-project"))
        .by_member()
        .send()
        .await?;
    assert_eq!(reply.json["deleted"], true);
    Ok(())
}

#[tokio::test]
async fn a_user_lists_the_projects_they_have_joined() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    // An invitation not yet accepted, and a project that is gone.
    let mut invited = membership(
        ELSEWHERE_MEMBERSHIP,
        SUPPORT_TEAM,
        MEMBER,
        "member@acme.test",
    );
    invited.project_id = OTHER_PROJECT.to_string();
    invited.has_accepted_invitation = false;
    fx.store.insert_team_member(invited);
    let mut gone = membership(
        "0e000000-0000-4000-8000-000000000015",
        SUPPORT_TEAM,
        MEMBER,
        "member@acme.test",
    );
    gone.project_id = UNKNOWN_PROJECT.to_string();
    fx.store.insert_team_member(gone);

    let reply = fx
        .post("/api/project/list-user-projects")
        .bearer(&fx.member)
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "data": [{ "id": PROJECT, "name": "Acme Prod", "plan": "Growth" }], "count": 1 })
    );
    fx.post("/api/project/list-user-projects")
        .with_api_key()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NEEDS_SESSION);
    Ok(())
}

#[tokio::test]
async fn what_a_project_can_send_and_shows_is_read_by_its_principals() -> TestResult {
    let fx = Fixture::new()?;
    known_but_gone(&fx);
    let reply = fx.get("/api/project-can-send").by_member().send().await?;
    assert_eq!(
        reply.json,
        json!({
            "projectId": PROJECT,
            "canSendEmail": true,
            "canSendSms": true,
            "canSendCall": true,
            "canSendWhatsApp": false,
        })
    );

    fx.post("/api/project-products/pins")
        .by_member()
        .json(json!({ "pinnedProducts": ["monitors", 7, "incidents"] }))
        .send()
        .await?
        .assert_ok();
    let mine = fx.get("/api/project-products").by_member().send().await?;
    assert_eq!(
        mine.json,
        json!({
            "projectId": PROJECT,
            "visibleProducts": ["monitors", "incidents", "on-call", "status-pages"],
            "pinnedProducts": ["monitors", "incidents"],
        })
    );
    let theirs = fx.get("/api/project-products").by_owner().send().await?;
    assert_eq!(theirs.json["pinnedProducts"], json!([]));

    // Both are a signed-in member's (Node's `assertAuthenticatedProjectMember`):
    // a key, an outsider and a master admin outside the project are refused.
    grant(&fx.resolver, OWNER, UNKNOWN_PROJECT, &["ProjectOwner"]);
    for uri in ["/api/project-can-send", "/api/project-products"] {
        for call in [
            fx.get(uri).by_outsider(),
            fx.get(uri).with_api_key(),
            fx.get(uri).by_master(),
        ] {
            call.send()
                .await?
                .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);
        }
        fx.get(uri)
            .bearer(&fx.owner)
            .project(UNKNOWN_PROJECT)
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    }
    Ok(())
}

#[tokio::test]
async fn product_visibility_is_an_owners_or_admins_and_pins_are_each_members() -> TestResult {
    let fx = Fixture::new()?;
    known_but_gone(&fx);
    let reply = fx
        .post("/api/project-products/visibility")
        .by_owner()
        .json(json!({ "visibleProducts": ["monitors", null, "logs"] }))
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "visibleProducts": ["monitors", "logs"] })
    );
    assert_eq!(
        project(&fx, PROJECT).await?.visible_products,
        ["monitors", "logs"]
    );
    fx.post("/api/project-products/visibility")
        .by_owner()
        .json(json!({ "visibleProducts": "monitors" }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "visibleProducts array is required.",
        );
    fx.post("/api/project-products/visibility")
        .by_member()
        .json(json!({ "visibleProducts": [] }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Only Project Owners or Admins can change project product visibility.",
        );
    fx.post("/api/project-products/visibility")
        .by_outsider()
        .json(json!({ "visibleProducts": [] }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Only Project Owners or Admins can change project product visibility.",
        );

    let reply = fx
        .post("/api/project-products/pins")
        .by_owner()
        .json(json!({ "pinnedProducts": ["logs"] }))
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "pinnedProducts": ["logs"] })
    );
    assert_eq!(
        project(&fx, PROJECT).await?.user_pinned_products.get(OWNER),
        Some(&vec!["logs".to_string()])
    );
    fx.post("/api/project-products/pins")
        .by_owner()
        .json(json!({}))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "pinnedProducts array is required.");
    fx.post("/api/project-products/pins")
        .by_outsider()
        .json(json!({ "pinnedProducts": [] }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
    grant(&fx.resolver, MASTER, UNKNOWN_PROJECT, &["ProjectOwner"]);
    for uri in [
        "/api/project-products/visibility",
        "/api/project-products/pins",
    ] {
        fx.post(uri)
            .bearer(&fx.master)
            .project(UNKNOWN_PROJECT)
            .json(json!({ "visibleProducts": [], "pinnedProducts": [] }))
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    }
    Ok(())
}

#[tokio::test]
async fn member_onboarding_is_configured_by_owners_and_finished_by_each_member() -> TestResult {
    let fx = Fixture::new()?;
    known_but_gone(&fx);
    let reply = fx.get("/api/member-onboarding").by_member().send().await?;
    assert_eq!(
        reply.json,
        json!({
            "projectId": PROJECT,
            "config": { "enabled": true, "steps": ["profile", "notifications"] },
            "state": { "completed": false, "deferred": false, "updatedAtMs": null },
        })
    );

    let config = json!({ "enabled": false, "steps": ["profile"] });
    let reply = fx
        .post("/api/member-onboarding/config")
        .by_owner()
        .json(config.clone())
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "config": config })
    );
    fx.post("/api/member-onboarding/config")
        .by_member()
        .json(json!({}))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Only Project Owners or Admins can configure member onboarding.",
        );

    let reply = fx
        .post("/api/member-onboarding/defer")
        .by_member()
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "state": { "completed": false, "deferred": true, "updatedAtMs": fx.now_ms() } })
    );
    fx.advance_ms(1_000);
    let reply = fx
        .post("/api/member-onboarding/complete")
        .by_member()
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "state": { "completed": true, "deferred": false, "updatedAtMs": fx.now_ms() } })
    );
    let mine = fx.get("/api/member-onboarding").by_member().send().await?;
    assert_eq!(mine.json["state"]["completed"], true);
    assert_eq!(mine.json["config"], config);
    let theirs = fx.get("/api/member-onboarding").by_owner().send().await?;
    assert_eq!(theirs.json["state"]["completed"], false);

    for uri in [
        "/api/member-onboarding/defer",
        "/api/member-onboarding/complete",
    ] {
        fx.post(uri)
            .with_api_key()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
        fx.post(uri)
            .by_outsider()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
    }
    // Being a master admin makes nobody a member.
    fx.get("/api/member-onboarding")
        .by_master()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
    grant(&fx.resolver, MASTER, UNKNOWN_PROJECT, &["ProjectOwner"]);
    for (get, uri) in [
        (true, "/api/member-onboarding"),
        (false, "/api/member-onboarding/config"),
    ] {
        let call = if get { fx.get(uri) } else { fx.post(uri) };
        call.bearer(&fx.master)
            .project(UNKNOWN_PROJECT)
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    }
    Ok(())
}

#[tokio::test]
async fn searching_members_finds_accepted_people_by_name_or_email_once() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let search = |body: Value| {
        fx.post("/api/team-member/search-members")
            .by_member()
            .json(body)
            .send()
    };
    let reply = search(json!({ "query": " MEMBER@ " })).await?;
    assert_eq!(
        reply.json,
        json!({
            "data": [{
                "id": reply.json["data"][0]["id"],
                "userId": MEMBER,
                "name": "member",
                "email": "member@acme.test",
            }],
            "count": 1,
        })
    );
    let by_name = search(json!({ "search": "own" })).await?;
    assert_eq!(by_name.json["data"][0]["userId"], OWNER);
    // The pending invitation is nobody's to find yet.
    let pending = search(json!({ "query": "nina" })).await?;
    assert_eq!(pending.json["count"], 0);

    for body in [json!({}), json!({ "query": " m " })] {
        search(body)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, TOO_SHORT);
    }
    fx.post("/api/team-member/search-members")
        .by_outsider()
        .json(json!({ "query": "member" }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);
    Ok(())
}

#[tokio::test]
async fn invite_suggestions_offer_each_address_once() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let reply = fx
        .post("/api/team-member/invite-suggestions")
        .by_owner()
        .json(json!({ "query": "acme" }))
        .send()
        .await?;
    let mut emails: Vec<&str> = reply.json["data"]
        .as_array()
        .map(|a| a.iter().filter_map(|s| s["email"].as_str()).collect())
        .unwrap_or_default();
    emails.sort_unstable();
    assert_eq!(
        emails,
        ["member@acme.test", "new@acme.test", "owner@acme.test"]
    );
    assert_eq!(reply.json["count"], 3);

    let reply = fx
        .post(&format!(
            "/api/team-member/invite-suggestions-in-project/{PROJECT}"
        ))
        .bearer(&fx.master)
        .json(json!({ "query": "Nina" }))
        .send()
        .await?;
    // Node makes an account for an invitee who has none; memory keeps none.
    let invitee = fx
        .store
        .get_team_member(PENDING_MEMBERSHIP)
        .await?
        .ok_or("no invitation")?
        .user_id;
    assert_eq!(
        reply.json,
        json!({ "data": [{ "email": "new@acme.test", "name": "Nina New", "userId": invitee }], "count": 1 })
    );

    // Any principal of the project asks, a project API key too, as in
    // Node; a master admin outside it is not one.
    let reply = fx
        .post("/api/team-member/invite-suggestions")
        .with_api_key()
        .json(json!({ "query": "acme" }))
        .send()
        .await?;
    assert_eq!(reply.json["count"], 3);
    for call in [
        fx.post("/api/team-member/invite-suggestions").by_outsider(),
        fx.post("/api/team-member/invite-suggestions").by_master(),
    ] {
        call.json(json!({ "query": "acme" }))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
    }
    fx.post("/api/team-member/invite-suggestions-in-project/nope")
        .bearer(&fx.master)
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid project ID.");
    Ok(())
}

/// The Admin Dashboard's invitation forms work in no project: the project
/// is the one the path names - never the request's tenant, so a project
/// that is gone is a 404 rather than the 405 the browser signs out on - and
/// only a master administrator asks.
#[tokio::test]
async fn invite_suggestions_in_a_named_project_are_a_master_administrators() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let uri = format!("/api/team-member/invite-suggestions-in-project/{PROJECT}");
    for call in [fx.post(&uri).by_owner(), fx.post(&uri).by_member()] {
        call.json(json!({ "query": "acme" }))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    }
    fx.post(&uri)
        .with_api_key()
        .json(json!({ "query": "acme" }))
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, ACCESS_TOKEN_REQUIRED);
    // A tenant the request names as well is not the project read.
    let reply = fx
        .post(&uri)
        .bearer(&fx.master)
        .project(OTHER_PROJECT)
        .json(json!({ "query": "nina" }))
        .send()
        .await?;
    assert_eq!(reply.json["count"], 1);
    fx.post(&format!(
        "/api/team-member/invite-suggestions-in-project/{UNKNOWN_PROJECT}"
    ))
    .bearer(&fx.master)
    .json(json!({ "query": "acme" }))
    .send()
    .await?
    .assert_error(
        StatusCode::NOT_FOUND,
        "This project does not exist. It may have been deleted: open another one from the Projects list.",
    );
    Ok(())
}

#[tokio::test]
async fn pending_invitations_are_listed_and_resent() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let pending =
        json!([{ "id": PENDING_MEMBERSHIP, "email": "new@acme.test", "teamId": SUPPORT_TEAM }]);
    let reply = fx
        .post("/api/team-member/not-signed-up")
        .by_master()
        .send()
        .await?;
    assert_eq!(reply.json, json!({ "data": pending, "count": 1 }));
    // Whether an address has an account here is the server's to tell.
    fx.post("/api/team-member/not-signed-up")
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    fx.post("/api/team-member/not-signed-up")
        .with_api_key()
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, ACCESS_TOKEN_REQUIRED);
    let reply = fx
        .post("/api/team-member/invitation-emails-not-sent")
        .by_owner()
        .send()
        .await?;
    assert_eq!(reply.json, json!({ "data": pending, "count": 1 }));

    let reply = fx
        .post(&format!(
            "/api/team-member/{PENDING_MEMBERSHIP}/resend-invitation"
        ))
        .by_owner()
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "teamMemberId": PENDING_MEMBERSHIP, "email": "new@acme.test", "sent": true })
    );
    let reply = fx
        .post("/api/team-member/invitation-emails-not-sent")
        .by_owner()
        .send()
        .await?;
    assert_eq!(reply.json["count"], 0);

    for (id, status, message) in [
        (
            MEMBER_MEMBERSHIP,
            StatusCode::BAD_REQUEST,
            "This user has already accepted the invitation.",
        ),
        (
            "0e000000-0000-4000-8000-0000000000ff",
            StatusCode::NOT_FOUND,
            "Team member invitation not found.",
        ),
        ("nope", StatusCode::BAD_REQUEST, "Invalid team member ID."),
    ] {
        fx.post(&format!("/api/team-member/{id}/resend-invitation"))
            .by_owner()
            .send()
            .await?
            .assert_error(status, message);
    }
    fx.post(&format!(
        "/api/team-member/{PENDING_MEMBERSHIP}/resend-invitation"
    ))
    .by_member()
    .send()
    .await?
    .assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "You do not have permission to resend team invitations.",
    );
    // Another project's invitation is not this project's to resend.
    fx.post(&format!(
        "/api/team-member/{PENDING_MEMBERSHIP}/resend-invitation"
    ))
    .bearer(&fx.master)
    .project(OTHER_PROJECT)
    .send()
    .await?
    .assert_error(StatusCode::NOT_FOUND, "Team member invitation not found.");
    Ok(())
}

#[tokio::test]
async fn pending_invitations_across_projects_are_for_master_administrators() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let mut elsewhere = membership(ELSEWHERE_MEMBERSHIP, SUPPORT_TEAM, OUTSIDER, "x@other.test");
    elsewhere.project_id = OTHER_PROJECT.to_string();
    elsewhere.has_accepted_invitation = false;
    elsewhere.invitation_email_sent = false;
    fx.store.insert_team_member(elsewhere);
    let uri = "/api/team-member/invitation-emails-not-sent-in-projects";
    let ids = |reply: &Reply| {
        let mut ids: Vec<String> = reply.json["data"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|m| m["id"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        ids.sort_unstable();
        ids
    };

    let all = fx.post(uri).bearer(&fx.master).send().await?;
    assert_eq!(ids(&all), [PENDING_MEMBERSHIP, ELSEWHERE_MEMBERSHIP]);
    let one = fx
        .post(uri)
        .bearer(&fx.master)
        .json(json!({ "projectIds": [format!(" {} ", OTHER_PROJECT.to_uppercase())] }))
        .send()
        .await?;
    assert_eq!(
        one.json,
        json!({
            "data": [{ "id": ELSEWHERE_MEMBERSHIP, "projectId": OTHER_PROJECT, "email": "x@other.test" }],
            "count": 1,
        })
    );
    // Every project's invitations are the Admin Dashboard's to read: not
    // even an owner sees them through this route, their own project's either.
    fx.post(uri)
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    fx.post(uri)
        .with_api_key()
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, ACCESS_TOKEN_REQUIRED);
    fx.post(uri)
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, ACCESS_TOKEN_REQUIRED);
    Ok(())
}

#[tokio::test]
async fn an_invitation_link_is_a_master_administrators_to_hand_out() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    // Unclaimed invitee user for PENDING_MEMBERSHIP.
    let mut pending = fx
        .store
        .get_team_member(PENDING_MEMBERSHIP)
        .await?
        .ok_or("no pending")?;
    pending.user_id = Some(OUTSIDER.to_string());
    pending.email = "outsider@else.test".to_string();
    fx.store.upsert_team_member(pending).await?;

    // Registered user for MEMBER_MEMBERSHIP.
    let mut registered_member = fx.store.get_user(MEMBER).await?.ok_or("no member")?;
    registered_member.password_hash = Some("hashed-pw".to_string());
    fx.store.upsert_user(registered_member).await?;

    let uri = "/api/team-member/invitation-link";
    // Works for master admin even without a tenantid header (Admin Dashboard flow).
    let reply = fx
        .post(uri)
        .bearer(&fx.master)
        .json(json!({ "teamMemberId": PENDING_MEMBERSHIP }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(reply.json["isRegistered"], false);
    assert_eq!(reply.json["isAccepted"], false);
    assert_eq!(reply.json["email"], "outsider@else.test");
    let link = reply.json["link"].as_str().ok_or("missing link")?;
    let parsed = url::Url::parse(link)?;
    assert_eq!(parsed.path(), "/accounts/register");
    let qp: std::collections::HashMap<String, String> = parsed.query_pairs().into_owned().collect();
    assert_eq!(
        qp.get("email").map(String::as_str),
        Some("outsider@else.test")
    );
    let token = qp.get("token").ok_or("missing token")?;
    let expires: i64 = qp.get("expires").ok_or("missing expires")?.parse()?;
    let signature = qp.get("signature").ok_or("missing signature")?;
    let signing_key =
        TokenSigningKey::from_encryption_secret(Some(&fx.state.config.encryption_secret));
    assert!(verify_expiring_invitation_token(
        &signing_key,
        token,
        PROJECT,
        expires,
        signature,
        fx.now_ms() / 1_000,
    ));

    // Also works by { projectId, email } (ServerEmailLog "Get Invitation Link" flow).
    let by_email = fx
        .post(uri)
        .bearer(&fx.master)
        .json(json!({ "projectId": PROJECT, "email": "outsider@else.test" }))
        .send()
        .await?;
    by_email.assert_ok();
    assert_eq!(by_email.json["isRegistered"], false);
    assert_eq!(by_email.json["isAccepted"], false);
    assert_eq!(by_email.json["email"], "outsider@else.test");

    // A registered member gets the sign-in link with isRegistered=true, isAccepted=true.
    let registered_reply = fx
        .post(uri)
        .bearer(&fx.master)
        .json(json!({ "teamMemberId": MEMBER_MEMBERSHIP }))
        .send()
        .await?;
    registered_reply.assert_ok();
    assert_eq!(
        registered_reply.json,
        json!({
            "link": "http://localhost/accounts",
            "isRegistered": true,
            "isAccepted": true,
            "email": "member@acme.test",
        })
    );

    for (body, status, message) in [
        (
            json!({}),
            StatusCode::BAD_REQUEST,
            "Team member ID is required.",
        ),
        (
            json!({ "teamMemberId": "x" }),
            StatusCode::BAD_REQUEST,
            "Team member ID is required.",
        ),
        (
            json!({ "teamMemberId": "0e000000-0000-4000-8000-0000000000ff" }),
            StatusCode::BAD_REQUEST,
            "This invitation was not found.",
        ),
        (
            json!({ "projectId": OTHER_PROJECT, "email": "outsider@else.test" }),
            StatusCode::BAD_REQUEST,
            INVITATION_NOT_IN_PROJECT_MESSAGE,
        ),
    ] {
        fx.post(uri)
            .by_master()
            .json(body)
            .send()
            .await?
            .assert_error(status, message);
    }
    // The link claims the account at the invited address: nobody but a
    // master administrator gets it, not even the project's owner or a key.
    for call in [fx.post(uri).by_owner(), fx.post(uri).by_member()] {
        call.json(json!({ "teamMemberId": PENDING_MEMBERSHIP }))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    }
    fx.post(uri)
        .with_api_key()
        .json(json!({ "teamMemberId": PENDING_MEMBERSHIP }))
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, ACCESS_TOKEN_REQUIRED);
    Ok(())
}

/// Removing somebody takes every membership they have in the project, or
/// none: the last accepted member of a team that must keep one stays.
#[tokio::test]
async fn removal_reach_and_removal_keep_a_required_team_staffed() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let reach = |user: &str| {
        fx.post("/api/team-member/project-removal-reach")
            .by_owner()
            .json(json!({ "userId": user }))
            .send()
    };
    let reply = reach(MEMBER).await?;
    let mut teams: Vec<&str> = reply.json["teamIds"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    teams.sort_unstable();
    assert_eq!(teams, [OWNERS_TEAM, SUPPORT_TEAM]);
    assert_eq!(reply.json["teamCount"], 2);
    assert_eq!(reply.json["canRemove"], true);

    let remove = |user: &str| {
        fx.post("/api/team-member/remove-user-from-project")
            .by_owner()
            .json(json!({ "userId": user }))
            .send()
    };
    let reply = remove(MEMBER).await?;
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "userId": MEMBER, "removedMemberships": 2 })
    );
    assert!(fx
        .store
        .get_team_member(SUPPORT_MEMBERSHIP)
        .await?
        .is_none());

    // The owner is now the Owners team's only accepted member.
    let reply = reach(OWNER).await?;
    assert_eq!(reply.json["canRemove"], false);
    remove(OWNER)
        .await?
        .assert_error(StatusCode::BAD_REQUEST, LAST_TEAM_MEMBER_ERROR_MESSAGE);
    assert!(fx.store.get_team_member(OWNER_MEMBERSHIP).await?.is_some());
    let reply = remove(OUTSIDER).await?;
    assert_eq!(reply.json["removedMemberships"], 0);

    for (body, message) in [
        (json!({}), "userId is required."),
        (json!({ "userId": "nope" }), "Invalid userId."),
    ] {
        fx.post("/api/team-member/project-removal-reach")
            .by_owner()
            .json(body.clone())
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
        fx.post("/api/team-member/remove-user-from-project")
            .by_owner()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    fx.post("/api/team-member/remove-user-from-project")
        .by_member()
        .json(json!({ "userId": OWNER }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to remove users from this project.",
        );
    Ok(())
}

#[tokio::test]
async fn a_member_leaves_their_own_membership_unless_a_team_needs_them() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let leave = |token: &str, id: &str| {
        fx.post(&format!("/api/team-member/{id}/leave"))
            .bearer(token)
            .send()
    };
    leave(&fx.owner, SUPPORT_MEMBERSHIP).await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "You can only leave your own team membership.",
    );
    leave(&fx.member, "0e000000-0000-4000-8000-0000000000ff")
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Team membership not found.");
    leave(&fx.member, "nope")
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid team member ID.");

    let reply = leave(&fx.member, SUPPORT_MEMBERSHIP).await?;
    assert_eq!(
        reply.json,
        json!({ "teamMemberId": SUPPORT_MEMBERSHIP, "left": true })
    );
    assert!(fx
        .store
        .get_team_member(SUPPORT_MEMBERSHIP)
        .await?
        .is_none());
    let reply = leave(&fx.member, MEMBER_MEMBERSHIP).await?;
    reply.assert_ok();
    leave(&fx.owner, OWNER_MEMBERSHIP)
        .await?
        .assert_error(StatusCode::BAD_REQUEST, LAST_TEAM_MEMBER_ERROR_MESSAGE);
    fx.post(&format!("/api/team-member/{OWNER_MEMBERSHIP}/leave"))
        .through_read_only_mcp()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_ONLY_MCP);
    Ok(())
}

/// The sign-in page asks for a project's SSO and OIDC providers before
/// anyone has signed in, so it is told only of the enabled ones, by id,
/// name and description - never a client secret or certificate.
#[tokio::test]
async fn the_sign_in_page_learns_only_the_enabled_providers_names() -> TestResult {
    let fx = Fixture::new()?;
    let providers = vec![
        json!({
            "_id": "50000000-0000-4000-8000-000000000001",
            "name": "Okta",
            "description": "Company sign-in",
            "isEnabled": true,
            "clientId": "okta-client",
            "clientSecret": "okta-secret",
            "publicCertificate": "-----BEGIN CERTIFICATE-----",
        }),
        // Node's `description` is never null: a provider without one has "".
        json!({ "id": "50000000-0000-4000-8000-000000000002", "name": "Azure", "description": "", "isEnabled": true }),
        json!({ "_id": "50000000-0000-4000-8000-000000000003", "name": "Old", "isEnabled": false }),
        json!({ "_id": "50000000-0000-4000-8000-000000000004", "name": "Unset" }),
    ];
    edit_project(&fx, PROJECT, "Acme Prod", |p| {
        p.sso_providers = providers.clone();
        p.oidc_providers = providers.clone();
    });
    for uri in [
        format!("/api/project-sso/{PROJECT}/sso-list"),
        format!("/api/project-oidc/{PROJECT}/oidc-list"),
    ] {
        let reply = fx.post(&uri).send().await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({
                "data": [
                    {
                        "_id": "50000000-0000-4000-8000-000000000001",
                        "name": "Okta",
                        "description": "Company sign-in",
                    },
                    {
                        "_id": "50000000-0000-4000-8000-000000000002",
                        "name": "Azure",
                        "description": "",
                    },
                ],
                "count": 2,
            }),
            "{uri}"
        );
        fx.post(&uri.replace(PROJECT, "nope"))
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "Invalid project ID.");
    }
    Ok(())
}

/// A project that does not exist has no providers: the listing says so
/// rather than telling an anonymous caller which project ids are taken.
#[tokio::test]
async fn a_project_that_does_not_exist_lists_no_providers() -> TestResult {
    let fx = Fixture::new()?;
    edit_project(&fx, OTHER_PROJECT, "Other Co", |p| {
        p.is_deleted = true;
        p.oidc_providers = vec![json!({ "_id": "x", "name": "Okta", "isEnabled": true })];
    });
    for project in [UNKNOWN_PROJECT, OTHER_PROJECT] {
        for uri in [
            format!("/api/project-sso/{project}/sso-list"),
            format!("/api/project-oidc/{project}/oidc-list"),
        ] {
            let reply = fx.post(&uri).send().await?;
            reply.assert_ok();
            assert_eq!(reply.json, json!({ "data": [], "count": 0 }), "{uri}");
        }
    }
    Ok(())
}

/// Invite suggestions, like the search, are refused for fewer than two
/// letters rather than answered with every person of the project.
#[tokio::test]
async fn invite_suggestions_need_two_letters() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let in_project = format!("/api/team-member/invite-suggestions-in-project/{PROJECT}");
    for body in [json!({}), json!({ "query": "" }), json!({ "query": " n " })] {
        for call in [
            fx.post("/api/team-member/invite-suggestions").by_owner(),
            fx.post(&in_project).bearer(&fx.master),
        ] {
            call.json(body.clone())
                .send()
                .await?
                .assert_error(StatusCode::BAD_REQUEST, TOO_SHORT);
        }
    }
    let reply = fx
        .post("/api/team-member/invite-suggestions")
        .by_owner()
        .json(json!({ "query": "ni" }))
        .send()
        .await?;
    assert_eq!(reply.json["count"], 1);
    Ok(())
}
