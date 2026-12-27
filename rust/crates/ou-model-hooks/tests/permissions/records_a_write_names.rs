//! A write names only records its author may read (Node's `RelationListPermission` and
//! `checkNamedPrivateRecords`): in a list, in a field of its own, and through a record that can
//! be private. Each scene shows the refusal, with nothing written, and the write of somebody who
//! may read what it names.

use crate::support::{Answer, Member, TestResult, World};
use async_trait::async_trait;
use http::{Method, StatusCode};
use ou_db_pg::{refusal_message, CreateBy, DbError, HookContext, ModelHooks, OnCreate};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// A refusal of records as if they did not exist: what names them, and each as sent.
fn assert_unknown(answer: &Answer, subject: &str, named: &[String]) {
    assert_eq!(
        (answer.status, answer.message()),
        (
            StatusCode::BAD_REQUEST,
            refusal_message(Some(subject), named).as_str()
        )
    );
}

/// A monitor of the project carrying `label`.
async fn monitor(world: &World, name: &str, status: Uuid, label: Uuid) -> TestResult<Uuid> {
    let monitor = world
        .row(
            "Monitor",
            json!({
                "projectId": world.project, "name": name, "slug": name, "monitorType": "Manual",
                "currentMonitorStatusId": status,
            }),
        )
        .await?;
    world
        .link("MonitorLabel", ("monitorId", monitor), ("labelId", label))
        .await?;
    Ok(monitor)
}

/// The monitors `secret` lists.
async fn monitors_of(world: &World, secret: Uuid) -> TestResult<BTreeSet<Uuid>> {
    let listed: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorId" FROM "MonitorSecretMonitor" WHERE "monitorSecretId" = $1"#,
    )
    .bind(secret)
    .fetch_all(&world.pool)
    .await?;
    Ok(listed.into_iter().collect())
}

#[tokio::test]
async fn a_list_takes_only_records_its_author_may_read() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (eu, us) = (world.label("eu").await?, world.label("us").await?);
    let status = world
        .row(
            "MonitorStatus",
            json!({
                "projectId": world.project, "name": "Operational", "slug": "operational",
                "color": "#00ff00", "priority": 1,
            }),
        )
        .await?;
    let ours = monitor(&world, "ours", status, eu).await?;
    let theirs = monitor(&world, "theirs", status, us).await?;
    let also_theirs = monitor(&world, "also-theirs", status, us).await?;
    let author = world
        .member(&[
            "ReadMonitorSecret",
            "CreateMonitorSecret",
            "EditMonitorSecret",
        ])
        .await?;
    world
        .grant_on_label(&author, "ReadProjectMonitor", eu)
        .await?;
    let admin = world.member(&["ProjectAdmin"]).await?;
    let list = |monitors: &[Uuid]| -> Vec<Value> {
        monitors.iter().map(|id| json!({ "_id": id })).collect()
    };

    let secret = |monitors: &[Uuid]| {
        json!({ "data": {
            "projectId": world.project, "name": "Token", "secretValue": "hunter2",
            "monitors": list(monitors),
        }})
    };
    let refused = world
        .ask(
            &author,
            Method::POST,
            "monitor-secret",
            secret(&[ours, theirs]),
        )
        .await?;
    assert_unknown(
        &refused,
        "monitor secret",
        &[format!("Monitors \"{theirs}\"")],
    );
    assert_eq!(world.count("MonitorSecret").await?, 0);
    let created = world
        .ask(&author, Method::POST, "monitor-secret", secret(&[ours]))
        .await?;
    assert_eq!(created.status, StatusCode::OK, "{created:?}");
    let id = created.id()?;
    let path = format!("monitor-secret/{id}");

    // An admin adds a monitor the author does not see; the author's own saves keep it.
    let lists = |monitors: &[Uuid]| json!({ "data": { "monitors": list(monitors) } });
    let widened = world
        .ask(&admin, Method::PUT, &path, lists(&[ours, theirs]))
        .await?;
    assert_eq!(widened.status, StatusCode::OK, "{widened:?}");
    let kept = world
        .ask(&author, Method::PUT, &path, lists(&[theirs, ours]))
        .await?;
    assert_eq!(kept.status, StatusCode::OK, "{kept:?}");

    // Another one is refused, whole or added by itself.
    let by_entry = json!({ "data": {}, "addToList": { "monitors": [also_theirs] } });
    for body in [lists(&[ours, theirs, also_theirs]), by_entry] {
        let refused = world.ask(&author, Method::PUT, &path, body).await?;
        assert_unknown(
            &refused,
            "monitor secret",
            &[format!("Monitors \"{also_theirs}\"")],
        );
        assert_eq!(
            monitors_of(&world, id).await?,
            BTreeSet::from([ours, theirs])
        );
    }
    let added = json!({ "data": {}, "addToList": { "monitors": [also_theirs] } });
    let by_admin = world.ask(&admin, Method::PUT, &path, added).await?;
    assert_eq!(by_admin.status, StatusCode::OK, "{by_admin:?}");
    assert_eq!(monitors_of(&world, id).await?.len(), 3);
    Ok(())
}

