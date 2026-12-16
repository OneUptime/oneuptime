//! Dynamic resource catalog derived directly from `ou-schema-ir`, plus field flag
//! parsing, select-field generation, person email resolution, and delete choices
//! matching `packages/CLI` (`#13728`).

use crate::client::ApiClient;
use crate::commander::{Given, OptionSpec, Parsed};
use crate::error::CliError;
use ou_schema_ir::{
    ChTableDescriptor, PgColumnDescriptor, PgRelationDescriptor, PgTableDescriptor,
};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Whether a CLI resource backs a PostgreSQL model or ClickHouse analytics model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourceModelType {
    /// PostgreSQL `DatabaseModels` resource.
    Database,
    /// ClickHouse `AnalyticsModels` resource.
    Analytics,
}

/// Action subcommands supported on a resource (e.g. `incident acknowledge`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionSpecKind {
    /// Incident (`INC-N`), supports acknowledge/resolve/add-note (public + internal).
    Incident,
    /// Alert (`ALT-N`), supports acknowledge/resolve/add-note (internal only).
    Alert,
    /// Incident episode (`IE-N`), supports acknowledge/resolve/add-note (public + internal).
    IncidentEpisode,
    /// Alert episode (`AE-N`), supports acknowledge/resolve/add-note (internal only).
    AlertEpisode,
    /// Scheduled maintenance (`SM-N`), supports start/end/add-note (public + internal).
    ScheduledMaintenance,
}

impl ActionSpecKind {
    /// Returns the list of action subcommand names for this resource.
    pub fn action_names(self) -> &'static [&'static str] {
        match self {
            Self::Incident | Self::Alert | Self::IncidentEpisode | Self::AlertEpisode => {
                &["acknowledge", "resolve", "add-note"]
            }
            Self::ScheduledMaintenance => &["start", "end", "add-note"],
        }
    }

    /// The columns a friendly ID is read from, and an example of one, as
    /// `FRIENDLY_ID_COLUMNS` in `packages/CLI/Commands/ActionCommands.ts` names them.
    pub fn friendly_id_columns(self) -> FriendlyIdColumns {
        let (with_prefix_column, number_column, example) = match self {
            Self::Incident => ("incidentNumberWithPrefix", "incidentNumber", "INC-18"),
            Self::Alert => ("alertNumberWithPrefix", "alertNumber", "ALT-12"),
            Self::IncidentEpisode => ("episodeNumberWithPrefix", "episodeNumber", "IE-4"),
            Self::AlertEpisode => ("episodeNumberWithPrefix", "episodeNumber", "AE-7"),
            Self::ScheduledMaintenance => (
                "scheduledMaintenanceNumberWithPrefix",
                "scheduledMaintenanceNumber",
                "SM-5",
            ),
        };
        FriendlyIdColumns {
            with_prefix_column,
            number_column,
            example,
        }
    }

    /// Whether `add-note --public` is supported on this resource.
    pub fn supports_public_note(self) -> bool {
        matches!(
            self,
            Self::Incident | Self::IncidentEpisode | Self::ScheduledMaintenance
        )
    }

    /// API paths for state table, timeline table, internal note table, and optional public note table.
    pub fn related_api_paths(
        self,
    ) -> (
        &'static str,
        &'static str,
        &'static str,
        Option<&'static str>,
    ) {
        match self {
            Self::Incident => (
                "/incident-state",
                "/incident-state-timeline",
                "/incident-internal-note",
                Some("/incident-public-note"),
            ),
            Self::Alert => (
                "/alert-state",
                "/alert-state-timeline",
                "/alert-internal-note",
                None,
            ),
            Self::IncidentEpisode => (
                "/incident-state",
                "/incident-episode-state-timeline",
                "/incident-episode-internal-note",
                Some("/incident-episode-public-note"),
            ),
            Self::AlertEpisode => (
                "/alert-state",
                "/alert-episode-state-timeline",
                "/alert-episode-internal-note",
                None,
            ),
            Self::ScheduledMaintenance => (
                "/scheduled-maintenance-state",
                "/scheduled-maintenance-state-timeline",
                "/scheduled-maintenance-internal-note",
                Some("/scheduled-maintenance-public-note"),
            ),
        }
    }

    /// Foreign key field name pointing back to the parent record on timeline/note tables.
    pub fn parent_id_field(self) -> &'static str {
        match self {
            Self::Incident => "incidentId",
            Self::Alert => "alertId",
            Self::IncidentEpisode => "incidentEpisodeId",
            Self::AlertEpisode => "alertEpisodeId",
            Self::ScheduledMaintenance => "scheduledMaintenanceId",
        }
    }

    /// The relation that reads the record's current state (`currentStateRelation` of
    /// `getCliStateMachine` in `Common/Utils/DeveloperDocs/CliCommands.ts`).
    pub fn current_state_relation(self) -> &'static str {
        match self {
            Self::Incident | Self::IncidentEpisode => "currentIncidentState",
            Self::Alert | Self::AlertEpisode => "currentAlertState",
            Self::ScheduledMaintenance => "currentScheduledMaintenanceState",
        }
    }

    /// The flag of the state an action moves the record into (`CliStateChange.stateFlag`):
    /// `None` for an action that is no state change (`add-note`) or that the record lacks.
    pub fn state_flag(self, action: &str) -> Option<&'static str> {
        match (self, action) {
            (Self::ScheduledMaintenance, "start") => Some("isOngoingState"),
            (Self::ScheduledMaintenance, "end") => Some("isEndedState"),
            (Self::ScheduledMaintenance, _) => None,
            (_, "acknowledge") => Some("isAcknowledgedState"),
            (_, "resolve") => Some("isResolvedState"),
            _ => None,
        }
    }

    /// The flags a state of this record's list has, as `stateFlagsOf` in
    /// `packages/CLI/Commands/ActionCommands.ts` names them: `isResolvedState`, each change's
    /// own flag, and `isAcknowledgedState` except on scheduled maintenance, whose states have
    /// none. Asking for a flag the state table lacks is refused by the server.
    pub fn state_flags(self) -> &'static [&'static str] {
        match self {
            Self::ScheduledMaintenance => &["isResolvedState", "isOngoingState", "isEndedState"],
            _ => &["isResolvedState", "isAcknowledgedState"],
        }
    }

    /// `stateSelect`: the state's `_id`, `name` and `order`, and its flags.
    pub fn state_select(self) -> Value {
        let mut select = Map::new();
        for column in ["_id", "name", "order"] {
            select.insert(column.to_string(), Value::Bool(true));
        }
        for flag in self.state_flags() {
            select.insert((*flag).to_string(), Value::Bool(true));
        }
        Value::Object(select)
    }

    /// State foreign key field name on the parent record and state-timeline table.
    pub fn state_id_field(self) -> (&'static str, &'static str) {
        match self {
            Self::Incident => ("currentIncidentStateId", "incidentStateId"),
            Self::Alert => ("currentAlertStateId", "alertStateId"),
            Self::IncidentEpisode => ("currentIncidentStateId", "incidentStateId"),
            Self::AlertEpisode => ("currentAlertStateId", "alertStateId"),
            Self::ScheduledMaintenance => (
                "currentScheduledMaintenanceStateId",
                "scheduledMaintenanceStateId",
            ),
        }
    }
}

/// Summary descriptor for a CLI-accessible OneUptime resource.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceDescriptor {
    /// Kebab-case CLI command name (e.g. `"incident"`, `"monitor"`).
    pub name: String,
    /// Human-readable singular name.
    pub singular_name: String,
    /// Human-readable plural name.
    pub plural_name: String,
    /// `database` or `analytics`.
    pub model_type: ResourceModelType,
    /// CRUD API path starting with `/` (e.g. `"/incident"`).
    pub api_path: String,
    /// Enabled standard CRUD operations (`list`, `get`, `create`, `update`, `delete`, `count`, `count-by-group`).
    pub operations: Vec<String>,
    /// Extra action subcommands (`acknowledge`, `resolve`, `start`, `end`, `add-note`).
    pub actions: Vec<String>,
    /// Index into `ou_schema_ir::PG_TABLES` (if database model).
    #[serde(skip)]
    pub pg_table: Option<&'static PgTableDescriptor>,
    /// Index into `ou_schema_ir::CH_TABLES` (if analytics model).
    #[serde(skip)]
    pub ch_table: Option<&'static ChTableDescriptor>,
    /// Optional action spec.
    #[serde(skip)]
    pub action_spec: Option<ActionSpecKind>,
}

/// A field as `oneuptime <resource> fields` describes it (`DescribedField` in
/// `ResourceFields.ts`), its keys in Node's order: the same for every resource, for scripts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DescribedField {
    /// The column: `incidentSeverityId`.
    pub name: String,
    /// What the model calls it, or its name: `Incident Severity ID`.
    pub title: String,
    /// Its `TableColumnType` (`Object ID`, `Entity Array`), or its telemetry type.
    #[serde(rename = "type")]
    pub field_type: String,
    /// What it is for, on one line.
    pub description: String,
    /// A create must give it.
    pub required: bool,
    /// A create may set it.
    pub create: bool,
    /// An update may set it.
    pub update: bool,
    /// A list or a get may read it back.
    pub read: bool,
    /// The flag that sets it: `None` when it is set in `--data`, or not at all.
    pub flag: Option<String>,
    /// The flag that names the person in it by email address instead.
    pub email_flag: Option<String>,
    /// The command of the resource it names records of: `incident-severity`.
    pub related_resource: Option<String>,
}

/// Flags reserved by the CLI that dynamic field flags must never collide with
/// (`CLI_RESERVED_FLAGS` in `packages/Common/Utils/DeveloperDocs/CliCommands.ts`).
pub const CLI_RESERVED_FLAGS: &[&str] = &[
    "api-key", "url", "context", "output", "json", "no-color", "version", "help", "data", "file",
];

/// Kept API singular names for renamed models (`ModelApiName.ts` / `ou-codegen`).
const API_SINGULAR_NAMES: &[(&str, &str)] = &[
    ("DockerSwarmCluster", "DockerSwarm Cluster"),
    (
        "DockerSwarmClusterLabelRule",
        "DockerSwarm Cluster Label Rule",
    ),
    (
        "DockerSwarmClusterOwnerRule",
        "DockerSwarm Cluster Owner Rule",
    ),
    (
        "DockerSwarmClusterOwnerTeam",
        "DockerSwarm Cluster Team Owner",
    ),
    (
        "DockerSwarmClusterOwnerUser",
        "DockerSwarm Cluster User Owner",
    ),
    (
        "OnCallDutyPolicyEscalationRuleSchedule",
        "Schedule's On-Call Duty Escalation Rule",
    ),
    (
        "OnCallDutyPolicyEscalationRuleTeam",
        "Team On-Call Duty Escalation Rule",
    ),
    (
        "OnCallDutyPolicyEscalationRuleUser",
        "User's On-Call Duty Escalation Rule",
    ),
    ("OnCallDutyPolicyExecutionLog", "On-Call Duty Execution Log"),
    (
        "OnCallDutyPolicyExecutionLogTimeline",
        "On-Call Duty Execution Log Timeline",
    ),
    ("OnCallDutyPolicyFeed", "On Call Duty Policy Feed"),
    ("OnCallDutyPolicyOwnerTeam", "OnCallDutyPolicy Team Owner"),
    ("OnCallDutyPolicyOwnerUser", "OnCallDutyPolicy User Owner"),
    ("OnCallDutyPolicySchedule", "On-Call Policy Schedule"),
    ("OnCallDutyPolicyTimeLog", "On Call Time Log"),
    ("ScheduledMaintenance", "Scheduled Maintenance Event"),
    (
        "ScheduledMaintenanceInternalNote",
        "Scheduled Event Internal Note",
    ),
    (
        "ScheduledMaintenancePublicNote",
        "Scheduled Event Public Note",
    ),
    ("TelemetryIngestionKey", "Telemetry Ingestion Key"),
    (
        "TelemetryIngestionKeyRefusal",
        "Telemetry Ingestion Key Refusal",
    ),
];

/// Models whose client resource name differs from their singular name (`ClientResourceNames.ts`).
const CLIENT_RESOURCE_NAMES: &[(&str, &str)] = &[
    ("OnCallDutyPolicyEscalationRuleUser", "Escalation Rule User"),
    ("OnCallDutyPolicyEscalationRuleTeam", "Escalation Rule Team"),
    (
        "OnCallDutyPolicyEscalationRuleSchedule",
        "Escalation Rule Schedule",
    ),
    ("AIAgentOwnerTeam", "AI Agent Team Owner"),
    ("ProbeOwnerTeam", "Probe Team Owner"),
    (
        "StatusPageSubscriberNotificationTemplateStatusPage",
        "Status Page Subscriber Notification Template",
    ),
    ("TelemetryDsym", "Dsym File"),
];

/// Mixed-case words kept whole in Terraform/CLI resource type names (`TerraformSchema.ts`).
const TERRAFORM_MIXED_CASE_WORDS: &[&str] = &[
    "IoT",
    "vCenter",
    "VMware",
    "OpenStack",
    "OAuth",
    "GitHub",
    "GitLab",
    "JavaScript",
    "TypeScript",
    "WhatsApp",
    "OneUptime",
    "OpenTelemetry",
    "PagerDuty",
    "OpsGenie",
    "ClickHouse",
    "PostgreSQL",
    "MySQL",
    "MongoDB",
    "macOS",
    "iOS",
];

/// Tables whose services refuse `POST <path>/count-by-group` (`CountByGroupFacts.ts`).
pub const COUNT_BY_GROUP_REFUSED_TABLES: &[&str] = &[
    "AIAgentTaskPullRequest",
    "AIConversation",
    "AIConversationMessage",
    "AIRun",
    "AIRunEvent",
    "Alert",
    "AlertEpisode",
    "AlertEpisodeFeed",
    "AlertEpisodeInternalNote",
    "AlertEpisodeMember",
    "AlertEpisodeOwnerTeam",
    "AlertEpisodeOwnerUser",
    "AlertEpisodeStateTimeline",
    "AlertFeed",
    "AlertInternalNote",
    "AlertMeasurementValue",
    "AlertOwnerTeam",
    "AlertOwnerUser",
    "AlertStateTimeline",
    "AlertVideoCall",
    "ApiKey",
    "AutoRemediationDecision",
    "AutoRemediationSuggestion",
    "BackupSetting",
    "BillingInvoice",
    "BillingPaymentMethod",
    "CallLog",
    "DataAlert",
    "EmailLog",
    "File",
    "GlobalConfig",
    "IncidentAlert",
    "IncidentEpisode",
    "IncidentEpisodeFeed",
    "IncidentEpisodeInternalNote",
    "IncidentEpisodeMember",
    "IncidentEpisodeOwnerTeam",
    "IncidentEpisodeOwnerUser",
    "IncidentEpisodePublicNote",
    "IncidentEpisodeRoleMember",
    "IncidentEpisodeStateTimeline",
    "IncidentFeed",
    "IncidentInternalNote",
    "IncidentMeasurementValue",
    "IncidentMember",
    "IncidentOwnerTeam",
    "IncidentOwnerUser",
    "IncidentPostmortemActionItem",
    "IncidentPostmortemComment",
    "IncidentPostmortemVersion",
    "IncidentPublicNote",
    "IncidentSla",
    "IncidentStateTimeline",
    "IncidentVideoCall",
    "LlmLog",
    "MetricType",
    "OnCallDutyPolicyExecutionLog",
    "OnCallDutyPolicyExecutionLogTimeline",
    "Project",
    "PushNotificationLog",
    "RunbookExecution",
    "RunnerJob",
    "SecurityBlocklistFeed",
    "SmsLog",
    "TableView",
    "TelegramLog",
    "TelemetryExceptionActivity",
    "UserTotpAuth",
    "VercelMarketplaceInstallation",
    "WebhookLog",
    "WhatsAppLog",
    "WorkspaceNotificationLog",
    "WorkspaceUserAuthToken",
];

/// Columns auto-generated by the database (`AUTO_GENERATED_COLUMNS` in `TerraformSchema.ts`).
const AUTO_GENERATED_COLUMNS: &[&str] = &["_id", "createdAt", "updatedAt", "deletedAt", "version"];

