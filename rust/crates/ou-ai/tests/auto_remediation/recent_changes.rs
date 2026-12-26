//! What a fix on a Kubernetes cluster is told of the changes recorded before its incident
//! (#17984), over changes and spans in a ClickHouse database of each test's own: the suspects, and
//! the rollouts that `roll_back_change` can undo on the cluster.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, SubsecRound, Utc};
use ou_ai::{evaluate_rules_for_incident, ClickHouseQueryClient};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::command_rounds::{link_cluster_to_incident, seed_cluster};
use crate::plan::{Answer, ScriptedModel};
use crate::signals::{to_the_second, Telemetry};
use crate::support::{TestResult, World};

/// The incident's cluster `name`, on which a person approves each fix.
async fn cluster_of_the_incident(world: &World, name: &str) -> TestResult<Uuid> {
    let cluster = cluster(world, name).await?;
    link_cluster_to_incident(&world.pool, world.incident_id, cluster).await?;
    Ok(cluster)
}

async fn cluster(world: &World, name: &str) -> TestResult<Uuid> {
    let posture = json!({ "inCluster": true, "allowWrites": true });
    let (cluster, _agent) = seed_cluster(world, name, "RequireApproval", posture).await?;
    Ok(cluster)
}

async fn service(world: &World, name: &str) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug) VALUES (1, $1, $2, $2)
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(name)
    .fetch_one(&world.pool)
    .await?)
}

/// The change `title` that was recorded at `at`, of `service` when it names one.
fn change(
    world: &World,
    title: &str,
    at: DateTime<Utc>,
    service: Option<Uuid>,
    attributes: Value,
) -> (Uuid, Value) {
    let id = Uuid::new_v4();
    let mut row = json!({
        "_id": id, "projectId": world.project_id, "time": to_the_second(at),
        "eventType": "deployment", "title": title, "attributes": attributes,
        "retentionDate": to_the_second(at + Duration::days(30)), "createdAt": to_the_second(at),
    });
    if let Some(service) = service {
        row["primaryEntityId"] = json!(service);
        row["primaryEntityType"] = json!("OpenTelemetry");
    }
    (id, row)
}

/// What the rollout of `deployment`, as `shop/checkout`, on `cluster` says of itself.
fn rollout(cluster: Uuid, deployment: &str) -> Value {
    let (namespace, name) = deployment.split_once('/').unwrap_or_default();
    json!({
        "oneuptime.change.source": "kubernetes", "oneuptime.kubernetes.cluster.id": cluster,
        "k8s.namespace.name": namespace, "k8s.deployment.name": name,
    })
}

/// What the incident's fix is told: its instructions, and its question.
async fn told_the_fix(world: &World) -> TestResult<(String, String)> {
    evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    let fix = world.only_fix().await?;
    let model = ScriptedModel::answering(vec![Answer::Text("Nothing to change here.".to_string())]);
    world.work(world.run_of(fix).await?, &model).await?;
    // Whatever it was told of the changes, the fix went on to its end.
    assert_eq!(world.fix(fix).await?["status"], json!("NoneApplicable"));
    Ok(model.first_prompt())
}

