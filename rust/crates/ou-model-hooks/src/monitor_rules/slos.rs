//! An SLO's monitor rules (`ServiceLevelObjectiveMonitorRuleEngineService`): a monitor belongs
//! to the SLO while at least one of its enabled rules matches it, and stops belonging when none
//! does.
//!
//! The SLO records which of its monitors its rules attached (`autoAddedMonitors`), and only
//! those are ever detached: one a person attached stays through every sync, the one that runs
//! when the last rule is deleted included. One stays too, or stays away, while its rules'
//! patterns give no answer about it ([`RuleEvaluation`]). An SLO that is off or archived is synced
//! like any other, so that it starts from the right monitors when it is turned on again.

use super::{
    candidates, filled_text, has_conditions, id_of, ids_of, records_of, row, rows, select,
    MatchedBy,
};
use crate::feed::{
    columns, create_feed_item, labelled_markdown_link, record_markdown_link, FeedItem, FeedTable,
    GRAY_500, GREEN_500,
};
use crate::rule_criteria::{self, operator};
use crate::rule_evaluation::{answered, RuleEvaluation};
use crate::rule_matching::RuleQuestions;
use crate::service_references::table_named;
use crate::{js, DashboardUrl};
use ou_db_pg::hooks::and_failed;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// The rules' table.
const RULES: &str = "ServiceLevelObjectiveMonitorRule";

/// An SLO's feed (`ServiceLevelObjectiveFeed`).
pub(super) const SLO_FEED: FeedTable = FeedTable {
    table: "ServiceLevelObjectiveFeed",
    record_column: "serviceLevelObjectiveId",
    event_type_column: "serviceLevelObjectiveFeedEventType",
};

/// The columns a rule matches a monitor by, its type besides.
pub(super) const MATCHED_BY: MatchedBy = MatchedBy {
    labels: "monitorLabels",
    patterns: &[
        ("monitorNamePattern", "name"),
        ("monitorDescriptionPattern", "description"),
    ],
};

/// The column a rule matches a monitor's type by, and a condition on the type names.
pub(super) const TYPE_COLUMN: &str = "monitorType";

/// How many monitors a feed item's sentence names, and how many its details list: a rule for a
/// whole estate can move thousands at once.
const NAMED_IN_SENTENCE: usize = 5;
const LISTED_IN_DETAILS: usize = 50;

/// The rule an SLO's older list of labels becomes, as the upgrade that turned the others into
/// rules named it.
const ADOPTED_RULE_NAME: &str = "Auto-add monitors with labels";
const ADOPTED_RULE_DESCRIPTION: &str = "Created automatically from the Auto-Add Monitors With Labels setting of this SLO when SLO Monitor Rules were introduced. It attaches every monitor that carries at least one of these labels, exactly as that setting did.";

/// Every type a monitor can have (`MonitorType`).
const MONITOR_TYPES: [&str; 40] = [
    "Manual",
    "Website",
    "API",
    "Ping",
    "Kubernetes",
    "Docker",
    "Host",
    "Podman",
    "Docker Swarm",
    "Proxmox",
    "OpenStack",
    "VMware",
    "XCP-ng",
    "Ceph",
    "Storage Array",
    "IoT Device",
    "IP",
    "Incoming Request",
    "Incoming Email",
    "Port",
    "Server",
    "SSL Certificate",
    "SQL Query",
    "Database",
    "Synthetic Monitor",
    "Custom JavaScript Code",
    "Logs",
    "Metrics",
    "Traces",
    "Exceptions",
    "Profiles",
    "Security Events",
    "AI / LLM",
    "Network Device",
    "DNS",
    "DNSSEC",
    "NTP",
    "Domain",
    "External Status Page",
    "Probe Status",
];

/// The type `value` is, when a monitor can have it (`isMonitorTypeCriteriaValue`).
pub(super) fn monitor_type(value: Option<&Value>) -> Option<&str> {
    value?.as_str().filter(|name| MONITOR_TYPES.contains(name))
}

/// Refuses a type no monitor can have.
pub(crate) fn check_monitor_type(value: Option<&Value>) -> Result<(), DbError> {
    if monitor_type(value).is_some() {
        return Ok(());
    }
    let sent = value.map_or_else(String::new, js::to_string);
    Err(DbError::BadData(format!(
        "Invalid monitor type \"{}\". Valid monitor types are {}.",
        js::refused_value(&sent),
        MONITOR_TYPES.join(", ")
    )))
}

