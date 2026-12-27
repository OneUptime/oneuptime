//! Who is paged: the on-call policies and their escalation, who is on call now, and the pages that
//! were sent (`Common/Server/Utils/AI/Toolbox/OnCallTools.ts`).

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use ou_ai::read_widgets::{Column, ReadCard, ReadWidget, Shown};
use ou_ai::setup_actions::words::{
    json_text, list, plain_name, term, term_in_sentence, text as said, PluralTemplate, Sentence,
    SentenceValue,
};
use ou_db_pg::PgRow;
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};

use super::args::Args;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{between, moment_text, natural_names, number, object, plain, text, Page, Reader};
use super::serialize::{serialize_rows, Row, Serialized, HIDE_ALL};
use super::shown::{counted, field, figure, window as ends_of};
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
        // A row saved without a person, team or schedule pages nobody.
        let naming = |column: &str| {
            let mut query = query.clone();
            query[column] = json!({ "_type": "NotNull" });
            query
        };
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
                naming("userId"),
                json!({ "_id": true, RULE_KEY: true, "user": named }),
                json!({}),
                page,
            ),
            read.records(
                "OnCallDutyPolicyEscalationRuleTeam",
                naming("teamId"),
                json!({ "_id": true, RULE_KEY: true, "team": named }),
                json!({}),
                page,
            ),
            read.records(
                "OnCallDutyPolicyEscalationRuleSchedule",
                naming("onCallDutyPolicyScheduleId"),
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

    /// Whom a rule pages, by kind and name, and when it escalates (`getEscalationRuleWords`).
    fn rule_words(&self, rule: &PgRow) -> Sentence {
        let of_rule = |links: &[PgRow], name: &dyn Fn(&PgRow) -> Sentence| {
            let names: Vec<Sentence> = linked(links, rule).map(name).collect();
            (!names.is_empty()).then(|| vec![("names", list(names))])
        };
        let users = of_rule(&self.users, &|link| plain_name(&user_named(link)));
        let teams = of_rule(&self.teams, &|link| plain_name(&team_named(link)));
        let schedules = of_rule(&self.schedules, &|link| {
            let name = schedule_named(link);
            match pages_next(link) {
                true => Sentence::of(
                    "{{name}} (next in rotation: the person after whoever is on call, passing over anyone away)",
                    vec![("name", said(name))],
                ),
                false => plain_name(&name),
            }
        });
        let targets: Vec<Sentence> = [
            users.map(|names| Sentence::of("users [{{names}}]", names)),
            teams.map(|names| Sentence::of("teams [{{names}}]", names)),
            schedules.map(|names| Sentence::of("schedules [{{names}}]", names)),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut values = vec![
            ("order", order_of(rule)),
            (
                "name",
                text(rule, "name").map_or_else(|| term("Unnamed rule"), said),
            ),
            (
                "targets",
                match targets.is_empty() {
                    true => term("no targets"),
                    false => list(targets),
                },
            ),
        ];
        match escalates_after(rule) {
            Some(minutes) => {
                values.push(("minutes", figure(minutes)));
                Sentence::of(
                    "{{order}}. {{name}}: {{targets}} (escalates after {{minutes}}m)",
                    values,
                )
            }
            None => Sentence::of("{{order}}. {{name}}: {{targets}}", values),
        }
    }

    /// Whom the rules of a policy page, rule by rule, as a model reads it
    /// (`formatEscalationChain`).
    fn chain(&self, policy_id: &str) -> String {
        let rules: Vec<String> = self
            .rules_of(policy_id)
            .map(|rule| self.rule_words(rule).english())
            .collect();
        match rules.is_empty() {
            true => "No escalation rules configured".to_owned(),
            false => rules.join(" | "),
        }
    }

    /// The same as a table's cell (`getEscalationChainCell`).
    fn chain_cell(&self, policy_id: &str) -> Sentence {
        let rules: Vec<Sentence> = self
            .rules_of(policy_id)
            .map(|rule| self.rule_words(rule))
            .collect();
        match rules.is_empty() {
            true => Sentence::plain("No escalation rules configured"),
            false => Sentence::of("{{name}}", vec![("name", list(rules))]),
        }
    }

    /// A rule as its policy's card says it: "Rule 2 — Database team", and whom it pages.
    fn rule_fact(&self, rule: &PgRow) -> (Shown, Shown) {
        let order = ("order", order_of(rule));
        let label = match text(rule, "name") {
            Some(name) => Sentence::of(
                "Rule {{order}} — {{name}}",
                vec![order, ("name", said(name))],
            ),
            None => Sentence::of("Rule {{order}}", vec![order]),
        };
        let by_name = |kind: &'static str, name: String| {
            Sentence::of(
                "{{kind}} {{name}}",
                vec![("kind", term_in_sentence(kind)), ("name", json_text(&name))],
            )
        };
        let mut targets: Vec<Sentence> = Vec::new();
        targets.extend(linked(&self.users, rule).map(|link| by_name("user", user_named(link))));
        targets.extend(linked(&self.teams, rule).map(|link| by_name("team", team_named(link))));
        targets.extend(linked(&self.schedules, rule).map(|link| {
            let name = schedule_named(link);
            let name = match pages_next(link) {
                true => format!("{name} ({NEXT_IN_ROTATION})"),
                false => name,
            };
            by_name("on-call schedule", name)
        }));
        let pages = match (targets.is_empty(), escalates_after(rule)) {
            (true, None) => Sentence::plain("Pages no one"),
            (true, Some(minutes)) => Sentence::counting(
                PluralTemplate {
                    one: "Pages no one, then escalates after {{count}} minute",
                    other: "Pages no one, then escalates after {{count}} minutes",
                },
                minutes,
                Vec::new(),
            ),
            (false, None) => Sentence::of("Pages {{targets}}", vec![("targets", list(targets))]),
            (false, Some(minutes)) => Sentence::counting(
                PluralTemplate {
                    one: "Pages {{targets}}, then escalates after {{count}} minute",
                    other: "Pages {{targets}}, then escalates after {{count}} minutes",
                },
                minutes,
                vec![("targets", list(targets))],
            ),
        };
        (label.into(), pages.into())
    }

    /// The card of `policy` (`getOnCallPolicyCardWords`).
    fn card(&self, policy: &PgRow, id: &str) -> ReadCard {
        let name = text(policy, "name");
        let mut facts: Vec<(Shown, Shown)> = Vec::new();
        if is_archived(policy) {
            facts.push((term("Archived").into(), term("Yes - pages no one").into()));
        }
        facts.extend(self.rules_of(id).map(|rule| self.rule_fact(rule)));
        if self.rules_of(id).next().is_none() {
            facts.push((
                term("Escalation rules").into(),
                term("None configured").into(),
            ));
        }
        ReadCard {
            title: format!("On-call policy: {}", name.as_deref().unwrap_or_default())
                .trim()
                .to_owned(),
            heading: name.unwrap_or_else(|| id.to_owned()),
            kind: "On-call policy",
            line: text(policy, "description")
                .map(|words| json!(words).into())
                .into_iter()
                .collect(),
            facts,
            status_color: None,
        }
    }
}