/// Columns filled in by the server (`SERVER_SET_COLUMNS` in `CliCommands.ts`).
const SERVER_SET_COLUMNS: &[&str] = &["projectId", "createdByUserId"];

/// Columns on `RuleBaseModel` / `OnCallRuleBaseModel` inheriting table-level ACLs.
const RULE_CRITERIA_COLUMN: &str = "criteria";
const RULE_EMPTIED_LIMITS_COLUMN: &str = "emptiedLimits";
const ON_CALL_RULE_COLUMNS: [&str; 6] = [
    "whenToPage",
    "workingHours",
    "workingHoursTimezone",
    "workingHoursHolidayCalendarId",
    "aiHoldTimeInMinutes",
    "pageAs",
];

/// Maximum columns allowed in `--group-by` (`COUNT_BY_GROUP_MAX_COLUMNS`).
pub const COUNT_BY_GROUP_MAX_COLUMNS: usize = 3;

/// Maximum groups returned by a single grouped count (`COUNT_BY_GROUP_MAX_GROUPS`).
pub const COUNT_BY_GROUP_MAX_GROUPS: usize = 1000;

/// Always-selectable columns included on database models.
pub const ALWAYS_SELECTABLE_COLUMNS: &[&str] = &["_id", "createdAt", "updatedAt"];

/// Returns the kept API singular name for a model (`ModelApiName.getApiSingularName`).
pub fn api_singular_name<'a>(table_name: &'a str, singular_name: &'a str) -> &'a str {
    if let Some((_, api_name)) = API_SINGULAR_NAMES.iter().find(|(t, _)| *t == table_name) {
        return api_name;
    }
    if !singular_name.is_empty() {
        singular_name
    } else {
        table_name
    }
}

/// Returns the client resource name (`ClientResourceNames.getClientResourceName`).
pub fn client_resource_name<'a>(table_name: &'a str, singular_name: &'a str) -> &'a str {
    if let Some((_, client_name)) = CLIENT_RESOURCE_NAMES.iter().find(|(t, _)| *t == table_name) {
        return client_name;
    }
    singular_name
}

/// Splits runs of 2+ uppercase letters immediately preceding a lowercase letter (`CapitalRuns.ts`).
/// E.g. `"OIDCProvider"` -> `"OIDC_Provider"`.
pub fn split_capital_runs_before_words(text: &str, sep: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 8);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_uppercase() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_uppercase() {
                i += 1;
            }
            let run_len = i - start;
            if run_len >= 2 && i < bytes.len() && bytes[i].is_ascii_lowercase() {
                out.push_str(&text[start..i - 1]);
                out.push_str(sep);
                out.push_str(&text[i - 1..i]);
            } else {
                out.push_str(&text[start..i]);
            }
        } else {
            let ch = text[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Matches `toTerraformSnakeCase` (`TerraformSchema.ts` / `StringUtils.toLegacySnakeCase`).
pub fn to_terraform_snake_case(value: &str) -> String {
    let stripped: String = value.chars().filter(|&c| c != '\'' && c != '`').collect();
    let split_caps = split_capital_runs_before_words(&stripped, "_");
    let bytes = split_caps.as_bytes();
    let mut spaced = String::with_capacity(split_caps.len() + 8);
    for (idx, ch) in split_caps.char_indices() {
        if ch.is_ascii_uppercase() && idx > 0 {
            let prev = bytes[idx - 1];
            if prev.is_ascii_lowercase() || prev.is_ascii_digit() {
                spaced.push('_');
            }
        }
        spaced.push(ch.to_ascii_lowercase());
    }
    let trimmed = spaced.strip_prefix('_').unwrap_or(&spaced);
    let mut collapsed = String::with_capacity(trimmed.len());
    let mut last_underscore = false;
    for ch in trimmed.chars() {
        if ch == '-' || ch.is_whitespace() || ch == '_' {
            if !last_underscore {
                collapsed.push('_');
                last_underscore = true;
            }
        } else {
            collapsed.push(ch);
            last_underscore = false;
        }
    }
    collapsed
}

/// Matches `toTerraformTypeSnakeCase` (`TerraformSchema.ts` / `StringUtils.toSnakeCase`).
pub fn to_terraform_type_snake_case(value: &str) -> String {
    let mut words = value.to_string();
    for &mixed in TERRAFORM_MIXED_CASE_WORDS {
        let mut next = String::with_capacity(words.len());
        let bytes = words.as_bytes();
        let mut cursor = 0;
        while let Some(rel) = words[cursor..].find(mixed) {
            let start = cursor + rel;
            let end = start + mixed.len();
            let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphabetic();
            let after_ok = end == bytes.len() || !bytes[end].is_ascii_lowercase();
            if before_ok && after_ok {
                next.push_str(&words[cursor..start]);
                let mut chars = mixed.chars();
                if let Some(first) = chars.next() {
                    next.push(first.to_ascii_uppercase());
                    for rest in chars {
                        next.push(rest.to_ascii_lowercase());
                    }
                }
                cursor = end;
            } else {
                next.push_str(&words[cursor..start + 1]);
                cursor = start + 1;
            }
        }
        next.push_str(&words[cursor..]);
        words = next;
    }
    to_terraform_snake_case(&words)
}

/// Converts a client resource name to its CLI command name (`toCliCommandName` in `CliCommands.ts`).
pub fn to_cli_command_name(name: &str) -> String {
    to_terraform_type_snake_case(name).replace('_', "-")
}

/// Converts a model's table & singular name to its CLI command name (`getCliResourceName`).
pub fn cli_resource_name(table_name: &str, singular_name: &str) -> String {
    let api_singular = api_singular_name(table_name, singular_name);
    let client_name = client_resource_name(table_name, api_singular);
    to_cli_command_name(client_name)
}

/// Converts a database column / relation name to its CLI flag (`toCliFlag` in `CliCommands.ts`).
pub fn to_cli_flag(column_name: &str) -> String {
    format!(
        "--{}",
        to_terraform_snake_case(column_name).replace('_', "-")
    )
}

fn unique_cli_name(table_name: &str, singular_name: &str, taken: &mut HashSet<String>) -> String {
    let name = cli_resource_name(table_name, singular_name);
    let chosen = if taken.contains(&name) {
        to_cli_command_name(table_name)
    } else {
        name
    };
    taken.insert(chosen.clone());
    chosen
}

/// Builds the complete resource catalog from `ou-schema-ir`, matching Node's `getCliResources`
/// (`CliResources.ts`) naming, ordering, operations, and exclusions.
pub fn build_resource_catalog() -> Vec<ResourceDescriptor> {
    let mut resources: BTreeMap<String, ResourceDescriptor> = BTreeMap::new();
    let mut taken: HashSet<String> = HashSet::new();

    for table in ou_schema_ir::PG_TABLES {
        let Some(api_path) = table.crud_api_path.filter(|_| table.enable_documentation) else {
            continue;
        };
        let can_read = !is_api_excluded_for_permissions(table.read_permissions());
        let can_create = !is_api_excluded_for_permissions(table.create_permissions());
        let can_update = !is_api_excluded_for_permissions(table.update_permissions());
        let can_delete = !is_api_excluded_for_permissions(table.delete_permissions());
        if !(can_read || can_create || can_update || can_delete) {
            continue;
        }

        let name = unique_cli_name(table.table_name, table.singular_name, &mut taken);
        let normalized_api_path = format!("/{}", api_path.trim_start_matches('/'));

        let mut ops = Vec::new();
        if can_read {
            ops.push("list".to_string());
            ops.push("get".to_string());
        }
        if can_create {
            ops.push("create".to_string());
        }
        if can_update {
            ops.push("update".to_string());
        }
        if can_delete {
            ops.push("delete".to_string());
        }
        if can_read {
            ops.push("count".to_string());
            if !groupable_columns_pg(table).is_empty() {
                ops.push("count-by-group".to_string());
            }
        }

        let action_spec = action_spec_for_path(&normalized_api_path);
        let actions = action_spec
            .map(|s| s.action_names().iter().map(|a| (*a).to_string()).collect())
            .unwrap_or_default();

        resources
            .entry(name.clone())
            .or_insert_with(|| ResourceDescriptor {
                name,
                singular_name: table.singular_name.to_string(),
                plural_name: table.plural_name.to_string(),
                model_type: ResourceModelType::Database,
                api_path: normalized_api_path,
                operations: ops,
                actions,
                pg_table: Some(table),
                ch_table: None,
                action_spec,
            });
    }

    for table in ou_schema_ir::CH_TABLES {
        if !table.is_exported {
            continue;
        }
        let Some(api_path) = table.crud_api_path else {
            continue;
        };
        let can_read = !is_api_excluded_for_permissions(table.read_permissions());
        let can_create = !is_api_excluded_for_permissions(table.create_permissions());
        let can_update = !is_api_excluded_for_permissions(table.update_permissions());
        let can_delete = !is_api_excluded_for_permissions(table.delete_permissions());
        if !(can_read || can_create || can_update || can_delete) {
            continue;
        }

        let name = unique_cli_name(table.table_name, table.singular_name, &mut taken);
        let normalized_api_path = format!("/{}", api_path.trim_start_matches('/'));
        let mut ops = Vec::new();
        if can_read {
            ops.push("list".to_string());
            ops.push("get".to_string());
        }
        if can_create {
            ops.push("create".to_string());
        }
        if can_update {
            ops.push("update".to_string());
        }
        if can_delete {
            ops.push("delete".to_string());
        }
        if can_read {
            ops.push("count".to_string());
        }

        resources
            .entry(name.clone())
            .or_insert_with(|| ResourceDescriptor {
                name,
                singular_name: table.singular_name.to_string(),
                plural_name: table.plural_name.to_string(),
                model_type: ResourceModelType::Analytics,
                api_path: normalized_api_path,
                operations: ops,
                actions: Vec::new(),
                pg_table: None,
                ch_table: Some(table),
                action_spec: None,
            });
    }

    resources.into_values().collect()
}

/// Finds a resource in the catalog by exact command name, singular/plural kebab name, or API path.
pub fn find_resource<'a>(
    catalog: &'a [ResourceDescriptor],
    query: &str,
) -> Option<&'a ResourceDescriptor> {
    let norm = query.trim().to_ascii_lowercase();
    catalog.iter().find(|r| {
        r.name == norm
            || r.api_path
                .trim_start_matches('/')
                .eq_ignore_ascii_case(&norm)
            || to_kebab_case(&r.singular_name) == norm
            || to_kebab_case(&r.plural_name) == norm
    })
}

/// Generates default `select` object for `list` and `get`: as `generateAllFieldsSelect`,
/// every column and relation an API key may read, a relation as `true` (its records' IDs).
/// Secret columns (a key's `secretKey`, a probe's `key`) are left out, unlike Node's CLI:
/// they are printed only when `--fields` names them.
pub fn default_select_for(resource: &ResourceDescriptor) -> Value {
    let columns: Vec<&str> = match (resource.pg_table, resource.ch_table) {
        (Some(pg), _) => ALWAYS_SELECTABLE_COLUMNS
            .iter()
            .copied()
            .chain(
                pg.columns()
                    .iter()
                    .filter(|c| has_api_key_perm(c.read_permissions()) && !c.secret)
                    .map(|c| c.name),
            )
            .chain(
                pg.relations()
                    .iter()
                    .filter(|r| {
                        r.has_declared_access_control() && has_api_key_perm(r.read_permissions())
                    })
                    .map(|r| r.property_name),
            )
            .collect(),
        // `getAnalyticsSelect`: a column whose read rule names someone other than a signed-in
        // user alone, or, without a rule, one every select may name. Not `retentionDate`, which
        // OneUptime refused, so every telemetry list asked twice and warned.
        (None, Some(ch)) => {
            let readable: Vec<&str> = ch
                .columns()
                .iter()
                .filter(|c| match c.declared_read_permissions() {
                    Some(read) => !read.is_empty() && read != ["CurrentUser"],
                    None => ALWAYS_SELECTABLE_COLUMNS.contains(&c.key),
                })
                .map(|c| c.key)
                .collect();
            if readable.is_empty() {
                vec!["_id"]
            } else {
                readable
            }
        }
        (None, None) => Vec::new(),
    };
    Value::Object(
        columns
            .into_iter()
            .map(|c| (c.to_string(), Value::Bool(true)))
            .collect(),
    )
}

/// The select `--fields` asks for, as `generateSelectFromFields` in
/// `packages/CLI/Utils/SelectFieldGenerator.ts` builds it: `_id`, then each field named. An
/// analytics field is named whole; a database field by what comes before its first dot, a
/// relation's records then read with their ID and the field after that dot, or their name.
pub fn build_explicit_select(
    resource: &ResourceDescriptor,
    fields_csv: &str,
) -> Result<Value, CliError> {
    let names: Vec<&str> = fields_csv
        .split(',')
        .map(ou_config::js::trim)
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        return Err(CliError::new(format!(
            "--fields takes field names separated by commas. `oneuptime {} fields` lists them.",
            resource.name
        )));
    }
    let unknown_field = |field: &str| {
        CliError::new(format!(
            "The {name} resource has no field \"{field}\". `oneuptime {name} fields` lists them.",
            name = resource.name
        ))
    };
    let mut select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let valid_cols = all_column_names(resource);
    if resource.model_type == ResourceModelType::Analytics {
        for name in names {
            if !valid_cols.contains(name) {
                return Err(unknown_field(name));
            }
            select.insert(name.to_string(), Value::Bool(true));
        }
        return Ok(Value::Object(select));
    }
    let relations: BTreeMap<&str, &PgRelationDescriptor> = resource
        .pg_table
        .into_iter()
        .flat_map(PgTableDescriptor::relations)
        .map(|r| (r.property_name, r))
        .collect();
    let mut related: BTreeMap<&str, Map<String, Value>> = BTreeMap::new();
    for name in names {
        // `const [field, nested] = name.split(".")`: what follows a second dot is not read.
        let mut parts = name.split('.');
        let field = parts.next().unwrap_or_default();
        let nested = parts.next();
        if let Some(relation) = relations.get(field) {
            // A relation's records come with their ID and name, or with the field a dot names.
            let shown = nested.or_else(|| relation_name_column(relation));
            related
                .entry(field)
                .or_insert_with(|| Map::from_iter([("_id".to_string(), Value::Bool(true))]))
                .extend(shown.map(|column| (column.to_string(), Value::Bool(true))));
        } else if valid_cols.contains(field) {
            // A dot after a column that is no relation names nothing more to read.
            select.insert(field.to_string(), Value::Bool(true));
        } else {
            return Err(unknown_field(field));
        }
    }
    select.extend(
        related
            .into_iter()
            .map(|(field, columns)| (field.to_string(), Value::Object(columns))),
    );
    Ok(Value::Object(select))
}

/// The column a relation's records are shown by, as `getNameColumn` in `TerraformSchema.ts`
/// picks it: the related model's display name column when the table has it, otherwise its
/// `name`, `title` or `displayName`.
fn relation_name_column(relation: &PgRelationDescriptor) -> Option<&'static str> {
    let target = ou_schema_ir::find_pg_table(relation.target_table)?;
    target
        .display_name_column
        .into_iter()
        .chain(["name", "title", "displayName"])
        .find(|column| target.find_column(column).is_some())
}

/// How many times a read leaves out a field the key may not read and asks again.
const MAX_SELECT_RETRIES: usize = 25;

