//! The hooks of a team's compliance rule (`TeamComplianceSettingService`): what each member of
//! the team must have set up to be paged. A rule is of a type the server knows, carries only
//! the options its type uses, and is like no other of its team.
//!
//! - A rule's channels are one list in the catalog's order; the older single column holds the
//!   first of them, for what knows only that column.
//! - A rule scoped to severities since deleted checks nothing until it is given new ones: it
//!   cannot be turned on as it is, and it is no duplicate of a rule for every severity.

use crate::feed::columns;
use crate::js;
use async_trait::async_trait;
use ou_config::each_once;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// A rule that checks what another of its team checks (`DUPLICATE_COMPLIANCE_RULE_MESSAGE`).
pub const DUPLICATE_RULE: &str = "This team already has a compliance rule that checks exactly the same thing. Edit that rule instead of adding another.";
/// Turning on a rule whose severities were all deleted (`SEVERITIES_DELETED_ENABLE_MESSAGE`).
pub const SEVERITIES_DELETED: &str = "Every severity this rule was scoped to has been deleted. Edit the rule to choose new severities before turning it back on.";
/// One update of rules that hold different options (`OPTIONS_DIFFER_MESSAGE`).
const OPTIONS_DIFFER: &str = "These compliance rules carry different options, so their scope cannot be changed in one update. Update them one at a time.";

/// The option that marks a rule a severity's deletion left with none
/// (`SEVERITIES_DELETED_OPTION`).
const SEVERITIES_DELETED_OPTION: &str = "severitiesDeleted";

/// The most rows one read takes (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;

/// The channels a rule can require, in the catalog's order (`COMPLIANCE_CHANNEL_DEFINITIONS`).
const CHANNELS: [&str; 11] = [
    "Call",
    "SMS",
    "Push",
    "Email",
    "WhatsApp",
    "Telegram",
    "Slack",
    "MicrosoftTeams",
    "Mattermost",
    "Webhook",
    "CustomChannel",
];

/// Which severities a rule is scoped by (`ComplianceSeverityKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Severities {
    Incident,
    Alert,
}

impl Severities {
    const ALL: [Self; 2] = [Self::Incident, Self::Alert];

    const fn column(self) -> &'static str {
        match self {
            Self::Incident => "incidentSeverities",
            Self::Alert => "alertSeverities",
        }
    }

    const fn noun(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
        }
    }
}

/// A type of rule (`ComplianceRuleType`): an on-call rule is scoped by severities and may
/// require channels; a notification method rule takes neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RuleType {
    name: &'static str,
    severities: Option<Severities>,
}

const RULE_TYPES: [RuleType; 14] = {
    const fn method(name: &'static str) -> RuleType {
        RuleType {
            name,
            severities: None,
        }
    }
    const fn on_call(name: &'static str, severities: Severities) -> RuleType {
        RuleType {
            name,
            severities: Some(severities),
        }
    }
    [
        on_call("HasIncidentOnCallRules", Severities::Incident),
        on_call("HasAlertOnCallRules", Severities::Alert),
        on_call("HasIncidentEpisodeOnCallRules", Severities::Incident),
        on_call("HasAlertEpisodeOnCallRules", Severities::Alert),
        method("HasNotificationCallMethod"),
        method("HasNotificationSMSMethod"),
        method("HasNotificationPushMethod"),
        method("HasNotificationEmailMethod"),
        method("HasNotificationWhatsAppMethod"),
        method("HasNotificationTelegramMethod"),
        method("HasNotificationSlackMethod"),
        method("HasNotificationMicrosoftTeamsMethod"),
        method("HasNotificationMattermostMethod"),
        method("HasNotificationWebhookMethod"),
    ]
};

/// `value` as a refusal quotes it (`String(value)`).
fn quoted(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_string(), js::to_string)
}

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// The type `value` names, when the server knows it.
fn known_rule_type(value: Option<&Value>) -> Option<RuleType> {
    let name = value?.as_str()?;
    RULE_TYPES.into_iter().find(|rule| rule.name == name)
}

/// The type a write sends (`assertKnownRuleType`).
fn sent_rule_type(value: Option<&Value>) -> Result<RuleType, DbError> {
    known_rule_type(value).ok_or_else(|| {
        bad(format!(
            "\"{}\" is not a compliance rule type.",
            quoted(value)
        ))
    })
}

fn known_channel(value: &Value) -> Option<&'static str> {
    let name = value.as_str()?;
    CHANNELS.into_iter().find(|channel| *channel == name)
}

