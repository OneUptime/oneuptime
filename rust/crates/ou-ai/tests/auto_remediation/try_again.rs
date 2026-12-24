//! Try again on the Remediation step of an incident's or an alert's AI card, asked through the
//! route the Dashboard calls: who may ask, refused in the order and the words of Node's route;
//! what stops OneUptime AI from deciding again; and two people who press it at the same moment.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use chrono::Utc;
use ou_base_api::ProjectAuthState;
use ou_cache::AtomicCacheBackend as _;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use crate::approval::Server;
use crate::support::{TestResult, World};

const TRY_AGAIN: &str = "/api/auto-remediation/try-again";

const MAY_NOT_CHANGE: &str = "You do not have permission to change this incident, so you cannot ask OneUptime AI to try fixing it again.";

/// What the rules decided so far, the last first: the stage, and the reasons given.
async fn decisions(world: &World) -> TestResult<Vec<(String, Value)>> {
    Ok(sqlx::query_as(
        r#"SELECT stage, entries FROM "AutoRemediationDecision"
            WHERE "projectId" = $1 ORDER BY "createdAt" DESC"#,
    )
    .bind(world.project_id)
    .fetch_all(&world.pool)
    .await?)
}

/// An incident like the world's own, in another project.
async fn incident_of_another_project(world: &World) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"WITH project AS (
               INSERT INTO "Project" (version, name, slug) VALUES (1, 'Bakery', 'bakery')
               RETURNING "_id"
           )
           INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId",
               "incidentSeverityId")
           SELECT 1, project."_id", 'The oven is off', 'the-oven-is-off',
                  i."currentIncidentStateId", i."incidentSeverityId"
             FROM project, "Incident" i WHERE i."_id" = $1
           RETURNING "_id""#,
    )
    .bind(world.incident_id)
    .fetch_one(&world.pool)
    .await?)
}