/// What is wrong with a condition on a monitor's type, if anything: a type is picked, not
/// written, so only "is" and "is not" a known one mean something
/// (`getMonitorTypeCriteriaValidationError`).
pub(crate) fn type_condition_problem(condition: &Value) -> Option<&'static str> {
    let op = condition.get("operator").and_then(Value::as_str);
    if !matches!(op, Some(operator::EQUALS | operator::NOT_EQUALS)) {
        return Some("Monitor type criteria only support Equals and Does not equal operators.");
    }
    monitor_type(condition.get("value"))
        .is_none()
        .then_some(UNKNOWN_TYPE)
}

/// A type no monitor can have.
pub(super) const UNKNOWN_TYPE: &str = "Monitor type criteria require a valid monitor type.";

/// Whether a condition is on a monitor's type.
pub(super) fn is_on_type(condition: &Value) -> bool {
    condition.get("field").and_then(Value::as_str) == Some(TYPE_COLUMN)
}

/// The conditions of a rule's `criteria`.
pub(super) fn conditions(criteria: &Value) -> &[Value] {
    criteria
        .get("filters")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// What a rule asks of a monitor (`doesMonitorMatchRule`).
enum Asks {
    /// What its columns say, all of it.
    Columns(PgRow),
    /// Its conditions, all or any.
    Conditions { all: bool, asked: Vec<Asked> },
    /// Nothing a monitor could meet.
    Nothing,
}

/// One condition.
enum Asked {
    /// Its type is this one, or is not.
    Type { name: String, is: bool },
    /// Its labels, name or description.
    Columns(RuleQuestions),
}

impl Asks {
    fn of(rule: &PgRow) -> Self {
        let Some(criteria) = rule.get("criteria").filter(|criteria| !criteria.is_null()) else {
            return Self::Columns(rule.clone());
        };
        let conditions = conditions(criteria);
        // A type condition that means nothing fails the whole rule, whatever the others say.
        let is_unclear = conditions
            .iter()
            .any(|condition| is_on_type(condition) && type_condition_problem(condition).is_some());
        if rule_criteria::validation_error(criteria).is_some()
            || is_unclear
            || conditions.is_empty()
        {
            return Self::Nothing;
        }
        let asked = conditions
            .iter()
            .map(|condition| {
                let part = |name: &str| condition.get(name).and_then(Value::as_str);
                if is_on_type(condition) {
                    return Asked::Type {
                        name: part("value").unwrap_or_default().to_string(),
                        is: part("operator") == Some(operator::EQUALS),
                    };
                }
                let mut alone = rule.clone();
                let mut criteria = criteria.clone();
                criteria["filterCondition"] = json!("All");
                criteria["filters"] = json!([condition]);
                alone.insert("criteria".to_string(), criteria);
                Asked::Columns(RuleQuestions::of(&alone, &MATCHED_BY.columns(), false))
            })
            .collect();
        Self::Conditions {
            all: criteria.get("filterCondition").and_then(Value::as_str) == Some("All"),
            asked,
        }
    }

    fn are_met(&self, monitor: &PgRow) -> bool {
        match self {
            Self::Nothing => false,
            Self::Columns(rule) => columns_are_met(rule, monitor),
            Self::Conditions { all: true, asked } => asked.iter().all(|ask| ask.is_met(monitor)),
            Self::Conditions { asked, .. } => asked.iter().any(|ask| ask.is_met(monitor)),
        }
    }
}

/// Whether one of an SLO's rules matches the monitor; `None` when one of them may.
fn one_matches(evaluation: &RuleEvaluation<'_>, rules: &[Asks], monitor: &PgRow) -> Option<bool> {
    evaluation.ask(|| answered(|| rules.iter().any(|rule| rule.are_met(monitor))))
}

impl Asked {
    fn is_met(&self, monitor: &PgRow) -> bool {
        match self {
            Self::Type { name, is } => {
                monitor_type(monitor.get(TYPE_COLUMN)).is_some_and(|kind| (kind == name) == *is)
            }
            Self::Columns(questions) => {
                questions.matches(&|rule| {
                    Some(MATCHED_BY.ask(rule) && MATCHED_BY.are_met(rule, monitor))
                }) == Some(true)
            }
        }
    }
}

/// Whether the columns of `rule` ask anything of a monitor.
pub(super) fn columns_ask(rule: &PgRow) -> bool {
    MATCHED_BY.ask(rule) || filled_text(rule, TYPE_COLUMN).is_some()
}

fn columns_are_met(rule: &PgRow, monitor: &PgRow) -> bool {
    let is_of_type = match rule.get(TYPE_COLUMN) {
        None | Some(Value::Null) => true,
        asked => {
            let asked = monitor_type(asked);
            asked.is_some() && asked == monitor_type(monitor.get(TYPE_COLUMN))
        }
    };
    columns_ask(rule) && is_of_type && MATCHED_BY.are_met(rule, monitor)
}

/// What a sync changed of an SLO's monitors.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changed {
    /// The monitors its rules attached.
    pub attached: Vec<String>,
    /// The monitors they let go.
    pub detached: Vec<String>,
}

