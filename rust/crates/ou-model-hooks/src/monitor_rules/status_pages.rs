//! A status page's monitor rules and monitor group rules (`StatusPageMonitorRuleEngineService`,
//! `StatusPageMonitorGroupRuleEngineService`, and their rules' services): "show every monitor
//! labelled Production in the Core group" instead of adding monitors one at a time.
//!
//! A resource names the rule that put it on its page, and only those are ever moved or taken
//! off: one a person added is neither adopted when it matches nor removed when it stops, and
//! nothing is listed twice. While a rule's patterns give no answer about a monitor
//! ([`RuleEvaluation`]), the rule leaves it on the page, or off it.

use super::{
    after, assert_asks_something, bad, candidates, id_of, row, rows, select, writes_any, MatchedBy,
    Unconditional,
};
use crate::feed::columns;
use crate::rule_evaluation::{answered, RuleEvaluation};
use crate::rule_matching::RuleQuestions;
use crate::rule_patterns::{Matched, RulePatternHooks};
use crate::service_references::table_named;
use async_trait::async_trait;
use ou_db_pg::hooks::and_failed;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, PgService, UpdateBy,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// What its monitor rules put on a status page.
pub static MONITORS: PageRules = PageRules {
    table: "StatusPageMonitorRule",
    called: "status page monitor rule",
    record_table: "Monitor",
    record_column: "monitorId",
    rule_column: "statusPageMonitorRuleId",
    matched_by: MatchedBy {
        labels: "monitorLabels",
        patterns: &[
            ("monitorNamePattern", "name"),
            ("monitorDescriptionPattern", "description"),
        ],
    },
    texts: &["name", "description"],
    refusals: Unconditional {
        no_condition: "A status page monitor rule needs at least one match condition.",
        no_criterion: "A status page monitor rule needs at least one match criterion: monitor labels, a monitor name pattern, or a monitor description pattern. Use .* as the name pattern to match every monitor.",
    },
    patterns: RulePatternHooks {
        columns: MONITOR_PATTERNS,
        matched: matched("a monitor"),
    },
};

/// What its monitor group rules put on a status page.
pub static MONITOR_GROUPS: PageRules = PageRules {
    table: "StatusPageMonitorGroupRule",
    called: "status page monitor group rule",
    record_table: "MonitorGroup",
    record_column: "monitorGroupId",
    rule_column: "statusPageMonitorGroupRuleId",
    matched_by: MatchedBy {
        labels: "monitorGroupLabels",
        patterns: &[("monitorGroupNamePattern", "name")],
    },
    texts: &["name"],
    refusals: Unconditional {
        no_condition: "A status page monitor group rule needs at least one match condition.",
        no_criterion: "A status page monitor group rule needs at least one match criterion: monitor group labels or a monitor group name pattern. Use .* as the name pattern to match every monitor group.",
    },
    patterns: RulePatternHooks {
        columns: &[("monitorGroupNamePattern", "Monitor Group Name Pattern")],
        matched: matched("a monitor group"),
    },
};

/// Both.
pub(super) static PAGE_RULES: [&PageRules; 2] = [&MONITORS, &MONITOR_GROUPS];

/// A monitor rule's patterns, with the titles a refusal names them by
/// (`MonitorRulePatternValidator`).
pub(super) const MONITOR_PATTERNS: &[(&str, &str)] = &[
    ("monitorNamePattern", "Monitor Name Pattern"),
    ("monitorDescriptionPattern", "Monitor Description Pattern"),
];

/// What a refused pattern could have been.
pub(super) const fn matched(what: &'static str) -> Matched {
    Matched {
        what,
        regex: "api-.*",
        wildcard: "*api*",
    }
}

/// What a resource shows besides its uptime's precision, each shown unless its rule says no.
const SHOWN: [&str; 3] = [
    "showCurrentStatus",
    "showUptimePercent",
    "showStatusHistoryChart",
];

/// The rules of one kind, and what they put on a status page.
pub struct PageRules {
    /// The rules' table, and what a refusal calls one of them.
    pub(super) table: &'static str,
    called: &'static str,
    /// What they put on a page, and the resource's column naming it.
    record_table: &'static str,
    record_column: &'static str,
    /// The resource's column naming the rule that put it there.
    pub(super) rule_column: &'static str,
    matched_by: MatchedBy,
    /// The texts of a record that patterns are matched against.
    texts: &'static [&'static str],
    refusals: Unconditional,
    patterns: RulePatternHooks,
}