fn is_archived(policy: &PgRow) -> bool {
    plain(policy, "isArchived").and_then(Value::as_bool) == Some(true)
}

/// How many minutes after it a rule passes the page on, when it does.
fn escalates_after(rule: &PgRow) -> Option<i64> {
    number(rule, "escalateAfterInMinutes")
        .filter(|minutes| *minutes > 0.0)
        .map(|minutes| minutes as i64)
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
fn order_of(rule: &PgRow) -> SentenceValue {
    number(rule, "order").map_or_else(|| said("?"), |order| figure(order as i64))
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
    related_text(link, "onCallDutyPolicySchedule", "name")
        .unwrap_or_else(|| "Unknown schedule".to_owned())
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
    let count = ("count", figure(rows.len()));
    let table = (!rows.is_empty()).then(|| {
        let cells = rows
            .iter()
            .zip(&policies)
            .map(|(row, policy)| {
                let id = text(policy, "_id").unwrap_or_default();
                vec![
                    field(row, "name").into(),
                    field(row, "description").into(),
                    escalation.chain_cell(&id).into(),
                ]
            })
            .collect();
        let columns = [
            Column::text("name", "Policy"),
            Column::text("description", "Description"),
            Column::text("escalationChain", "Escalation chain"),
        ];
        let title = Sentence::of("On-call policies ({{count}})", vec![count.clone()]);
        ReadWidget::table(&title, &columns, cells)
    });
    let mut result = serialize_rows(&rows, HIDE_ALL);
    let label = match paged(page.skip, rows.len(), total) {
        Some(which) => {
            result.text = format!("{which}{}", result.text);
            Sentence::of(
                "On-call policies ({{count}} of {{total}})",
                vec![count, ("total", figure(total))],
            )
        }
        None => Sentence::of("On-call policies ({{count}} found)", vec![count]),
    };
    Ok(ToolOutput::of(result, label, CitationTarget::page("OnCallPolicies")).showing(table))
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
    let mut card = None;
    if let Some(policy) = &policy {
        let escalation = Escalation::of(read, &[id.to_owned()]).await?;
        card = Some(escalation.card(policy, id));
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
            ("archived", json!(is_archived(policy).then_some(true))),
        ]);
    }
    let mut result = serialize_rows(&rows, HIDE_ALL);
    if policy.as_ref().is_some_and(is_archived) {
        result.text = format!("{ARCHIVED_NOTE}\n{}", result.text);
    }
    let name = policy
        .as_ref()
        .and_then(|policy| text(policy, "name"))
        .unwrap_or_else(|| id.to_owned());
    Ok(ToolOutput::of(
        result,
        Sentence::of("On-call policy '{{policy}}'", vec![("policy", said(name))]),
        policy_page(id),
    )
    .showing(card.map(ReadWidget::from)))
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

