//! Who is paged: the on-call policies and their escalation, who is on call now, and the pages that
//! were sent (`Common/Server/Utils/AI/Toolbox/OnCallTools.ts`).

use std::collections::{BTreeSet, HashMap};

use ou_db_pg::PgRow;
use ou_sandbox::js::value::number_to_js_string;
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};

use super::args::Args;
use super::citation::{window_words, CitationTarget};
use super::error::ToolError;
use super::read::{between, moment_text, natural_names, number, object, plain, text, Page, Reader};
use super::serialize::{serialize_rows, Row, Serialized, HIDE_ALL};
use super::ToolOutput;
use crate::caller::js_trim;

const NO_ONE_ON_CALL: &str = "No one is on call";
const SCHEDULE_NOT_ACCESSIBLE: &str = "Schedule not accessible (no read access or deleted)";

/// Whom a rule that pages the next in a schedule's rotation pages: never the person on call.
const NEXT_IN_ROTATION: &str =
    "next in rotation: the person after whoever is on call, passing over anyone away";

/// An archived policy pages no one: said before what it would do.
const ARCHIVED_NOTE: &str = "This on-call policy is archived, so it pages no one: incidents and alerts that list it notify nobody through it. Unarchive it to use it again.";

/// The kind of run that only tries a policy out: it is about nothing that happened.
const TEST_PAGE: &str = "Test Page";

/// A stored status that people read by another word (`getOnCallPageStatusLabel`).
const PASSED_ON: &str = "Passed On";

/// Shown for a page with no rows for the signed-in caller when falling back to `UserOnCallLog`
/// (`#14936`): never say "No individual notifications recorded", which implies nobody was paged.
const NO_OWN_NOTIFICATIONS: &str = "No notifications recorded for your account";

/// Prepended when a signed-in caller cannot read `OnCallDutyPolicyExecutionLogTimeline` and falls
/// back to their own `UserOnCallLog` rows (`#14936`).
const OWN_NOTIFICATIONS_ONLY_NOTE: &str = "Only your own notifications are shown because this credential cannot read On-Call Policy Execution Log Timeline; notifications sent to other people are not included.\n";

/// Prepended when a caller cannot read `OnCallDutyPolicyExecutionLogTimeline` and has no user
/// session for `UserOnCallLog`, so the `notified` column is omitted rather than refusing the tool
/// (`#14936`).
const NOTIFIED_OMITTED_NOTE: &str = "Who was notified is omitted because this credential cannot read On-Call Policy Execution Log Timeline.\n";

fn value_of(record: &PgRow, key: &str) -> Value {
    plain(record, key).cloned().unwrap_or(Value::Null)
}

/// What `key` says of the level a run is on: nothing while it has begun none, for which an older
/// version of this server wrote place 0.
fn of_its_level(run: &PgRow, key: &str) -> Value {
    let value = value_of(run, key);
    if value == json!(0) && value_of(run, "lastExecutedEscalationRuleId").is_null() {
        return Value::Null;
    }
    value
}

fn related<'a>(record: &'a PgRow, relation: &str) -> Option<&'a Map<String, Value>> {
    record.get(relation).and_then(Value::as_object)
}

/// A person by their name, or their ID when they have none.
fn name_of(record: &PgRow, relation: &str) -> Option<String> {
    let person = related(record, relation)?;
    text(person, "name")
        .map(|name| js_trim(&name).to_owned())
        .filter(|name| !name.is_empty())
        .or_else(|| text(person, "_id"))
}

fn related_text(record: &PgRow, relation: &str, key: &str) -> Option<String> {
    related(record, relation).and_then(|related| text(related, key))
}

/// The rules of some policies, in their order, and whom each pages.
#[derive(Default)]
struct Escalation {
    rules: Vec<PgRow>,
    users: Vec<PgRow>,
    teams: Vec<PgRow>,
    schedules: Vec<PgRow>,
}

/// What names the rule a user, team or schedule is paged by.
const RULE_KEY: &str = "onCallDutyPolicyEscalationRuleId";

