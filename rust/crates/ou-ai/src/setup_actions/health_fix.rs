//! `apply_setup_health_fix` (Node's `SetupHealthFixTools`, #11669): turns actionable Setup Health
//! findings into explicit approval-gated actions run as the signed-in person:
//!
//! 1. `turn_on_channel`: enables SMS, Call, WhatsApp, or Telegram notifications for the project
//!    (`ProjectService.updateOneById` with the caller's props).
//! 2. `create_on_call_rule`: creates an Incident and/or Alert On-Call Rule so an existing
//!    on-call policy is triggered for every new event (or for named monitors).

use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, CreateBy, DbError, UpdateBy};
use ou_i18n::{to_supported_language, ServerTranslator};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::cards::{ActionCard, LinePart};
use super::reads::{
    read_as_person, read_as_person_with_select, read_setup_records_language, row_flag, row_id,
    LIMIT_PER_PROJECT,
};
use super::slo::read_names;
use super::words::{json_text, list, quoted_name, term_in_sentence, text, CardWords, Sentence};
use super::{
    arg_string, create_permissions, ActionFailure, ActionResult, Prepared, SetupAction,
    SetupActionContext, SetupRefusal,
};

/// The tool's name (`APPLY_SETUP_HEALTH_FIX_TOOL_NAME`).
pub const APPLY_SETUP_HEALTH_FIX: &str = "apply_setup_health_fix";

/// Where it runs in a plan (`SETUP_PLAN_ORDER.setupHealthFix`).
const PLAN_ORDER: u32 = 14;

/// Maximum length for generated catch-all rule names (`RULE_NAME_MAX_LENGTH` = `ColumnLength.ShortText` = 100).
const RULE_NAME_MAX_LENGTH: usize = 100;

const DESCRIPTION: &str = "Apply a 1-click fix for an actionable Setup Health finding, always gated by an approval card in every permission mode. Supports: (1) fix='turn_on_channel' to enable SMS, Call, WhatsApp, or Telegram notifications for the project; (2) fix='create_on_call_rule' to create an Incident and/or Alert On-Call Rule that pages an existing on-call policy (catch-all or scoped to specific monitors).";

const TURN_ON_CHANNEL_TITLE: &str = "Turn on {{channel}} notifications for this project";
const CREATE_ON_CALL_RULE_TITLE: &str = "Create on-call rule for policy {{policy}}";
const APPLY_UNNAMED_TITLE: &str = "Apply a Setup Health fix";

const CHANNEL_TURNED_ON_LINE: &str =
    "Turns on {{channel}} notifications for every responder in this project.";
const CHANNEL_MAY_USE_BALANCE_LINE: &str =
    "Messages sent on this channel may use your project's notification balance.";
const CREATES_CATCH_ALL_INCIDENT_LINE: &str =
    "Creates an incident on-call rule that pages {{policy}} for every new incident.";
const CREATES_CATCH_ALL_ALERT_LINE: &str =
    "Creates an alert on-call rule that pages {{policy}} for every new alert.";
const CREATES_MONITOR_INCIDENT_LINE: &str =
    "Creates an incident on-call rule that pages {{policy}} for {{monitors}}.";
const CREATES_MONITOR_ALERT_LINE: &str =
    "Creates an alert on-call rule that pages {{policy}} for {{monitors}}.";

const TURNED_ON_CHANNEL_CITATION: &str = "Turned on {{channel}} notifications";
const CREATED_ON_CALL_RULE_CITATION: &str = "Created on-call rule for \"{{policy}}\"";

const SETUP_HEALTH_KIND: &str = "Setup Health";
const CHANNEL_ENABLED_CARD_TITLE: &str = "Notification channel enabled";
const CHANNEL_ENABLED_CARD_LINE: &str = "{{channel}} notifications turned on for this project";
const ON_CALL_RULE_CREATED_CARD_TITLE: &str = "On-call rule created";
const ON_CALL_RULE_CREATED_CARD_LINE: &str = "Pages {{policy}} for matching events";

const NOTIFICATION_CHANNELS_DASHBOARD_PATH: &str =
    "/dashboard/:projectId/settings/notification-settings";
const INCIDENT_ON_CALL_RULES_PATH: &str = "/dashboard/:projectId/incidents/settings/on-call-rules";
const ALERT_ON_CALL_RULES_PATH: &str = "/dashboard/:projectId/alerts/settings/on-call-rules";

