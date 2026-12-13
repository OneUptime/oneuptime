//! Which workspace notification rules match an event, and the channel actions they plan
//! (conditions as Node's `NotificationRuleConditionMatch.doesConditionMatch` reads them).

use chrono::{DateTime, Utc};
use ou_notifications::rules::{
    does_condition_match, does_condition_value_match, ConditionField, ConditionType,
    ConditionValue, FilterMatchMode, RestrictionTimesJson, RuleCondition, RuleError,
    WorkspaceEventContext, WorkspaceEventKind, WorkspaceNotificationRule,
    WorkspaceNotificationRuleEngine, WorkspacePlatform, WorkspaceResourceType,
};
use serde_json::json;
use std::collections::HashMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// An action's platform, channel, channel to create and the rules behind it.
type PlannedAction<'a> = (
    WorkspacePlatform,
    Option<&'a str>,
    Option<&'a str>,
    Vec<String>,
);

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

fn matches(record: &[&str], condition: ConditionType, filter: &[&str]) -> bool {
    does_condition_match(&strings(record), condition, &strings(filter))
}

/// Incident 42 of `project-1` was created at noon UTC, with no labels.
fn incident_created() -> Result<WorkspaceEventContext, chrono::ParseError> {
    let occurred_at: DateTime<Utc> = "2026-01-05T12:00:00Z".parse()?;
    Ok(WorkspaceEventContext {
        project_id: "project-1".to_owned(),
        resource_type: WorkspaceResourceType::Incident,
        resource_id: "Inc-42".to_owned(),
        event_kind: WorkspaceEventKind::Created,
        occurred_at,
        title: "API down".to_owned(),
        description: "Disk full on db-1".to_owned(),
        severity_id: Some("sev-critical".to_owned()),
        state_id: Some("state-open".to_owned()),
        label_ids: Vec::new(),
        monitor_ids: Vec::new(),
        on_call_policy_ids: Vec::new(),
        is_private: true,
        existing_threads: HashMap::new(),
    })
}

/// A rule of `project-1` posting every created incident to channel `C1` on `platform`.
fn rule(id: &str, platform: WorkspacePlatform) -> WorkspaceNotificationRule {
    WorkspaceNotificationRule {
        id: id.to_owned(),
        project_id: "project-1".to_owned(),
        platform,
        resource_type: WorkspaceResourceType::Incident,
        enabled_events: vec![WorkspaceEventKind::Created],
        match_mode: FilterMatchMode::All,
        conditions: Vec::new(),
        target_channel_ids: strings(&["C1"]),
        create_new_channel: false,
        new_channel_prefix: None,
        post_updates_in_thread: false,
        restriction_times: None,
    }
}

fn condition(field: ConditionField, condition: ConditionType, values: &[&str]) -> RuleCondition {
    RuleCondition {
        field,
        condition,
        values: strings(values),
    }
}

/// On call 09:00 to 17:00 UTC each day.
fn working_hours() -> RestrictionTimesJson {
    RestrictionTimesJson(json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Daily",
            "dayRestrictionTimes": {
                "startTime": "2026-01-01T09:00:00Z",
                "endTime": "2026-01-01T17:00:00Z"
            }
        }
    }))
}

#[test]
fn a_blank_value_equals_a_blank_condition_and_no_word() {
    assert!(matches(&[""], ConditionType::EqualTo, &[""]));
    assert!(!matches(&[""], ConditionType::EqualTo, &["a"]));
}

/// One text, as Node's rules hold a title or a severity's id.
fn text(value: &str) -> Option<ConditionValue> {
    Some(ConditionValue::Text(value.to_owned()))
}

/// A list of texts, as Node's rules hold label ids.
fn list(values: &[&str]) -> Option<ConditionValue> {
    Some(ConditionValue::List(strings(values)))
}

fn holds(
    value: Option<ConditionValue>,
    condition: ConditionType,
    filter: Option<ConditionValue>,
) -> bool {
    does_condition_value_match(value.as_ref(), condition, filter.as_ref())
}

#[test]
fn a_record_without_a_severity_meets_no_condition() {
    // Node's doesConditionMatch holds nothing of a missing value.
    for condition in [
        ConditionType::EqualTo,
        ConditionType::GreaterThan,
        ConditionType::NotEqualTo,
        ConditionType::IsEmpty,
        ConditionType::IsNotEmpty,
    ] {
        assert!(
            !holds(None, condition, list(&["sev-critical"])),
            "{condition:?}"
        );
    }
}