impl Escalation {
    /// The rules of the policies `policy_ids`, as the caller reads them (`fetchEscalationData`).
    async fn of(read: Reader<'_>, policy_ids: &[String]) -> Result<Self, ToolError> {
        if policy_ids.is_empty() {
            return Ok(Self::default());
        }
        let query = json!({ "onCallDutyPolicyId": { "_type": "Includes", "value": policy_ids } });
        let page = Page::first(LIMIT_PER_PROJECT);
        let named = json!({ "_id": true, "name": true });
        let (rules, users, teams, schedules) = futures::join!(
            read.records(
                "OnCallDutyPolicyEscalationRule",
                query.clone(),
                json!({
                    "_id": true, "name": true, "order": true, "escalateAfterInMinutes": true,
                    "onCallDutyPolicyId": true,
                }),
                json!({ "order": "ASC" }),
                page,
            ),
            read.records(
                "OnCallDutyPolicyEscalationRuleUser",
                query.clone(),
                json!({ "_id": true, RULE_KEY: true, "user": named }),
                json!({}),
                page,
            ),
            read.records(
                "OnCallDutyPolicyEscalationRuleTeam",
                query.clone(),
                json!({ "_id": true, RULE_KEY: true, "team": named }),
                json!({}),
                page,
            ),
            read.records(
                "OnCallDutyPolicyEscalationRuleSchedule",
                query.clone(),
                json!({
                    "_id": true, RULE_KEY: true, "onCallDutyPolicyScheduleId": true,
                    "pageNextInRotation": true, "onCallDutyPolicySchedule": named,
                }),
                json!({}),
                page,
            ),
        );
        Ok(Self {
            rules: rules?,
            users: users?,
            teams: teams?,
            schedules: schedules?,
        })
    }

    /// The rules of the policy `policy_id`, in order.
    fn rules_of<'a>(&'a self, policy_id: &'a str) -> impl Iterator<Item = &'a PgRow> {
        self.rules.iter().filter(move |rule| {
            text(rule, "onCallDutyPolicyId").is_some_and(|id| same(&id, policy_id))
        })
    }

    /// Whom the rules of a policy page, rule by rule (`formatEscalationChain`).
    fn chain(&self, policy_id: &str) -> String {
        let rules: Vec<String> = self
            .rules_of(policy_id)
            .map(|rule| {
                let of_rule = |links: &'_ [PgRow], name: &dyn Fn(&PgRow) -> String| {
                    let names: Vec<String> = linked(links, rule).map(name).collect();
                    (!names.is_empty()).then(|| names.join(", "))
                };
                let targets: Vec<String> = [
                    ("users", of_rule(&self.users, &user_named)),
                    ("teams", of_rule(&self.teams, &team_named)),
                    ("schedules", of_rule(&self.schedules, &schedule_named)),
                ]
                .into_iter()
                .filter_map(|(kind, names)| Some(format!("{kind} [{}]", names?)))
                .collect();
                let targets = match targets.is_empty() {
                    true => "no targets".to_owned(),
                    false => targets.join(", "),
                };
                let escalates = number(rule, "escalateAfterInMinutes")
                    .filter(|minutes| *minutes != 0.0)
                    .map_or_else(String::new, |minutes| {
                        format!(" (escalates after {}m)", number_to_js_string(minutes))
                    });
                format!(
                    "{}. {}: {targets}{escalates}",
                    order_of(rule),
                    text(rule, "name").unwrap_or_else(|| "Unnamed rule".to_owned()),
                )
            })
            .collect();
        match rules.is_empty() {
            true => "No escalation rules configured".to_owned(),
            false => rules.join(" | "),
        }
    }
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The links of `rule` among `links`.
fn linked<'a>(links: &'a [PgRow], rule: &'a PgRow) -> impl Iterator<Item = &'a PgRow> {
    let id = text(rule, "_id").unwrap_or_default();
    links
        .iter()
        .filter(move |link| text(link, RULE_KEY).is_some_and(|rule| same(&rule, &id)))
}

