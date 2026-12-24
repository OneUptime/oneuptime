//! The report of on-call time, asked over HTTP on PostgreSQL: it counts the logs that the list of
//! on-call time logs finds for whoever asks, and names the people on them as that list does.

use crate::on_call_world::{OnCallWorld, TestResult, ADA, BOB, CAT, DAN, EVE, FAY, PROJECT, TEAM};
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::rbac::plan_required_message;
use ou_db_pg::{
    PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::build_router;
use ou_domain_incidents::pg::PgIncidentsStore;
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, NotificationDispatcher, OnCallTimeLogRecord,
    ReferenceAiDraftProvider, ReferenceTranscriptProvider, SystemClock,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "on-call-time";

/// Another project than the one the report is asked for.
const OTHER_PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1102);

/// The midnight each report starts at.
fn midnight() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 5, 4, 0, 0, 0)
        .single()
        .unwrap_or_default()
}

async fn run_sql(w: &OnCallWorld, sql: String) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&w.pool)
        .await?;
    Ok(())
}

/// Writes that `person` was on call in `project`, for `policy`, between two hours after
/// midnight.
async fn on_call(
    w: &OnCallWorld,
    person: Uuid,
    (project, policy): (Uuid, Option<Uuid>),
    [from, until]: [i64; 2],
) -> TestResult {
    let log = OnCallTimeLogRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project.to_string(),
        user_id: person.to_string(),
        on_call_duty_policy_id: policy.map(|policy| policy.to_string()),
        starts_at: midnight() + Duration::hours(from),
        ends_at: Some(midnight() + Duration::hours(until)),
    };
    w.store.upsert_time_log(log).await?;
    Ok(())
}