/// `readWithSelect`: runs a read with the default select and, when OneUptime refuses a field
/// the key may not read ("You do not have permissions to select on - <field>"), asks again
/// without it, up to [`MAX_SELECT_RETRIES`] times; then, or for a refusal of a field chosen
/// with `--fields`, the refusal is the answer. Gives the answer and the fields left out.
pub async fn read_with_auto_strip<F, Fut>(
    mut select: Value,
    explicit_fields: bool,
    mut f: F,
) -> Result<(Value, Vec<String>), CliError>
where
    F: FnMut(Value) -> Fut,
    Fut: std::future::Future<Output = Result<Value, CliError>>,
{
    let mut left_out = Vec::new();
    for attempt in 0.. {
        let err = match f(select.clone()).await {
            Ok(v) => return Ok((v, left_out)),
            Err(err) => err,
        };
        let refused = if explicit_fields {
            None
        } else {
            extract_disallowed_select_column(&err.message)
        };
        let Some(column) = refused.filter(|column| {
            attempt < MAX_SELECT_RETRIES
                && select
                    .as_object_mut()
                    .is_some_and(|map| map.remove(column).is_some())
        }) else {
            return Err(err);
        };
        left_out.push(column);
    }
    Err(CliError::new(
        "A read was asked again more times than there are.",
    ))
}

/// `readWithSelect`'s warning about the fields it left out, or `None` when it left out none.
pub fn left_out_fields_warning(left_out: &[String]) -> Option<String> {
    (!left_out.is_empty()).then(|| {
        format!(
            "Left out fields this API key may not read: {}.",
            left_out.join(", ")
        )
    })
}

/// `FieldsLeftOut.getNote`: what a create's `X-OneUptime-Fields-Left-Out` header names, each
/// field once, said to the person who made it; `None` when it names none.
pub fn fields_left_out_note(header_value: &str) -> Option<String> {
    let mut named: Vec<&str> = Vec::new();
    for field in header_value.split(',').map(ou_config::js::trim) {
        if !field.is_empty() && !named.contains(&field) {
            named.push(field);
        }
    }
    match named.split_last() {
        None => None,
        Some((only, [])) => Some(format!(
            "OneUptime left out {only}: only OneUptime writes it, so the new record has OneUptime's value."
        )),
        Some((last, rest)) => Some(format!(
            "OneUptime left out {} and {last}: only OneUptime writes them, so the new record has OneUptime's values.",
            rest.join(", ")
        )),
    }
}

/// Extracts `<col>` from `"permissions to select on - <col>"` API error messages.
pub fn extract_disallowed_select_column(msg: &str) -> Option<String> {
    let marker = "permissions to select on - ";
    let idx = msg.find(marker)?;
    let rest = &msg[idx + marker.len()..];
    let col: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    Some(col).filter(|col| !col.is_empty())
}

/// Whether `column` is groupable in `count-by-group`, matching `isCountByGroupColumn`
/// (`packages/Common/Types/Database/CountByGroup.ts`).
pub fn is_count_by_group_column(col: &PgColumnDescriptor) -> bool {
    if col.name == "_id"
        || col.unique
        || col.hashed
        || col.encrypted
        || col.secret
        || col.shown_once
    {
        return false;
    }
    matches!(
        col.column_type,
        Some(
            "Object ID"
                | "Boolean"
                | "Text"
                | "Monitor Type"
                | "Workflow Status"
                | "Small Number"
                | "Number"
                | "Big Number"
                | "Small Positive Number"
                | "Positive Number"
                | "Big Positive Number"
        )
    )
}

/// Lists groupable columns for `count-by-group` on a PostgreSQL model, matching
/// `getCountByGroupColumns` (`CountByGroupFacts.ts`).
pub fn groupable_columns_pg(table: &PgTableDescriptor) -> Vec<&'static str> {
    if COUNT_BY_GROUP_REFUSED_TABLES.contains(&table.table_name)
        || is_api_excluded_for_permissions(table.read_permissions())
    {
        return Vec::new();
    }
    // In the order the model declares them: a column the reference shows, that someone may
    // read, of a kind a count groups by.
    model_fields(table)
        .into_iter()
        .filter_map(|field| match field {
            ModelField::Column(col)
                if !col.hide_column_in_documentation
                    && field_access(table, field).is_some_and(|access| !access.read.is_empty())
                    && is_count_by_group_column(col) =>
            {
                Some(col.name)
            }
            _ => None,
        })
        .collect()
}

/// Validates and parses `--group-by <fields>` against a resource's groupable columns,
/// matching `parseGroupByFlag` (`packages/CLI/Commands/ResourceCommands.ts`).
pub fn parse_group_by_flag(
    value: &str,
    resource_name: &str,
    groupable_fields: &[&str],
) -> Result<Vec<String>, CliError> {
    let fields: Vec<String> = value
        .split(',')
        .map(ou_config::js::trim)
        .filter(|field| !field.is_empty())
        .map(str::to_string)
        .collect();
    let groupable = groupable_fields.join(", ");

    if fields.is_empty() || fields.len() > COUNT_BY_GROUP_MAX_COLUMNS {
        return Err(CliError::new(format!(
            "--group-by takes from 1 to {COUNT_BY_GROUP_MAX_COLUMNS} fields, separated by commas, of these: {groupable}."
        )));
    }

    for field in &fields {
        if !groupable_fields.contains(&field.as_str()) {
            return Err(CliError::new(format!(
                "{resource_name} can't be counted by \"{field}\". Group by one of these: {groupable}."
            )));
        }
    }

    let unique: HashSet<&str> = fields.iter().map(String::as_str).collect();
    if unique.len() != fields.len() {
        return Err(CliError::new("--group-by names each field once."));
    }

    Ok(fields)
}

/// Every field `oneuptime <resource> fields` lists, in the order the model declares them
/// (`describeResource` in `ResourceFields.ts`): for a database resource, each column and
/// relation a key may read or a request may write; for a telemetry one, each column a key may
/// read or write.
pub fn describe_fields(resource: &ResourceDescriptor) -> Vec<DescribedField> {
    if let Some(pg) = resource.pg_table {
        return describe_database_fields(resource, pg);
    }
    if let Some(ch) = resource.ch_table {
        return cli_analytics_fields(ch)
            .into_iter()
            .filter(|field| field.is_readable || field.in_create || field.in_update)
            .map(|field| DescribedField {
                name: field.column_name.to_string(),
                title: field.title.to_string(),
                field_type: field.column_type.to_string(),
                description: field.description,
                required: field.is_required && field.in_create,
                create: field.in_create,
                update: field.in_update,
                read: field.is_readable,
                flag: None,
                email_flag: None,
                related_resource: None,
            })
            .collect();
    }
    Vec::new()
}

/// `describeDatabaseFields`: a field nobody may read and no request may write says nothing.
fn describe_database_fields(
    resource: &ResourceDescriptor,
    pg: &'static PgTableDescriptor,
) -> Vec<DescribedField> {
    let attributes: HashMap<&str, WriteAttribute> = write_attributes(pg)
        .into_iter()
        .map(|attribute| (attribute.field.name(), attribute))
        .collect();
    let flags: HashMap<&str, CliFieldFlagDescriptor> = cli_field_flags(resource)
        .into_iter()
        .map(|flag| (flag.column_name, flag))
        .collect();
    // The resource a field names records of: a relation's own, and that of the ID column a
    // relation names (`getRelatedModels`).
    let mut related: HashMap<&str, &str> = HashMap::new();
    for rel in pg.relations() {
        related.insert(rel.property_name, rel.target_table);
        if let Some(column) = rel.many_to_one_relation_column {
            related.insert(column, rel.target_table);
        }
    }
    model_fields(pg)
        .into_iter()
        .filter_map(|field| {
            let name = field.name();
            let attribute = attributes.get(name);
            let read = is_readable_field(pg, field);
            if !read && attribute.is_none() {
                return None;
            }
            let flag = flags.get(name);
            // The project comes from the API key, and who created a record from the request.
            let writable = !SERVER_SET_COLUMNS.contains(&name);
            Some(DescribedField {
                name: name.to_string(),
                title: field.title().to_string(),
                field_type: field.column_type().to_string(),
                description: one_line(field.description().unwrap_or_default()),
                required: writable && attribute.is_some_and(|a| a.is_required),
                create: writable && attribute.is_some_and(|a| a.in_create),
                update: writable && attribute.is_some_and(|a| a.in_update),
                read,
                flag: flag.map(|f| f.flag.clone()),
                email_flag: flag
                    .and_then(|f| f.person.as_ref())
                    .map(|person| person.email_flag.clone()),
                related_resource: related
                    .get(name)
                    .and_then(|table| related_cli_resource_name(table)),
            })
        })
        .collect()
}

/// A telemetry column as the CLI describes it (`CliAnalyticsField` in `CliCommands.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliAnalyticsField {
    pub column_name: &'static str,
    pub title: &'static str,
    pub column_type: &'static str,
    pub description: String,
    pub is_required: bool,
    pub in_create: bool,
    pub in_update: bool,
    pub is_readable: bool,
}

/// Every column of a telemetry table, in the order it declares them (`getCliAnalyticsFields`).
pub fn cli_analytics_fields(ch: &ChTableDescriptor) -> Vec<CliAnalyticsField> {
    ch.column_order()
        .iter()
        .filter_map(|key| ch.find_column(key))
        .map(|col| CliAnalyticsField {
            column_name: col.key,
            title: col.title.unwrap_or(col.key),
            column_type: col.column_type,
            description: one_line(col.description.unwrap_or_default()),
            is_required: col.required,
            in_create: !col.create_permissions().is_empty(),
            in_update: !col.update_permissions().is_empty(),
            // `isAnalyticsColumnReadable`.
            is_readable: match col.declared_read_permissions() {
                Some(read) => !is_api_excluded_for_permissions(read),
                None => SELECTABLE_WITHOUT_READ_RULE.contains(&col.key),
            },
        })
        .collect()
}

/// Words that start with a vowel letter but a consonant sound (`VOWEL_LETTER_CONSONANT_SOUND`).
const VOWEL_LETTER_CONSONANT_SOUND: &[&str] = &[
    "one",
    "once",
    "uniform",
    "union",
    "unique",
    "unit",
    "universal",
    "url",
    "usage",
    "use",
    "used",
    "user",
    "users",
    "usual",
    "utility",
    "uuid",
];

/// Acronyms people read as a word rather than letter by letter: "a RUM application".
const ACRONYMS_READ_AS_WORDS: &[&str] = &["RUM", "SAML", "SCIM"];

/// Letters whose name starts with a vowel sound: "an SLO", "an HTTP monitor", "a DNS record".
const VOWEL_SOUND_LETTERS: &str = "AEFHILMNORSX";

/// The indefinite article for a phrase (`getIndefiniteArticle` in `ExampleValues.ts`): "an
/// incident", "a monitor", "an on-call policy", "an SLO", "an IoT fleet", "a RUM application",
/// "a user".
pub fn indefinite_article(phrase: &str) -> &'static str {
    let first_word = phrase
        .trim_matches(is_js_whitespace)
        .split(|c: char| is_js_whitespace(c) || c == '-')
        .next()
        .unwrap_or_default();
    let Some(first) = first_word.chars().next() else {
        return "a";
    };
    if ACRONYMS_READ_AS_WORDS.contains(&first_word) {
        return "a";
    }
    let chars: Vec<char> = first_word.chars().collect();
    // `^[A-Z][A-Z0-9]+$`: "SLO"; `^[A-Za-z][a-z]?[A-Z]`: "IoT", "vCenter".
    let acronym = chars.len() >= 2
        && first.is_ascii_uppercase()
        && chars[1..]
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    let mixed_case = first.is_ascii_alphabetic()
        && match chars.get(1) {
            Some(second) if second.is_ascii_lowercase() => {
                chars.get(2).is_some_and(char::is_ascii_uppercase)
            }
            Some(second) => second.is_ascii_uppercase(),
            None => false,
        };
    if acronym || mixed_case {
        return if VOWEL_SOUND_LETTERS.contains(first.to_ascii_uppercase()) {
            "an"
        } else {
            "a"
        };
    }
    let lower = first_word.to_lowercase();
    if VOWEL_LETTER_CONSONANT_SOUND
        .iter()
        .any(|word| lower == *word || lower.starts_with(&format!("{word}-")))
    {
        return "a";
    }
    if lower.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    }
}

/// "an incident", "a monitor" (`withIndefiniteArticle`).
pub fn with_indefinite_article(phrase: &str) -> String {
    format!("{} {phrase}", indefinite_article(phrase))
}

/// `text.replace(/\s+/g, " ").trim()`: a model's words on one line.
pub fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if is_js_whitespace(ch) {
            in_space = true;
            continue;
        }
        if in_space && !out.is_empty() {
            out.push(' ');
        }
        in_space = false;
        out.push(ch);
    }
    out
}

/// What JavaScript's `\s` (and `trim`) takes for white space.
pub fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// Parses a comma-separated list or JSON array of strings (`parseCliList` in `CliCommands.ts`).
pub fn parse_cli_list(flag: &str, raw: &str) -> Result<Vec<String>, CliError> {
    let text = ou_config::js::trim(raw);
    if text.starts_with('[') {
        let parsed: Value = serde_json::from_str(text).map_err(|_| {
            let quoted = serde_json::to_string(raw).unwrap_or_else(|_| format!("\"{raw}\""));
            CliError::new(format!(
                "{flag} takes values separated by commas, or a JSON array, and {quoted} is neither."
            ))
        })?;
        let Some(items) = parsed.as_array() else {
            return Err(CliError::new(format!(
                "{flag} takes a JSON array of strings, such as [\"a\",\"b\"]."
            )));
        };
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let Some(s) = item.as_str() else {
                return Err(CliError::new(format!(
                    "{flag} takes a JSON array of strings, such as [\"a\",\"b\"]."
                )));
            };
            out.push(s.to_string());
        }
        return Ok(out);
    }

    Ok(text
        .split(',')
        .map(ou_config::js::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect())
}

fn assert_cli_ids(
    flag: &str,
    is_list: bool,
    related_resource: Option<&str>,
    ids: &[String],
) -> Result<(), CliError> {
    for id in ids {
        if !is_valid_uuid(id) {
            let quoted = serde_json::to_string(id).unwrap_or_else(|_| format!("\"{id}\""));
            let noun = if is_list { "IDs" } else { "an ID" };
            let hint = related_resource
                .map(|r| format!(" Find them with `oneuptime {r} list`."))
                .unwrap_or_default();
            return Err(CliError::new(format!(
                "{flag} takes {noun}, such as 6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11, and {quoted} is not one.{hint}"
            )));
        }
    }
    Ok(())
}

/// `new Date(raw.trim()).toISOString()`, or `None` for an empty or invalid date.
fn parse_js_iso_date(raw: &str) -> Option<String> {
    crate::js_date::parse(ou_config::js::trim(raw))
        .map(|instant| crate::js_date::to_iso_string(&instant))
}

