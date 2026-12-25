//! Unique column metadata extracted from Node database models (`@UniqueColumnBy`,
//! `@UniqueColumnsTogether`, `@UniqueNameWhenRequired`, #14405 & #14411).
//! Enforced by `PgService` on create and update, and read by `SharedNamesAPI` /
//! `UniqueNamesAPI` for `Project.requireUniqueNames`.

/// `@UniqueColumnBy(scope_columns)` rule on `table_name.column`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UniqueColumnBySpec {
    /// SQL table name (e.g. `"IncidentSeverity"`).
    pub table_name: &'static str,
    /// Column that must be unique within `scope_columns`.
    pub column: &'static str,
    /// Scope columns (e.g. `&["projectId"]`).
    pub scope_columns: &'static [&'static str],
}

/// `@UniqueColumnsTogether(columns)` composite uniqueness rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UniqueColumnsTogetherSpec {
    /// SQL table name.
    pub table_name: &'static str,
    /// Tuple of columns that together must be unique.
    pub columns: &'static [&'static str],
}

/// `@UniqueNameWhenRequired` rule active when `Project.requireUniqueNames = true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UniqueWhenRequiredSpec {
    /// SQL table name.
    pub table_name: &'static str,
    /// Name column (`"name"` or `"templateName"`).
    pub column: &'static str,
}

/// The form two names are compared in (`getNameKey`): the name as it reads, in lower case.
pub fn normalize_unique_name_key(value: &str) -> String {
    normalize_name(value).to_lowercase()
}

/// A run of white space in a name (JavaScript's `\s`), as a pattern of Postgres. The indexes
/// of these names (`IDX_MONITOR_PROJECT_NAME_KEY` and the others) are built with this very
/// text, and only a query that has it can use them.
const NAME_WHITE_SPACE_RUN_PATTERN: &str = "[\t\n\u{b}\u{c}\r \u{a0}\u{1680}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}\u{2000}-\u{200a}]+";

/// The SQL that reads the name `text_sql` as [`normalize_unique_name_key`] does (`getNameKeySql`).
/// Both sides of a comparison go through it, so Postgres folds the case of both.
pub fn name_key_sql(text_sql: &str) -> String {
    format!("lower(btrim(regexp_replace({text_sql}, '{NAME_WHITE_SPACE_RUN_PATTERN}', ' ', 'g')))")
}

/// Why a name another record of its kind has is refused while the project requires unique names
/// (`getRequiredUniqueNameTakenRefusal`).
pub(crate) fn required_name_taken_refusal(kind: &str, name: &str, is_archived: bool) -> String {
    let kind = kind_in_sentence(kind);
    let name = normalize_name(name);
    if is_archived {
        format!("An archived {kind} in this project is already called {name}, and the project requires unique names. Unarchive it, or pick another name.")
    } else {
        format!("Another {kind} in this project is already called {name}, and the project requires unique names. Pick another name.")
    }
}

/// Why one update may not give several records one name while the project requires unique names.
pub(crate) const REQUIRED_NAMES_RENAMED_TOGETHER_REFUSAL: &str = "One update cannot give several records of one kind the same name while the project requires unique names. Rename them one at a time.";