/// Each refusal comes before the ones after it: too many presses, a product switched off, nobody
/// signed in, a project they are not in, a record that is not one, one they do not read, and one
/// they may not change. Nothing is decided meanwhile.
#[tokio::test]
async fn try_again_is_refused_in_nodes_order_and_words() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let project = world.project_id.to_string();
    let on_incident = json!({ "incidentId": world.incident_id });
    let on_alert = json!({ "alertId": world.alert_id });
    let counters = Arc::new(ou_cache::LocalCacheBackend::new(64));
    let server_with_only = |products: &str| {
        Server::with(&world, |state| {
            state
                .with_remediation_round_counters(counters.clone())
                .with_server_products(ServerProducts::new(
                    Arc::clone(&world.services.db),
                    products,
                    false,
                ))
        })
    };
    let nobody = [("tenantid", project.clone())];
    let sign_in = json!("Authentication required. Please sign in to access this resource.");

    // Incidents are switched off on this server.
    let server = server_with_only("alerts");
    let member = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let incidents_off = json!("Incidents is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted.");
    for (asked_about, status, message) in [
        (on_incident.clone(), StatusCode::FORBIDDEN, &incidents_off),
        // What it is about is said by its kind first, then by the IDs it carries.
        (
            json!({ "subjectType": " incident ", "alertId": world.alert_id }),
            StatusCode::FORBIDDEN,
            &incidents_off,
        ),
        (
            json!({ "subjectType": "alert", "incidentId": world.incident_id }),
            StatusCode::UNAUTHORIZED,
            &sign_in,
        ),
        (on_alert.clone(), StatusCode::UNAUTHORIZED, &sign_in),
    ] {
        let (answered, _, answer) = server
            .post_with(TRY_AGAIN, asked_about.clone(), &nobody)
            .await?;
        assert_eq!(
            (answered, &answer["message"]),
            (status, message),
            "{asked_about}"
        );
    }
    // Thirty presses in a quarter of an hour: the next one is refused before all of it.
    let window = Utc::now().timestamp_millis() / (15 * 60 * 1000);
    let presses = format!("autoremediationround:rl:try-again:u:{}:{window}", member.id);
    for _ in 0..30 {
        counters
            .increment_with_expiry(&presses, Duration::from_secs(30 * 60))
            .await?;
    }
    let (status, retry_after, answer) =
        server.post(TRY_AGAIN, on_incident.clone(), &member).await?;
    assert_eq!(
        (status, &answer["message"]),
        (
            StatusCode::TOO_MANY_REQUESTS,
            &json!("You have asked OneUptime AI to try again too many times in the last few minutes. Wait a few minutes, then try again.")
        )
    );
    assert!(retry_after.is_some());

    // Everything is on.
    let server = server_with_only("");
    let (status, _, answer) = server
        .post_with(TRY_AGAIN, on_incident.clone(), &nobody)
        .await?;
    assert_eq!(
        (status, &answer["message"]),
        (StatusCode::UNAUTHORIZED, &sign_in)
    );
    let api_key = Uuid::new_v4();
    server.people.add_project_api_key(
        api_key,
        project.clone(),
        Uuid::new_v4().to_string(),
        "A key",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectAdmin")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    let another_project = Uuid::new_v4().to_string();
    server.people.add_project(ProjectAuthState {
        project_id: another_project.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let member = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let bearer = ("authorization", format!("Bearer {}", member.token));
    for (headers, status, message) in [
        (
            vec![
                ("tenantid", project.clone()),
                ("apikey", api_key.to_string()),
            ],
            StatusCode::UNPROCESSABLE_ENTITY,
            "A logged-in user session is required.",
        ),
        (
            vec![bearer.clone()],
            StatusCode::BAD_REQUEST,
            "Project ID is required",
        ),
        (
            vec![("tenantid", another_project), bearer],
            StatusCode::UNPROCESSABLE_ENTITY,
            "You are not authorized to access this project's data.",
        ),
    ] {
        // Who asks comes before what they ask about.
        for asked_about in [&on_incident, &json!({})] {
            let (answered, _, answer) = server
                .post_with(TRY_AGAIN, asked_about.clone(), &headers)
                .await?;
            assert_eq!(
                (answered, &answer["message"]),
                (status, &json!(message)),
                "{asked_about}"
            );
        }
    }

    // What they ask about, and what they may do to it.
    let opens_alerts = server
        .member(vec![UserPermission::allow("CreateAlert")])
        .await?;
    let reads_incidents = server
        .member(vec![UserPermission::allow("ReadProjectIncident")])
        .await?;
    let bad = StatusCode::BAD_REQUEST;
    let elsewhere = incident_of_another_project(&world).await?;
    let one_of_them = "Send exactly one of incidentId and alertId.";
    let not_an_incident = "Incident not found (or you do not have access to it).";
    for (who, asked_about, status, message) in [
        (
            &opens_alerts,
            json!({ "incidentId": "7" }),
            bad,
            "incidentId must be a valid ID.",
        ),
        (
            &opens_alerts,
            json!({ "incidentId": "7", "alertId": 7 }),
            bad,
            "incidentId must be a valid ID.",
        ),
        (
            &opens_alerts,
            json!({ "alertId": 7 }),
            bad,
            "alertId must be a valid ID.",
        ),
        (
            &opens_alerts,
            json!({ "alertId": world.alert_id.simple().to_string() }),
            bad,
            "alertId must be a valid ID.",
        ),
        (
            &opens_alerts,
            json!({ "incidentId": "", "alertId": null }),
            bad,
            one_of_them,
        ),
        (
            &opens_alerts,
            json!({ "incidentId": world.incident_id, "alertId": world.alert_id }),
            bad,
            one_of_them,
        ),
        (
            &member,
            json!({ "incidentId": Uuid::new_v4() }),
            bad,
            not_an_incident,
        ),
        (
            &member,
            json!({ "incidentId": world.alert_id }),
            bad,
            not_an_incident,
        ),
        (
            &member,
            json!({ "incidentId": elsewhere }),
            bad,
            not_an_incident,
        ),
        (
            &member,
            json!({ "alertId": Uuid::new_v4() }),
            bad,
            "Alert not found (or you do not have access to it).",
        ),
        (
            &reads_incidents,
            on_incident.clone(),
            StatusCode::UNPROCESSABLE_ENTITY,
            MAY_NOT_CHANGE,
        ),
    ] {
        let (answered, _, answer) = server.post(TRY_AGAIN, asked_about.clone(), who).await?;
        assert_eq!(
            (answered, &answer["message"]),
            (status, &json!(message)),
            "{asked_about}"
        );
    }
    // Somebody who may read no incidents at all is told that, not that it is not there.
    let (status, _, answer) = server.post(TRY_AGAIN, on_incident, &opens_alerts).await?;
    let message = answer["message"].as_str().unwrap_or_default();
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert!(
        message.starts_with("You do not have permission to read incidents."),
        "{message}"
    );

    assert_eq!(decisions(&world).await?, []);
    Ok(())
}

/// A resolved record, one whose investigation is not over, one with a fix on its way and one
/// decided about moments ago are left alone, in the words of the record's kind. Otherwise
/// OneUptime AI decides again, with the project's settings of now, and the answer says no more
/// than that it did.
#[tokio::test]
async fn oneuptime_ai_decides_again_when_nothing_stops_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let member = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    // The project's AI is off now: what is decided says so, and nobody is refused for it.
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(world.project_id)
        .execute(&world.pool)
        .await?;

    for (table, kind, id) in [
        ("Incident", "incident", world.incident_id),
        ("Alert", "alert", world.alert_id),
    ] {
        let key = format!("{kind}Id");
        let run = async |sql: String| {
            sqlx::query(AssertSqlSafe(sql))
                .bind(id)
                .execute(&world.pool)
                .await
        };
        let move_to = async |is_resolved: bool| {
            run(format!(
                r#"UPDATE "{table}" SET "current{table}StateId" =
                       (SELECT "_id" FROM "{table}State" WHERE "isResolvedState" = {is_resolved})
                    WHERE "_id" = $1"#
            ))
            .await
        };
        let press = async || {
            // An ID is read without the spaces around it.
            let mut asked_about = json!({});
            asked_about[&key] = json!(format!(" {id} "));
            let (status, _, answer) = server.post(TRY_AGAIN, asked_about, &member).await?;
            TestResult::Ok((status, answer))
        };
        let refused_with = async |message: String| {
            let (status, answer) = press().await?;
            assert_eq!(
                (status, &answer["message"]),
                (StatusCode::BAD_REQUEST, &json!(message))
            );
            TestResult::Ok(())
        };
        let decided_before = decisions(&world).await?.len();

        move_to(true).await?;
        refused_with(format!(
            "This {kind} is resolved, so OneUptime AI does not try to fix it."
        ))
        .await?;
        move_to(false).await?;

        run(format!(
            r#"INSERT INTO "AutoRemediationDecision" (version, "projectId", "{key}", stage, entries)
               SELECT 1, "projectId", "_id", 'WaitingForInvestigation', '[]' FROM "{table}"
                WHERE "_id" = $1"#
        ))
        .await?;
        refused_with(format!(
            "OneUptime AI decides how to fix this {kind} as soon as its investigation is done."
        ))
        .await?;
        run(format!(
            r#"DELETE FROM "AutoRemediationDecision" WHERE "{key}" = $1"#
        ))
        .await?;

        run(format!(
            r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "{key}",
                   "suggestionType", status, "executionMode")
               SELECT 1, "projectId", "_id", 'CommandPlan', 'Planning', 'Suggest' FROM "{table}"
                WHERE "_id" = $1"#
        ))
        .await?;
        for status in ["Planning", "Suggested"] {
            run(format!(
                r#"UPDATE "AutoRemediationSuggestion" SET status = '{status}' WHERE "{key}" = $1"#
            ))
            .await?;
            refused_with(format!(
                "A fix for this {kind} is being worked out or waits for approval. Approve or dismiss it first."
            ))
            .await?;
        }
        run(format!(
            r#"UPDATE "AutoRemediationSuggestion" SET status = 'Dismissed' WHERE "{key}" = $1"#
        ))
        .await?;
        assert_eq!(decisions(&world).await?.len(), decided_before);

        assert_eq!(
            press().await?,
            (StatusCode::OK, json!({ "result": "Evaluated" }))
        );
        let decided = decisions(&world).await?;
        assert_eq!(decided.len(), decided_before + 1);
        assert_eq!(decided[0].0, "Evaluated");
        assert_eq!(
            decided[0].1[0]["reason"],
            json!("EnableAiOff"),
            "{decided:?}"
        );
        refused_with(format!(
            "OneUptime AI has just checked this {kind}. Try again in a moment."
        ))
        .await?;
        assert_eq!(decisions(&world).await?.len(), decided_before + 1);
    }
    Ok(())
}