impl Changed {
    /// Whether the rules left its monitors as they were.
    pub fn is_empty(&self) -> bool {
        self.attached.is_empty() && self.detached.is_empty()
    }
}

/// Keeps SLOs' monitors in step with their rules.
#[derive(Debug, Clone, Default)]
pub struct SloMonitors {
    postgres: Option<PgPool>,
    dashboard_url: DashboardUrl,
}

impl SloMonitors {
    /// On `postgres`, the primary pool of the service it writes through when none, with its feed
    /// items' links into the dashboard at `dashboard_url`.
    pub fn new(postgres: Option<PgPool>, dashboard_url: DashboardUrl) -> Self {
        Self {
            postgres,
            dashboard_url,
        }
    }

    /// The PostgreSQL pool the rules are read beside `service` on.
    pub(super) fn pool<'a>(&'a self, service: &'a PgService) -> Option<&'a PgPool> {
        self.postgres.as_ref().or_else(|| service.primary_pool())
    }

    /// Settles which monitors of its project the rules of the SLO `slo_id` attach
    /// (`syncMonitorsForSlo`): with no enabled rule, none. Written as `by` - OneUptime, or
    /// whoever runs a rule, as root.
    pub async fn sync_slo(
        &self,
        service: &PgService,
        slo_id: &str,
        by: &InteractionProps,
    ) -> Result<Changed, DbError> {
        let Some(slo) = row(service, "ServiceLevelObjective", slo_id, &slo_select()).await? else {
            return Ok(Changed::default());
        };
        let Some(project) = id_of(&slo, "projectId") else {
            return Ok(Changed::default());
        };
        let rules = enabled_rules(service, &project, Some(slo_id)).await?;
        let asking: Vec<PgRow> = rules
            .into_iter()
            .filter(|rule| has_conditions(rule) || columns_ask(rule))
            .collect();
        let mut monitors = Vec::new();
        if !asking.is_empty() {
            let texts = ["name", "description", TYPE_COLUMN];
            monitors =
                candidates(service, "Monitor", &project, &MATCHED_BY, &asking, &texts).await?;
            let evaluation = RuleEvaluation::of(RULES, Uuid::try_parse(&project).ok());
            let asks: Vec<Asks> = evaluation.work(|| asking.iter().map(Asks::of).collect());
            let by_rule = ids_of(slo.get("autoAddedMonitors"));
            monitors.retain(|monitor| {
                one_matches(&evaluation, &asks, monitor).unwrap_or_else(|| {
                    id_of(monitor, "_id").is_some_and(|monitor| by_rule.contains(&monitor))
                })
            });
        }
        let matched = monitors
            .iter()
            .filter_map(|row| id_of(row, "_id"))
            .collect();
        self.write(service, &slo, matched, &monitors, by).await
    }

