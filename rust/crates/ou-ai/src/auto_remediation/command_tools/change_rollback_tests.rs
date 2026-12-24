//! What `roll_back_change` undoes, over changes recorded in a ClickHouse database of each test's
//! own.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::ClickHouseClient;
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Value};
use uuid::Uuid;

use super::test_round::{Round, TestResult};
use super::tests::obj;
use super::{CommandToolkitConfig, RemediationCommandToolkit, ToolkitMode};
use crate::auto_remediation::command_plan::{PlanCommand, PolicyVerdict};
use crate::investigation_engine::RunToolOutcome;
use crate::toolbox::{ClickHouseQueryClient, HttpClickHouseQueryClient};

const UNDO_API: &str = "kubectl rollout undo deployment/api -n web";
const RESTART_CACHE: &str = "kubectl rollout restart deployment/cache -n web";

/// A fix on the cluster "prod" of a project whose changes are recorded.
struct Shop {
    round: Round,
    cluster: Uuid,
    clickhouse: ClickHouseClient,
    reads: Arc<dyn ClickHouseQueryClient>,
    // Dropped with the test, and its tables with it.
    _database: TestClickHouseDatabase,
}

impl Shop {
    async fn new() -> TestResult<Option<Self>> {
        let Some(round) = Round::new(None).await? else {
            return Ok(None);
        };
        let Some((database, clickhouse)) =
            ou_db_ch::testing::fresh_clickhouse_tables(&["ChangeEventV1"]).await?
        else {
            return Ok(None);
        };
        let server = database.server();
        let reads = HttpClickHouseQueryClient::new(
            server.base_url.clone(),
            server.username.clone(),
            server.password.clone(),
            database.database(),
        )?;
        Ok(Some(Self {
            cluster: round.cluster.as_ref().ok_or("a cluster")?.cluster_id,
            round,
            clickhouse,
            reads: Arc::new(reads),
            _database: database,
        }))
    }

    /// Records a rollout of each of `deployments` of the namespace "web" on `cluster`, which is
    /// also named "prod", `minutes` ago; answers the id of the first.
    async fn roll_out(
        &self,
        cluster: Uuid,
        deployments: &[String],
        minutes: i64,
    ) -> TestResult<Uuid> {
        let at = |time: DateTime<Utc>| time.format("%Y-%m-%d %H:%M:%S").to_string();
        let now = Utc::now();
        let ids: Vec<Uuid> = deployments.iter().map(|_| Uuid::new_v4()).collect();
        let rows: Vec<String> = deployments
            .iter()
            .zip(&ids)
            .map(|(deployment, id)| {
                json!({
                    "_id": id,
                    "projectId": self.round.fix.project_id,
                    "time": at(now - Duration::minutes(minutes)),
                    "eventType": "deployment",
                    "title": format!("Rollout of {deployment}"),
                    "attributes": {
                        "oneuptime.kubernetes.cluster.id": cluster,
                        "k8s.cluster.name": "prod",
                        "k8s.namespace.name": "web",
                        "k8s.deployment.name": deployment,
                    },
                    "retentionDate": at(now + Duration::days(30)),
                    "createdAt": at(now),
                })
                .to_string()
            })
            .collect();
        self.clickhouse
            .insert_json_each_row_bytes("ChangeEventV1Local", rows.join("\n").as_bytes())
            .await?;
        ids.first().copied().ok_or_else(|| "a Deployment".into())
    }

    /// Records a rollout of the Deployment "api" on this fix's cluster.
    async fn roll_out_api(&self, minutes: i64) -> TestResult<Uuid> {
        self.roll_out(self.cluster, &["api".to_string()], minutes)
            .await
    }

    /// The tools of the fix in `mode`, which read the changes from `reads`.
    fn toolkit(
        &self,
        mode: ToolkitMode,
        reads: &Arc<dyn ClickHouseQueryClient>,
    ) -> RemediationCommandToolkit {
        RemediationCommandToolkit::new(CommandToolkitConfig {
            clickhouse: Some(Arc::clone(reads)),
            ..CommandToolkitConfig::clone(&self.round.toolkit_in(mode).config)
        })
    }