/// What `question` says of the changes.
fn recent_changes(question: &str) -> &str {
    let section = question.split_once("\n# Recent changes\n");
    section.map_or("", |(_, changes)| changes)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_is_told_which_rollout_broke_the_service_and_which_it_can_undo() -> TestResult {
    let mut world = ou_testkit::or_skip!(World::new().await?);
    let telemetry = ou_testkit::or_skip!(Telemetry::of(&mut world).await?);
    world.llm_provider().await?;
    let prod = cluster_of_the_incident(&world, "prod-eu").await?;
    let elsewhere = cluster(&world, "prod-us").await?;
    let checkout = service(&world, "checkout").await?;

    let now = Utc::now().trunc_subsecs(0);
    let ago = |minutes: i64| now - Duration::minutes(minutes);
    let (nearer, worker) = change(
        &world,
        "Rolled out batch/worker",
        ago(10),
        None,
        rollout(prod, "batch/worker"),
    );
    let (broke, rolled_out) = change(
        &world,
        "Rolled out shop/checkout",
        ago(40),
        Some(checkout),
        rollout(prod, "shop/checkout"),
    );
    let (other, on_another) = change(
        &world,
        "Rolled out shop/checkout there",
        ago(5),
        None,
        rollout(elsewhere, "shop/checkout"),
    );
    telemetry
        .insert("ChangeEventV1Local", &[worker, rolled_out, on_another])
        .await?;
    // One in five of the checkout's requests fails since its rollout.
    let spans = (world.project_id, checkout);
    telemetry.spans(spans, ago(50), 600, 0).await?;
    telemetry.spans(spans, ago(35), 600, 120).await?;

    let (instructions, question) = told_the_fix(&world).await?;
    let first = "\n- Rollback first: when the Recent changes below mark a Kubernetes rollout on this cluster SUSPECT and what you find agrees that it caused the signal, roll it back with roll_back_change (its changeId) before any other change.";
    assert!(instructions.contains(first), "{instructions}");

    let changes = recent_changes(&question);
    let at = |minutes: i64| ago(minutes).to_rfc3339_opts(SecondsFormat::Millis, true);
    let suspect = format!("\n- SUSPECT: {}", at(40));
    let listed: Vec<&str> = changes
        .lines()
        .filter(|line| line.starts_with("- "))
        .collect();
    // The suspect first, then what happened on the fix's cluster, then the rest.
    let ids = [broke, nearer, other];
    for (line, id) in listed.iter().zip(ids) {
        assert!(line.contains(&format!("[changeId: {id}]")), "{changes}");
    }
    for says in [
        suspect.as_str(),
        " - service \"checkout\": \"Rolled out shop/checkout\" (deployment shop/checkout, recorded from a new Kubernetes ReplicaSet)",
        "If a change caused this incident, rolling it back is usually the fastest safe fix.",
        &format!(
            "\n\nRollouts roll_back_change can undo in this round:\n- SUSPECT: Deployment \"shop/checkout\" at {} [changeId: {broke}]\n- Deployment \"batch/worker\" at {} [changeId: {nearer}]",
            at(40),
            at(10)
        ),
    ] {
        assert!(changes.contains(says), "no {says:?} in:\n{question}");
    }
    assert_eq!(listed.len(), 5, "{changes}");
    Ok(())
}

/// Some of the project's people read clusters and services only where they carry a label, and
/// `labelled` clusters and services do.
async fn set_apart(world: &World, labelled: [&[Uuid]; 2]) -> TestResult {
    let label: Uuid = sqlx::query_scalar(
        r##"INSERT INTO "Label" (version, "projectId", name, slug, color)
            VALUES (1, $1, 'Finance', 'finance', '#000000') RETURNING "_id""##,
    )
    .bind(world.project_id)
    .fetch_one(&world.pool)
    .await?;
    let team: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug)
           VALUES (1, $1, 'Finance', 'finance') RETURNING "_id""#,
    )
    .bind(world.project_id)
    .fetch_one(&world.pool)
    .await?;
    for permission in ["ReadKubernetesCluster", "ReadService"] {
        let permission: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, scope,
                   "isBlockPermission")
               VALUES (1, $1, $2, $3, 'All', FALSE) RETURNING "_id""#,
        )
        .bind(world.project_id)
        .bind(team)
        .bind(permission)
        .fetch_one(&world.pool)
        .await?;
        link(
            &world.pool,
            r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
            permission,
            label,
        )
        .await?;
    }
    let [clusters, services] = labelled;
    for cluster in clusters {
        let carries = r#"INSERT INTO "KubernetesClusterLabel" ("kubernetesClusterId", "labelId") VALUES ($1, $2)"#;
        link(&world.pool, carries, *cluster, label).await?;
    }
    for service in services {
        let carries = r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1, $2)"#;
        link(&world.pool, carries, *service, label).await?;
    }
    Ok(())
}