#[test]
fn not_equal_to_holds_unless_every_value_is_one_of_the_conditions() {
    assert!(!holds(
        text("sev-critical"),
        ConditionType::NotEqualTo,
        text("sev-critical")
    ));
    assert!(holds(
        text("sev-minor"),
        ConditionType::NotEqualTo,
        text("sev-critical")
    ));
    assert!(!holds(
        list(&["label-a", "label-b"]),
        ConditionType::NotEqualTo,
        list(&["label-a", "label-b", "label-c"])
    ));
    assert!(holds(
        list(&["label-a", "label-z"]),
        ConditionType::NotEqualTo,
        list(&["label-a", "label-b"])
    ));
    // A text is never equal to a list.
    assert!(holds(
        text("label-a"),
        ConditionType::NotEqualTo,
        list(&["label-a"])
    ));
}

#[test]
fn two_numbers_compare_as_numbers() {
    assert!(matches(&["10"], ConditionType::GreaterThan, &["9"]));
    assert!(matches(&["7"], ConditionType::EqualTo, &["07"]));
    assert!(matches(
        &["2.5"],
        ConditionType::LessThanOrEqualTo,
        &["2.50"]
    ));
    assert!(matches(&[" 7\n"], ConditionType::EqualTo, &["7"]));
}

#[test]
fn anything_else_compares_as_text_letter_case_included() {
    // "10" against "9a" is no comparison of numbers, and as text "1" sorts first.
    assert!(!matches(&["10"], ConditionType::GreaterThan, &["9a"]));
    assert!(matches(&["beta"], ConditionType::GreaterThan, &["alpha"]));
    assert!(matches(&["alpha"], ConditionType::LessThan, &["beta"]));
    assert!(!matches(&["beta"], ConditionType::LessThan, &["alpha"]));
    assert!(matches(
        &["beta"],
        ConditionType::GreaterThanOrEqualTo,
        &["beta"]
    ));
    assert!(!matches(
        &["alpha"],
        ConditionType::GreaterThanOrEqualTo,
        &["beta"]
    ));
    assert!(matches(
        &["alpha"],
        ConditionType::LessThanOrEqualTo,
        &["alpha"]
    ));
    assert!(!matches(
        &["beta"],
        ConditionType::LessThanOrEqualTo,
        &["alpha"]
    ));
    assert!(matches(&["Zebra"], ConditionType::LessThan, &["apple"]));
}

#[test]
fn a_comparison_holds_for_every_value_against_every_condition_value() {
    assert!(matches(
        &["5", "6"],
        ConditionType::GreaterThan,
        &["1", "4"]
    ));
    assert!(!matches(&["5", "3"], ConditionType::GreaterThan, &["4"]));
}

#[test]
fn a_blank_value_is_the_number_zero_as_node_reads_it() {
    // Node's `Number("")` is 0: a blank description equals 0, and is above -1.
    assert!(matches(&[""], ConditionType::EqualTo, &["0"]));
    assert!(matches(&["   "], ConditionType::GreaterThan, &["-1"]));
    assert!(!matches(&["-5"], ConditionType::GreaterThan, &[""]));
}

#[test]
fn infinity_is_a_number_as_node_reads_it() {
    assert!(matches(
        &["+Infinity"],
        ConditionType::EqualTo,
        &["Infinity"]
    ));
    assert!(matches(&["1e400"], ConditionType::EqualTo, &["Infinity"]));
    assert!(matches(
        &["-Infinity"],
        ConditionType::LessThan,
        &["-1e308"]
    ));
}

#[test]
fn spellings_node_does_not_read_as_numbers_compare_as_text() {
    assert!(!matches(&["inf"], ConditionType::EqualTo, &["Infinity"]));
    assert!(!matches(&["-infinity"], ConditionType::LessThan, &["-1"]));
    assert!(matches(&["NaN"], ConditionType::EqualTo, &["NaN"]));
}