/// Whom a schedule or a rule pages now: what names it and who that is, as the Dashboard says
/// them, and the row a model reads.
struct PagedNow {
    source: Sentence,
    on_call: Shown,
    row: Row,
}

impl PagedNow {
    fn new(
        schedule_id: Option<Value>,
        source: Sentence,
        on_call: impl Into<Shown>,
        more: Row,
    ) -> Self {
        let on_call = on_call.into();
        let mut row: Row = Vec::new();
        row.extend(schedule_id.map(|id| ("scheduleId", id)));
        row.push(("source", json!(source.english())));
        row.push(("onCallNow", on_call.english()));
        row.extend(more);
        Self {
            source,
            on_call,
            row,
        }
    }

    /// Who is on call in `schedule` now, which `source` names.
    fn of_schedule(schedule: &PgRow, source: Sentence) -> Self {
        let on_call = match name_of(schedule, "currentUserOnRoster") {
            Some(name) => json!(name).into(),
            None => Shown::from(Sentence::plain(NO_ONE_ON_CALL)),
        };
        Self::new(
            Some(value_of(schedule, "_id")),
            source,
            on_call,
            vec![
                (
                    "onCallUserId",
                    json!(related_text(schedule, "currentUserOnRoster", "_id")),
                ),
                ("onCallSince", moment_text(schedule, "rosterStartAt")),
                ("handsOffAt", moment_text(schedule, "rosterHandoffAt")),
                ("nextUp", json!(name_of(schedule, "nextUserOnRoster"))),
                ("nextStartsAt", moment_text(schedule, "rosterNextStartAt")),
            ],
        )
    }

    fn of_own(schedule: &PgRow) -> Self {
        let name = text(schedule, "name").unwrap_or_default();
        let source = Sentence::of("Schedule '{{name}}'", vec![("name", said(name))]);
        Self::of_schedule(schedule, source)
    }

    fn rows(all: &[Self]) -> Vec<Row> {
        all.iter().map(|paged| paged.row.clone()).collect()
    }

    /// The table of them all, when there are any.
    fn table(all: Vec<Self>, title: &Sentence) -> Option<ReadWidget> {
        let columns = [
            Column::text("source", "Schedule / rule"),
            Column::text("onCallNow", "On call now"),
            Column::date("onCallSince", "Since"),
            Column::date("handsOffAt", "Hands off"),
            Column::text("nextUp", "Next up"),
            Column::date("nextStartsAt", "Next starts"),
        ];
        (!all.is_empty()).then(|| {
            let cells = all
                .into_iter()
                .map(|paged| {
                    let mut cells = vec![paged.source.into(), paged.on_call];
                    let roster = ["onCallSince", "handsOffAt", "nextUp", "nextStartsAt"];
                    cells.extend(roster.map(|key| Shown::Data(field(&paged.row, key))));
                    cells
                })
                .collect();
            ReadWidget::table(title, &columns, cells)
        })
    }

