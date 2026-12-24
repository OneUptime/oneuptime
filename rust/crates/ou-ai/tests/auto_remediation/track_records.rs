//! A change says how it went before: a round is told what OneUptime AI's fixes did on its cluster
//! or host for other incidents and alerts, and a change that waits for a person says it on the
//! card and in the chat. Nobody is told of a private incident.

use ou_ai::auto_remediation::suggestion::Subject;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::command_rounds::{seed_cluster, seed_docker_host, seed_second_incident};
use crate::rounds::{On, Site, EXECUTE, PROPOSE};
use crate::support::{TestResult, World};

/// Where OneUptime AI made a fix before.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Place {
    Cluster(Uuid),
    /// A resource of this kind.
    Resource(&'static str, Uuid),
}

/// Records that OneUptime AI ran `command` on `place` for `subject` some days ago, and what
/// verification said of it then: "Verified" or "Failed".
pub(crate) async fn ran_before(
    world: &World,
    place: Place,
    subject: Subject,
    command: &str,
    (days, verified): (i32, &str),
) -> TestResult {
    let (cluster, kind, resource) = match place {
        Place::Cluster(id) => (Some(id), None, None),
        Place::Resource(kind, id) => (None, Some(kind), Some(id)),
    };
    let (incident, alert) = match subject {
        Subject::Incident(id) => (Some(id), None),
        Subject::Alert(id) => (None, Some(id)),
    };
    let has_worked = verified == "Verified";
    let plan = json!({
        "commands": [{
            "sequence": 1,
            "stepType": if cluster.is_some() { "Kubectl" } else { "ResourceCommand" },
            "runnerId": Uuid::new_v4(),
            "runnerNameSnapshot": "Its AI agent",
            "kubernetesClusterId": cluster,
            "resourceType": kind,
            "resourceId": resource,
            "command": command,
            "timeoutInMs": 30_000,
            "policyVerdict": "RequiresApproval",
            "wasAutoExecuted": false,
            "execution": { "status": "Succeeded", "exitCode": 0 }
        }],
        "executionStatus": "Completed",
        "rollbackStatus": if has_worked { "NotAttempted" } else { "Completed" }
    });
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId", "alertId",
               status, "executionMode", "suggestionType", "kubernetesClusterId", "resourceType",
               "resourceId", "commandPlan", "verificationStatus", "verificationNote",
               "createdAt", "approvedAt")
           VALUES (1, $1, $2, $3, 'Approved', 'Suggest', 'CommandPlan', $4, $5, $6, $7, $8,
               'Watched for 15 minutes.', now() - make_interval(days => $9),
               now() - make_interval(days => $9))"#,
    )
    .bind(world.project_id)
    .bind(incident)
    .bind(alert)
    .bind(cluster)
    .bind(kind)
    .bind(resource)
    .bind(plan)
    .bind(verified)
    .bind(days)
    .execute(&world.pool)
    .await?;
    Ok(())
}

