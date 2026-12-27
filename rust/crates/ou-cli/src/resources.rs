//! Dynamic resource catalog derived directly from `ou-schema-ir`, plus field flag
//! parsing, select-field generation, person email resolution, and delete choices
//! matching `packages/CLI` (`#13728`).

use crate::error::CliError;
use ou_schema_ir::{
    ChTableDescriptor, PgColumnDescriptor, PgRelationDescriptor, PgTableDescriptor,
};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

mod field_flags;

use field_flags::{
    action_spec_for_path, all_column_names, field_access, is_api_excluded_for_permissions,
    is_readable_field, related_cli_resource_name, SELECTABLE_WITHOUT_READ_RULE,
};
pub use field_flags::{
    build_custom_role_delete_choices, cli_field_flags, describe_person_email, field_flag_help,
    field_flag_options_for, find_person_id_by_email, friendly_id_query, is_js_whitespace,
    is_valid_uuid, model_fields, normalize_person_email, parse_cli_field_value, parse_cli_list,
    parse_dynamic_field_flags_for, person_email_column_name, person_fields, write_attributes,
    CliFieldFlagDescriptor, FieldFlagKind, FieldFlagOperation, FriendlyIdColumns, ModelField,
    ParsedFieldFlags, PersonField, WriteAttribute,
};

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
pub(crate) const AUTO_GENERATED_COLUMNS: &[&str] =
    &["_id", "createdAt", "updatedAt", "deletedAt", "version"];

/// Columns filled in by the server (`SERVER_SET_COLUMNS` in `CliCommands.ts`).
pub(crate) const SERVER_SET_COLUMNS: &[&str] = &["projectId", "createdByUserId"];

/// Columns on `RuleBaseModel` / `OnCallRuleBaseModel` inheriting table-level ACLs.
pub(crate) const RULE_CRITERIA_COLUMN: &str = "criteria";
pub(crate) const RULE_EMPTIED_LIMITS_COLUMN: &str = "emptiedLimits";
pub(crate) const ON_CALL_RULE_COLUMNS: [&str; 6] = [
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

/// The resource of `catalog` whose commands start with `name`.
#[cfg(any(test, feature = "testkit"))]
pub fn find_resource<'a>(
    catalog: &'a [ResourceDescriptor],
    name: &str,
) -> Option<&'a ResourceDescriptor> {
    catalog.iter().find(|resource| resource.name == name)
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