    /// `3 responders`: whoever is named among them, each once, and neither nobody nor a schedule
    /// the caller does not read.
    fn responders(all: &[Self]) -> SentenceValue {
        let told = |row: &Row, key: &str| field(row, key).as_str().map(str::to_owned);
        let people: BTreeSet<String> = all
            .iter()
            .filter_map(|paged| {
                told(&paged.row, "onCallUserId").or_else(|| {
                    told(&paged.row, "onCallNow")
                        .filter(|who| who != NO_ONE_ON_CALL && who != SCHEDULE_NOT_ACCESSIBLE)
                })
            })
            .collect();
        let responders = PluralTemplate {
            one: "{{count}} responder",
            other: "{{count}} responders",
        };
        counted(responders, people.len())
    }
}

/// The card of a schedule (`getOnCallScheduleCardWords`): who is on call in it, since when, and
/// who is next.
fn schedule_card(schedule: &PgRow, name: &str) -> ReadCard {
    let line = match name_of(schedule, "currentUserOnRoster") {
        Some(name) => Sentence::of("On call now: {{name}}", vec![("name", said(name))]),
        None => Sentence::plain(NO_ONE_ON_CALL),
    };
    let at = |label: &'static str, key: &str| -> Option<(Shown, Shown)> {
        let at = moment_text(schedule, key).as_str()?.to_owned();
        Some((term(label).into(), SentenceValue::Moment(at).into()))
    };
    let next = name_of(schedule, "nextUserOnRoster")
        .map(|name| (term("Next up").into(), json!(name).into()));
    let facts = [
        at("On call since", "rosterStartAt"),
        at("Hands off at", "rosterHandoffAt"),
        next,
        at("Next shift starts", "rosterNextStartAt"),
    ];
    ReadCard {
        title: format!("On-call schedule '{name}'"),
        heading: name.to_owned(),
        kind: "On-call schedule",
        line: vec![line.into()],
        facts: facts.into_iter().flatten().collect(),
        status_color: None,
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
        let paged: Vec<PagedNow> = schedules.iter().map(PagedNow::of_own).collect();
        let name = schedules
            .first()
            .and_then(|schedule| text(schedule, "name"))
            .unwrap_or_else(|| id.to_owned());
        let card = schedules
            .first()
            .map(|schedule| schedule_card(schedule, &name));
        return Ok(ToolOutput::of(
            serialize_rows(&PagedNow::rows(&paged), HIDE_ALL),
            Sentence::of(
                "On-call now: '{{schedule}}'",
                vec![("schedule", said(name))],
            ),
            policies,
        )
        .showing(card.map(ReadWidget::from)));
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
    let paged: Vec<PagedNow> = schedules.iter().map(PagedNow::of_own).collect();
    let label = Sentence::of(
        "On-call now ({{responders}})",
        vec![("responders", PagedNow::responders(&paged))],
    );
    let result = serialize_rows(&PagedNow::rows(&paged), HIDE_ALL);
    let title = Sentence::counting(
        PluralTemplate {
            one: "On-call now ({{count}} schedule)",
            other: "On-call now ({{count}} schedules)",
        },
        i64::try_from(paged.len()).unwrap_or(i64::MAX),
        Vec::new(),
    );
    Ok(ToolOutput::of(result, label, policies).showing(PagedNow::table(paged, &title)))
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
            Sentence::plain("On-call now (policy not found)"),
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

    let mut paged: Vec<PagedNow> = Vec::new();
    for rule in escalation.rules_of(id) {
        let order = ("order", order_of(rule));
        let named = |key: &'static str, name: &str| vec![order.clone(), (key, said(name))];
        paged.extend(linked(&escalation.users, rule).map(|link| {
            PagedNow::new(
                None,
                Sentence::of("Rule {{order}} — direct responder", vec![order.clone()]),
                json!(user_named(link)),
                vec![
                    ("onCallUserId", json!(related_text(link, "user", "_id"))),
                    ("note", json!("Paged whenever this rule fires")),
                ],
            )
        }));
        paged.extend(linked(&escalation.teams, rule).map(|link| {
            let team = team_named(link);
            PagedNow::new(
                None,
                Sentence::of("Rule {{order}} — team '{{team}}'", named("team", &team)),
                Sentence::of("All members of '{{team}}'", vec![("team", said(team))]),
                vec![(
                    "note",
                    json!("Every team member is paged when this rule fires"),
                )],
            )
        }));
        paged.extend(linked(&escalation.schedules, rule).map(|link| {
            let of_rule = |name: &str| {
                Sentence::of(
                    "Rule {{order}} — schedule '{{schedule}}'",
                    named("schedule", name),
                )
            };
            let id = schedule_id(link).unwrap_or_default();
            let Some(schedule) = schedules.get(&id) else {
                let name = related_text(link, "onCallDutyPolicySchedule", "name").unwrap_or(id);
                let unread = Sentence::plain(SCHEDULE_NOT_ACCESSIBLE);
                return PagedNow::new(None, of_rule(&name), unread, Vec::new());
            };
            let name = text(schedule, "name").unwrap_or_default();
            if !pages_next(link) {
                return PagedNow::of_schedule(schedule, of_rule(&name));
            }
            // The one after whoever is on call, and never them.
            let after = match name_of(schedule, "currentUserOnRoster") {
                Some(on_call) => Sentence::of(
                    "The person after {{name}} in the rotation",
                    vec![("name", said(on_call))],
                ),
                None => Sentence::plain(NO_ONE_ON_CALL),
            };
            PagedNow::new(
                Some(value_of(schedule, "_id")),
                Sentence::of(
                    "Rule {{order}} — next in rotation of schedule '{{schedule}}'",
                    named("schedule", &name),
                ),
                after,
                vec![("note", json!(format!("Pages the {NEXT_IN_ROTATION}")))],
            )
        }));
    }
    let mut result = serialize_rows(&PagedNow::rows(&paged), HIDE_ALL);
    let line = match is_archived(&policy) {
        true => {
            result.text = format!("{ARCHIVED_NOTE}\n{}", result.text);
            Sentence::plain(ARCHIVED_NOTE)
        }
        false => Sentence::plain("Who each escalation rule pages, in order"),
    };
    let title = match text(&policy, "name") {
        Some(name) => Sentence::of("On-call now: {{policy}}", vec![("policy", said(name))]),
        None => Sentence::plain("On-call now"),
    };
    let name = text(&policy, "name").unwrap_or_else(|| id.to_owned());
    let label = Sentence::of(
        "On-call now for '{{policy}}' ({{responders}})",
        vec![
            ("policy", said(name)),
            ("responders", PagedNow::responders(&paged)),
        ],
    );
    let table = PagedNow::table(paged, &title).map(|table| table.saying(&line));
    Ok(ToolOutput::of(result, label, policy_page(id)).showing(table))
}