async fn link(pool: &PgPool, sql: &'static str, one: Uuid, other: Uuid) -> TestResult {
    sqlx::query(sql).bind(one).bind(other).execute(pool).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_of_what_some_reader_may_not_see_is_neither_told_nor_counted() -> TestResult {
    let mut world = ou_testkit::or_skip!(World::new().await?);
    let telemetry = ou_testkit::or_skip!(Telemetry::of(&mut world).await?);
    world.llm_provider().await?;
    let prod = cluster_of_the_incident(&world, "prod-eu").await?;
    let finance = cluster(&world, "finance-eu").await?;
    let checkout = service(&world, "checkout").await?;
    let payslips = service(&world, "payslips").await?;
    // The fix's own cluster carries the label too: what a fix changes, its readers are told of.
    set_apart(&world, [&[prod, finance], &[payslips]]).await?;

    let now = Utc::now().trunc_subsecs(0);
    let ago = |minutes: i64| now - Duration::minutes(minutes);
    let on = |minutes: i64, service: Option<Uuid>, attributes: Value| {
        change(&world, "Rolled out", ago(minutes), service, attributes)
    };
    let (told, on_its_cluster) = on(30, None, rollout(prod, "shop/checkout"));
    let left_out = [
        // A service that they may read, on a cluster that they may not.
        on(25, Some(checkout), rollout(finance, "hr/payroll")),
        on(20, Some(payslips), rollout(prod, "hr/payslips")),
        // Nothing says whose this is.
        on(15, None, json!({ "service.version": "1.4.0" })),
    ];
    let mut rows = vec![on_its_cluster];
    rows.extend(left_out.iter().map(|(_, row)| row.clone()));
    telemetry.insert("ChangeEventV1Local", &rows).await?;

    let (_, question) = told_the_fix(&world).await?;
    let changes = recent_changes(&question);
    let named = |line: &&str| line.starts_with("- ");
    assert_eq!(changes.lines().filter(named).count(), 2, "{changes}");
    assert_eq!(
        changes.matches(&told.to_string()).count(),
        2,
        "once among the changes, once among what it can undo: {changes}"
    );
    for (id, _) in &left_out {
        assert!(!question.contains(&id.to_string()), "{question}");
    }
    assert!(!question.contains("hr/"), "{question}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_is_told_that_nothing_changed() -> TestResult {
    let mut world = ou_testkit::or_skip!(World::new().await?);
    let _telemetry = ou_testkit::or_skip!(Telemetry::of(&mut world).await?);
    world.llm_provider().await?;
    cluster_of_the_incident(&world, "prod-eu").await?;
    let (_, question) = told_the_fix(&world).await?;
    let changes = recent_changes(&question);
    assert!(
        changes.starts_with("No change was recorded from "),
        "{question}"
    );
    assert!(
        changes.contains("\n\nNone of these changes is a Kubernetes rollout on a cluster this round may change, so roll_back_change has nothing to undo here."),
        "{question}"
    );
    Ok(())
}

/// Telemetry that cannot be read.
#[derive(Debug)]
struct Unreadable;

#[async_trait]
impl ClickHouseQueryClient for Unreadable {
    async fn query_json_rows(&self, _sql: &str) -> Result<Vec<Value>, String> {
        Err("Too many simultaneous queries".to_string())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_goes_on_when_the_changes_cannot_be_read() -> TestResult {
    let mut world = ou_testkit::or_skip!(World::new().await?);
    let services = world.services.clone();
    world.services = services.with_clickhouse(Some(Arc::new(Unreadable)));
    world.llm_provider().await?;
    cluster_of_the_incident(&world, "prod-eu").await?;
    let (_, question) = told_the_fix(&world).await?;
    assert!(question.contains("Checkout is down"), "{question}");
    assert_eq!(recent_changes(&question), "");
    Ok(())
}
