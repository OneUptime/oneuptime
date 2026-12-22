//! The hooks of an SLO's monitor rule (`ServiceLevelObjectiveMonitorRuleService`): a rule asks
//! something a monitor can meet, the SLO's monitors follow its saves and its delete, and the
//! SLO's feed says each change of a rule before the monitors it moves.

use super::slo_criteria::{ask_the_same, describe, label_names};
use super::slos::{
    columns_ask, conditions, is_on_type, monitor_type, type_condition_problem, SloMonitors,
    MATCHED_BY, SLO_FEED, TYPE_COLUMN, UNKNOWN_TYPE,
};
use super::status_pages::{matched, MONITOR_PATTERNS};
use super::{
    after, assert_asks_something, bad, filled_text, id_of, row, rows, select, text_of, writes_any,
    Unconditional,
};
use crate::feed::{columns, create_feed_item, FeedItem, GRAY_500, GREEN_500, RED_500};
use crate::js;
use crate::rule_patterns::RulePatternHooks;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

const SLO_KEYS: [&str; 2] = ["serviceLevelObjectiveId", "serviceLevelObjective"];

const REFUSALS: Unconditional = Unconditional {
    no_condition: "An SLO monitor rule needs at least one match condition.",
    no_criterion: "An SLO monitor rule needs at least one match criterion: monitor labels, a monitor type, a monitor name pattern, or a monitor description pattern. Use .* as the name pattern to match every monitor in the project.",
};

const PATTERNS: RulePatternHooks = RulePatternHooks {
    columns: MONITOR_PATTERNS,
    matched: matched("a monitor"),
};

/// The columns a rule matches by, its conditions among them.
const MATCH_COLUMNS: [&str; 5] = [
    "monitorLabels",
    TYPE_COLUMN,
    "monitorNamePattern",
    "monitorDescriptionPattern",
    "criteria",
];

/// What the hooks read of a rule: what it matches by, and what its feed items say.
fn rule_select() -> Map<String, Value> {
    select(
        &[
            "_id",
            "projectId",
            "serviceLevelObjectiveId",
            "name",
            "description",
            "isEnabled",
            TYPE_COLUMN,
            "monitorNamePattern",
            "monitorDescriptionPattern",
            "criteria",
        ],
        &[MATCHED_BY.labels],
    )
}

/// Refuses a rule no monitor can meet.
fn check(rule: &PgRow) -> Result<(), DbError> {
    assert_asks_something(rule, columns_ask(rule), &REFUSALS)?;
    match rule.get("criteria").filter(|criteria| !criteria.is_null()) {
        Some(criteria) => conditions(criteria)
            .iter()
            .filter(|condition| is_on_type(condition))
            .find_map(type_condition_problem)
            .map_or(Ok(()), |problem| Err(bad(problem))),
        None => {
            let kind = rule.get(TYPE_COLUMN).filter(|kind| !kind.is_null());
            if kind.is_some() && monitor_type(kind).is_none() {
                return Err(bad(UNKNOWN_TYPE));
            }
            Ok(())
        }
    }
}

fn is_on(rule: &PgRow) -> bool {
    rule.get("isEnabled") != Some(&Value::Bool(false))
}

fn on_or_off(rule: &PgRow) -> &'static str {
    if is_on(rule) {
        "Enabled"
    } else {
        "Disabled"
    }
}

/// "**Production APIs**".
fn rule_name(rule: &PgRow) -> MarkdownText {
    let name = js::trim(text_of(rule, "name").unwrap_or_default());
    let name = if name.is_empty() {
        "an unnamed rule"
    } else {
        name
    };
    FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(name)])
}

/// "**<label>** <value>", one line of a feed item's details.
fn detail(label: &str, value: &str) -> MarkdownText {
    let label = format!("**{label}** ");
    FeedMarkdown::template(&[&label, ""], &[MarkdownArg::Text(value)])
}

fn bullets(lines: &[MarkdownText]) -> Option<String> {
    let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    Some(FeedMarkdown::bullet_list(&lines, None).to_string()).filter(|text| !text.is_empty())
}

