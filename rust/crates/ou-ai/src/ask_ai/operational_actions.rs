//! Operational write actions offered in Ask AI (`#16117`): all 28 non-setup write tools from
//! Node's `Toolbox/{IncidentWriteTools,AlertWriteTools,NoteWriteTools,AIActionTools,AIMetaTools,
//! SecurityCaseTools,DataSecurity*ActionTools,DataSecurityRuleTools,DataSecurityProposalTools,
//! CodeWriteTools,WorkflowBuilderTools}.ts`.
//!
//! Each action implements [`SetupAction`] (with `is_setup_action() == false`) so it participates
//! in Ask AI's `AskForApproval` / `AutoRun` / `ReadOnly` lifecycle, RBAC & product gates,
//! approval cards, `respond-to-approval`, and `UnifiedApproval` inbox resume flow, executing
//! exclusively through [`PgClickHouseToolExecutor`] backed by [`ou_db_pg::PgService`] under the
//! signed-in person's [`ou_db_pg::InteractionProps`].

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ou_db_pg::find_table;
use ou_db_pg::server_products::ProductKey;
use serde_json::{json, Map, Value};

use crate::agentic::ObservabilityToolExecutor;
use crate::setup_actions::words::{CardWords, Sentence, SentenceValue};
use crate::setup_actions::{
    create_permissions, delete_permissions, read_permissions, update_permissions, ActionFailure,
    ActionResult, Prepared, SetupAction, SetupActionContext, SetupRefusal,
};
use crate::toolbox::{build_all_tool_metadata, PgClickHouseToolExecutor, ToolCallerContext};

/// Who may start a runbook execution (`RUNBOOK_RUN_PERMISSIONS` in `RunbookRunPermissions.ts`).
const RUNBOOK_RUN_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateRunbookExecution",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
];

/// Who may create a telemetry scrub rule (`DATA_SECURITY_SCRUB_PERMISSIONS`).
const DATA_SECURITY_SCRUB_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateProjectLogScrubRule",
    "CreateProjectTraceScrubRule",
    "CreateProjectMetricPipelineRule",
];

/// Who may change a Data Security issue (`DATA_SECURITY_ISSUE_PERMISSIONS`).
const DATA_SECURITY_ISSUE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataSecurityIssue",
];

/// Who may operate a Data Security store (`DATA_SECURITY_OPERATE_PERMISSIONS`).
const DATA_SECURITY_OPERATE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataStore",
];

/// Cached tool schemas from [`build_all_tool_metadata`] so each operational action uses the
/// exact canonical toolbox JSON schema without duplicating schema definitions.
static TOOL_SCHEMAS: OnceLock<HashMap<String, Value>> = OnceLock::new();

fn schema_for(tool_name: &str) -> Value {
    let map = TOOL_SCHEMAS.get_or_init(|| {
        build_all_tool_metadata()
            .into_iter()
            .map(|meta| (meta.name, meta.input_schema))
            .collect()
    });
    map.get(tool_name)
        .cloned()
        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }))
}

