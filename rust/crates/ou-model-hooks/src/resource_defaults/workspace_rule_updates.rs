//! Which updates a workspace notification rule is saved to post (Node's
//! `NotificationRuleUpdates`, and `WorkspaceNotificationRuleService` where it writes them): the
//! ones its kind of rule may choose, the ones a new on-call policy rule starts with, and the
//! ones an edit that leaves them out keeps. An update that writes several rules is held to
//! every one of them. How much of a record's description they say is checked with them.

use super::*;
use crate::created_entries::says_description;
use ou_db_pg::workspace_messaging::{DescriptionToPost, WorkspaceType};

/// The kind of rule that starts on chosen updates, not on every update.
const ON_CALL_RULE: &str = "On-Call Duty Policy";

/// What a new on-call policy rule posts unless it says: who is on call now, and when nobody is
/// (`NotificationRuleUpdates.withNewRuleUpdates`, #7971).
const NEW_ON_CALL_RULE_UPDATES: [&str; 2] = ["OnCallNow", "NobodyOnCall"];

const UPDATES_TO_POST: &str = "updatesToPost";
const MENTIONS: &str = "shouldMentionWhoIsOnCall";
const THREADS: &str = "shouldPostUpdatesInThread";
const BROADCASTS: &str = "shouldBroadcastKeyUpdatesInChannel";
const DESCRIPTION: &str = "descriptionToPost";

const RULES_DISAGREE: &str = "This edit writes one notificationRule to on-call policy rules that post different updates, and leaves updatesToPost out. Send updatesToPost with it (null for every update), or edit the rules one at a time.";

/// The updates a kind of rule may choose, as its Updates step lists them
/// (`CHOOSABLE_UPDATE_KINDS`): none for a kind that posts every update.
fn choosable_updates(kind: WorkspaceEventType) -> &'static [&'static str] {
    match kind {
        WorkspaceEventType::Incident => &[
            "ResolvedAndReopened",
            "StateChanges",
            "SeverityChanges",
            "PublicNotes",
            "PrivateNotes",
            "Owners",
            "Paging",
            "Postmortem",
            "AI",
            "Edits",
            "CustomFields",
            "Reminders",
            "Other",
        ],
        WorkspaceEventType::Alert => &[
            "ResolvedAndReopened",
            "StateChanges",
            "SeverityChanges",
            "PrivateNotes",
            "Owners",
            "Paging",
            "AI",
            "Edits",
            "CustomFields",
            "Reminders",
            "Other",
        ],
        WorkspaceEventType::IncidentEpisode => &[
            "ResolvedAndReopened",
            "StateChanges",
            "EpisodeMembers",
            "PublicNotes",
            "PrivateNotes",
            "Owners",
            "Paging",
            "Other",
        ],
        WorkspaceEventType::AlertEpisode => &[
            "ResolvedAndReopened",
            "StateChanges",
            "EpisodeMembers",
            "PrivateNotes",
            "Owners",
            "Paging",
            "Other",
        ],
        WorkspaceEventType::ScheduledMaintenance => &[
            "StateChanges",
            "PublicNotes",
            "PrivateNotes",
            "Owners",
            "Reminders",
            "Other",
        ],
        WorkspaceEventType::OnCallDutyPolicy => &[
            "OnCallNow",
            "OnCallNext",
            "NobodyOnCall",
            "Overrides",
            "PolicyChanges",
            "Owners",
        ],
        WorkspaceEventType::SecurityCase => &[
            "PriorityReached",
            "Assigned",
            "ApprovalRequested",
            "ResponseTargets",
            "AI",
        ],
        WorkspaceEventType::Monitor
        | WorkspaceEventType::SecurityHunt
        | WorkspaceEventType::ServiceLevelObjective => &[],
    }
}

/// What a rule's JSON says in one field: nothing where it leaves it out or sends null.
fn said<'a>(rule: &'a Value, field: &str) -> Option<&'a Value> {
    rule.get(field).filter(|value| !value.is_null())
}

