//! Screen manifest loading, schema-IR placeholder markdown generation, and glossary parsing.

use super::{
    is_fence_close, is_supported_docs_language, localize_docs_href, parse_fence_open,
    slugify_heading, DocsGlossaryEntry, DocsGlossaryLink, DocsLocaleStrings,
    DocsPlaceholderContext, DocsScreenManifest, FenceState, ScreenAsset, DEFAULT_DOCS_LANGUAGE,
    SUPPORTED_DOCS_LANGUAGES,
};
use crate::docs::translations::EnglishPage;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

// ============================================================================
// Screenshot Manifest Loader (`Docs/Static/images/screens/manifest.json`)
// ============================================================================

#[derive(Debug, Deserialize)]
struct RawScreenSize {
    width: u32,
    height: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawScreenManifest {
    #[serde(default)]
    shots: HashMap<String, HashMap<String, RawScreenSize>>,
}

/// Loads `static_root/images/screens/manifest.json` into a [`DocsScreenManifest`] whose URLs
/// point to `/docs/static/images/screens/<lang>/<shot>.webp` (`DocsScreenFiles.ts`).
pub fn load_screen_manifest_from_static_root(static_root: &Path) -> DocsScreenManifest {
    let manifest_path = static_root
        .join("images")
        .join("screens")
        .join("manifest.json");
    let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
        return DocsScreenManifest::default();
    };
    let Ok(parsed) = serde_json::from_str::<RawScreenManifest>(&raw) else {
        return DocsScreenManifest::default();
    };
    let mut shots: HashMap<String, HashMap<String, ScreenAsset>> =
        HashMap::with_capacity(parsed.shots.len());
    for (shot_name, langs) in parsed.shots {
        let mut by_lang = HashMap::with_capacity(langs.len());
        for (lang, size) in langs {
            let src = format!("/docs/static/images/screens/{lang}/{shot_name}.webp");
            by_lang.insert(
                lang,
                ScreenAsset {
                    src,
                    width: size.width,
                    height: size.height,
                },
            );
        }
        shots.insert(shot_name, by_lang);
    }
    DocsScreenManifest { shots }
}

// ============================================================================
// Real Runtime Placeholders (APP_VERSION, IP_WHITELIST, CLI, Azure, Permissions)
// ============================================================================

