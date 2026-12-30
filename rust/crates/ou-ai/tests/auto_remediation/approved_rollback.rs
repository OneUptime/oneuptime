//! The rollback of a rollout that a person approved. `kubectl rollout undo` goes back one
//! revision from whatever runs, so it runs only while the rollout it was approved for is still
//! the last of its Deployment.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_ai::auto_remediation::approved_plan::run_approved_plan;
use ou_ai::auto_remediation::RemediationServices;
use ou_ai::HttpClickHouseQueryClient;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::commands::{approved, Answers, Cluster};
use crate::support::{TestResult, World};

const UNDO: &str = "kubectl rollout undo deployment/checkout -n shop";

/// A project whose changes are recorded, and its cluster, whose fixes a person approves.
struct Shop {
    world: World,
    cluster: Cluster,
    /// What approved plans run with: the world's, reading the recorded changes.
    services: RemediationServices,
    clickhouse: ClickHouseClient,
    // Dropped with the test, and its tables with it.
    _database: TestClickHouseDatabase,
}

impl Shop {
    /// The shop, or none where the test has no PostgreSQL or no ClickHouse.
    async fn new() -> TestResult<Option<Self>> {
        let Some(world) = World::new().await? else {
            return Ok(None);
        };
        let Some((database, clickhouse)) = fresh_clickhouse_tables(&["ChangeEventV1"]).await?
        else {
            return Ok(None);
        };
        let server = database.server();
        let changes = HttpClickHouseQueryClient::new(
            server.base_url.clone(),
            server.username.clone(),
            server.password.clone(),
            database.database(),
        )?;
        Ok(Some(Self {
            cluster: Cluster::new(&world, "RequireApproval", Answers::new()).await?,
            services: world
                .services
                .clone()
                .with_clickhouse(Some(Arc::new(changes))),
            world,
            clickhouse,
            _database: database,
        }))
    }

    /// Records a rollout of `deployment`, called `title`, `minutes` ago: the change's id.
    async fn roll_out(&self, deployment: &str, title: &str, minutes: i64) -> TestResult<Uuid> {
        let at = |time: DateTime<Utc>| time.format("%Y-%m-%d %H:%M:%S").to_string();
        let now = Utc::now();
        let id = Uuid::new_v4();
        let row = json!({
            "_id": id,
            "projectId": self.world.project_id,
            "time": at(now - Duration::minutes(minutes)),
            "eventType": "deployment",
            "title": title,
            "attributes": {
                "oneuptime.kubernetes.cluster.id": self.cluster.id,
                "k8s.namespace.name": "shop",
                "k8s.deployment.name": deployment,
            },
            "retentionDate": at(now + Duration::days(30)),
            "createdAt": at(now),
        });
        self.clickhouse
            .insert_json_each_row_bytes("ChangeEventV1Local", row.to_string().as_bytes())
            .await?;
        Ok(id)
    }

    /// The fix a person approved a moment ago: the rollback of `change`.
    async fn approved_rollback(&self, change: Uuid) -> TestResult<Uuid> {
        let mut rollback = self.cluster.command(1, UNDO, None);
        rollback["rolledBackChangeId"] = json!(change.to_string());
        approved(&self.world, &[rollback]).await
    }

    /// The approved rollback `fix` did not run, and it and its incident's channel say `why`.
    async fn assert_refused(&self, fix: Uuid, why: &str) -> TestResult {
        assert_eq!(self.cluster.ran(), Vec::<String>::new());
        let run = self.world.fix(fix).await?["commandPlan"]["commands"][0]["execution"].take();
        assert_eq!(run["status"], json!("Failed"), "{run}");
        let kept = run["errorMessage"].as_str().unwrap_or_default();
        assert!(
            kept.starts_with(&format!("Refused at execution time: {why}")),
            "{run}"
        );
        let told = self.world.channels.posted();
        let said = told.last().map(|message| message.markdown.clone());
        assert!(
            said.as_ref().is_some_and(|said| said
                .contains("did not complete** — command 1 failed: Refused at execution time:")),
            "{said:?}"
        );
        Ok(())
    }
}

fn status(fix: &Value) -> &Value {
    &fix["commandPlan"]["commands"][0]["execution"]["status"]
}

#[tokio::test]
async fn it_runs_while_its_rollout_is_the_last_of_the_deployment() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let change = shop.roll_out("checkout", "Checkout 2.0.0", 30).await?;
    let fix = shop.approved_rollback(change).await?;
    // Another Deployment's rollout changes nothing for it.
    shop.roll_out("cart", "Cart 5.1.0", 5).await?;

    run_approved_plan(&shop.services, fix).await;
    assert_eq!(shop.cluster.ran(), [UNDO]);
    let ran = shop.world.fix(fix).await?;
    assert_eq!(status(&ran), &json!("Succeeded"), "{ran}");
    Ok(())
}

#[tokio::test]
async fn it_does_not_run_after_a_newer_rollout() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let change = shop.roll_out("checkout", "Checkout 2.0.0", 30).await?;
    let fix = shop.approved_rollback(change).await?;
    // The repaired version, rolled out while the rollback waited for its approval.
    shop.roll_out("checkout", "Checkout 2.0.1", 5).await?;

    run_approved_plan(&shop.services, fix).await;
    shop.assert_refused(
        fix,
        "Deployment shop/checkout changed again after this change: \"Checkout 2.0.1\" at ",
    )
    .await
}

#[tokio::test]
async fn it_does_not_run_when_the_changes_cannot_be_read() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let change = shop.roll_out("checkout", "Checkout 2.0.0", 30).await?;
    let fix = shop.approved_rollback(change).await?;

    // Nothing answers there.
    let gone = HttpClickHouseQueryClient::new("http://127.0.0.1:9", "default", "", "default")?;
    let services = shop.services.clone().with_clickhouse(Some(Arc::new(gone)));
    run_approved_plan(&services, fix).await;
    shop.assert_refused(fix, "the recorded change could not be read.")
        .await
}