    /// Undoing `change` is refused with the words `why` in each kind of fix, and nothing is
    /// proposed or run.
    async fn assert_refused(
        &self,
        change: Uuid,
        reads: &Arc<dyn ClickHouseQueryClient>,
        why: &str,
    ) -> TestResult {
        for mode in [ToolkitMode::Suggest, ToolkitMode::FullAuto] {
            let toolkit = self.toolkit(mode, reads);
            let refused = undo(&toolkit, change).await;
            assert!(!refused.success, "{refused:?}");
            assert!(refused.text.contains(why), "{refused:?}");
            assert!(toolkit.proposed_commands().await.is_empty());
            assert!(toolkit.commands_needing_approval().await.is_empty());
        }
        assert_eq!(self.round.made().await?, Vec::<String>::new());
        Ok(())
    }
}

/// What `toolkit` answers when OneUptime AI undoes `change`.
async fn undo(toolkit: &RemediationCommandToolkit, change: Uuid) -> RunToolOutcome {
    let asked = json!({ "changeId": change, "reason": "It fails since then." });
    toolkit.roll_back_change(&obj(asked)).await
}

/// What `toolkit` answers when OneUptime AI proposes `commands` on `shop`'s cluster.
async fn propose(
    shop: &Shop,
    toolkit: &RemediationCommandToolkit,
    commands: &[&str],
) -> RunToolOutcome {
    let commands: Vec<Value> = commands
        .iter()
        .map(|command| Value::Object(shop.round.asked(command, None)))
        .collect();
    toolkit
        .propose_commands(&obj(json!({ "commands": commands })))
        .await
}

fn steps(plan: &[PlanCommand]) -> Vec<(i64, &str)> {
    plan.iter()
        .map(|step| (step.sequence, step.command.as_str()))
        .collect()
}

#[tokio::test]
async fn every_fix_that_may_change_a_cluster_is_offered_it() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let is_offered = |config: CommandToolkitConfig| {
        let tools = RemediationCommandToolkit::new(config).run_tools();
        let mut names = tools.iter().map(|tool| tool.definition().name);
        names.any(|name| name == "roll_back_change")
    };
    let toolkit = shop.toolkit(ToolkitMode::Suggest, &shop.reads);
    let on_cluster = CommandToolkitConfig::clone(&toolkit.config);
    // A rule's fix may run commands on Runners beside those on the cluster.
    let of_rule = CommandToolkitConfig {
        allow_bash: true,
        ..on_cluster.clone()
    };
    let on_runners = CommandToolkitConfig {
        clusters: Vec::new(),
        ..of_rule.clone()
    };
    let without_changes = CommandToolkitConfig {
        clickhouse: None,
        ..on_cluster.clone()
    };
    assert!(is_offered(on_cluster));
    assert!(is_offered(of_rule));
    assert!(!is_offered(on_runners));
    assert!(!is_offered(without_changes));
    Ok(())
}

#[tokio::test]
async fn a_rollout_of_another_cluster_is_not_undone_on_this_one() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    // The other cluster has the same name, and a Deployment of the same name.
    let elsewhere = shop
        .roll_out(Uuid::new_v4(), &["api".to_string()], 5)
        .await?;
    shop.assert_refused(
        elsewhere,
        &shop.reads,
        "the change was rolled out on a cluster this round may not change",
    )
    .await
}

#[tokio::test]
async fn a_rollback_is_the_first_step_of_the_plan_and_in_it_once() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let rollout = shop.roll_out_api(5).await?;

    let before = shop.toolkit(ToolkitMode::Suggest, &shop.reads);
    assert!(propose(&shop, &before, &[RESTART_CACHE]).await.success);
    assert!(undo(&before, rollout).await.success);

    let after = shop.toolkit(ToolkitMode::Suggest, &shop.reads);
    assert!(undo(&after, rollout).await.success);
    assert!(propose(&shop, &after, &[RESTART_CACHE]).await.success);

    // Asked for twice, and proposed once more beside the rest.
    let repeated = shop.toolkit(ToolkitMode::Suggest, &shop.reads);
    assert!(undo(&repeated, rollout).await.success);
    assert!(undo(&repeated, rollout).await.success);
    assert!(
        propose(&shop, &repeated, &[RESTART_CACHE, UNDO_API])
            .await
            .success
    );

    for toolkit in [before, after, repeated] {
        let plan = toolkit.proposed_commands().await;
        assert_eq!(steps(&plan), [(1, UNDO_API), (2, RESTART_CACHE)]);
        // Whoever approves it reads which change is undone, and why.
        let first = plan.first().ok_or("a first step")?;
        assert_eq!(first.policy_verdict, PolicyVerdict::RequiresApproval);
        assert_eq!(first.rolled_back_change_id, Some(rollout.to_string()));
        for told in ["Rollout of api", "It fails since then."] {
            assert!(first.rationale.contains(told), "{}", first.rationale);
        }
    }
    assert_eq!(shop.round.made().await?, Vec::<String>::new());
    Ok(())
}