const NOTIFICATION_CHANNEL_UPDATE_PERMISSIONS: &[&str] =
    &["ProjectOwner", "BillingAdmin", "ManageProjectBilling"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FixKind {
    TurnOnChannel,
    CreateOnCallRule,
}

impl FixKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::TurnOnChannel => "turn_on_channel",
            Self::CreateOnCallRule => "create_on_call_rule",
        }
    }

    fn read(args: &Map<String, Value>) -> Option<Self> {
        match arg_string(args, "fix")?.to_lowercase().as_str() {
            "turn_on_channel" => Some(Self::TurnOnChannel),
            "create_on_call_rule" => Some(Self::CreateOnCallRule),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FixableChannel {
    Sms,
    Call,
    WhatsApp,
    Telegram,
}

impl FixableChannel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Sms => "sms",
            Self::Call => "call",
            Self::WhatsApp => "whatsapp",
            Self::Telegram => "telegram",
        }
    }

    fn project_column(self) -> &'static str {
        match self {
            Self::Sms => "enableSmsNotifications",
            Self::Call => "enableCallNotifications",
            Self::WhatsApp => "enableWhatsAppNotifications",
            Self::Telegram => "enableTelegramNotifications",
        }
    }

    fn channel_term(self) -> &'static str {
        match self {
            Self::Sms => "SMS",
            Self::Call => "Phone call",
            Self::WhatsApp => "WhatsApp",
            Self::Telegram => "Telegram",
        }
    }

    fn read(args: &Map<String, Value>) -> Option<Self> {
        match arg_string(args, "channel")?.to_lowercase().as_str() {
            "sms" => Some(Self::Sms),
            "call" => Some(Self::Call),
            "whatsapp" => Some(Self::WhatsApp),
            "telegram" => Some(Self::Telegram),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuleTarget {
    Incident,
    Alert,
    Both,
}

impl RuleTarget {
    fn read(args: &Map<String, Value>) -> Self {
        match arg_string(args, "target")
            .unwrap_or_default()
            .to_lowercase()
            .as_str()
        {
            "incident" => Self::Incident,
            "alert" => Self::Alert,
            _ => Self::Both,
        }
    }
}

#[derive(Debug, Clone)]
enum FixPlan {
    TurnOnChannel {
        channel: FixableChannel,
    },
    CreateOnCallRule {
        policy_id: Uuid,
        policy_name: String,
        create_incident_rule: bool,
        create_alert_rule: bool,
        monitors: Vec<(Uuid, String)>,
    },
}

#[derive(Debug, Clone)]
enum FixReading {
    Refused(SetupRefusal),
    Plan(FixPlan),
}

fn relation_ids(row: &Map<String, Value>, key: &str) -> Vec<String> {
    row.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(ou_db_pg::relation_id::read)
        .map(|id| id.to_lowercase())
        .collect()
}

/// Whether an existing `IncidentOnCallRule` or `AlertOnCallRule` already covers `policy_id` for
/// `monitor_ids` (`ruleAlreadyCoversPolicy`).
fn rule_already_covers_policy(
    rule: &Map<String, Value>,
    policy_id: &str,
    monitor_ids: &[String],
) -> bool {
    if rule.get("isEnabled") == Some(&Value::Bool(false)) {
        return false;
    }
    let policy_lower = policy_id.to_lowercase();
    if !relation_ids(rule, "onCallDutyPolicies").contains(&policy_lower) {
        return false;
    }
    let has_extra_filters = !relation_ids(rule, "incidentSeverities").is_empty()
        || !relation_ids(rule, "alertSeverities").is_empty()
        || !relation_ids(rule, "incidentLabels").is_empty()
        || !relation_ids(rule, "alertLabels").is_empty()
        || !relation_ids(rule, "monitorLabels").is_empty();
    if has_extra_filters {
        return false;
    }
    let rule_monitor_ids = relation_ids(rule, "monitors");
    if monitor_ids.is_empty() {
        return rule_monitor_ids.is_empty();
    }
    if rule_monitor_ids.is_empty() {
        return true;
    }
    monitor_ids
        .iter()
        .all(|id| rule_monitor_ids.contains(&id.to_lowercase()))
}

fn catch_all_rule_name(translator: ServerTranslator, template: &str, policy_name: &str) -> String {
    let normalized = policy_name.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        let fallback = translator.translate_text("the new on-call policy");
        return translator.translate_template(template, &[("policy", fallback.as_str())]);
    }
    let around = translator
        .translate_template(template, &[("policy", "x")])
        .chars()
        .count()
        .saturating_sub(1);
    let room = RULE_NAME_MAX_LENGTH.saturating_sub(around).max(2);
    let shown = if normalized.chars().count() <= room {
        normalized
    } else {
        let prefix: String = normalized
            .chars()
            .take(room.saturating_sub(1))
            .collect::<String>()
            .trim_end()
            .to_string();
        format!("{prefix}…")
    };
    translator.translate_template(template, &[("policy", shown.as_str())])
}

async fn read_setup_health_fix_plan(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<FixReading, DbError> {
    let Some(fix) = FixKind::read(args) else {
        return Ok(FixReading::Refused(SetupRefusal::told(
            "Nothing proposed: set fix to one of turn_on_channel, create_on_call_rule.",
        )));
    };

    if fix == FixKind::TurnOnChannel {
        let Some(channel) = FixableChannel::read(args) else {
            return Ok(FixReading::Refused(SetupRefusal::told(
                "Nothing proposed: set channel to one of sms, call, whatsapp, telegram.",
            )));
        };
        let column = channel.project_column();
        let project_table = find_table("Project")
            .ok_or_else(|| DbError::Database("the Project table is not known".to_string()))?;
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert(column.to_string(), Value::Bool(true));
        let project = ctx
            .service
            .find_one_by_id(project_table, ctx.project_id, Some(&select), &ctx.props)
            .await?;
        if project.as_ref().is_some_and(|row| row_flag(row, column)) {
            return Ok(FixReading::Refused(SetupRefusal::told(format!(
                "Nothing proposed: {} notifications are already turned on for this project.",
                channel.channel_term()
            ))));
        }
        return Ok(FixReading::Plan(FixPlan::TurnOnChannel { channel }));
    }

    // create_on_call_rule
    let target = RuleTarget::read(args);
    let policy_query = arg_string(args, "policy").unwrap_or_default();
    let mut policy_filter = Map::new();
    policy_filter.insert("isArchived".to_string(), Value::Bool(false));
    let policies = read_as_person(
        ctx,
        "OnCallDutyPolicy",
        policy_filter,
        &["_id", "name"],
        Some(("name", "ASC")),
        LIMIT_PER_PROJECT,
    )
    .await?;

    if policies.is_empty() {
        return Ok(FixReading::Refused(SetupRefusal::told(
            "Nothing proposed: this project has no active on-call policies yet. Use set_up_paging to create the first on-call policy and catch-all rules together.",
        )));
    }

    let policy_names = || {
        policies
            .iter()
            .map(|row| {
                format!(
                    "\"{}\"",
                    row.get("name").and_then(Value::as_str).unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    };

    let selected = if !policy_query.is_empty() {
        let wanted = policy_query.to_lowercase();
        match policies.iter().find(|row| {
            row.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| name.trim().to_lowercase() == wanted)
        }) {
            Some(row) => row,
            None => {
                return Ok(FixReading::Refused(SetupRefusal::told(format!(
                    "Nothing proposed: no active on-call policy named \"{policy_query}\" was found. Active policies: {}.",
                    policy_names()
                ))));
            }
        }
    } else if policies.len() == 1 {
        &policies[0]
    } else {
        return Ok(FixReading::Refused(SetupRefusal::told(format!(
            "Nothing proposed: this project has {} active on-call policies ({}). Name which policy the rule should page.",
            policies.len(),
            policy_names()
        ))));
    };

    let policy_id = row_id(selected, "_id")
        .ok_or_else(|| DbError::Database("active on-call policy has no id".to_string()))?;
    let policy_name = selected
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or("On-call policy")
        .to_string();

    let requested_monitors = read_names(args, "monitors");
    let mut resolved_monitors: Vec<(Uuid, String)> = Vec::new();
    if !requested_monitors.is_empty() {
        let all_monitors = read_as_person(
            ctx,
            "Monitor",
            Map::new(),
            &["_id", "name"],
            Some(("name", "ASC")),
            LIMIT_PER_PROJECT,
        )
        .await?;
        let mut not_found = Vec::new();
        for wanted in &requested_monitors {
            let lower = wanted.to_lowercase();
            let matched = all_monitors.iter().find(|row| {
                row.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.trim().to_lowercase() == lower)
            });
            if let Some(row) = matched {
                if let Some(id) = row_id(row, "_id") {
                    let name = row
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(wanted)
                        .to_string();
                    resolved_monitors.push((id, name));
                    continue;
                }
            }
            not_found.push(wanted.clone());
        }
        if resolved_monitors.is_empty() {
            return Ok(FixReading::Refused(SetupRefusal::told(format!(
                "Nothing proposed: none of the named monitors were found in this project ({}). Call query_monitors to list monitor names, or omit monitors to create a catch-all rule.",
                not_found.join(", ")
            ))));
        }
    }

    let want_incident = matches!(target, RuleTarget::Incident | RuleTarget::Both);
    let want_alert = matches!(target, RuleTarget::Alert | RuleTarget::Both);
    let monitor_ids: Vec<String> = resolved_monitors
        .iter()
        .map(|(id, _)| id.to_string())
        .collect();

    let incident_select: Map<String, Value> = serde_json::from_value(json!({
        "_id": true,
        "isEnabled": true,
        "monitors": { "_id": true },
        "incidentSeverities": { "_id": true },
        "incidentLabels": { "_id": true },
        "monitorLabels": { "_id": true },
        "onCallDutyPolicies": { "_id": true },
    }))
    .unwrap_or_default();
    let alert_select: Map<String, Value> = serde_json::from_value(json!({
        "_id": true,
        "isEnabled": true,
        "monitors": { "_id": true },
        "alertSeverities": { "_id": true },
        "alertLabels": { "_id": true },
        "monitorLabels": { "_id": true },
        "onCallDutyPolicies": { "_id": true },
    }))
    .unwrap_or_default();

    let existing_incident_rules = if want_incident {
        read_as_person_with_select(
            ctx,
            "IncidentOnCallRule",
            Map::new(),
            incident_select,
            None,
            LIMIT_PER_PROJECT,
        )
        .await?
    } else {
        Vec::new()
    };
    let existing_alert_rules = if want_alert {
        read_as_person_with_select(
            ctx,
            "AlertOnCallRule",
            Map::new(),
            alert_select,
            None,
            LIMIT_PER_PROJECT,
        )
        .await?
    } else {
        Vec::new()
    };

    let policy_id_str = policy_id.to_string();
    let incident_covered = want_incident
        && existing_incident_rules
            .iter()
            .any(|rule| rule_already_covers_policy(rule, &policy_id_str, &monitor_ids));
    let alert_covered = want_alert
        && existing_alert_rules
            .iter()
            .any(|rule| rule_already_covers_policy(rule, &policy_id_str, &monitor_ids));

    let create_incident_rule = want_incident && !incident_covered;
    let create_alert_rule = want_alert && !alert_covered;

    if !create_incident_rule && !create_alert_rule {
        return Ok(FixReading::Refused(SetupRefusal::told(format!(
            "Nothing proposed: an enabled on-call rule already pages \"{policy_name}\" for those events."
        ))));
    }

    Ok(FixReading::Plan(FixPlan::CreateOnCallRule {
        policy_id,
        policy_name,
        create_incident_rule,
        create_alert_rule,
        monitors: resolved_monitors,
    }))
}

/// `apply_setup_health_fix`.
#[derive(Debug, Clone, Copy)]
pub struct ApplySetupHealthFix;

#[async_trait]
impl SetupAction for ApplySetupHealthFix {
    fn name(&self) -> &'static str {
        APPLY_SETUP_HEALTH_FIX
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "fix": {
                    "type": "string",
                    "enum": ["turn_on_channel", "create_on_call_rule"],
                    "description": "Which Setup Health fix to apply: turn_on_channel or create_on_call_rule."
                },
                "channel": {
                    "type": "string",
                    "enum": ["sms", "call", "whatsapp", "telegram"],
                    "description": "For turn_on_channel: notification channel to turn on (sms, call, whatsapp, or telegram)."
                },
                "policy": {
                    "type": "string",
                    "description": "For create_on_call_rule: name of the active on-call policy to page. May be omitted if the project has only one active policy."
                },
                "target": {
                    "type": "string",
                    "enum": ["incident", "alert", "both"],
                    "description": "For create_on_call_rule: create an incident rule, an alert rule, or both. Defaults to both."
                },
                "monitors": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "For create_on_call_rule: optional monitor names to scope the rule to. Omit to create a catch-all rule for every new incident/alert."
                }
            },
            "required": ["fix"]
        })
    }

    fn required_permission_groups(&self, args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        match FixKind::read(args) {
            Some(FixKind::CreateOnCallRule) => {
                let target = RuleTarget::read(args);
                let mut groups = Vec::new();
                if matches!(target, RuleTarget::Incident | RuleTarget::Both) {
                    groups.push(create_permissions("IncidentOnCallRule"));
                }
                if matches!(target, RuleTarget::Alert | RuleTarget::Both) {
                    groups.push(create_permissions("AlertOnCallRule"));
                }
                groups
            }
            _ => vec![NOTIFICATION_CHANNEL_UPDATE_PERMISSIONS.to_vec()],
        }
    }

    fn products(&self) -> &'static [ProductKey] {
        &[]
    }

    fn plan_order(&self) -> u32 {
        PLAN_ORDER
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        match FixKind::read(args) {
            Some(FixKind::TurnOnChannel) => {
                if let Some(channel) = FixableChannel::read(args) {
                    return Sentence::of(
                        TURN_ON_CHANNEL_TITLE,
                        vec![("channel", term_in_sentence(channel.channel_term()))],
                    );
                }
            }
            Some(FixKind::CreateOnCallRule) => {
                if let Some(policy) = arg_string(args, "policy") {
                    return Sentence::of(
                        CREATE_ON_CALL_RULE_TITLE,
                        vec![("policy", json_text(policy))],
                    );
                }
            }
            None => {}
        }
        Sentence::plain(APPLY_UNNAMED_TITLE)
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        let Ok(FixReading::Plan(plan)) = read_setup_health_fix_plan(&args, ctx).await else {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
                not_run_without_approval: None,
            };
        };
        let mut arguments = args;
        match plan {
            FixPlan::TurnOnChannel { channel } => {
                arguments.insert("fix".to_string(), json!(FixKind::TurnOnChannel.as_str()));
                arguments.insert("channel".to_string(), json!(channel.as_str()));
                let term = term_in_sentence(channel.channel_term());
                Prepared {
                    arguments,
                    words: CardWords {
                        title: Some(Sentence::of(
                            TURN_ON_CHANNEL_TITLE,
                            vec![("channel", term.clone())],
                        )),
                        description: vec![
                            Sentence::of(CHANNEL_TURNED_ON_LINE, vec![("channel", term)]),
                            Sentence::plain(CHANNEL_MAY_USE_BALANCE_LINE),
                        ],
                        named_arguments: vec!["fix".to_string(), "channel".to_string()],
                        described_arguments: Vec::new(),
                        ..CardWords::default()
                    },
                    not_run_without_approval: None,
                }
            }
            FixPlan::CreateOnCallRule {
                policy_name,
                create_incident_rule,
                create_alert_rule,
                monitors,
                ..
            } => {
                arguments.insert("fix".to_string(), json!(FixKind::CreateOnCallRule.as_str()));
                arguments.insert("policy".to_string(), json!(policy_name));
                let monitor_list = (!monitors.is_empty())
                    .then(|| list(monitors.iter().map(|(_, name)| quoted_name(name)).collect()));
                let mut lines = Vec::new();
                if create_incident_rule {
                    lines.push(match &monitor_list {
                        Some(mon_list) => Sentence::of(
                            CREATES_MONITOR_INCIDENT_LINE,
                            vec![
                                ("policy", json_text(&policy_name)),
                                ("monitors", mon_list.clone()),
                            ],
                        ),
                        None => Sentence::of(
                            CREATES_CATCH_ALL_INCIDENT_LINE,
                            vec![("policy", json_text(&policy_name))],
                        ),
                    });
                }
                if create_alert_rule {
                    lines.push(match &monitor_list {
                        Some(mon_list) => Sentence::of(
                            CREATES_MONITOR_ALERT_LINE,
                            vec![
                                ("policy", json_text(&policy_name)),
                                ("monitors", mon_list.clone()),
                            ],
                        ),
                        None => Sentence::of(
                            CREATES_CATCH_ALL_ALERT_LINE,
                            vec![("policy", json_text(&policy_name))],
                        ),
                    });
                }
                Prepared {
                    arguments,
                    words: CardWords {
                        title: Some(Sentence::of(
                            CREATE_ON_CALL_RULE_TITLE,
                            vec![("policy", json_text(&policy_name))],
                        )),
                        description: lines,
                        named_arguments: vec!["fix".to_string(), "policy".to_string()],
                        described_arguments: vec!["target".to_string(), "monitors".to_string()],
                        ..CardWords::default()
                    },
                    not_run_without_approval: None,
                }
            }
        }
    }

    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        match read_setup_health_fix_plan(args, ctx).await {
            Ok(FixReading::Refused(refusal)) => Some(refusal),
            _ => None,
        }
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        let plan = match read_setup_health_fix_plan(args, ctx).await? {
            FixReading::Refused(refusal) => return Err(ActionFailure::BadData(refusal.told_model)),
            FixReading::Plan(plan) => plan,
        };
        let mut props = ctx.props.clone();
        props.tenant_id = Some(ctx.project_id.to_string());

        match plan {
            FixPlan::TurnOnChannel { channel } => {
                let project_table = find_table("Project").ok_or_else(|| {
                    ActionFailure::Failed("the Project table is not known".to_string())
                })?;
                let mut data = Map::new();
                data.insert(channel.project_column().to_string(), Value::Bool(true));
                let mut query = Map::new();
                query.insert("_id".to_string(), json!(ctx.project_id.to_string()));
                ctx.service
                    .update_by(project_table, UpdateBy::new(query, data, props))
                    .await
                    .map_err(ActionFailure::from)?;
                let channel_term = term_in_sentence(channel.channel_term());
                let target = json!({
                    "type": "DashboardPage",
                    "params": {
                        "path": NOTIFICATION_CHANNELS_DASHBOARD_PATH,
                        "title": "Notification Channels"
                    }
                });
                Ok(ActionResult {
                    text_for_llm: format!(
                        "Turned on {} notifications for this project.",
                        channel.channel_term()
                    ),
                    row_count: 1,
                    citation: Sentence::of(
                        TURNED_ON_CHANNEL_CITATION,
                        vec![("channel", channel_term.clone())],
                    ),
                    citation_target: Some(target.clone()),
                    card: Some(ActionCard {
                        title: CHANNEL_ENABLED_CARD_TITLE,
                        heading: channel.channel_term().to_string(),
                        kind: SETUP_HEALTH_KIND,
                        line: vec![LinePart::Sentence(Sentence::of(
                            CHANNEL_ENABLED_CARD_LINE,
                            vec![("channel", channel_term)],
                        ))],
                        facts: None,
                        link: Some(target),
                        test_page: None,
                    }),
                    record_seen: None,
                })
            }
            FixPlan::CreateOnCallRule {
                policy_id,
                policy_name,
                create_incident_rule,
                create_alert_rule,
                monitors,
            } => {
                let language = read_setup_records_language(ctx).await;
                let translator = ServerTranslator::for_reader(
                    language.as_deref().and_then(to_supported_language),
                );
                let monitor_ids: Vec<String> =
                    monitors.iter().map(|(id, _)| id.to_string()).collect();
                let monitor_suffix = monitors
                    .iter()
                    .map(|(_, name)| name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut created_descriptions = Vec::new();

                if create_incident_rule {
                    let table = find_table("IncidentOnCallRule").ok_or_else(|| {
                        ActionFailure::Failed(
                            "the IncidentOnCallRule table is not known".to_string(),
                        )
                    })?;
                    let name = if monitor_suffix.is_empty() {
                        catch_all_rule_name(
                            translator,
                            "Page {{policy}} for every incident",
                            &policy_name,
                        )
                    } else {
                        format!("Page {policy_name} for incidents on {monitor_suffix}")
                    };
                    let description = if monitor_suffix.is_empty() {
                        translator.translate_text(
                            "Pages this on-call policy for every new incident. Added when the policy was created.",
                        )
                    } else {
                        format!(
                            "Automatically pages {policy_name} for incidents from {monitor_suffix}."
                        )
                    };
                    let mut data = Map::new();
                    data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
                    data.insert("name".to_string(), json!(name));
                    data.insert("description".to_string(), json!(description));
                    data.insert("isEnabled".to_string(), Value::Bool(true));
                    data.insert(
                        "onCallDutyPolicies".to_string(),
                        json!([policy_id.to_string()]),
                    );
                    if !monitor_ids.is_empty() {
                        data.insert("monitors".to_string(), json!(monitor_ids));
                    }
                    let created = ctx
                        .service
                        .create_with(table, CreateBy::new(data, props.clone()))
                        .await
                        .map_err(ActionFailure::from)?;
                    let created_name = created
                        .record
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&name);
                    created_descriptions.push(format!("Incident On-Call Rule \"{created_name}\""));
                }

                if create_alert_rule {
                    let table = find_table("AlertOnCallRule").ok_or_else(|| {
                        ActionFailure::Failed("the AlertOnCallRule table is not known".to_string())
                    })?;
                    let name = if monitor_suffix.is_empty() {
                        catch_all_rule_name(
                            translator,
                            "Page {{policy}} for every alert",
                            &policy_name,
                        )
                    } else {
                        format!("Page {policy_name} for alerts on {monitor_suffix}")
                    };
                    let description = if monitor_suffix.is_empty() {
                        translator.translate_text(
                            "Pages this on-call policy for every new alert. Added when the policy was created.",
                        )
                    } else {
                        format!(
                            "Automatically pages {policy_name} for alerts from {monitor_suffix}."
                        )
                    };
                    let mut data = Map::new();
                    data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
                    data.insert("name".to_string(), json!(name));
                    data.insert("description".to_string(), json!(description));
                    data.insert("isEnabled".to_string(), Value::Bool(true));
                    data.insert(
                        "onCallDutyPolicies".to_string(),
                        json!([policy_id.to_string()]),
                    );
                    if !monitor_ids.is_empty() {
                        data.insert("monitors".to_string(), json!(monitor_ids));
                    }
                    let created = ctx
                        .service
                        .create_with(table, CreateBy::new(data, props))
                        .await
                        .map_err(ActionFailure::from)?;
                    let created_name = created
                        .record
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&name);
                    created_descriptions.push(format!("Alert On-Call Rule \"{created_name}\""));
                }

                let rules_path = if create_incident_rule {
                    INCIDENT_ON_CALL_RULES_PATH
                } else {
                    ALERT_ON_CALL_RULES_PATH
                };
                let target = json!({
                    "type": "DashboardPage",
                    "params": {
                        "path": rules_path,
                        "title": "On-Call Rules"
                    }
                });
                Ok(ActionResult {
                    text_for_llm: format!(
                        "Created {} paging \"{policy_name}\".",
                        created_descriptions.join(" and ")
                    ),
                    row_count: created_descriptions.len(),
                    citation: Sentence::of(
                        CREATED_ON_CALL_RULE_CITATION,
                        vec![("policy", text(&policy_name))],
                    ),
                    citation_target: Some(target.clone()),
                    card: Some(ActionCard {
                        title: ON_CALL_RULE_CREATED_CARD_TITLE,
                        heading: policy_name.clone(),
                        kind: SETUP_HEALTH_KIND,
                        line: vec![LinePart::Sentence(Sentence::of(
                            ON_CALL_RULE_CREATED_CARD_LINE,
                            vec![("policy", json_text(&policy_name))],
                        ))],
                        facts: None,
                        link: Some(target),
                        test_page: None,
                    }),
                    record_seen: None,
                })
            }
        }
    }
}