    /// Settles whether each SLO of its project has the monitor `monitor_id` by its rules
    /// (`syncSlosForMonitor`): only this monitor's place is in question. One SLO that fails does
    /// not stop the others, and is the answer once they are done.
    pub async fn sync_monitor(
        &self,
        service: &PgService,
        monitor_id: &str,
    ) -> Result<Vec<Changed>, DbError> {
        let by = InteractionProps::root();
        let fields = ["_id", "projectId", "name", "description", TYPE_COLUMN];
        let found = row(
            service,
            "Monitor",
            monitor_id,
            &select(&fields, &["labels"]),
        )
        .await?;
        let Some(monitor) = found else {
            return Ok(Vec::new());
        };
        let (Some(monitor_id), Some(project)) =
            (id_of(&monitor, "_id"), id_of(&monitor, "projectId"))
        else {
            return Ok(Vec::new());
        };
        let mut rules_of: BTreeMap<String, Vec<PgRow>> = BTreeMap::new();
        for rule in enabled_rules(service, &project, None).await? {
            if let Some(slo) = id_of(&rule, "serviceLevelObjectiveId") {
                rules_of.entry(slo).or_default().push(rule);
            }
        }
        // And each SLO that still records the monitor as its rules', with no rule left: one was
        // switched off or deleted, and its own sync failed.
        let query = json!({
            "projectId": project,
            "autoAddedMonitors": { "_type": "Includes", "value": [monitor_id] },
        });
        let holding = rows(service, "ServiceLevelObjective", query, &columns(&["_id"])).await?;
        let without_rule: BTreeSet<String> = holding
            .iter()
            .filter_map(|slo| id_of(slo, "_id"))
            .filter(|slo| !rules_of.contains_key(slo))
            .collect();

        let mut changes = Vec::new();
        let mut all_synced = Ok(());
        let mut asked: BTreeSet<String> = rules_of.keys().cloned().collect();
        // An older server may have attached them by the SLO's older list of labels: that list
        // becomes the rule it would be, before its monitors are let go.
        match self
            .adopt_label_lists(service, &project, &without_rule, true)
            .await
        {
            Ok(adopted) => {
                asked.extend(without_rule.difference(&adopted).cloned());
                for slo in adopted {
                    match self.sync_slo(service, &slo, &by).await {
                        Ok(changed) if changed.is_empty() => {}
                        Ok(changed) => changes.push(changed),
                        Err(error) => {
                            tracing::error!(
                                "the monitors of SLO {slo} could not be synced: {error}"
                            );
                            all_synced = and_failed(all_synced, error);
                        }
                    }
                }
            }
            // Whether its labels attached the monitor is not known: it is not let go this time.
            Err(error) => {
                tracing::error!(
                    "the older label lists of SLOs could not become rules; monitor {monitor_id} is not let go of them this time: {error}"
                );
                all_synced = and_failed(all_synced, error);
            }
        }
        if asked.is_empty() {
            return all_synced.map(|()| changes);
        }

        let query = json!({
            "projectId": project,
            "_id": { "_type": "Includes", "value": asked },
        });
        let evaluation = RuleEvaluation::of(RULES, Uuid::try_parse(&project).ok());
        for slo in rows(service, "ServiceLevelObjective", query, &slo_select()).await? {
            let Some(slo_id) = id_of(&slo, "_id") else {
                continue;
            };
            let rules = rules_of.get(&slo_id).map(Vec::as_slice).unwrap_or_default();
            let asks: Vec<Asks> = evaluation.work(|| rules.iter().map(Asks::of).collect());
            let Some(is_matched) = one_matches(&evaluation, &asks, &monitor) else {
                continue;
            };
            let mut matched: BTreeSet<String> =
                ids_of(slo.get("autoAddedMonitors")).into_iter().collect();
            if is_matched {
                matched.insert(monitor_id.clone());
            } else {
                matched.remove(&monitor_id);
            }
            let known = std::slice::from_ref(&monitor);
            match self.write(service, &slo, matched, known, &by).await {
                Ok(changed) if changed.is_empty() => {}
                Ok(changed) => changes.push(changed),
                Err(error) => {
                    tracing::error!(
                        "SLO {slo_id} could not be synced for monitor {monitor_id}: {error}"
                    );
                    all_synced = and_failed(all_synced, error);
                }
            }
        }
        all_synced.map(|()| changes)
    }

    /// [`Self::sync_slo`] after a save, which it never fails.
    pub(super) async fn sync_slo_quietly(&self, service: &PgService, slo_id: &str) {
        let by = InteractionProps::root();
        if let Err(error) = self.sync_slo(service, slo_id, &by).await {
            tracing::error!("the monitors of SLO {slo_id} could not be synced: {error}");
        }
    }

    /// [`Self::sync_monitor`] after a save, which it never fails.
    pub(super) async fn sync_monitor_quietly(&self, service: &PgService, monitor_id: &str) {
        if let Err(error) = self.sync_monitor(service, monitor_id).await {
            tracing::error!("the SLOs of monitor {monitor_id} could not be synced: {error}");
        }
    }

    /// Makes a rule of the older "Auto-Add Monitors With Labels" list of each of `slos` that has
    /// one and no rule at all, and answers the SLOs it made one for
    /// (`SloLegacyMonitorLabelAdoption`). The lists stay: an older server still writes them.
    ///
    /// With `if_attached`, only for an SLO that still has monitors attached by rule. A list
    /// whose rule was deleted looks the same as one that never had a rule, but a delete lets
    /// the monitors go; this way no deleted rule comes back.
    pub(super) async fn adopt_label_lists(
        &self,
        service: &PgService,
        project: &str,
        slos: &BTreeSet<String>,
        if_attached: bool,
    ) -> Result<BTreeSet<String>, DbError> {
        let ids: Vec<Uuid> = slos
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        let (Some(pool), Ok(project), false) =
            (self.pool(service), Uuid::parse_str(project), ids.is_empty())
        else {
            return Ok(BTreeSet::new());
        };
        adopt(pool, project, &ids, if_attached)
            .await
            .map_err(|error| DbError::Database(error.to_string()))
    }