fn non_empty_str<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn union_permissions(groups: &[Vec<&'static str>]) -> Vec<&'static str> {
    let mut seen: HashSet<&'static str> = HashSet::new();
    let mut out = Vec::new();
    for group in groups {
        for &perm in group {
            if seen.insert(perm) {
                out.push(perm);
            }
        }
    }
    out
}

/// Permission rule matching Node's `requiredPermissions` / `getRequiredPermissionGroups`.
#[derive(Debug, Clone, Copy)]
enum PermissionRule {
    TableCreate(&'static str),
    TableCreateWithInitialState {
        record: &'static str,
        timeline: &'static str,
    },
    TableUpdate(&'static str),
    TableRead(&'static str),
    StaticList(&'static [&'static str]),
    StartInvestigation,
    SetDataStoreOwners,
    SaveDataSecurityRule,
}

impl PermissionRule {
    fn groups(self, args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        match self {
            Self::TableCreate(table) => vec![create_permissions(table)],
            Self::TableCreateWithInitialState { record, timeline } => {
                if non_empty_str(args, "initialState").is_some() {
                    vec![create_permissions(record), create_permissions(timeline)]
                } else {
                    vec![create_permissions(record)]
                }
            }
            Self::TableUpdate(table) => vec![update_permissions(table)],
            Self::TableRead(table) => vec![read_permissions(table)],
            Self::StaticList(perms) => vec![perms.to_vec()],
            Self::StartInvestigation => vec![union_permissions(&[
                update_permissions("Incident"),
                update_permissions("Alert"),
            ])],
            Self::SetDataStoreOwners => vec![union_permissions(&[
                create_permissions("DataStoreOwnerUser"),
                create_permissions("DataStoreOwnerTeam"),
                delete_permissions("DataStoreOwnerUser"),
                delete_permissions("DataStoreOwnerTeam"),
            ])],
            Self::SaveDataSecurityRule => vec![union_permissions(&[
                create_permissions("DataSecurityResidencyRule"),
                create_permissions("DataStoreOwnerRule"),
                create_permissions("DataStoreLabelRule"),
            ])],
        }
    }
}

/// When an operational action asks for approval even in `AutoRun` (`AIAlwaysAskChanges.ts`).
#[derive(Debug, Clone, Copy)]
enum AlwaysAskRule {
    Never,
    Always,
    ChangeDataSecurityIssue,
    JudgeDataSecurityFinding,
    ScrubDataSecurityFinding,
}

/// Security Events attributes whose scrubbing loses user or client-IP attribution.
const SECURITY_EVENTS_SENSITIVE_ATTRS: &[&str] = &[
    "enduser.id",
    "user.id",
    "client.address",
    "http.client_ip",
    "network.peer.address",
    "source.address",
    "destination.address",
    "x-forwarded-for",
    "http.request.header.x-forwarded-for",
];

fn extract_scrub_attribute_key(location: &str) -> Option<&str> {
    let trimmed = location.trim();
    if trimmed.is_empty() {
        return None;
    }
    for prefix in [
        "attributes.",
        "logAttributes.",
        "spanAttributes.",
        "resourceAttributes.",
        "resource.",
        "events.",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let key = rest.trim();
            return (!key.is_empty()).then_some(key);
        }
    }
    Some(trimmed)
}

/// Checks whether scrubbing `dataStoreFindingId` may break any monitor, dashboard, saved view,
/// recording rule, SLO, or Security Events rule (`DataSecurityFindingActionTools.ts:413-450`,
/// `A4-T8-09`). Fails closed (`true` = always ask) whenever the finding cannot be read, is not
/// a log/trace telemetry finding, or any reader query fails.
async fn scrub_finding_asks_in_every_mode(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> bool {
    let Some(finding_id) =
        non_empty_str(args, "dataStoreFindingId").and_then(|raw| uuid::Uuid::parse_str(raw).ok())
    else {
        return true;
    };
    let Some(table) = find_table("DataStoreFinding") else {
        return true;
    };
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(finding_id.to_string()));
    query.insert(
        "projectId".to_string(),
        Value::String(ctx.project_id.to_string()),
    );
    let mut select = Map::new();
    for col in ["_id", "location", "dataTypeId", "dataStoreId", "isScrubbed"] {
        select.insert(col.to_string(), Value::Bool(true));
    }
    let finding = match ctx
        .service
        .find_by(table, query, Some(&select), None, 0, 1, &ctx.props, false)
        .await
    {
        Ok(found) => match found.rows.into_iter().next() {
            Some(row) => row,
            None => return true,
        },
        Err(error) => {
            tracing::debug!(
                %error,
                "Ask AI could not read DataStoreFinding for scrub impact check; failing closed to ask"
            );
            return true;
        }
    };

    // Already scrubbed: clicking Scrub It only confirms status, changing no ingest pipeline rule.
    if finding
        .get("isScrubbed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return false;
    }

    let Some(location) = finding
        .get("location")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return true;
    };
    let Some(store_id) = finding
        .get("dataStoreId")
        .and_then(Value::as_str)
        .and_then(|s| uuid::Uuid::parse_str(s.trim()).ok())
    else {
        return true;
    };
    let data_type_id = finding
        .get("dataTypeId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    let store_kind: Option<String> = match sqlx::query_scalar(
        r#"SELECT "kind" FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .bind(ctx.project_id)
    .fetch_optional(&ctx.pool)
    .await
    {
        Ok(kind) => kind,
        Err(error) => {
            tracing::debug!(%error, "Ask AI could not read DataStore kind for scrub impact; failing closed");
            return true;
        }
    };
    let Some(store_kind) = store_kind else {
        return true;
    };
    // Only Logs and Traces have checkable attribute readers; Metrics (and non-telemetry stores)
    // have unchecked readers in Node (`describeScrubReaders({ readers: undefined })`) -> always ask.
    let is_logs = store_kind.eq_ignore_ascii_case("Logs");
    let is_traces = store_kind.eq_ignore_ascii_case("Traces");
    if !is_logs && !is_traces {
        return true;
    }

    let Some(attr_key) = extract_scrub_attribute_key(location) else {
        return true;
    };
    if data_type_id.eq_ignore_ascii_case("ip-address")
        || SECURITY_EVENTS_SENSITIVE_ATTRS
            .iter()
            .any(|k| k.eq_ignore_ascii_case(attr_key))
    {
        return true;
    }

    let is_body_or_name =
        attr_key.eq_ignore_ascii_case("body") || attr_key.eq_ignore_ascii_case("name");
    let pattern = format!("%{attr_key}%");

    // 1. Monitors reading the attribute (or any active Logs/Traces monitor when scrubbing body/name).
    let monitor_hit: Result<bool, sqlx::Error> = if is_body_or_name {
        let monitor_type = if is_logs { "Logs" } else { "Traces" };
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "Monitor"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND COALESCE("disableActiveMonitoring", FALSE) = FALSE
                     AND ("monitorType" = $2 OR COALESCE("monitorSteps"::text, '') ILIKE $3)
               )"#,
        )
        .bind(ctx.project_id)
        .bind(monitor_type)
        .bind(&pattern)
        .fetch_one(&ctx.pool)
        .await
    } else {
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "Monitor"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND COALESCE("disableActiveMonitoring", FALSE) = FALSE
                     AND COALESCE("monitorSteps"::text, '') ILIKE $2
               )"#,
        )
        .bind(ctx.project_id)
        .bind(&pattern)
        .fetch_one(&ctx.pool)
        .await
    };
    if monitor_hit.unwrap_or(true) {
        return true;
    }

    // 2. Dashboards referencing the attribute in widget configs.
    let dashboard_hit: Result<bool, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "Dashboard"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND COALESCE("dashboardViewConfig"::text, '') ILIKE $2
           )"#,
    )
    .bind(ctx.project_id)
    .bind(&pattern)
    .fetch_one(&ctx.pool)
    .await;
    if dashboard_hit.unwrap_or(true) {
        return true;
    }

    // 3. Saved views & recording rules for the signal.
    let (saved_view_table, recording_rule_table) = if is_logs {
        ("LogSavedView", "LogRecordingRule")
    } else {
        ("TraceSavedView", "TraceRecordingRule")
    };
    let saved_view_sql = format!(
        r#"SELECT EXISTS (
               SELECT 1 FROM "{saved_view_table}"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND COALESCE("query"::text, '') ILIKE $2
           )"#
    );
    let saved_view_hit: Result<bool, sqlx::Error> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(saved_view_sql))
            .bind(ctx.project_id)
            .bind(&pattern)
            .fetch_one(&ctx.pool)
            .await;
    if saved_view_hit.unwrap_or(true) {
        return true;
    }

    let recording_rule_sql = format!(
        r#"SELECT EXISTS (
               SELECT 1 FROM "{recording_rule_table}"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND COALESCE("definition"::text, '') ILIKE $2
           )"#
    );
    let recording_rule_hit: Result<bool, sqlx::Error> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(recording_rule_sql))
            .bind(ctx.project_id)
            .bind(&pattern)
            .fetch_one(&ctx.pool)
            .await;
    if recording_rule_hit.unwrap_or(true) {
        return true;
    }

    // 4. Non-archived Service Level Objectives reading the attribute in their requestFilter.
    let slo_hit: Result<bool, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "ServiceLevelObjective"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE
                 AND COALESCE("requestFilter", '') ILIKE $2
           )"#,
    )
    .bind(ctx.project_id)
    .bind(&pattern)
    .fetch_one(&ctx.pool)
    .await;
    slo_hit.unwrap_or(true)
}

