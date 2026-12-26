//! What becomes of a command that only reads, in each way a command comes into a fix.

use serde_json::json;

use super::super::test_round::{openstack_id, planned, Round, TestResult};
use super::super::tests::obj;
use super::super::ToolkitMode;
use super::*;
use crate::auto_remediation::resource_type::AiResourceType;

const RESTART_API: &str = "kubectl rollout restart deployment/api -n shop";
const RESTART_WEB: &str = "kubectl rollout restart deployment/web -n shop";
const WAIT_FOR_API: &str = "kubectl rollout status deployment/api -n shop --timeout=120s";
const LIST_PODS: &str = "kubectl get pods -n shop";

/// A place a fix is for: its kind (none for a cluster), a change and a read there, and the tool
/// that reads there.
type Place = (Option<AiResourceType>, String, String, &'static str);

fn places() -> [Place; 4] {
    let instance = openstack_id(1);
    let on_a_resource = "run_infrastructure_command";
    [
        (
            None,
            RESTART_API.to_string(),
            LIST_PODS.to_string(),
            "run_kubectl",
        ),
        (
            Some(AiResourceType::OpenStackCloud),
            format!("openstack server reboot --soft {instance}"),
            format!("openstack server show {instance}"),
            on_a_resource,
        ),
        (
            Some(AiResourceType::Host),
            "systemctl restart nginx.service".to_string(),
            "systemctl status nginx.service".to_string(),
            on_a_resource,
        ),
        (
            Some(AiResourceType::DockerHost),
            "docker restart api-gateway".to_string(),
            "docker logs --tail 50 api-gateway".to_string(),
            on_a_resource,
        ),
    ]
}

/// What stays of the plan `commands`, and the checks that were taken off it.
fn left_of(
    commands: &[&str],
    follows_a_change: bool,
) -> Result<(Vec<String>, Vec<String>), String> {
    let of_the_plan = |(sequence, command): (i64, &&str)| {
        let tier = if [RESTART_API, RESTART_WEB].contains(command) {
            "SafeWrite"
        } else {
            "Read"
        };
        let change = json!({ "sequence": sequence, "kubectlTier": tier });
        planned(command, change)
    };
    let mut plan: Vec<PlanCommand> = (1..).zip(commands).map(of_the_plan).collect();
    let checks = take_checks_off(&mut plan, follows_a_change)?;
    let written = |of: Vec<PlanCommand>| of.into_iter().map(|cmd| cmd.command).collect();
    Ok((written(plan), written(checks)))
}

#[test]
fn a_plan_loses_the_checks_after_its_last_change() {
    for (plan, follows_a_rollback, steps, checks) in [
        (vec![RESTART_API], false, vec![RESTART_API], vec![]),
        (
            vec![RESTART_API, LIST_PODS, WAIT_FOR_API],
            false,
            vec![RESTART_API],
            vec![LIST_PODS, WAIT_FOR_API],
        ),
        // The rollback before it is the change.
        (vec![LIST_PODS], true, vec![], vec![LIST_PODS]),
        // The second restart waits for the first.
        (
            vec![RESTART_API, WAIT_FOR_API, RESTART_WEB],
            false,
            vec![RESTART_API, WAIT_FOR_API, RESTART_WEB],
            vec![],
        ),
    ] {
        let written = |of: Vec<&str>| of.into_iter().map(String::from).collect::<Vec<_>>();
        assert_eq!(
            left_of(&plan, follows_a_rollback),
            Ok((written(steps), written(checks))),
            "{plan:?}"
        );
    }
}

#[test]
fn a_plan_with_a_read_before_a_change_or_with_none_is_not_taken() {
    for (plan, number, read) in [
        (vec![LIST_PODS], 1, LIST_PODS),
        (vec![WAIT_FOR_API], 1, WAIT_FOR_API),
        (vec![LIST_PODS, RESTART_API], 1, LIST_PODS),
        (vec![WAIT_FOR_API, RESTART_API], 1, WAIT_FOR_API),
        (vec![RESTART_API, LIST_PODS, RESTART_WEB], 2, LIST_PODS),
    ] {
        assert_eq!(
            left_of(&plan, false),
            Err(format!("Command #{number} rejected: \"{read}\" is read-only — it is not a fix. Run it with run_kubectl and propose only the change.")),
            "{plan:?}"
        );
    }
}

#[tokio::test]
async fn a_read_is_no_fix_whichever_way_it_comes_in() -> TestResult {
    for (kind, change, read, read_tool) in places() {
        let round = ou_testkit::or_skip!(Round::new(kind).await?);
        let is_no_fix = format!("\"{read}\" is read-only — it is not a fix.");
        let asked = round.asked(&read, None);

        let proposing = round.toolkit_in(ToolkitMode::Suggest);
        let from_a_workflow = proposing.propose_one_command(&asked).await;
        assert_eq!(from_a_workflow.err().as_ref(), Some(&is_no_fix));

        let plan = [asked, round.asked(&change, None)];
        let told = proposing
            .propose_commands(&obj(json!({ "commands": plan })))
            .await;
        assert!(!told.success, "{told:?}");
        assert_eq!(
            told.text,
            format!("Command #1 rejected: {is_no_fix} Run it with {read_tool} and propose only the change.")
        );
        assert_eq!(proposing.proposed_commands().await, Vec::new());

        let told = round.change(&round.toolkit(), &read, None).await;
        assert!(!told.success, "{told:?}");
        assert_eq!(
            told.text,
            format!("{is_no_fix} Run it with {read_tool} and execute only the change.")
        );
        assert_eq!(round.made().await?, Vec::<String>::new());
    }
    Ok(())
}

#[tokio::test]
async fn a_person_is_asked_about_the_change_and_not_about_the_check_after_it() -> TestResult {
    for (kind, change, check, _) in places() {
        let round = ou_testkit::or_skip!(Round::new(kind).await?);
        let proposing = round.toolkit_in(ToolkitMode::Suggest);
        let plan = [&change, &check].map(|command| round.asked(command, None));
        let told = proposing
            .propose_commands(&obj(json!({ "commands": plan })))
            .await;
        assert!(told.success, "{told:?}");
        assert_eq!(told.row_count, 1);
        let left_out = format!("Say in the **Verification** section of your final answer what each should show once the plan has run:\n- `{check}`");
        assert!(told.text.ends_with(&left_out), "{told:?}");

        let proposed = proposing.proposed_commands().await;
        let proposed: Vec<&str> = proposed.iter().map(|cmd| cmd.command.as_str()).collect();
        assert_eq!(proposed, [change.as_str()]);
    }
    Ok(())
}