    /// Writes the difference between the monitors `matched` by the rules of `slo` and those it
    /// has, and says it in its feed (`writeMembership`).
    async fn write(
        &self,
        service: &PgService,
        slo: &PgRow,
        matched: BTreeSet<String>,
        known: &[PgRow],
        by: &InteractionProps,
    ) -> Result<Changed, DbError> {
        let Some(slo_id) = id_of(slo, "_id") else {
            return Ok(Changed::default());
        };
        let has: BTreeSet<String> = ids_of(slo.get("monitors")).into_iter().collect();
        let by_rule: BTreeSet<String> = ids_of(slo.get("autoAddedMonitors")).into_iter().collect();
        let attached: Vec<String> = matched.difference(&has).cloned().collect();
        let let_go: BTreeSet<String> = by_rule.difference(&matched).cloned().collect();
        // One a person attached stays theirs when a rule matches it too.
        let mut next_by_rule: BTreeSet<String> = by_rule.intersection(&matched).cloned().collect();
        next_by_rule.extend(attached.iter().cloned());
        let mut next: BTreeSet<String> = has.difference(&let_go).cloned().collect();
        next.extend(attached.iter().cloned());
        if next == has && next_by_rule == by_rule {
            return Ok(Changed::default());
        }

        let id = Uuid::parse_str(&slo_id)
            .map_err(|_| DbError::BadData(format!("\"{slo_id}\" is not an id.")))?;
        let data: PgRow = [
            ("monitors".to_string(), records_of(next)),
            ("autoAddedMonitors".to_string(), records_of(next_by_rule)),
        ]
        .into_iter()
        .collect();
        service
            .update_one_by_id(table_named("ServiceLevelObjective")?, id, data, None, by)
            .await?;
        // One its rules recorded and that was no longer attached is nothing a reader would see.
        let detached: Vec<String> = let_go.intersection(&has).cloned().collect();
        if let Err(error) = self.say(service, slo, &attached, &detached, known).await {
            tracing::error!("what the rules of SLO {slo_id} changed is not in its feed: {error}");
        }
        Ok(Changed {
            attached,
            detached: let_go.into_iter().collect(),
        })
    }

    /// Says in the SLO's feed which monitors its rules attached and detached
    /// (`postMembershipFeedItems`): by nobody, as each rule's item is.
    async fn say(
        &self,
        service: &PgService,
        slo: &PgRow,
        attached: &[String],
        detached: &[String],
        known: &[PgRow],
    ) -> Result<(), DbError> {
        let (Some(slo_id), Some(project)) = (id_of(slo, "_id"), id_of(slo, "projectId")) else {
            return Ok(());
        };
        if attached.is_empty() && detached.is_empty() {
            return Ok(());
        }
        let link = self.link(&project, &slo_id, super::text_of(slo, "name"));
        let names = monitor_names(service, attached, detached, known).await?;
        for (monitors, said) in [(attached, &ATTACHED), (detached, &DETACHED)] {
            if monitors.is_empty() {
                continue;
            }
            let named = Named::new(monitors, &names);
            let item = FeedItem {
                record_id: slo_id.clone(),
                project_id: project.clone(),
                event_type: said.event_type.to_string(),
                display_color: Some(said.color.to_string()),
                feed_info_in_markdown: said.sentence(&named, &link).to_string(),
                more_information_in_markdown: named.details(said.title),
                ..FeedItem::default()
            };
            create_feed_item(service, SLO_FEED, item).await;
        }
        Ok(())
    }

    /// `[SLO <name>](<its page>)` (`getSloMarkdownLink`).
    pub(super) fn link(&self, project: &str, slo_id: &str, name: Option<&str>) -> MarkdownText {
        let page = self
            .dashboard_url
            .add_route(&format!("/{project}/slos/{slo_id}"));
        match js::trim(name.unwrap_or_default()) {
            "" => labelled_markdown_link("SLO", &page),
            name => record_markdown_link("SLO", name, &page),
        }
    }
}