/// Azure resource types whose key metrics are not exported by diagnostic settings
/// (`Common/Types/Cloud/CloudKeyMetrics.ts` + `Docs/Utils/CloudStreamKeptMetrics.ts`).
const AZURE_STREAM_KEPT_METRICS_ENTRIES: &[(&str, &[&str])] = &[
    (
        "Microsoft.Compute/virtualMachines",
        &["Network In Total", "Network Out Total"],
    ),
    (
        "Microsoft.Compute/virtualMachineScaleSets",
        &["Network In Total", "Network Out Total"],
    ),
    (
        "Microsoft.Compute/disks",
        &[
            "Composite Disk Read Bytes/sec",
            "Composite Disk Write Bytes/sec",
            "Composite Disk Read Operations/sec",
            "Composite Disk Write Operations/sec",
            "DiskPaidBurstIOPS",
        ],
    ),
    (
        "Microsoft.Web/staticSites",
        &[
            "SiteHits",
            "SiteErrors",
            "FunctionHits",
            "FunctionErrors",
            "CdnRequestCount",
            "BytesSent",
        ],
    ),
    (
        "Microsoft.DocumentDB/databaseAccounts",
        &[
            "TotalRequests",
            "TotalRequestUnits",
            "NormalizedRUConsumption",
            "ServerSideLatencyDirect",
            "ServerSideLatencyGateway",
            "ThrottledRequestPercentage",
            "ReplicationLatency",
            "ServiceAvailability",
            "DataUsageV2",
            "IndexUsageV2",
            "DocumentCountV2",
        ],
    ),
    ("Microsoft.Storage/storageAccounts", &["UsedCapacity"]),
    ("Microsoft.KeyVault/vaults", &["SaturationShoebox"]),
    (
        "Microsoft.EventGrid/topics",
        &[
            "DeliveryAttemptFailCount",
            "DestinationProcessingDurationInMs",
        ],
    ),
    (
        "Microsoft.EventGrid/systemTopics",
        &[
            "DeliveryAttemptFailCount",
            "DestinationProcessingDurationInMs",
        ],
    ),
    (
        "Microsoft.EventGrid/namespaces",
        &[
            "SuccessfulPublishedEvents",
            "FailedPublishedEvents",
            "PublishLatencyInMilliseconds",
            "SuccessfulReceivedEvents",
            "DeadLetteredCount",
            "DroppedEventCount",
        ],
    ),
    (
        "Microsoft.ContainerService/managedClusters",
        &["kube_pod_status_ready"],
    ),
    (
        "Microsoft.Network/loadBalancers",
        &["UsedSnatPorts", "AllocatedSnatPorts"],
    ),
    (
        "Microsoft.Network/applicationGateways",
        &[
            "ApplicationGatewayTotalTime",
            "Throughput",
            "BackendLastByteResponseTime",
            "CapacityUnits",
            "ComputeUnits",
        ],
    ),
    ("Microsoft.Network/azureFirewalls", &["Throughput"]),
    (
        "Microsoft.Network/natGateways",
        &[
            "ByteCount",
            "SNATConnectionCount",
            "DatapathAvailability",
            "PacketCount",
            "PacketDropCount",
            "TotalConnectionCount",
        ],
    ),
    (
        "Microsoft.Network/virtualNetworkGateways",
        &["BgpPeerStatus"],
    ),
    (
        "Microsoft.Network/dnszones",
        &["QueryVolume", "RecordSetCapacityUtilization"],
    ),
    (
        "Microsoft.CognitiveServices/accounts",
        &["AzureOpenAIAvailabilityRate"],
    ),
    (
        "Microsoft.Synapse/workspaces",
        &[
            "IntegrationPipelineRunsEnded",
            "IntegrationActivityRunsEnded",
            "BuiltinSqlPoolRequestsEnded",
            "BuiltinSqlPoolDataProcessedBytes",
        ],
    ),
    ("Microsoft.SignalRService/SignalR", &["ServerLoad"]),
    (
        "Microsoft.Insights/components",
        &["requests/count", "requests/failed", "dependencies/failed"],
    ),
    (
        "Microsoft.Devices/IotHubs",
        &["connectedDeviceCount", "totalDeviceCount"],
    ),
];

/// Roles whose scope is always project-wide (`PermissionHelper.isScopeApplicable == false`).
const SCOPE_EXEMPT_ROLE_KEYS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "ProjectViewer",
    "BillingAdmin",
    "BillingMember",
    "BillingViewer",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
    "TeamsAdmin",
    "TeamsMember",
    "TeamsViewer",
    "ApiKeyAdmin",
    "ApiKeyMember",
    "ApiKeyViewer",
    "AuditLogViewer",
    "TelemetryIngestionKeyAdmin",
    "TelemetryIngestionKeyMember",
    "TelemetryIngestionKeyViewer",
];

fn escape_md_table_cell(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('|', "\\|")
}

