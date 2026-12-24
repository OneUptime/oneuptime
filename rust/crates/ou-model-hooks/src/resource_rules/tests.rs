use super::*;
use ou_db_pg::find_column;

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// Every kind is a table of this server's, with the rules, owners and columns a run reads.
#[test]
fn every_kind_is_a_table_with_its_rules_and_owners() {
    assert_eq!(RULED_RESOURCES.len(), 31);
    for kind in RULED_RESOURCES {
        let resources = find_table(kind.table);
        assert!(resources.is_some(), "{}", kind.table);
        for column in kind.record_columns() {
            let has = resources.and_then(|table| find_column(table, column));
            assert!(has.is_some(), "{}.{column}", kind.table);
        }
        for action in [ResourceRuleAction::AddLabels, ResourceRuleAction::AddOwners] {
            let rule_table = kind.rule_table(action);
            let rules = find_table(&rule_table);
            let expected = action == ResourceRuleAction::AddOwners || kind.has_label_rules;
            assert_eq!(rules.is_some(), expected, "{rule_table}");
            let Some(rules) = rules else {
                continue;
            };
            let found = resource_rule_of(&rule_table).map(|(of, does)| (of.table, does));
            assert_eq!(found, Some((kind.table, action)), "{rule_table}");
            for column in kind.rule_columns() {
                let has = find_column(rules, column);
                assert!(has.is_some(), "{rule_table}.{column}");
            }
            let lists: &[&str] = match action {
                ResourceRuleAction::AddLabels => &["labelsToAdd"],
                ResourceRuleAction::AddOwners => &["ownerUsers", "ownerTeams"],
            };
            for list in kind.labels.iter().chain(lists) {
                assert!(find_relation(rules, list).is_some(), "{rule_table}.{list}");
            }
        }
        for column in ["userId", "teamId"] {
            let owner_table = kind.owner_table(column);
            let owners = find_table(&owner_table);
            for owner_column in [kind.record_column, column, "isOwnerNotified"] {
                let has = owners.and_then(|table| find_column(table, owner_column));
                assert!(has.is_some(), "{owner_table}.{owner_column}");
            }
        }
        if kind.has_label_rules {
            assert!(
                resources.and_then(|t| find_relation(t, "labels")).is_some(),
                "{} labels",
                kind.table
            );
        }
        if kind.records_assignments {
            let has = resources.and_then(|table| find_column(table, "automaticAssignments"));
            assert!(has.is_some(), "{}.automaticAssignments", kind.table);
        }
        // A resource whose feed its rules write keeps one.
        assert_eq!(
            kind.owned().is_some(),
            kind.feed == Feed::Owned,
            "{} feed",
            kind.table
        );
    }
}

#[test]
fn the_rules_of_other_records_are_not_resource_rules() {
    for other in [
        "IncidentLabelRule",
        "AlertOwnerRule",
        "DataPipelineLabelRule",
        "MonitorPrivacyRule",
        "StatusPageMonitorRule",
        "HostLabel",
        "",
    ] {
        assert!(resource_rule_of(other).is_none(), "{other}");
    }
    // A kind whose name begins another's is not taken for it.
    assert_eq!(
        resource_rule_of("DockerHostOwnerRule").map(|(of, _)| of.table),
        Some("DockerHost")
    );
    assert_eq!(
        resource_rule_of("OnCallDutyPolicyScheduleLabelRule").map(|(of, _)| of.table),
        Some("OnCallDutyPolicySchedule")
    );
    assert_eq!(
        resource_rule_of("ServiceLevelObjectiveOwnerRule").map(|(of, _)| of.table),
        Some("ServiceLevelObjective")
    );
}

#[test]
fn a_cloud_tag_is_key_and_value() {
    let aws = json!([{ "Key": "env", "Value": "prod" }, { "key": "team", "value": 7 }, { "Key": "env", "Value": "dup" }]);
    assert_eq!(cloud_tag_values(Some(&aws)), vec!["env=prod", "team=7"]);
    let map = json!({ " tier ": "web", "": "nothing", "on": true });
    assert_eq!(cloud_tag_values(Some(&map)), vec!["tier=web", "on=true"]);
    assert!(cloud_tag_values(None).is_empty());
    assert!(cloud_tag_values(Some(&json!("env=prod"))).is_empty());
}