/// What started a page: the incident or alert it is about, or whoever paged.
fn trigger_of(log: &PgRow) -> Option<Sentence> {
    let title = |record: &Map<String, Value>| {
        js_trim(&text(record, "title").unwrap_or_default()).to_owned()
    };
    if let Some(incident) = related(log, "triggeredByIncident") {
        let title = ("title", said(title(incident)));
        let number = text(incident, "incidentNumber").filter(|number| number != "0");
        return Some(match number {
            Some(number) => Sentence::of(
                "Incident {{number}}: {{title}}",
                vec![("number", said(format!("#{number}"))), title],
            ),
            None => Sentence::of("Incident: {{title}}", vec![title]),
        });
    }
    if let Some(alert) = related(log, "triggeredByAlert") {
        return Some(Sentence::of(
            "Alert: {{title}}",
            vec![("title", said(title(alert)))],
        ));
    }
    related(log, "triggeredByUser")?;
    let name = name_of(log, "triggeredByUser").unwrap_or_else(|| "a user".to_owned());
    Some(Sentence::of(
        "Manually triggered by {{name}}",
        vec![("name", said(name))],
    ))
}

/// How a page can stand, and how it can have gone for one person, as the Dashboard names them
/// (`AI_READ_ON_CALL_PAGE_STATUSES`, `AI_READ_NOTIFICATION_STATUSES`).
const PAGE_STATUSES: [&str; 7] = [
    "Waiting",
    "Scheduled",
    "Started",
    "Executing",
    "Execution Completed",
    "Execution Completed - No One Notified",
    "Error",
];
const NOTIFICATION_STATUSES: [&str; 7] = [
    "Scheduled",
    "Started",
    "Executing",
    "Completed",
    "Error",
    "Escalated",
    "Already Paged",
];