#[test]
fn hexadecimal_octal_and_binary_integers_are_numbers_as_node_reads_them() {
    assert!(matches(&["0x10"], ConditionType::EqualTo, &["16"]));
    assert!(matches(&["0XfF"], ConditionType::EqualTo, &["255"]));
    assert!(matches(&["0o17"], ConditionType::EqualTo, &["15"]));
    assert!(matches(&["0B101"], ConditionType::GreaterThan, &["4"]));
    // Signed, without digits or with a digit of another base, they are text.
    assert!(!matches(&["-0x10"], ConditionType::EqualTo, &["-16"]));
    assert!(!matches(&["0x"], ConditionType::EqualTo, &["0"]));
    assert!(!matches(&["0b12"], ConditionType::GreaterThan, &["1"]));
}

#[test]
fn white_space_around_a_number_is_javascripts() {
    // A byte order mark is white space to JavaScript; a next-line character is not.
    assert!(matches(&["\u{feff}7"], ConditionType::EqualTo, &["7"]));
    assert!(!matches(&["\u{85}7"], ConditionType::EqualTo, &["7"]));
}

#[test]
fn not_contains_holds_when_no_value_holds_a_condition_value() {
    assert!(matches(
        &["API down"],
        ConditionType::NotContains,
        &["db", "disk"]
    ));
    assert!(!matches(
        &["API down"],
        ConditionType::NotContains,
        &["db", "API"]
    ));
}

#[test]
fn a_value_is_empty_when_blank_and_a_missing_one_is_neither() {
    assert!(holds(text(""), ConditionType::IsEmpty, list(&[])));
    assert!(holds(list(&[]), ConditionType::IsEmpty, list(&[])));
    assert!(!holds(list(&[""]), ConditionType::IsEmpty, list(&[])));
    assert!(!holds(text("Disk full"), ConditionType::IsEmpty, list(&[])));
    assert!(!holds(text(""), ConditionType::IsNotEmpty, list(&[])));
    assert!(!holds(None, ConditionType::IsEmpty, list(&[])));
    assert!(!holds(None, ConditionType::IsNotEmpty, list(&[])));
}

#[test]
fn a_rule_of_another_project_resource_or_event_never_matches() -> TestResult {
    let ctx = incident_created()?;
    let other_project = WorkspaceNotificationRule {
        project_id: "project-2".to_owned(),
        ..rule("r1", WorkspacePlatform::Slack)
    };
    assert!(!WorkspaceNotificationRuleEngine::matches_rule(
        &other_project,
        &ctx
    )?);
    let alerts = WorkspaceNotificationRule {
        resource_type: WorkspaceResourceType::Alert,
        ..rule("r1", WorkspacePlatform::Slack)
    };
    assert!(!WorkspaceNotificationRuleEngine::matches_rule(
        &alerts, &ctx
    )?);
    let notes_only = WorkspaceNotificationRule {
        enabled_events: vec![WorkspaceEventKind::NotePosted],
        ..rule("r1", WorkspacePlatform::Slack)
    };
    assert!(!WorkspaceNotificationRuleEngine::matches_rule(
        &notes_only,
        &ctx
    )?);
    assert!(WorkspaceNotificationRuleEngine::matches_rule(
        &rule("r1", WorkspacePlatform::Slack),
        &ctx
    )?);
    Ok(())
}

#[test]
fn a_rule_with_hours_matches_only_inside_them() -> TestResult {
    let during = incident_created()?;
    let rule = WorkspaceNotificationRule {
        restriction_times: Some(working_hours()),
        ..rule("r1", WorkspacePlatform::Slack)
    };
    assert!(WorkspaceNotificationRuleEngine::matches_rule(
        &rule, &during
    )?);
    let before = WorkspaceEventContext {
        occurred_at: "2026-01-05T08:59:59Z".parse()?,
        ..during
    };
    assert!(!WorkspaceNotificationRuleEngine::matches_rule(
        &rule, &before
    )?);
    Ok(())
}

#[test]
fn a_rule_whose_hours_cannot_be_read_fails_rather_than_guesses() -> TestResult {
    let ctx = incident_created()?;
    let unreadable = WorkspaceNotificationRule {
        restriction_times: Some(RestrictionTimesJson(json!({
            "_type": "RestrictionTimes",
            "value": { "restrictionType": "Sometimes" }
        }))),
        ..rule("r1", WorkspacePlatform::Slack)
    };
    assert!(matches!(
        WorkspaceNotificationRuleEngine::matches_rule(&unreadable, &ctx),
        Err(RuleError::Validation(_))
    ));
    assert!(matches!(
        WorkspaceNotificationRuleEngine::plan_actions(&[unreadable], &ctx),
        Err(RuleError::Validation(_))
    ));
    Ok(())
}

