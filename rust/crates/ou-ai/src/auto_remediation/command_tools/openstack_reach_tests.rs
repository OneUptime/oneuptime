//! What OneUptime AI and the person who approves a change to an OpenStack cloud hear of what it
//! touches, over an agent that prints the lines an agent prints.

use serde_json::json;
use sqlx::Row;

use super::super::test_round::{openstack_dry_run, openstack_id, Round, TestResult};
use super::super::tests::obj;
use super::super::ToolkitMode;
use super::*;

const REBOOT: &str = "openstack server reboot --soft 11111111-1111-4111-8111-111111111111";

type Answer = (bool, String, Option<String>);

fn evacuation() -> String {
    let [first, second, third] = [1, 2, 3].map(openstack_id);
    format!("openstack server evacuate {first} {second} {third}")
}

/// What an agent answers a dry run of [`evacuation`], once `adapt` changed what it read.
fn dry_run(adapt: impl FnOnce(&mut OpenStackChangeReach)) -> Answer {
    (true, openstack_dry_run(adapt), None)
}

/// A round on an OpenStack cloud whose agent answers a dry run with `answer`, and makes every
/// change it is handed.
async fn round(answer: Answer) -> TestResult<Option<Round>> {
    let cloud = Some(AiResourceType::OpenStackCloud);
    Round::with_agent(cloud, move |script| {
        if script.starts_with("openstack dry-run ") {
            answer.clone()
        } else {
            (true, "Nova accepted it (HTTP 202).".to_string(), None)
        }
    })
    .await
}

/// What the agent was asked to read, and as what, and whether for this fix.
async fn reads(round: &Round) -> TestResult<Vec<(String, String, bool)>> {
    let rows = sqlx::query(
        r#"SELECT script, origin, "autoRemediationSuggestionId" = $1 AS "isForThisFix"
           FROM "RunnerJob" WHERE script LIKE 'openstack dry-run %' ORDER BY "createdAt""#,
    )
    .bind(round.fix.id)
    .fetch_all(&round.pool)
    .await?;
    let read = |row: &sqlx::postgres::PgRow| {
        Ok((
            row.try_get("script")?,
            row.try_get("origin")?,
            row.try_get("isForThisFix")?,
        ))
    };
    Ok(rows
        .iter()
        .map(read)
        .collect::<Result<Vec<_>, sqlx::Error>>()?)
}