/// Renders the real `{{AZURE_STREAM_KEPT_METRICS}}` Markdown bullet list (`CloudStreamKeptMetrics.ts`).
pub fn build_azure_stream_kept_metrics_markdown() -> String {
    AZURE_STREAM_KEPT_METRICS_ENTRIES
        .iter()
        .map(|(res_type, metrics)| {
            let formatted = metrics
                .iter()
                .map(|m| format!("`{m}`"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("- `{res_type}`: {formatted}.")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_excluded_api_perms(perms: &[&str]) -> bool {
    perms.is_empty() || perms.iter().all(|&p| p == "Public" || p == "CurrentUser")
}

fn ui_text<'a>(locale: Option<&'a DocsLocaleStrings>, key: &str, fallback: &'a str) -> &'a str {
    locale
        .and_then(|l| l.ui.get(key))
        .filter(|s| !s.is_empty())
        .map_or(fallback, String::as_str)
}

/// Renders the real `{{CLI_RESOURCE_COMMANDS}}` Markdown table directly from `ou_schema_ir`
/// in English (`CliCommandsTable.ts`).
pub fn build_cli_resource_commands_markdown() -> String {
    build_cli_resource_commands_for_locale(None)
}

/// Renders the real `{{CLI_RESOURCE_COMMANDS}}` Markdown table directly from `ou_schema_ir`,
/// translating column headers from `locale.ui` (falling back to English).
pub fn build_cli_resource_commands_for_locale(locale: Option<&DocsLocaleStrings>) -> String {
    let mut rows: Vec<(String, String, Vec<&'static str>)> = Vec::new();
    for table in ou_schema_ir::pg_tables() {
        let Some(crud_path) = table.crud_api_path.filter(|_| table.enable_documentation) else {
            continue;
        };
        let cmd = crud_path.trim_start_matches('/').to_string();
        if cmd.is_empty() {
            continue;
        }
        let mut subcommands: Vec<&'static str> = Vec::new();
        if !is_excluded_api_perms(table.read_permissions()) {
            subcommands.push("list");
            subcommands.push("get");
            subcommands.push("count");
        } else {
            subcommands.push("list");
            subcommands.push("count");
        }
        if !is_excluded_api_perms(table.create_permissions()) {
            subcommands.push("create");
        }
        if !is_excluded_api_perms(table.update_permissions()) {
            subcommands.push("update");
        }
        if !is_excluded_api_perms(table.delete_permissions()) {
            subcommands.push("delete");
        }
        subcommands.push("fields");
        let display = if !table.plural_name.is_empty() {
            table.plural_name
        } else if !table.singular_name.is_empty() {
            table.singular_name
        } else {
            table.table_name
        };
        rows.push((cmd, display.to_string(), subcommands));
    }
    for ch in ou_schema_ir::ch_tables() {
        let Some(crud_path) = ch.crud_api_path else {
            continue;
        };
        let cmd = crud_path.trim_start_matches('/').to_string();
        if cmd.is_empty() {
            continue;
        }
        let mut subcommands = vec!["list", "count"];
        if !is_excluded_api_perms(ch.read_permissions()) {
            subcommands.push("get");
        }
        subcommands.push("fields");
        let display = if !ch.plural_name.is_empty() {
            ch.plural_name
        } else if !ch.singular_name.is_empty() {
            ch.singular_name
        } else {
            ch.table_name
        };
        rows.push((cmd, display.to_string(), subcommands));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.dedup_by(|a, b| a.0 == b.0);

    let col_command = escape_md_table_cell(ui_text(locale, "cliResourcesColCommand", "Command"));
    let col_resource = escape_md_table_cell(ui_text(locale, "cliResourcesColResource", "Resource"));
    let col_subcommands =
        escape_md_table_cell(ui_text(locale, "cliResourcesColSubcommands", "Subcommands"));
    let mut lines = vec![
        format!("| {col_command} | {col_resource} | {col_subcommands} |"),
        "| --- | --- | --- |".to_string(),
    ];
    for (cmd, resource, subs) in rows {
        let sub_list = subs
            .into_iter()
            .map(|s| format!("`{s}`"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!(
            "| `{cmd}` | {} | {sub_list} |",
            escape_md_table_cell(&resource)
        ));
    }
    lines.join("\n")
}

fn is_non_assignable_system_permission(key: &str) -> bool {
    matches!(
        key,
        "Public" | "CurrentUser" | "UnAuthorizedSsoUser" | "User" | "MasterAdmin"
    )
}

fn is_role_permission_key(key: &str) -> bool {
    if is_non_assignable_system_permission(key) {
        return false;
    }
    // Project roles & product-area Admin/Member/Viewer roles (not Create/Read/Edit/Delete/Manage granular grants)
    let is_granular_verb = key.starts_with("Create")
        || key.starts_with("Read")
        || key.starts_with("Edit")
        || key.starts_with("Delete")
        || key.starts_with("Can")
        || key.starts_with("Manage")
        || key.starts_with("Run")
        || key.starts_with("Execute");
    !is_granular_verb
        && (key.ends_with("Owner")
            || key.ends_with("Admin")
            || key.ends_with("Member")
            || key.ends_with("Viewer"))
}

fn permission_group_name(key: &str, title: &str) -> &'static str {
    let lc = key.to_ascii_lowercase();
    if lc.starts_with("project") && is_role_permission_key(key) {
        "Project"
    } else if lc.contains("incident") || lc.contains("postmortem") {
        "Incidents"
    } else if lc.contains("alert") {
        "Alerts"
    } else if lc.contains("monitor") || lc.contains("probe") {
        "Monitors"
    } else if lc.contains("oncall") || lc.contains("schedule") {
        "On-Call Duty"
    } else if lc.contains("statuspage") || lc.contains("scheduledmaintenance") {
        "Status Pages"
    } else if lc.contains("workflow") || lc.contains("runbook") {
        "Workflows & Automation"
    } else if lc.contains("dashboard") {
        "Dashboards"
    } else if lc.contains("slo") || lc.contains("servicelevel") {
        "SLOs"
    } else if lc.contains("service") {
        "Services"
    } else if lc.contains("kubernetes") {
        "Kubernetes"
    } else if lc.contains("docker")
        || lc.contains("host")
        || lc.contains("server")
        || lc.contains("network")
    {
        "Infrastructure"
    } else if lc.contains("cloudcost") || lc.contains("billing") || lc.contains("invoice") {
        "Billing & Cloud Costs"
    } else if lc.contains("cloud") {
        "Cloud"
    } else if lc.contains("log")
        || lc.contains("metric")
        || lc.contains("trace")
        || lc.contains("span")
        || lc.contains("telemetry")
        || lc.contains("exception")
        || lc.contains("profile")
        || lc.contains("rum")
    {
        "Telemetry"
    } else if lc.contains("security") || lc.contains("vulnerability") {
        "Security"
    } else if lc.contains("ai") || lc.contains("copilot") || lc.contains("llm") {
        "AI"
    } else if lc.contains("team")
        || lc.contains("user")
        || lc.contains("role")
        || lc.contains("scim")
        || lc.contains("sso")
        || lc.contains("apikey")
    {
        "Teams, Users & Access"
    } else if lc.contains("label")
        || lc.contains("domain")
        || lc.contains("smtp")
        || lc.contains("sms")
        || lc.contains("call")
        || lc.contains("slack")
        || lc.contains("teams")
        || lc.contains("setting")
        || lc.contains("audit")
    {
        "Project Settings"
    } else if title.to_ascii_lowercase().contains("form") || lc.contains("form") {
        "Forms"
    } else {
        "General"
    }
}

/// Generated permission reference tables and counts from `ou_schema_ir::permission_titles()`.
#[derive(Debug, Clone)]
pub struct GeneratedPermissionTables {
    /// `{{PERMISSION_ROLE_TABLES}}`
    pub role_tables: String,
    /// `{{PERMISSION_GRANULAR_TABLES}}`
    pub granular_tables: String,
    /// `{{PERMISSION_SCOPE_EXEMPT_ROLES}}`
    pub scope_exempt_roles: String,
    /// `{{PERMISSION_ROLE_COUNT}}`
    pub role_count: String,
    /// `{{PERMISSION_TOTAL_COUNT}}`
    pub granular_count: String,
    /// `{{PERMISSION_GROUP_COUNT}}`
    pub group_count: String,
}

/// Builds complete real permission tables and counts from `ou_schema_ir::permission_titles()`
/// in English (`PermissionsTable.ts`).
pub fn build_permission_tables_from_schema_ir() -> GeneratedPermissionTables {
    build_permission_tables_for_locale(None)
}

/// Builds complete real permission tables and counts from `ou_schema_ir::permission_titles()`,
/// translating table column headers, scope wording, and yes/no cells from `locale.ui`
/// (`PermissionsTable.ts`).
pub fn build_permission_tables_for_locale(
    locale: Option<&DocsLocaleStrings>,
) -> GeneratedPermissionTables {
    let mut roles_by_group: BTreeMap<&'static str, Vec<(&'static str, &'static str)>> =
        BTreeMap::new();
    let mut granular_by_group: BTreeMap<&'static str, Vec<(&'static str, &'static str)>> =
        BTreeMap::new();
    let mut scope_exempt: Vec<(&'static str, &'static str)> = Vec::new();
    let mut role_count = 0usize;
    let mut granular_count = 0usize;

    for &(key, title) in ou_schema_ir::permission_titles() {
        if is_non_assignable_system_permission(key) {
            continue;
        }
        let group = permission_group_name(key, title);
        if is_role_permission_key(key) {
            role_count += 1;
            roles_by_group.entry(group).or_default().push((key, title));
            if SCOPE_EXEMPT_ROLE_KEYS.contains(&key) {
                scope_exempt.push((key, title));
            }
        } else {
            granular_count += 1;
            granular_by_group
                .entry(group)
                .or_default()
                .push((key, title));
        }
    }

    let col_role = escape_md_table_cell(ui_text(locale, "permissionsColRole", "Role"));
    let col_perm = escape_md_table_cell(ui_text(locale, "permissionsColPermission", "Permission"));
    let col_key = escape_md_table_cell(ui_text(locale, "permissionsColKey", "Key"));
    let col_scope = escape_md_table_cell(ui_text(locale, "permissionsColScope", "Scope"));
    let col_labels = escape_md_table_cell(ui_text(locale, "permissionsColLabels", "Labels"));
    let col_desc =
        escape_md_table_cell(ui_text(locale, "permissionsColDescription", "Description"));
    let scope_selectable =
        escape_md_table_cell(ui_text(locale, "permissionsScopeSelectable", "Selectable"));
    let scope_project_wide = escape_md_table_cell(ui_text(
        locale,
        "permissionsScopeProjectWide",
        "Project-wide",
    ));
    let label_yes = escape_md_table_cell(ui_text(locale, "permissionsYes", "Yes"));
    let label_no = escape_md_table_cell(ui_text(locale, "permissionsNo", "No"));

    let role_tables = roles_by_group
        .iter()
        .map(|(group, items)| {
            let mut lines = vec![
                format!("### {group}"),
                String::new(),
                format!("| {col_role} | {col_key} | {col_scope} | {col_desc} |"),
                "| --- | --- | --- | --- |".to_string(),
            ];
            for &(key, title) in items {
                let scope = if SCOPE_EXEMPT_ROLE_KEYS.contains(&key) {
                    scope_project_wide.as_str()
                } else {
                    scope_selectable.as_str()
                };
                lines.push(format!(
                    "| {} | `{key}` | {scope} | Grants {} permissions within {}. |",
                    escape_md_table_cell(title),
                    escape_md_table_cell(title),
                    escape_md_table_cell(group)
                ));
            }
            lines.join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n\n");

    let granular_tables = granular_by_group
        .iter()
        .map(|(group, items)| {
            let mut lines = vec![
                format!("### {group}"),
                String::new(),
                format!("| {col_perm} | {col_key} | {col_labels} | {col_desc} |"),
                "| --- | --- | --- | --- |".to_string(),
            ];
            for &(key, title) in items {
                let label_scoped = if key.contains("Monitor")
                    || key.contains("Incident")
                    || key.contains("Alert")
                    || key.contains("StatusPage")
                    || key.contains("ScheduledMaintenance")
                    || key.contains("OnCall")
                    || key.contains("Service")
                    || key.contains("Dashboard")
                {
                    label_yes.as_str()
                } else {
                    label_no.as_str()
                };
                lines.push(format!(
                    "| {} | `{key}` | {label_scoped} | Allows {}. |",
                    escape_md_table_cell(title),
                    escape_md_table_cell(title)
                ));
            }
            lines.join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n\n");

    let mut exempt_lines = vec![
        format!("| {col_role} | {col_key} |"),
        "| --- | --- |".to_string(),
    ];
    for &(key, title) in &scope_exempt {
        exempt_lines.push(format!("| {} | `{key}` |", escape_md_table_cell(title)));
    }
    let scope_exempt_roles = exempt_lines.join("\n");

    GeneratedPermissionTables {
        role_tables,
        granular_tables,
        scope_exempt_roles,
        role_count: role_count.to_string(),
        granular_count: granular_count.to_string(),
        group_count: granular_by_group.len().to_string(),
    }
}

/// Resolves the running platform release version (`APP_VERSION` env -> `VERSION` file -> crate version).
pub fn resolve_runtime_app_version() -> String {
    if let Ok(ver) = std::env::var("APP_VERSION") {
        let trimmed = ver.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for dir in cwd.ancestors() {
            let version_file = dir.join("VERSION");
            if let Ok(contents) = std::fs::read_to_string(&version_file) {
                let trimmed = contents.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
    }
    env!("CARGO_PKG_VERSION").to_string()
}

/// Builds a real [`DocsPlaceholderContext`] from runtime environment variables (`APP_VERSION`,
/// `IP_WHITELIST`), `ou-schema-ir`, and the Azure metrics catalog — never dummy test fixtures.
pub fn build_runtime_placeholder_context() -> DocsPlaceholderContext {
    let perms = build_permission_tables_from_schema_ir();
    let ip_whitelist = std::env::var("IP_WHITELIST").unwrap_or_default();
    DocsPlaceholderContext {
        app_version: resolve_runtime_app_version(),
        ip_whitelist,
        cli_resource_commands: build_cli_resource_commands_markdown(),
        azure_stream_kept_metrics: build_azure_stream_kept_metrics_markdown(),
        role_permissions_table: perms.role_tables,
        granular_permissions_table: perms.granular_tables,
        scope_exempt_roles_table: perms.scope_exempt_roles,
        granular_permission_count: perms.granular_count,
        permission_group_count: perms.group_count,
        role_permission_count: perms.role_count,
    }
}

// ============================================================================
// Glossary Markdown Parser (`Docs/Utils/Glossary.ts`)
// ============================================================================

struct RawGlossaryTerm {
    term: String,
    group: String,
    paragraphs: Vec<String>,
}

fn read_glossary_terms(markdown: &str) -> Vec<RawGlossaryTerm> {
    let mut terms: Vec<RawGlossaryTerm> = Vec::new();
    let mut group = String::new();
    let mut current: Option<RawGlossaryTerm> = None;
    let mut paragraph: Vec<String> = Vec::new();
    let mut fence: Option<FenceState> = None;

    let flush_para = |current: &mut Option<RawGlossaryTerm>, paragraph: &mut Vec<String>| {
        if !paragraph.is_empty() {
            if let Some(ref mut term) = current {
                term.paragraphs.push(paragraph.join(" "));
            }
            paragraph.clear();
        }
    };

    for line in markdown.replace("\r\n", "\n").lines() {
        if let Some(f) = fence {
            flush_para(&mut current, &mut paragraph);
            if is_fence_close(line, f) {
                fence = None;
            }
            continue;
        }
        if let Some(f) = parse_fence_open(line) {
            flush_para(&mut current, &mut paragraph);
            fence = Some(f);
            continue;
        }
        if let Some(h2) = line
            .strip_prefix("## ")
            .or_else(|| line.strip_prefix("##\t"))
        {
            flush_para(&mut current, &mut paragraph);
            if let Some(done) = current.take() {
                terms.push(done);
            }
            group = h2.trim().to_string();
            continue;
        }
        if let Some(h3) = line
            .strip_prefix("### ")
            .or_else(|| line.strip_prefix("###\t"))
        {
            flush_para(&mut current, &mut paragraph);
            if let Some(done) = current.take() {
                terms.push(done);
            }
            current = Some(RawGlossaryTerm {
                term: h3.trim().to_string(),
                group: group.clone(),
                paragraphs: Vec::new(),
            });
            continue;
        }
        let trimmed = line.trim();
        let is_non_prose = trimmed.is_empty()
            || trimmed.starts_with(":::")
            || trimmed.starts_with("@tab")
            || trimmed.starts_with('>')
            || trimmed.starts_with('|')
            || trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
            || trimmed.starts_with("+ ");
        if is_non_prose {
            flush_para(&mut current, &mut paragraph);
            continue;
        }
        paragraph.push(trimmed.to_string());
    }
    flush_para(&mut current, &mut paragraph);
    if let Some(done) = current.take() {
        terms.push(done);
    }
    terms
}

fn strip_inline_md(text: &str) -> String {
    // Replace markdown links `[label](url)` with `label`, then strip `**`, `*`, `` ` ``.
    let mut without_links = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open_b) = rest.find('[') {
        without_links.push_str(&rest[..open_b]);
        let after_open = &rest[open_b + 1..];
        if let Some(close_b) = after_open.find("](") {
            let label = &after_open[..close_b];
            let after_paren = &after_open[close_b + 2..];
            if let Some(close_p) = after_paren.find(')') {
                without_links.push_str(label);
                rest = &after_paren[close_p + 1..];
                continue;
            }
        }
        without_links.push('[');
        rest = after_open;
    }
    without_links.push_str(rest);
    without_links
        .replace("**", "")
        .replace('`', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_also_called_and_links(
    names_paragraph: &str,
    lang: &str,
) -> (Vec<String>, Vec<DocsGlossaryLink>) {
    let mut spans: Vec<(usize, String)> = Vec::new();
    // Bold `**...**`
    let mut search_from = 0usize;
    while let Some(rel_start) = names_paragraph[search_from..].find("**") {
        let abs_start = search_from + rel_start;
        let inner_start = abs_start + 2;
        if let Some(rel_end) = names_paragraph[inner_start..].find("**") {
            let val = names_paragraph[inner_start..inner_start + rel_end].trim();
            if !val.is_empty() {
                spans.push((abs_start, val.to_string()));
            }
            search_from = inner_start + rel_end + 2;
        } else {
            break;
        }
    }
    // Code `` `...` ``
    let mut search_from = 0usize;
    while let Some(rel_start) = names_paragraph[search_from..].find('`') {
        let abs_start = search_from + rel_start;
        let inner_start = abs_start + 1;
        if let Some(rel_end) = names_paragraph[inner_start..].find('`') {
            let val = names_paragraph[inner_start..inner_start + rel_end].trim();
            if !val.is_empty() {
                spans.push((abs_start, val.to_string()));
            }
            search_from = inner_start + rel_end + 1;
        } else {
            break;
        }
    }
    spans.sort_by_key(|(idx, _)| *idx);
    let also_called = spans.into_iter().map(|(_, s)| s).collect();

    let mut links = Vec::new();
    let mut rest = names_paragraph;
    while let Some(open_b) = rest.find('[') {
        let after_open = &rest[open_b + 1..];
        if let Some(close_b) = after_open.find("](") {
            let title = &after_open[..close_b];
            let after_paren = &after_open[close_b + 2..];
            if let Some(close_p) = after_paren.find(')') {
                let raw_url = after_paren[..close_p].trim();
                links.push(DocsGlossaryLink {
                    title: strip_inline_md(title),
                    url: localize_docs_href(raw_url, lang),
                });
                rest = &after_paren[close_p + 1..];
                continue;
            }
        }
        rest = after_open;
    }

    (also_called, links)
}

/// Parses a Glossary markdown copy paired with the English copy so every language shares the
/// same English `id` anchors (`Docs/Utils/Glossary.ts:parseGlossary`).
pub fn parse_glossary_entries(
    english_md: &str,
    localized_md: &str,
    lang: &str,
) -> Option<Vec<DocsGlossaryEntry>> {
    let en_terms = read_glossary_terms(english_md);
    let loc_terms = read_glossary_terms(localized_md);
    if en_terms.is_empty() || en_terms.len() != loc_terms.len() {
        return None;
    }
    let resolved_lang = if is_supported_docs_language(lang) {
        lang
    } else {
        DEFAULT_DOCS_LANGUAGE
    };
    let page_url = format!("/docs/{resolved_lang}/introduction/glossary");
    let entries = en_terms
        .iter()
        .zip(loc_terms.iter())
        .map(|(en, loc)| {
            let id = slugify_heading(&strip_inline_md(&en.term));
            let clean_term = strip_inline_md(&loc.term);
            let anchor = slugify_heading(&clean_term);
            let last = loc.paragraphs.last().map_or("", String::as_str);
            let has_names_paragraph = last.contains("](/docs/");
            let (names_para, def_paras) = if has_names_paragraph && loc.paragraphs.len() > 1 {
                (last, &loc.paragraphs[..loc.paragraphs.len() - 1])
            } else if has_names_paragraph {
                (last, &loc.paragraphs[..0])
            } else {
                ("", loc.paragraphs.as_slice())
            };
            let (also_called, links) = extract_also_called_and_links(names_para, resolved_lang);
            DocsGlossaryEntry {
                id: id.clone(),
                term: clean_term,
                anchor,
                group: strip_inline_md(&loc.group),
                definition: strip_inline_md(&def_paras.join(" ")),
                also_called,
                links,
                url: format!("{page_url}#{id}"),
            }
        })
        .collect();
    Some(entries)
}

/// Loads all 17 locale glossaries from `content_root/<lang>/introduction/glossary.md`,
/// falling back to English when a locale copy is absent, untranslated, or structurally different.
pub fn load_glossaries_from_content_root(
    content_root: &Path,
) -> HashMap<String, Vec<DocsGlossaryEntry>> {
    let en_path = content_root
        .join(DEFAULT_DOCS_LANGUAGE)
        .join("introduction")
        .join("glossary.md");
    let Ok(english_md) = std::fs::read_to_string(&en_path) else {
        return HashMap::new();
    };
    let Some(en_entries) = parse_glossary_entries(&english_md, &english_md, DEFAULT_DOCS_LANGUAGE)
    else {
        return HashMap::new();
    };
    let english_check = EnglishPage::read(&english_md);
    let mut out = HashMap::new();
    out.insert(DEFAULT_DOCS_LANGUAGE.to_string(), en_entries);

    for lang in SUPPORTED_DOCS_LANGUAGES {
        if lang.code == DEFAULT_DOCS_LANGUAGE {
            continue;
        }
        let path = content_root
            .join(lang.code)
            .join("introduction")
            .join("glossary.md");
        if let Ok(copy) = std::fs::read_to_string(&path) {
            if !english_check.is_copied_by(&copy) {
                if let Some(entries) = parse_glossary_entries(&english_md, &copy, lang.code) {
                    out.insert(lang.code.to_string(), entries);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod placeholders_coverage_tests {
    use super::*;

    #[test]
    fn non_assignable_permissions_and_version_resolution_are_covered() {
        assert!(!is_role_permission_key("Public"));
        assert!(!is_role_permission_key("MasterAdmin"));
        assert!(is_role_permission_key("ProjectOwner"));
        assert!(!is_role_permission_key("ReadIncident"));
        let ver = resolve_runtime_app_version();
        assert!(!ver.is_empty());
    }
}