/// What the server answers Cat, who asks for the report of `days` days: her role in the project,
/// which is on `plan`, is `role`.
async fn report(
    w: &OnCallWorld,
    plan: PlanType,
    role: UserPermission,
    days: i64,
) -> TestResult<(StatusCode, Value)> {
    let members = InMemoryAuthResolver::new(SECRET);
    members.add_project(ProjectAuthState {
        project_id: PROJECT.to_string(),
        is_blocked: false,
        current_plan: Some(plan),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    members.set_user_global_permissions(
        CAT.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![PROJECT.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    members.set_user_tenant_permissions(
        CAT.to_string(),
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![role],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = members.sign_user_jwt(&UserSessionClaims {
        user_id: CAT.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let state = IncidentsDomainState::new(
        Arc::new(members),
        Arc::new(PgIncidentsStore::new(w.pool.clone())),
        Arc::clone(&w.store),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::clone(&w.live) as Arc<dyn NotificationDispatcher>,
        SECRET,
        Arc::new(SystemClock),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(Arc::clone(&w.service));
    let range = json!({ "startsAt": midnight(), "endsAt": midnight() + Duration::days(days) });
    let request = Request::builder()
        .method("POST")
        .uri("/on-call-duty-policy-time-log/minutes-by-user")
        .header(HEADER_PROJECT_ID, PROJECT.to_string())
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(range.to_string()))?;
    let answer = build_router(state).oneshot(request).await?;
    let status = answer.status();
    let body = to_bytes(answer.into_body(), usize::MAX).await?;
    Ok((status, serde_json::from_slice(&body)?))
}

/// The line of the report about `person`, whom it names `name`, at `address`.
fn line(person: Uuid, name: &str, address: &str, minutes: i64) -> Value {
    json!({
        "userId": person,
        "minutes": minutes,
        "user": { "_id": person, "name": name, "email": address },
    })
}

/// A role limited to some policies is told of the time on call for those alone: of nobody who
/// was on call for the others, and of nobody's hours there.
#[tokio::test]
async fn the_report_counts_the_logs_its_reader_may_read() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[]).await?;
    let security = w.policy("Security", &[]).await?;
    let label = Uuid::new_v4();
    let setup = format!(
        r#"INSERT INTO "OnCallDutyPolicyOwnerUser" ("version", "projectId", "onCallDutyPolicyId", "userId")
           VALUES (1, '{PROJECT}', '{payments}', '{CAT}');
           INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ('{label}', 1, '{PROJECT}', 'Checkout', 'checkout', '#22c55e');
           INSERT INTO "OnCallDutyPolicyLabel" ("onCallDutyPolicyId", "labelId")
           VALUES ('{payments}', '{label}');
           INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{OTHER_PROJECT}', 1, 'Other', 'other');"#
    );
    run_sql(&w, setup).await?;
    on_call(&w, ADA, (PROJECT, Some(payments)), [8, 12]).await?;
    on_call(&w, ADA, (PROJECT, Some(security)), [10, 20]).await?;
    on_call(&w, BOB, (PROJECT, Some(security)), [6, 18]).await?;
    on_call(&w, FAY, (OTHER_PROJECT, None), [6, 18]).await?;
    let ada = |hours: i64| line(ADA, "Ada Lovelace", "ada@example.com", hours * 60);
    let bob = |hours: i64| line(BOB, "Bob Kahn", "bob@example.com", hours * 60);

    let viewer = UserPermission::allow("OnCallViewer");
    let owned = viewer.clone().with_scope(PermissionScope::Owned);
    let labelled = viewer.clone().with_labels([label.to_string()]);
    for limited in [owned, labelled] {
        let told = report(&w, PlanType::Enterprise, limited, 1).await?;
        assert_eq!(told, (StatusCode::OK, json!({ "users": [ada(4)] })));
    }

    let told = report(&w, PlanType::Enterprise, viewer, 1).await?;
    // Two policies at once are one time on call, and whoever was on call first comes first.
    let everybody = json!({ "users": [bob(12), ada(12)] });
    assert_eq!(told, (StatusCode::OK, everybody));
    Ok(())
}

/// A project whose plan has no on-call time logs is told which plan has them.
#[tokio::test]
async fn a_plan_without_on_call_time_logs_is_told_which_plan_has_them() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[]).await?;
    on_call(&w, ADA, (PROJECT, Some(payments)), [8, 12]).await?;
    let owner = UserPermission::allow("ProjectOwner");
    let (status, told) = report(&w, PlanType::Free, owner, 1).await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{told}");
    assert_eq!(told["message"], plan_required_message(PlanType::Growth));
    Ok(())
}

/// Whoever has left the project is named as before, somebody who has not joined it yet as their
/// invitation names them, and nobody whose account is gone is in the report.
#[tokio::test]
async fn people_are_named_as_the_list_of_the_logs_names_them() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[]).await?;
    for (hour, person) in (1..).zip([ADA, BOB, DAN, EVE]) {
        on_call(&w, person, (PROJECT, Some(payments)), [hour, hour + 1]).await?;
    }
    w.leave_project(BOB).await?;
    let picture = Uuid::new_v4();
    let accounts = format!(
        r#"INSERT INTO "File" ("_id", "version", "file", "name", "fileType", "slug")
           VALUES ('{picture}', 1, '', 'ada.png', 'image/png', 'ada-png');
           UPDATE "User" SET "profilePictureId" = '{picture}' WHERE "_id" IN ('{ADA}', '{EVE}');
           UPDATE "User" SET "deletedAt" = now() WHERE "_id" = '{DAN}';
           INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation", "inviteeName", "inviteeEmail")
           VALUES (1, '{PROJECT}', '{TEAM}', '{EVE}', false, 'E. Curie', 'curie@example.com');"#
    );
    run_sql(&w, accounts).await?;

    let owner = UserPermission::allow("ProjectOwner");
    let told = report(&w, PlanType::Growth, owner, 1).await?;
    let mut ada = line(ADA, "Ada Lovelace", "ada@example.com", 60);
    ada["user"]["profilePictureId"] = json!(picture);
    let bob = line(BOB, "Bob Kahn", "bob@example.com", 60);
    let eve = line(EVE, "E. Curie", "curie@example.com", 60);
    assert_eq!(told, (StatusCode::OK, json!({ "users": [ada, bob, eve] })));
    Ok(())
}

/// A range with more logs than one read answers is counted to its last log.
#[tokio::test]
async fn a_range_with_more_logs_than_one_read_answers_is_counted_to_its_end() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    // A minute in every two is Ada's, and the one with the last id is Bob's.
    let logs = format!(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" ("_id", "version", "projectId", "userId", "startsAt", "endsAt")
           SELECT ('00000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid, 1, '{PROJECT}',
               CASE WHEN n > {full} THEN '{BOB}'::uuid ELSE '{ADA}'::uuid END,
               timestamptz '{day}' + n * interval '2 minutes',
               timestamptz '{day}' + n * interval '2 minutes' + interval '1 minute'
           FROM generate_series(1, {full} + 1) n"#,
        full = ou_wire::LIMIT_MAX,
        day = midnight().to_rfc3339(),
    );
    run_sql(&w, logs).await?;
    let owner = UserPermission::allow("ProjectOwner");
    let told = report(&w, PlanType::Growth, owner, 30).await?;
    let every_minute = i64::from(ou_wire::LIMIT_MAX);
    let ada = line(ADA, "Ada Lovelace", "ada@example.com", every_minute);
    let bob = line(BOB, "Bob Kahn", "bob@example.com", 1);
    assert_eq!(told, (StatusCode::OK, json!({ "users": [ada, bob] })));
    Ok(())
}