/// How a feed says monitors were attached, or detached.
struct Said {
    event_type: &'static str,
    color: &'static str,
    /// What one monitor's sentence, and several monitors', is written with: around the monitors
    /// and the SLO.
    one: [&'static str; 3],
    several: [&'static str; 4],
    /// The title of the list in the details.
    title: &'static str,
}

const ATTACHED: Said = Said {
    event_type: "MonitorsAttached",
    color: GREEN_500,
    one: [
        "🔗 Monitor rules attached ",
        " to ",
        ". It now counts towards this SLO.",
    ],
    several: ["🔗 Monitor rules attached ", " monitors to ", ": ", "."],
    title: "Monitors attached",
};

const DETACHED: Said = Said {
    event_type: "MonitorsDetached",
    color: GRAY_500,
    one: [
        "✂️ Monitor rules detached ",
        " from ",
        ". It no longer matches any enabled monitor rule of this SLO.",
    ],
    several: ["✂️ Monitor rules detached ", " monitors from ", ": ", "."],
    title: "Monitors detached",
};

impl Said {
    fn sentence(&self, named: &Named, slo: &MarkdownText) -> MarkdownText {
        let monitors = named.in_sentence();
        if named.count == 1 {
            return FeedMarkdown::template(
                &self.one,
                &[MarkdownArg::Markdown(&monitors), MarkdownArg::Markdown(slo)],
            );
        }
        FeedMarkdown::template(
            &self.several,
            &[
                MarkdownArg::Text(&named.count.to_string()),
                MarkdownArg::Markdown(slo),
                MarkdownArg::Markdown(&monitors),
            ],
        )
    }
}

/// Monitors as a feed names them: in order of name, as many of them as are listed.
struct Named {
    names: Vec<MarkdownText>,
    count: usize,
}

impl Named {
    fn new(monitors: &[String], names: &HashMap<String, String>) -> Self {
        let mut listed: Vec<&str> = monitors
            .iter()
            .take(LISTED_IN_DETAILS)
            .map(|id| names.get(id).map_or("", String::as_str))
            .collect();
        // One whose name could not be read still counts, after those with a name.
        listed.sort_by_key(|name| (name.is_empty(), name.to_lowercase()));
        Self {
            names: listed
                .into_iter()
                .map(|name| {
                    if name.is_empty() {
                        FeedMarkdown::as_markdown("a monitor")
                    } else {
                        FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(name)])
                    }
                })
                .collect(),
            count: monitors.len(),
        }
    }

    /// "**A**", "**A** and **B**", "**A**, **B**, ... and 7 more".
    fn in_sentence(&self) -> MarkdownText {
        let named = &self.names[..self.names.len().min(NAMED_IN_SENTENCE)];
        let join = |names: &[MarkdownText]| {
            let names: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::Markdown).collect();
            FeedMarkdown::join(&names, ", ")
        };
        let others = self.count - named.len();
        if others > 0 {
            let others = others.to_string();
            return FeedMarkdown::template(
                &["", " and ", " more"],
                &[
                    MarkdownArg::Markdown(&join(named)),
                    MarkdownArg::Text(&others),
                ],
            );
        }
        match named {
            [] => FeedMarkdown::as_markdown("a monitor"),
            [one] => one.clone(),
            [first @ .., last] => FeedMarkdown::template(
                &["", " and ", ""],
                &[
                    MarkdownArg::Markdown(&join(first)),
                    MarkdownArg::Markdown(last),
                ],
            ),
        }
    }

    /// The list, when the sentence does not name them all.
    fn details(&self, title: &str) -> Option<String> {
        if self.count <= NAMED_IN_SENTENCE {
            return None;
        }
        let unlisted = self.count - self.names.len();
        let unlisted = (unlisted > 0).then(|| {
            FeedMarkdown::template(
                &["…and ", " more not listed here."],
                &[MarkdownArg::Text(&unlisted.to_string())],
            )
        });
        let bullets: Vec<MarkdownArg<'_>> = self
            .names
            .iter()
            .chain(&unlisted)
            .map(MarkdownArg::Markdown)
            .collect();
        let bullets = FeedMarkdown::bullet_list(&bullets, None);
        let heading = format!("**{title} ({})**\n\n", self.count);
        Some(
            FeedMarkdown::template(&[&heading, ""], &[MarkdownArg::Markdown(&bullets)]).to_string(),
        )
    }
}