fn sent_channel(value: &Value) -> Result<&'static str, DbError> {
    known_channel(value).ok_or_else(|| {
        bad(format!(
            "\"{}\" is not a notification channel a compliance rule can require.",
            js::to_string(value)
        ))
    })
}

/// The channels `values` name, each once, in the catalog's order (`normaliseChannels`).
fn in_catalog_order(values: &[Value]) -> Vec<&'static str> {
    CHANNELS
        .into_iter()
        .filter(|channel| values.iter().any(|value| value.as_str() == Some(channel)))
        .collect()
}

/// Writes `channels` in both columns: the list, and its first in the older one.
fn set_channels(data: &mut PgRow, channels: &[&str]) {
    data.insert("notificationChannels".to_string(), json!(channels));
    data.insert("notificationChannel".to_string(), json!(channels.first()));
}

/// Writes whichever channel column a write sends as the pair that is kept
/// (`normaliseChannelFields`): the list when it sends one, whatever single channel rides along.
fn normalise_channels(data: &mut PgRow) -> Result<(), DbError> {
    let list = data.get("notificationChannels").cloned();
    let single = data.get("notificationChannel").cloned();
    if list.is_none() && single.is_none() {
        return Ok(());
    }
    let single = match single {
        None | Some(Value::Null) => None,
        Some(single) => Some(sent_channel(&single)?),
    };
    let channels = match list {
        None => single.into_iter().collect(),
        Some(Value::Null) => Vec::new(),
        Some(Value::Array(sent)) => {
            for channel in &sent {
                sent_channel(channel)?;
            }
            in_catalog_order(&sent)
        }
        Some(_) => {
            return Err(bad(
                "The notification channels of a compliance rule must be a list of channels.",
            ))
        }
    };
    set_channels(data, &channels);
    Ok(())
}

/// The channels a stored rule requires (`getStoredChannels`): its list, unless the older column
/// no longer agrees with it - then what wrote the rule last knew only that column.
fn stored_channels(rule: &PgRow) -> Vec<&'static str> {
    let single = rule.get("notificationChannel").unwrap_or(&Value::Null);
    if let Some(Value::Array(list)) = rule.get("notificationChannels") {
        if list.first().unwrap_or(&Value::Null) == single {
            return in_catalog_order(list);
        }
    }
    known_channel(single).into_iter().collect()
}

/// The ids of a list of severities, in order, each once; anything else in it is left out
/// (`getIds`).
fn severity_ids(list: Option<&Value>) -> Vec<String> {
    let mut ids: Vec<String> = list
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(relation_id::read)
        .map(|id| id.trim().to_lowercase())
        .filter(|id| !id.is_empty())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Writes each severity list a write sends as the ids it names, each once
/// (`normaliseSeverityLists`). One that names something else is refused, not shortened: a rule
/// that lost its only severity would check every one.
fn normalise_severities(data: &mut PgRow) -> Result<(), DbError> {
    for kind in Severities::ALL {
        let sent = match data.get(kind.column()) {
            None => continue,
            Some(Value::Null) => Vec::new(),
            Some(Value::Array(sent)) => sent.clone(),
            Some(_) => {
                return Err(bad(format!(
                    "The {} severities of a compliance rule must be a list of severity ids.",
                    kind.noun()
                )))
            }
        };
        let mut ids: Vec<String> = Vec::with_capacity(sent.len());
        for item in &sent {
            let id = relation_id::read(item).ok_or_else(|| {
                bad(format!(
                    "Every {} severity of a compliance rule must be a severity id.",
                    kind.noun()
                ))
            })?;
            ids.push(id.trim().to_lowercase());
        }
        let ids = each_once(ids).into_iter();
        let ids: Vec<Value> = ids.map(|id| json!({ "_id": id })).collect();
        data.insert(kind.column().to_string(), Value::Array(ids));
    }
    Ok(())
}

/// Empties the options a rule of `rule_type` does not use (`clearOptionsThatDoNotApply`): those
/// `data` sends, or - with `unsent_too`, as a rule changes type - those it keeps as well.
fn clear_options_of_other_types(data: &mut PgRow, rule_type: RuleType, unsent_too: bool) {
    if rule_type.severities.is_none() && (unsent_too || data.contains_key("notificationChannels")) {
        set_channels(data, &[]);
    }
    for kind in Severities::ALL {
        let is_other = rule_type.severities != Some(kind);
        if is_other && (unsent_too || data.contains_key(kind.column())) {
            data.insert(kind.column().to_string(), json!([]));
        }
    }
}

/// What a rule checks (`ComplianceRuleScope`): two rules of a team with the same one are
/// duplicates.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Scope {
    rule_type: &'static str,
    channels: Vec<&'static str>,
    severity_ids: Vec<String>,
}

