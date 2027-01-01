//! What Node's `buildOpenStackFixChangeEntries` and `describeOpenStackFixForFeed` answer for the
//! same fixes.

use super::*;
use chrono::{TimeZone, Utc};
use ou_resource_policy::core::tokenize_resource_command;
use ou_resource_policy::openstack::parse_openstack_command;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

const SERVER: &str = "358ee736-ba74-40ba-a354-7ead413c5df6";
const OTHER: &str = "4d955c70-df91-45ae-be57-044f4bcaefec";
const AGENT: &str = "f1fe06bd-337d-4ee0-b1df-3284823c1490";
/// What a line of an agent's answer starts with that says what a change touches.
const REACH_LINE: &str = "oneuptime-openstack-reach ";

fn change_of(command: &str) -> Result<OpenStackChange, Box<dyn Error>> {
    let request = parse_openstack_command(&tokenize_resource_command(command)?)?;
    Ok(request.change.ok_or("the command changes nothing")?)
}

fn command(text: &str) -> AiCommand {
    AiCommand {
        job_id: Uuid::from_u128(2),
        project_id: Uuid::from_u128(1),
        command: text.to_string(),
        has_succeeded: true,
        at: Utc
            .with_ymd_and_hms(2026, 11, 5, 10, 0, 0)
            .single()
            .unwrap_or_default(),
        kubectl_args: Vec::new(),
        cluster_id: None,
        resource: Some((RESOURCE_TYPE.to_string(), Uuid::from_u128(3))),
        suggestion_id: None,
        ai_run_id: None,
        incident_id: None,
        alert_id: None,
        is_private: false,
    }
}

fn jane() -> Option<Approval> {
    Some(Approval {
        user_id: Uuid::from_u128(4),
        name: Some("Jane Doe".to_string()),
        from: Some("Slack".to_string()),
    })
}

fn fix<'a>(command: &'a AiCommand, change: &'a OpenStackChange, output: &'a str) -> Fix<'a> {
    Fix {
        command,
        change,
        cloud_name: "prod-eu",
        region: None,
        output,
        exit_code: Some(0),
        failure: None,
        approval: jane(),
        is_rollback: false,
    }
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

/// `entry` says the `common` attributes and those of its `part`, and nothing else.
fn says(entry: &ParsedChangeEventEntry, common: &[(&str, &str)], part: &[(&str, &str)]) {
    let mut expected = map(common);
    expected.extend(map(part));
    assert_eq!(entry.attributes, expected);
}