/// What is wrong with the updates a kind of rule is saved to post
/// (`NotificationRuleUpdates.getValidationError`).
fn updates_problem(updates: &Value, event_type: WorkspaceEventType) -> Option<String> {
    let kind = event_type.as_str();
    let choosable = choosable_updates(event_type);
    if choosable.is_empty() {
        return Some(format!(
            "{kind} rules post every update: leave updatesToPost out."
        ));
    }
    let any_of = choosable.join(", ");
    let Some(updates) = updates.as_array() else {
        let every_update = if event_type == WorkspaceEventType::OnCallDutyPolicy {
            "Send null to post every update."
        } else {
            "Leave it out to post every update."
        };
        return Some(format!(
            "updatesToPost is a list of the updates the rule posts, any of: {any_of}. {every_update}"
        ));
    };
    let unknown = updates.iter().find(|update| {
        !update
            .as_str()
            .is_some_and(|update| choosable.contains(&update))
    })?;
    let shown = unknown.to_string();
    let shown = js::slice(&shown, 80);
    Some(format!(
        "updatesToPost lists {shown}, which {kind} rules cannot choose. They choose any of: {any_of}."
    ))
}

/// What is wrong with a switch a rule's JSON sets: anything but true or false, or true where
/// `why_not` says the rule cannot have it on.
fn switch_problem(
    rule: &Value,
    switch: &str,
    what_it_says: &str,
    why_not: Option<String>,
) -> Option<String> {
    match said(rule, switch)? {
        Value::Bool(true) => why_not,
        Value::Bool(false) => None,
        _ => Some(format!("{switch} is true or false: {what_it_says}")),
    }
}

/// What is wrong with how much of a record's description a kind of rule is saved to post.
fn description_problem(chosen: &Value, event_type: WorkspaceEventType) -> Option<String> {
    if !says_description(event_type) {
        let kind = event_type.as_str();
        return Some(format!(
            "{kind} rules post no description: leave {DESCRIPTION} out."
        ));
    }
    let choice = chosen.as_str().and_then(DescriptionToPost::from_value);
    let choices = DescriptionToPost::ALL.map(DescriptionToPost::as_str);
    choice.is_none().then(|| {
        format!(
            "{DESCRIPTION} is how much of a description the rule posts, one of: {}. Leave it out to post all of it.",
            choices.join(", ")
        )
    })
}

/// Refuses a rule's JSON that posts updates its kind of rule has none of, or posts them in a
/// way it cannot (`WorkspaceNotificationRuleService.assertUpdatesToPostAreValid`).
pub(super) fn check_updates_to_post(
    rule: &Value,
    event_type: WorkspaceEventType,
    workspace_type: WorkspaceType,
) -> Result<(), DbError> {
    let kind = event_type.as_str();
    let problem = said(rule, UPDATES_TO_POST)
        .and_then(|updates| updates_problem(updates, event_type))
        .or_else(|| {
            let refused = (event_type != WorkspaceEventType::OnCallDutyPolicy).then(|| {
                format!("{kind} rules do not mention who is on call: leave {MENTIONS} out. On-call policy rules can.")
            });
            let says = "whether a hand-off's line mentions the person who comes on call.";
            switch_problem(rule, MENTIONS, says, refused)
        })
        .or_else(|| {
            let refused = (!event_type.can_post_in_thread()).then(|| {
                format!("{kind} rules cannot post updates in a thread: leave {THREADS} out. Incident, alert, episode and scheduled maintenance rules can.")
            });
            let says = "whether follow-up updates are posted as replies in a thread in existing channels.";
            switch_problem(rule, THREADS, says, refused)
        })
        .or_else(|| {
            let refused = if event_type.can_post_in_thread() {
                (workspace_type != WorkspaceType::Slack).then(|| {
                    let workspace = workspace_type.as_str();
                    format!("{workspace} rules cannot mirror thread replies to the channel: leave {BROADCASTS} out. Slack rules can.")
                })
            } else {
                Some(format!("{kind} rules cannot broadcast threaded updates in the channel: leave {BROADCASTS} out. Incident, alert, episode and scheduled maintenance rules can."))
            };
            let says = "whether key updates and on-call alarms posted in a thread are also shown in the channel.";
            switch_problem(rule, BROADCASTS, says, refused)
        })
        .or_else(|| description_problem(said(rule, DESCRIPTION)?, event_type));
    problem.map_or(Ok(()), |problem| Err(DbError::BadData(problem)))
}