#[tokio::test]
async fn a_setting_that_holds_credentials_is_named_only_by_who_may_read_it() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let server = world
        .row(
            "ProjectSMTPConfig",
            json!({
                "projectId": world.project, "name": "Mail", "slug": "mail",
                "hostname": "mail.example.com", "fromEmail": "status@example.com",
                "fromName": "Acme",
            }),
        )
        .await?;
    let page = world
        .row(
            "StatusPage",
            json!({ "projectId": world.project, "name": "Status", "slug": "status" }),
        )
        .await?;
    let path = format!("status-page/{page}");
    let uses_server = json!({ "data": { "smtpConfigId": server } });
    let editor = world.member(&["StatusPageMember"]).await?;
    let refused = world
        .ask(&editor, Method::PUT, &path, uses_server.clone())
        .await?;
    assert_unknown(
        &refused,
        "status page",
        &[format!("SMTP Config \"{server}\"")],
    );
    let smtp_of = || async {
        sqlx::query_scalar::<_, Option<Uuid>>(
            r#"SELECT "smtpConfigId" FROM "StatusPage" WHERE "_id" = $1"#,
        )
        .bind(page)
        .fetch_one(&world.pool)
        .await
    };
    assert_eq!(smtp_of().await?, None);
    let reader = world
        .member(&["StatusPageMember", "ReadProjectSMTPConfig"])
        .await?;
    let saved = world.ask(&reader, Method::PUT, &path, uses_server).await?;
    assert_eq!(saved.status, StatusCode::OK, "{saved:?}");
    assert_eq!(smtp_of().await?, Some(server));
    Ok(())
}

/// An incident of the project, private, owned by `owner` alone.
async fn private_incident(world: &World, owner: &Member) -> TestResult<Uuid> {
    let project = world.project;
    let state = world
        .row(
            "IncidentState",
            json!({ "projectId": project, "name": "Created", "slug": "created", "color": "#ff0000", "order": 1 }),
        )
        .await?;
    let severity = world
        .row(
            "IncidentSeverity",
            json!({ "projectId": project, "name": "High", "slug": "high", "color": "#ff0000", "order": 1 }),
        )
        .await?;
    let incident = world
        .row(
            "Incident",
            json!({
                "projectId": project, "title": "Breach", "slug": "breach", "isPrivate": true,
                "currentIncidentStateId": state, "incidentSeverityId": severity,
            }),
        )
        .await?;
    world
        .row(
            "IncidentOwnerUser",
            json!({ "projectId": project, "incidentId": incident, "userId": owner.user }),
        )
        .await?;
    Ok(incident)
}

/// What the on-call service does to a run of an on-call policy as it is created
/// (`ou-domain-incidents`' run hooks, which this crate does not build on): one paging now is
/// Scheduled, and says so. Its status is OneUptime's to write, so a run made through the API has
/// it from there.
struct ScheduledRuns;

#[async_trait]
impl ModelHooks for ScheduledRuns {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        create_by
            .data
            .insert("status".to_string(), json!("Scheduled"));
        create_by
            .data
            .insert("statusMessage".to_string(), json!("Scheduled."));
        Ok(OnCreate::new(create_by))
    }
}

#[tokio::test]
async fn a_record_about_a_private_incident_is_made_only_by_who_sees_it() -> TestResult {
    let runs: Arc<dyn ModelHooks> = Arc::new(ScheduledRuns);
    let Some(world) = World::with_hooks(&[("OnCallDutyPolicyExecutionLog", runs)]).await? else {
        return Ok(());
    };
    let owner = world.member(&["ProjectMember"]).await?;
    let other = world.member(&["ProjectMember"]).await?;
    let incident = private_incident(&world, &owner).await?;
    let policy = world
        .row(
            "OnCallDutyPolicy",
            json!({ "projectId": world.project, "name": "Primary", "slug": "primary" }),
        )
        .await?;
    let page = json!({ "data": {
        "projectId": world.project, "onCallDutyPolicyId": policy,
        "triggeredByIncidentId": incident, "userNotificationEventType": "Incident Created",
    }});
    const PAGES: &str = "on-call-duty-policy-execution-log";
    let refused = world.ask(&other, Method::POST, PAGES, page.clone()).await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{refused:?}");
    assert!(
        refused.message().contains(&incident.to_string()) && !refused.message().contains("private"),
        "{refused:?}"
    );
    assert_eq!(world.count("OnCallDutyPolicyExecutionLog").await?, 0);
    let paged = world.ask(&owner, Method::POST, PAGES, page).await?;
    assert_eq!(paged.status, StatusCode::OK, "{paged:?}");
    assert_eq!(world.count("OnCallDutyPolicyExecutionLog").await?, 1);
    Ok(())
}
