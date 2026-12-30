//! Which changes of a cloud account a fix makes on its own, over inventories in a PostgreSQL
//! database of each test's own and an agent that does what it is handed.

use serde_json::{json, Value};

use super::super::test_round::{Round, TestResult};
use super::super::tests::obj;
use super::super::ToolkitMode;
use super::*;
use crate::auto_remediation::command_plan::PolicyVerdict;

const SERVICE: &str = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";
const OTHER_SERVICE: &str = "arn:aws:ecs:us-east-1:123456789012:service/prod/jobs";
const RUN_SERVICE: &str =
    "//run.googleapis.com/projects/acme-prod/locations/us-central1/services/checkout";
const WHERE_IT_GOES: &str = "It is recorded for a human: if you run no other change in this round, OneUptime AI proposes it for one-click approval when the round ends. Also put it in your final recommendations.";
const UNREAD: &str =
    "Whether the account's inventory lists the resource this changes could not be read";

fn scale_out(id: &str) -> String {
    format!("cloud scale-out {id} --count 4")
}

/// A service on AWS and one on Google Cloud that code declares, as their tags say.
fn declared() -> [(AiResourceType, &'static str, Value, &'static str); 2] {
    [
        (
            AiResourceType::AwsAccount,
            SERVICE,
            json!({"team": "web", "aws:cloudformation:stack-name": "shop-web"}),
            "CloudFormation stack \"shop-web\"",
        ),
        (
            AiResourceType::GoogleCloudProject,
            RUN_SERVICE,
            json!({"goog-terraform-provisioned": "true"}),
            "Terraform",
        ),
    ]
}

/// What a fix in Suggest mode answers a plan of `changes`, and the plan it recorded.
async fn propose(round: &Round, changes: &[&str]) -> (String, Vec<PlanCommand>) {
    let toolkit = round.toolkit_in(ToolkitMode::Suggest);
    let asked: Vec<_> = changes
        .iter()
        .map(|change| round.asked(change, None))
        .collect();
    let told = toolkit
        .propose_commands(&obj(json!({ "commands": asked })))
        .await;
    (told.text, toolkit.proposed_commands().await)
}

#[tokio::test]
async fn a_change_of_what_code_declares_is_only_proposed_in_every_mode() -> TestResult {
    for (kind, service, tags, code) in declared() {
        let round = ou_testkit::or_skip!(Round::new(Some(kind)).await?);
        round.list(service, tags).await?;
        let change = scale_out(service);
        let nothing: &[&str] = &[];
        for (mode, allowlist) in [
            ("Automatic", nothing),
            ("Automatic", &["cloud scale-out *"][..]),
            ("BypassApproval", nothing),
        ] {
            round.set_up(mode, allowlist).await?;
            let toolkit = round.toolkit();
            let told = round.change(&toolkit, &change, None).await;
            assert!(!told.success, "{mode}: {told:?}");
            assert_eq!(
                told.text,
                format!("The resource this changes belongs to {code}, and OneUptime AI only proposes changes to resources declared as code: the next apply would put the old value back. It was NOT executed. From the fix's card a person can also ask for a pull request to that code with the same change, so the next apply keeps it: say so in your summary. {WHERE_IT_GOES}")
            );
            let kept = toolkit.commands_needing_approval().await;
            assert_eq!(kept.len(), 1, "{mode}");
            let kept = &kept[0];
            assert_eq!(kept.command.command, change);
            assert_eq!(kept.command.managed_as_code.as_deref(), Some(code));
            assert_eq!(kept.command.policy_verdict, PolicyVerdict::RequiresApproval);
            assert_eq!(
                kept.reason,
                format!("the resource is declared by {code}, and the next apply would put the old value back")
            );
        }

        let (told, plan) = propose(&round, &[&change]).await;
        assert_eq!(plan.len(), 1, "{told}");
        assert_eq!(plan[0].managed_as_code.as_deref(), Some(code));
        assert_eq!(plan[0].policy_verdict, PolicyVerdict::RequiresApproval);
        assert_eq!(round.made().await?, Vec::<String>::new());
    }
    Ok(())
}

#[tokio::test]
async fn a_safe_change_runs_where_no_code_declares_the_resource() -> TestResult {
    let round = ou_testkit::or_skip!(Round::new(Some(AiResourceType::AwsAccount)).await?);
    round.list(SERVICE, json!({"team": "web"})).await?;
    round.set_up("Automatic", &[]).await?;
    let toolkit = round.toolkit();
    let told = round.change(&toolkit, &scale_out(SERVICE), None).await;
    assert!(told.success, "{told:?}");
    assert_eq!(round.made().await?, [scale_out(SERVICE)]);
    let ran = toolkit.executed_commands().await;
    assert_eq!(ran.len(), 1);
    assert_eq!(ran[0].managed_as_code, None);
    Ok(())
}