async fn critical_issues_page_in_project(ctx: &SetupActionContext) -> bool {
    let Some(table) = find_table("DataSecuritySetting") else {
        return true;
    };
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(ctx.project_id.to_string()),
    );
    let mut select = Map::new();
    select.insert(
        "raiseAlertsForCriticalIssues".to_string(),
        Value::Bool(true),
    );
    select.insert(
        "declareIncidentsForCriticalIssues".to_string(),
        Value::Bool(true),
    );
    match ctx
        .service
        .find_by(table, query, Some(&select), None, 0, 1, &ctx.props, false)
        .await
    {
        Ok(found) => {
            let Some(row) = found.rows.first() else {
                return false;
            };
            row.get("raiseAlertsForCriticalIssues")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || row
                    .get("declareIncidentsForCriticalIssues")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
        }
        Err(error) => {
            tracing::debug!(
                %error,
                "Ask AI could not read whether Critical Data Security issues page anyone; failing closed to ask"
            );
            true
        }
    }
}

impl AlwaysAskRule {
    async fn asks_in_every_mode(self, args: &Map<String, Value>, ctx: &SetupActionContext) -> bool {
        match self {
            Self::Never => false,
            Self::Always => true,
            Self::ChangeDataSecurityIssue => {
                let Some(raw) = non_empty_str(args, "change") else {
                    return true;
                };
                let normalized = raw.to_ascii_lowercase().replace([' ', '_'], "-");
                !matches!(normalized.as_str(), "reopen" | "assign" | "unassign")
            }
            Self::JudgeDataSecurityFinding => {
                let Some(raw) = non_empty_str(args, "decision") else {
                    return true;
                };
                let normalized = raw.to_ascii_lowercase().replace([' ', '_'], "-");
                if matches!(normalized.as_str(), "confirm" | "confirmed" | "sensitive") {
                    critical_issues_page_in_project(ctx).await
                } else {
                    true
                }
            }
            Self::ScrubDataSecurityFinding => scrub_finding_asks_in_every_mode(args, ctx).await,
        }
    }
}

/// One of Ask AI's 28 operational write actions.
#[derive(Debug)]
pub(super) struct OperationalAction {
    name: &'static str,
    description: &'static str,
    permissions: PermissionRule,
    products: &'static [ProductKey],
    takes_only_its_schema: bool,
    always_ask: AlwaysAskRule,
}

fn text_sentence(template: &'static str, key: &'static str, value: &str) -> Sentence {
    Sentence::of(
        template,
        vec![(key, SentenceValue::Text(value.to_string()))],
    )
}

