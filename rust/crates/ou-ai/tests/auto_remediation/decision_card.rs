//! What the decision of an incident or alert keeps for its card, which makes a sentence of every
//! entry and leaves out one it does not know: under the names of
//! `packages/Common/Types/AutoRemediation/AutoRemediationDecision.ts`.

use ou_ai::{evaluate_rules_for_alert, evaluate_rules_for_incident};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use crate::command_rounds::{
    link_cluster_to_incident, seed_cluster, seed_docker_host, seed_second_incident,
};
use crate::plan::reasons;
use crate::support::{TestResult, World};

/// A Kubernetes cluster or a Docker host that an incident is linked to.
#[derive(Clone, Copy)]
struct Linked {
    is_cluster: bool,
    id: Uuid,
    name: &'static str,
}

impl Linked {
    /// Links a cluster, or a host, in `mode` to `incident_id`; its agent is online and may change it.
    async fn new(
        world: &World,
        is_cluster: bool,
        incident_id: Uuid,
        name: &'static str,
        mode: &str,
    ) -> TestResult<Self> {
        let report = json!({
            "inCluster": true, "clusterIdentifier": name, "reachable": true, "allowWrites": true,
        });
        let (id, _) = if is_cluster {
            seed_cluster(world, name, mode, report).await?
        } else {
            seed_docker_host(world, name, mode, report).await?
        };
        let linked = Self {
            is_cluster,
            id,
            name,
        };
        linked.link(world, incident_id).await?;
        Ok(linked)
    }

    async fn link(self, world: &World, incident_id: Uuid) -> TestResult {
        if self.is_cluster {
            return link_cluster_to_incident(&world.pool, incident_id, self.id).await;
        }
        sqlx::query(
            r#"INSERT INTO "IncidentDockerHost" ("incidentId", "dockerHostId") VALUES ($1, $2)"#,
        )
        .bind(incident_id)
        .bind(self.id)
        .execute(&world.pool)
        .await?;
        Ok(())
    }