/// Parses a CLI field flag value using Node's exact `parseCliFieldValue` rules and error messages.
pub fn parse_cli_field_value(
    desc: &CliFieldFlagDescriptor,
    given: &Given,
) -> Result<Value, CliError> {
    let raw = match given {
        Given::Text(s) => s.as_str(),
        Given::Flag => {
            if desc.kind == FieldFlagKind::Bool {
                return Ok(Value::Bool(true));
            }
            return Err(CliError::new(format!(
                "{} needs a value: {}.",
                desc.flag, desc.value_name
            )));
        }
        Given::Texts(items) => items.last().map(String::as_str).unwrap_or(""),
    };

    let quoted = || serde_json::to_string(raw).unwrap_or_else(|_| format!("\"{raw}\""));

    match desc.kind {
        FieldFlagKind::Bool => match ou_config::js::trim(raw).to_ascii_lowercase().as_str() {
            "true" | "yes" | "1" | "on" => Ok(Value::Bool(true)),
            "false" | "no" | "0" | "off" => Ok(Value::Bool(false)),
            _ => Err(CliError::new(format!(
                "{} takes true or false, and {} is neither.",
                desc.flag,
                quoted()
            ))),
        },
        FieldFlagKind::Number => {
            let trimmed = ou_config::js::trim(raw);
            let n: f64 = trimmed
                .parse()
                .ok()
                .filter(|n: &f64| n.is_finite())
                .ok_or_else(|| {
                    CliError::new(format!(
                        "{} takes a number, and {} is not one.",
                        desc.flag,
                        quoted()
                    ))
                })?;
            if n.fract() == 0.0 && n >= i64::MIN as f64 && n <= i64::MAX as f64 {
                Ok(Value::Number((n as i64).into()))
            } else {
                Ok(Value::from(n))
            }
        }
        FieldFlagKind::DateTime => parse_js_iso_date(raw).map(Value::String).ok_or_else(|| {
            CliError::new(format!(
                "{} takes a date and time, such as 2026-11-01T10:00:00Z, and {} is not one.",
                desc.flag,
                quoted()
            ))
        }),
        FieldFlagKind::IdSet => {
            let ids = parse_cli_list(&desc.flag, raw)?;
            assert_cli_ids(&desc.flag, true, desc.related_resource.as_deref(), &ids)?;
            Ok(Value::Array(
                ids.into_iter().map(|id| json!({ "_id": id })).collect(),
            ))
        }
        FieldFlagKind::StringSet => {
            let items = parse_cli_list(&desc.flag, raw)?;
            Ok(Value::Array(items.into_iter().map(Value::String).collect()))
        }
        FieldFlagKind::Json | FieldFlagKind::MonitorSteps => {
            serde_json::from_str(raw).map_err(|_| {
                CliError::new(format!(
                    "{} takes JSON, and {} is not JSON. In Bash and zsh, wrap it in single quotes.",
                    desc.flag,
                    quoted()
                ))
            })
        }
        FieldFlagKind::String => {
            if desc.value_name == "<id>" && matches!(desc.column_type, "Object ID" | "ObjectID") {
                let trimmed = ou_config::js::trim(raw);
                assert_cli_ids(
                    &desc.flag,
                    false,
                    desc.related_resource.as_deref(),
                    &[trimmed.to_string()],
                )?;
                return Ok(Value::String(trimmed.to_string()));
            }
            if desc.column_type == "Permission" {
                let trimmed = ou_config::js::trim(raw);
                if trimmed.starts_with('"') {
                    if let Ok(unquoted) = serde_json::from_str::<String>(trimmed) {
                        return Ok(Value::String(unquoted));
                    }
                }
                return Ok(Value::String(raw.to_string()));
            }
            Ok(Value::String(raw.to_string()))
        }
    }
}

/// Coerces a CLI string value for a column type (`Boolean`, `Number`, `Date`, `Entity Array`,
/// `Array`, `JSON`, `Object ID`, etc.) using Node's `parseCliFieldValue` semantics.
pub fn coerce_field_value(col_type: &str, raw: &str) -> Result<Value, CliError> {
    let kind = match col_type {
        "Boolean" => FieldFlagKind::Bool,
        "Number"
        | "Positive Number"
        | "Small Positive Number"
        | "Big Positive Number"
        | "Small Number"
        | "Big Number"
        | "PositiveNumber"
        | "SmallPositiveNumber"
        | "BigPositiveNumber"
        | "SmallNumber"
        | "BigNumber" => FieldFlagKind::Number,
        "Date" => FieldFlagKind::DateTime,
        "Entity Array" | "EntityArray" => FieldFlagKind::IdSet,
        "Array" => FieldFlagKind::StringSet,
        "JSON" => FieldFlagKind::Json,
        "Monitor Steps" | "MonitorSteps" => FieldFlagKind::MonitorSteps,
        _ => FieldFlagKind::String,
    };
    let value_name = match kind {
        FieldFlagKind::Bool => "[true|false]",
        FieldFlagKind::Number => "<number>",
        FieldFlagKind::DateTime => "<date>",
        FieldFlagKind::IdSet => "<ids>",
        FieldFlagKind::StringSet => "<values>",
        FieldFlagKind::Json | FieldFlagKind::MonitorSteps => "<json>",
        FieldFlagKind::String => match col_type {
            "Object ID" | "ObjectID" | "Entity" => "<id>",
            "Permission" => "<permission>",
            _ => "<text>",
        },
    };
    let normalized_type = match col_type {
        "ObjectID" | "Entity" => "Object ID",
        _ => col_type,
    };
    let desc = CliFieldFlagDescriptor {
        column_name: "value",
        flag: "--value".to_string(),
        value_name,
        kind,
        column_type: match normalized_type {
            "Object ID" => "Object ID",
            "Permission" => "Permission",
            _ => "",
        },
        is_required: false,
        in_create: true,
        in_update: true,
        description: String::new(),
        related_resource: None,
        is_secret: false,
        person: None,
    };
    let given = if kind == FieldFlagKind::Bool && ou_config::js::trim(raw).is_empty() {
        Given::Flag
    } else {
        Given::Text(raw.to_string())
    };
    parse_cli_field_value(&desc, &given)
}

/// Validates and builds `miscDataProps` for `custom-role delete` choice flags.
pub fn build_custom_role_delete_choices(
    deleted_id: &str,
    workflows_run_as: Option<&str>,
    custom_role_id: Option<&str>,
) -> Result<Option<Value>, CliError> {
    let Some(raw_mode) = workflows_run_as else {
        if custom_role_id.is_some() {
            return Err(CliError::new(
                "--workflows-run-as-custom-role-id requires --workflows-run-as CustomRole.",
            ));
        }
        return Ok(None);
    };

    let normalized: String = raw_mode
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();

    match normalized.as_str() {
        "projectowner" => Err(CliError::new(
            "Workflows cannot run as ProjectOwner when deleting a custom role. Use Default or CustomRole.",
        )),
        "default" => {
            if custom_role_id.is_some() {
                return Err(CliError::new(
                    "--workflows-run-as-custom-role-id is only allowed with --workflows-run-as CustomRole.",
                ));
            }
            Ok(Some(json!({ "workflowsRunAs": "Default" })))
        }
        "customrole" => {
            let Some(replacement) = custom_role_id.map(str::trim).filter(|s| !s.is_empty()) else {
                return Err(CliError::new(
                    "--workflows-run-as CustomRole requires --workflows-run-as-custom-role-id <id>.",
                ));
            };
            uuid::Uuid::parse_str(replacement)
                .map_err(|_| CliError::new(format!("Invalid replacement role UUID \"{replacement}\".")))?;
            if replacement.eq_ignore_ascii_case(deleted_id) {
                return Err(CliError::new(
                    "Replacement custom role ID cannot be the same as the role being deleted.",
                ));
            }
            Ok(Some(json!({
                "workflowsRunAs": "CustomRole",
                "workflowsRunAsCustomRoleId": replacement,
            })))
        }
        _ => Err(CliError::new(format!(
            "Invalid --workflows-run-as value \"{raw_mode}\". Use Default or CustomRole."
        ))),
    }
}

/// The user ID of the member or invitee of the key's project with this address, or `None`
/// when nobody in the project has it, as `findPersonIdByEmail` in
/// `packages/CLI/Utils/People.ts` finds it: the members with that address
/// (`POST /api/team-member/get-list`, oldest first, at most 100), and the first whose
/// address matches exactly, in any case. A refusal says what the key needs.
pub async fn find_person_id_by_email(
    client: &ApiClient,
    email: &str,
) -> Result<Option<String>, CliError> {
    let needle = normalize_person_email(email);
    let resp = client
        .list(
            "/team-member",
            json!({ "user": { "email": needle } }),
            json!({ "_id": true, "userId": true, "user": { "_id": true, "email": true } }),
            0,
            100,
            json!({ "createdAt": "ASC" }),
        )
        .await
        .map_err(|error| {
            CliError::new(format!(
                "The CLI finds {email} among this project's members and invitees, and could not: {} It reads them as the project's team members, so the key needs a permission that may read those, such as Project Member, Project Admin or Read Teams. Or name the person by user ID instead.",
                error.message
            ))
        })?;
    let rows = match &resp.body {
        Value::Array(rows) => rows.as_slice(),
        body => body
            .get("data")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice),
    };
    Ok(rows.iter().find_map(|member| {
        let user = member.get("user");
        if normalize_person_email(api_string(user.and_then(|u| u.get("email")))) != needle {
            return None;
        }
        [
            api_string(member.get("userId")),
            api_string(user.and_then(|u| u.get("_id"))),
        ]
        .into_iter()
        .find(|id| !id.is_empty())
        .map(str::to_string)
    }))
}

/// `normalizePersonEmail`: trimmed, in lower case.
pub fn normalize_person_email(email: &str) -> String {
    ou_config::js::trim(email).to_lowercase()
}

/// A string the API may wrap: `"x"`, `{"_type": …, "value": "x"}` or `{"_id": "x"}`
/// (`apiString` in `People.ts`); empty for anything else.
fn api_string(value: Option<&Value>) -> &str {
    match value {
        Some(Value::String(s)) => s,
        Some(Value::Object(map)) => map
            .get("value")
            .and_then(Value::as_str)
            .or_else(|| map.get("_id").and_then(Value::as_str))
            .unwrap_or(""),
        _ => "",
    }
}

/// The columns of a record's friendly ID: `INC-18` in one, `18` in the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FriendlyIdColumns {
    pub with_prefix_column: &'static str,
    pub number_column: &'static str,
    pub example: &'static str,
}

/// Whether `id` is a UUID as `ObjectID.isValidUUID` reads one: 8-4-4-4-12 hex digits, of
/// either case.
pub fn is_valid_uuid(id: &str) -> bool {
    let groups: Vec<&str> = id.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The query `resolveRecordId` finds a record by its trimmed friendly ID with: `INC-18`
/// (`/^[A-Za-z][A-Za-z0-9]*-\d+$/`) by the prefixed column, upper-cased; `18` or `#18` by
/// the number column, when above 0. `None` for anything else.
pub fn friendly_id_query(columns: FriendlyIdColumns, trimmed: &str) -> Option<Value> {
    let all_digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let is_prefixed = trimmed.split_once('-').is_some_and(|(prefix, number)| {
        prefix.starts_with(|ch: char| ch.is_ascii_alphabetic())
            && prefix.bytes().all(|b| b.is_ascii_alphanumeric())
            && all_digits(number)
    });
    if is_prefixed {
        return Some(json!({ columns.with_prefix_column: trimmed.to_ascii_uppercase() }));
    }
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !all_digits(digits) {
        return None;
    }
    // `Number.parseInt`: past what a u64 holds, the nearest double, and past that, Infinity.
    let number = match digits.parse::<u64>() {
        Ok(number) => Value::from(number),
        Err(_) => digits
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .map(Value::from)?,
    };
    (number.as_f64() > Some(0.0)).then(|| json!({ columns.number_column: number }))
}

/// Parsed dynamic field flags.
#[derive(Debug, Default, Clone)]
pub struct ParsedFieldFlags {
    /// Coerced column values keyed by database column name, and the people the person
    /// flags name by address, under their companion's name (`userEmail`, `ownerUserEmails`).
    pub fields: BTreeMap<String, Value>,
}

/// A column that names a person, or people, by user ID, which a create or an update may name
/// by email address instead, as `getCliFieldFlags`'s `person` in
/// `packages/Common/Utils/DeveloperDocs/CliCommands.ts` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonField {
    /// The column: `userId`, `ownerUsers`.
    pub column_name: &'static str,
    /// Its flag: `--user-id`, `--owner-users`.
    pub flag: String,
    /// The companion naming them by address, in `--data`: `userEmail`, `ownerUserEmails`.
    pub email_column_name: String,
    /// The companion's flag: `--user-email`, `--owner-user-emails`.
    pub email_flag: String,
    /// Whether the column names a set of people.
    pub is_list: bool,
    /// Whether someone nobody in the project has the address of is invited by it.
    pub invites_by_email: bool,
}

/// The model whose records are people (`PERSON_TABLE_NAME`).
const PERSON_TABLE_NAME: &str = "User";

/// The person columns whose companion invites rather than finds (`INVITED_BY_EMAIL`).
const INVITED_BY_EMAIL: &[(&str, &str)] = &[("TeamMember", "userId")];

/// `getPersonEmailColumnName`: `userId` -> `userEmail`, `ownerUsers` -> `ownerUserEmails`.
pub fn person_email_column_name(column_name: &str, is_list: bool) -> String {
    let (suffix, replacement, otherwise) = if is_list {
        ("Users", "UserEmails", "Emails")
    } else {
        ("Id", "Email", "Email")
    };
    match column_name.strip_suffix(suffix) {
        Some(stem) if !stem.is_empty() => format!("{stem}{replacement}"),
        _ => format!("{column_name}{otherwise}"),
    }
}

/// `isCliFieldFlagAllowed`: no flag the CLI uses itself, and none Commander reads as a
/// negation.
fn is_field_flag_allowed(kebab: &str) -> bool {
    !CLI_RESERVED_FLAGS.contains(&kebab) && !kebab.starts_with("no-")
}

/// Write operation for separating create vs update field flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldFlagOperation {
    /// `oneuptime <resource> create`
    Create,
    /// `oneuptime <resource> update <id>`
    Update,
}

/// Value kind matching Node's `TerraformValueKind` (`TerraformSchema.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldFlagKind {
    String,
    Number,
    Bool,
    DateTime,
    IdSet,
    StringSet,
    Json,
    MonitorSteps,
}

/// Full metadata for one CLI field flag (`CliFieldFlag` in `CliCommands.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliFieldFlagDescriptor {
    pub column_name: &'static str,
    pub flag: String,
    pub value_name: &'static str,
    pub kind: FieldFlagKind,
    pub column_type: &'static str,
    /// A create must give it (or the person's email address instead).
    pub is_required: bool,
    pub in_create: bool,
    pub in_update: bool,
    /// What the field is for, on one line: the model's words, or its title.
    pub description: String,
    pub related_resource: Option<String>,
    /// Hashed or encrypted: OneUptime never shows it again.
    pub is_secret: bool,
    pub person: Option<PersonField>,
}

/// The base model's columns that say what created a record and what last changed it
/// (`RECORD_ACTOR_COLUMNS`): read by whoever may read who created it, written by no request.
const RECORD_ACTOR_FIELDS: &[&str] = &[
    "createdByActorType",
    "createdByActorId",
    "lastModifiedAt",
    "lastModifiedByActorType",
    "lastModifiedByActorId",
    "lastModifiedByUserId",
    "lastModifiedByUser",
];

/// The timestamps, read as the record is (`TIMESTAMP_ACCESS_CONTROL_COLUMNS`).
const TIMESTAMP_FIELDS: &[&str] = &["createdAt", "deletedAt", "updatedAt"];

/// The columns every select may name, whatever the caller holds (`ALWAYS_SELECTABLE_COLUMNS`
/// in `Common/Types/HeldPermissions.ts`): a field without a read rule is readable when it is
/// one of them.
const SELECTABLE_WITHOUT_READ_RULE: &[&str] =
    &["_id", "createdAt", "updatedAt", "deletedAt", "version"];

/// `OnCallRuleBaseModel`'s relation to the holiday calendar, read and written as the rule is.
const ON_CALL_RULE_HOLIDAY_CALENDAR: &str = "workingHoursHolidayCalendar";

/// A column or a relation of a model: what `getTableColumns` lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelField {
    Column(&'static PgColumnDescriptor),
    Relation(&'static PgRelationDescriptor),
}

impl ModelField {
    /// The property: `incidentSeverityId`, `labels`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Column(col) => col.name,
            Self::Relation(rel) => rel.property_name,
        }
    }

    /// Its `TableColumnType`: a relation to one record is an Entity, to several an Entity Array.
    pub fn column_type(self) -> &'static str {
        match self {
            Self::Column(col) => col.column_type.unwrap_or(col.sql_type),
            Self::Relation(rel) if rel.relation_type == "many-to-many" => "Entity Array",
            Self::Relation(_) => "Entity",
        }
    }

    /// What the model calls it, or its name (`column.title || name`).
    pub fn title(self) -> &'static str {
        match self {
            Self::Column(col) => col.title.filter(|t| !t.is_empty()).unwrap_or(col.name),
            Self::Relation(rel) => rel
                .title
                .filter(|t| !t.is_empty())
                .unwrap_or(rel.property_name),
        }
    }

    /// What the model says it is for.
    pub fn description(self) -> Option<&'static str> {
        match self {
            Self::Column(col) => col.description,
            Self::Relation(rel) => rel.description,
        }
    }
}