/// Approving the plan runs each of its commands.
#[tokio::test]
async fn a_command_proposed_twice_is_in_the_plan_once() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let toolkit = shop.toolkit(ToolkitMode::Suggest, &shop.reads);
    let restart_api = "kubectl rollout restart deployment/api -n web";
    let asked = [RESTART_CACHE, restart_api, RESTART_CACHE];
    let recorded = propose(&shop, &toolkit, &asked).await;
    assert!(recorded.success && recorded.row_count == 2, "{recorded:?}");
    let told = "A command that you gave more than once is in the plan once, where it came first.";
    assert!(recorded.text.contains(told), "{}", recorded.text);
    let plan = toolkit.proposed_commands().await;
    assert_eq!(steps(&plan), [(1, RESTART_CACHE), (2, restart_api)]);

    let recorded = propose(&shop, &toolkit, &[RESTART_CACHE, restart_api]).await;
    assert!(!recorded.text.contains(told), "{}", recorded.text);
    Ok(())
}

#[tokio::test]
async fn a_rollback_counts_as_one_of_the_commands_a_plan_may_contain() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let rollout = shop.roll_out_api(5).await?;
    let others = ["a", "b", "c", "d", "e"]
        .map(|name| format!("kubectl rollout restart deployment/{name} -n web"));
    let others: Vec<&str> = others.iter().map(String::as_str).collect();

    let toolkit = shop.toolkit(ToolkitMode::Suggest, &shop.reads);
    assert!(undo(&toolkit, rollout).await.success);
    let too_many = propose(&shop, &toolkit, &others).await;
    assert!(!too_many.success);
    assert!(
        too_many.text.contains("trim the rest to 4"),
        "{}",
        too_many.text
    );
    assert_eq!(steps(&toolkit.proposed_commands().await), [(1, UNDO_API)]);
    assert!(propose(&shop, &toolkit, &others[..4]).await.success);
    assert_eq!(toolkit.proposed_commands().await.len(), 5);

    let full = shop.toolkit(ToolkitMode::Suggest, &shop.reads);
    assert!(propose(&shop, &full, &others).await.success);
    let refused = undo(&full, rollout).await;
    assert!(
        !refused.success && refused.text.contains("at most 5 commands"),
        "{refused:?}"
    );
    assert_eq!(full.proposed_commands().await.len(), 5);
    Ok(())
}

/// The changes, whose rows can be read one by one and not as a list.
#[derive(Debug)]
struct NoLists(Arc<dyn ClickHouseQueryClient>);

#[async_trait]
impl ClickHouseQueryClient for NoLists {
    async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String> {
        if sql.contains("ORDER BY time ASC") {
            return Err("Too many simultaneous queries".to_string());
        }
        self.0.query_json_rows(sql).await
    }
}

#[tokio::test]
async fn nothing_is_undone_when_the_changes_after_it_cannot_be_read() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let rollout = shop.roll_out_api(5).await?;
    let no_lists: Arc<dyn ClickHouseQueryClient> = Arc::new(NoLists(Arc::clone(&shop.reads)));
    shop.assert_refused(
        rollout,
        &no_lists,
        "whether the Deployment changed again after this change could not be read",
    )
    .await
}

#[tokio::test]
async fn a_later_rollout_of_the_deployment_is_seen_among_many_other_changes() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let rollout = shop.roll_out_api(60).await?;
    let others: Vec<String> = (0..600).map(|number| format!("worker-{number}")).collect();
    shop.roll_out(shop.cluster, &others, 30).await?;
    shop.roll_out_api(5).await?;
    shop.assert_refused(
        rollout,
        &shop.reads,
        "Deployment web/api changed again after this change",
    )
    .await
}