/// Whom the pages listed told, by the column that names the person: everybody reached, only the
/// caller themselves, or nothing the caller may read.
enum Notified {
    Everybody(Vec<PgRow>),
    OwnOnly(Vec<PgRow>),
    Omitted,
}

impl Notified {
    /// Whom the pages `ids` told, and how it went for them (`#14936`):
    /// 1. Prefer `OnCallDutyPolicyExecutionLogTimeline` (readable by both API keys and signed-in
    ///    members under their normal on-call/project/label permissions, showing everyone reached).
    /// 2. If the caller cannot read that timeline, fall back to `UserOnCallLog` for a signed-in
    ///    person (with an explicit note that only their own notifications are shown), or omit the
    ///    `notified` column with an explanation when neither is readable (such as an API key with
    ///    only `ReadProjectOnCallDutyPolicyExecutionLog`), instead of refusing the whole tool.
    async fn by(read: Reader<'_>, ids: &[String]) -> Result<Self, ToolError> {
        if ids.is_empty() {
            return Ok(Self::Everybody(Vec::new()));
        }
        let person = json!({ "_id": true, "name": true });
        let of_these =
            json!({ "onCallDutyPolicyExecutionLogId": { "_type": "Includes", "value": ids } });
        let timeline = read
            .records(
                "OnCallDutyPolicyExecutionLogTimeline",
                of_these.clone(),
                json!({
                    "_id": true, "onCallDutyPolicyExecutionLogId": true, "status": true,
                    "statusMessage": true, "isAcknowledged": true, "acknowledgedAt": true,
                    "alertSentToUser": &person,
                }),
                json!({ "createdAt": "ASC" }),
                Page::first(LIMIT_PER_PROJECT),
            )
            .await;
        match timeline {
            Ok(steps) => return Ok(Self::Everybody(steps)),
            Err(error) if error.is_not_allowed() => {}
            Err(error) => return Err(error),
        }
        let own = read
            .records(
                "UserOnCallLog",
                of_these,
                json!({
                    "_id": true, "onCallDutyPolicyExecutionLogId": true, "status": true,
                    "statusMessage": true, "acknowledgedAt": true, "user": &person,
                }),
                json!({ "createdAt": "ASC" }),
                Page::first(LIMIT_PER_PROJECT),
            )
            .await;
        match own {
            Ok(own) => Ok(Self::OwnOnly(own)),
            Err(error) if error.is_not_allowed() => Ok(Self::Omitted),
            Err(error) => Err(error),
        }
    }

    /// Whom the page `id` told, and how it went for each (`getNotifiedPersonWords`).
    fn of_page(&self, id: &str) -> Option<Shown> {
        let (told, person, nobody) = match self {
            Self::Everybody(steps) => (
                steps,
                "alertSentToUser",
                Sentence::plain("No individual notifications recorded").into(),
            ),
            Self::OwnOnly(own) => (own, "user", Shown::Data(json!(NO_OWN_NOTIFICATIONS))),
            Self::Omitted => return None,
        };
        let entries: Vec<Sentence> = told
            .iter()
            .filter(|entry| {
                text(entry, "onCallDutyPolicyExecutionLogId").is_some_and(|of| same(&of, id))
                    // A step of a page's timeline can be of nobody.
                    && (person == "user" || related(entry, person).is_some())
            })
            .map(|entry| {
                let status = match text(entry, "status") {
                    Some(status) if status == PASSED_ON => "Escalated".to_owned(),
                    Some(status) => status,
                    None => "Unknown".to_owned(),
                };
                let known = NOTIFICATION_STATUSES
                    .into_iter()
                    .find(|known| *known == status);
                let name = name_of(entry, person).unwrap_or_else(|| "Unknown user".to_owned());
                let values = vec![
                    ("name", said(name)),
                    ("status", known.map_or_else(|| said(status), term)),
                ];
                let is_acknowledged = plain(entry, "acknowledgedAt").is_some()
                    || plain(entry, "isAcknowledged") == Some(&Value::Bool(true));
                Sentence::of(
                    match is_acknowledged {
                        true => "{{name}}: {{status}} (acknowledged)",
                        false => "{{name}}: {{status}}",
                    },
                    values,
                )
            })
            .collect();
        Some(match entries.is_empty() {
            true => nobody,
            false => Sentence::of("{{name}}", vec![("name", list(entries))]).into(),
        })
    }