    /// Runs `sql` for its agent, which it calls `agent`.
    async fn change_agent(self, world: &World, sql: &str) -> TestResult {
        let (table, its) = if self.is_cluster {
            (r#""KubernetesAiAgent""#, r#""kubernetesClusterId""#)
        } else {
            (r#""ResourceAiAgent""#, r#""resourceId""#)
        };
        let sql = format!(r#"{} WHERE {its} = $1"#, sql.replace("agent", table));
        sqlx::query(AssertSqlSafe(sql))
            .bind(self.id)
            .execute(&world.pool)
            .await?;
        Ok(())
    }

    /// Its entry of a decision: `reason` without the word every reason of its lane begins with.
    fn entry(self, reason: &str, mode: &str) -> Value {
        let id = self.id.to_string();
        if self.is_cluster {
            json!({
                "lane": "KubernetesCluster", "reason": format!("Cluster{reason}"),
                "kubernetesClusterId": id, "kubernetesClusterName": self.name,
                "remediationMode": mode,
            })
        } else {
            json!({
                "lane": "Resource", "reason": format!("Resource{reason}"),
                "resourceType": "DockerHost", "resourceId": id, "resourceName": self.name,
                "remediationMode": mode,
            })
        }
    }

    /// The entry of it among `entries`.
    fn found_in(self, entries: &[Value]) -> TestResult<Value> {
        let its_id = if self.is_cluster {
            "kubernetesClusterId"
        } else {
            "resourceId"
        };
        let mut its = entries
            .iter()
            .filter(|entry| entry[its_id] == json!(self.id.to_string()));
        match (its.next(), its.next()) {
            (Some(entry), None) => Ok(entry.clone()),
            _ => Err(format!("not one entry of {}: {entries:?}", self.name).into()),
        }
    }
}

/// What is decided of an incident, as its card reads it.
async fn decided(world: &World, incident_id: Uuid) -> TestResult<Vec<Value>> {
    evaluate_rules_for_incident(&world.pool, world.project_id, incident_id).await?;
    let entries: Value = sqlx::query_scalar(
        r#"SELECT entries FROM "AutoRemediationDecision" WHERE "incidentId" = $1
            ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(incident_id)
    .fetch_one(&world.pool)
    .await?;
    Ok(entries.as_array().cloned().ok_or("no entries")?)
}

/// What an entry with `gaps` says of the first of them, as its card words it.
fn first_gap(entry: &Value) -> (&str, String, &str) {
    let gap = &entry["gaps"][0];
    let said = |field: &str| gap[field].as_str().unwrap_or_default();
    let what = format!("{}. {}", said("title"), said("description"));
    (said("code"), what.trim_end().to_string(), said("nextStep"))
}

#[tokio::test]
async fn a_cluster_and_a_host_that_get_no_fix_say_what_is_missing() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let on_page = "on the cluster's AI agent page (AI → Agent)";
    let missing = [
        (true, [
            ("ai_agent_not_connected", "The Kubernetes AI agent is not connected. OneUptime AI runs kubectl on this cluster through the Kubernetes AI agent, and no agent has connected for this cluster yet.", "Install the Kubernetes AI agent from the cluster's AI agent page (AI → Agent) (--set aiAgent.enabled=true).".to_string()),
            ("ai_agent_offline", "The Kubernetes AI agent is offline. The Kubernetes AI agent last reported in at Dec 25, 2026, 10:00 UTC.", format!("Check the agent's pod: it must be able to reach your OneUptime URL. The command that shows its logs is {on_page}.")),
            ("remediation_write_access_missing", "The Kubernetes AI agent is read-only. The Kubernetes AI agent was installed without write access, so it cannot apply fixes.", format!("Upgrade the Kubernetes agent chart with --set aiAgent.fixes=ask-for-approval (or automatic, or bypass-approval); the complete command is {on_page}.")),
        ]),
        (false, [
            ("ai_agent_not_connected", "No Docker AI agent is connected.", String::new()),
            ("ai_agent_offline", "The Docker AI agent is offline.", "It last reported in at Dec 25, 2026, 10:00 UTC and then signed off (it was stopped, restarted or reset). Check that its container is running and can reach your OneUptime URL (its logs say why it cannot).".to_string()),
            ("remediation_write_access_missing", "The Docker AI agent is read-only.", "Set ONEUPTIME_AI_ALLOW_WRITES=true on the Docker AI agent and restart it (ONEUPTIME_AI_WRITE_TARGETS limits what it may change).".to_string()),
        ]),
    ];
    for (is_cluster, missing) in missing {
        let incident = seed_second_incident(&world, "Checkout is slow").await?;
        let off = Linked::new(&world, is_cluster, incident, "off", "Disabled").await?;
        let alone = Linked::new(&world, is_cluster, incident, "alone", "Automatic").await?;
        let silent = Linked::new(&world, is_cluster, incident, "silent", "RequireApproval").await?;
        let reader = Linked::new(&world, is_cluster, incident, "reader", "BypassApproval").await?;
        alone.change_agent(&world, "DELETE FROM agent").await?;
        silent
            .change_agent(&world, r#"UPDATE agent SET "connectionStatus" = 'disconnected', "lastAliveAt" = '2026-12-25T10:00:00Z'"#)
            .await?;
        reader
            .change_agent(
                &world,
                r#"UPDATE agent SET posture = posture || '{"allowWrites": false}'"#,
            )
            .await?;

        let entries = decided(&world, incident).await?;
        assert_eq!(off.found_in(&entries)?, off.entry("FixesOff", "Disabled"));
        for ((linked, mode), (code, what, next_step)) in [
            (alone, "Automatic"),
            (silent, "RequireApproval"),
            (reader, "BypassApproval"),
        ]
        .into_iter()
        .zip(missing)
        {
            let mut entry = linked.found_in(&entries)?;
            let (its_code, its_what, its_next_step) = first_gap(&entry);
            assert_eq!((its_code, its_what.as_str()), (code, what));
            assert!(!its_next_step.is_empty(), "{entry}");
            if !next_step.is_empty() {
                assert_eq!(its_next_step, next_step);
            }
            // Beside what is missing, its names and the mode that would have fixed it.
            if let Some(entry) = entry.as_object_mut() {
                entry.remove("gaps");
            }
            assert_eq!(entry, linked.entry("NotReady", mode));
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_round_on_a_cluster_or_a_host_says_how_it_runs_and_which_rule_makes_it_ask() -> TestResult
{
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    for is_cluster in [true, false] {
        let incident = seed_second_incident(&world, "Checkout is slow").await?;
        let free = Linked::new(&world, is_cluster, incident, "free", "BypassApproval").await?;
        let entries = decided(&world, incident).await?;
        assert_eq!(
            free.found_in(&entries)?,
            free.entry("RoundStarted", "BypassApproval")
        );

        // That round is at work there: the next one asks, and no rule made it.
        let next = seed_second_incident(&world, "Checkout is slow again").await?;
        free.link(&world, next).await?;
        let entries = decided(&world, next).await?;
        assert_eq!(
            free.found_in(&entries)?,
            free.entry("RoundStarted", "RequireApproval")
        );

        let rule = world.picking_rule("Ask me", "Suggest", &[]).await?;
        let asked = seed_second_incident(&world, "Carts are slow").await?;
        let ruled = Linked::new(&world, is_cluster, asked, "ruled", "Automatic").await?;
        let entries = decided(&world, asked).await?;
        let mut asks = ruled.entry("RoundStarted", "RequireApproval");
        asks["ruleName"] = json!("Ask me");
        assert_eq!(ruled.found_in(&entries)?, asks);
        sqlx::query(r#"UPDATE "AutoRemediationRule" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
            .bind(rule)
            .execute(&world.pool)
            .await?;

        // The day's tokens are used up.
        let limit = r#"UPDATE "Project" SET "aiDailyTokenLimit" = $1"#;
        sqlx::query(limit).bind(0).execute(&world.pool).await?;
        let late = seed_second_incident(&world, "Search is slow").await?;
        let spent = Linked::new(&world, is_cluster, late, "spent", "Automatic").await?;
        let entries = decided(&world, late).await?;
        assert_eq!(
            spent.found_in(&entries)?,
            spent.entry("RoundNotStarted", "Automatic")
        );
        sqlx::query(limit)
            .bind(None::<i32>)
            .execute(&world.pool)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn an_incident_and_an_alert_linked_to_nothing_name_their_monitors() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let status: Uuid = sqlx::query_scalar(
        r##"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
            VALUES (1, $1, 'Up', 'up', '#22c55e', TRUE, 1) RETURNING "_id""##,
    )
    .bind(world.project_id)
    .fetch_one(&world.pool)
    .await?;
    let mut monitors = Vec::new();
    for name in [
        "Api", "Basket", "Checkout", "Delivery", "Emails", "Frontend",
    ] {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               VALUES (1, $1, $2, lower($2), 'Manual', $3) RETURNING "_id""#,
        )
        .bind(world.project_id)
        .bind(name)
        .bind(status)
        .fetch_one(&world.pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(world.incident_id)
            .bind(id)
            .execute(&world.pool)
            .await?;
        monitors.push(json!({ "id": id.to_string(), "name": name }));
    }
    sqlx::query(r#"UPDATE "Alert" SET "monitorId" = $2::uuid WHERE "_id" = $1"#)
        .bind(world.alert_id)
        .bind(monitors[2]["id"].as_str())
        .execute(&world.pool)
        .await?;
    let of = |monitors: &[Value]| {
        [
            ("KubernetesCluster", "ClusterNoneLinked"),
            ("Resource", "ResourceNoneLinked"),
        ]
        .map(|(lane, reason)| json!({ "lane": lane, "reason": reason, "monitors": monitors }))
    };

    // Of many, the first five.
    let entries = decided(&world, world.incident_id).await?;
    assert_eq!(entries[..], of(&monitors[..5])[..]);
    let entries = evaluate_rules_for_alert(&world.pool, world.project_id, world.alert_id)
        .await?
        .entries;
    assert_eq!(entries[..], of(&monitors[2..3])[..]);
    Ok(())
}

#[tokio::test]
async fn what_cannot_be_read_leaves_the_other_fixes_their_turn() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let restart = world
        .described_runbook("Restart checkout", "Rolls the checkout pods.", true)
        .await?;
    world
        .picking_rule("Fix checkout", "FullAuto", &[restart])
        .await?;
    // The agents of the kind before, too, can no longer be read.
    for (agents, expected) in [
        (
            "KubernetesAiAgent",
            ["ClusterLookupFailed", "ResourceRoundStarted"],
        ),
        (
            "ResourceAiAgent",
            ["ClusterLookupFailed", "ResourceLookupFailed"],
        ),
    ] {
        let incident = seed_second_incident(&world, "Checkout is slow").await?;
        let name = if agents == "ResourceAiAgent" {
            "second"
        } else {
            "first"
        };
        let cluster_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "KubernetesCluster" (version, "projectId", name, slug, "clusterIdentifier", "aiRemediationMode")
               VALUES (1, $1, $2, $2, $2, 'Automatic') RETURNING "_id""#,
        )
        .bind(world.project_id)
        .bind(name)
        .fetch_one(&world.pool)
        .await?;
        link_cluster_to_incident(&world.pool, incident, cluster_id).await?;
        Linked::new(&world, false, incident, name, "Automatic").await?;
        sqlx::query(AssertSqlSafe(format!(
            r#"ALTER TABLE "{agents}" RENAME TO "{agents} gone""#
        )))
        .execute(&world.pool)
        .await?;

        let entries = decided(&world, incident).await?;
        assert_eq!(
            reasons(&entries),
            [
                expected[0],
                expected[1],
                "RuleMatchedAiFix",
                "RuleAiPickingRunbook"
            ]
        );
        // Which one it was about is not known.
        assert_eq!(
            entries[0],
            json!({ "lane": "KubernetesCluster", "reason": "ClusterLookupFailed" })
        );
    }
    Ok(())
}