#[cfg(test)]
#[path = "health_fix_coverage_tests.rs"]
mod coverage_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_coverage_matches_catch_all_and_monitor_scoped_rules() {
        let policy = Uuid::new_v4().to_string();
        let monitor_a = Uuid::new_v4().to_string();
        let monitor_b = Uuid::new_v4().to_string();
        let catch_all = serde_json::from_value(json!({
            "isEnabled": true,
            "onCallDutyPolicies": [{ "_id": policy }],
            "monitors": [],
            "incidentSeverities": [],
            "incidentLabels": [],
            "monitorLabels": []
        }))
        .unwrap_or_default();
        assert!(rule_already_covers_policy(&catch_all, &policy, &[]));
        assert!(rule_already_covers_policy(
            &catch_all,
            &policy,
            std::slice::from_ref(&monitor_a)
        ));

        let scoped = serde_json::from_value(json!({
            "isEnabled": true,
            "onCallDutyPolicies": [{ "_id": policy }],
            "monitors": [{ "_id": monitor_a }],
        }))
        .unwrap_or_default();
        assert!(!rule_already_covers_policy(&scoped, &policy, &[]));
        assert!(rule_already_covers_policy(
            &scoped,
            &policy,
            std::slice::from_ref(&monitor_a)
        ));
        assert!(!rule_already_covers_policy(
            &scoped,
            &policy,
            &[monitor_a, monitor_b]
        ));
    }
}