impl Scope {
    fn new(rule_type: RuleType, channels: Vec<&'static str>, severity_ids: Vec<String>) -> Self {
        let is_on_call = rule_type.severities.is_some();
        Self {
            rule_type: rule_type.name,
            channels: if is_on_call { channels } else { Vec::new() },
            severity_ids,
        }
    }

    /// What the stored rule `rule`, of `rule_type`, checks.
    fn of(rule_type: RuleType, rule: &PgRow) -> Self {
        Self::new(
            rule_type,
            stored_channels(rule),
            severity_ids(
                rule_type
                    .severities
                    .and_then(|kind| rule.get(kind.column())),
            ),
        )
    }
}

/// Whether `options` says that every severity of its rule was deleted.
fn is_marked(options: Option<&Value>) -> bool {
    options.and_then(|options| options.get(SEVERITIES_DELETED_OPTION)) == Some(&Value::Bool(true))
}

/// Whether a severity's deletion left `rule` with nothing to check (`isLeftWithoutSeverities`):
/// marked, and still without one. A mark on a rule that has severities again is stale.
fn is_left_without_severities(rule: &PgRow) -> bool {
    known_rule_type(rule.get("ruleType"))
        .and_then(|rule_type| rule_type.severities)
        .is_some_and(|kind| {
            is_marked(rule.get("options")) && severity_ids(rule.get(kind.column())).is_empty()
        })
}

/// `options` without the mark; `null` when nothing else is left.
fn without_mark(options: Option<&Value>) -> Value {
    let mut options = options
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    options.remove(SEVERITIES_DELETED_OPTION);
    if options.is_empty() {
        Value::Null
    } else {
        Value::Object(options)
    }
}

/// Takes the mark off the rules an update gives a scope again, in the same write
/// (`clearSeveritiesDeletedMark`).
fn clear_mark(data: &mut PgRow, rules: &[PgRow]) -> Result<(), DbError> {
    if let Some(options) = data.get("options") {
        if options.get(SEVERITIES_DELETED_OPTION).is_some() {
            let options = without_mark(Some(options));
            data.insert("options".to_string(), options);
        }
        return Ok(());
    }
    if !rules.iter().any(|rule| is_marked(rule.get("options"))) {
        return Ok(());
    }
    let mut kept = rules.iter().map(|rule| without_mark(rule.get("options")));
    let first = kept.next().unwrap_or(Value::Null);
    if kept.any(|options| options != first) {
        return Err(bad(OPTIONS_DIFFER));
    }
    data.insert("options".to_string(), first);
    Ok(())
}

/// What is read of a rule to tell what it checks.
fn rule_columns() -> Map<String, Value> {
    let mut read = columns(&[
        "_id",
        "teamId",
        "projectId",
        "ruleType",
        "notificationChannels",
        "notificationChannel",
        "options",
    ]);
    for kind in Severities::ALL {
        read.insert(kind.column().to_string(), json!({ "_id": true }));
    }
    read
}

/// Refuses a rule that checks what another of its team already checks (`assertNoIdenticalRule`).
async fn refuse_identical(
    ctx: &HookContext<'_>,
    (project_id, team_id): (&str, &str),
    scope: &Scope,
    except: Option<&str>,
) -> Result<(), DbError> {
    let mut query = columns(&[]);
    query.insert("projectId".to_string(), json!(project_id));
    query.insert("teamId".to_string(), json!(team_id));
    query.insert("ruleType".to_string(), json!(scope.rule_type));
    if let Some(id) = except {
        query.insert(
            "_id".to_string(),
            json!({ "_type": "NotEqual", "value": id }),
        );
    }
    let siblings = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&rule_columns()),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let is_taken = siblings.rows.iter().any(|sibling| {
        !is_left_without_severities(sibling)
            && known_rule_type(sibling.get("ruleType"))
                .is_some_and(|rule_type| Scope::of(rule_type, sibling) == *scope)
    });
    if is_taken {
        return Err(bad(DUPLICATE_RULE));
    }
    Ok(())
}

/// The hooks of `TeamComplianceSetting`.
#[derive(Debug, Clone, Copy, Default)]
pub struct TeamComplianceSettingHooks;