#[test]
fn a_messaging_system_is_its_value_and_its_name() {
    assert_eq!(
        messaging_system_values(Some("Kafka")),
        vec!["kafka", "Apache Kafka"]
    );
    assert_eq!(
        messaging_system_values(Some(" sqs ")),
        vec!["aws_sqs", "Amazon SQS"]
    );
    assert_eq!(messaging_system_values(Some("my_bus")), vec!["my_bus"]);
    assert_eq!(messaging_system_values(Some("My Bus!")), vec!["My Bus!"]);
    assert!(messaging_system_values(None).is_empty());
}

fn kind(table: &str) -> &'static RuledResource {
    RULED_RESOURCES
        .iter()
        .find(|kind| kind.table == table)
        .unwrap_or(&RULED_RESOURCES[0])
}

#[test]
fn a_rule_matches_by_its_labels_and_patterns() {
    let host = kind("Host");
    let web = row(json!({ "name": "web-1", "description": "", "labels": [{ "_id": "AA" }] }));
    let labelled = row(json!({ "hostLabels": [{ "_id": "aa" }, { "_id": "bb" }] }));
    assert!(matches_rule(host, &labelled, &web));
    let other_label = row(json!({ "hostLabels": [{ "_id": "cc" }] }));
    assert!(!matches_rule(host, &other_label, &web));
    let named = row(json!({ "hostNamePattern": "^WEB" }));
    assert!(matches_rule(host, &named, &web));
    // A pattern on what the host does not have matches nothing.
    let described = row(json!({ "hostDescriptionPattern": ".*" }));
    assert!(!matches_rule(host, &described, &web));
    // A rule that asks nothing matches every host.
    assert!(matches_rule(host, &row(json!({})), &web));
    // One that is no regular expression is a wildcard of the whole name.
    for (wildcard, is_it) in [("*-1", true), ("web*", true), ("*-", false)] {
        let named = row(json!({ "hostNamePattern": wildcard }));
        assert_eq!(matches_rule(host, &named, &web), is_it, "{wildcard}");
    }
    let slo = kind("ServiceLevelObjective");
    let checkout = row(json!({ "name": "checkout-api" }));
    let wildcard = row(json!({ "serviceLevelObjectiveNamePattern": "checkout-*" }));
    assert!(matches_rule(slo, &wildcard, &checkout));
}

#[test]
fn a_cloud_rule_is_for_its_product_and_its_tags() {
    let cloud = kind("CloudResource");
    let bucket = row(
        json!({ "name": "logs", "cloudResourceKind": "resource", "cloudTags": [{ "Key": "env", "Value": "prod" }] }),
    );
    let environment = row(json!({ "name": "logs", "cloudTags": { "env": "prod" } }));
    let for_resources =
        row(json!({ "cloudResourceKind": "resource", "cloudTagPattern": "^env=prod$" }));
    assert!(matches_rule(cloud, &for_resources, &bucket));
    assert!(!matches_rule(cloud, &for_resources, &environment));
    let for_both = row(json!({ "cloudTagPattern": "env=staging" }));
    assert!(!matches_rule(cloud, &for_both, &bucket));
    assert!(matches_rule(
        cloud,
        &row(json!({ "cloudTagPattern": "env" })),
        &environment
    ));
}

#[test]
fn an_open_stack_rule_on_a_project_adds_nothing_to_the_cloud() {
    let open_stack = kind("OpenStackCloud");
    let cloud = row(json!({ "name": "east" }));
    assert!(matches_rule(open_stack, &row(json!({})), &cloud));
    let scoped = row(json!({ "openStackProjectId": "p-1" }));
    assert!(!matches_rule(open_stack, &scoped, &cloud));
    let blank = row(json!({ "openStackDomainId": "  " }));
    assert!(matches_rule(open_stack, &blank, &cloud));
}

#[test]
fn a_queue_rule_reads_its_messaging_system() {
    let queues = kind("MessageQueue");
    let orders = row(json!({ "name": "orders", "messagingSystem": "sqs" }));
    assert!(matches_rule(
        queues,
        &row(json!({ "messageQueueSystemPattern": "^Amazon" })),
        &orders
    ));
    assert!(!matches_rule(
        queues,
        &row(json!({ "messageQueueSystemPattern": "kafka" })),
        &orders
    ));
}