/// The SLOs `rules` are of, each once.
fn slos_of<'a>(rules: impl IntoIterator<Item = &'a PgRow>) -> BTreeSet<String> {
    rules
        .into_iter()
        .filter_map(|rule| id_of(rule, "serviceLevelObjectiveId"))
        .collect()
}

/// What a feed item says of a rule: a sentence around the rule's name and the SLO.
struct Sentence {
    event_type: &'static str,
    color: &'static str,
    words: [&'static str; 3],
}

impl Sentence {
    const fn new(event_type: &'static str, color: &'static str, words: [&'static str; 3]) -> Self {
        Self {
            event_type,
            color,
            words,
        }
    }
}

const ADDED: &str = "MonitorRuleAdded";
const CHANGED: &str = "MonitorRuleChanged";

const ADDED_ON: Sentence = Sentence::new(
    ADDED,
    GREEN_500,
    [
        "🧩 Added monitor rule ",
        " to ",
        ". Monitors it matches are attached to this SLO.",
    ],
);
const ADDED_OFF: Sentence = Sentence::new(
    ADDED,
    GREEN_500,
    [
        "🧩 Added monitor rule ",
        " to ",
        ". It was added disabled, so it does not attach any monitors yet.",
    ],
);
const TURNED_ON: Sentence = Sentence::new(
    CHANGED,
    GRAY_500,
    [
        "▶️ Enabled monitor rule ",
        " on ",
        ". Monitors it matches are attached to this SLO again.",
    ],
);
const TURNED_OFF: Sentence = Sentence::new(
    CHANGED,
    GRAY_500,
    [
        "⏸️ Disabled monitor rule ",
        " on ",
        ". Monitors only this rule attached are detached.",
    ],
);
const EDITED: Sentence =
    Sentence::new(CHANGED, GRAY_500, ["🧩 Updated monitor rule ", " on ", "."]);
const REMOVED: Sentence = Sentence::new(
    "MonitorRuleRemoved",
    RED_500,
    [
        "🗑️ Removed monitor rule ",
        " from ",
        ". Monitors only this rule attached are detached; monitors attached by hand, or matched by another enabled rule, stay.",
    ],
);

/// The hooks of `ServiceLevelObjectiveMonitorRule`.
#[derive(Debug, Clone, Default)]
pub(super) struct SloMonitorRuleHooks {
    slos: SloMonitors,
}

/// The rules a write is about, as they were before it.
struct Before(Vec<PgRow>);

impl SloMonitorRuleHooks {
    /// The hooks, syncing the SLOs' monitors with `slos`.
    pub(super) fn new(slos: SloMonitors) -> Self {
        Self { slos }
    }

    /// Says `sentence` of `rule` in its SLO's feed, as done by `user`. Never fails the save: it
    /// is logged when it is not written.
    async fn say(
        &self,
        service: &PgService,
        rule: &PgRow,
        sentence: &Sentence,
        details: Option<String>,
        user: Option<String>,
    ) {
        let (Some(slo), Some(project)) = (
            id_of(rule, "serviceLevelObjectiveId"),
            id_of(rule, "projectId"),
        ) else {
            return;
        };
        let name = match row(service, "ServiceLevelObjective", &slo, &columns(&["name"])).await {
            Ok(found) => found.and_then(|slo| text_of(&slo, "name").map(str::to_string)),
            Err(error) => {
                tracing::error!("SLO {slo} could not be read for its feed: {error}");
                return;
            }
        };
        let link = self.slos.link(&project, &slo, name.as_deref());
        let said = FeedMarkdown::template(
            &sentence.words,
            &[
                MarkdownArg::Markdown(&rule_name(rule)),
                MarkdownArg::Markdown(&link),
            ],
        );
        let item = FeedItem {
            record_id: slo,
            project_id: project,
            event_type: sentence.event_type.to_string(),
            display_color: Some(sentence.color.to_string()),
            feed_info_in_markdown: said.to_string(),
            more_information_in_markdown: details,
            user_id: user,
            ..FeedItem::default()
        };
        create_feed_item(service, SLO_FEED, item).await;
    }

