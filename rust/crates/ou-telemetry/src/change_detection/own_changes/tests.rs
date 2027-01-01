//! What is recorded of a runbook's run and of a command OneUptime AI ran, on live stores.

use super::*;
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::testing::fresh_pool;
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const EVACUATED: &str = "358ee736-ba74-40ba-a354-7ead413c5df6";

/// Two servers of one installation, and a project with an incident's AI run.
struct Setup {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    servers: [OwnChanges; 2],
    project: Uuid,
    incident: Uuid,
    ai_run: Uuid,
    _stores: (TestPgDatabase, TestClickHouseDatabase),
}

async fn setup() -> TestResult<Option<Setup>> {
    let Some((pg, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    let Some((ch, clickhouse)) = fresh_clickhouse_tables(&[TABLE_CHANGE_EVENT_V1]).await? else {
        return Ok(None);
    };
    let claims: Arc<dyn AtomicCacheBackend> = Arc::new(LocalCacheBackend::new(100));
    let setup = Setup {
        servers: [(); 2]
            .map(|()| OwnChanges::new(pool.clone(), clickhouse.clone(), Arc::clone(&claims))),
        pool,
        clickhouse,
        project: Uuid::new_v4(),
        incident: Uuid::new_v4(),
        ai_run: Uuid::new_v4(),
        _stores: (pg, ch),
    };
    setup
        .seed(
            "Project",
            json!({ "_id": setup.project, "name": "Shop", "slug": setup.project }),
        )
        .await?;
    setup
        .seed(
            "AIRun",
            json!({
                "_id": setup.ai_run,
                "projectId": setup.project,
                "runType": "Remediation",
                "triggeredByIncidentId": setup.incident,
            }),
        )
        .await?;
    setup
        .incident(setup.incident, json!({ "isPrivate": false }))
        .await?;
    Ok(Some(setup))
}

impl Setup {
    /// Writes a row with the columns `row` names, whatever it refers to.
    async fn seed(&self, table: &str, mut row: Value) -> TestResult {
        row["version"] = json!(1);
        let columns: Vec<String> = row
            .as_object()
            .into_iter()
            .flat_map(|row| row.keys())
            .map(|column| format!(r#""{column}""#))
            .collect();
        let columns = columns.join(", ");
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ({columns})
               SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
        )))
        .bind(row)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The incident `id`, with what `row` says of it.
    async fn incident(&self, id: Uuid, row: Value) -> TestResult {
        let mut row = row;
        row["_id"] = json!(id);
        row["projectId"] = json!(self.project);
        row["title"] = json!("Leaked customer keys");
        row["slug"] = json!(id);
        row["currentIncidentStateId"] = json!(Uuid::from_u128(8));
        row["incidentSeverityId"] = json!(Uuid::from_u128(9));
        self.seed("Incident", row).await
    }

    /// A run of the runbook `name`, with what `row` says of it.
    async fn run(&self, name: &str, status: &str, row: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut row = row;
        row["_id"] = json!(id);
        row["projectId"] = json!(self.project);
        row["runbookId"] = json!(Uuid::from_u128(7));
        row["runbookNameSnapshot"] = json!(name);
        row["status"] = json!(status);
        row["requeueCount"] = json!(0);
        self.seed("RunbookExecution", row).await?;
        Ok(id)
    }

    /// A job that ran `command` for the AI run, with what `row` says of it.
    async fn job(&self, command: &str, status: &str, row: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut job = json!({
            "_id": id,
            "projectId": self.project,
            "stepId": "ai-command-1",
            "stepType": "Bash",
            "origin": "AiRemediation",
            "status": status,
            "script": command,
            "payload": { "command": command },
            "timeoutInMs": 1000,
            "runsOnGlobalRunner": false,
            "claimDeadlineAt": "2026-11-05T09:00:00Z",
            "claimedAt": "2026-11-05T10:00:00Z",
            "completedAt": "2026-11-05T10:01:00Z",
            "aiRunId": self.ai_run,
        });
        for (column, value) in row.as_object().into_iter().flatten() {
            job[column] = value.clone();
        }
        self.seed("RunnerJob", job).await?;
        Ok(id)
    }

    /// The lines of the feed of the OpenStack cloud `cloud`.
    async fn feed(&self, cloud: Uuid) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "OpenStackCloudFeed"
               WHERE "openStackCloudId" = $1 ORDER BY "postedAt""#,
        )
        .bind(cloud)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The changes of the project, the first first.
    async fn changes(&self) -> TestResult<Vec<Value>> {
        let project = self.project;
        Ok(self
            .clickhouse
            .query_json_rows(&format!(
                "SELECT eventType, title, description, attributes, \
                     ifNull(primaryEntityId, '') AS entity, \
                     formatDateTime(time, '%F %T', 'UTC') AS at, \
                     dateDiff('day', now(), retentionDate) >= 364 AS isKeptAYear \
                 FROM {TABLE_CHANGE_EVENT_V1} WHERE projectId = '{project}' ORDER BY time, title"
            ))
            .await?)
    }
}

/// The titles of `changes`.
fn titles(changes: &[Value]) -> Vec<&str> {
    changes
        .iter()
        .filter_map(|change| change["title"].as_str())
        .collect()
}

#[tokio::test]
async fn a_runbooks_run_is_a_change_of_the_project_once_it_ended() -> TestResult {
    let setup = ou_testkit::or_skip!(setup().await?);
    let began = "2026-11-05T10:00:00Z";
    let ran = setup
        .run(
            "Flush cache",
            "Completed",
            json!({
                "startedAt": began,
                "completedAt": "2026-11-05T10:05:00Z",
                "incidentId": setup.incident,
            }),
        )
        .await?;
    // Given up on by the job that looks for lost runs: whether a step ran is not known.
    let lost = setup
        .run(
            "Nightly restart",
            "Failed",
            json!({
                "completedAt": "2026-11-05T11:00:00Z",
                "failureReason": "It was never started.",
            }),
        )
        .await?;
    let stopped = setup
        .run(
            "Drain node",
            "Cancelled",
            json!({ "startedAt": "2026-11-05T12:00:00Z" }),
        )
        .await?;
    let running = setup
        .run("Long one", "Running", json!({ "startedAt": began }))
        .await?;
    let never_began = setup.run("Not needed", "Cancelled", json!({})).await?;
    for server in &setup.servers {
        for run in [ran, lost, stopped, running, never_began, Uuid::new_v4()] {
            server.record_runbook_run(run).await?;
        }
    }

    let changes = setup.changes().await?;
    assert_eq!(
        titles(&changes),
        [
            r#"Runbook "Flush cache" ran"#,
            r#"Runbook "Nightly restart" failed"#,
            r#"Runbook "Drain node" was cancelled"#,
        ]
    );
    assert_eq!(
        changes[0],
        json!({
            "eventType": "runbook",
            "title": r#"Runbook "Flush cache" ran"#,
            "description": r#"OneUptime ran the runbook "Flush cache" for an incident, and it completed."#,
            "attributes": {
                "oneuptime.change.source": "runbook",
                "oneuptime.change.status": "succeeded",
                "oneuptime.runbook_execution.id": ran,
                "oneuptime.runbook.id": Uuid::from_u128(7),
                "oneuptime.incident.id": setup.incident,
            },
            "entity": "",
            "at": "2026-11-05 10:00:00",
            "isKeptAYear": 1,
        })
    );
    assert_eq!(changes[1]["at"], "2026-11-05 11:00:00");
    Ok(())
}

#[tokio::test]
async fn a_command_oneuptime_ai_ran_is_a_change_and_a_read_is_none() -> TestResult {
    let setup = ou_testkit::or_skip!(setup().await?);
    let cluster = Uuid::new_v4();
    let restart = "kubectl rollout restart deployment/api -n web";
    let kubectl = |tier: &str, args: &[&str]| {
        json!({
            "stepType": "Kubectl",
            "kubernetesClusterId": cluster,
            "startedAt": "2026-11-05T10:00:30Z",
            "payload": { "command": restart, "tier": tier, "args": args },
        })
    };
    let args = ["rollout", "restart", "deployment/api", "-n", "web"];
    let ran = setup
        .job(restart, "Succeeded", kubectl("SafeWrite", &args))
        .await?;
    let failed = setup
        .job(
            "systemctl restart nginx",
            "Failed",
            json!({ "claimedAt": "2026-11-05T10:02:00Z", "exitCode": 1 }),
        )
        .await?;
    let none = [
        setup
            .job(restart, "Succeeded", kubectl("Read", &args))
            .await?,
        setup.job("uptime", "Running", json!({})).await?,
        setup.job("uptime", "TimedOut", json!({})).await?,
        setup
            .job(
                "uptime",
                "Succeeded",
                json!({ "origin": "AiInvestigation" }),
            )
            .await?,
        setup
            .job("uptime", "Succeeded", json!({ "origin": "Runbook" }))
            .await?,
        // What a change of a cloud would touch, read before it is proposed.
        setup
            .job(
                "openstack dry-run server reboot",
                "Succeeded",
                json!({
                    "resourceType": "OpenStackCloud",
                    "resourceId": cluster,
                    "payload": {
                        "command": format!("openstack dry-run server reboot {EVACUATED}"),
                        "tier": "Read",
                    },
                }),
            )
            .await?,
    ];
    for job in [ran, failed].into_iter().chain(none) {
        setup.servers[0].record_ai_command(job).await?;
    }

    let changes = setup.changes().await?;
    assert_eq!(
        titles(&changes),
        [
            "OneUptime AI ran kubectl rollout restart deployment/api -n web",
            "OneUptime AI's command failed: systemctl restart nginx",
        ]
    );
    assert_eq!(
        changes[0],
        json!({
            "eventType": "remediation",
            "title": "OneUptime AI ran kubectl rollout restart deployment/api -n web",
            "description": "OneUptime AI ran this command for an incident, and it succeeded.",
            "attributes": {
                "oneuptime.change.source": "oneuptime-ai",
                "oneuptime.change.status": "succeeded",
                "oneuptime.command": restart,
                "oneuptime.kubernetes.cluster.id": cluster,
                "k8s.namespace.name": "web",
                "k8s.deployment.name": "api",
                "oneuptime.ai_run.id": setup.ai_run,
                "oneuptime.incident.id": setup.incident,
            },
            "entity": "",
            "at": "2026-11-05 10:00:30",
            "isKeptAYear": 1,
        })
    );
    assert_eq!(changes[1]["at"], "2026-11-05 10:02:00");
    Ok(())
}

#[tokio::test]
async fn a_fix_on_an_openstack_cloud_is_a_change_of_its_part_and_a_line_on_its_feed() -> TestResult
{
    let setup = ou_testkit::or_skip!(setup().await?);
    let [cloud, person, suggestion] = [(); 3].map(|()| Uuid::new_v4());
    setup
        .seed(
            "User",
            json!({
                "_id": person,
                "name": "Jane Doe",
                "email": "jane@example.com",
                "slug": person,
            }),
        )
        .await?;
    setup
        .seed(
            "OpenStackCloud",
            json!({ "_id": cloud, "projectId": setup.project, "name": "prod-eu", "slug": cloud }),
        )
        .await?;
    setup
        .seed(
            "AutoRemediationSuggestion",
            json!({
                "_id": suggestion,
                "projectId": setup.project,
                "status": "Completed",
                "executionMode": "RequireApproval",
                "approvedByUserId": person,
                "approvedFrom": "Slack",
            }),
        )
        .await?;
    let command = format!("openstack server evacuate {EVACUATED}");
    let fix = |step: &str| {
        json!({
            "stepId": step,
            "stepType": "ResourceCommand",
            "resourceType": "OpenStackCloud",
            "resourceId": cloud,
            "autoRemediationSuggestionId": suggestion,
            "startedAt": "2026-11-05T10:00:00Z",
            "exitCode": 0,
            "output": format!(
                "oneuptime-openstack-reach route server evacuate\n\
                 oneuptime-openstack-reach kind changes\n\
                 oneuptime-openstack-reach instance {EVACUATED} - compute-01.example.internal ACTIVE - web-1"
            ),
            "payload": { "command": command, "tier": "RiskyWrite" },
        })
    };
    let job = setup
        .job(&command, "Succeeded", fix("ai-approved-1"))
        .await?;
    // A result that arrives again, at another server, is the same change.
    for server in &setup.servers {
        server.record_ai_command(job).await?;
    }
    let changes = setup.changes().await?;
    assert_eq!(
        titles(&changes),
        ["OneUptime AI ran server evacuate on web-1, approved by Jane Doe from Slack"]
    );
    let attributes = &changes[0]["attributes"];
    for (key, value) in [
        ("oneuptime.resource.id", json!(cloud)),
        ("openstack.cloud.name", json!("prod-eu")),
        ("openstack.event.part_id", json!(EVACUATED)),
        ("openstack.host", json!("compute-01")),
        ("oneuptime.change.approved_by_user_id", json!(person)),
        ("oneuptime.incident.id", json!(setup.incident)),
        ("oneuptime.ai.step", json!("fix")),
    ] {
        assert_eq!(attributes[key], value, "{key}");
    }
    let feed: Vec<(String, String, String)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "openStackCloudFeedEventType", "postedAt"::text
           FROM "OpenStackCloudFeed" WHERE "openStackCloudId" = $1"#,
    )
    .bind(cloud)
    .fetch_all(&setup.pool)
    .await?;
    assert_eq!(feed.len(), 1, "{feed:?}");
    assert_eq!(
        feed[0].0,
        format!("OneUptime AI ran server evacuate, approved by Jane Doe from Slack. `{command}`")
    );
    assert_eq!(feed[0].1, "AiFix");
    assert!(feed[0].2.starts_with("2026-11-05 10:00:00"), "{feed:?}");

    // Somebody without a name is not told by their address.
    sqlx::query(r#"UPDATE "User" SET "name" = NULL WHERE "_id" = $1"#)
        .bind(person)
        .execute(&setup.pool)
        .await?;
    let undo = setup
        .job(&command, "Succeeded", fix("ai-rollback-1"))
        .await?;
    setup.servers[0].record_ai_command(undo).await?;
    let changes = setup.changes().await?;
    assert_eq!(changes.len(), 2);
    let undone =
        "OneUptime AI rolled back with server evacuate on web-1, approved by jane from Slack";
    assert!(titles(&changes).contains(&undone), "{changes:?}");
    let feed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "OpenStackCloudFeed"
           WHERE "openStackCloudId" = $1 AND "feedInfoInMarkdown" LIKE '%approved by jane from Slack.%'"#,
    )
    .bind(cloud)
    .fetch_all(&setup.pool)
    .await?;
    assert_eq!(feed.len(), 1, "{feed:?}");
    Ok(())
}

