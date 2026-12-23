//! Which updates a workspace notification rule is saved to post (Node's
//! `NotificationRuleUpdates`, and `WorkspaceNotificationRuleService` where it writes them): the
//! ones its kind of rule may choose, the ones a new on-call policy rule starts with, and the
//! ones an edit that leaves them out keeps. An update that writes several rules is held to
//! every one of them.

use super::*;

/// The kind of rule that starts on chosen updates, not on every update.
const ON_CALL_RULE: &str = "On-Call Duty Policy";

/// What a new on-call policy rule posts unless it says: who is on call now, and when nobody is
/// (`NotificationRuleUpdates.withNewRuleUpdates`, #7971).
const NEW_ON_CALL_RULE_UPDATES: [&str; 2] = ["OnCallNow", "NobodyOnCall"];

const UPDATES_TO_POST: &str = "updatesToPost";
const MENTIONS: &str = "shouldMentionWhoIsOnCall";
const THREADS: &str = "shouldPostUpdatesInThread";
const BROADCASTS: &str = "shouldBroadcastKeyUpdatesInChannel";

const RULES_DISAGREE: &str = "This edit writes one notificationRule to on-call policy rules that post different updates, and leaves updatesToPost out. Send updatesToPost with it (null for every update), or edit the rules one at a time.";

/// The updates a kind of rule may choose, as its Updates step lists them
/// (`CHOOSABLE_UPDATE_KINDS`): none for a kind that posts every update.
fn choosable_updates(event_type: Option<&str>) -> &'static [&'static str] {
    match event_type {
        Some("Incident") => &[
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
        Some("Alert") => &[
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
        Some("Incident Episode") => &[
            "ResolvedAndReopened",
            "StateChanges",
            "EpisodeMembers",
            "PublicNotes",
            "PrivateNotes",
            "Owners",
            "Paging",
            "Other",
        ],
        Some("Alert Episode") => &[
            "ResolvedAndReopened",
            "StateChanges",
            "EpisodeMembers",
            "PrivateNotes",
            "Owners",
            "Paging",
            "Other",
        ],
        Some("Scheduled Maintenance") => &[
            "StateChanges",
            "PublicNotes",
            "PrivateNotes",
            "Owners",
            "Reminders",
            "Other",
        ],
        Some(ON_CALL_RULE) => &[
            "OnCallNow",
            "OnCallNext",
            "NobodyOnCall",
            "Overrides",
            "PolicyChanges",
            "Owners",
        ],
        Some("Security Case") => &[
            "PriorityReached",
            "Assigned",
            "ApprovalRequested",
            "ResponseTargets",
            "AI",
        ],
        _ => &[],
    }
}

/// Whether a kind of rule posts a card its follow-up updates can be replies to
/// (`THREADED_UPDATES_EVENT_TYPES`).
fn can_post_in_thread(event_type: Option<&str>) -> bool {
    matches!(
        event_type,
        Some("Incident" | "Alert" | "Incident Episode" | "Alert Episode" | "Scheduled Maintenance")
    )
}

/// What a rule's JSON says in one field: nothing where it leaves it out or sends null.
fn said<'a>(rule: Option<&'a Value>, field: &str) -> Option<&'a Value> {
    rule?
        .as_object()?
        .get(field)
        .filter(|value| !value.is_null())
}

/// What is wrong with the updates a kind of rule is saved to post
/// (`NotificationRuleUpdates.getValidationError`).
fn updates_problem(updates: &Value, event_type: Option<&str>) -> Option<String> {
    let kind = event_type.unwrap_or("These");
    let choosable = choosable_updates(event_type);
    if choosable.is_empty() {
        return Some(format!(
            "{kind} rules post every update: leave updatesToPost out."
        ));
    }
    let any_of = choosable.join(", ");
    let Some(updates) = updates.as_array() else {
        let every_update = if event_type == Some(ON_CALL_RULE) {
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
    rule: Option<&Value>,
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

/// Refuses a rule's JSON that posts updates its kind of rule has none of, or posts them in a
/// way it cannot (`WorkspaceNotificationRuleService.assertUpdatesToPostAreValid`).
pub(super) fn check_updates_to_post(
    rule: Option<&Value>,
    event_type: Option<&str>,
    workspace_type: Option<&str>,
) -> Result<(), DbError> {
    let kind = event_type.unwrap_or("These");
    let problem = said(rule, UPDATES_TO_POST)
        .and_then(|updates| updates_problem(updates, event_type))
        .or_else(|| {
            let refused = (event_type != Some(ON_CALL_RULE)).then(|| {
                format!("{kind} rules do not mention who is on call: leave {MENTIONS} out. On-call policy rules can.")
            });
            let says = "whether a hand-off's line mentions the person who comes on call.";
            switch_problem(rule, MENTIONS, says, refused)
        })
        .or_else(|| {
            let refused = (!can_post_in_thread(event_type)).then(|| {
                format!("{kind} rules cannot post updates in a thread: leave {THREADS} out. Incident, alert, episode and scheduled maintenance rules can.")
            });
            let says = "whether follow-up updates are posted as replies in a thread in existing channels.";
            switch_problem(rule, THREADS, says, refused)
        })
        .or_else(|| {
            let refused = if can_post_in_thread(event_type) {
                workspace_type.filter(|workspace| *workspace != "Slack").map(|workspace| {
                    format!("{workspace} rules cannot mirror thread replies to the channel: leave {BROADCASTS} out. Slack rules can.")
                })
            } else {
                Some(format!("{kind} rules cannot broadcast threaded updates in the channel: leave {BROADCASTS} out. Incident, alert, episode and scheduled maintenance rules can."))
            };
            let says = "whether key updates and on-call alarms posted in a thread are also shown in the channel.";
            switch_problem(rule, BROADCASTS, says, refused)
        });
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

/// Whether a write's JSON says something that is judged by the kind of rule it is written to, or
/// by its workspace, without sending that too.
fn is_judged_by_the_rules_written(data: &PgRow) -> bool {
    let rule = data.get("notificationRule");
    let leaves_out = |column: &str| extract_str(data.get(column)).is_none();
    let broadcasts = said(rule, BROADCASTS).is_some();
    let says_any = broadcasts
        || [UPDATES_TO_POST, MENTIONS, THREADS]
            .iter()
            .any(|field| said(rule, field).is_some());
    (says_any && leaves_out("eventType")) || (broadcasts && leaves_out("workspaceType"))
}

/// Whether an update can only be judged, or completed, by the rules it writes.
pub(super) fn needs_the_rules_written(data: &PgRow) -> bool {
    leaves_updates_out(data) || is_judged_by_the_rules_written(data)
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

/// Refuses an update that saves a rule to post what its kind of rule cannot: the kind the
/// update sends, or else the one each of the `rules` it writes is.
pub(super) fn check_updates_written(data: &PgRow, rules: &[PgRow]) -> Result<(), DbError> {
    let rule = data.get("notificationRule");
    let sent_kind = extract_str(data.get("eventType"));
    let sent_workspace = extract_str(data.get("workspaceType"));
    if !is_judged_by_the_rules_written(data) {
        return check_updates_to_post(rule, sent_kind.as_deref(), sent_workspace.as_deref());
    }
    for stored in rules {
        let kind = sent_kind
            .clone()
            .or_else(|| extract_str(stored.get("eventType")));
        let workspace = sent_workspace
            .clone()
            .or_else(|| extract_str(stored.get("workspaceType")));
        check_updates_to_post(rule, kind.as_deref(), workspace.as_deref())?;
    }
    Ok(())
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