    /// What a model is told of what it does not see.
    fn note(&self) -> &'static str {
        match self {
            Self::Everybody(_) => "",
            Self::OwnOnly(_) => OWN_NOTIFICATIONS_ONLY_NOTE,
            Self::Omitted => NOTIFIED_OMITTED_NOTE,
        }
    }
}

/// A page that was sent: the row a model reads, and its cells of the table.
fn sent_page(log: &PgRow, notified: &Notified) -> (Row, Vec<Shown>) {
    let id = text(log, "_id").unwrap_or_default();
    let told = notified.of_page(&id);
    // A page with no policy behind it, from a workflow or a chat.
    let is_direct =
        text(log, "onCallDutyPolicyId").is_none() && related(log, "onCallDutyPolicy").is_none();
    let policy: Shown = match related_text(log, "onCallDutyPolicy", "name") {
        Some(name) => json!(name).into(),
        None if is_direct => Sentence::plain("Direct page (no on-call policy)").into(),
        None => Value::Null.into(),
    };
    let trigger = trigger_of(log).map_or(Shown::Data(Value::Null), Shown::from);
    let status = value_of(log, "status");
    let known = PAGE_STATUSES
        .into_iter()
        .find(|known| status.as_str() == Some(known));
    let started_by = match text(log, "triggeredByWorkflowName") {
        Some(workflow) => Some(format!("Workflow: {workflow}")),
        None => related(log, "triggeredByUser")
            .filter(|_| is_direct)
            .map(|_| {
                let name = name_of(log, "triggeredByUser").unwrap_or_else(|| "a user".to_owned());
                format!("Person: {name}")
            }),
    };
    let mut row = vec![
        ("id", json!(id)),
        ("triggeredAt", moment_text(log, "createdAt")),
        ("policy", policy.english()),
        (
            "policyId",
            json!(related_text(log, "onCallDutyPolicy", "_id")),
        ),
        ("trigger", trigger.english()),
        ("startedBy", json!(started_by)),
        ("status", status.clone()),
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
    let mut cells = vec![
        moment_text(log, "createdAt").into(),
        policy,
        trigger,
        known.map_or(Shown::Data(status), |status| term(status).into()),
        field(&row, "acknowledgedBy").into(),
    ];
    if let Some(told) = told {
        row.push(("notified", told.english()));
        cells.push(told);
    }
    (row, cells)
}

/// How the pages of a window are named.
struct WindowName {
    values: Vec<(&'static str, SentenceValue)>,
    line: &'static str,
    found: &'static str,
    of_total: &'static str,
}

impl WindowName {
    fn of(args: &Args<'_>, start: DateTime<Utc>, end: DateTime<Utc>) -> Self {
        // The last hours are those before now, and no others.
        if args.string("endTime").is_some() {
            return Self {
                values: ends_of(start, end),
                line: "{{start}} – {{end}}",
                found: "On-call pages, {{start}} – {{end}} ({{count}} found)",
                of_total: "On-call pages, {{start}} – {{end}} ({{count}} of {{total}})",
            };
        }
        let length = (end - start).num_milliseconds() as f64 / 3_600_000.0;
        // Hours for a short window, days for one of whole days.
        match (length + 0.5).floor().max(1.0) as i64 {
            hours if hours >= 48 && hours % 24 == 0 => Self {
                values: vec![("days", figure(hours / 24))],
                line: "Policy executions and direct pages in the last {{days}}d",
                found: "On-call pages, last {{days}}d ({{count}} found)",
                of_total: "On-call pages, last {{days}}d ({{count}} of {{total}})",
            },
            hours => Self {
                values: vec![("hours", figure(hours))],
                line: "Policy executions and direct pages in the last {{hours}}h",
                found: "On-call pages, last {{hours}}h ({{count}} found)",
                of_total: "On-call pages, last {{hours}}h ({{count}} of {{total}})",
            },
        }
    }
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

    let ids: Vec<String> = logs.iter().filter_map(|log| text(log, "_id")).collect();
    let notified = Notified::by(read, &ids).await?;
    let (rows, cells): (Vec<Row>, Vec<Vec<Shown>>) =
        logs.iter().map(|log| sent_page(log, &notified)).unzip();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = format!("{}{}", notified.note(), result.text);
    let when = WindowName::of(&args, window.start, window.end);
    let table = (!rows.is_empty()).then(|| {
        let mut columns = vec![
            Column::date("triggeredAt", "Triggered"),
            Column::text("policy", "Policy"),
            Column::text("trigger", "Trigger"),
            Column::text("status", "Status"),
            Column::text("acknowledgedBy", "Acked by"),
        ];
        if !matches!(notified, Notified::Omitted) {
            columns.push(Column::text("notified", "Notified"));
        }
        let title = Sentence::of(
            "On-call pages ({{count}})",
            vec![("count", figure(rows.len()))],
        );
        ReadWidget::table(&title, &columns, cells)
            .saying(&Sentence::of(when.line, when.values.clone()))
    });
    let mut values = when.values;
    values.push(("count", figure(rows.len())));
    let label = match paged(page.skip, rows.len(), total) {
        Some(which) => {
            result.text = format!("{which}{}", result.text);
            values.push(("total", figure(total)));
            when.of_total
        }
        None => when.found,
    };
    Ok(ToolOutput::of(
        result,
        Sentence::of(label, values),
        match policy_id {
            Some(id) => policy_page(id),
            None => CitationTarget::page("OnCallPolicies"),
        },
    )
    .showing(table))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn rule_fact_formats_targets_next_in_rotation_and_escalation_minutes() {
        let escalation = Escalation {
            rules: vec![],
            users: vec![row(json!({
                (RULE_KEY): "r1",
                "user": { "name": "Ada" },
            }))],
            teams: vec![row(json!({
                (RULE_KEY): "r1",
                "team": { "name": "Database" },
            }))],
            schedules: vec![
                row(json!({
                    (RULE_KEY): "r1",
                    "pageNextInRotation": true,
                    "onCallDutyPolicySchedule": { "name": "Primary" },
                })),
                row(json!({
                    (RULE_KEY): "r2",
                    "pageNextInRotation": false,
                    "onCallDutyPolicySchedule": { "name": "Backup" },
                })),
            ],
        };

        let r1 = row(json!({
            "_id": "r1",
            "order": 1,
            "name": "First responder",
            "escalateAfterInMinutes": 1,
        }));
        let (l1, p1) = escalation.rule_fact(&r1);
        assert!(format!("{l1:?}").contains("First responder"));
        assert!(format!("{p1:?}").contains("next in rotation"));
        assert!(format!("{p1:?}").contains("minute"));

        let r2 = row(json!({ "_id": "r2", "order": 2 }));
        let (l2, p2) = escalation.rule_fact(&r2);
        assert!(format!("{l2:?}").contains("Rule"));
        assert!(format!("{p2:?}").contains("Backup"));

        let empty_escalates = row(json!({
            "_id": "r3",
            "order": 3,
            "escalateAfterInMinutes": 15,
        }));
        let (_, p3) = escalation.rule_fact(&empty_escalates);
        assert!(format!("{p3:?}").contains("Pages no one"));

        let empty_plain = row(json!({ "_id": "r4", "order": 4 }));
        let (_, p4) = escalation.rule_fact(&empty_plain);
        assert!(format!("{p4:?}").contains("Pages no one"));
    }
}