/// Every column and relation of a model, in the order it declares them, the base model's
/// first (`getTableColumns`).
pub fn model_fields(pg: &PgTableDescriptor) -> Vec<ModelField> {
    pg.field_order()
        .iter()
        .filter_map(|name| {
            pg.find_column(name).map(ModelField::Column).or_else(|| {
                pg.relations()
                    .iter()
                    .find(|rel| rel.property_name == *name)
                    .map(ModelField::Relation)
            })
        })
        .collect()
}

/// Who may set a field on create, read it, and set it on update.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct FieldAccess {
    create: Vec<&'static str>,
    read: Vec<&'static str>,
    update: Vec<&'static str>,
}

fn table_access(pg: &PgTableDescriptor) -> FieldAccess {
    FieldAccess {
        create: pg.create_permissions().to_vec(),
        read: pg.read_permissions().to_vec(),
        update: pg.update_permissions().to_vec(),
    }
}

fn is_rule_model(table: &PgTableDescriptor) -> bool {
    table.find_column(RULE_CRITERIA_COLUMN).is_some()
        && table.find_column(RULE_EMPTIED_LIMITS_COLUMN).is_some()
}

fn is_on_call_rule_model(table: &PgTableDescriptor) -> bool {
    ON_CALL_RULE_COLUMNS
        .iter()
        .all(|name| table.find_column(name).is_some())
}

/// A field's access rule, as the model merges them (`getColumnAccessControlForAllColumns`):
/// the ID and the timestamps as the record, what created and last changed it as who created
/// it, a rule's own fields as the rule, and any other field as it declares; `None` for a field
/// that declares none.
fn field_access(pg: &PgTableDescriptor, field: ModelField) -> Option<FieldAccess> {
    let name = field.name();
    // RuleBaseModel's and OnCallRuleBaseModel's, over the base model's.
    if is_rule_model(pg) {
        if name == RULE_CRITERIA_COLUMN {
            return Some(table_access(pg));
        }
        if name == RULE_EMPTIED_LIMITS_COLUMN {
            return Some(FieldAccess {
                read: pg.read_permissions().to_vec(),
                ..FieldAccess::default()
            });
        }
    }
    if is_on_call_rule_model(pg)
        && (ON_CALL_RULE_COLUMNS.contains(&name) || name == ON_CALL_RULE_HOLIDAY_CALENDAR)
    {
        return Some(table_access(pg));
    }
    if RECORD_ACTOR_FIELDS.contains(&name) {
        let readers = pg
            .find_column("createdByUserId")
            .and_then(|col| col.declared_read_permissions())
            .unwrap_or(pg.read_permissions());
        return Some(FieldAccess {
            read: readers.iter().copied().filter(|p| *p != "Public").collect(),
            ..FieldAccess::default()
        });
    }
    if name == "_id" {
        return Some(table_access(pg));
    }
    if TIMESTAMP_FIELDS.contains(&name) {
        let table = table_access(pg);
        // A session awaiting SSO reads no timestamps; API keys keep what they read.
        let mut read: Vec<&'static str> = Vec::with_capacity(table.read.len());
        for permission in &table.read {
            let permission = if *permission == "UnAuthorizedSsoUser" {
                "ProjectApiKey"
            } else {
                permission
            };
            if !read.contains(&permission) {
                read.push(permission);
            }
        }
        return Some(FieldAccess { read, ..table });
    }
    match field {
        ModelField::Column(col) => col.has_declared_access_control().then(|| FieldAccess {
            create: col.create_permissions().to_vec(),
            read: col.read_permissions().to_vec(),
            update: col.update_permissions().to_vec(),
        }),
        ModelField::Relation(rel) => rel.has_declared_access_control().then(|| FieldAccess {
            create: rel.create_permissions().to_vec(),
            read: rel.read_permissions().to_vec(),
            update: rel.update_permissions().to_vec(),
        }),
    }
}

/// Whether a key may read the field back (`isReadableColumn` in `SelectFieldGenerator.ts`):
/// its read rule names someone other than a signed-in user alone; without one, it is a
/// column every select may name.
fn is_readable_field(pg: &PgTableDescriptor, field: ModelField) -> bool {
    match field_access(pg, field) {
        Some(access) => !access.read.is_empty() && access.read != ["CurrentUser"],
        None => SELECTABLE_WITHOUT_READ_RULE.contains(&field.name()),
    }
}

/// Whether the API's create (or update) schema has the field (`isColumnInWriteSchema` in
/// `TerraformSchema.ts`): not one the reference leaves out, a relation to one record, or
/// what only OneUptime writes; one without an access rule always, one with a rule when it
/// lets someone write it.
fn is_in_write_schema(pg: &PgTableDescriptor, field: ModelField, op: FieldFlagOperation) -> bool {
    match field {
        ModelField::Column(col) => {
            if col.hide_column_in_documentation
                || col.computed
                || col.server_owned == Some("always")
            {
                return false;
            }
        }
        ModelField::Relation(rel) => {
            if rel.relation_type != "many-to-many" || rel.server_owned == Some("always") {
                return false;
            }
        }
    }
    let name = field.name();
    if name == "_id" || AUTO_GENERATED_COLUMNS.contains(&name) {
        return false;
    }
    match field_access(pg, field) {
        None => true,
        Some(access) => match op {
            FieldFlagOperation::Create => !access.create.is_empty(),
            FieldFlagOperation::Update => !access.update.is_empty(),
        },
    }
}

/// A field a create or an update of a model's records may set (`TerraformAttributeDescriptor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteAttribute {
    pub field: ModelField,
    /// What the command line writes it as; `None` for what it cannot write (a file's bytes).
    pub kind: Option<FieldFlagKind>,
    pub in_create: bool,
    pub in_update: bool,
    /// A create must give it.
    pub is_required: bool,
    /// Hashed or encrypted, or named as a credential: OneUptime never shows it again.
    pub is_secret: bool,
    /// The table of the records an ID or a list of IDs names.
    pub related_table: Option<&'static str>,
}

/// The fields a create or an update of a model's records may set, in the order the model
/// declares them (`getTerraformAttributes` in `TerraformSchema.ts`): none when the public API
/// cannot create its records.
pub fn write_attributes(pg: &PgTableDescriptor) -> Vec<WriteAttribute> {
    if !pg.enable_documentation
        || pg.crud_api_path.is_none()
        || is_api_excluded_for_permissions(pg.create_permissions())
    {
        return Vec::new();
    }
    let can_update = !is_api_excluded_for_permissions(pg.update_permissions());
    // The ID columns whose relation names them (`getRelatedModelsByForeignKey`).
    let foreign_keys: HashMap<&str, &str> = pg
        .relations()
        .iter()
        .filter(|rel| rel.relation_type == "many-to-one")
        .filter_map(|rel| Some((rel.many_to_one_relation_column?, rel.target_table)))
        .collect();
    model_fields(pg)
        .into_iter()
        .filter_map(|field| {
            let in_create = is_in_write_schema(pg, field, FieldFlagOperation::Create);
            let in_update = can_update && is_in_write_schema(pg, field, FieldFlagOperation::Update);
            if (!in_create && !in_update) || is_decided_by_someone_else(pg.table_name, field.name())
            {
                return None;
            }
            let kind = column_flag_kind(field.column_type());
            let related_table = match field {
                ModelField::Relation(rel) => Some(rel.target_table),
                ModelField::Column(col) => foreign_keys.get(col.name).copied(),
            };
            Some(WriteAttribute {
                field,
                kind,
                in_create,
                in_update,
                is_required: in_create && is_required_on_create(field),
                is_secret: is_secret_field(field, kind),
                related_table,
            })
        })
        .collect()
}

/// Whether the create schema requires the field (`isColumnRequiredOnCreate`): not one with a
/// default, a slug, the project's ID, or one of any value.
fn is_required_on_create(field: ModelField) -> bool {
    match field {
        ModelField::Column(col) => {
            let column_type = col.column_type.unwrap_or_default();
            let is_project_id = column_type == "Object ID"
                && col
                    .title
                    .is_some_and(|title| title.to_lowercase() == "project id");
            col.required
                && !col.default_on_create
                && !matches!(column_type, "Slug" | "JSON" | "File" | "Buffer")
                && !is_project_id
        }
        ModelField::Relation(rel) => rel.relation_type == "many-to-many" && rel.required,
    }
}

/// `getSecretKind`: hashed, encrypted or marked a secret, or text named as a credential.
fn is_secret_field(field: ModelField, kind: Option<FieldFlagKind>) -> bool {
    let ModelField::Column(col) = field else {
        return false;
    };
    col.hashed
        || matches!(col.column_type, Some("Hashed String" | "Password"))
        || col.encrypted
        || col.secret
        || (kind == Some(FieldFlagKind::String) && is_secret_field_name(col.name))
}

/// The last word of a field name that makes it a credential (`SECRET_LAST_WORDS`).
const SECRET_LAST_WORDS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "secret",
    "secrets",
    "token",
    "credential",
    "credentials",
];

/// What makes a `...Key` a credential (`SECRET_KEY_QUALIFIERS`).
const SECRET_KEY_QUALIFIERS: &[&str] = &[
    "secret",
    "api",
    "private",
    "auth",
    "priv",
    "access",
    "signing",
    "encryption",
    "client",
    "license",
    "master",
    "certificate",
];

/// Whether a field's name says it holds a credential, by its last words (`isSecretFieldName`
/// in `TerraformValues.ts`): `apiKey`, `webhookSecretKey`, `bearerToken`, not `apiKeyId`.
pub fn is_secret_field_name(name: &str) -> bool {
    // `name.replace(/([a-z\d])([A-Z])/g, "$1 $2")`, then the capital runs split.
    let chars: Vec<char> = name.chars().collect();
    let mut spaced = String::with_capacity(name.len() + 8);
    for (index, ch) in chars.iter().enumerate() {
        if index > 0
            && ch.is_ascii_uppercase()
            && (chars[index - 1].is_ascii_lowercase() || chars[index - 1].is_ascii_digit())
        {
            spaced.push(' ');
        }
        spaced.push(*ch);
    }
    let lower = split_capital_runs_before_words(&spaced, " ").to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|word| !word.is_empty())
        .collect();
    let Some(last) = words.last() else {
        return false;
    };
    let previous = words.len().checked_sub(2).map(|index| words[index]);
    SECRET_LAST_WORDS.contains(last)
        || (*last == "key" && previous.is_some_and(|word| SECRET_KEY_QUALIFIERS.contains(&word)))
        || (*last == "string" && previous == Some("community"))
}

/// Whether a column is decided by someone else (`PeopleByEmail.isDecidedBySomeoneElse`).
fn is_decided_by_someone_else(table_name: &str, column_name: &str) -> bool {
    column_name == "isOwnerNotified"
        || (table_name == "TeamMember"
            && matches!(
                column_name,
                "hasAcceptedInvitation" | "invitationAcceptedAt"
            ))
}

fn column_flag_kind(col_type: &str) -> Option<FieldFlagKind> {
    match col_type {
        "Boolean" => Some(FieldFlagKind::Bool),
        "Number"
        | "Positive Number"
        | "Small Positive Number"
        | "Big Positive Number"
        | "Small Number"
        | "Big Number" => Some(FieldFlagKind::Number),
        "Date" => Some(FieldFlagKind::DateTime),
        "Entity Array" => Some(FieldFlagKind::IdSet),
        "Array" => Some(FieldFlagKind::StringSet),
        "JSON" => Some(FieldFlagKind::Json),
        "Monitor Steps" => Some(FieldFlagKind::MonitorSteps),
        "File" | "Buffer" | "Entity" => None,
        "Object ID" | "Text" | "Long Text" | "Very Long Text" | "Name" | "Description" | "Slug"
        | "Markdown" | "HTML" | "JavaSCript" | "CSS" | "Email" | "Phone" | "Domain"
        | "Short URL" | "URL" | "One Time Password" | "Color" | "Version" | "IP" | "Port"
        | "Monitor Type" | "Workflow Status" | "Custom Field Type" | "Hashed String"
        | "Password" | "Permission" => Some(FieldFlagKind::String),
        _ => None,
    }
}

fn related_cli_resource_name(target_table: &str) -> Option<String> {
    let target = ou_schema_ir::PG_TABLES
        .iter()
        .find(|t| t.table_name == target_table)?;
    if !target.enable_documentation || target.crud_api_path.is_none() {
        return None;
    }
    let has_any_op = !is_api_excluded_for_permissions(target.read_permissions())
        || !is_api_excluded_for_permissions(target.create_permissions())
        || !is_api_excluded_for_permissions(target.update_permissions())
        || !is_api_excluded_for_permissions(target.delete_permissions());
    has_any_op.then(|| cli_resource_name(target.table_name, target.singular_name))
}

/// What a flag of this kind takes, as its help writes it (`getValueName`).
fn flag_value_name(kind: FieldFlagKind, column_type: &str, names_records: bool) -> &'static str {
    match kind {
        FieldFlagKind::Number => "<number>",
        FieldFlagKind::Bool => "[true|false]",
        FieldFlagKind::DateTime => "<date>",
        FieldFlagKind::IdSet => "<ids>",
        FieldFlagKind::StringSet => "<values>",
        FieldFlagKind::Json | FieldFlagKind::MonitorSteps => "<json>",
        FieldFlagKind::String if column_type == "Object ID" || names_records => "<id>",
        FieldFlagKind::String => match column_type {
            "Color" => "<color>",
            "Email" => "<email>",
            "Short URL" | "URL" => "<url>",
            "Phone" => "<phone>",
            "Domain" => "<domain>",
            "Permission" => "<permission>",
            _ => "<text>",
        },
    }
}

/// Every CLI field flag for a resource, in the order the model declares its fields
/// (`getCliFieldFlags` in `CliCommands.ts`): the fields a create or an update may set
/// ([`write_attributes`]), less the ones the server fills in, those the command line cannot
/// write and those whose name the CLI uses itself; a person's ID with its email companion.
pub fn cli_field_flags(resource: &ResourceDescriptor) -> Vec<CliFieldFlagDescriptor> {
    let Some(pg) = resource.pg_table else {
        return Vec::new();
    };
    let mut flags = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for attribute in write_attributes(pg) {
        let name = attribute.field.name();
        // `canHaveFlag`.
        let Some(kind) = attribute.kind else {
            continue;
        };
        if SERVER_SET_COLUMNS.contains(&name) {
            continue;
        }
        let flag = to_cli_flag(name);
        // Two columns of one name in kebab case: the first keeps the flag.
        if !is_field_flag_allowed(&flag[2..]) || !seen.insert(flag.clone()) {
            continue;
        }
        let column_type = attribute.field.column_type();
        let is_list = kind == FieldFlagKind::IdSet;
        let person = (attribute.related_table == Some(PERSON_TABLE_NAME)
            && (is_list || kind == FieldFlagKind::String))
            .then(|| {
                let email_column_name = person_email_column_name(name, is_list);
                let email_flag = to_cli_flag(&email_column_name);
                is_field_flag_allowed(&email_flag[2..]).then(|| PersonField {
                    column_name: name,
                    flag: flag.clone(),
                    email_column_name,
                    email_flag,
                    is_list,
                    invites_by_email: INVITED_BY_EMAIL.contains(&(pg.table_name, name)),
                })
            })
            .flatten();
        if let Some(person) = &person {
            seen.insert(person.email_flag.clone());
        }
        let field = attribute.field;
        flags.push(CliFieldFlagDescriptor {
            column_name: name,
            value_name: flag_value_name(kind, column_type, attribute.related_table.is_some()),
            flag,
            kind,
            column_type,
            is_required: attribute.is_required,
            in_create: attribute.in_create,
            in_update: attribute.in_update,
            // `describeField`: the model's words, or its title.
            description: one_line(
                field
                    .description()
                    .filter(|text| !text.is_empty())
                    .unwrap_or(field.title()),
            ),
            related_resource: attribute.related_table.and_then(related_cli_resource_name),
            is_secret: attribute.is_secret,
            person,
        });
    }
    flags
}