#[test]
fn an_evacuation_is_a_change_of_each_instance_it_moved() -> TestResult {
    let evacuate = AiCommand {
        suggestion_id: Some(Uuid::from_u128(5)),
        ai_run_id: Some(Uuid::from_u128(6)),
        incident_id: Some(Uuid::from_u128(7)),
        ..command(&format!("openstack server evacuate {SERVER} {OTHER}"))
    };
    let change = change_of(&evacuate.command)?;
    let output = format!(
        "This changes 2 instances in 1 project.\n\
         {REACH_LINE}route server evacuate\n\
         {REACH_LINE}kind changes\n\
         {REACH_LINE}left-behind-instance {SERVER} - - - - left behind\n\
         {REACH_LINE}instance {SERVER} 9aee824c compute-01.example.internal ACTIVE pay\u{a0}ments web one\n\
         {REACH_LINE}instance {OTHER} - - - - -"
    );
    let fix = Fix {
        region: Some("eu-1"),
        ..fix(&evacuate, &change, &output)
    };
    let entries = fix.entries();
    let titles: Vec<&str> = entries.iter().map(|entry| entry.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "OneUptime AI ran server evacuate on web one, approved by Jane Doe from Slack",
            "OneUptime AI ran server evacuate on 4d955c70-df91-45ae-be57-044f4bcaefec, approved by Jane Doe from Slack",
        ]
    );
    let ids = [2, 3, 4, 5, 6, 7].map(|id| Uuid::from_u128(id).to_string());
    let common = [
        ("oneuptime.change.source", "oneuptime-ai"),
        ("oneuptime.change.made_by", "oneuptime-ai"),
        ("oneuptime.change.status", "succeeded"),
        ("oneuptime.command", evacuate.command.as_str()),
        ("oneuptime.resource.type", "OpenStackCloud"),
        ("oneuptime.resource.id", ids[1].as_str()),
        ("cloud.provider", "openstack"),
        ("oneuptime.cloud.operation", "server evacuate"),
        ("oneuptime.runner_job.id", ids[0].as_str()),
        ("oneuptime.ai.step", "fix"),
        ("openstack.cloud.name", "prod-eu"),
        ("resource.openstack.cloud.name", "prod-eu"),
        ("openstack.event.outcome", "succeeded"),
        ("oneuptime.cloud.actor", "Jane Doe"),
        ("oneuptime.change.approved_by", "Jane Doe"),
        ("oneuptime.change.approved_by_user_id", ids[2].as_str()),
        ("oneuptime.change.approved_from", "Slack"),
        ("cloud.region", "eu-1"),
        ("oneuptime.auto_remediation_suggestion.id", ids[3].as_str()),
        ("oneuptime.ai_run.id", ids[4].as_str()),
        ("oneuptime.incident.id", ids[5].as_str()),
        ("openstack.event.part_kind", "Instance"),
    ];
    says(
        &entries[0],
        &common,
        &[
            ("cloud.resource_id", SERVER),
            ("oneuptime.cloud.resource_name", "web one"),
            ("openstack.event.part_id", SERVER),
            ("openstack.event.part_name", "web one"),
            ("id", SERVER),
            ("openstack.instance_id", SERVER),
            ("openstack.project_id", "9aee824c"),
            ("openstack.host", "compute-01"),
            ("hostname", "compute-01.example.internal"),
        ],
    );
    says(
        &entries[1],
        &common,
        &[
            ("cloud.resource_id", OTHER),
            ("oneuptime.cloud.resource_name", OTHER),
            ("openstack.event.part_id", OTHER),
            ("openstack.event.part_name", OTHER),
            ("id", OTHER),
            ("openstack.instance_id", OTHER),
        ],
    );
    assert_eq!(
        fix.feed_line().into_string(),
        format!(
            "OneUptime AI ran server evacuate on 2 instances, approved by Jane Doe from Slack. `{}`",
            evacuate.command
        )
    );
    Ok(())
}