impl std::fmt::Debug for PageRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PageRules").field(&self.table).finish()
    }
}

/// What a sync changed on a page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changed {
    /// The records put on it.
    pub added: Vec<String>,
    /// The resources taken off it, and the records they showed.
    pub removed: Vec<String>,
    pub released: Vec<String>,
    /// The resources brought back in line with their rule.
    pub updated: Vec<String>,
}

impl Changed {
    /// Whether the page is as it was.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// How much of a rule's membership a sync settles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part<'a> {
    /// All of it, the resources it owns brought back in line with it; but whether these records
    /// come off, which the rule may match.
    Whole { but: &'a [String] },
    /// Whether this record comes off.
    Off(&'a str),
    /// Whether the record asked about goes on.
    On,
}

impl PageRules {
    /// The rules' table.
    pub fn table(&self) -> &'static str {
        self.table
    }

    /// Settles what the rule `rule_id` puts on its page, against every record of its project: a
    /// rule that is off puts nothing. The writes are made as `by` - OneUptime, or whoever runs
    /// the rule, as root.
    pub async fn sync_rule(
        &self,
        service: &PgService,
        rule_id: &str,
        by: &InteractionProps,
    ) -> Result<Changed, DbError> {
        let Some(rule) = row(service, self.table, rule_id, &self.rule_select()).await? else {
            return Ok(Changed::default());
        };
        let Some(project) = id_of(&rule, "projectId") else {
            return Ok(Changed::default());
        };
        let (matched, open) = if rule.get("isEnabled") == Some(&Value::Bool(true)) {
            self.matches_of(service, &project, &rule).await?
        } else {
            (Vec::new(), Vec::new())
        };
        let changed = self
            .write(service, &rule, &matched, Part::Whole { but: &open }, by)
            .await?;
        // What this rule let go may still be matched by another rule of the page.
        for record in &changed.released {
            if let Err(error) = self.sync_record(service, record, by).await {
                tracing::error!(
                    "{} {record} could not be offered to the other rules of the page {} {rule_id} took it off: {error}",
                    self.record_table,
                    self.called,
                );
            }
        }
        Ok(changed)
    }

    /// Settles whether each rule of its project puts the record `record_id` on its page, or
    /// takes it off. One rule that fails does not stop the others, and is the answer once they
    /// are done.
    pub async fn sync_record(
        &self,
        service: &PgService,
        record_id: &str,
        by: &InteractionProps,
    ) -> Result<Vec<Changed>, DbError> {
        let fields: Vec<&str> = ["_id", "projectId"]
            .into_iter()
            .chain(self.texts.iter().copied())
            .collect();
        let found = row(
            service,
            self.record_table,
            record_id,
            &select(&fields, &["labels"]),
        )
        .await?;
        let Some(record) = found else {
            return Ok(Vec::new());
        };
        let (Some(record_id), Some(project)) = (id_of(&record, "_id"), id_of(&record, "projectId"))
        else {
            return Ok(Vec::new());
        };
        let query = json!({ "projectId": project, "isEnabled": true });
        let rules = rows(service, self.table, query, &self.rule_select()).await?;
        let record = [record];
        let evaluation = RuleEvaluation::of(self.table, Uuid::try_parse(&project).ok());
        let answers: Vec<Option<bool>> = rules
            .iter()
            .map(|rule| evaluation.ask(|| self.does_match(&self.questions(rule), &record[0])))
            .collect();
        let mut changes = Vec::new();
        let mut all_synced = Ok(());
        // Off every page first, then on: a rule that still matches what another lets go must
        // find it gone, whatever order the rules come in.
        for (part, matches) in [(Part::Off(&record_id), false), (Part::On, true)] {
            for (rule, answer) in rules.iter().zip(&answers) {
                if *answer != Some(matches) {
                    continue;
                }
                let matched = if matches { &record[..] } else { &[] };
                match self.write(service, rule, matched, part, by).await {
                    Ok(changed) if changed.is_empty() => {}
                    Ok(changed) => changes.push(changed),
                    Err(error) => {
                        tracing::error!(
                            "{} {} could not be synced for {} {record_id}: {error}",
                            self.called,
                            id_of(rule, "_id").unwrap_or_default(),
                            self.record_table,
                        );
                        all_synced = and_failed(all_synced, error);
                    }
                }
            }
        }
        all_synced.map(|()| changes)
    }

    /// [`Self::sync_rule`] after a save, which it never fails.
    pub(super) async fn sync_rule_quietly(&self, service: &PgService, rule_id: &str) {
        let by = InteractionProps::root();
        if let Err(error) = self.sync_rule(service, rule_id, &by).await {
            tracing::error!("{} {rule_id} could not be synced: {error}", self.called);
        }
    }

    /// [`Self::sync_record`] after a save, which it never fails.
    pub(super) async fn sync_record_quietly(&self, service: &PgService, record_id: &str) {
        let by = InteractionProps::root();
        if let Err(error) = self.sync_record(service, record_id, &by).await {
            tracing::error!(
                "the {}s of {} {record_id} could not be synced: {error}",
                self.called,
                self.record_table
            );
        }
    }

    /// The columns a rule matches by, its conditions among them.
    pub(super) fn match_columns(&self) -> Vec<&'static str> {
        let mut columns = self.matched_by.columns();
        columns.push("criteria");
        columns
    }