#[tokio::test]
async fn an_evacuation_is_proposed_with_which_instances_it_touches_and_whose() -> TestResult {
    let round = ou_testkit::or_skip!(round(dry_run(|_| ())).await?);
    let toolkit = round.toolkit_in(ToolkitMode::Suggest);
    let plan = json!({ "commands": [round.asked(&evacuation(), None)] });
    let told = toolkit.propose_commands(&obj(plan)).await;
    assert!(told.success, "{told:?}");
    assert!(
        told.text.ends_with(
            "What the cloud's AI agent read these commands touch, which the person approving them is shown:\n- Command 1: This changes 3 instances in 2 projects.\nUse these numbers in your analysis, and no others."
        ),
        "{}",
        told.text
    );

    // What the card of the fix reads.
    let proposed = serde_json::to_value(toolkit.proposed_commands().await)?;
    let mut kept = proposed[0]["reach"].clone();
    assert_eq!(kept["instances"][0]["name"], json!("web-1"));
    assert_eq!(kept["leftBehind"][0]["id"], json!(openstack_id(4)));
    let object = kept.as_object_mut().ok_or("the command keeps no reach")?;
    object.retain(|key, _| key != "instances" && key != "leftBehind");
    assert_eq!(
        kept,
        json!({
            "route": "server evacuate",
            "kind": "changes",
            "instanceCount": 3,
            "projectCount": 2,
            "projects": [
                { "id": "payments", "name": "Payments", "instanceCount": 2 },
                { "id": "research", "name": null, "instanceCount": 1 },
            ],
            "hosts": [{
                "name": "compute-01", "state": "down", "status": "enabled",
                "forcedDown": false, "disabledReason": null,
            }],
            "agent": null,
            "leftBehindCount": 1,
            "isComplete": true,
            "problems": [],
            "wouldBeRefused": null,
        })
    );

    // It was read as an investigation reads, not as a command of the fix, and names the fix:
    // it is none of the commands an hour allows the project's investigations.
    let read = evacuation().replace("openstack ", "openstack dry-run ");
    assert_eq!(
        reads(&round).await?,
        [(read, "AiInvestigation".to_string(), true)]
    );
    assert_eq!(round.made().await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn an_evacuation_the_agent_could_not_read_in_full_is_not_proposed() -> TestResult {
    let failed = (false, String::new(), Some("Nova is not there.".to_string()));
    for (answer, why) in [
        (
            dry_run(|reach| {
                reach.is_complete = false;
                reach.problems = vec!["Nova did not answer for 2 of them.".to_string()];
            }),
            "Nova did not answer for 2 of them",
        ),
        (
            dry_run(|reach| reach.is_complete = false),
            "some did not answer",
        ),
        (
            (true, "It would evacuate 3 instances.".to_string(), None),
            "its answer said nothing about what the change touches",
        ),
        (failed, "Nova is not there"),
    ] {
        let refusal = format!("An evacuation always asks a person, who is told which instances it touches and whose they are, and the OpenStack AI agent could not read them all: {why}. Nothing was proposed.");
        let to_the_model =
            format!("{refusal} Read them with run_infrastructure_command and say what you found.");
        let round = ou_testkit::or_skip!(round(answer).await?);

        let proposing = round.toolkit_in(ToolkitMode::Suggest);
        let asked = round.asked(&evacuation(), None);
        let told = proposing
            .propose_commands(&obj(json!({ "commands": [asked.clone()] })))
            .await;
        assert!(!told.success, "{told:?}");
        assert_eq!(told.text, format!("Command #1 rejected: {to_the_model}"));
        assert_eq!(proposing.proposed_commands().await, Vec::new());

        // A workflow's step has nobody to read them another way.
        let to_the_workflow = proposing.propose_one_command(&asked).await;
        assert_eq!(to_the_workflow.err(), Some(refusal));

        let fixing = round.toolkit();
        let told = round.change(&fixing, &evacuation(), None).await;
        assert!(!told.success, "{told:?}");
        assert_eq!(
            told.text,
            format!("{to_the_model} The command was neither run nor recorded.")
        );
        assert_eq!(fixing.commands_needing_approval().await, Vec::new());
        assert_eq!(round.made().await?, Vec::<String>::new());
    }
    Ok(())
}

#[tokio::test]
async fn a_change_the_agent_would_refuse_is_neither_run_nor_proposed() -> TestResult {
    for why in [
        "instance web-1 is one of its protected targets.",
        "nova-compute on compute-01 is still up.",
    ] {
        let answer = dry_run(|reach| reach.would_be_refused = Some(why.to_string()));
        let round = ou_testkit::or_skip!(round(answer).await?);
        let refusal = format!("The OpenStack AI agent would refuse this: {why}");
        for change in [evacuation(), REBOOT.to_string()] {
            let proposing = round.toolkit_in(ToolkitMode::Suggest);
            let asked = round.asked(&change, None);
            let told = proposing
                .propose_commands(&obj(json!({ "commands": [asked.clone()] })))
                .await;
            assert!(!told.success, "{told:?}");
            assert_eq!(told.text, format!("Command #1 rejected: {refusal}"));
            assert_eq!(
                proposing.propose_one_command(&asked).await.err(),
                Some(refusal.clone())
            );
            assert_eq!(proposing.proposed_commands().await, Vec::new());

            let fixing = round.toolkit();
            let told = round.change(&fixing, &change, None).await;
            assert!(!told.success, "{told:?}");
            assert_eq!(
                told.text,
                format!("{refusal} The command was neither run nor recorded.")
            );
            assert_eq!(fixing.commands_needing_approval().await, Vec::new());
        }
        assert_eq!(round.made().await?, Vec::<String>::new());
    }
    Ok(())
}

#[tokio::test]
async fn any_other_change_goes_on_when_the_agent_does_not_say_what_it_touches() -> TestResult {
    let failed = (false, String::new(), Some("Nova is not there.".to_string()));
    let round = ou_testkit::or_skip!(round(failed).await?);
    let proposing = round.toolkit_in(ToolkitMode::Suggest);
    let plan = json!({ "commands": [round.asked(REBOOT, None)] });
    let told = proposing.propose_commands(&obj(plan)).await;
    assert!(told.success, "{told:?}");
    assert!(!told.text.contains("touch"), "{}", told.text);
    let proposed = proposing.proposed_commands().await;
    assert_eq!(proposed.len(), 1);
    assert_eq!(proposed[0].reach, None);

    let told = round.change(&round.toolkit(), REBOOT, None).await;
    assert!(told.success, "{told:?}");
    assert_eq!(round.made().await?, [REBOOT]);
    Ok(())
}