/// Fewer people read a private incident or alert than the cloud: of a fix for one they are told
/// that it ran, on which parts and how it ended, and not what was run, by whose word or why it
/// failed.
#[test]
fn a_fix_for_a_private_record_says_only_that_it_ran_where_and_how_it_ended() -> TestResult {
    let evacuate = AiCommand {
        suggestion_id: Some(Uuid::from_u128(5)),
        ai_run_id: Some(Uuid::from_u128(6)),
        incident_id: Some(Uuid::from_u128(7)),
        is_private: true,
        ..command(&format!("openstack server evacuate {SERVER} {OTHER}"))
    };
    let change = change_of(&evacuate.command)?;
    let output = format!(
        "{REACH_LINE}route server evacuate\n\
         {REACH_LINE}kind changes\n\
         {REACH_LINE}instance {SERVER} - compute-01.example.internal ACTIVE - web-1"
    );
    let ran = fix(&evacuate, &change, &output);
    let entries = ran.entries();
    let titles: Vec<&str> = entries.iter().map(|entry| entry.title.as_str()).collect();
    let on_the_other = format!("OneUptime AI ran a fix on {OTHER}");
    assert_eq!(titles, ["OneUptime AI ran a fix on web-1", &on_the_other]);
    let cloud = Uuid::from_u128(3).to_string();
    let common = [
        ("oneuptime.change.source", "oneuptime-ai"),
        ("oneuptime.change.made_by", "oneuptime-ai"),
        ("oneuptime.change.status", "succeeded"),
        ("oneuptime.resource.type", "OpenStackCloud"),
        ("oneuptime.resource.id", cloud.as_str()),
        ("cloud.provider", "openstack"),
        ("oneuptime.ai.step", "fix"),
        ("openstack.cloud.name", "prod-eu"),
        ("resource.openstack.cloud.name", "prod-eu"),
        ("openstack.event.outcome", "succeeded"),
        ("oneuptime.cloud.actor", "OneUptime AI"),
    ];
    says(
        &entries[0],
        &common,
        &[
            ("openstack.event.part_kind", "Instance"),
            ("cloud.resource_id", SERVER),
            ("oneuptime.cloud.resource_name", "web-1"),
            ("openstack.event.part_id", SERVER),
            ("openstack.event.part_name", "web-1"),
            ("id", SERVER),
            ("openstack.instance_id", SERVER),
            ("openstack.host", "compute-01"),
            ("hostname", "compute-01.example.internal"),
        ],
    );
    let only_those =
        "It was for a private incident or alert. Only those who may read it see what was run.";
    assert_eq!(entries[0].description, only_those);
    assert_eq!(
        ran.feed_line().into_string(),
        format!("OneUptime AI ran a fix on 2 instances. {only_those}")
    );

    let refused = AiCommand {
        has_succeeded: false,
        ..evacuate.clone()
    };
    for (exit_code, is_rollback, succeeded, happened) in [
        (
            Some(1),
            false,
            false,
            "OneUptime AI's fix on 2 instances failed, and may have changed something",
        ),
        (
            None,
            false,
            false,
            "OneUptime AI's fix on 2 instances did not run, and changed nothing",
        ),
        (
            Some(0),
            true,
            true,
            "OneUptime AI rolled back a fix on 2 instances",
        ),
    ] {
        let fix = Fix {
            exit_code,
            is_rollback,
            failure: Some("Nova answered 409.".to_string()),
            ..fix(if succeeded { &evacuate } else { &refused }, &change, "")
        };
        assert_eq!(
            fix.feed_line().into_string(),
            format!("{happened}. {only_those}")
        );
        assert_eq!(fix.entries()[0].description, only_those);
    }
    Ok(())
}

/// An agent that does not tell what it touches: the change says what the command does.
#[test]
fn a_fix_is_recorded_without_what_its_agent_read() -> TestResult {
    let start = command(&format!("openstack server start {SERVER}"));
    let change = change_of(&start.command)?;
    let [entry] = fix(&start, &change, "Done.")
        .entries()
        .try_into()
        .map_err(|_| "one change")?;
    assert_eq!(
        entry.title,
        format!("OneUptime AI ran server start on {SERVER}, approved by Jane Doe from Slack")
    );
    for (key, value) in [
        ("oneuptime.change.status", "succeeded"),
        ("openstack.event.part_kind", "Instance"),
        ("openstack.event.part_id", SERVER),
        ("openstack.event.part_name", SERVER),
        ("openstack.instance_id", SERVER),
    ] {
        assert_eq!(entry.attributes[key], value, "{key}");
    }
    for unread in ["openstack.project_id", "openstack.host", "hostname"] {
        assert!(!entry.attributes.contains_key(unread), "{unread}");
    }
    Ok(())
}