/// Everybody who reads the project's telemetry reads its changes, and only some of them a private
/// incident or alert. What was done for one is told as a fix or a runbook that ran, with where,
/// when and how it ended, whichever of the run and the fix names the record, and once the record
/// is deleted or the run is gone.
#[tokio::test]
async fn what_was_done_for_a_private_record_is_a_change_without_what_was_run() -> TestResult {
    let setup = ou_testkit::or_skip!(setup().await?);
    let [incident, deleted, alert, person, cloud, cluster] = [(); 6].map(|()| Uuid::new_v4());
    setup
        .incident(incident, json!({ "isPrivate": true }))
        .await?;
    let deleted_at = "2026-11-05T09:30:00Z";
    setup
        .incident(
            deleted,
            json!({ "isPrivate": true, "deletedAt": deleted_at }),
        )
        .await?;
    let [for_incident, for_nothing, rolled_out, gone] = [(); 4].map(|()| Uuid::new_v4());
    for (table, row) in [
        (
            "Alert",
            json!({
                "_id": alert,
                "title": "Leaked customer keys",
                "isPrivate": true,
                "currentAlertStateId": Uuid::from_u128(8),
                "alertSeverityId": Uuid::from_u128(9),
            }),
        ),
        (
            "AIRun",
            json!({
                "_id": for_incident,
                "runType": "RemediationExecution",
                "triggeredByIncidentId": incident,
            }),
        ),
        (
            "AIRun",
            json!({ "_id": for_nothing, "runType": "RemediationExecution" }),
        ),
        (
            "AutoRemediationSuggestion",
            json!({
                "_id": rolled_out,
                "alertId": alert,
                "status": "Completed",
                "executionMode": "RequireApproval",
                "approvedByUserId": person,
                "approvedFrom": "Slack",
            }),
        ),
        (
            "OpenStackCloud",
            json!({ "_id": cloud, "name": "prod-eu", "slug": cloud }),
        ),
    ] {
        let mut row = row;
        row["projectId"] = json!(setup.project);
        setup.seed(table, row).await?;
    }
    setup
        .seed(
            "User",
            json!({
                "_id": person,
                "name": "Jane Doe",
                "email": "jane@example.com",
                "slug": person,
            }),
        )
        .await?;

    for (at, status, row) in [
        ("10:00", "Failed", json!({ "incidentId": incident })),
        ("10:01", "Completed", json!({ "incidentId": deleted })),
        ("10:02", "Cancelled", json!({ "alertId": alert })),
        // One of which nothing says that it was not private.
        ("10:03", "Completed", json!({ "alertId": gone })),
    ] {
        let mut row = row;
        row["startedAt"] = json!(format!("2026-11-05T{at}:00Z"));
        row["failureReason"] = json!("The key of Jane Doe could not be revoked.");
        let run = setup.run("Revoke a leaked key", status, row).await?;
        setup.servers[0].record_runbook_run(run).await?;
    }
    let restart = "kubectl rollout restart deployment/keys -n vault";
    let evacuate = format!("openstack server evacuate {EVACUATED}");
    let on_the_cloud = json!({
        "stepType": "ResourceCommand",
        "stepId": "ai-approved-1",
        "resourceType": "OpenStackCloud",
        "resourceId": cloud,
        "aiRunId": for_nothing,
        "autoRemediationSuggestionId": rolled_out,
        "errorMessage": "Nova answered 409 for the key.",
        "exitCode": 0,
        "output": format!(
            "oneuptime-openstack-reach route server evacuate\n\
             oneuptime-openstack-reach kind changes\n\
             oneuptime-openstack-reach instance {EVACUATED} - compute-01.example.internal ACTIVE - web-1"
        ),
        "payload": { "command": evacuate, "tier": "RiskyWrite" },
    });
    for (at, command, status, row) in [
        (
            "11:00",
            restart,
            "Succeeded",
            json!({
                "stepType": "Kubectl",
                "kubernetesClusterId": cluster,
                "aiRunId": for_incident,
                "payload": {
                    "command": restart,
                    "args": ["rollout", "restart", "deployment/keys", "-n", "vault"],
                },
            }),
        ),
        (
            "11:01",
            "systemctl restart vault",
            "Failed",
            json!({ "aiRunId": gone }),
        ),
        ("11:02", evacuate.as_str(), "Succeeded", on_the_cloud),
    ] {
        let mut row = row;
        row["startedAt"] = json!(format!("2026-11-05T{at}:00Z"));
        let job = setup.job(command, status, row).await?;
        setup.servers[0].record_ai_command(job).await?;
    }

    let changes = setup.changes().await?;
    assert_eq!(
        titles(&changes),
        [
            "A runbook failed",
            "A runbook ran",
            "A runbook was cancelled",
            "A runbook ran",
            "OneUptime AI ran a fix",
            "OneUptime AI's fix failed",
            "OneUptime AI ran a fix on web-1",
        ]
    );
    let only_those =
        "It was for a private incident or alert. Only those who may read it see what was run.";
    assert_eq!(
        changes[0],
        json!({
            "eventType": "runbook",
            "title": "A runbook failed",
            "description": format!("OneUptime ran a runbook, and it failed. {only_those}"),
            "attributes": {
                "oneuptime.change.source": "runbook",
                "oneuptime.change.status": "failed",
            },
            "entity": "",
            "at": "2026-11-05 10:00:00",
            "isKeptAYear": 1,
        })
    );
    assert_eq!(
        changes[4],
        json!({
            "eventType": "remediation",
            "title": "OneUptime AI ran a fix",
            "description": format!("OneUptime AI ran a fix, and it succeeded. {only_those}"),
            "attributes": {
                "oneuptime.change.source": "oneuptime-ai",
                "oneuptime.change.status": "succeeded",
                "oneuptime.kubernetes.cluster.id": cluster,
                "k8s.namespace.name": "vault",
                "k8s.deployment.name": "keys",
            },
            "entity": "",
            "at": "2026-11-05 11:00:00",
            "isKeptAYear": 1,
        })
    );
    let feed = setup.feed(cloud).await?;
    assert_eq!(feed, [format!("OneUptime AI ran a fix. {only_those}")]);
    let told = format!("{} {feed:?}", json!(changes));
    for kept in [
        "Revoke a leaked key",
        "could not be revoked",
        "Leaked customer keys",
        "rollout",
        "systemctl",
        "evacuate",
        "409",
        "Jane",
        "Slack",
    ] {
        assert!(!told.contains(kept), "{kept}: {told}");
    }
    for kept in [
        incident,
        deleted,
        alert,
        person,
        for_incident,
        for_nothing,
        rolled_out,
        gone,
    ] {
        assert!(!told.contains(&kept.to_string()), "{kept}: {told}");
    }
    Ok(())
}