/// The severities of `kind` a row has once `update_by` is written: the list it sends, or the
/// row's own, with what it adds to and takes from it.
fn severities_after(update_by: &UpdateBy, rule: &PgRow, kind: Severities) -> Vec<String> {
    let column = kind.column();
    let mut ids = severity_ids(update_by.data.get(column).or_else(|| rule.get(column)));
    if let Some(change) = update_by
        .list_changes
        .as_ref()
        .and_then(|changes| changes.get(column))
    {
        ids.extend(change.add.iter().map(Uuid::to_string));
        ids.retain(|id| !change.remove.iter().any(|gone| gone.to_string() == *id));
        ids.sort();
        ids.dedup();
    }
    ids
}

/// Whether an update changes what its rules check.
fn changes_scope(update_by: &UpdateBy) -> bool {
    let sends = [
        "ruleType",
        "notificationChannels",
        "notificationChannel",
        "incidentSeverities",
        "alertSeverities",
    ]
    .iter()
    .any(|column| update_by.data.contains_key(*column));
    let edits_a_list = update_by.list_changes.as_ref().is_some_and(|changes| {
        Severities::ALL
            .iter()
            .any(|kind| changes.contains_key(kind.column()))
    });
    sends || edits_a_list
}

#[async_trait]
impl ModelHooks for TeamComplianceSettingHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let rule_type = sent_rule_type(data.get("ruleType"))?;
        normalise_channels(data)?;
        clear_options_of_other_types(data, rule_type, false);
        normalise_severities(data)?;
        let project_id = data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.tenant_id.clone())
            .ok_or_else(|| bad("Project ID is required."))?;
        let team_id = relation_id::read_consistent(data, &["teamId", "team"], "Team")?
            .ok_or_else(|| bad("Team ID is required."))?;
        let scope = Scope::of(rule_type, data);
        refuse_identical(&ctx, (&project_id, &team_id), &scope, None).await?;
        Ok(OnCreate::new(create_by))
    }

    /// Turning a rule off reads nothing: it must never fail for how the rule is set. Turning
    /// one on reads whether it still has something to check.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !changes_scope(&update_by) {
            if update_by.data.get("enabled") == Some(&Value::Bool(true)) {
                let rules = ctx
                    .service
                    .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &rule_columns())
                    .await?;
                if rules.iter().any(is_left_without_severities) {
                    return Err(bad(SEVERITIES_DELETED));
                }
            }
            return Ok(OnUpdate::new(update_by));
        }
        let new_type = match update_by.data.get("ruleType") {
            None => None,
            sent => Some(sent_rule_type(sent)?),
        };
        normalise_channels(&mut update_by.data)?;
        if let Some(new_type) = new_type {
            clear_options_of_other_types(&mut update_by.data, new_type, true);
        }
        let rules = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &rule_columns())
            .await?;
        if new_type.is_none() {
            // The options sent that the rules' type does not use are dropped, as on an add -
            // when they are all of one type: what is sent is written to each of them.
            let mut types = rules
                .iter()
                .filter_map(|rule| known_rule_type(rule.get("ruleType")));
            if let Some(first) = types.next().filter(|first| types.all(|of| of == *first)) {
                clear_options_of_other_types(&mut update_by.data, first, false);
            }
        }
        normalise_severities(&mut update_by.data)?;
        for rule in &rules {
            let rule_type = new_type.or_else(|| known_rule_type(rule.get("ruleType")));
            let id_in = |column: &str| rule.get(column).and_then(relation_id::read);
            let (Some(rule_type), Some(project_id), Some(team_id)) =
                (rule_type, id_in("projectId"), id_in("teamId"))
            else {
                continue;
            };
            let channels = if update_by.data.contains_key("notificationChannels") {
                stored_channels(&update_by.data)
            } else {
                stored_channels(rule)
            };
            let severities = rule_type
                .severities
                .map(|kind| severities_after(&update_by, rule, kind))
                .unwrap_or_default();
            let scope = Scope::new(rule_type, channels, severities);
            refuse_identical(
                &ctx,
                (&project_id, &team_id),
                &scope,
                id_in("_id").as_deref(),
            )
            .await?;
        }
        clear_mark(&mut update_by.data, &rules)?;
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_rules_channels_are_one_list_and_the_older_column_its_first() -> Result<(), DbError> {
        let mut data = row(json!({ "notificationChannels": ["Push", "Call", "Push"] }));
        normalise_channels(&mut data)?;
        assert_eq!(data["notificationChannels"], json!(["Call", "Push"]));
        assert_eq!(data["notificationChannel"], json!("Call"));
        assert_eq!(stored_channels(&data), ["Call", "Push"]);
        // What wrote the rule last knew only the older column.
        data.insert("notificationChannel".to_string(), json!("SMS"));
        assert_eq!(stored_channels(&data), ["SMS"]);

        let mut none = row(json!({ "notificationChannel": null }));
        normalise_channels(&mut none)?;
        assert_eq!(none["notificationChannels"], json!([]));
        for (sent, refused) in [
            (
                json!({ "notificationChannels": ["Fax"] }),
                "\"Fax\" is not a notification channel a compliance rule can require.",
            ),
            (
                json!({ "notificationChannels": "Call" }),
                "The notification channels of a compliance rule must be a list of channels.",
            ),
        ] {
            assert_eq!(normalise_channels(&mut row(sent)), Err(bad(refused)));
        }
        Ok(())
    }

    #[test]
    fn a_severity_list_names_severities_only() {
        let mut data = row(
            json!({ "incidentSeverities": ["B", { "_id": "a" }, "b"], "alertSeverities": null }),
        );
        assert_eq!(normalise_severities(&mut data), Ok(()));
        assert_eq!(
            data["incidentSeverities"],
            json!([{ "_id": "b" }, { "_id": "a" }])
        );
        assert_eq!(data["alertSeverities"], json!([]));
        assert_eq!(
            normalise_severities(&mut row(json!({ "alertSeverities": [7] }))),
            Err(bad(
                "Every alert severity of a compliance rule must be a severity id."
            ))
        );
    }

    #[test]
    fn one_update_of_rules_with_different_options_cannot_unmark_them() {
        let marked = |other: Value| {
            let mut options = row(other);
            options.insert(SEVERITIES_DELETED_OPTION.to_string(), json!(true));
            row(json!({ "options": options }))
        };
        let mut data = PgRow::new();
        assert_eq!(
            clear_mark(&mut data, &[marked(json!({ "note": 1 }))]),
            Ok(())
        );
        assert_eq!(data["options"], json!({ "note": 1 }));
        let rules = [marked(json!({})), marked(json!({ "note": 1 }))];
        assert_eq!(
            clear_mark(&mut PgRow::new(), &rules),
            Err(bad(OPTIONS_DIFFER))
        );
        let mut clean = PgRow::new();
        assert_eq!(clear_mark(&mut clean, &[row(json!({}))]), Ok(()));
        assert!(!clean.contains_key("options"));

        // Exercise remaining Severities, RuleType, single notificationChannel, bad severities, and severities_after list_changes.
        assert_eq!(Severities::Incident.noun(), "incident");
        assert_eq!(Severities::Alert.noun(), "alert");
        assert!(sent_rule_type(None).is_err());
        assert!(sent_rule_type(Some(&json!("UnknownRule"))).is_err());
        let mut single_ch = row(json!({ "notificationChannel": "SMS" }));
        assert_eq!(normalise_channels(&mut single_ch), Ok(()));
        assert_eq!(single_ch["notificationChannels"], json!(["SMS"]));
        assert!(normalise_channels(&mut row(json!({ "notificationChannel": "Fax" }))).is_err());
        assert!(
            normalise_severities(&mut row(json!({ "incidentSeverities": "not-list" }))).is_err()
        );
        assert!(normalise_severities(&mut row(json!({ "incidentSeverities": [7] }))).is_err());

        let add_id = Uuid::new_v4();
        let rem_id = Uuid::new_v4();
        let mut list_changes = std::collections::BTreeMap::new();
        list_changes.insert(
            "incidentSeverities".to_string(),
            ou_db_pg::ListChange {
                add: vec![add_id],
                remove: vec![rem_id],
            },
        );
        let mut upd = UpdateBy::new(Map::new(), Map::new(), InteractionProps::root());
        upd.list_changes = Some(list_changes);
        assert!(changes_scope(&upd));
        let after = severities_after(
            &upd,
            &row(json!({ "incidentSeverities": [rem_id.to_string()] })),
            Severities::Incident,
        );
        assert_eq!(after, vec![add_id.to_string()]);
    }

    #[test]
    fn many_severities_of_a_rule_are_read_in_a_time_in_line_with_their_number(
    ) -> Result<(), DbError> {
        let ids = ou_testkit::very_many_ids();
        let twice = [ids.as_slice(), &[ids[10].to_uppercase()]].concat();
        let mut rule = row(json!({ "incidentSeverities": twice }));
        normalise_severities(&mut rule)?;
        let kept = rule.get("incidentSeverities").and_then(Value::as_array);
        assert_eq!(kept.map(Vec::len), Some(ids.len()));
        Ok(())
    }
}