    fn rule_select(&self) -> serde_json::Map<String, Value> {
        let fields: Vec<&str> = [
            "_id",
            "projectId",
            "statusPageId",
            "statusPageGroupId",
            "isEnabled",
            "criteria",
            "uptimePercentPrecision",
        ]
        .into_iter()
        .chain(SHOWN)
        .chain(self.matched_by.patterns.iter().map(|(column, _)| *column))
        .collect();
        select(&fields, &[self.matched_by.labels])
    }

    fn questions(&self, rule: &PgRow) -> RuleQuestions {
        RuleQuestions::of(rule, &self.matched_by.columns(), false)
    }

    /// Whether a rule that asks `questions` matches the record; `None` when it may.
    fn does_match(&self, questions: &RuleQuestions, record: &PgRow) -> Option<bool> {
        let are_met =
            |rule: &PgRow| Some(self.matched_by.ask(rule) && self.matched_by.are_met(rule, record));
        answered(|| questions.matches(&are_met) == Some(true))
    }

    /// The records of `project` that `rule` matches, and the ids of those that it may match.
    async fn matches_of(
        &self,
        service: &PgService,
        project: &str,
        rule: &PgRow,
    ) -> Result<(Vec<PgRow>, Vec<String>), DbError> {
        let mut open = Vec::new();
        if !super::has_conditions(rule) && !self.matched_by.ask(rule) {
            return Ok((Vec::new(), open));
        }
        let mut records = candidates(
            service,
            self.record_table,
            project,
            &self.matched_by,
            std::slice::from_ref(rule),
            self.texts,
        )
        .await?;
        let evaluation = RuleEvaluation::of(self.table, Uuid::try_parse(project).ok());
        let questions = evaluation.work(|| self.questions(rule));
        records.retain(|record| {
            let answer = evaluation.ask(|| self.does_match(&questions, record));
            if answer.is_none() {
                open.extend(id_of(record, "_id"));
            }
            answer == Some(true)
        });
        Ok((records, open))
    }