#[tokio::test]
async fn a_person_decides_where_the_tags_cannot_tell_whether_code_declares_the_resource(
) -> TestResult {
    let round = ou_testkit::or_skip!(Round::new(Some(AiResourceType::AwsAccount)).await?);
    // Known from its metrics alone.
    round.list(SERVICE, Value::Null).await?;
    let toolkit = round.toolkit();
    let told = round.change(&toolkit, &scale_out(SERVICE), None).await;
    assert!(!told.success, "{told:?}");
    assert_eq!(
        told.text,
        format!("OneUptime does not know all tags of the resource this changes, so it cannot tell whether code (Terraform, CloudFormation or another tool) declares it, and a person decides about the change. It was NOT executed. Say in your summary that the next apply would put the old value back if code declares it. {WHERE_IT_GOES}")
    );
    let kept = toolkit.commands_needing_approval().await;
    assert_eq!(kept.len(), 1);
    let kept = &kept[0];
    assert_eq!(kept.command.managed_as_code, None);
    assert_eq!(kept.command.policy_verdict, PolicyVerdict::RequiresApproval);
    assert_eq!(kept.reason, "OneUptime does not know all tags of the resource, so it cannot tell whether code declares it");
    assert_eq!(round.made().await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_pull_request_is_spoken_of_only_for_a_value_that_the_code_sets() -> TestResult {
    let round = ou_testkit::or_skip!(Round::new(Some(AiResourceType::AwsAccount)).await?);
    round.list(SERVICE, json!({"managed-by": "cdk"})).await?;
    let restart = format!("cloud restart-service {SERVICE}");
    let told = round.change(&round.toolkit(), &restart, None).await;
    assert_eq!(
        told.text,
        format!("The resource this changes belongs to the AWS CDK, and OneUptime AI only proposes changes to resources declared as code: the next apply would put the old value back. It was NOT executed. {WHERE_IT_GOES}")
    );
    Ok(())
}

#[tokio::test]
async fn a_change_of_what_the_inventory_does_not_list_is_neither_run_nor_proposed() -> TestResult {
    let round = ou_testkit::or_skip!(Round::new(Some(AiResourceType::AwsAccount)).await?);
    round.list(SERVICE, json!({})).await?;
    round.list(OTHER_SERVICE, json!({})).await?;
    let archived = OTHER_SERVICE;
    sqlx::query(
        r#"UPDATE "CloudResource" SET "isArchived" = TRUE WHERE "providerResourceId" = $1"#,
    )
    .bind(archived)
    .execute(&round.pool)
    .await?;
    let toolkit = round.toolkit();
    for missing in [SERVICE.replace("web", "gone"), archived.to_string()] {
        let why = format!("The resource {missing} is not in this AWS account's inventory, so OneUptime AI may not change it. One created since the last listing is listed within 30 minutes. Name the resource by its id exactly as query_cloud_resource lists it.");
        let told = round.change(&toolkit, &scale_out(&missing), None).await;
        assert!(!told.success, "{told:?}");
        assert_eq!(told.text, why);

        // One such change, and none of the plan is recorded.
        let (told, plan) = propose(&round, &[&scale_out(SERVICE), &scale_out(&missing)]).await;
        assert_eq!(told, format!("Command #2 rejected: {why}"));
        assert!(plan.is_empty(), "{plan:?}");
    }
    assert!(toolkit.commands_needing_approval().await.is_empty());
    assert_eq!(round.made().await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn no_change_runs_or_is_proposed_while_the_inventory_cannot_be_read() -> TestResult {
    let round = ou_testkit::or_skip!(Round::new(Some(AiResourceType::AwsAccount)).await?);
    round.list(SERVICE, json!({})).await?;
    sqlx::query(r#"ALTER TABLE "CloudResource" RENAME TO "CloudResourceElsewhere""#)
        .execute(&round.pool)
        .await?;
    let toolkit = round.toolkit();
    let told = round.change(&toolkit, &scale_out(SERVICE), None).await;
    assert!(!told.success, "{told:?}");
    assert!(told.text.starts_with(UNREAD), "{told:?}");
    assert!(toolkit.commands_needing_approval().await.is_empty());
    let (told, plan) = propose(&round, &[&scale_out(SERVICE)]).await;
    assert!(
        told.starts_with(&format!("Command #1 rejected: {UNREAD}")),
        "{told}"
    );
    assert!(plan.is_empty(), "{plan:?}");
    assert_eq!(round.made().await?, Vec::<String>::new());
    Ok(())
}