/// The names of the monitors a feed item lists, by id: those in `known` as they are, the others
/// - a detached monitor is not among the matches - read.
async fn monitor_names(
    service: &PgService,
    attached: &[String],
    detached: &[String],
    known: &[PgRow],
) -> Result<HashMap<String, String>, DbError> {
    let name_of = |monitor: &PgRow| {
        Some((
            id_of(monitor, "_id")?,
            filled_text(monitor, "name")?.to_string(),
        ))
    };
    let mut names: HashMap<String, String> = known.iter().filter_map(name_of).collect();
    let listed = [attached, detached].map(|ids| &ids[..ids.len().min(LISTED_IN_DETAILS)]);
    let missing: HashSet<&String> = listed
        .into_iter()
        .flatten()
        .filter(|id| !names.contains_key(*id))
        .collect();
    if !missing.is_empty() {
        let query = json!({ "_id": { "_type": "Includes", "value": missing } });
        let read = rows(service, "Monitor", query, &columns(&["_id", "name"])).await?;
        names.extend(read.iter().filter_map(name_of));
    }
    Ok(names)
}

/// What a sync reads of an SLO.
fn slo_select() -> serde_json::Map<String, Value> {
    select(
        &["_id", "projectId", "name"],
        &["monitors", "autoAddedMonitors"],
    )
}

/// The enabled rules of `project`, or of one SLO in it.
async fn enabled_rules(
    service: &PgService,
    project: &str,
    slo_id: Option<&str>,
) -> Result<Vec<PgRow>, DbError> {
    let mut query = json!({ "projectId": project, "isEnabled": true });
    if let Some(slo_id) = slo_id {
        query["serviceLevelObjectiveId"] = json!(slo_id);
    }
    let fields = [
        "_id",
        "serviceLevelObjectiveId",
        TYPE_COLUMN,
        "monitorNamePattern",
        "monitorDescriptionPattern",
        "criteria",
    ];
    rows(
        service,
        RULES,
        query,
        &select(&fields, &[MATCHED_BY.labels]),
    )
    .await
}

/// Which of `slos` have a rule, or an enabled one.
pub(super) async fn slos_with_rules(
    service: &PgService,
    slos: &[String],
    only_enabled: bool,
) -> Result<HashSet<String>, DbError> {
    if slos.is_empty() {
        return Ok(HashSet::new());
    }
    let mut query = json!({ "serviceLevelObjectiveId": { "_type": "Includes", "value": slos } });
    if only_enabled {
        query["isEnabled"] = json!(true);
    }
    let rules = rows(
        service,
        RULES,
        query,
        &columns(&["serviceLevelObjectiveId"]),
    )
    .await?;
    Ok(rules
        .iter()
        .filter_map(|rule| id_of(rule, "serviceLevelObjectiveId"))
        .collect())
}