/// The `select` of a `list` or a `get` without `--fields`: every field that the resource's
/// `fields` command says a key may read, a relation as `true` (its records' IDs). Secret columns
/// (a probe's `key`, an LLM provider's `apiKey`, a hashed password) are left out: they are printed
/// only when `--fields` names them.
pub fn default_select_for(resource: &ResourceDescriptor) -> Value {
    let names: Vec<&str> = match (resource.pg_table, resource.ch_table) {
        (Some(pg), _) => model_fields(pg)
            .into_iter()
            .filter(|field| is_readable_field(pg, *field) && !field.is_secret())
            .map(ModelField::name)
            .collect(),
        (None, Some(ch)) => cli_analytics_fields(ch)
            .into_iter()
            .filter(|field| field.is_readable)
            .map(|field| field.column_name)
            .collect(),
        (None, None) => Vec::new(),
    };
    Value::Object(
        names
            .into_iter()
            .map(|name| (name.to_string(), Value::Bool(true)))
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
pub async fn read_with_auto_strip<F, Fut, T>(
    mut select: Value,
    explicit_fields: bool,
    mut f: F,
) -> Result<(T, Vec<String>), CliError>
where
    F: FnMut(Value) -> Fut,
    Fut: std::future::Future<Output = Result<T, CliError>>,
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
    if col.name == "_id" || col.unique || col.is_kept_secret() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ApiClient;
    use crate::commander::{read_command, CommandSpec, Given, OptionSpec, Reading};
    use serde_json::json;
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::future::{IntoFuture, Ready};
    use std::rc::Rc;

    /// The options a create's field flags add.
    fn field_flag_options(resource: &ResourceDescriptor) -> Vec<OptionSpec> {
        field_flag_options_for(resource, FieldFlagOperation::Create)
    }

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

    /// REGRESSION (#18512): a rule was listed without its conditions, an on-call rule without
    /// when it pages, and hardly a record with who last changed it. (#18741): an LLM provider was
    /// listed with its API key, a single sign-on with its client secret.
    #[test]
    fn a_list_asks_for_every_readable_field_but_the_secrets() {
        let mut left_out = Vec::new();
        for resource in build_resource_catalog() {
            let select = default_select_for(&resource);
            let asked: BTreeSet<&str> = select
                .as_object()
                .into_iter()
                .flat_map(Map::keys)
                .map(String::as_str)
                .collect();
            let fields = describe_fields(&resource);
            let readable: BTreeSet<&str> = fields
                .iter()
                .filter(|field| field.read)
                .map(|field| field.name.as_str())
                .collect();
            assert!(asked.is_subset(&readable), "{} {select}", resource.name);
            let table = resource.pg_table.map_or("", |table| table.table_name);
            left_out.extend(
                readable
                    .difference(&asked)
                    .map(|field| format!("{table}.{field}")),
            );
        }
        left_out.sort_unstable();
        assert_eq!(
            left_out,
            [
                "AIAgent.key",
                "Dashboard.masterPassword",
                "DashboardOIDC.clientSecret",
                "DataProduct.badgeToken",
                "FormOIDC.clientSecret",
                "IncomingRequestSecret.secretValue",
                "IoTDeviceCredential.secretKey",
                "LlmProvider.apiKey",
                "Monitor.incomingEmailSecretKey",
                "Monitor.incomingRequestSecretKey",
                "Monitor.serverMonitorSecretKey",
                "NetworkDevice.snmpCommunityString",
                "NetworkDevice.snmpV3Auth",
                "NetworkDevice.snmpV3AuthKey",
                "NetworkDevice.snmpV3PrivKey",
                "NetworkDeviceDiscoveryScan.snmpCommunityString",
                "NetworkDeviceDiscoveryScan.snmpConfigs",
                "NetworkDeviceDiscoveryScan.snmpV3AuthKey",
                "NetworkDeviceDiscoveryScan.snmpV3PrivKey",
                "NetworkSnmpCredentialProfile.snmpCommunityString",
                "NetworkSnmpCredentialProfile.snmpV3AuthKey",
                "NetworkSnmpCredentialProfile.snmpV3PrivKey",
                "Probe.key",
                "ProjectCallSMSConfig.twilioAuthToken",
                "Runner.key",
                "StatusPage.embeddedOverallStatusToken",
                "StatusPage.masterPassword",
                "StatusPageOIDC.clientSecret",
                "StatusPagePrivateUser.password",
                "StatusPageSubscriber.subscriberWebhook",
                "TelemetryIngestionKey.secretKey",
                "Workflow.incomingEmailSecretKey",
                "Workflow.webhookSecretKey",
            ]
        );
    }

    /// REGRESSION (#18741): a list went by the mark `secret` alone, which a model gives only to
    /// what is stored as it is, and the help of a flag by names too.
    #[test]
    fn what_a_model_keeps_as_a_secret_is_one_wherever_the_cli_shows_a_field() -> TestResult {
        let catalog = build_resource_catalog();
        for resource in &catalog {
            let Some(table) = resource.pg_table else {
                continue;
            };
            let secrets: BTreeSet<&str> = table
                .columns()
                .iter()
                .filter(|col| {
                    let is_a_hash = matches!(col.column_type, Some("Hashed String" | "Password"));
                    is_a_hash || col.hashed || col.encrypted || col.secret || col.shown_once
                })
                .map(|col| col.name)
                .collect();
            let select = default_select_for(resource);
            let listed = secrets.iter().find(|name| select.get(**name).is_some());
            assert_eq!(listed, None, "{}", resource.name);

            let attributes = write_attributes(table);
            let (told, others): (Vec<_>, Vec<_>) =
                attributes.iter().partition(|attribute| attribute.is_secret);
            let is_kept = |attribute: &&WriteAttribute| secrets.contains(attribute.field.name());
            assert!(told.iter().all(is_kept), "{} {told:?}", resource.name);
            assert!(!others.iter().any(is_kept), "{} {others:?}", resource.name);

            let grouped = groupable_columns_pg(table);
            let grouped = grouped.iter().find(|name| secrets.contains(**name));
            assert_eq!(grouped, None, "{}", resource.name);
        }

        // Named, a secret is asked for as any other field.
        let provider = find_resource(&catalog, "llm-provider").ok_or("no llm-provider")?;
        assert_eq!(
            build_explicit_select(provider, "name,apiKey")?,
            json!({ "_id": true, "name": true, "apiKey": true })
        );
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

    /// What `--value` with `raw`, or alone, is read as for a field of `column_type`.
    fn read_as(column_type: &'static str, raw: &str) -> Result<Value, CliError> {
        let kind =
            field_flags::column_flag_kind_for_test(column_type).unwrap_or(FieldFlagKind::String);
        let flag = CliFieldFlagDescriptor {
            column_name: "value",
            flag: "--value".to_string(),
            value_name: field_flags::flag_value_name_for_test(kind, column_type, false),
            kind,
            column_type,
            is_required: false,
            in_create: true,
            in_update: true,
            description: String::new(),
            related_resource: None,
            is_secret: false,
            is_readable: true,
            person: None,
        };
        let given = if raw.is_empty() {
            Given::Flag
        } else {
            Given::Text(raw.to_string())
        };
        parse_cli_field_value(&flag, &given)
    }

    #[test]
    fn numbers_that_do_not_parse_are_refused() -> TestResult {
        let err = read_as("Number", "twelve")
            .err()
            .ok_or("twelve is no number")?;
        assert_eq!(
            err.message,
            "--value takes a number, and \"twelve\" is not one."
        );
        assert_eq!(read_as("Positive Number", " 8080 ")?, json!(8080));
        Ok(())
    }

    #[test]
    fn entity_arrays_refuse_bad_json_and_ids_that_are_not_uuids() -> TestResult {
        let err = read_as("Entity Array", "[not json")
            .err()
            .ok_or("not JSON")?;
        assert_eq!(
            err.message,
            "--value takes values separated by commas, or a JSON array, and \"[not json\" is neither."
        );
        let err = read_as("Entity Array", "[1, 2]")
            .err()
            .ok_or("non-string array")?;
        assert_eq!(
            err.message,
            "--value takes a JSON array of strings, such as [\"a\",\"b\"]."
        );
        let err = read_as("Entity Array", &format!("abc, {UID}"))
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
        let err = read_as("JSON", "{oops").err().ok_or("not JSON")?;
        assert_eq!(
            err.message,
            "--value takes JSON, and \"{oops\" is not JSON. In Bash and zsh, wrap it in single quotes."
        );
        Ok(())
    }

    #[test]
    fn permissions_are_unquoted_only_when_they_are_json_strings() -> TestResult {
        assert_eq!(
            read_as("Permission", "\"IncidentMember\"")?,
            json!("IncidentMember")
        );
        assert_eq!(
            read_as("Permission", "ProjectOwner")?,
            json!("ProjectOwner")
        );
        assert_eq!(read_as("Permission", "\"bad\\q\"")?, json!("\"bad\\q\""));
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

    /// Stand-in: OneUptime answers `{ "data": [...] }` with plain IDs and addresses, so a bare
    /// list and wrapped values come only from an older server. Only `POST
    /// /api/team-member/get-list` is answered; any other route is a 404. The lookup against a
    /// real server is in `tests/real_server/client.rs`.
    #[tokio::test]
    async fn person_lookup_reads_wrapped_addresses_and_ids() -> TestResult {
        let reply = json!([
            { "_id": "tm0", "user": { "_id": "u-0", "email": "someone@example.com" } },
            // Ada's first membership names no user ID, so the next one answers.
            { "_id": "tm1", "user": { "email": { "_type": "Email", "value": "ada@example.com" } } },
            {
                "_id": "tm2",
                "userId": { "_id": "u-2" },
                "user": { "email": { "_type": "Email", "value": "ADA@example.com" } }
            }
        ]);
        let app = axum::Router::new().route(
            "/api/team-member/get-list",
            axum::routing::post(move || {
                let reply = reply.clone();
                async move { axum::Json(reply) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let client = ApiClient::new(format!("http://{}", listener.local_addr()?), "key")?;
        let server = tokio::spawn(axum::serve(listener, app).into_future());
        assert_eq!(
            find_person_id_by_email(&client, "ada@example.com").await?,
            Some("u-2".to_string())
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
        assert_eq!(read_as("Boolean", "")?, Value::Bool(true));
        assert_eq!(read_as("Text", "hello")?, json!("hello"));
        assert_eq!(read_as("Array", "x,y")?, json!(["x", "y"]));
        assert_eq!(
            read_as("Monitor Steps", r#"{"step":1}"#)?,
            json!({ "step": 1 })
        );
        assert_eq!(read_as("Boolean", "yes")?, Value::Bool(true));
        assert_eq!(read_as("Boolean", "off")?, Value::Bool(false));
        assert!(read_as("Boolean", "maybe").is_err());
        assert_eq!(read_as("Number", "42")?, json!(42));
        assert_eq!(read_as("Number", "3.5")?, json!(3.5));
        assert!(read_as("Number", "NaN").is_err());
        assert!(read_as("Date", "2026-12-11T00:00:00Z")?.is_string());
        assert!(read_as("Date", "bad-date").is_err());
        let uid = "11111111-1111-4111-8111-111111111111";
        assert_eq!(read_as("Object ID", uid)?, json!(uid));
        assert!(read_as("Object ID", "not-a-uuid").is_err());
        assert_eq!(read_as("Entity Array", uid)?, json!([{ "_id": uid }]));
        assert_eq!(
            read_as("Entity Array", &format!("[\"{uid}\"]"))?,
            json!([{ "_id": uid }])
        );
        assert_eq!(read_as("JSON", "{\"a\":1}")?, json!({ "a": 1 }));
        assert_eq!(
            read_as("Permission", "\"IncidentMember\"")?,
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
            Err::<Value, _>(CliError::api(
                422,
                "API Key does not have permissions to select on - secretCol",
            ))
        })
        .await;
        assert!(explicit_err.is_err());

        // Exercise remaining helper branches in resources.rs & field_flags.rs
        assert_eq!(
            ActionSpecKind::ScheduledMaintenance.state_flag("other"),
            None
        );
        assert_eq!(ActionSpecKind::Incident.state_flag("other"), None);
        assert_eq!(to_terraform_snake_case("a--b"), "a_b");
        assert_eq!(
            to_terraform_type_snake_case("xOpenTelemetry"),
            "x_open_telemetry"
        );
        assert_eq!(
            to_terraform_type_snake_case("OpenTelemetryx"),
            "open_telemetryx"
        );
        let mut taken = HashSet::from(["monitor".to_string()]);
        assert_eq!(
            unique_cli_name("CustomTable", "Monitor", &mut taken),
            "custom-table"
        );
        assert_eq!(indefinite_article(""), "a");
        assert_eq!(indefinite_article("x"), "a");
        assert_eq!(
            field_flags::column_flag_kind_for_test("Array"),
            Some(FieldFlagKind::StringSet)
        );
        assert_eq!(field_flags::column_flag_kind_for_test("UnknownType"), None);
        assert_eq!(
            field_flags::flag_value_name_for_test(FieldFlagKind::StringSet, "Array", false),
            "<values>"
        );
        Ok(())
    }
}