#[test]
fn a_change_nobody_was_asked_about_says_so() -> TestResult {
    let enable = AiCommand {
        has_succeeded: false,
        ..command("openstack compute service set --enable compute-01.example.internal nova-compute")
    };
    let change = change_of(&enable.command)?;
    let fix = Fix {
        exit_code: Some(1),
        failure: Some("Nova answered 409.".to_string()),
        approval: None,
        ..fix(&enable, &change, "")
    };
    let [entry] = fix.entries().try_into().map_err(|_| "one change")?;
    assert_eq!(entry.event_type, "remediation");
    assert_eq!(entry.title, "OneUptime AI's compute service set --enable on compute-01.example.internal failed, and may have changed something, on its own: nobody was asked, because this cloud's fixes run it unattended");
    assert_eq!(entry.description, "openstack compute service set --enable compute-01.example.internal nova-compute\nIt was on its own: nobody was asked, because this cloud's fixes run it unattended.\nNova answered 409.");
    for (key, value) in [
        ("oneuptime.change.status", "failed"),
        ("openstack.event.outcome", "failed"),
        ("oneuptime.cloud.actor", "OneUptime AI"),
        ("openstack.event.part_kind", "Service"),
        ("openstack.event.part_name", "nova-compute"),
        ("openstack.service", "nova-compute"),
        ("openstack.host", "compute-01"),
        ("hostname", "compute-01.example.internal"),
    ] {
        assert_eq!(entry.attributes[key], value, "{key}");
    }
    assert!(!entry
        .attributes
        .keys()
        .any(|key| key.starts_with("oneuptime.change.approved")));
    assert_eq!(fix.feed_line().into_string(), "OneUptime AI's compute service set --enable on compute-01.example.internal failed, and may have changed something, on its own: nobody was asked, because this cloud's fixes run it unattended. `openstack compute service set --enable compute-01.example.internal nova-compute`");
    Ok(())
}

#[test]
fn a_network_agent_is_told_by_what_was_read_of_it() -> TestResult {
    let disable = AiCommand {
        has_succeeded: false,
        ..command(&format!("openstack network agent set --disable {AGENT}"))
    };
    let change = change_of(&disable.command)?;
    // Refused before anything was sent: such an answer has no exit code and no output.
    let refused = Fix {
        exit_code: None,
        approval: Some(Approval {
            name: None,
            from: None,
            user_id: Uuid::from_u128(4),
        }),
        ..fix(&disable, &change, " \n")
    };
    let [entry] = refused.entries().try_into().map_err(|_| "one change")?;
    assert_eq!(entry.title, format!("OneUptime AI's network agent set --disable on {AGENT} did not run, and changed nothing, approved by a person"));
    assert_eq!(entry.attributes["oneuptime.change.status"], "cancelled");
    assert_eq!(entry.attributes["openstack.event.outcome"], "failed");
    assert_eq!(entry.attributes["oneuptime.cloud.actor"], "OneUptime AI");
    assert_eq!(entry.attributes["cloud.resource_id"], AGENT);
    assert!(!entry.attributes.contains_key("openstack.service"));

    let undone = AiCommand {
        has_succeeded: true,
        ..disable.clone()
    };
    let output = format!(
        "{REACH_LINE}route network agent set --disable\r\n\
         {REACH_LINE}kind changes\r\n\
         {REACH_LINE}agent {AGENT} net-01.example.internal neutron-ovs-agent\r\nDone."
    );
    let undone = Fix {
        is_rollback: true,
        ..fix(&undone, &change, &output)
    };
    let [entry] = undone.entries().try_into().map_err(|_| "one change")?;
    assert_eq!(entry.event_type, "rollback");
    assert_eq!(entry.title, "OneUptime AI rolled back with network agent set --disable on neutron-ovs-agent on net-01.example.internal, approved by Jane Doe from Slack");
    for (key, value) in [
        ("oneuptime.ai.step", "rollback"),
        ("openstack.event.part_kind", "Service"),
        ("openstack.event.part_id", AGENT),
        ("openstack.event.part_name", "neutron-ovs-agent"),
        ("openstack.service", "neutron-ovs-agent"),
        ("openstack.host", "net-01"),
        ("hostname", "net-01.example.internal"),
    ] {
        assert_eq!(entry.attributes[key], value, "{key}");
    }
    assert_eq!(undone.feed_line().into_string(), format!("OneUptime AI rolled back with network agent set --disable, approved by Jane Doe from Slack. `openstack network agent set --disable {AGENT}`"));
    Ok(())
}