/// Another incident, INC-`number`, called `title`.
async fn incident(world: &World, number: i32, title: &str) -> TestResult<Subject> {
    let id = seed_second_incident(world, title).await?;
    sqlx::query(
        r#"UPDATE "Incident" SET "incidentNumber" = $2,
                  "incidentNumberWithPrefix" = 'INC-' || $2::text WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(number)
    .execute(&world.pool)
    .await?;
    Ok(Subject::Incident(id))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_says_how_it_went_before_on_its_cluster_or_host() -> TestResult {
    for on in [On::Cluster, On::DockerHost] {
        // Of a round that asks before each change, and of one that left it to a person.
        for (mode, tool) in [("RequireApproval", PROPOSE), ("Automatic", EXECUTE)] {
            let site = ou_testkit::or_skip!(Site::where_fails(on, mode, None).await?);
            let world = &site.world;
            let unset = json!({});
            let (here, elsewhere, noun, label) = match on {
                On::Cluster => (
                    Place::Cluster(site.id),
                    Place::Cluster(seed_cluster(world, "test", mode, unset).await?.0),
                    "cluster",
                    "cluster \"prod\"",
                ),
                On::DockerHost => (
                    Place::Resource("DockerHost", site.id),
                    Place::Resource(
                        "DockerHost",
                        seed_docker_host(world, "test", mode, unset).await?.0,
                    ),
                    "Docker host",
                    "Docker host \"web\"",
                ),
            };
            let (another, change) = on.changes();
            // Whatever its numbers: on the cluster it set another version.
            let older = change.replace(":v2", ":v1");
            let slow = incident(world, 41, "Checkout was slow").await?;
            ran_before(world, here, slow, &older, (3, "Verified")).await?;
            sqlx::query(
                r#"UPDATE "Alert" SET title = 'The queue is full',
                          "alertNumberWithPrefix" = 'ALT-7' WHERE "_id" = $1"#,
            )
            .bind(world.alert_id)
            .execute(&world.pool)
            .await?;
            let queue = Subject::Alert(world.alert_id);
            ran_before(world, here, queue, change, (10, "Failed")).await?;
            // Another change there says nothing of this one.
            let failed = incident(world, 42, "Checkout failed again").await?;
            ran_before(world, here, failed, another, (1, "Failed")).await?;
            // A private incident, one of long ago, and one elsewhere are left out.
            let private = incident(world, 43, "Payroll leak").await?;
            sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE WHERE title = 'Payroll leak'"#)
                .execute(&world.pool)
                .await?;
            ran_before(world, here, private, change, (2, "Verified")).await?;
            let old = incident(world, 44, "Checkout was down").await?;
            ran_before(world, here, old, change, (100, "Verified")).await?;
            let there = incident(world, 45, "The test shop is down").await?;
            ran_before(world, elsewhere, there, change, (2, "Verified")).await?;

            let fix = site.round_for_the_incident().await?;
            let model = site
                .work_through(fix, &[(tool, change, None)], "It needs the new version.")
                .await?;
            let (instructions, question) = model.first_prompt();
            let told = format!("{instructions}\n{question}");
            for expected in [
                format!("\n# Fixes OneUptime AI made on this {noun} before, for other incidents and alerts (last 90 days, newest first)\nUse them like a teammate's notes: "),
                format!("\n<untrusted_context source=\"earlier_fixes\">\n- 1 day ago, for incident INC-42 (Checkout failed again): DID NOT WORK (verification failed; it was rolled back).\n  - ran {another}\n  - verification: Watched for 15 minutes.\n- 3 days ago, for incident INC-41 (Checkout was slow): WORKED (verified fixed).\n  - ran {older}\n  - verification: Watched for 15 minutes.\n- 10 days ago, for alert ALT-7 (The queue is full): DID NOT WORK (verification failed; it was rolled back).\n  - ran {change}\n  - verification: Watched for 15 minutes.\n</untrusted_context>\n"),
            ] {
                assert!(told.contains(&expected), "{on:?}: {expected}\n---\n{told}");
            }

            // The person who decides about it reads how often it worked, and where.
            let proposed = world.fix(fix).await?;
            assert_eq!(proposed["status"], json!("Suggested"), "{on:?}: {proposed}");
            let record = &proposed["commandPlan"]["commands"][0]["trackRecord"];
            assert_eq!(record["workedCount"], json!(1), "{on:?}: {record}");
            assert_eq!(record["didNotWorkCount"], json!(1), "{on:?}: {record}");
            let runs = record["runs"].as_array().ok_or("the runs it names")?;
            let runs: Vec<Value> = runs
                .iter()
                .map(|run| json!([run["subjectKind"], run["subjectNumber"], run["outcome"]]))
                .collect();
            assert_eq!(
                runs,
                [
                    json!(["incident", "INC-41", "Worked"]),
                    json!(["alert", "ALT-7", "DidNotWork"])
                ]
            );
            let key = format!("RemediationFix:{fix}");
            let posted = world.channels.posted();
            let message = posted
                .iter()
                .find(|message| message.keep_posts_as.as_deref() == Some(key.as_str()))
                .ok_or("the message that asks for approval")?;
            let shown = format!("{:?}", message.blocks);
            let sentence = "Worked 1 of the 2 times it ran here before";
            assert!(shown.contains(sentence), "{on:?}: {shown}");
            for left_out in ["INC-43", "Payroll", "INC-44", "INC-45"] {
                assert!(!told.contains(left_out), "{on:?}: {told}");
                assert!(!shown.contains(left_out), "{on:?}: {shown}");
            }

            // The feed says of a change that a round did not run on its own that it did not.
            let said = if tool == EXECUTE {
                format!(
                    "needs your approval for 1 change on {label} that it did not run on its own.**"
                )
            } else {
                format!("proposes a command fix on {label}** (1 command(s)).")
            };
            site.last_said(&said).await?;
        }
    }
    Ok(())
}
