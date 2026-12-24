//! A round of OneUptime AI on a cloud account. What code declares there is changed only once a
//! person approved it, who is told which code that is.

use ou_ai::auto_remediation::approved_plan::run_approved_plan;
use ou_ai::auto_remediation::resource_type::AiResourceType;
use ou_ai::evaluate_rules_for_incident;
use ou_db_pg::workspace_messaging::WorkspaceMessageBlocks;
use serde_json::{json, Value};

use crate::command_rounds::FakeAgent;
use crate::plan::{Answer, ScriptedModel};
use crate::support::{TestResult, World};

/// A service on AWS and one on Google Cloud that code declares, as their tags say: its cloud's
/// kind of resource, its account, its id, its tags and the code.
fn declared() -> [(
    AiResourceType,
    &'static str,
    &'static str,
    Value,
    &'static str,
); 2] {
    [
        (
            AiResourceType::AwsAccount,
            "123456789012",
            "arn:aws:ecs:us-east-1:123456789012:service/prod/web",
            json!({"aws:cloudformation:stack-name": "shop-web"}),
            "CloudFormation stack \"shop-web\"",
        ),
        (
            AiResourceType::GoogleCloudProject,
            "acme-prod",
            "//run.googleapis.com/projects/acme-prod/locations/us-central1/services/checkout",
            json!({"goog-terraform-provisioned": "true"}),
            "Terraform",
        ),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_of_what_code_declares_waits_for_a_person_who_is_told_which_code() -> TestResult {
    for (kind, account_id, service, tags, code) in declared() {
        for mode in ["Automatic", "BypassApproval"] {
            let world = ou_testkit::or_skip!(World::new().await?);
            world.llm_provider().await?;
            world.monitor_down().await?;
            let (account, agent) = world.cloud_account(kind, account_id, mode).await?;
            let resource = world
                .list_in_account(account, service, tags.clone())
                .await?;
            sqlx::query(
                r#"INSERT INTO "IncidentCloudResource" ("incidentId", "cloudResourceId")
                   VALUES ($1, $2)"#,
            )
            .bind(world.incident_id)
            .bind(resource)
            .execute(&world.pool)
            .await?;
            let works = FakeAgent::spawn(
                world.pool.clone(),
                world.project_id,
                "targetResourceAiAgentId",
                agent,
                None,
            );

            let made =
                evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id)
                    .await?;
            let [fix] = made.suggestion_ids[..] else {
                return Err(format!("one round was expected: {made:?}").into());
            };
            let scale_out = format!("cloud scale-out {service} --count 4");
            let model = ScriptedModel::answering(vec![
                Answer::Tool(
                    "execute_remediation_command",
                    json!({
                        "stepType": "ResourceCommand",
                        "resourceType": kind.as_str(),
                        "resourceId": account.to_string(),
                        "command": scale_out,
                        "rationale": "It ran out of capacity.",
                        "expectedEffect": "Four of it answer."
                    }),
                ),
                Answer::Text("The service needs more capacity.".to_string()),
            ]);
            world.work(world.run_of(fix).await?, &model).await?;

            // What is proposed is dry-run, which changes nothing: a job without a script.
            let changed = || {
                let mut ran = works.ran_scripts();
                ran.retain(|script| !script.is_empty());
                ran
            };
            assert_eq!(changed(), Vec::<String>::new(), "{mode}");
            let told = model.tool_answers();
            assert!(
                told[0].contains(&format!("The resource this changes belongs to {code}, ")),
                "{told:?}"
            );
            let proposed = world.fix(fix).await?;
            assert_eq!(proposed["status"], json!("Suggested"), "{proposed}");
            let commands = &proposed["commandPlan"]["commands"];
            assert_eq!(commands.as_array().map(Vec::len), Some(1));
            assert_eq!(commands[0]["command"], json!(scale_out));
            assert_eq!(commands[0]["managedAsCode"], json!(code));
            let who_declares_it =
                format!("Declared as code by {code}: the next apply may put the old value back.");
            let posted = world.channels.posted();
            assert!(
                posted.iter().flat_map(|message| &message.blocks).any(|block| {
                    matches!(block, WorkspaceMessageBlocks::Markdown { text, .. } if text.contains(&who_declares_it))
                }),
                "{posted:?}"
            );

            // Somebody approves it.
            sqlx::query(
                r#"UPDATE "AutoRemediationSuggestion"
                      SET status = 'Approved', "approvedAt" = now(),
                          "verificationStatus" = 'Pending'
                    WHERE "_id" = $1"#,
            )
            .bind(fix)
            .execute(&world.pool)
            .await?;
            run_approved_plan(&world.services, fix).await;
            assert_eq!(changed(), [scale_out], "{mode}");
        }
    }
    Ok(())
}