#[test]
fn what_a_resource_s_feed_says() {
    let link = FeedMarkdown::template(&["[Host web\\-1](https://x/h)"], &[]);
    let names = ["Prod *web*".to_string()];
    let labels = [Uuid::from_u128(1), Uuid::from_u128(2)];
    let (info, more) = resource_feed_lines(&RuleDid::Labelled(&labels), &link, &names, false);
    assert_eq!(
        info.as_str(),
        "🏷️ 2 label(s) were attached to [Host web\\-1](https://x/h) by label rule."
    );
    assert_eq!(more.as_str(), "**Label rules that matched**: `Prod *web*`");
    let outcome = OwnersAdded::default();
    let (info, more) = resource_feed_lines(&RuleDid::Owned(&outcome), &link, &names, true);
    assert_eq!(
        info.as_str(),
        "👥 Owners were added to [Host web\\-1](https://x/h) by 1 owner rule."
    );
    assert_eq!(
        more.as_str(),
        "**Owner rules that matched**: **Prod \\*web\\***"
    );
    assert_eq!(
        executed_line("🏷️", "Monitor Label Rule", &names).as_str(),
        "🏷️ **Monitor Label Rule executed:** **Prod \\*web\\***"
    );
}

/// The rules applied as a resource is created are this engine's hooks' for every kind but
/// those whose own hooks apply theirs.
#[test]
fn every_kind_but_four_is_ruled_on_create_by_these_hooks() {
    let ruled: Vec<&str> = kinds_ruled_on_create().map(|kind| kind.table).collect();
    assert_eq!(
        ruled.len(),
        RULED_RESOURCES.len() - RULES_APPLIED_BY_THEIR_OWN_HOOKS.len()
    );
    for own in RULES_APPLIED_BY_THEIR_OWN_HOOKS {
        assert!(ruled_resource(own).is_some(), "{own}");
        assert!(!ruled.contains(&own), "{own}");
    }
    assert!(ruled_resource("Incident").is_none());
}

/// A resource's feed credits the rules that brought an owner who was added: several rules
/// naming one owner each, and none whose owners were all skipped or there already.
#[test]
fn the_rules_credited_are_those_that_added_an_owner() {
    let ada = row(json!({ "name": "Ada", "ownerUsers": [{ "_id": "AAA" }] }));
    let also_ada = row(
        json!({ "name": "Also Ada", "ownerUsers": [{ "_id": "aaa" }], "ownerTeams": [{ "_id": "t-2" }] }),
    );
    let team = row(json!({ "name": "Team", "ownerTeams": [{ "_id": "t-1" }] }));
    let skipped = row(json!({ "name": "Bob", "ownerUsers": [{ "_id": "bbb" }] }));
    let outcome = OwnersAdded {
        user_ids: vec!["aaa".to_string()],
        team_ids: vec!["T-1".to_string()],
        not_added: vec![OwnerNotAdded {
            column: "userId",
            id: "bbb".to_string(),
            refusal: None,
        }],
    };
    let matched = [&ada, &also_ada, &team, &skipped];
    let credited: Vec<String> = rules_that_added(&matched, &outcome)
        .into_iter()
        .map(rule_name)
        .collect();
    assert_eq!(credited, ["Ada", "Also Ada", "Team"]);
}

/// An owner is taken once from what is left to add, whatever its case.
#[test]
fn an_owner_left_to_add_is_taken_once() {
    let mut left = vec!["AAA".to_string(), "bbb".to_string()];
    assert!(take(&mut left, "aaa"));
    assert!(!take(&mut left, "aaa"));
    assert_eq!(left, ["bbb"]);
    let mut ids = vec!["a".to_string()];
    push_once(&mut ids, "a");
    push_once(&mut ids, "b");
    assert_eq!(ids, ["a", "b"]);
}

#[test]
fn an_owner_run_reports_what_it_could_do() {
    let mut outcome = OwnersAdded::default();
    assert_eq!(outcome.result(), Applied::ALREADY_APPLIED);
    outcome.not_added.push(OwnerNotAdded {
        column: "userId",
        id: "u".to_string(),
        refusal: None,
    });
    assert_eq!(outcome.result(), Applied::FAILED);
    outcome.team_ids.push("t".to_string());
    assert_eq!(outcome.result(), Applied::updated(1));
}