    /// Writes the difference between what `rule` matches, `matched`, and what it has on its
    /// page (`writeMembership`). The page is read in the rule's own project: one a rule names of
    /// another project is never read, nor changed.
    async fn write(
        &self,
        service: &PgService,
        rule: &PgRow,
        matched: &[PgRow],
        part: Part<'_>,
        by: &InteractionProps,
    ) -> Result<Changed, DbError> {
        let mut changed = Changed::default();
        let (Some(rule_id), Some(project), Some(page)) = (
            id_of(rule, "_id"),
            id_of(rule, "projectId"),
            id_of(rule, "statusPageId"),
        ) else {
            return Ok(changed);
        };
        let fields: Vec<&str> = [
            "_id",
            "statusPageGroupId",
            "uptimePercentPrecision",
            self.record_column,
            self.rule_column,
        ]
        .into_iter()
        .chain(SHOWN)
        .collect();
        let query = json!({ "statusPageId": page, "projectId": project });
        let resources = rows(service, "StatusPageResource", query, &columns(&fields)).await?;
        let resource_table = table_named("StatusPageResource")?;
        let matched_ids: HashSet<String> =
            matched.iter().filter_map(|row| id_of(row, "_id")).collect();

        let mut on_page = HashSet::new();
        let mut kept = Vec::new();
        for resource in &resources {
            let (Some(id), Some(record)) =
                (id_of(resource, "_id"), id_of(resource, self.record_column))
            else {
                continue;
            };
            let is_the_rules = id_of(resource, self.rule_column).as_ref() == Some(&rule_id);
            let is_matched = matched_ids.contains(&record);
            let may_come_off = match part {
                Part::Whole { but } => !but.contains(&record),
                Part::Off(only) => only == record,
                Part::On => false,
            };
            if is_the_rules && !is_matched && may_come_off {
                service
                    .delete_one_by_id(resource_table, uuid(&id)?, false, by)
                    .await?;
                changed.removed.push(id);
                changed.released.push(record);
                continue;
            }
            if is_the_rules {
                kept.push((id, resource));
            }
            on_page.insert(record);
        }

        for record in matched {
            let Some(id) = id_of(record, "_id") else {
                continue;
            };
            if on_page.insert(id.clone()) {
                let resource = self.resource(rule, record, (&rule_id, &project, &page, &id));
                service
                    .create(resource_table, resource, by, Vec::new())
                    .await?;
                changed.added.push(id);
            }
        }

        if matches!(part, Part::Whole { .. }) {
            let in_line = in_line_with(rule);
            for (id, resource) in kept {
                if in_line_with(resource) != in_line {
                    service
                        .update_one_by_id(resource_table, uuid(&id)?, in_line.clone(), None, by)
                        .await?;
                    changed.updated.push(id);
                }
            }
        }
        Ok(changed)
    }

    /// The resource that shows `record` as `rule` has it shown, named after it. The name is the
    /// status page's from then on: a record renamed later does not rename it.
    fn resource(
        &self,
        rule: &PgRow,
        record: &PgRow,
        (rule_id, project, page, id): (&str, &str, &str, &str),
    ) -> PgRow {
        let mut resource = in_line_with(rule);
        resource.retain(|_, value| !value.is_null());
        for (column, value) in [
            ("projectId", project),
            ("statusPageId", page),
            (self.record_column, id),
            (self.rule_column, rule_id),
            (
                "displayName",
                super::text_of(record, "name").unwrap_or_default(),
            ),
        ] {
            resource.insert(column.to_string(), json!(value));
        }
        resource
    }

    /// Takes off every resource the deleted rule `rule_id` put on its page
    /// (`removeResourcesAddedByRule`): the delete has usually taken them with it.
    async fn remove_resources_of(&self, service: &PgService, rule_id: &str) -> Result<(), DbError> {
        let resources = self.resources_of(service, rule_id, "_id").await?;
        for id in resources {
            service
                .delete_one_by_id(
                    table_named("StatusPageResource")?,
                    uuid(&id)?,
                    false,
                    &InteractionProps::root(),
                )
                .await?;
        }
        Ok(())
    }

    /// The ids under `column` of the resources the rule `rule_id` put on its page.
    async fn resources_of(
        &self,
        service: &PgService,
        rule_id: &str,
        column: &str,
    ) -> Result<Vec<String>, DbError> {
        let query = json!({ self.rule_column: rule_id });
        let resources = rows(service, "StatusPageResource", query, &columns(&[column])).await?;
        Ok(resources
            .iter()
            .filter_map(|resource| id_of(resource, column))
            .collect())
    }
}

/// Where a rule, or a resource, is on its page and what it shows: what a rule decides of its
/// resources.
fn in_line_with(row: &PgRow) -> PgRow {
    let mut decided = PgRow::new();
    decided.insert(
        "statusPageGroupId".to_string(),
        json!(id_of(row, "statusPageGroupId")),
    );
    for column in SHOWN {
        let shown = row.get(column).and_then(Value::as_bool).unwrap_or(true);
        decided.insert(column.to_string(), json!(shown));
    }
    decided.insert(
        "uptimePercentPrecision".to_string(),
        json!(super::filled_text(row, "uptimePercentPrecision")),
    );
    decided
}