/// A rule's place in its policy's order; `?` when it has none.
fn order_of(rule: &PgRow) -> String {
    number(rule, "order").map_or_else(|| "?".to_owned(), number_to_js_string)
}

fn user_named(link: &PgRow) -> String {
    name_of(link, "user").unwrap_or_else(|| "Unknown user".to_owned())
}

fn team_named(link: &PgRow) -> String {
    related_text(link, "team", "name").unwrap_or_else(|| "Unknown team".to_owned())
}

fn pages_next(link: &PgRow) -> bool {
    plain(link, "pageNextInRotation").and_then(Value::as_bool) == Some(true)
}

fn schedule_named(link: &PgRow) -> String {
    let name = related_text(link, "onCallDutyPolicySchedule", "name")
        .unwrap_or_else(|| "Unknown schedule".to_owned());
    match pages_next(link) {
        true => format!("{name} ({NEXT_IN_ROTATION})"),
        false => name,
    }
}

/// `Showing rows 11–20 of 34 total.`, when there are more than the page holds.
fn paged(skip: u32, shown: usize, total: u64) -> Option<String> {
    (shown > 0 && total > shown as u64).then(|| {
        format!(
            "Showing rows {}\u{2013}{} of {total} total. Pass skip to page further.\n",
            skip + 1,
            skip as usize + shown
        )
    })
}

fn page_of(args: &Args<'_>) -> Page {
    Page {
        limit: u32::try_from(args.number("limit", 10, 1, 25)).unwrap_or(10),
        skip: u32::try_from(args.number("skip", 0, 0, 500)).unwrap_or(0),
    }
}