    /// Says what an edit changed of a rule, when it changed something a reader would care about:
    /// the form sends every field again, so the rule before and after is compared.
    async fn say_changed(
        &self,
        service: &PgService,
        was: &PgRow,
        is: &PgRow,
        user: Option<String>,
    ) {
        let text = |rule: &PgRow, column: &str| filled_text(rule, column).map(str::to_string);
        let renamed = text(was, "name") != text(is, "name");
        let described = text(was, "description") != text(is, "description");
        let switched = is_on(was) != is_on(is);
        let matches_others = !ask_the_same(was, is);
        let mut details = Vec::new();
        if renamed {
            details.push(FeedMarkdown::template(
                &["**Name:** ", " → ", ""],
                &[
                    MarkdownArg::Markdown(&rule_name(was)),
                    MarkdownArg::Markdown(&rule_name(is)),
                ],
            ));
        }
        if described {
            let change = match (text(was, "description"), text(is, "description")) {
                (None, _) => "added",
                (_, None) => "removed",
                _ => "updated",
            };
            details.push(detail("Description:", change));
        }
        if switched {
            let change = format!("{} → {}", on_or_off(was), on_or_off(is));
            details.push(detail("Status:", &change));
        }
        if matches_others {
            let names = label_names_quietly(service, &[was, is]).await;
            for (label, rule) in [
                ("Match criteria (before):", was),
                ("Match criteria (now):", is),
            ] {
                details.push(detail(label, &describe(rule, &names)));
            }
        }
        if details.is_empty() {
            return;
        }
        let sentence = match (switched && details.len() == 1, is_on(is)) {
            (true, true) => &TURNED_ON,
            (true, false) => &TURNED_OFF,
            (false, _) => &EDITED,
        };
        self.say(service, is, sentence, bullets(&details), user)
            .await;
    }
}

/// [`label_names`], none when they cannot be read: the rule is then described by its labels'
/// ids.
async fn label_names_quietly(service: &PgService, rules: &[&PgRow]) -> HashMap<String, String> {
    label_names(service, rules).await.unwrap_or_else(|error| {
        tracing::error!("the labels of SLO monitor rules could not be read: {error}");
        HashMap::new()
    })
}

#[async_trait]
impl ModelHooks for SloMonitorRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let slo =
            relation_id::read_consistent(&create_by.data, &SLO_KEYS, "Service Level Objective")?;
        if slo.is_none() {
            return Err(bad(
                "Service Level Objective ID is required to create an SLO monitor rule.",
            ));
        }
        check(&create_by.data)?;
        PATTERNS.check(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    /// An older list of labels becomes a rule of its own before the SLO's first one is written:
    /// the sync after it would otherwise let go what the list attached. Two first rules made at
    /// once would each find the other, so it is before either, and a failure refuses the create.
    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let data = &on_create.create_by.data;
        let slo = relation_id::read_consistent(data, &SLO_KEYS, "Service Level Objective")?;
        let project = on_create
            .create_by
            .props
            .tenant_id
            .clone()
            .or_else(|| id_of(data, "projectId"));
        if let (Some(slo), Some(project)) = (slo, project) {
            let slos = BTreeSet::from([slo.to_lowercase()]);
            self.slos
                .adopt_label_lists(ctx.service, &project, &slos, true)
                .await?;
        }
        Ok(())
    }