/// Whether a write's JSON leaves out which updates the rules post, null being every update, and
/// the kind of rule it sends could have some to keep.
fn leaves_updates_out(data: &PgRow) -> bool {
    let sent_kind = extract_str(data.get("eventType"));
    sent_kind.is_none_or(|kind| kind == ON_CALL_RULE)
        && data
            .get("notificationRule")
            .and_then(Value::as_object)
            .is_some_and(|rule| !rule.contains_key(UPDATES_TO_POST))
}

/// Gives a new on-call policy rule the updates it starts with. A list it was sent is kept, and
/// so is null, which asks for every update.
pub(super) fn start_on_key_updates(data: &mut PgRow) {
    let is_on_call_rule = extract_str(data.get("eventType")).as_deref() == Some(ON_CALL_RULE);
    if let Some(Value::Object(rule)) = data.get_mut("notificationRule").filter(|_| is_on_call_rule)
    {
        rule.entry(UPDATES_TO_POST)
            .or_insert_with(|| json!(NEW_ON_CALL_RULE_UPDATES));
    }
}

/// The updates one rule goes on posting when an edit leaves them out: its own, or, where the
/// edit makes it an on-call policy rule, the ones a new one starts with. `None` writes the JSON
/// as it was sent, which posts every update (`NotificationRuleUpdates.withKeptUpdates`).
fn kept_updates(stored: &PgRow, sent_kind: Option<&str>) -> Option<Value> {
    let stored_kind = extract_str(stored.get("eventType"));
    if sent_kind.or(stored_kind.as_deref()) != Some(ON_CALL_RULE) {
        return None;
    }
    if stored_kind.as_deref() != Some(ON_CALL_RULE) {
        return Some(json!(NEW_ON_CALL_RULE_UPDATES));
    }
    stored
        .get("notificationRule")?
        .as_object()?
        .get(UPDATES_TO_POST)
        .cloned()
}