fn title_for(name: &'static str, args: &Map<String, Value>) -> Sentence {
    match name {
        "create_incident" => match non_empty_str(args, "title") {
            Some(title) => text_sentence("Declare incident: {{title}}", "title", title),
            None => Sentence::plain("Declare incident"),
        },
        "acknowledge_incident" => match non_empty_str(args, "incidentId") {
            Some(id) => text_sentence("Acknowledge incident {{id}}", "id", id),
            None => Sentence::plain("Acknowledge incident"),
        },
        "resolve_incident" => match non_empty_str(args, "incidentId") {
            Some(id) => text_sentence("Resolve incident {{id}}", "id", id),
            None => Sentence::plain("Resolve incident"),
        },
        "create_alert" => match non_empty_str(args, "title") {
            Some(title) => text_sentence("Create alert: {{title}}", "title", title),
            None => Sentence::plain("Create alert"),
        },
        "acknowledge_alert" => match non_empty_str(args, "alertId") {
            Some(id) => text_sentence("Acknowledge alert {{id}}", "id", id),
            None => Sentence::plain("Acknowledge alert"),
        },
        "resolve_alert" => match non_empty_str(args, "alertId") {
            Some(id) => text_sentence("Resolve alert {{id}}", "id", id),
            None => Sentence::plain("Resolve alert"),
        },
        "add_incident_affected_resources" => Sentence::plain("Link affected resources to incident"),
        "add_alert_affected_resources" => Sentence::plain("Link affected resources to alert"),
        "page_on_call_policy" => match non_empty_str(args, "onCallDutyPolicyId") {
            Some(id) => text_sentence("Page on-call policy {{id}}", "id", id),
            None => Sentence::plain("Page on-call policy"),
        },
        "run_runbook" => match non_empty_str(args, "runbookId") {
            Some(id) => text_sentence("Run runbook {{id}}", "id", id),
            None => Sentence::plain("Run runbook"),
        },
        "post_incident_status_update" => Sentence::plain("Post incident status update"),
        "change_incident_severity" => match non_empty_str(args, "severityName") {
            Some(severity) => text_sentence(
                "Change incident severity to {{severity}}",
                "severity",
                severity,
            ),
            None => Sentence::plain("Change incident severity"),
        },
        "create_incident_note" => Sentence::plain("Add internal note to incident"),
        "create_alert_note" => Sentence::plain("Add internal note to alert"),
        "start_investigation" => Sentence::plain("Start AI investigation"),
        "add_security_case_note" => Sentence::plain("Add note to security case"),
        "run_security_playbook" => Sentence::plain("Run security playbook"),
        "scrub_data_security_finding" => Sentence::plain("Scrub Data Security finding"),
        "judge_data_security_finding" => match non_empty_str(args, "decision") {
            Some(decision) => text_sentence(
                "Mark Data Security finding as {{decision}}",
                "decision",
                decision,
            ),
            None => Sentence::plain("Judge Data Security finding"),
        },
        "change_data_security_issue" => match non_empty_str(args, "change") {
            Some(change) => {
                text_sentence("Update Data Security issue ({{change}})", "change", change)
            }
            None => Sentence::plain("Update Data Security issue"),
        },
        "set_data_store_owners" => Sentence::plain("Update Data Security store owners"),
        "save_data_security_rule" => match non_empty_str(args, "name") {
            Some(rule_name) => {
                text_sentence("Save Data Security rule: {{name}}", "name", rule_name)
            }
            None => Sentence::plain("Save Data Security rule"),
        },
        "respond_on_data_store" => match non_empty_str(args, "action") {
            Some(action) => text_sentence("Run {{action}} on data store", "action", action),
            None => Sentence::plain("Respond on data store"),
        },
        "fix_data_security_issue_with_ai" => Sentence::plain("Fix Data Security issue with AI"),
        "decide_data_security_proposal" => match non_empty_str(args, "decision") {
            Some(decision) => text_sentence(
                "Decide Data Security proposal ({{decision}})",
                "decision",
                decision,
            ),
            None => Sentence::plain("Decide Data Security proposal"),
        },
        "open_code_pull_request" => match non_empty_str(args, "title") {
            Some(title) => text_sentence("Open pull request: {{title}}", "title", title),
            None => Sentence::plain("Open pull request"),
        },
        "commit_code_to_branch" => match non_empty_str(args, "branchName") {
            Some(branch) => text_sentence("Commit code to branch {{branch}}", "branch", branch),
            None => Sentence::plain("Commit code to branch"),
        },
        "update_workflow" => match non_empty_str(args, "name") {
            Some(workflow_name) => {
                text_sentence("Update workflow: {{name}}", "name", workflow_name)
            }
            None => Sentence::plain("Update workflow"),
        },
        other => Sentence::plain(other),
    }
}

fn map_tool_failure(message: String) -> ActionFailure {
    let lower = message.to_ascii_lowercase();
    if lower.contains("do not have permissions")
        || lower.contains("not authorized")
        || lower.contains("permission denied")
        || lower.contains("not allowed")
    {
        ActionFailure::NotAuthorized(message)
    } else if lower.contains("payment required") || lower.contains("upgrade your plan") {
        ActionFailure::PaymentRequired(message)
    } else {
        ActionFailure::BadData(message)
    }
}