/// `query_on_call_policies`: the policies that page people, with whom each rule pages, or one in
/// full. An archived one pages no one, so no list names it.
pub(super) async fn query_on_call_policies(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    if let Some(id) = args.string("onCallPolicyId") {
        return one_policy(read, id).await;
    }
    let page = page_of(&args);
    let query = json!({ "isArchived": false });
    let total = read
        .count("OnCallDutyPolicy", object(query.clone()))
        .await?;
    let policies = read
        .records(
            "OnCallDutyPolicy",
            query,
            json!({ "_id": true, "name": true, "description": true }),
            json!({ "name": "ASC" }),
            page,
        )
        .await?;
    let ids: Vec<String> = policies
        .iter()
        .filter_map(|policy| text(policy, "_id"))
        .collect();
    let escalation = Escalation::of(read, &ids).await?;
    let rows: Vec<Row> = policies
        .iter()
        .map(|policy| {
            let id = text(policy, "_id").unwrap_or_default();
            vec![
                ("id", json!(id)),
                ("name", value_of(policy, "name")),
                ("description", value_of(policy, "description")),
                ("escalationChain", json!(escalation.chain(&id))),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    let label = match paged(page.skip, rows.len(), total) {
        Some(which) => {
            result.text = format!("{which}{}", result.text);
            format!("On-call policies ({} of {total})", rows.len())
        }
        None => format!("On-call policies ({} found)", rows.len()),
    };
    Ok(ToolOutput::of(
        result,
        label,
        CitationTarget::page("OnCallPolicies"),
    ))
}

fn policy_page(id: &str) -> CitationTarget {
    CitationTarget::page("OnCallPolicyView").with("onCallDutyPolicyId", id)
}

async fn one_policy(read: Reader<'_>, id: &str) -> Result<ToolOutput, ToolError> {
    let policy = read
        .records(
            "OnCallDutyPolicy",
            json!({ "_id": id }),
            json!({
                "_id": true, "name": true, "description": true,
                "repeatPolicyIfNoOneAcknowledges": true,
                "repeatPolicyIfNoOneAcknowledgesNoOfTimes": true, "isArchived": true,
                "labels": { "name": true },
            }),
            json!({}),
            Page::first(1),
        )
        .await?
        .into_iter()
        .next();
    let mut rows: Vec<Row> = Vec::new();
    let mut is_archived = false;
    if let Some(policy) = &policy {
        let escalation = Escalation::of(read, &[id.to_owned()]).await?;
        is_archived = plain(policy, "isArchived").and_then(Value::as_bool) == Some(true);
        rows.push(vec![
            ("id", value_of(policy, "_id")),
            ("name", value_of(policy, "name")),
            ("description", value_of(policy, "description")),
            ("labels", json!(natural_names(policy, "labels"))),
            (
                "repeatsIfNoOneAcknowledges",
                value_of(policy, "repeatPolicyIfNoOneAcknowledges"),
            ),
            (
                "repeatCount",
                value_of(policy, "repeatPolicyIfNoOneAcknowledgesNoOfTimes"),
            ),
            (
                "escalationRuleCount",
                json!(escalation.rules_of(id).count()),
            ),
            ("escalationChain", json!(escalation.chain(id))),
            ("archived", json!(is_archived.then_some(true))),
        ]);
    }
    let mut result = serialize_rows(&rows, HIDE_ALL);
    if is_archived {
        result.text = format!("{ARCHIVED_NOTE}\n{}", result.text);
    }
    let name = policy
        .as_ref()
        .and_then(|policy| text(policy, "name"))
        .unwrap_or_else(|| id.to_owned());
    Ok(ToolOutput::of(
        result,
        format!("On-call policy '{name}'"),
        policy_page(id),
    ))
}

/// A schedule's roster, as the worker keeps it: who is on call, since when, and who is next, with
/// the overrides of every policy it is shared by.
fn roster() -> Value {
    json!({
        "_id": true, "name": true,
        "currentUserOnRoster": { "_id": true, "name": true },
        "nextUserOnRoster": { "_id": true, "name": true },
        "rosterStartAt": true, "rosterHandoffAt": true, "rosterNextStartAt": true,
    })
}

/// Who is on call in `schedule` now, as the row of what names it.
fn schedule_row(schedule: &PgRow, source: String) -> Row {
    let on_call = name_of(schedule, "currentUserOnRoster");
    vec![
        ("scheduleId", value_of(schedule, "_id")),
        ("source", json!(source)),
        (
            "onCallNow",
            json!(on_call.unwrap_or_else(|| NO_ONE_ON_CALL.to_owned())),
        ),
        (
            "onCallUserId",
            json!(related_text(schedule, "currentUserOnRoster", "_id")),
        ),
        ("onCallSince", moment_text(schedule, "rosterStartAt")),
        ("handsOffAt", moment_text(schedule, "rosterHandoffAt")),
        ("nextUp", json!(name_of(schedule, "nextUserOnRoster"))),
        ("nextStartsAt", moment_text(schedule, "rosterNextStartAt")),
    ]
}

fn own_row(schedule: &PgRow) -> Row {
    let name = text(schedule, "name").unwrap_or_default();
    schedule_row(schedule, format!("Schedule '{name}'"))
}

/// `3 responders`: whoever is named in the rows, each once, and neither nobody nor a schedule the
/// caller does not read.
fn responders(rows: &[Row]) -> String {
    let field = |row: &Row, key: &str| {
        row.iter()
            .find(|(name, _)| *name == key)
            .and_then(|(_, value)| value.as_str())
            .map(str::to_owned)
    };
    let people: BTreeSet<String> = rows
        .iter()
        .filter_map(|row| {
            field(row, "onCallUserId").or_else(|| {
                field(row, "onCallNow")
                    .filter(|who| who != NO_ONE_ON_CALL && who != SCHEDULE_NOT_ACCESSIBLE)
            })
        })
        .collect();
    match people.len() {
        1 => "1 responder".to_owned(),
        count => format!("{count} responders"),
    }
}

/// `get_on_call_status`: who is on call now, in every schedule, in one, or for a policy's rules.
pub(super) async fn get_on_call_status(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let policies = CitationTarget::page("OnCallPolicies");
    if let Some(id) = args.string("scheduleId") {
        let schedules = read
            .records(
                "OnCallDutyPolicySchedule",
                json!({ "_id": id }),
                roster(),
                json!({}),
                Page::first(1),
            )
            .await?;
        let rows: Vec<Row> = schedules.iter().map(own_row).collect();
        let name = schedules
            .first()
            .and_then(|schedule| text(schedule, "name"))
            .unwrap_or_else(|| id.to_owned());
        return Ok(ToolOutput::of(
            serialize_rows(&rows, HIDE_ALL),
            format!("On-call now: '{name}'"),
            policies,
        ));
    }
    if let Some(id) = args.string("onCallPolicyId") {
        return on_call_for_policy(read, id).await;
    }
    let limit = u32::try_from(args.number("limit", 20, 1, 50)).unwrap_or(20);
    let schedules = read
        .records(
            "OnCallDutyPolicySchedule",
            json!({}),
            roster(),
            json!({ "name": "ASC" }),
            Page::first(limit),
        )
        .await?;
    let rows: Vec<Row> = schedules.iter().map(own_row).collect();
    let label = format!("On-call now ({})", responders(&rows));
    Ok(ToolOutput::of(
        serialize_rows(&rows, HIDE_ALL),
        label,
        policies,
    ))
}

/// Whom each rule of the policy `id` would page now.
async fn on_call_for_policy(read: Reader<'_>, id: &str) -> Result<ToolOutput, ToolError> {
    let policy = read
        .records(
            "OnCallDutyPolicy",
            json!({ "_id": id }),
            json!({ "_id": true, "name": true, "isArchived": true }),
            json!({}),
            Page::first(1),
        )
        .await?
        .into_iter()
        .next();
    let Some(policy) = policy else {
        return Ok(ToolOutput::of(
            Serialized {
                text: "(no rows found) \u{2014} on-call policy not found or not accessible. Find valid ids with query_on_call_policies.".to_owned(),
                row_count: 0,
                redaction_count: 0,
                is_truncated: false,
            },
            "On-call now (policy not found)",
            CitationTarget::page("OnCallPolicies"),
        ));
    };
    let escalation = Escalation::of(read, &[id.to_owned()]).await?;
    let schedule_id = |link: &PgRow| {
        text(link, "onCallDutyPolicyScheduleId")
            .or_else(|| related_text(link, "onCallDutyPolicySchedule", "_id"))
            .map(|id| id.to_lowercase())
    };
    let ids: BTreeSet<String> = escalation
        .schedules
        .iter()
        .filter_map(schedule_id)
        .collect();
    let schedules: HashMap<String, PgRow> = match ids.is_empty() {
        true => HashMap::new(),
        // As many as are named: one left out would be said not to be the caller's to read.
        false => read
            .records(
                "OnCallDutyPolicySchedule",
                json!({ "_id": { "_type": "Includes", "value": ids } }),
                roster(),
                json!({ "name": "ASC" }),
                Page::first(u32::try_from(ids.len()).unwrap_or(u32::MAX)),
            )
            .await?
            .into_iter()
            .filter_map(|schedule| Some((text(&schedule, "_id")?.to_lowercase(), schedule)))
            .collect(),
    };

    let mut rows: Vec<Row> = Vec::new();
    for rule in escalation.rules_of(id) {
        let order = order_of(rule);
        rows.extend(linked(&escalation.users, rule).map(|link| {
            vec![
                (
                    "source",
                    json!(format!("Rule {order} \u{2014} direct responder")),
                ),
                ("onCallNow", json!(user_named(link))),
                ("onCallUserId", json!(related_text(link, "user", "_id"))),
                ("note", json!("Paged whenever this rule fires")),
            ]
        }));
        rows.extend(linked(&escalation.teams, rule).map(|link| {
            let team = team_named(link);
            vec![
                (
                    "source",
                    json!(format!("Rule {order} \u{2014} team '{team}'")),
                ),
                ("onCallNow", json!(format!("All members of '{team}'"))),
                (
                    "note",
                    json!("Every team member is paged when this rule fires"),
                ),
            ]
        }));
        rows.extend(linked(&escalation.schedules, rule).map(|link| {
            let id = schedule_id(link).unwrap_or_default();
            let Some(schedule) = schedules.get(&id) else {
                let name = related_text(link, "onCallDutyPolicySchedule", "name").unwrap_or(id);
                return vec![
                    (
                        "source",
                        json!(format!("Rule {order} \u{2014} schedule '{name}'")),
                    ),
                    ("onCallNow", json!(SCHEDULE_NOT_ACCESSIBLE)),
                ];
            };
            let name = text(schedule, "name").unwrap_or_default();
            if !pages_next(link) {
                return schedule_row(schedule, format!("Rule {order} \u{2014} schedule '{name}'"));
            }
            // The one after whoever is on call, and never them.
            let after = match name_of(schedule, "currentUserOnRoster") {
                Some(on_call) => format!("The person after {on_call} in the rotation"),
                None => NO_ONE_ON_CALL.to_owned(),
            };
            vec![
                ("scheduleId", value_of(schedule, "_id")),
                (
                    "source",
                    json!(format!(
                        "Rule {order} \u{2014} next in rotation of schedule '{name}'"
                    )),
                ),
                ("onCallNow", json!(after)),
                ("note", json!(format!("Pages the {NEXT_IN_ROTATION}"))),
            ]
        }));
    }
    let mut result = serialize_rows(&rows, HIDE_ALL);
    if plain(&policy, "isArchived").and_then(Value::as_bool) == Some(true) {
        result.text = format!("{ARCHIVED_NOTE}\n{}", result.text);
    }
    let name = text(&policy, "name").unwrap_or_else(|| id.to_owned());
    let label = format!("On-call now for '{name}' ({})", responders(&rows));
    Ok(ToolOutput::of(result, label, policy_page(id)))
}

/// What started a page: the incident or alert it is about, or whoever paged.
fn trigger_of(log: &PgRow) -> Option<String> {
    let title = |record: &Map<String, Value>| {
        js_trim(&text(record, "title").unwrap_or_default()).to_owned()
    };
    if let Some(incident) = related(log, "triggeredByIncident") {
        let number = number(incident, "incidentNumber")
            .filter(|number| *number != 0.0)
            .map_or_else(String::new, |number| {
                format!(" #{}", number_to_js_string(number))
            });
        return Some(format!("Incident{number}: {}", title(incident)));
    }
    if let Some(alert) = related(log, "triggeredByAlert") {
        return Some(format!("Alert: {}", title(alert)));
    }
    related(log, "triggeredByUser")?;
    Some(format!(
        "Manually triggered by {}",
        name_of(log, "triggeredByUser").unwrap_or_else(|| "a user".to_owned())
    ))
}

/// `query_on_call_pages`: the pages sent in a window, who was told, and whether anyone
/// acknowledged. A page that only tried a policy out is none.
pub(super) async fn query_on_call_pages(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let window = args.time_range(24, 90)?;
    let page = page_of(&args);
    let policy_id = args.string("onCallPolicyId");
    let mut query = Map::from_iter([
        ("createdAt".to_owned(), between(window.start, window.end)),
        (
            "userNotificationEventType".to_owned(),
            json!({ "_type": "NotEqual", "value": TEST_PAGE }),
        ),
    ]);
    for (column, id) in [
        ("onCallDutyPolicyId", policy_id),
        ("triggeredByIncidentId", args.string("incidentId")),
        ("triggeredByAlertId", args.string("alertId")),
    ] {
        if let Some(id) = id {
            query.insert(column.to_owned(), json!(id));
        }
    }
    let total = read
        .count("OnCallDutyPolicyExecutionLog", query.clone())
        .await?;
    let person = json!({ "_id": true, "name": true });
    let logs = read
        .records(
            "OnCallDutyPolicyExecutionLog",
            Value::Object(query),
            json!({
                "_id": true, "createdAt": true, "status": true, "statusMessage": true,
                "aiHoldOutcome": true, "lastExecutedEscalationRuleOrder": true,
                "acknowledgedAt": true,
                "onCallDutyPolicyId": true, "triggeredByWorkflowName": true,
                "onCallDutyPolicy": { "_id": true, "name": true },
                "lastExecutedEscalationRuleId": true,
                "triggeredByIncident": { "_id": true, "title": true, "incidentNumber": true },
                "triggeredByAlert": { "_id": true, "title": true },
                "triggeredByUser": person, "acknowledgedByUser": person,
            }),
            json!({ "createdAt": "DESC" }),
            page,
        )
        .await?;

    // Whom each page told, and how it went for them (`#14936`):
    // 1. Prefer `OnCallDutyPolicyExecutionLogTimeline` (readable by both API keys and signed-in
    //    members under their normal on-call/project/label permissions, showing everyone reached).
    // 2. If the caller cannot read that timeline, fall back to `UserOnCallLog` for a signed-in
    //    person (with an explicit note that only their own notifications are shown), or omit the
    //    `notified` column with an explanation when neither is readable (such as an API key with
    //    only `ReadProjectOnCallDutyPolicyExecutionLog`), instead of refusing the whole tool.
    enum NotifiedSource {
        Timeline(Vec<PgRow>),
        OwnOnly(Vec<PgRow>),
        Omitted,
    }
    let ids: Vec<String> = logs.iter().filter_map(|log| text(log, "_id")).collect();
    let notified_source = if ids.is_empty() {
        NotifiedSource::Timeline(Vec::new())
    } else {
        match read
            .records(
                "OnCallDutyPolicyExecutionLogTimeline",
                json!({ "onCallDutyPolicyExecutionLogId": { "_type": "Includes", "value": &ids } }),
                json!({
                    "_id": true, "onCallDutyPolicyExecutionLogId": true, "status": true,
                    "statusMessage": true, "isAcknowledged": true, "acknowledgedAt": true,
                    "alertSentToUser": &person,
                }),
                json!({ "createdAt": "ASC" }),
                Page::first(LIMIT_PER_PROJECT),
            )
            .await
        {
            Ok(steps) => NotifiedSource::Timeline(steps),
            Err(err) if err.is_not_allowed() => match read
                .records(
                    "UserOnCallLog",
                    json!({ "onCallDutyPolicyExecutionLogId": { "_type": "Includes", "value": &ids } }),
                    json!({
                        "_id": true, "onCallDutyPolicyExecutionLogId": true, "status": true,
                        "statusMessage": true, "acknowledgedAt": true, "user": &person,
                    }),
                    json!({ "createdAt": "ASC" }),
                    Page::first(LIMIT_PER_PROJECT),
                )
                .await
            {
                Ok(own) => NotifiedSource::OwnOnly(own),
                Err(user_err) if user_err.is_not_allowed() => NotifiedSource::Omitted,
                Err(user_err) => return Err(user_err),
            },
            Err(err) => return Err(err),
        }
    };
    let rows: Vec<Row> = logs
        .iter()
        .map(|log| {
            let id = text(log, "_id").unwrap_or_default();
            let notified_value: Option<Value> = match &notified_source {
                NotifiedSource::Timeline(steps) => {
                    let entries: Vec<String> = steps
                        .iter()
                        .filter(|step| {
                            text(step, "onCallDutyPolicyExecutionLogId")
                                .is_some_and(|of| same(&of, &id))
                                && related(step, "alertSentToUser").is_some()
                        })
                        .map(|step| {
                            let status = match text(step, "status") {
                                Some(status) if status == PASSED_ON => "Escalated".to_owned(),
                                Some(status) => status,
                                None => "Unknown".to_owned(),
                            };
                            let acknowledged = match plain(step, "acknowledgedAt").is_some()
                                || plain(step, "isAcknowledged") == Some(&Value::Bool(true))
                            {
                                true => " (acknowledged)",
                                false => "",
                            };
                            let name = name_of(step, "alertSentToUser")
                                .unwrap_or_else(|| "Unknown user".to_owned());
                            format!("{name}: {status}{acknowledged}")
                        })
                        .collect();
                    Some(match entries.is_empty() {
                        true => json!("No individual notifications recorded"),
                        false => json!(entries.join(", ")),
                    })
                }
                NotifiedSource::OwnOnly(told) => {
                    let entries: Vec<String> = told
                        .iter()
                        .filter(|person| {
                            text(person, "onCallDutyPolicyExecutionLogId")
                                .is_some_and(|of| same(&of, &id))
                        })
                        .map(|person| {
                            let status = match text(person, "status") {
                                Some(status) if status == PASSED_ON => "Escalated".to_owned(),
                                Some(status) => status,
                                None => "Unknown".to_owned(),
                            };
                            let acknowledged = match plain(person, "acknowledgedAt") {
                                Some(_) => " (acknowledged)",
                                None => "",
                            };
                            format!("{}: {status}{acknowledged}", user_named(person))
                        })
                        .collect();
                    Some(match entries.is_empty() {
                        true => json!(NO_OWN_NOTIFICATIONS),
                        false => json!(entries.join(", ")),
                    })
                }
                NotifiedSource::Omitted => None,
            };
            // A page with no policy behind it, from a workflow or a chat.
            let is_direct = text(log, "onCallDutyPolicyId").is_none()
                && related(log, "onCallDutyPolicy").is_none();
            let started_by = match text(log, "triggeredByWorkflowName") {
                Some(workflow) => Some(format!("Workflow: {workflow}")),
                None => related(log, "triggeredByUser")
                    .filter(|_| is_direct)
                    .map(|_| {
                        format!(
                            "Person: {}",
                            name_of(log, "triggeredByUser").unwrap_or_else(|| "a user".to_owned())
                        )
                    }),
            };
            let mut row = vec![
                ("id", json!(id)),
                ("triggeredAt", moment_text(log, "createdAt")),
                (
                    "policy",
                    json!(related_text(log, "onCallDutyPolicy", "name").or_else(|| {
                        is_direct.then(|| "Direct page (no on-call policy)".to_owned())
                    })),
                ),
                (
                    "policyId",
                    json!(related_text(log, "onCallDutyPolicy", "_id")),
                ),
                ("trigger", json!(trigger_of(log))),
                ("startedBy", json!(started_by)),
                ("status", value_of(log, "status")),
                ("statusMessage", value_of(log, "statusMessage")),
                // How it ended when OneUptime AI held the page to look into it first.
                ("aiHoldOutcome", value_of(log, "aiHoldOutcome")),
                (
                    "escalatedToRuleOrder",
                    of_its_level(log, "lastExecutedEscalationRuleOrder"),
                ),
                ("acknowledgedBy", json!(name_of(log, "acknowledgedByUser"))),
                ("acknowledgedAt", moment_text(log, "acknowledgedAt")),
            ];
            if let Some(notified) = notified_value {
                row.push(("notified", notified));
            }
            row
        })
        .collect();

    let mut result = serialize_rows(&rows, HIDE_ALL);
    match notified_source {
        NotifiedSource::Timeline(_) => {}
        NotifiedSource::OwnOnly(_) => {
            result.text = format!("{OWN_NOTIFICATIONS_ONLY_NOTE}{}", result.text);
        }
        NotifiedSource::Omitted => {
            result.text = format!("{NOTIFIED_OMITTED_NOTE}{}", result.text);
        }
    }
    let when = match args.string("endTime") {
        // The last hours are those before now, and no others.
        Some(_) => window_words(window.start, window.end),
        // Hours for a short window, days for one of whole days.
        None => {
            let length = (window.end - window.start).num_milliseconds() as f64 / 3_600_000.0;
            match (length + 0.5).floor().max(1.0) as i64 {
                hours if hours >= 48 && hours % 24 == 0 => format!("last {}d", hours / 24),
                hours => format!("last {hours}h"),
            }
        }
    };
    let label = match paged(page.skip, rows.len(), total) {
        Some(which) => {
            result.text = format!("{which}{}", result.text);
            format!("On-call pages, {when} ({} of {total})", rows.len())
        }
        None => format!("On-call pages, {when} ({} found)", rows.len()),
    };
    Ok(ToolOutput::of(
        result,
        label,
        match policy_id {
            Some(id) => policy_page(id),
            None => CitationTarget::page("OnCallPolicies"),
        },
    ))
}