/// A flag's help: what the field is for, then what the flag takes, and whether a create must
/// give it (`getCliFieldFlagHelp` in `CliCommands.ts`).
pub fn field_flag_help(flag: &CliFieldFlagDescriptor, op: FieldFlagOperation) -> String {
    let mut parts: Vec<String> = Vec::new();
    if op == FieldFlagOperation::Create && flag.is_required {
        parts.push(match &flag.person {
            Some(person) => format!("Required, or {}.", person.email_flag),
            None => "Required.".to_string(),
        });
    }
    if !flag.description.is_empty() {
        parts.push(with_full_stop(&flag.description));
    }
    match (flag.kind, &flag.related_resource) {
        (FieldFlagKind::IdSet, Some(related)) => parts.push(format!(
            "IDs separated by commas, from `oneuptime {related} list`."
        )),
        (FieldFlagKind::IdSet, None) => parts.push("IDs separated by commas.".to_string()),
        (FieldFlagKind::StringSet, _) => {
            parts.push("Values separated by commas, or a JSON array.".to_string())
        }
        (FieldFlagKind::Json | FieldFlagKind::MonitorSteps, _) => parts.push("JSON.".to_string()),
        (FieldFlagKind::DateTime, _) => {
            parts.push("A date and time, such as 2026-11-01T10:00:00Z.".to_string())
        }
        (_, Some(related)) => parts.push(format!("An ID from `oneuptime {related} list`.")),
        (_, None) => {}
    }
    if flag.is_secret {
        parts.push("Secret: OneUptime never shows it again.".to_string());
    }
    parts.join(" ")
}

/// The text, ending in a full stop unless it ends in one, `!`, `?` or `)` (`withFullStop`).
fn with_full_stop(text: &str) -> String {
    if text.ends_with(['.', '!', '?', ')']) {
        text.to_string()
    } else {
        format!("{text}.")
    }
}

/// What a person's email companion says it is (`describePersonEmail` in `PeopleByEmail.ts`):
/// `id_name` is the flag it sits beside.
pub fn describe_person_email(id_name: &str, is_list: bool, invites_by_email: bool) -> String {
    if is_list {
        return format!("The email addresses of the people in `{id_name}`, instead of their IDs: each one of someone in this project, or invited to it. Give one of the two.");
    }
    if invites_by_email {
        return format!("The email address of the person in `{id_name}`, instead of their ID. Someone who is not in the project yet is invited to it, as the dashboard's Invite does: OneUptime emails them, and they join when they accept. Give one of the two.");
    }
    format!("The email address of the person in `{id_name}`, instead of their ID: someone in this project, or invited to it. Give one of the two.")
}

/// The columns of a resource that name people (derived from [`cli_field_flags`]).
pub fn person_fields(resource: &ResourceDescriptor) -> Vec<PersonField> {
    cli_field_flags(resource)
        .into_iter()
        .filter_map(|flag| flag.person)
        .collect()
}

/// The columns of a resource that name people for a specific write operation (`Create` or `Update`).
pub fn person_fields_for(
    resource: &ResourceDescriptor,
    op: FieldFlagOperation,
) -> Vec<PersonField> {
    cli_field_flags(resource)
        .into_iter()
        .filter(|f| match op {
            FieldFlagOperation::Create => f.in_create,
            FieldFlagOperation::Update => f.in_update,
        })
        .filter_map(|f| f.person)
        .collect()
}

/// The fields a create's or an update's field flags give (`readFieldFlags` in `FieldFlags.ts`).
pub fn parse_dynamic_field_flags_for(
    resource: &ResourceDescriptor,
    op: FieldFlagOperation,
    parsed: &Parsed,
) -> Result<ParsedFieldFlags, CliError> {
    let mut fields = BTreeMap::new();
    for desc in cli_field_flags(resource) {
        let allowed = match op {
            FieldFlagOperation::Create => desc.in_create,
            FieldFlagOperation::Update => desc.in_update,
        };
        if !allowed {
            continue;
        }
        if let Some(given) = parsed.given(&desc.flag) {
            fields.insert(
                desc.column_name.to_string(),
                parse_cli_field_value(&desc, given)?,
            );
        }
        if let Some(ref person) = desc.person {
            if let Some(val) = parsed.text(&person.email_flag) {
                let given = if person.is_list {
                    Value::Array(
                        val.split(',')
                            .map(ou_config::js::trim)
                            .filter(|email| !email.is_empty())
                            .map(|email| Value::String(email.to_string()))
                            .collect(),
                    )
                } else {
                    Value::String(ou_config::js::trim(val).to_string())
                };
                fields.insert(person.email_column_name.clone(), given);
            }
        }
    }
    Ok(ParsedFieldFlags { fields })
}

/// Convenience wrapper for parsing create field flags.
pub fn parse_dynamic_field_flags(
    resource: &ResourceDescriptor,
    parsed: &Parsed,
) -> Result<ParsedFieldFlags, CliError> {
    parse_dynamic_field_flags_for(resource, FieldFlagOperation::Create, parsed)
}

/// The options a create's or an update's field flags add, with their help (`addFieldFlags`):
/// each field's flag, then its person's email companion.
pub fn field_flag_options_for(
    resource: &ResourceDescriptor,
    op: FieldFlagOperation,
) -> Vec<OptionSpec> {
    let mut options = Vec::new();
    for desc in cli_field_flags(resource) {
        let allowed = match op {
            FieldFlagOperation::Create => desc.in_create,
            FieldFlagOperation::Update => desc.in_update,
        };
        if !allowed {
            continue;
        }
        options.push(
            OptionSpec::new(&format!("{} {}", desc.flag, desc.value_name))
                .describe(&field_flag_help(&desc, op)),
        );
        if let Some(person) = &desc.person {
            let value_name = if person.is_list {
                "<emails>"
            } else {
                "<email>"
            };
            options.push(
                OptionSpec::new(&format!("{} {value_name}", person.email_flag)).describe(
                    &describe_person_email(&desc.flag, person.is_list, person.invites_by_email),
                ),
            );
        }
    }
    options
}

/// The options a create's field flags add.
pub fn field_flag_options(resource: &ResourceDescriptor) -> Vec<OptionSpec> {
    field_flag_options_for(resource, FieldFlagOperation::Create)
}

/// Whether a permission list excludes an API endpoint/resource (`isApiExcludedForPermissions`).
fn is_api_excluded_for_permissions(perms: &[&str]) -> bool {
    perms.is_empty() || perms.iter().all(|p| matches!(*p, "Public" | "CurrentUser"))
}

fn has_api_key_perm(perms: &[&str]) -> bool {
    !is_api_excluded_for_permissions(perms)
}

fn all_column_names(resource: &ResourceDescriptor) -> BTreeSet<&'static str> {
    match (resource.pg_table, resource.ch_table) {
        (Some(pg), _) => pg.columns().iter().map(|c| c.name).collect(),
        (None, Some(ch)) => ch.columns().iter().map(|c| c.key).collect(),
        (None, None) => BTreeSet::new(),
    }
}

fn action_spec_for_path(api_path: &str) -> Option<ActionSpecKind> {
    match api_path {
        "/incident" => Some(ActionSpecKind::Incident),
        "/alert" => Some(ActionSpecKind::Alert),
        "/incident-episode" => Some(ActionSpecKind::IncidentEpisode),
        "/alert-episode" => Some(ActionSpecKind::AlertEpisode),
        "/scheduled-maintenance" => Some(ActionSpecKind::ScheduledMaintenance),
        _ => None,
    }
}