#[test]
fn any_matches_when_one_condition_does_and_all_when_every_one_does() -> TestResult {
    let ctx = incident_created()?;
    let conditions = vec![
        condition(ConditionField::Title, ConditionType::Contains, &["db"]),
        condition(
            ConditionField::Description,
            ConditionType::StartsWith,
            &["Disk full"],
        ),
    ];
    let any = WorkspaceNotificationRule {
        match_mode: FilterMatchMode::Any,
        conditions: conditions.clone(),
        ..rule("r1", WorkspacePlatform::Slack)
    };
    assert!(WorkspaceNotificationRuleEngine::matches_rule(&any, &ctx)?);
    let all = WorkspaceNotificationRule {
        match_mode: FilterMatchMode::All,
        conditions,
        ..rule("r1", WorkspacePlatform::Slack)
    };
    assert!(!WorkspaceNotificationRuleEngine::matches_rule(&all, &ctx)?);
    let neither = WorkspaceNotificationRule {
        match_mode: FilterMatchMode::Any,
        conditions: vec![condition(
            ConditionField::Description,
            ConditionType::EndsWith,
            &["db-2"],
        )],
        ..rule("r1", WorkspacePlatform::Slack)
    };
    assert!(!WorkspaceNotificationRuleEngine::matches_rule(
        &neither, &ctx
    )?);
    Ok(())
}

#[test]
fn conditions_read_the_state_and_whether_the_record_is_private() -> TestResult {
    let ctx = incident_created()?;
    let rule = WorkspaceNotificationRule {
        conditions: vec![
            condition(
                ConditionField::StateId,
                ConditionType::EqualTo,
                &["state-open"],
            ),
            condition(ConditionField::IsPrivate, ConditionType::True, &[]),
        ],
        ..rule("r1", WorkspacePlatform::Slack)
    };
    assert!(WorkspaceNotificationRuleEngine::matches_rule(&rule, &ctx)?);
    let public = WorkspaceEventContext {
        is_private: false,
        ..ctx
    };
    assert!(!WorkspaceNotificationRuleEngine::matches_rule(
        &rule, &public
    )?);
    let public_only = WorkspaceNotificationRule {
        conditions: vec![condition(
            ConditionField::IsPrivate,
            ConditionType::False,
            &[],
        )],
        ..rule
    };
    assert!(WorkspaceNotificationRuleEngine::matches_rule(
        &public_only,
        &public
    )?);
    Ok(())
}

#[test]
fn actions_go_to_slack_then_microsoft_teams_then_mattermost() -> TestResult {
    let ctx = incident_created()?;
    let rules = [
        WorkspaceNotificationRule {
            create_new_channel: true,
            new_channel_prefix: Some("  ".to_owned()),
            ..rule("r-mattermost", WorkspacePlatform::Mattermost)
        },
        WorkspaceNotificationRule {
            create_new_channel: true,
            new_channel_prefix: Some("Inc".to_owned()),
            ..rule("r-teams", WorkspacePlatform::MicrosoftTeams)
        },
        rule("r-slack", WorkspacePlatform::Slack),
    ];
    let actions = WorkspaceNotificationRuleEngine::plan_actions(&rules, &ctx)?;
    let planned: Vec<PlannedAction> = actions
        .iter()
        .map(|a| {
            (
                a.platform,
                a.channel_id.as_deref(),
                a.create_channel_name.as_deref(),
                a.matched_rule_ids.clone(),
            )
        })
        .collect();
    assert_eq!(
        planned,
        vec![
            (
                WorkspacePlatform::Slack,
                Some("C1"),
                None,
                strings(&["r-slack"])
            ),
            (
                WorkspacePlatform::MicrosoftTeams,
                Some("C1"),
                None,
                strings(&["r-teams"])
            ),
            (
                WorkspacePlatform::Mattermost,
                Some("C1"),
                None,
                strings(&["r-mattermost"])
            ),
            // New channels are named in lower case, `oneuptime` when no prefix is set.
            (
                WorkspacePlatform::MicrosoftTeams,
                None,
                Some("inc-inc-42"),
                strings(&["r-teams"])
            ),
            (
                WorkspacePlatform::Mattermost,
                None,
                Some("oneuptime-inc-42"),
                strings(&["r-mattermost"])
            ),
        ]
    );
    Ok(())
}
