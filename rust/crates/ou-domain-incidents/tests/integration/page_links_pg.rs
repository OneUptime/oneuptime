//! A page through a gateway, which hears the answer of the person itself (#17412): it is told the
//! page's links, and a `POST` to one of them answers the page in the name of that person. Whoever
//! brings OneUptime no keys is given no words that ask for one.

use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::on_their_way;
use ou_notifications::provider_webhooks::PUBLIC_BASE;
use ou_notifications::saved_telephony::save_server_telephony;
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::blocked_project_pages_pg::{written, TestResult};
use crate::page_keys_pg::{World, ADA, GRACE};

const GATEWAY: &str = "https://gateway.example.com/messages";

/// Where every SMS and call goes out through a gateway: the server's, or the project's own.
/// Whoever is paged there may resolve incidents.
async fn through_a_gateway(is_projects: bool) -> TestResult<Option<World>> {
    let Some(world) = World::paging_by(&["UserSMS", "UserCall"]).await? else {
        return Ok(None);
    };
    if is_projects {
        let secrets = json!({ "secret": "gateway-secret" });
        world
            .save_account(
                world.project,
                "Gateway",
                json!({ "url": GATEWAY }),
                &secrets,
            )
            .await?;
    } else {
        let settings = json!({
            "callAndSmsProvider": "Gateway", "callAndSmsGatewayUrl": GATEWAY,
            "callAndSmsGatewaySecret": "gateway-secret",
        });
        save_server_telephony(&world.pool, &settings).await?;
    }
    let resolved = json!({
        "projectId": world.project, "name": "Resolved", "slug": "resolved",
        "color": "#16a34a", "order": 3, "isResolvedState": true,
    });
    written(&world.pool, "IncidentState", resolved).await?;
    let may_resolve = json!({
        "projectId": world.project, "teamId": world.team, "permission": "ProjectOwner",
        "isBlockPermission": false,
    });
    written(&world.pool, "TeamPermission", may_resolve).await?;
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(world.pool.clone()),
    )?;
    world.state.set_record_service(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(world.pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    )));
    Ok(Some(world))
}

/// What the gateway was asked last, as an `event` for `to`, about the incident called `title`.
fn asked_for(world: &World, event: &str, to: &str, title: &str) -> TestResult<Value> {
    let asked = world.asked.lock();
    let request = asked.iter().rev().find(|request| {
        let said = request["message"].as_str().unwrap_or_default();
        request["event"] == event && request["to"] == to && said.contains(title)
    });
    let request = request.ok_or_else(|| format!("no {event} to {to}: {asked:?}"))?;
    Ok(request.clone())
}

/// What the gateway is answered that posts to one of a page's links.
async fn follow(world: &World, link: &Value) -> TestResult<(StatusCode, Value)> {
    let path = link
        .as_str()
        .and_then(|link| link.strip_prefix(&format!("{PUBLIC_BASE}/api")))
        .ok_or_else(|| format!("no link to this server: {link}"))?;
    let app = ou_domain_incidents::build_router(Arc::clone(&world.state));
    let answer = app
        .oneshot(Request::post(path).body(Body::empty())?)
        .await?;
    let status = answer.status();
    let body = to_bytes(answer.into_body(), usize::MAX).await?;
    on_their_way::finish().await;
    Ok((status, serde_json::from_slice(&body)?))
}

/// Who resolved the incident of the run, if it is resolved.
async fn resolved_by(world: &World, run: &str) -> TestResult<Option<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT person."name"
           FROM "OnCallDutyPolicyExecutionLog" run
           JOIN "Incident" incident ON incident."_id" = run."triggeredByIncidentId"
           JOIN "IncidentState" state
             ON state."_id" = incident."currentIncidentStateId" AND state."isResolvedState"
           JOIN "IncidentStateTimeline" moved
             ON moved."incidentId" = incident."_id" AND moved."incidentStateId" = state."_id"
           JOIN "User" person ON person."_id" = moved."createdByUserId"
           WHERE run."_id" = $1::uuid"#,
    )
    .bind(run)
    .fetch_optional(&world.pool)
    .await?)
}

async fn links_answer_a_page(is_projects: bool) -> TestResult {
    let world = ou_testkit::or_skip!(through_a_gateway(is_projects).await?);
    let project = json!({ "id": world.project, "name": "Acme" });
    for event in ["sms", "call"] {
        for (action, result) in [
            ("acknowledge", "acknowledged"),
            ("escalate", "escalated"),
            ("resolve", "resolved"),
        ] {
            let title = format!("Disk full {event} {action}");
            let run = world.page_for(&title).await?;
            let request = asked_for(&world, event, ADA, &title)?;
            assert_eq!(request["project"], project, "{request}");
            let said = request["message"].to_string();
            assert!(!said.contains("Press"), "{said}");

            let (status, answer) = follow(&world, &request["actions"][action]).await?;
            assert_eq!(status, StatusCode::OK, "{title}: {answer}");
            assert_eq!(answer["result"], result, "{title}: {answer}");
            let (_, acknowledged_by, is_acknowledged) = world.became(&run).await?;
            let is_answered = action == "acknowledge";
            assert_eq!(
                (acknowledged_by.as_deref(), is_acknowledged),
                (is_answered.then_some("Ada"), is_answered),
                "{title}"
            );
            // Whom it is passed on to can answer it in the same way.
            let passed_on = asked_for(&world, event, GRACE, &title);
            if action == "escalate" {
                let link = &passed_on?["actions"]["acknowledge"];
                assert_eq!(follow(&world, link).await?.1["result"], "acknowledged");
                assert_eq!(world.became(&run).await?.1.as_deref(), Some("Grace"));
            } else {
                assert!(passed_on.is_err(), "{title}: Grace is paged");
            }
            let resolver = resolved_by(&world, &run).await?;
            let is_resolved = action == "resolve";
            assert_eq!(resolver.as_deref(), is_resolved.then_some("Ada"), "{title}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_page_through_the_servers_gateway_is_answered_by_its_links() -> TestResult {
    links_answer_a_page(false).await
}

#[tokio::test]
async fn a_page_through_a_projects_gateway_is_answered_by_its_links() -> TestResult {
    links_answer_a_page(true).await
}

#[tokio::test]
async fn a_call_whose_keys_nobody_brings_back_asks_for_none() -> TestResult {
    let world = ou_testkit::or_skip!(World::paging_by(&["UserCall"]).await?);
    let template = json!({
        "url": "https://http.example.com/call",
        "bodyTemplate": r#"{"to":"{{to}}","said":"{{message}}","answer":"{{acknowledgeUrl}}"}"#,
    });
    let aws = json!({
        "region": "us-east-1", "authenticationType": "Access Key", "accessKeyId": "AKIA1",
        "voiceOriginationIdentity": "+15550001111",
    });
    for (provider, settings) in [("HTTP Template", template), ("AWS End User Messaging", aws)] {
        sqlx::query(r#"DELETE FROM "ProjectCallSMSConfig""#)
            .execute(&world.pool)
            .await?;
        let secrets = json!({ "secretAccessKey": "secret" });
        world
            .save_account(world.project, provider, settings, &secrets)
            .await?;
        let title = format!("Disk full {provider}");
        let (_, call) = world.page(&title).await?;
        let call = call.to_string();
        assert!(call.contains(&title), "{call}");
        assert!(!call.contains("Press"), "{call}");
    }
    Ok(())
}