#[async_trait]
impl SetupAction for OperationalAction {
    fn name(&self) -> &'static str {
        self.name
    }

    fn description(&self) -> &'static str {
        self.description
    }

    fn input_schema(&self) -> Value {
        schema_for(self.name)
    }

    fn required_permission_groups(&self, args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        self.permissions.groups(args)
    }

    fn products(&self) -> &'static [ProductKey] {
        self.products
    }

    fn plan_order(&self) -> u32 {
        u32::MAX
    }

    fn is_setup_action(&self) -> bool {
        false
    }

    fn takes_only_its_schema(&self) -> bool {
        self.takes_only_its_schema
    }

    async fn asks_in_every_mode(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> bool {
        self.always_ask.asks_in_every_mode(args, ctx).await
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        title_for(self.name, args)
    }

    async fn prepare(&self, args: Map<String, Value>, _ctx: &SetupActionContext) -> Prepared {
        Prepared {
            arguments: args,
            words: CardWords::default(),
        }
    }

    async fn check(
        &self,
        _args: &Map<String, Value>,
        _ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        None
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        let mut executor = PgClickHouseToolExecutor::new(
            ctx.pool.clone(),
            None,
            ToolCallerContext {
                project_id: ctx.project_id,
                user_id: ctx.user_id(),
                ai_run_id: None,
                allow_mutations: true,
                shared_report_of: None,
            },
        )
        .with_record_writer(Arc::clone(&ctx.service), ctx.props.clone())
        .with_billing_enabled(ctx.billing_enabled)
        .with_server_products(ctx.products.clone())
        .with_public_origin(ctx.public_origin.clone())
        .with_plan_limits(ctx.plan_limits.clone())
        .with_enterprise_features(ctx.enterprise_features.clone())
        .with_viewer_resource_access(Arc::clone(&ctx.service), ctx.props.clone())
        .with_run_feed(ctx.run_feed.clone());
        if let Some(code_tasks) = &ctx.code_tasks {
            executor = executor.with_code_tasks(Arc::clone(code_tasks));
        }

        let outcome = executor
            .execute_observability_tool(&ctx.project_id.to_string(), self.name, args)
            .await
            .map_err(map_tool_failure)?;

        if !outcome.success {
            let message = outcome
                .error_message
                .filter(|msg| !msg.is_empty())
                .unwrap_or(outcome.text);
            return Err(map_tool_failure(message));
        }

        Ok(ActionResult {
            text_for_llm: outcome.text,
            row_count: outcome.row_count.unwrap_or(1),
            citation: self.title(args),
            citation_target: None,
            card: None,
        })
    }
}