/// The SLOs are locked first, in order of id: two syncs reaching one SLO at once adopt its list
/// once, the second seeing the first one's rule.
async fn adopt(
    pool: &PgPool,
    project: Uuid,
    slos: &[Uuid],
    if_attached: bool,
) -> Result<BTreeSet<String>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query(
        r#"SELECT "_id" FROM "ServiceLevelObjective"
           WHERE "_id" = ANY($1) AND "projectId" = $2 ORDER BY "_id" FOR UPDATE"#,
    )
    .bind(slos)
    .bind(project)
    .execute(&mut *transaction)
    .await?;
    let adopted: Vec<Uuid> = sqlx::query_scalar(
        r#"WITH adopted AS (
               INSERT INTO "ServiceLevelObjectiveMonitorRule"
                   ("_id", "version", "projectId", "serviceLevelObjectiveId", "name", "description", "isEnabled",
                   "createdByActorType")
               SELECT uuid_generate_v4(), 1, slo."projectId", slo."_id", $3, $4, true, 'System'
               FROM "ServiceLevelObjective" slo
               WHERE slo."_id" = ANY($1) AND slo."projectId" = $2 AND slo."deletedAt" IS NULL
                 AND EXISTS (SELECT 1 FROM "ServiceLevelObjectiveMonitorLabel" l
                             WHERE l."serviceLevelObjectiveId" = slo."_id")
                 AND NOT EXISTS (SELECT 1 FROM "ServiceLevelObjectiveMonitorRule" r
                                 WHERE r."serviceLevelObjectiveId" = slo."_id")
                 AND (NOT $5 OR EXISTS (SELECT 1 FROM "ServiceLevelObjectiveAutoAddedMonitor" m
                                        WHERE m."serviceLevelObjectiveId" = slo."_id"))
               RETURNING "_id", "serviceLevelObjectiveId"
           ), labelled AS (
               INSERT INTO "ServiceLevelObjectiveMonitorRuleMonitorLabel"
                   ("serviceLevelObjectiveMonitorRuleId", "labelId")
               SELECT adopted."_id", l."labelId"
               FROM adopted
               JOIN "ServiceLevelObjectiveMonitorLabel" l
                 ON l."serviceLevelObjectiveId" = adopted."serviceLevelObjectiveId"
               ON CONFLICT DO NOTHING
           )
           SELECT "serviceLevelObjectiveId" FROM adopted"#,
    )
    .bind(slos)
    .bind(project)
    .bind(ADOPTED_RULE_NAME)
    .bind(ADOPTED_RULE_DESCRIPTION)
    .bind(if_attached)
    .fetch_all(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(adopted.iter().map(Uuid::to_string).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(columns: Value) -> Asks {
        Asks::of(&columns.as_object().cloned().unwrap_or_default())
    }

    fn monitor() -> PgRow {
        json!({
            "name": "api-checkout",
            "description": "The shop's checkout",
            "monitorType": "Website",
            "labels": [{ "_id": "production" }],
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    }

    fn condition(field: &str, op: &str, value: &str) -> Value {
        json!({ "field": field, "operator": op, "value": value })
    }

    fn with_conditions(which: &str, conditions: &[Value]) -> Asks {
        rule(json!({
            "criteria": { "schemaVersion": 1, "filterCondition": which, "filters": conditions },
        }))
    }

    #[test]
    fn a_rule_is_met_by_everything_its_columns_ask() {
        let asked = |columns: Value| rule(columns).are_met(&monitor());
        assert!(asked(json!({ "monitorLabels": [{ "_id": "production" }] })));
        assert!(asked(
            json!({ "monitorNamePattern": "*api*", "monitorType": "Website" })
        ));
        assert!(!asked(
            json!({ "monitorNamePattern": "*api*", "monitorType": "Ping" })
        ));
        assert!(!asked(json!({ "monitorLabels": [{ "_id": "staging" }] })));
        // One that asks nothing is met by nothing.
        assert!(!asked(json!({})));
        assert!(!asked(
            json!({ "monitorLabels": [], "monitorNamePattern": "" })
        ));
    }

    #[test]
    fn a_type_condition_stands_beside_the_others() {
        let is_website = condition("monitorType", "Equals", "Website");
        let is_not_website = condition("monitorType", "NotEquals", "Website");
        let is_unknown = condition("monitorType", "Equals", "Fax");
        let is_api = condition("monitorNamePattern", "StartsWith", "api-");
        let met = |which: &str, conditions: &[Value]| {
            with_conditions(which, conditions).are_met(&monitor())
        };
        assert!(met("All", &[is_website.clone(), is_api.clone()]));
        assert!(!met("All", &[is_not_website.clone(), is_api.clone()]));
        assert!(met("Any", &[is_not_website, is_api.clone()]));
        // One that means nothing fails the rule, though the other is met.
        assert!(!met("Any", &[is_unknown, is_api]));
        assert!(!met("Any", &[]));
    }

    #[test]
    fn every_monitor_type_is_known() {
        let node = include_str!("../../../../../packages/Common/Types/Monitor/MonitorType.ts");
        let body = node.split("enum MonitorType {").nth(1).unwrap_or_default();
        let body = body.split("\n}").next().unwrap_or_default();
        let types: Vec<&str> = body
            .lines()
            .filter_map(|line| line.trim().strip_suffix("\","))
            .filter_map(|line| line.split_once(" = \""))
            .map(|(_, value)| value)
            .collect();
        assert_eq!(types, MONITOR_TYPES);
    }

    #[test]
    fn a_feed_names_a_handful_and_counts_the_rest() {
        let ids = |count: usize| (0..count).map(|at| at.to_string()).collect::<Vec<_>>();
        let names: HashMap<String, String> = ["C", "a", "B*", "d", "E", "F", "G"]
            .iter()
            .enumerate()
            .map(|(at, name)| (at.to_string(), (*name).to_string()))
            .collect();
        let said = |count: usize| Named::new(&ids(count), &names).in_sentence().to_string();
        assert_eq!(said(1), "**C**");
        assert_eq!(said(3), "**a**, **B\\*** and **C**");
        assert_eq!(said(7), "**a**, **B\\***, **C**, **d**, **E** and 2 more");
        // One whose name is gone counts, last.
        assert_eq!(
            Named::new(&ids(8)[6..], &names).in_sentence().to_string(),
            "**G** and a monitor"
        );
        assert_eq!(
            Named::new(&ids(5), &names).details("Monitors attached"),
            None
        );
        let details = Named::new(&ids(52), &names).details("Monitors attached");
        let details = details.unwrap_or_default();
        assert!(
            details.starts_with("**Monitors attached (52)**\n\n- **a**"),
            "{details}"
        );
        assert!(
            details.ends_with("- …and 2 more not listed here."),
            "{details}"
        );
    }
}