    /// The rule first in the feed, and then the monitors it attached.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(id) = id_of(&created, "_id") else {
            return Ok(created);
        };
        // As it is saved: its conditions rewrite its columns.
        let saved = match row(ctx.service, ctx.table.table_name, &id, &rule_select()).await {
            Ok(saved) => saved,
            Err(error) => {
                tracing::error!("SLO monitor rule {id} could not be read back: {error}");
                None
            }
        };
        let rule = saved.unwrap_or_else(|| created.clone());
        let names = label_names_quietly(ctx.service, &[&rule]).await;
        let mut details = vec![
            detail("Status:", on_or_off(&rule)),
            detail("Match criteria:", &describe(&rule, &names)),
        ];
        if let Some(description) = filled_text(&rule, "description") {
            details.push(detail("Description:", description));
        }
        let sentence = if is_on(&rule) { &ADDED_ON } else { &ADDED_OFF };
        let user = id_of(&created, "createdByUserId")
            .or_else(|| on_create.create_by.props.user_id.clone());
        self.say(ctx.service, &rule, sentence, bullets(&details), user)
            .await;
        for slo in slos_of([&rule]) {
            self.slos.sync_slo_quietly(ctx.service, &slo).await;
        }
        Ok(created)
    }

    /// An edit may not empty a rule out, judged by each rule as the edit leaves it.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        PATTERNS.check(&update_by.data)?;
        let changes_matches = writes_any(&update_by, &MATCH_COLUMNS);
        if !changes_matches && !writes_any(&update_by, &["name", "description", "isEnabled"]) {
            return Ok(OnUpdate::new(update_by));
        }
        let rules = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &rule_select())
            .await?;
        if changes_matches {
            for rule in &rules {
                check(&after(rule, &update_by, MATCHED_BY.labels))?;
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(Before(rules)),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let before = on_update
            .carry_forward
            .take::<Before>()
            .map(|Before(rules)| rules)
            .unwrap_or_default();
        let before: HashMap<String, &PgRow> = before
            .iter()
            .filter_map(|rule| Some((id_of(rule, "_id")?, rule)))
            .filter(|(id, _)| updated_ids.iter().any(|updated| updated.to_string() == *id))
            .collect();
        let query = json!({ "_id": { "_type": "Includes", "value": updated_ids } });
        let rules = match rows(ctx.service, ctx.table.table_name, query, &rule_select()).await {
            Ok(rules) => rules,
            Err(error) => {
                tracing::error!("SLO monitor rules could not be read after an edit: {error}");
                Vec::new()
            }
        };
        let user = &on_update.update_by.props.user_id;
        for rule in &rules {
            if let Some(was) = id_of(rule, "_id").and_then(|id| before.get(&id)) {
                self.say_changed(ctx.service, was, rule, user.clone()).await;
            }
        }
        for slo in slos_of(rules.iter().chain(before.values().copied())) {
            self.slos.sync_slo_quietly(ctx.service, &slo).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let fields = columns(&["_id", "projectId", "serviceLevelObjectiveId", "name"]);
        let rules = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &fields)
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(Before(rules)),
        ))
    }

    /// What only the deleted rule attached comes off; what another of the SLO's rules matches
    /// too, or a person attached, stays.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let deleted: Vec<PgRow> = on_delete
            .carry_forward
            .take::<Before>()
            .map(|Before(rules)| rules)
            .unwrap_or_default()
            .into_iter()
            .filter(|rule| {
                id_of(rule, "_id")
                    .is_some_and(|id| deleted_ids.iter().any(|gone| gone.to_string() == id))
            })
            .collect();
        for rule in &deleted {
            let user = on_delete.delete_by.props.user_id.clone();
            self.say(ctx.service, rule, &REMOVED, None, user).await;
        }
        for slo in slos_of(&deleted) {
            self.slos.sync_slo_quietly(ctx.service, &slo).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(v: Value) -> PgRow {
        v.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn slo_rule_hook_helpers_cover_validation_labels_and_formatting() {
        // Invalid monitor type on legacy column and via criteria.
        assert!(check(&row(json!({ "monitorType": "NotARealType" }))).is_err());
        assert!(check(&row(json!({
            "criteria": {
                "schemaVersion": 1,
                "filterCondition": "All",
                "filters": [{ "field": "monitorType", "operator": "Equals", "value": "NotARealType" }]
            }
        })))
        .is_err());

        // Blank rule name falls back to "an unnamed rule".
        assert_eq!(
            rule_name(&row(json!({ "name": "   " }))).as_str(),
            "**an unnamed rule**"
        );
        assert_eq!(
            rule_name(&row(json!({ "name": "Prod" }))).as_str(),
            "**Prod**"
        );
        assert_eq!(on_or_off(&row(json!({ "isEnabled": true }))), "Enabled");
        assert_eq!(on_or_off(&row(json!({ "isEnabled": false }))), "Disabled");
        assert_eq!(bullets(&[]), None);
        assert!(bullets(&[detail("Status:", "Enabled")]).is_some());
        assert_eq!(TURNED_ON.event_type, CHANGED);
        assert_eq!(TURNED_OFF.event_type, CHANGED);
        assert_eq!(ADDED_OFF.event_type, ADDED);
    }
}