static CREATE_INCIDENT: OperationalAction = OperationalAction {
    name: "create_incident",
    description: "Declare a new incident in this project.",
    permissions: PermissionRule::TableCreateWithInitialState {
        record: "Incident",
        timeline: "IncidentStateTimeline",
    },
    products: &[ProductKey::Incidents],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static ACKNOWLEDGE_INCIDENT: OperationalAction = OperationalAction {
    name: "acknowledge_incident",
    description: "Move an incident to its Acknowledged state.",
    permissions: PermissionRule::TableCreate("IncidentStateTimeline"),
    products: &[ProductKey::Incidents],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static RESOLVE_INCIDENT: OperationalAction = OperationalAction {
    name: "resolve_incident",
    description: "Move an incident to its Resolved state.",
    permissions: PermissionRule::TableCreate("IncidentStateTimeline"),
    products: &[ProductKey::Incidents],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static CREATE_ALERT: OperationalAction = OperationalAction {
    name: "create_alert",
    description: "Raise a new alert in this project.",
    permissions: PermissionRule::TableCreateWithInitialState {
        record: "Alert",
        timeline: "AlertStateTimeline",
    },
    products: &[ProductKey::Alerts],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static ACKNOWLEDGE_ALERT: OperationalAction = OperationalAction {
    name: "acknowledge_alert",
    description: "Move an alert to its Acknowledged state.",
    permissions: PermissionRule::TableCreate("AlertStateTimeline"),
    products: &[ProductKey::Alerts],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static RESOLVE_ALERT: OperationalAction = OperationalAction {
    name: "resolve_alert",
    description: "Move an alert to its Resolved state.",
    permissions: PermissionRule::TableCreate("AlertStateTimeline"),
    products: &[ProductKey::Alerts],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static ADD_INCIDENT_AFFECTED_RESOURCES: OperationalAction = OperationalAction {
    name: "add_incident_affected_resources",
    description: "Attach affected monitors, hosts, or services to an incident.",
    permissions: PermissionRule::TableUpdate("Incident"),
    products: &[ProductKey::Incidents],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static ADD_ALERT_AFFECTED_RESOURCES: OperationalAction = OperationalAction {
    name: "add_alert_affected_resources",
    description: "Attach affected resources to an alert.",
    permissions: PermissionRule::TableUpdate("Alert"),
    products: &[ProductKey::Alerts],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static PAGE_ON_CALL_POLICY: OperationalAction = OperationalAction {
    name: "page_on_call_policy",
    description: "Execute an on-call duty policy to page responders for an incident.",
    permissions: PermissionRule::TableCreate("OnCallDutyPolicyExecutionLog"),
    products: &[ProductKey::OnCall],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static RUN_RUNBOOK: OperationalAction = OperationalAction {
    name: "run_runbook",
    description: "Start a runbook execution optionally linked to an incident.",
    permissions: PermissionRule::StaticList(RUNBOOK_RUN_PERMISSIONS),
    products: &[ProductKey::Runbooks],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static POST_INCIDENT_STATUS_UPDATE: OperationalAction = OperationalAction {
    name: "post_incident_status_update",
    description: "Post a public status update note on an incident.",
    permissions: PermissionRule::TableCreate("IncidentPublicNote"),
    products: &[ProductKey::Incidents],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static CHANGE_INCIDENT_SEVERITY: OperationalAction = OperationalAction {
    name: "change_incident_severity",
    description: "Change an incident's severity.",
    permissions: PermissionRule::TableUpdate("Incident"),
    products: &[ProductKey::Incidents],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static CREATE_INCIDENT_NOTE: OperationalAction = OperationalAction {
    name: "create_incident_note",
    description: "Add a private internal note to an incident.",
    permissions: PermissionRule::TableCreate("IncidentInternalNote"),
    products: &[ProductKey::Incidents],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static CREATE_ALERT_NOTE: OperationalAction = OperationalAction {
    name: "create_alert_note",
    description: "Add a private internal note to an alert.",
    permissions: PermissionRule::TableCreate("AlertInternalNote"),
    products: &[ProductKey::Alerts],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static START_INVESTIGATION: OperationalAction = OperationalAction {
    name: "start_investigation",
    description: "Enqueue an autonomous AI investigation for an incident or alert.",
    permissions: PermissionRule::StartInvestigation,
    products: &[],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static ADD_SECURITY_CASE_NOTE: OperationalAction = OperationalAction {
    name: "add_security_case_note",
    description: "Add an investigator note to a Security Case.",
    permissions: PermissionRule::TableCreate("SecurityCaseNote"),
    products: &[ProductKey::SecurityEvents],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static RUN_SECURITY_PLAYBOOK: OperationalAction = OperationalAction {
    name: "run_security_playbook",
    description: "Start a security response playbook on a Security Case.",
    permissions: PermissionRule::TableCreate("SecurityPlaybookRun"),
    products: &[ProductKey::SecurityEvents],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static SCRUB_DATA_SECURITY_FINDING: OperationalAction = OperationalAction {
    name: "scrub_data_security_finding",
    description: "Create a telemetry scrub rule from a Data Security finding.",
    permissions: PermissionRule::StaticList(DATA_SECURITY_SCRUB_PERMISSIONS),
    products: &[ProductKey::DataSecurity],
    takes_only_its_schema: true,
    always_ask: AlwaysAskRule::ScrubDataSecurityFinding,
};

static JUDGE_DATA_SECURITY_FINDING: OperationalAction = OperationalAction {
    name: "judge_data_security_finding",
    description: "Confirm or mark a Data Security finding as Not Sensitive.",
    permissions: PermissionRule::TableUpdate("DataStoreFinding"),
    products: &[ProductKey::DataSecurity],
    takes_only_its_schema: true,
    always_ask: AlwaysAskRule::JudgeDataSecurityFinding,
};

static CHANGE_DATA_SECURITY_ISSUE: OperationalAction = OperationalAction {
    name: "change_data_security_issue",
    description: "Accept risk, dismiss, reopen, or assign a Data Security issue.",
    permissions: PermissionRule::StaticList(DATA_SECURITY_ISSUE_PERMISSIONS),
    products: &[ProductKey::DataSecurity],
    takes_only_its_schema: true,
    always_ask: AlwaysAskRule::ChangeDataSecurityIssue,
};

static SET_DATA_STORE_OWNERS: OperationalAction = OperationalAction {
    name: "set_data_store_owners",
    description: "Add or remove user/team owners on a Data Security data store.",
    permissions: PermissionRule::SetDataStoreOwners,
    products: &[ProductKey::DataSecurity],
    takes_only_its_schema: true,
    always_ask: AlwaysAskRule::Always,
};

static SAVE_DATA_SECURITY_RULE: OperationalAction = OperationalAction {
    name: "save_data_security_rule",
    description: "Save a drafted Data Security residency, label, or owner rule.",
    permissions: PermissionRule::SaveDataSecurityRule,
    products: &[ProductKey::DataSecurity],
    takes_only_its_schema: true,
    always_ask: AlwaysAskRule::Always,
};

static RESPOND_ON_DATA_STORE: OperationalAction = OperationalAction {
    name: "respond_on_data_store",
    description: "Execute a cloud remediation response action on a Data Security data store.",
    permissions: PermissionRule::StaticList(DATA_SECURITY_OPERATE_PERMISSIONS),
    products: &[ProductKey::DataSecurity],
    takes_only_its_schema: true,
    always_ask: AlwaysAskRule::Always,
};

static FIX_DATA_SECURITY_ISSUE_WITH_AI: OperationalAction = OperationalAction {
    name: "fix_data_security_issue_with_ai",
    description: "Launch an AI Code Fix task for a Data Security issue.",
    permissions: PermissionRule::StaticList(DATA_SECURITY_ISSUE_PERMISSIONS),
    products: &[ProductKey::DataSecurity, ProductKey::Code],
    takes_only_its_schema: true,
    always_ask: AlwaysAskRule::Never,
};

static DECIDE_DATA_SECURITY_PROPOSAL: OperationalAction = OperationalAction {
    name: "decide_data_security_proposal",
    description: "Approve or dismiss a pending Data Security AI proposal.",
    permissions: PermissionRule::TableRead("DataSecurityAiProposal"),
    products: &[ProductKey::DataSecurity],
    takes_only_its_schema: true,
    always_ask: AlwaysAskRule::Always,
};

static OPEN_CODE_PULL_REQUEST: OperationalAction = OperationalAction {
    name: "open_code_pull_request",
    description:
        "Create a branch, commit code changes, and open a pull request on a connected repository.",
    permissions: PermissionRule::TableUpdate("CodeRepository"),
    products: &[ProductKey::Code],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static COMMIT_CODE_TO_BRANCH: OperationalAction = OperationalAction {
    name: "commit_code_to_branch",
    description: "Commit code changes to an existing non-protected branch.",
    permissions: PermissionRule::TableUpdate("CodeRepository"),
    products: &[ProductKey::Code],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

static UPDATE_WORKFLOW: OperationalAction = OperationalAction {
    name: "update_workflow",
    description: "Update an existing OneUptime automation workflow.",
    permissions: PermissionRule::TableUpdate("Workflow"),
    products: &[ProductKey::Workflows],
    takes_only_its_schema: false,
    always_ask: AlwaysAskRule::Never,
};

/// All 28 operational write actions offered in Ask AI alongside the 12 setup actions.
pub(super) static OPERATIONAL_ACTIONS: [&dyn SetupAction; 28] = [
    &CREATE_INCIDENT,
    &ACKNOWLEDGE_INCIDENT,
    &RESOLVE_INCIDENT,
    &CREATE_ALERT,
    &ACKNOWLEDGE_ALERT,
    &RESOLVE_ALERT,
    &ADD_INCIDENT_AFFECTED_RESOURCES,
    &ADD_ALERT_AFFECTED_RESOURCES,
    &PAGE_ON_CALL_POLICY,
    &RUN_RUNBOOK,
    &POST_INCIDENT_STATUS_UPDATE,
    &CHANGE_INCIDENT_SEVERITY,
    &CREATE_INCIDENT_NOTE,
    &CREATE_ALERT_NOTE,
    &START_INVESTIGATION,
    &ADD_SECURITY_CASE_NOTE,
    &RUN_SECURITY_PLAYBOOK,
    &SCRUB_DATA_SECURITY_FINDING,
    &JUDGE_DATA_SECURITY_FINDING,
    &CHANGE_DATA_SECURITY_ISSUE,
    &SET_DATA_STORE_OWNERS,
    &SAVE_DATA_SECURITY_RULE,
    &RESPOND_ON_DATA_STORE,
    &FIX_DATA_SECURITY_ISSUE_WITH_AI,
    &DECIDE_DATA_SECURITY_PROPOSAL,
    &OPEN_CODE_PULL_REQUEST,
    &COMMIT_CODE_TO_BRANCH,
    &UPDATE_WORKFLOW,
];

/// Finds an operational action by tool name.
pub(super) fn operational_action(name: &str) -> Option<&'static dyn SetupAction> {
    OPERATIONAL_ACTIONS
        .iter()
        .copied()
        .find(|action| action.name() == name)
}

#[cfg(test)]
#[path = "operational_actions_tests.rs"]
mod extra_tests;

#[cfg(test)]
mod tests {
    use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
    use ou_db_pg::{
        InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
        UserTenantAccessPermission,
    };
    use uuid::Uuid;

    use super::*;
    use crate::setup_actions::ACTIONS;
    use crate::toolbox::ALL_AI_WRITE_TOOL_NAMES;

    #[test]
    fn setup_plus_operational_actions_cover_every_write_tool_without_duplicates() {
        let mut names: HashSet<&str> = HashSet::new();
        for action in ACTIONS.iter().chain(OPERATIONAL_ACTIONS.iter()) {
            assert!(
                names.insert(action.name()),
                "duplicate Ask AI action {}",
                action.name()
            );
        }
        let expected: HashSet<&str> = ALL_AI_WRITE_TOOL_NAMES.iter().copied().collect();
        assert_eq!(names, expected);
        assert_eq!(OPERATIONAL_ACTIONS.len(), 28);
    }

    #[test]
    fn every_operational_action_has_permissions_schema_and_non_setup_flag() {
        for action in OPERATIONAL_ACTIONS {
            assert!(
                !action.is_setup_action(),
                "{} must not be marked as a setup action",
                action.name()
            );
            let groups = action.required_permission_groups(&Map::new());
            assert!(
                !groups.is_empty() && groups.iter().all(|g| !g.is_empty()),
                "{} must require at least one non-empty permission group",
                action.name()
            );
            let schema = action.input_schema();
            assert_eq!(
                schema.get("type").and_then(Value::as_str),
                Some("object"),
                "{} must expose an object JSON schema",
                action.name()
            );
        }
        // create_incident and create_alert add a second permission group when initialState is set.
        let mut with_initial = Map::new();
        with_initial.insert("initialState".to_string(), json!("Resolved"));
        assert_eq!(
            CREATE_INCIDENT
                .required_permission_groups(&Map::new())
                .len(),
            1
        );
        assert_eq!(
            CREATE_INCIDENT
                .required_permission_groups(&with_initial)
                .len(),
            2
        );
        assert_eq!(
            CREATE_ALERT.required_permission_groups(&Map::new()).len(),
            1
        );
        assert_eq!(
            CREATE_ALERT.required_permission_groups(&with_initial).len(),
            2
        );
    }

    #[test]
    fn save_data_security_rule_schema_preserves_rule_fields() {
        let schema = SAVE_DATA_SECURITY_RULE.input_schema();
        let props = schema
            .get("properties")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for key in [
            "kind",
            "name",
            "description",
            "dataCategories",
            "subjectCountries",
            "allowedRegions",
            "nameRegexPattern",
            "descriptionRegexPattern",
            "cloudTagPattern",
            "matchLabels",
            "owners",
            "labelsToAdd",
        ] {
            assert!(
                props.contains_key(key),
                "save_data_security_rule schema missing {key}"
            );
        }
    }

    #[test]
    fn extract_scrub_attribute_key_handles_all_telemetry_locations() {
        assert_eq!(
            extract_scrub_attribute_key("logAttributes.user.email"),
            Some("user.email")
        );
        assert_eq!(
            extract_scrub_attribute_key("spanAttributes.http.route"),
            Some("http.route")
        );
        assert_eq!(
            extract_scrub_attribute_key("resourceAttributes.service.name"),
            Some("service.name")
        );
        assert_eq!(extract_scrub_attribute_key("body"), Some("body"));
        assert_eq!(extract_scrub_attribute_key("name"), Some("name"));
        assert_eq!(extract_scrub_attribute_key("   "), None);
    }

    #[tokio::test]
    async fn scrub_finding_asks_in_every_mode_covers_dashboard_saved_view_rule_slo_and_traces(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
               VALUES ($1, 1, 'Scrub Cov', $2, TRUE)"#,
        )
        .bind(project_id)
        .bind(format!("scrub-cov-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ($1, 1, $2, 'Owner', $3)"#,
        )
        .bind(user_id)
        .bind(format!("s-{}@example.test", user_id.simple()))
        .bind(format!("s-{}", user_id.simple()))
        .execute(&pool)
        .await?;

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mut props =
            InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
        props.user_tenant_access_permission.insert(
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        let ctx = SetupActionContext {
            project_id,
            props,
            service,
            pool: pool.clone(),
            language: Some("en"),
            planned: Vec::new(),
            billing_enabled: false,
            products: None,
            public_origin: None,
            plan_limits: crate::setup_actions::plan_limits::PlanLimits::default(),
            is_outside_chat: false,
            run_feed: OnCallRunFeedRelay::default(),
            code_tasks: None,
            enterprise_features: None,
        };

        // Missing or unknown finding -> fail closed to true.
        assert!(scrub_finding_asks_in_every_mode(&Map::new(), &ctx).await);
        let mut unknown = Map::new();
        unknown.insert(
            "dataStoreFindingId".to_string(),
            json!(Uuid::new_v4().to_string()),
        );
        assert!(scrub_finding_asks_in_every_mode(&unknown, &ctx).await);

        let logs_store = Uuid::new_v4();
        let traces_store = Uuid::new_v4();
        for (sid, name, kind) in [
            (logs_store, "Logs Store", "Logs"),
            (traces_store, "Traces Store", "Traces"),
        ] {
            sqlx::query(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "kind", "storeKey")
                   VALUES ($1, 1, $2, $3, $4, $3)"#,
            )
            .bind(sid)
            .bind(project_id)
            .bind(name)
            .bind(kind)
            .execute(&pool)
            .await?;
        }

        let log_finding = Uuid::new_v4();
        let trace_body_finding = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" (
                   "_id", "version", "projectId", "dataStoreId", "findingKey",
                   "dataTypeId", "location", "confidence", "isScrubbed"
               )
               VALUES ($1, 1, $2, $3, 'fk-log', 'custom-id', 'logAttributes.custom.field', 0.9, FALSE),
                      ($4, 1, $2, $5, 'fk-trace-body', 'custom-id', 'body', 0.9, FALSE)"#,
        )
        .bind(log_finding)
        .bind(project_id)
        .bind(logs_store)
        .bind(trace_body_finding)
        .bind(traces_store)
        .execute(&pool)
        .await?;

        let args_for = |id: Uuid| {
            let mut m = Map::new();
            m.insert("dataStoreFindingId".to_string(), json!(id.to_string()));
            m
        };

        // Clean Logs attribute and clean Traces body (no readers) -> false.
        assert!(!scrub_finding_asks_in_every_mode(&args_for(log_finding), &ctx).await);
        assert!(!scrub_finding_asks_in_every_mode(&args_for(trace_body_finding), &ctx).await);

        // Dashboard reading `custom.field` -> true.
        let dash_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Dashboard" ("_id", "version", "projectId", "name", "slug", "dashboardViewConfig")
               VALUES ($1, 1, $2, 'Dash', 'dash', '{"query":"custom.field"}'::jsonb)"#,
        )
        .bind(dash_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        assert!(scrub_finding_asks_in_every_mode(&args_for(log_finding), &ctx).await);
        sqlx::query(r#"UPDATE "Dashboard" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
            .bind(dash_id)
            .execute(&pool)
            .await?;

        // LogSavedView reading `custom.field` -> true.
        let sv_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "LogSavedView" ("_id", "version", "projectId", "name", "query")
               VALUES ($1, 1, $2, 'SV', '{"attr":"custom.field"}'::jsonb)"#,
        )
        .bind(sv_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        assert!(scrub_finding_asks_in_every_mode(&args_for(log_finding), &ctx).await);
        sqlx::query(r#"UPDATE "LogSavedView" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
            .bind(sv_id)
            .execute(&pool)
            .await?;

        // LogRecordingRule referencing `custom.field` -> true.
        let rr_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "LogRecordingRule" ("_id", "version", "projectId", "name", "outputMetricName", "definition")
               VALUES ($1, 1, $2, 'RR', 'out_metric', '{"filter":"custom.field"}'::jsonb)"#,
        )
        .bind(rr_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        assert!(scrub_finding_asks_in_every_mode(&args_for(log_finding), &ctx).await);
        sqlx::query(r#"UPDATE "LogRecordingRule" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
            .bind(rr_id)
            .execute(&pool)
            .await?;

        // Active Traces monitor blocks scrubbing `body` on Traces store -> true.
        let mon_status_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
               VALUES ($1, 1, $2, 'Operational', 'operational', '#16a34a', TRUE, 1)"#,
        )
        .bind(mon_status_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, 'Trace Mon', 'trace-mon', 'Traces', $3)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(mon_status_id)
        .execute(&pool)
        .await?;
        assert!(scrub_finding_asks_in_every_mode(&args_for(trace_body_finding), &ctx).await);

        Ok(())
    }
}