/// Keeps what the `rules` an edit writes post where its JSON leaves that out: Terraform writes
/// a rule's JSON as its configuration has it, and a rule made quiet would post every update at
/// its first change. One JSON is written to them all, so rules that post different updates are
/// edited with them, or one at a time.
pub(super) fn keep_updates_left_out(data: &mut PgRow, rules: &[PgRow]) -> Result<(), DbError> {
    if !leaves_updates_out(data) {
        return Ok(());
    }
    let sent_kind = extract_str(data.get("eventType"));
    let kept: Vec<Option<Value>> = rules
        .iter()
        .map(|rule| kept_updates(rule, sent_kind.as_deref()))
        .collect();
    // The updates each posts, in whatever order its list has them: `None` is every one.
    let posted = |updates: &Option<Value>| -> Option<Vec<String>> {
        let mut updates: Vec<String> = updates
            .as_ref()?
            .as_array()?
            .iter()
            .map(Value::to_string)
            .collect();
        updates.sort();
        Some(updates)
    };
    let Some(first) = kept.first() else {
        return Ok(());
    };
    if kept.iter().any(|updates| posted(updates) != posted(first)) {
        return Err(DbError::BadData(RULES_DISAGREE.to_string()));
    }
    if let (Some(updates), Some(Value::Object(rule))) =
        (first.clone(), data.get_mut("notificationRule"))
    {
        rule.insert(UPDATES_TO_POST.to_string(), updates);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::workspace_messaging::WorkspaceUpdateKind;

    /// What the Updates step of a rule's form offers.
    const FORM: &str = include_str!(
        "../../../../../packages/Common/Types/Workspace/NotificationRules/NotificationRuleUpdates.ts"
    );

    /// How much of a description it offers to post, and for which kinds of rule.
    const DESCRIPTIONS: &str = include_str!(
        "../../../../../packages/Common/Types/Workspace/NotificationRules/NotificationRuleDescription.ts"
    );

    /// What its form says of each.
    const DESCRIPTIONS_COPY: &str = include_str!(
        "../../../../../packages/App/FeatureSet/Dashboard/src/Components/Workspace/NotificationRuleForm/NotificationRuleDescriptionCopy.ts"
    );

    #[test]
    fn a_rule_may_choose_every_update_that_its_form_offers() -> Result<(), String> {
        let lists = FORM
            .split_once("\nconst CHOOSABLE_UPDATE_KINDS")
            .and_then(|(_, after)| after.split_once("\n};"));
        let (lists, _) = lists.ok_or("the form's lists are elsewhere")?;
        for event_type in WorkspaceEventType::ALL {
            let list = format!("[NotificationRuleEventType.{event_type:?}]: [");
            let list = lists.split_once(&list).map_or("", |(_, after)| after);
            let offered: Vec<&str> = list
                .split(']')
                .next()
                .unwrap_or_default()
                .split("NotificationRuleUpdateKind.")
                .skip(1)
                .map(|kind| kind.trim().trim_end_matches(','))
                .collect();
            assert_eq!(choosable_updates(event_type), offered, "{event_type:?}");
            let is_posted = |kind: &&str| WorkspaceUpdateKind::from_value(kind).is_some();
            assert!(offered.iter().all(is_posted), "{offered:?}");
        }
        Ok(())
    }

    #[test]
    fn a_rule_may_post_as_much_of_a_description_as_its_form_offers() -> Result<(), String> {
        let part = |start: &str, end: &str| {
            let (_, after) = DESCRIPTIONS.split_once(start)?;
            after.split_once(end).map(|(part, _)| part)
        };
        let choices = part("export enum NotificationRuleDescription {", "}");
        let choices = choices.ok_or("the form's choices are elsewhere")?;
        let choices: Vec<&str> = choices.split('"').skip(1).step_by(2).collect();
        assert_eq!(
            choices,
            DescriptionToPost::ALL.map(DescriptionToPost::as_str)
        );
        let without = part("\nconst EVENT_TYPES_WITHOUT_DESCRIPTION", "];");
        let without = without.ok_or("the kinds without a description are elsewhere")?;
        for event_type in WorkspaceEventType::ALL {
            let is_offered =
                !without.contains(&format!("NotificationRuleEventType.{event_type:?},"));
            for choice in &choices {
                let problem = description_problem(&json!(choice), event_type);
                assert_eq!(problem.is_none(), is_offered, "{event_type:?}: {problem:?}");
            }
            assert!(description_problem(&json!("full"), event_type).is_some());
        }
        Ok(())
    }

    #[test]
    fn the_first_lines_are_as_long_as_the_form_and_the_api_say() {
        let lines = ou_markdown::FIRST_LINES_MAX_COUNT;
        let characters = ou_markdown::FIRST_LINES_MAX_LENGTH;
        let said =
            format!("first {lines} lines, up to {characters} characters, with a link to the rest");
        assert!(DESCRIPTIONS_COPY.contains(&said), "{said}");
        let api = find_table("WorkspaceNotificationRule")
            .and_then(|table| table.find_column("notificationRule"))
            .and_then(|column| column.description);
        assert!(api.is_some_and(|api| api.contains(&said)), "{api:?}");
    }
}