/// Converts CamelCase / spaces to kebab-case (`incidentSeverityId` -> `incident-severity-id`).
pub fn to_kebab_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 4);
    let mut prev_lower_or_digit = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_ascii_uppercase() {
                if prev_lower_or_digit && !out.ends_with('-') {
                    out.push('-');
                }
                out.push(ch.to_ascii_lowercase());
                prev_lower_or_digit = false;
            } else {
                out.push(ch);
                prev_lower_or_digit = true;
            }
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
            prev_lower_or_digit = false;
        }
    }
    out.trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commander::{read_command, CommandSpec, OptionSpec, Reading};
    use std::cell::RefCell;
    use std::future::{IntoFuture, Ready};
    use std::rc::Rc;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const UID: &str = "11111111-1111-4111-8111-111111111111";

    fn resource(name: &str) -> Result<ResourceDescriptor, String> {
        build_resource_catalog()
            .into_iter()
            .find(|r| r.name == name)
            .ok_or(format!("the catalog has no {name} resource"))
    }

    /// A resource described without any schema table.
    fn tableless() -> ResourceDescriptor {
        ResourceDescriptor {
            name: "widget".into(),
            singular_name: "Widget".into(),
            plural_name: "Widgets".into(),
            model_type: ResourceModelType::Database,
            api_path: "/widget".into(),
            operations: Vec::new(),
            actions: Vec::new(),
            pg_table: None,
            ch_table: None,
            action_spec: None,
        }
    }

    #[test]
    fn a_resource_without_schema_tables_has_no_fields() -> TestResult {
        let widget = tableless();
        assert_eq!(default_select_for(&widget), json!({}));
        assert!(describe_fields(&widget).is_empty());
        // As `generateSelectFromFields` reads a model it cannot find: with no columns at all.
        for field in ["_id", "name"] {
            let err = build_explicit_select(&widget, field)
                .err()
                .ok_or("a resource without columns has no fields")?;
            assert_eq!(
                err.message,
                format!(
                    "The widget resource has no field \"{field}\". `oneuptime widget fields` lists them."
                )
            );
        }
        Ok(())
    }

    #[test]
    fn analytics_explicit_select_names_only_the_chosen_columns() -> TestResult {
        let log = resource("log")?;
        for (fields, select) in [
            (
                "body, time",
                json!({ "_id": true, "body": true, "time": true }),
            ),
            ("_id", json!({ "_id": true })),
        ] {
            assert_eq!(build_explicit_select(&log, fields)?, select, "{fields}");
        }
        // An analytics field is named whole: a dot is part of its name.
        for field in ["nope", "attributes.x"] {
            let err = build_explicit_select(&log, field)
                .err()
                .ok_or("log has no such field")?;
            assert_eq!(
                err.message,
                format!(
                    "The log resource has no field \"{field}\". `oneuptime log fields` lists them."
                )
            );
        }
        Ok(())
    }

    /// Selects `generateSelectFromFields` built for these `--fields` of an incident.
    #[test]
    fn explicit_selects_are_the_ones_node_builds() -> TestResult {
        let incident = resource("incident")?;
        let cases = [
            (
                "title, currentIncidentState, currentIncidentState.color.x, labels",
                json!({
                    "_id": true,
                    "title": true,
                    "currentIncidentState": { "_id": true, "name": true, "color": true },
                    "labels": { "_id": true, "name": true }
                }),
            ),
            ("_id,title.x", json!({ "_id": true, "title": true })),
            ("title,,title", json!({ "_id": true, "title": true })),
            (
                "monitors.name,monitors",
                json!({ "_id": true, "monitors": { "_id": true, "name": true } }),
            ),
            (
                "createdByUser.email,createdByUser",
                json!({ "_id": true, "createdByUser": { "_id": true, "email": true, "name": true } }),
            ),
        ];
        for (fields, select) in cases {
            assert_eq!(
                build_explicit_select(&incident, fields)?,
                select,
                "{fields}"
            );
        }
        for fields in ["", " , ", ",\u{a0},"] {
            let err = build_explicit_select(&incident, fields)
                .err()
                .ok_or("no field is named")?;
            assert_eq!(
                err.message,
                "--fields takes field names separated by commas. `oneuptime incident fields` lists them."
            );
        }
        Ok(())
    }

    #[test]
    fn explicit_select_reads_a_relation_with_its_id_and_name_column() -> TestResult {
        let cases = [
            (
                "incident",
                "currentIncidentState",
                json!({ "_id": true, "name": true }),
            ),
            (
                "incident-internal-note",
                "incident",
                json!({ "_id": true, "title": true }),
            ),
            (
                "status-page-subscriber",
                "statusPageResources",
                json!({ "_id": true, "displayName": true }),
            ),
            // A Domain has no name, title or display name column: its ID alone.
            ("dashboard-domain", "domain", json!({ "_id": true })),
            // A block is known by its value, the column SecurityBlock names its display name.
            (
                "block-enforcement",
                "securityBlock",
                json!({ "_id": true, "value": true }),
            ),
        ];
        for (name, relation, read) in cases {
            let mut expected = json!({ "_id": true });
            expected[relation] = read;
            assert_eq!(build_explicit_select(&resource(name)?, relation)?, expected);
        }
        Ok(())
    }

    #[test]
    fn explicit_select_merges_the_fields_dots_name_on_one_relation() -> TestResult {
        let fields = "currentIncidentState.color, currentIncidentState.order";
        assert_eq!(
            build_explicit_select(&resource("incident")?, fields)?,
            json!({
                "_id": true,
                "currentIncidentState": { "_id": true, "color": true, "order": true }
            })
        );
        Ok(())
    }

    #[test]
    fn explicit_select_reads_a_plain_column_whole_even_after_a_dot() -> TestResult {
        assert_eq!(
            build_explicit_select(&resource("incident")?, "title,title.foo,description.x")?,
            json!({ "_id": true, "title": true, "description": true })
        );
        Ok(())
    }

    #[test]
    fn explicit_select_refuses_an_unknown_relation() -> TestResult {
        let err = build_explicit_select(&resource("incident")?, "nope.name")
            .err()
            .ok_or("nope is no field of an incident")?;
        assert_eq!(
            err.message,
            "The incident resource has no field \"nope\". `oneuptime incident fields` lists them."
        );
        Ok(())
    }

    /// The queries `resolveRecordId` built for these IDs (trimmed), and the IDs it refused.
    #[test]
    fn friendly_ids_are_read_as_node_reads_them() {
        let columns = ActionSpecKind::Alert.friendly_id_columns();
        for (id, query) in [
            ("ALT-12", Some(json!({ "alertNumberWithPrefix": "ALT-12" }))),
            (
                "alt-012",
                Some(json!({ "alertNumberWithPrefix": "ALT-012" })),
            ),
            ("x9-1", Some(json!({ "alertNumberWithPrefix": "X9-1" }))),
            ("#12", Some(json!({ "alertNumber": 12 }))),
            ("0012", Some(json!({ "alertNumber": 12 }))),
            ("-18", None),
            ("9-1", None),
            ("A-", None),
            ("A-1-2", None),
            ("#", None),
            ("##1", None),
            ("#0", None),
            ("1.5", None),
            ("", None),
        ] {
            assert_eq!(friendly_id_query(columns, id), query, "{id}");
        }
        for (id, is_uuid) in [
            ("6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11", true),
            ("6F1C2A40-3B1E-4C55-9A0B-3E2F8D7C1A11", true),
            ("6f1c2a403b1e4c559a0b3e2f8d7c1a11", false),
            ("{6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11}", false),
            ("6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a1g", false),
            ("6f1c2a40-3b1e-4c55-9a0b3-e2f8d7c1a11", false),
        ] {
            assert_eq!(is_valid_uuid(id), is_uuid, "{id}");
        }
    }

    type AskedSelects = Rc<RefCell<Vec<Value>>>;

    /// A reader answering each request with the next scripted reply (then `null`), and
    /// recording the select it was asked for.
    fn scripted_reader(
        replies: Vec<Result<Value, CliError>>,
    ) -> (
        impl FnMut(Value) -> Ready<Result<Value, CliError>>,
        AskedSelects,
    ) {
        let asked = AskedSelects::default();
        let log = Rc::clone(&asked);
        let mut replies = replies.into_iter();
        let reader = move |select: Value| {
            log.borrow_mut().push(select);
            std::future::ready(replies.next().unwrap_or(Ok(Value::Null)))
        };
        (reader, asked)
    }

    fn refusal(column: &str) -> Result<Value, CliError> {
        Err(CliError::api(
            403,
            format!("You do not have permissions to select on - {column}. Ask an admin."),
        ))
    }

    #[tokio::test]
    async fn auto_strip_leaves_out_each_refused_column_and_reads_again() -> TestResult {
        let (reader, asked) =
            scripted_reader(vec![refusal("a"), refusal("b"), Ok(json!({ "data": [] }))]);
        let (value, stripped) =
            read_with_auto_strip(json!({ "_id": true, "a": true, "b": true }), false, reader)
                .await?;
        assert_eq!(value, json!({ "data": [] }));
        assert_eq!(stripped, vec!["a", "b"]);
        assert_eq!(
            *asked.borrow(),
            vec![
                json!({ "_id": true, "a": true, "b": true }),
                json!({ "_id": true, "b": true }),
                json!({ "_id": true }),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn auto_strip_gives_back_errors_that_refuse_no_selected_column() -> TestResult {
        for reply in [refusal("other"), Err(CliError::api(500, "Server error"))] {
            let expected = reply.clone().err();
            let (reader, asked) = scripted_reader(vec![reply]);
            let err = read_with_auto_strip(json!({ "_id": true }), false, reader)
                .await
                .err();
            assert_eq!(err, expected);
            assert_eq!(asked.borrow().len(), 1);
        }
        Ok(())
    }

    #[tokio::test]
    async fn auto_strip_never_leaves_out_fields_chosen_with_fields() -> TestResult {
        let (reader, asked) = scripted_reader(vec![refusal("a")]);
        let err = read_with_auto_strip(json!({ "a": true }), true, reader)
            .await
            .err()
            .ok_or("a chosen field is not left out")?;
        assert_eq!(err.status_code, Some(403));
        assert_eq!(asked.borrow().len(), 1);
        Ok(())
    }

    /// `readWithSelect`: asked again 25 times, the 26th refusal is the answer.
    #[tokio::test]
    async fn auto_strip_gives_up_after_twenty_five_refused_columns() -> TestResult {
        let columns: Vec<String> = (0..27).map(|i| format!("c{i}")).collect();
        let select = Value::Object(
            columns
                .iter()
                .map(|c| (c.clone(), Value::Bool(true)))
                .collect(),
        );
        let (reader, asked) = scripted_reader(columns.iter().map(|c| refusal(c)).collect());
        let err = read_with_auto_strip(select, false, reader)
            .await
            .err()
            .ok_or("twenty-six refusals are too many")?;
        assert_eq!(Some(err), refusal("c25").err());
        assert_eq!(asked.borrow().len(), 26);
        Ok(())
    }

    #[test]
    fn the_warnings_say_what_was_left_out_as_node_said_it() {
        assert_eq!(left_out_fields_warning(&[]), None);
        assert_eq!(
            left_out_fields_warning(&["rootCause".into(), "postmortemNote".into()]).as_deref(),
            Some("Left out fields this API key may not read: rootCause, postmortemNote.")
        );
        assert_eq!(fields_left_out_note(" , "), None);
        assert_eq!(
            fields_left_out_note("slug").as_deref(),
            Some("OneUptime left out slug: only OneUptime writes it, so the new record has OneUptime's value.")
        );
        assert_eq!(
            fields_left_out_note("slug, lastRollupAt,slug, order").as_deref(),
            Some("OneUptime left out slug, lastRollupAt and order: only OneUptime writes them, so the new record has OneUptime's values.")
        );
    }

    /// REGRESSION (#14472, finding 12): a telemetry list asked for `retentionDate`, which
    /// OneUptime refused, so every one asked twice and warned.
    #[test]
    fn a_telemetry_list_asks_only_for_what_a_key_may_read() -> TestResult {
        let catalog = build_resource_catalog();
        let logs = find_resource(&catalog, "log").ok_or("logs are a resource")?;
        let select = default_select_for(logs);
        assert_eq!(select.get("retentionDate"), None, "{select}");
        assert_eq!(select.get("_id"), Some(&Value::Bool(true)), "{select}");
        assert_eq!(select.get("body"), Some(&Value::Bool(true)), "{select}");
        Ok(())
    }

    #[test]
    fn a_refusal_without_a_column_name_names_nothing() {
        assert_eq!(
            extract_disallowed_select_column("You do not have permissions to select on - ."),
            None
        );
        assert_eq!(extract_disallowed_select_column("Something else"), None);
    }

    #[test]
    fn numbers_that_do_not_parse_are_refused() -> TestResult {
        let err = coerce_field_value("Number", "twelve")
            .err()
            .ok_or("twelve is no number")?;
        assert_eq!(
            err.message,
            "--value takes a number, and \"twelve\" is not one."
        );
        assert_eq!(
            coerce_field_value("Positive Number", " 8080 ")?,
            json!(8080)
        );
        Ok(())
    }

    #[test]
    fn entity_arrays_refuse_bad_json_and_ids_that_are_not_uuids() -> TestResult {
        let err = coerce_field_value("EntityArray", "[not json")
            .err()
            .ok_or("not JSON")?;
        assert_eq!(
            err.message,
            "--value takes values separated by commas, or a JSON array, and \"[not json\" is neither."
        );
        let err = coerce_field_value("EntityArray", "[1, 2]")
            .err()
            .ok_or("non-string array")?;
        assert_eq!(
            err.message,
            "--value takes a JSON array of strings, such as [\"a\",\"b\"]."
        );
        let err = coerce_field_value("EntityArray", &format!("abc, {UID}"))
            .err()
            .ok_or("abc is no UUID")?;
        assert_eq!(
            err.message,
            "--value takes IDs, such as 6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11, and \"abc\" is not one."
        );
        Ok(())
    }

    #[test]
    fn json_fields_refuse_text_that_is_not_json() -> TestResult {
        let err = coerce_field_value("JSON", "{oops")
            .err()
            .ok_or("not JSON")?;
        assert_eq!(
            err.message,
            "--value takes JSON, and \"{oops\" is not JSON. In Bash and zsh, wrap it in single quotes."
        );
        Ok(())
    }

    #[test]
    fn permissions_are_unquoted_only_when_they_are_json_strings() -> TestResult {
        assert_eq!(
            coerce_field_value("Permission", "\"IncidentMember\"")?,
            json!("IncidentMember")
        );
        assert_eq!(
            coerce_field_value("Permission", "ProjectOwner")?,
            json!("ProjectOwner")
        );
        assert_eq!(
            coerce_field_value("Permission", "\"bad\\q\"")?,
            json!("\"bad\\q\"")
        );
        Ok(())
    }

    #[test]
    fn custom_role_delete_refuses_a_replacement_that_is_not_a_uuid() -> TestResult {
        let err = build_custom_role_delete_choices(UID, Some("CustomRole"), Some("role-7"))
            .err()
            .ok_or("role-7 is no UUID")?;
        assert_eq!(err.message, "Invalid replacement role UUID \"role-7\".");
        Ok(())
    }

    #[test]
    fn custom_role_delete_refuses_an_unknown_workflow_mode() -> TestResult {
        let err = build_custom_role_delete_choices(UID, Some("Admin"), None)
            .err()
            .ok_or("Admin is no mode")?;
        assert_eq!(
            err.message,
            "Invalid --workflows-run-as value \"Admin\". Use Default or CustomRole."
        );
        Ok(())
    }

    type Bodies = Arc<Mutex<Vec<Value>>>;
    type Server = tokio::task::JoinHandle<std::io::Result<()>>;

    /// Answers every `POST /api/team-member/get-list` with `reply`, recording the request bodies.
    async fn team_member_server(
        reply: Value,
    ) -> Result<(ApiClient, Bodies, Server), Box<dyn std::error::Error>> {
        let bodies = Bodies::default();
        let seen = Arc::clone(&bodies);
        let app = axum::Router::new().route(
            "/api/team-member/get-list",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let seen = Arc::clone(&seen);
                let reply = reply.clone();
                async move {
                    seen.lock().await.push(body);
                    axum::Json(reply)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let client = ApiClient::new(format!("http://{}", listener.local_addr()?), "key")?;
        Ok((
            client,
            bodies,
            tokio::spawn(axum::serve(listener, app).into_future()),
        ))
    }

    #[tokio::test]
    async fn person_lookup_asks_the_server_for_that_address_oldest_first() -> TestResult {
        let (client, bodies, server) = team_member_server(json!({ "data": [
            { "_id": "tm1", "userId": "u-1", "user": { "_id": "u-1", "email": "ada@example.com" } }
        ] }))
        .await?;
        assert_eq!(
            find_person_id_by_email(&client, "  Ada@Example.com ").await?,
            Some("u-1".to_string())
        );
        assert_eq!(
            *bodies.lock().await,
            vec![json!({
                "query": { "user": { "email": "ada@example.com" } },
                "select": { "_id": true, "userId": true, "user": { "_id": true, "email": true } },
                "skip": 0,
                "limit": 100,
                "sort": { "createdAt": "ASC" }
            })]
        );
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn person_lookup_reads_wrapped_addresses_and_ids() -> TestResult {
        let (client, _, server) = team_member_server(json!([
            { "_id": "tm0", "user": { "_id": "u-0", "email": "someone@example.com" } },
            // Ada's first membership names no user ID, so the next one answers.
            { "_id": "tm1", "user": { "email": { "_type": "Email", "value": "ada@example.com" } } },
            {
                "_id": "tm2",
                "userId": { "_id": "u-2" },
                "user": { "email": { "_type": "Email", "value": "ADA@example.com" } }
            }
        ]))
        .await?;
        assert_eq!(
            find_person_id_by_email(&client, "ada@example.com").await?,
            Some("u-2".to_string())
        );
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn person_lookup_without_rows_finds_nobody() -> TestResult {
        let (client, _, server) = team_member_server(json!({ "count": 0 })).await?;
        assert_eq!(
            find_person_id_by_email(&client, "ada@example.com").await?,
            None
        );
        server.abort();
        Ok(())
    }

    /// What a create's or an update's field flags give, read as commander reads them; or its refusal.
    fn read_field_flags_for(
        resource: &ResourceDescriptor,
        op: FieldFlagOperation,
        words: &[&str],
    ) -> Result<ParsedFieldFlags, Box<dyn std::error::Error>> {
        let spec = field_flag_options_for(resource, op).into_iter().fold(
            CommandSpec::new(&[], &["--data <json>", "--file <path>"]),
            CommandSpec::with,
        );
        let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        match read_command(&[], &words, &spec, &[]) {
            Reading::Runs(parsed) => Ok(parse_dynamic_field_flags_for(resource, op, &parsed)?),
            refused => Err(format!("{refused:?}").into()),
        }
    }

    fn read_field_flags(
        resource: &ResourceDescriptor,
        words: &[&str],
    ) -> Result<ParsedFieldFlags, Box<dyn std::error::Error>> {
        read_field_flags_for(resource, FieldFlagOperation::Create, words)
    }

    /// The flags of field flag options as written: `--title <text>`.
    fn flag_texts(options: Vec<OptionSpec>) -> Vec<String> {
        options.into_iter().map(|option| option.flags).collect()
    }

    /// `fixtures/node_field_flag_options.json`: field flags of the Node CLI's create
    /// commands as commander's options write them (`addFieldFlags`), with what each takes,
    /// a few of each kind, as `[table, flags]`.
    const NODE_FIELD_FLAG_OPTIONS_JSON: &str =
        include_str!("../fixtures/node_field_flag_options.json");

    #[test]
    fn field_flags_take_what_node_names_their_values() -> TestResult {
        let catalog = build_resource_catalog();
        let rows: Vec<(String, String)> = serde_json::from_str(NODE_FIELD_FLAG_OPTIONS_JSON)?;
        let given: Vec<(String, String)> = rows
            .iter()
            .filter(|(table, flags)| {
                catalog
                    .iter()
                    .find(|resource| resource.pg_table.map(|pg| pg.table_name) == Some(table))
                    .map(|resource| flag_texts(field_flag_options(resource)))
                    .unwrap_or_default()
                    .contains(flags)
            })
            .cloned()
            .collect();
        assert_eq!(given, rows);
        // Every column and many-to-many relation flag is named as Node names its value.
        let named: BTreeSet<String> = catalog
            .iter()
            .flat_map(|resource| flag_texts(field_flag_options(resource)))
            .filter_map(|flags| Some(flags.split_once(' ')?.1.to_string()))
            .collect();
        for required in [
            "<color>",
            "<date>",
            "<domain>",
            "<email>",
            "<emails>",
            "<id>",
            "<ids>",
            "<json>",
            "<number>",
            "<permission>",
            "<phone>",
            "<text>",
            "<url>",
            "[true|false]",
        ] {
            assert!(
                named.contains(required),
                "missing value name {required} in {named:?}"
            );
        }
        // Many-to-many flags (--labels <ids>, --owner-users <ids>) are present.
        let incident = resource("incident")?;
        assert!(flag_texts(field_flag_options(&incident)).contains(&"--labels <ids>".to_string()));
        let owner_rule = resource("incident-owner-rule")?;
        let owner_rule_flags = flag_texts(field_flag_options(&owner_rule));
        assert!(owner_rule_flags.contains(&"--owner-users <ids>".to_string()));
        assert!(owner_rule_flags.contains(&"--owner-user-emails <emails>".to_string()));

        // Separate create vs update flag sets: `team-member create` accepts `--user-id` &
        // `--user-email`, while `team-member update` rejects both.
        let team_member = resource("team-member")?;
        let create_opts = flag_texts(field_flag_options_for(
            &team_member,
            FieldFlagOperation::Create,
        ));
        let update_opts = flag_texts(field_flag_options_for(
            &team_member,
            FieldFlagOperation::Update,
        ));
        assert!(create_opts.contains(&"--user-id <id>".to_string()));
        assert!(create_opts.contains(&"--user-email <email>".to_string()));
        assert!(!update_opts.contains(&"--user-id <id>".to_string()));
        assert!(!update_opts.contains(&"--user-email <email>".to_string()));
        let err = read_field_flags_for(
            &team_member,
            FieldFlagOperation::Update,
            &["--user-email", "a@x.com"],
        )
        .err()
        .ok_or("team-member update must reject --user-email")?;
        assert_eq!(
            err.to_string(),
            "Refused(\"error: unknown option '--user-email'\")"
        );

        // Non-creatable tables (e.g. DataSecurityIssue) get NO field flags (Node parity).
        let dsi = resource("data-security-issue")?;
        assert!(field_flag_options_for(&dsi, FieldFlagOperation::Create).is_empty());
        assert!(field_flag_options_for(&dsi, FieldFlagOperation::Update).is_empty());
        Ok(())
    }

    #[test]
    fn analytics_resources_take_no_field_flags() -> TestResult {
        let log = resource("log")?;
        assert!(field_flag_options(&log).is_empty());
        assert!(person_fields(&log).is_empty());
        assert!(read_field_flags(&log, &[])?.fields.is_empty());
        let err = read_field_flags(&log, &["--body", "x"])
            .err()
            .ok_or("log takes no field flags")?;
        assert_eq!(
            err.to_string(),
            "Refused(\"error: unknown option '--body'\")"
        );
        Ok(())
    }

    #[test]
    fn email_flags_take_their_value_inline_or_next() -> TestResult {
        let team_member = resource("team-member")?;
        for argv in [
            vec!["--user-email=ada@example.com"],
            vec!["--user-email", " ada@example.com\u{feff}"],
        ] {
            let parsed = read_field_flags(&team_member, &argv)?;
            assert_eq!(
                parsed.fields.get("userEmail"),
                Some(&json!("ada@example.com"))
            );
        }
        // A list's addresses are split at commas, trimmed, and the empty ones left out.
        let rule = resource("incident-owner-rule")?;
        let parsed = read_field_flags(&rule, &["--owner-user-emails", " a@x.com, ,B@x.com,"])?;
        assert_eq!(
            parsed.fields.get("ownerUserEmails"),
            Some(&json!(["a@x.com", "B@x.com"]))
        );
        let err = read_field_flags(&team_member, &["--user-email"])
            .err()
            .ok_or("the address is missing")?;
        assert_eq!(
            err.to_string(),
            "Refused(\"error: option '--user-email <email>' argument missing\")"
        );
        // Only a column that names a person has a companion: an incident has none.
        let err = read_field_flags(&resource("incident")?, &["--user-email=a@x.com"])
            .err()
            .ok_or("an incident names no one by email")?;
        assert_eq!(
            err.to_string(),
            "Refused(\"error: unknown option '--user-email=a@x.com'\")"
        );
        Ok(())
    }

    /// `fixtures/node_person_flags.json` holds, for every person flag the Node CLI's
    /// `getCliFieldFlags` gives a resource (over `getCliResources`), its table, column, flag,
    /// companion column and flag, whether it names a set of people, and whether it invites.
    const NODE_PERSON_FLAGS_JSON: &str = include_str!("../fixtures/node_person_flags.json");

    type PersonRow = (String, String, String, String, String, bool, bool);

    #[test]
    fn person_fields_are_the_ones_node_gives() -> TestResult {
        let rows: Vec<PersonRow> = serde_json::from_str(NODE_PERSON_FLAGS_JSON)?;
        let mut node: BTreeMap<String, Vec<PersonRow>> = BTreeMap::new();
        for row in rows {
            node.entry(row.0.clone()).or_default().push(row);
        }
        let mut rust: BTreeMap<String, Vec<PersonRow>> = BTreeMap::new();
        for resource in build_resource_catalog() {
            let Some(pg) = resource.pg_table else {
                continue;
            };
            for person in person_fields(&resource) {
                rust.entry(pg.table_name.to_string()).or_default().push((
                    pg.table_name.to_string(),
                    person.column_name.to_string(),
                    person.flag,
                    person.email_column_name,
                    person.email_flag,
                    person.is_list,
                    person.invites_by_email,
                ));
            }
        }
        assert_eq!(rust, node);
        Ok(())
    }

    #[test]
    fn person_email_columns_are_named_as_node_names_them() {
        for (column, is_list, companion) in [
            ("userId", false, "userEmail"),
            ("overrideUserId", false, "overrideUserEmail"),
            ("Id", false, "IdEmail"),
            ("owner", false, "ownerEmail"),
            ("ownerUsers", true, "ownerUserEmails"),
            ("Users", true, "UsersEmails"),
            ("watchers", true, "watchersEmails"),
        ] {
            assert_eq!(
                person_email_column_name(column, is_list),
                companion,
                "{column}"
            );
        }
    }

    #[test]
    fn boolean_flags_take_an_explicit_value_or_mean_true() -> TestResult {
        let words = [
            "--is-private",
            "false",
            "--enable-reminders",
            "--title",
            "T",
            "--pause-monitoring",
        ];
        let parsed = read_field_flags(&resource("incident")?, &words)?;
        assert_eq!(parsed.fields.get("isPrivate"), Some(&json!(false)));
        assert_eq!(parsed.fields.get("enableReminders"), Some(&json!(true)));
        assert_eq!(parsed.fields.get("title"), Some(&json!("T")));
        assert_eq!(parsed.fields.get("pauseMonitoring"), Some(&json!(true)));
        Ok(())
    }

    /// Each field of a resource with the flag that sets it, if any.
    fn field_flags(name: &str) -> Result<BTreeMap<String, Option<String>>, String> {
        Ok(describe_fields(&resource(name)?)
            .into_iter()
            .map(|f| (f.name, f.flag))
            .collect())
    }

    #[test]
    fn columns_whose_flag_the_cli_reserves_are_set_only_with_data() -> TestResult {
        assert_eq!(field_flags("data-source")?.get("url"), Some(&None));
        assert_eq!(field_flags("llm-provider")?.get("apiKey"), Some(&None));
        assert_eq!(
            field_flags("incoming-call-policy")?.get("noAnswerMessage"),
            Some(&None)
        );
        assert_eq!(
            field_flags("incident")?.get("title"),
            Some(&Some("--title".to_string()))
        );
        Ok(())
    }

    #[test]
    fn resource_names_and_many_to_many_flags_match_node_rules() -> TestResult {
        assert_eq!(cli_resource_name("Log", "Log"), "log");
        assert_eq!(
            cli_resource_name("IncidentOwnerTeam", "Incident Team Owner"),
            "incident-team-owner"
        );
        assert_eq!(
            cli_resource_name("ScheduledMaintenance", "Maintenance Event"),
            "scheduled-maintenance-event"
        );
        assert_eq!(
            cli_resource_name(
                "OnCallDutyPolicyEscalationRuleUser",
                "User's On-Call Duty Escalation Rule"
            ),
            "escalation-rule-user"
        );
        assert_eq!(
            cli_resource_name("AIAgentOwnerTeam", "AI Agent Owner Team"),
            "ai-agent-team-owner"
        );
        assert_eq!(
            cli_resource_name("ProbeOwnerTeam", "Probe Owner Team"),
            "probe-team-owner"
        );
        assert_eq!(cli_resource_name("TelemetryDsym", "dSYM"), "dsym-file");
        assert_eq!(to_cli_command_name("IoT Fleet"), "iot-fleet");
        assert_eq!(to_cli_command_name("VMware vCenter"), "vmware-vcenter");
        assert_eq!(to_cli_flag("incidentSeverityId"), "--incident-severity-id");
        assert_eq!(to_cli_flag("OIDCProvider"), "--oidc-provider");

        let catalog = build_resource_catalog();
        assert!(catalog.iter().any(|r| r.name == "log"));
        assert!(!catalog.iter().any(|r| r.name == "logs"));
        assert!(catalog.iter().any(|r| r.name == "incident-team-owner"));
        assert!(catalog
            .iter()
            .any(|r| r.name == "scheduled-maintenance-event"));
        assert!(catalog.iter().any(|r| r.name == "escalation-rule-user"));
        assert!(catalog.iter().any(|r| r.name == "ai-agent-team-owner"));
        assert!(catalog.iter().any(|r| r.name == "probe-team-owner"));

        // Many-to-many --labels flag parses into `[{"_id": ...}]` and reports Node's value error.
        let incident = resource("incident")?;
        let parsed = read_field_flags(&incident, &["--labels", &format!("{UID},{UID}")])?;
        assert_eq!(
            parsed.fields.get("labels"),
            Some(&json!([{ "_id": UID }, { "_id": UID }]))
        );
        let bad_label = read_field_flags(&incident, &["--labels", "not-a-uuid"])
            .err()
            .ok_or("expected bad UUID error")?;
        assert_eq!(
            bad_label.to_string(),
            "--labels takes IDs, such as 6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11, and \"not-a-uuid\" is not one. Find them with `oneuptime label list`."
        );

        // Node's value error messages on bool / number / date / object id.
        let bad_bool = read_field_flags(&incident, &["--is-private", "maybe"])
            .err()
            .ok_or("expected bool error")?;
        assert_eq!(
            bad_bool.to_string(),
            "--is-private takes true or false, and \"maybe\" is neither."
        );
        let bad_id = read_field_flags(&incident, &["--incident-severity-id", "bad"])
            .err()
            .ok_or("expected id error")?;
        assert_eq!(
            bad_id.to_string(),
            "--incident-severity-id takes an ID, such as 6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11, and \"bad\" is not one. Find them with `oneuptime incident-severity list`."
        );
        Ok(())
    }

    #[test]
    fn groupable_columns_and_parse_group_by_match_node() -> TestResult {
        let incident = resource("incident")?;
        let inc_pg = incident.pg_table.ok_or("incident pg table")?;
        let inc_groupable = groupable_columns_pg(inc_pg);
        assert!(inc_groupable.contains(&"currentIncidentStateId"));
        assert!(inc_groupable.contains(&"incidentSeverityId"));
        assert!(!inc_groupable.contains(&"_id"));
        assert!(!inc_groupable.contains(&"title"));

        // Refused table (`Alert`) must have no groupable columns and no count-by-group op.
        let alert = resource("alert")?;
        let alert_pg = alert.pg_table.ok_or("alert pg table")?;
        assert!(groupable_columns_pg(alert_pg).is_empty());
        assert!(!alert.operations.contains(&"count-by-group".to_string()));

        assert_eq!(
            parse_group_by_flag(
                "currentIncidentStateId, incidentSeverityId",
                "incident",
                &inc_groupable
            )?,
            vec!["currentIncidentStateId", "incidentSeverityId"]
        );
        let bad_field = parse_group_by_flag("title", "incident", &inc_groupable)
            .err()
            .ok_or("title is not groupable")?;
        assert!(bad_field
            .message
            .starts_with("incident can't be counted by \"title\". Group by one of these: "));
        let dup = parse_group_by_flag(
            "currentIncidentStateId,currentIncidentStateId",
            "incident",
            &inc_groupable,
        )
        .err()
        .ok_or("duplicate field")?;
        assert_eq!(dup.message, "--group-by names each field once.");
        let empty = parse_group_by_flag(" , ", "incident", &inc_groupable)
            .err()
            .ok_or("empty group-by")?;
        assert!(empty
            .message
            .starts_with("--group-by takes from 1 to 3 fields, separated by commas, of these: "));
        Ok(())
    }

    #[test]
    fn kebab_case_collapses_runs_of_separators() {
        assert_eq!(to_kebab_case("Status  Page"), "status-page");
        assert_eq!(to_kebab_case("-leading"), "leading");
        assert_eq!(to_kebab_case("SLO History"), "slo-history");
    }

    #[test]
    fn schema_ir_catalog_discovers_hundreds_of_resources() -> Result<(), Box<dyn std::error::Error>>
    {
        let catalog = build_resource_catalog();
        assert!(
            catalog.len() > 250,
            "expected >250 resources, got {}",
            catalog.len()
        );

        let inc = find_resource(&catalog, "incident").ok_or("missing incident")?;
        assert_eq!(inc.api_path, "/incident");
        assert_eq!(inc.model_type, ResourceModelType::Database);
        assert!(inc.operations.contains(&"list".to_string()));
        assert!(inc.operations.contains(&"count-by-group".to_string()));
        assert_eq!(inc.actions, vec!["acknowledge", "resolve", "add-note"]);
        assert!(inc
            .action_spec
            .is_some_and(ActionSpecKind::supports_public_note));

        let alert = find_resource(&catalog, "alert").ok_or("missing alert")?;
        assert!(alert.action_spec.is_some_and(|s| !s.supports_public_note()));

        let sm = find_resource(&catalog, "scheduled-maintenance-event").ok_or("missing sm")?;
        assert_eq!(sm.name, "scheduled-maintenance-event");
        assert_eq!(sm.actions, vec!["start", "end", "add-note"]);

        // Select fields & explicit --fields validation
        let def_sel = default_select_for(inc);
        assert_eq!(def_sel["_id"], true);
        let exp_sel = build_explicit_select(inc, "title,currentIncidentState.name")?;
        assert_eq!(exp_sel["_id"], true);
        assert_eq!(exp_sel["title"], true);
        assert_eq!(exp_sel["currentIncidentState"]["name"], true);
        assert!(build_explicit_select(inc, "doesNotExist").is_err());

        // Analytics resource never selects updatedAt
        let analytics = catalog
            .iter()
            .find(|r| r.model_type == ResourceModelType::Analytics)
            .ok_or("missing analytics resource")?;
        let a_sel = default_select_for(analytics);
        assert!(a_sel.get("updatedAt").is_none());
        assert!(!describe_fields(analytics).is_empty());
        assert!(!describe_fields(inc).is_empty());

        Ok(())
    }

    #[test]
    fn field_coercion_delete_choices_and_friendly_numbers() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(coerce_field_value("Boolean", "yes")?, Value::Bool(true));
        assert_eq!(coerce_field_value("Boolean", "off")?, Value::Bool(false));
        assert!(coerce_field_value("Boolean", "maybe").is_err());
        assert_eq!(coerce_field_value("Number", "42")?, json!(42));
        assert_eq!(coerce_field_value("Number", "3.5")?, json!(3.5));
        assert!(coerce_field_value("Number", "NaN").is_err());
        assert!(coerce_field_value("Date", "2026-12-11T00:00:00Z")?.is_string());
        assert!(coerce_field_value("Date", "bad-date").is_err());
        let uid = "11111111-1111-4111-8111-111111111111";
        assert_eq!(coerce_field_value("ObjectID", uid)?, json!(uid));
        assert!(coerce_field_value("ObjectID", "not-a-uuid").is_err());
        assert_eq!(
            coerce_field_value("EntityArray", uid)?,
            json!([{ "_id": uid }])
        );
        assert_eq!(
            coerce_field_value("EntityArray", &format!("[\"{uid}\"]"))?,
            json!([{ "_id": uid }])
        );
        assert_eq!(coerce_field_value("JSON", "{\"a\":1}")?, json!({ "a": 1 }));
        assert_eq!(
            coerce_field_value("Permission", "\"IncidentMember\"")?,
            json!("IncidentMember")
        );

        // Delete choices
        let uid2 = "22222222-2222-4222-8222-222222222222";
        assert_eq!(build_custom_role_delete_choices(uid, None, None)?, None);
        assert!(build_custom_role_delete_choices(uid, None, Some(uid2)).is_err());
        assert!(build_custom_role_delete_choices(uid, Some("ProjectOwner"), None).is_err());
        assert!(build_custom_role_delete_choices(uid, Some("Default"), Some(uid2)).is_err());
        assert_eq!(
            build_custom_role_delete_choices(uid, Some("default"), None)?,
            Some(json!({ "workflowsRunAs": "Default" }))
        );
        assert!(build_custom_role_delete_choices(uid, Some("CustomRole"), None).is_err());
        assert!(build_custom_role_delete_choices(uid, Some("CustomRole"), Some(uid)).is_err());
        assert_eq!(
            build_custom_role_delete_choices(uid, Some("custom_role"), Some(uid2))?,
            Some(json!({
                "workflowsRunAs": "CustomRole",
                "workflowsRunAsCustomRoleId": uid2
            }))
        );

        // Auto-strip column extraction
        assert_eq!(
            extract_disallowed_select_column(
                "You do not have permissions to select on - secretKey"
            ),
            Some("secretKey".to_string())
        );
        assert_eq!(to_kebab_case("incidentSeverityId"), "incident-severity-id");

        // Exercise all 5 ActionSpecKind metadata methods
        for spec in [
            ActionSpecKind::Incident,
            ActionSpecKind::Alert,
            ActionSpecKind::IncidentEpisode,
            ActionSpecKind::AlertEpisode,
            ActionSpecKind::ScheduledMaintenance,
        ] {
            assert!(!spec.action_names().is_empty());
            assert!(!spec.friendly_id_columns().example.is_empty());
            assert!(!spec.parent_id_field().is_empty());
            assert!(!spec.state_id_field().0.is_empty());
            assert!(!spec.related_api_paths().0.is_empty());
        }

        // Dynamic field flags parsing (inline =, boolean bare flag, email companion, errors)
        let catalog = build_resource_catalog();
        let inc = find_resource(&catalog, "incident").ok_or("missing incident")?;
        let parsed = read_field_flags(inc, &["--title=Test"])?;
        assert_eq!(parsed.fields.get("title"), Some(&json!("Test")));
        // An operand is no field: commander lets it by.
        assert!(read_field_flags(inc, &["positional"])?.fields.is_empty());
        assert!(read_field_flags(inc, &["--no-such-flag", "x"]).is_err());
        assert!(read_field_flags(inc, &["--title"]).is_err());
        let analytics = catalog
            .iter()
            .find(|r| r.model_type == ResourceModelType::Analytics)
            .ok_or("missing analytics")?;
        assert!(read_field_flags(analytics, &["--x", "1"]).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn auto_strip_retries_and_removes_disallowed_columns(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut calls = 0usize;
        let (val, stripped) =
            read_with_auto_strip(json!({ "_id": true, "secretCol": true }), false, |sel| {
                calls += 1;
                async move {
                    if sel.get("secretCol").is_some() {
                        Err(CliError::api(
                            422,
                            "API Key does not have permissions to select on - secretCol",
                        ))
                    } else {
                        Ok(json!({ "data": [{ "_id": "1" }] }))
                    }
                }
            })
            .await?;
        assert_eq!(calls, 2);
        assert_eq!(stripped, vec!["secretCol"]);
        assert_eq!(val["data"][0]["_id"], "1");

        // Explicit --fields never auto-strips
        let explicit_err = read_with_auto_strip(json!({ "secretCol": true }), true, |_| async {
            Err(CliError::api(
                422,
                "API Key does not have permissions to select on - secretCol",
            ))
        })
        .await;
        assert!(explicit_err.is_err());
        Ok(())
    }
}