/// A kind's name as the middle of a sentence writes it (`toSentenceTerm`): in lower case, but
/// for a word with a capital after its first letter ("API key"). None of the kinds held to
/// unique names has another word that keeps its capital.
fn kind_in_sentence(kind: &str) -> String {
    kind.split_whitespace()
        .map(|word| {
            if word.chars().skip(1).any(char::is_uppercase) {
                word.to_string()
            } else {
                word.to_lowercase()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The misc data of a write whose name OneUptime picked for the person (`NUMBERS_TAKEN_NAME_KEY`):
/// a name taken in a project that requires unique names is numbered rather than refused.
pub const NUMBERS_TAKEN_NAME_KEY: &str = "numbersTakenName";

/// How many names such a write tries, its own included, before it is refused as any taken name
/// is (`FREE_NAME_ATTEMPTS`).
pub const FREE_NAME_ATTEMPTS: u32 = 10;

/// Whether a write's misc data asks for a taken name to be numbered (`isNumbersTakenName`).
pub fn is_numbers_taken_name(misc_data: &serde_json::Map<String, serde_json::Value>) -> bool {
    misc_data.get(NUMBERS_TAKEN_NAME_KEY) == Some(&serde_json::Value::Bool(true))
}

/// A name as it reads (`normalizeName`): every run of white space one space, none around it.
pub fn normalize_name(value: &str) -> String {
    value
        .split(ou_config::js::is_whitespace)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The `number`th name a name OneUptime picked tries (`getNumberedName`): the name itself first,
/// then the name and its number, keeping to `max_length` by giving up the end of its words,
/// never its number. Lengths are counted as JavaScript counts them.
pub fn numbered_name(name: &str, number: u32, max_length: Option<usize>) -> String {
    if number <= 1 {
        return name.to_string();
    }
    let suffix = format!(" {number}");
    let base = normalize_name(name);
    let units = |text: &str| text.encode_utf16().count();
    match max_length {
        Some(max) if units(&base) + units(&suffix) > max => {
            let keep = max.saturating_sub(units(&suffix)).max(1);
            let mut kept_units = 0;
            let cut: String = base
                .chars()
                .take_while(|c| {
                    kept_units += c.len_utf16();
                    kept_units <= keep
                })
                .collect();
            format!("{}{suffix}", cut.trim())
        }
        _ => format!("{base}{suffix}"),
    }
}

/// All `@UniqueColumnBy` rules from Node's database models.
pub const UNIQUE_COLUMN_BY_SPECS: &[UniqueColumnBySpec] = &[
    UniqueColumnBySpec {
        table_name: "AlertCustomField",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "AlertMeasurement",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "AlertSeverity",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "AlertState",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "ApiKeyPermission",
        column: "permission",
        scope_columns: &["apiKeyId", "apiKeyCustomRoleId"],
    },
    UniqueColumnBySpec {
        table_name: "CephCluster",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "CloudCostGroup",
        column: "name",
        scope_columns: &["cloudCostViewId"],
    },
    UniqueColumnBySpec {
        table_name: "CloudCostReport",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "CloudCostView",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "CloudResource",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "CloudResource",
        column: "resourceIdentifier",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "CodeRepository",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "Dashboard",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "DashboardDomain",
        column: "fullDomain",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "DashboardOIDC",
        column: "name",
        scope_columns: &["dashboardId"],
    },
    UniqueColumnBySpec {
        table_name: "DashboardPlaylist",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "DashboardSSO",
        column: "name",
        scope_columns: &["dashboardId"],
    },
    UniqueColumnBySpec {
        table_name: "DataSource",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "DockerHost",
        column: "hostIdentifier",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "DockerHost",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "DockerSwarmCluster",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "Domain",
        column: "domain",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "Form",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "FormOIDC",
        column: "name",
        scope_columns: &["formId"],
    },
    UniqueColumnBySpec {
        table_name: "FormSSO",
        column: "name",
        scope_columns: &["formId"],
    },
    UniqueColumnBySpec {
        table_name: "HolidayCalendar",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "Host",
        column: "hostIdentifier",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "Host",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "HostCollectorConfig",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "HostCredentialProfile",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "IncidentCustomField",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "IncidentMeasurement",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "IncidentPostmortemStatus",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "IncidentRole",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "IncidentSeverity",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "IncidentState",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "IncomingRequestSecret",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "InventoryItemCustomField",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "IoTFleet",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "KubernetesCluster",
        column: "clusterIdentifier",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "KubernetesCluster",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "Label",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "MetricType",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "MonitorCustomField",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "MonitorSecret",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "MonitorStatus",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "NetworkAddressName",
        column: "address",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "NetworkAlertPolicy",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "NetworkDevice",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "NetworkDeviceOidTemplate",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "NetworkDeviceRole",
        column: "key",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "NetworkDeviceRole",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "NetworkEndpoint",
        column: "macAddress",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "NetworkInterface",
        column: "interfaceIndex",
        scope_columns: &["networkDeviceId"],
    },
    UniqueColumnBySpec {
        table_name: "NetworkSite",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "NetworkSiteType",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "NetworkSnmpCredentialProfile",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "OnCallDutyPolicyCustomField",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "OpenStackCloud",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "PodmanHost",
        column: "hostIdentifier",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "PodmanHost",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "ProjectCallSMSConfig",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "ProjectOIDC",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "ProjectSCIM",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "ProjectSMTPConfig",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "ProjectSSO",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "ProjectUserProfile",
        column: "userId",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "ProxmoxCluster",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "RecommendationDismissal",
        column: "recommendationId",
        scope_columns: &[
            "projectId",
            "recommendationType",
            "resourceType",
            "resourceId",
        ],
    },
    UniqueColumnBySpec {
        table_name: "RumApplication",
        column: "appIdentifier",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "RumApplication",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "Runbook",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "RunbookVariable",
        column: "name",
        scope_columns: &["runbookId", "projectId"],
    },
    UniqueColumnBySpec {
        table_name: "Runner",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "ScheduledMaintenanceCustomField",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "ScheduledMaintenanceMeasurement",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "ScheduledMaintenanceState",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "SecurityCaseCustomField",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "SecurityCasePriority",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "SecurityCaseStatus",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "SecurityWatchlist",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "ServerlessFunction",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "Service",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "ServiceCustomField",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "StatusPage",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "StatusPageCustomField",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "StatusPageDomain",
        column: "fullDomain",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "StatusPageGroup",
        column: "name",
        scope_columns: &["statusPageId"],
    },
    UniqueColumnBySpec {
        table_name: "StatusPageOIDC",
        column: "name",
        scope_columns: &["statusPageId"],
    },
    UniqueColumnBySpec {
        table_name: "StatusPageSCIM",
        column: "name",
        scope_columns: &["statusPageId"],
    },
    UniqueColumnBySpec {
        table_name: "StatusPageSSO",
        column: "name",
        scope_columns: &["statusPageId"],
    },
    UniqueColumnBySpec {
        table_name: "StorageArray",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "StorageArrayConnection",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "TeamCustomField",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "TeamMemberCustomField",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "VMwareVCenter",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "Workflow",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "WorkflowVariable",
        column: "name",
        scope_columns: &["workflowId", "projectId"],
    },
    UniqueColumnBySpec {
        table_name: "XcpNgConnection",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "XcpNgPool",
        column: "name",
        scope_columns: &["projectId"],
    },
    UniqueColumnBySpec {
        table_name: "XcpNgPool",
        column: "poolIdentifier",
        scope_columns: &["projectId"],
    },
];

/// All `@UniqueColumnsTogether` rules from Node's database models.
pub const UNIQUE_COLUMNS_TOGETHER_SPECS: &[UniqueColumnsTogetherSpec] = &[
    UniqueColumnsTogetherSpec {
        table_name: "AIAgentOwnerTeam",
        columns: &["aiAgentId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "AIAgentOwnerUser",
        columns: &["aiAgentId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "AlertEpisodeOnCallRuleOwningTeam",
        columns: &["alertEpisodeOnCallRuleId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "AlertEpisodeOwnerTeam",
        columns: &["alertEpisodeId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "AlertEpisodeOwnerUser",
        columns: &["alertEpisodeId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "AlertOnCallRuleOwningTeam",
        columns: &["alertOnCallRuleId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "AlertOwnerTeam",
        columns: &["alertId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "AlertOwnerUser",
        columns: &["alertId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ApiKeyCustomRole",
        columns: &["apiKeyId", "customRoleId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "CephClusterOwnerTeam",
        columns: &["cephClusterId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "CephClusterOwnerUser",
        columns: &["cephClusterId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "CloudResourceOwnerTeam",
        columns: &["cloudResourceId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "CloudResourceOwnerUser",
        columns: &["cloudResourceId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DashboardOwnerTeam",
        columns: &["dashboardId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DashboardOwnerUser",
        columns: &["dashboardId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DataAssetOwnerTeam",
        columns: &["dataAssetId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DataAssetOwnerUser",
        columns: &["dataAssetId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DataPipelineOwnerTeam",
        columns: &["dataPipelineId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DataPipelineOwnerUser",
        columns: &["dataPipelineId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DataStoreOwnerTeam",
        columns: &["dataStoreId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DataStoreOwnerUser",
        columns: &["dataStoreId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DatabaseServerOwnerTeam",
        columns: &["databaseServerId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DatabaseServerOwnerUser",
        columns: &["databaseServerId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DockerHostOwnerTeam",
        columns: &["dockerHostId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DockerHostOwnerUser",
        columns: &["dockerHostId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DockerSwarmClusterOwnerTeam",
        columns: &["dockerSwarmClusterId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "DockerSwarmClusterOwnerUser",
        columns: &["dockerSwarmClusterId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "HostOwnerTeam",
        columns: &["hostId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "HostOwnerUser",
        columns: &["hostId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IncidentAlert",
        columns: &["incidentId", "alertId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IncidentEpisodeOnCallRuleOwningTeam",
        columns: &["incidentEpisodeOnCallRuleId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IncidentEpisodeOwnerTeam",
        columns: &["incidentEpisodeId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IncidentEpisodeOwnerUser",
        columns: &["incidentEpisodeId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IncidentOnCallRuleOwningTeam",
        columns: &["incidentOnCallRuleId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IncidentOwnerRuleOwningTeam",
        columns: &["incidentOwnerRuleId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IncidentOwnerTeam",
        columns: &["incidentId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IncidentOwnerUser",
        columns: &["incidentId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IncidentTemplateOwnerTeam",
        columns: &["incidentTemplateId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IncidentTemplateOwnerUser",
        columns: &["incidentTemplateId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IncomingCallPolicyOwnerTeam",
        columns: &["incomingCallPolicyId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IncomingCallPolicyOwnerUser",
        columns: &["incomingCallPolicyId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IoTFleetOwnerTeam",
        columns: &["iotFleetId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "IoTFleetOwnerUser",
        columns: &["iotFleetId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "KubernetesClusterOwnerTeam",
        columns: &["kubernetesClusterId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "KubernetesClusterOwnerUser",
        columns: &["kubernetesClusterId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "MessageQueueOwnerTeam",
        columns: &["messageQueueId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "MessageQueueOwnerUser",
        columns: &["messageQueueId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "MonitorGroupOwnerTeam",
        columns: &["monitorGroupId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "MonitorGroupOwnerUser",
        columns: &["monitorGroupId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "MonitorOwnerTeam",
        columns: &["monitorId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "MonitorOwnerUser",
        columns: &["monitorId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "NetworkDeviceOwnerTeam",
        columns: &["networkDeviceId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "NetworkDeviceOwnerUser",
        columns: &["networkDeviceId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "NetworkSiteOwnerTeam",
        columns: &["networkSiteId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "NetworkSiteOwnerUser",
        columns: &["networkSiteId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "OnCallDutyPolicyOwnerTeam",
        columns: &["onCallDutyPolicyId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "OnCallDutyPolicyOwnerUser",
        columns: &["onCallDutyPolicyId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "OnCallDutyPolicyScheduleOwnerTeam",
        columns: &["onCallDutyPolicyScheduleId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "OnCallDutyPolicyScheduleOwnerUser",
        columns: &["onCallDutyPolicyScheduleId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "OpenStackCloudOwnerTeam",
        columns: &["openStackCloudId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "OpenStackCloudOwnerUser",
        columns: &["openStackCloudId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "PodmanHostOwnerTeam",
        columns: &["podmanHostId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "PodmanHostOwnerUser",
        columns: &["podmanHostId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ProbeOwnerTeam",
        columns: &["probeId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ProbeOwnerUser",
        columns: &["probeId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ProxmoxClusterOwnerTeam",
        columns: &["proxmoxClusterId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ProxmoxClusterOwnerUser",
        columns: &["proxmoxClusterId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "RumApplicationOwnerTeam",
        columns: &["rumApplicationId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "RumApplicationOwnerUser",
        columns: &["rumApplicationId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "RunbookOwnerTeam",
        columns: &["runbookId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "RunbookOwnerUser",
        columns: &["runbookId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "RunnerOwnerTeam",
        columns: &["runnerId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "RunnerOwnerUser",
        columns: &["runnerId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ScheduledMaintenanceOwnerTeam",
        columns: &["scheduledMaintenanceId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ScheduledMaintenanceOwnerUser",
        columns: &["scheduledMaintenanceId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ScheduledMaintenanceTemplateOwnerTeam",
        columns: &["scheduledMaintenanceTemplateId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ScheduledMaintenanceTemplateOwnerUser",
        columns: &["scheduledMaintenanceTemplateId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ServerlessFunctionOwnerTeam",
        columns: &["serverlessFunctionId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ServerlessFunctionOwnerUser",
        columns: &["serverlessFunctionId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ServiceLevelObjectiveOwnerTeam",
        columns: &["serviceLevelObjectiveId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ServiceLevelObjectiveOwnerUser",
        columns: &["serviceLevelObjectiveId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ServiceOwnerTeam",
        columns: &["serviceId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ServiceOwnerUser",
        columns: &["serviceId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "ShownImage",
        columns: &["fileId", "recordTableName", "recordId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "StatusPageOwnerTeam",
        columns: &["statusPageId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "StatusPageOwnerUser",
        columns: &["statusPageId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "StorageArrayOwnerTeam",
        columns: &["storageArrayId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "StorageArrayOwnerUser",
        columns: &["storageArrayId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "TeamCustomRole",
        columns: &["teamId", "customRoleId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "TeamOwnerTeam",
        columns: &["ownedTeamId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "TeamOwnerUser",
        columns: &["ownedTeamId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "TelemetryIngestionTeamLabelBudget",
        columns: &["projectId", "labelId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "TelemetryIngestionTeamLabelBudget",
        columns: &["projectId", "teamId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "VMwareVCenterOwnerTeam",
        columns: &["vmwareVCenterId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "VMwareVCenterOwnerUser",
        columns: &["vmwareVCenterId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "WorkflowOwnerTeam",
        columns: &["workflowId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "WorkflowOwnerUser",
        columns: &["workflowId", "userId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "WorkspaceHomeChoice",
        columns: &["projectId", "workspaceType", "workspaceUserId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "WorkspaceNotificationRuleOwningTeam",
        columns: &["workspaceNotificationRuleId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "XcpNgPoolOwnerTeam",
        columns: &["xcpNgPoolId", "teamId", "projectId"],
    },
    UniqueColumnsTogetherSpec {
        table_name: "XcpNgPoolOwnerUser",
        columns: &["xcpNgPoolId", "userId", "projectId"],
    },
];

/// All `@UniqueNameWhenRequired` tables governed by `Project.requireUniqueNames`.
pub const UNIQUE_WHEN_REQUIRED_SPECS: &[UniqueWhenRequiredSpec] = &[
    UniqueWhenRequiredSpec {
        table_name: "AIAgent",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "AlertNoteTemplate",
        column: "templateName",
    },
    UniqueWhenRequiredSpec {
        table_name: "ApiKey",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "AuditLogExport",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "CloudBudget",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "CloudConnection",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "CustomRole",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "DataBiConnection",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "DataProduct",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "DataReconciliation",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "DataSecurityCustomDataType",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "DeviceManagementConnection",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "ExternalMcpServer",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "IncidentNoteTemplate",
        column: "templateName",
    },
    UniqueWhenRequiredSpec {
        table_name: "IncidentPostmortemTemplate",
        column: "templateName",
    },
    UniqueWhenRequiredSpec {
        table_name: "IncidentTemplate",
        column: "templateName",
    },
    UniqueWhenRequiredSpec {
        table_name: "IncomingCallPolicy",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "LlmCostBudget",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "LlmObservabilityConnection",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "LlmProvider",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "LogPipeline",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "Monitor",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "MonitorGroup",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "MonitorTemplate",
        column: "templateName",
    },
    UniqueWhenRequiredSpec {
        table_name: "NetworkControllerConnection",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "NetworkDeviceDiscoveryScan",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "OpenStackBudget",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "Probe",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "ScheduledMaintenanceExternalCalendar",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "ScheduledMaintenanceNoteTemplate",
        column: "templateName",
    },
    UniqueWhenRequiredSpec {
        table_name: "ScheduledMaintenanceTemplate",
        column: "templateName",
    },
    UniqueWhenRequiredSpec {
        table_name: "SecurityAutomaticResponsePolicy",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "SecurityBlocklistFeed",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "SecurityCaseNoteTemplate",
        column: "templateName",
    },
    UniqueWhenRequiredSpec {
        table_name: "SecurityEventConnection",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "SecurityEventDestination",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "SecurityHunt",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "SecurityPlaybook",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "ServiceLevelObjective",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "StatusPageAnnouncementTemplate",
        column: "templateName",
    },
    UniqueWhenRequiredSpec {
        table_name: "StatusPageSubscriberNotificationTemplate",
        column: "templateName",
    },
    UniqueWhenRequiredSpec {
        table_name: "TelemetryIngestionKey",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "ThreatIntelFeed",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "TracePipeline",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "VideoCallConnection",
        column: "name",
    },
    UniqueWhenRequiredSpec {
        table_name: "WorkspaceNotificationSummary",
        column: "name",
    },
];

/// Returns all `@UniqueColumnBy` rules for `table_name`.
pub fn unique_column_by_specs<'a>(
    table_name: &'a str,
) -> impl Iterator<Item = &'static UniqueColumnBySpec> + 'a {
    UNIQUE_COLUMN_BY_SPECS
        .iter()
        .filter(move |s| s.table_name == table_name)
}

/// Returns all `@UniqueColumnsTogether` rules for `table_name`.
pub fn unique_columns_together_specs<'a>(
    table_name: &'a str,
) -> impl Iterator<Item = &'static UniqueColumnsTogetherSpec> + 'a {
    UNIQUE_COLUMNS_TOGETHER_SPECS
        .iter()
        .filter(move |s| s.table_name == table_name)
}

/// Returns the `@UniqueNameWhenRequired` spec for `table_name`, if any.
pub fn unique_when_required_spec(table_name: &str) -> Option<&'static UniqueWhenRequiredSpec> {
    UNIQUE_WHEN_REQUIRED_SPECS
        .iter()
        .find(|s| s.table_name == table_name)
}

/// Returns all `@UniqueNameWhenRequired` specs.
pub const fn all_unique_when_required_specs() -> &'static [UniqueWhenRequiredSpec] {
    UNIQUE_WHEN_REQUIRED_SPECS
}