fn uuid(id: &str) -> Result<Uuid, DbError> {
    Uuid::parse_str(id).map_err(|_| bad(format!("\"{id}\" is not an id.")))
}

/// The hooks of a rule: it asks something a record can meet, and its page follows its saves and
/// its delete.
#[derive(Debug, Clone, Copy)]
pub struct PageRuleHooks(&'static PageRules);

impl PageRuleHooks {
    /// The hooks of `rules`.
    pub fn new(rules: &'static PageRules) -> Self {
        Self(rules)
    }

    fn check(self, rule: &PgRow) -> Result<(), DbError> {
        let asks = self.0.matched_by.ask(rule);
        assert_asks_something(rule, asks, &self.0.refusals)
    }
}

/// The records each rule a delete takes had on its page.
struct ShownByRule(HashMap<String, Vec<String>>);

#[async_trait]
impl ModelHooks for PageRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let keys = ["statusPageId", "statusPage"];
        if relation_id::read_consistent(&create_by.data, &keys, "Status Page")?.is_none() {
            return Err(bad(format!(
                "Status Page ID is required to create a {}.",
                self.0.called
            )));
        }
        self.check(&create_by.data)?;
        self.0.patterns.check(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    /// The records that match already go on the page now, not only those made later.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(id) = id_of(&created, "_id") {
            self.0.sync_rule_quietly(ctx.service, &id).await;
        }
        Ok(created)
    }

    /// An edit may not empty a rule out, judged by each rule as the edit leaves it.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.0.patterns.check(&update_by.data)?;
        if writes_any(&update_by, &self.0.match_columns()) {
            let fields: Vec<&str> = ["_id", "criteria"]
                .into_iter()
                .chain(self.0.matched_by.patterns.iter().map(|(column, _)| *column))
                .collect();
            let labels = self.0.matched_by.labels;
            let rules = ctx
                .service
                .find_rows_and_hold_update_to_them(
                    ctx.table,
                    &mut update_by,
                    &select(&fields, &[labels]),
                )
                .await?;
            for rule in &rules {
                self.check(&after(rule, &update_by, labels))?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        for id in updated_ids {
            self.0.sync_rule_quietly(ctx.service, &id.to_string()).await;
        }
        Ok(())
    }

    /// Notes what each rule has on its page, which its delete takes with it. It only reads: a
    /// delete that is refused leaves every page as it was.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rules = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &columns(&["_id"]))
            .await?;
        let mut shown = HashMap::new();
        for rule in rules.iter().filter_map(|rule| id_of(rule, "_id")) {
            let records = self
                .0
                .resources_of(ctx.service, &rule, self.0.record_column)
                .await;
            match records {
                Ok(records) => {
                    shown.insert(rule, records);
                }
                // The other rules of the page find them at their next sync.
                Err(error) => tracing::error!(
                    "what {} {rule} shows could not be read before its delete: {error}",
                    self.0.called
                ),
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(ShownByRule(shown)),
        ))
    }

    /// Deleting a rule does what switching it off does: what it put on its page comes off, and
    /// is offered to the rules that are left.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let mut shown = on_delete
            .carry_forward
            .take::<ShownByRule>()
            .map(|ShownByRule(shown)| shown)
            .unwrap_or_default();
        for rule in deleted_ids.iter().map(ToString::to_string) {
            if let Err(error) = self.0.remove_resources_of(ctx.service, &rule).await {
                tracing::error!(
                    "what {} {rule} put on its page could not be taken off: {error}",
                    self.0.called
                );
            }
            for record in shown.remove(&rule).unwrap_or_default() {
                self.0.sync_record_quietly(ctx.service, &record).await;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_rules_debug_table_and_changed_helpers_work() {
        assert!(format!("{MONITORS:?}").contains("StatusPageMonitorRule"));
        assert_eq!(MONITORS.table(), "StatusPageMonitorRule");
        assert_eq!(MONITOR_GROUPS.table(), "StatusPageMonitorGroupRule");
        assert_eq!(matched("monitor name").regex, "api-.*");
        assert!(Changed::default().is_empty());
        assert!(!Changed {
            added: vec!["r1".to_string()],
            ..Changed::default()
        }
        .is_empty());
    }
}