/// Two people press Try again at the same moment, and both find an incident nobody decided about:
/// one decision is made, and the second of them is told that it was just made.
#[tokio::test]
async fn two_presses_at_once_make_one_decision() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let ada = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let ben = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let on_incident = json!({ "incidentId": world.incident_id });

    // Decisions are read and not written down while this holds the table: the first press waits
    // with its decision made, and the second has looked at the incident by then.
    let mut held = world.pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "AutoRemediationDecision" IN SHARE MODE"#)
        .execute(&mut *held)
        .await?;
    let let_go = async {
        for _ in 0..200 {
            let is_one_waiting: bool = sqlx::query_scalar(
                r#"SELECT EXISTS (SELECT 1 FROM pg_locks
                    WHERE relation = '"AutoRemediationDecision"'::regclass AND NOT granted
                      AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))"#,
            )
            .fetch_one(&world.pool)
            .await?;
            if is_one_waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        held.rollback().await?;
        TestResult::Ok(())
    };
    let (first, second, released) = tokio::join!(
        server.post(TRY_AGAIN, on_incident.clone(), &ada),
        server.post(TRY_AGAIN, on_incident.clone(), &ben),
        let_go
    );
    released?;
    let mut answers = [first?, second?].map(|(status, _, answer)| (status, answer));
    answers.sort_by_key(|(status, _)| *status);
    let [(decided, answer), (refused, refusal)] = answers;
    assert_eq!(
        (decided, answer),
        (StatusCode::OK, json!({ "result": "Evaluated" }))
    );
    assert_eq!(
        (refused, &refusal["message"]),
        (
            StatusCode::BAD_REQUEST,
            &json!("OneUptime AI has just checked this incident. Try again in a moment.")
        )
    );
    assert_eq!(decisions(&world).await?.len(), 1);
    Ok(())
}
