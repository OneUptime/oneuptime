//! PAYG and telemetry scrub/drop/pipeline/recording/retention model validation hooks.

use async_trait::async_trait;
use ou_config::js;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, FailedStatement, HookContext, HookRegistryError, ModelHooks,
    OnCreate, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use ou_domain_core::network_alert_policy_engine::{ActiveMonitorLimitGuard, MonitorPlanCheck};
use ou_domain_core::project_defaults::most_telemetry_days;
use ou_telemetry::budget_ceiling::KeyBudgetHooks;
use ou_telemetry::log_recording_rule_definition::log_recording_rule_definition_to_store;
use ou_telemetry::retention_limits::RetentionMaximum;
use ou_telemetry::scrub_rules::{read_scrub_rule_keys, scrub_rule_key_texts};
use ou_telemetry::team_label_budget::TeamLabelBudgetHooks;
use ou_telemetry::validation::{
    validate_drop_filter, validate_log_pipeline_processor, validate_log_scrub_rule,
    validate_metric_pipeline_rule, validate_metric_pipeline_rule_filters,
    validate_metric_pipeline_rule_is_complete, validate_metric_recording_rule_output_name,
    validate_telemetry_retention_days, validate_trace_scrub_rule, DropFilterValidationCandidate,
    MetricPipelineRuleValidationCandidate, ScrubRuleValidationCandidate, TelemetryValidationError,
};
use ou_telemetry::{IngestionKeyError, PgBillingProjectAdmission};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

pub(super) fn ingestion_key_error_to_db_error(err: IngestionKeyError) -> DbError {
    match err {
        IngestionKeyError::PaymentRequired(msg) => DbError::PaymentRequired(msg),
        IngestionKeyError::ProjectBlocked(msg) => DbError::Forbidden(msg),
        IngestionKeyError::Unavailable(msg) => DbError::ServiceUnavailable(msg),
    }
}

/// Pay-as-you-go `402 PaymentRequired` CRUD gate on `TelemetryIngestionKey`
/// (`TelemetryIngestionKeyService.onBeforeCreate` / `onBeforeUpdate`).
#[derive(Debug, Clone)]
pub(super) struct TelemetryIngestionKeyPaygHooks {
    pub(super) admission: Arc<PgBillingProjectAdmission>,
}

impl TelemetryIngestionKeyPaygHooks {
    pub(super) fn new(admission: Arc<PgBillingProjectAdmission>) -> Self {
        Self { admission }
    }
}

#[async_trait]
impl ModelHooks for TelemetryIngestionKeyPaygHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if create_by.props.ignore_hooks {
            return Ok(OnCreate::new(create_by));
        }
        let project_id = create_by
            .props
            .normalized_tenant_id()
            .or_else(|| {
                create_by
                    .data
                    .get("projectId")
                    .and_then(ou_db_pg::relation_id::read)
            })
            .ok_or_else(|| {
                DbError::BadData(
                    "ProjectId required to create a telemetry ingestion key.".to_string(),
                )
            })?;
        self.admission
            .require_live(&project_id)
            .await
            .map_err(ingestion_key_error_to_db_error)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.ignore_hooks
            && update_by.data.get("isEnabled") == Some(&Value::Bool(true))
        {
            let select: Map<String, Value> = [
                ("_id".to_string(), Value::Bool(true)),
                ("projectId".to_string(), Value::Bool(true)),
            ]
            .into_iter()
            .collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let mut checked_projects: HashSet<String> = HashSet::new();
            for row in &rows {
                let project_id = row
                    .get("projectId")
                    .and_then(ou_db_pg::relation_id::read)
                    .ok_or_else(|| {
                        DbError::BadData(
                            "ProjectId required to enable a telemetry ingestion key.".to_string(),
                        )
                    })?;
                if checked_projects.insert(project_id.to_ascii_lowercase()) {
                    self.admission
                        .require_live(&project_id)
                        .await
                        .map_err(ingestion_key_error_to_db_error)?;
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Pay-as-you-go `402 PaymentRequired`, unpaid subscription, and active-monitor plan limit CRUD
/// gates on active (non-`Manual`) `Monitor` rows (`MonitorService.onBeforeCreate` /
/// `getCreateLimit` / `onBeforeUpdate` / `assertRoomForMonitorsMadeActive`).
#[derive(Debug, Clone)]
pub(super) struct MonitorPaygHooks {
    pub(super) admission: Arc<PgBillingProjectAdmission>,
    pub(super) monitor_plans: MonitorPlanCheck,
}

impl MonitorPaygHooks {
    pub(super) fn new(
        admission: Arc<PgBillingProjectAdmission>,
        monitor_plans: MonitorPlanCheck,
    ) -> Self {
        Self {
            admission,
            monitor_plans,
        }
    }

    pub(super) fn parse_project_uuid(pid: &str) -> Result<Uuid, DbError> {
        Uuid::parse_str(pid.trim()).map_err(|_| {
            DbError::BadData("Invalid project ID: a project's ID is a UUID.".to_string())
        })
    }
}

#[async_trait]
impl ModelHooks for MonitorPaygHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            let is_manual =
                create_by.data.get("monitorType").and_then(Value::as_str) == Some("Manual");
            if !is_manual {
                if let Some(pid) = create_by.props.normalized_tenant_id().or_else(|| {
                    create_by
                        .data
                        .get("projectId")
                        .and_then(ou_db_pg::relation_id::read)
                }) {
                    self.admission
                        .require_live(&pid)
                        .await
                        .map_err(ingestion_key_error_to_db_error)?;
                    if let Some(pool) = ctx.service.primary_pool() {
                        let project_uuid = Self::parse_project_uuid(&pid)?;
                        self.monitor_plans
                            .assert_create_allowed(pool, project_uuid)
                            .await?;
                    }
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if on_create.create_by.props.ignore_hooks {
            return Ok(());
        }
        let is_manual = on_create
            .create_by
            .data
            .get("monitorType")
            .and_then(Value::as_str)
            == Some("Manual");
        if is_manual {
            return Ok(());
        }
        let Some(pid) = on_create
            .create_by
            .props
            .normalized_tenant_id()
            .or_else(|| {
                on_create
                    .create_by
                    .data
                    .get("projectId")
                    .and_then(ou_db_pg::relation_id::read)
            })
        else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let project_uuid = Self::parse_project_uuid(&pid)?;
        if let Some(guard) = self
            .monitor_plans
            .lock_and_assert_room(pool, project_uuid, 1)
            .await?
        {
            on_create.carry_forward = CarryForward::new(guard);
        }
        Ok(())
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(guard) = on_create.carry_forward.take::<ActiveMonitorLimitGuard>() {
            guard.release().await;
        }
        Ok(created)
    }

    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_create: Option<&mut OnCreate>,
        _statement: FailedStatement,
    ) {
        if let Some(guard) =
            on_create.and_then(|carry| carry.carry_forward.take::<ActiveMonitorLimitGuard>())
        {
            guard.release().await;
        }
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let mut guards: Vec<ActiveMonitorLimitGuard> = Vec::new();
        if !update_by.props.ignore_hooks {
            let explicit_type: Option<String> = update_by
                .data
                .get("monitorType")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let sets_non_manual_type = explicit_type.as_deref().is_some_and(|t| t != "Manual");
            let enables_active =
                update_by.data.get("disableActiveMonitoring") == Some(&Value::Bool(false));
            let unarchives = update_by.data.get("isArchived") == Some(&Value::Bool(false));

            if sets_non_manual_type || enables_active || unarchives {
                let select: Map<String, Value> = [
                    ("_id".to_string(), Value::Bool(true)),
                    ("projectId".to_string(), Value::Bool(true)),
                    ("monitorType".to_string(), Value::Bool(true)),
                ]
                .into_iter()
                .collect();
                let rows = ctx
                    .service
                    .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                    .await?;
                let mut checked_projects: HashSet<String> = HashSet::new();
                let mut made_active_by_project: BTreeMap<Uuid, usize> = BTreeMap::new();
                for row in &rows {
                    let stored_type = row.get("monitorType").and_then(Value::as_str);
                    let effective_type = explicit_type.as_deref().or(stored_type);
                    if effective_type == Some("Manual") {
                        continue;
                    }
                    let project_id = row
                        .get("projectId")
                        .and_then(ou_db_pg::relation_id::read)
                        .ok_or_else(|| {
                            DbError::BadData("ProjectId required to enable monitoring.".to_string())
                        })?;
                    if checked_projects.insert(project_id.to_ascii_lowercase()) {
                        self.admission
                            .require_live(&project_id)
                            .await
                            .map_err(ingestion_key_error_to_db_error)?;
                    }
                    if sets_non_manual_type && stored_type == Some("Manual") {
                        let project_uuid = Self::parse_project_uuid(&project_id)?;
                        *made_active_by_project.entry(project_uuid).or_insert(0) += 1;
                    }
                }
                if !made_active_by_project.is_empty() {
                    if let Some(pool) = ctx.service.primary_pool() {
                        for (project_uuid, adding) in made_active_by_project {
                            match self
                                .monitor_plans
                                .lock_and_assert_room(pool, project_uuid, adding)
                                .await
                            {
                                Ok(Some(guard)) => guards.push(guard),
                                Ok(None) => {}
                                Err(err) => {
                                    for guard in guards {
                                        guard.release().await;
                                    }
                                    return Err(err);
                                }
                            }
                        }
                    }
                }
            }
        }
        if guards.is_empty() {
            Ok(OnUpdate::new(update_by))
        } else {
            Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(guards),
            ))
        }
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(guards) = on_update
            .carry_forward
            .take::<Vec<ActiveMonitorLimitGuard>>()
        {
            for guard in guards {
                guard.release().await;
            }
        }
        Ok(())
    }

    async fn on_update_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_update: Option<&mut OnUpdate>,
        _statement: FailedStatement,
    ) {
        if let Some(guards) =
            on_update.and_then(|carry| carry.carry_forward.take::<Vec<ActiveMonitorLimitGuard>>())
        {
            for guard in guards {
                guard.release().await;
            }
        }
    }
}

/// Resource tables carrying per-resource telemetry retention columns
/// (`retainTelemetryDataForDays` / `telemetryRetentionConfig`).
pub const TELEMETRY_RETENTION_RESOURCE_TABLES: &[&str] = &[
    "CephCluster",
    "CloudResource",
    "DatabaseServer",
    "DockerHost",
    "DockerSwarmCluster",
    "Host",
    "IoTFleet",
    "KubernetesCluster",
    "OpenStackCloud",
    "PodmanHost",
    "ProxmoxCluster",
    "RumApplication",
    "ServerlessFunction",
    "Service",
    "StorageArray",
    "VMwareVCenter",
    "XcpNgPool",
];

pub(super) fn row_opt_str<'a>(row: &'a PgRow, key: &str) -> Option<&'a str> {
    match row.get(key) {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Object(obj)) => obj.get("value").and_then(Value::as_str),
        _ => None,
    }
}

pub(super) fn row_opt_f64(row: &PgRow, key: &str) -> Option<f64> {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

pub(super) fn row_opt_i64(row: &PgRow, key: &str) -> Option<i64> {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && f.fract() == 0.0)
                .map(|f| f as i64)
        }),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

pub(super) fn merged_row(existing: &PgRow, patch: &PgRow) -> PgRow {
    let mut merged = existing.clone();
    for (k, v) in patch {
        merged.insert(k.clone(), v.clone());
    }
    merged
}

pub(super) fn validate_scrub_rule_row(row: &PgRow, is_trace: bool) -> Result<(), DbError> {
    let pattern_type = row_opt_str(row, "patternType").unwrap_or_default();
    let custom_regex = row_opt_str(row, "customRegex");
    let fields_to_scrub = row_opt_str(row, "fieldsToScrub");
    let scrub_action = row_opt_str(row, "scrubAction");
    let attribute_keys = scrub_rule_key_texts(row.get("attributeKeys"));
    let candidate = ScrubRuleValidationCandidate {
        pattern_type,
        custom_regex,
        fields_to_scrub,
        attribute_keys: &attribute_keys,
        scrub_action,
    };
    let result = if is_trace {
        validate_trace_scrub_rule(&candidate)
    } else {
        validate_log_scrub_rule(&candidate)
    };
    result.map_err(|err| DbError::BadData(err.to_string()))
}

/// The attributes a rule names are stored as a list, however they were sent: the Dashboard's form
/// sends what was typed, a key on each line (`normalizeScrubRuleKeys`).
fn keep_scrub_rule_keys_as_a_list(written: &mut PgRow) {
    let written = written.get_mut("attributeKeys");
    if let Some(keys) = written.filter(|keys| !keys.is_null()) {
        *keys = Value::from(read_scrub_rule_keys(Some(&*keys)));
    }
}

/// Save-time validation hook for `LogScrubRule` and `TraceScrubRule` (`#14435` / `#14439`).
#[derive(Debug, Clone, Copy)]
pub(super) struct TelemetryScrubRuleValidationHooks {
    pub(super) is_trace: bool,
}

#[async_trait]
impl ModelHooks for TelemetryScrubRuleValidationHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            validate_scrub_rule_row(&create_by.data, self.is_trace)?;
            keep_scrub_rule_keys_as_a_list(&mut create_by.data);
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        const FIELDS: [&str; 5] = [
            "patternType",
            "customRegex",
            "fieldsToScrub",
            "attributeKeys",
            "scrubAction",
        ];
        if !update_by.props.ignore_hooks && FIELDS.iter().any(|k| update_by.data.contains_key(*k)) {
            let select: Map<String, Value> = [
                ("_id", Value::Bool(true)),
                ("patternType", Value::Bool(true)),
                ("customRegex", Value::Bool(true)),
                ("fieldsToScrub", Value::Bool(true)),
                ("attributeKeys", Value::Bool(true)),
                ("scrubAction", Value::Bool(true)),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for row in &rows {
                let candidate = merged_row(row, &update_by.data);
                validate_scrub_rule_row(&candidate, self.is_trace)?;
            }
            keep_scrub_rule_keys_as_a_list(&mut update_by.data);
        }
        Ok(OnUpdate::new(update_by))
    }
}

pub(super) fn validate_drop_filter_row(row: &PgRow, is_trace: bool) -> Result<(), DbError> {
    let filter_query = row_opt_str(row, "filterQuery").unwrap_or_default();
    let action = row_opt_str(row, "action").unwrap_or_default();
    let sample_percentage = row_opt_f64(row, "samplePercentage");
    let candidate = DropFilterValidationCandidate {
        filter_query,
        action,
        sample_percentage,
        record_noun: if is_trace { "spans" } else { "logs" },
    };
    validate_drop_filter(&candidate).map_err(|err| DbError::BadData(err.to_string()))
}

/// Save-time validation hook for `LogDropFilter` and `TraceDropFilter` (`#14435` / `#14439`).
#[derive(Debug, Clone, Copy)]
pub(super) struct TelemetryDropFilterValidationHooks {
    pub(super) is_trace: bool,
}

#[async_trait]
impl ModelHooks for TelemetryDropFilterValidationHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            validate_drop_filter_row(&create_by.data, self.is_trace)?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        const FIELDS: [&str; 3] = ["filterQuery", "action", "samplePercentage"];
        if !update_by.props.ignore_hooks && FIELDS.iter().any(|k| update_by.data.contains_key(*k)) {
            let select: Map<String, Value> = [
                ("_id", Value::Bool(true)),
                ("filterQuery", Value::Bool(true)),
                ("action", Value::Bool(true)),
                ("samplePercentage", Value::Bool(true)),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for row in &rows {
                let candidate = merged_row(row, &update_by.data);
                validate_drop_filter_row(&candidate, self.is_trace)?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Save-time validation hook for `LogPipelineProcessor` (`#14435` / `#14439`).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct LogPipelineProcessorValidationHooks;

#[async_trait]
impl ModelHooks for LogPipelineProcessorValidationHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            let processor_type = row_opt_str(&create_by.data, "processorType").unwrap_or_default();
            validate_log_pipeline_processor(processor_type, create_by.data.get("configuration"))
                .map_err(|err| DbError::BadData(err.to_string()))?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.ignore_hooks
            && (update_by.data.contains_key("processorType")
                || update_by.data.contains_key("configuration"))
        {
            let select: Map<String, Value> = [
                ("_id", Value::Bool(true)),
                ("processorType", Value::Bool(true)),
                ("configuration", Value::Bool(true)),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for row in &rows {
                let candidate = merged_row(row, &update_by.data);
                let processor_type = row_opt_str(&candidate, "processorType").unwrap_or_default();
                validate_log_pipeline_processor(processor_type, candidate.get("configuration"))
                    .map_err(|err| DbError::BadData(err.to_string()))?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// A metric rule's row, as its checks read it.
fn metric_rule_of(row: &PgRow) -> MetricPipelineRuleValidationCandidate<'_> {
    MetricPipelineRuleValidationCandidate {
        rule_type: row_opt_str(row, "ruleType").unwrap_or_default(),
        rename_from: row_opt_str(row, "renameFromKey"),
        rename_to: row_opt_str(row, "renameToKey"),
        attribute_key: row_opt_str(row, "addAttributeKey"),
        filters: row.get("filters"),
        sample_percentage: row_opt_f64(row, "samplePercentage"),
    }
}

pub(super) fn validate_metric_pipeline_rule_row(row: &PgRow) -> Result<(), DbError> {
    validate_metric_pipeline_rule(&metric_rule_of(row))
        .map_err(|err| DbError::BadData(err.to_string()))
}

/// Refuses a change that leaves a rule without what its type acts on. One saved before that was
/// asked can still be renamed, moved and switched off.
fn validate_changed_metric_rule_is_complete(saved: &PgRow, now: &PgRow) -> Result<(), DbError> {
    let (saved, now) = (metric_rule_of(saved), metric_rule_of(now));
    let answer = validate_metric_pipeline_rule_is_complete(&now);
    if saved.rule_type == now.rule_type
        && answer == validate_metric_pipeline_rule_is_complete(&saved)
    {
        return Ok(());
    }
    answer.map_err(|err| DbError::BadData(err.to_string()))
}

/// Keeps the names and keys a save sends without the blanks around them.
fn trim_metric_rule_keys(sent: &mut PgRow) {
    for column in ["renameFromKey", "renameToKey", "addAttributeKey"] {
        if let Some(Value::String(text)) = sent.get_mut(column) {
            *text = js::trim(text).to_string();
        }
    }
}

/// The filters a create or an update sends; one that sends none is not judged on the saved ones.
fn validate_sent_metric_rule_filters(sent: &PgRow) -> Result<(), DbError> {
    validate_metric_pipeline_rule_filters(sent.get("filters"))
        .map_err(|err| DbError::BadData(err.to_string()))
}

/// Save-time validation hook for `MetricPipelineRule` (`#14435` / `#14439`).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct MetricPipelineRuleValidationHooks;

#[async_trait]
impl ModelHooks for MetricPipelineRuleValidationHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            trim_metric_rule_keys(&mut create_by.data);
            validate_sent_metric_rule_filters(&create_by.data)?;
            validate_metric_pipeline_rule_row(&create_by.data)?;
            validate_metric_pipeline_rule_is_complete(&metric_rule_of(&create_by.data))
                .map_err(|err| DbError::BadData(err.to_string()))?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        const WHAT_IT_DOES: [&str; 3] = ["ruleType", "renameToKey", "samplePercentage"];
        const WHAT_IT_ACTS_ON: [&str; 3] = ["renameFromKey", "addAttributeKey", "filters"];
        if update_by.props.ignore_hooks {
            return Ok(OnUpdate::new(update_by));
        }
        trim_metric_rule_keys(&mut update_by.data);
        validate_sent_metric_rule_filters(&update_by.data)?;
        let is_sent =
            |columns: &[&str]| columns.iter().any(|key| update_by.data.contains_key(*key));
        let is_action_sent = is_sent(&WHAT_IT_DOES);
        if is_action_sent || is_sent(&WHAT_IT_ACTS_ON) {
            let select: Map<String, Value> = ["_id"]
                .iter()
                .chain(&WHAT_IT_DOES)
                .chain(&WHAT_IT_ACTS_ON)
                .map(|column| ((*column).to_string(), Value::Bool(true)))
                .collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for row in &rows {
                let candidate = merged_row(row, &update_by.data);
                if is_action_sent {
                    validate_metric_pipeline_rule_row(&candidate)?;
                }
                validate_changed_metric_rule_is_complete(row, &candidate)?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Save-time validation hook for the `outputMetricName` of `MetricRecordingRule`,
/// `LogRecordingRule` and `TraceRecordingRule` (`#14435` / `#14439`): all three write into the
/// metric store, past the ingest that refuses OneUptime's own metric names.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct RecordingRuleValidationHooks;

#[async_trait]
impl ModelHooks for RecordingRuleValidationHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            if let Some(raw) = create_by.data.get("outputMetricName") {
                if !raw.is_null() {
                    let name = raw.as_str().unwrap_or_default();
                    let normalized = validate_metric_recording_rule_output_name(name)
                        .map_err(|err| DbError::BadData(err.to_string()))?;
                    create_by
                        .data
                        .insert("outputMetricName".to_string(), Value::String(normalized));
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.ignore_hooks {
            if let Some(raw) = update_by.data.get("outputMetricName") {
                // `assertOutputMetricNameNotCleared`: a rule always writes somewhere.
                let name = raw.as_str().unwrap_or_default();
                if name.trim().is_empty() {
                    return Err(DbError::BadData(
                        "A recording rule needs an output metric name. Enter the name of the metric it writes."
                            .to_string(),
                    ));
                }
                let normalized = validate_metric_recording_rule_output_name(name)
                    .map_err(|err| DbError::BadData(err.to_string()))?;
                update_by
                    .data
                    .insert("outputMetricName".to_string(), Value::String(normalized));
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Save-time check of a log recording rule's `definition`
/// (`LogRecordingRuleService.getDefinitionToStore`): one the dashboard's editor would refuse is
/// refused, and an accepted one is stored as the editor stores it.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct LogRecordingRuleDefinitionHooks;

#[async_trait]
impl ModelHooks for LogRecordingRuleDefinitionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            let definition =
                log_recording_rule_definition_to_store(create_by.data.get("definition"))
                    .map_err(|err| DbError::BadData(err.to_string()))?;
            create_by.data.insert("definition".to_string(), definition);
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.ignore_hooks {
            if let Some(sent) = update_by.data.get("definition") {
                let definition = log_recording_rule_definition_to_store(Some(sent))
                    .map_err(|err| DbError::BadData(err.to_string()))?;
                update_by.data.insert("definition".to_string(), definition);
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

pub(super) fn collect_retention_config_days(
    val: &Value,
    out: &mut Vec<i64>,
) -> Result<(), DbError> {
    match val {
        Value::Null => Ok(()),
        Value::Number(n) => {
            let days = n
                .as_i64()
                .or_else(|| {
                    n.as_f64()
                        .filter(|f| f.is_finite() && f.fract() == 0.0)
                        .map(|f| f as i64)
                })
                .ok_or_else(|| {
                    DbError::BadData("Telemetry retention days must be a whole number.".to_string())
                })?;
            out.push(days);
            Ok(())
        }
        Value::Object(map) => {
            for child in map.values() {
                collect_retention_config_days(child, out)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The most days this project may keep telemetry; none is no limit, as for the server's own
/// writes. A maximum that cannot be read is an error.
pub(super) async fn retention_maximum_of(
    ctx: HookContext<'_>,
    project_id: Option<&str>,
    is_root: bool,
) -> Result<Option<RetentionMaximum>, DbError> {
    if is_root {
        return Ok(None);
    }
    let server = most_telemetry_days(ctx.service, "GlobalConfig", Map::new()).await?;
    let own = match project_id {
        Some(id) => {
            let project = Map::from_iter([("_id".to_string(), Value::String(id.to_string()))]);
            most_telemetry_days(ctx.service, "Project", project).await?
        }
        None => None,
    };
    Ok(RetentionMaximum::of(own, server))
}

/// Refuses days a resource may not keep its telemetry for. 0 stands for no days of its own, as
/// an empty value does: whoever reads the days takes it so, and the released versions save it.
pub(super) fn validate_resource_retention_patch(
    data: &PgRow,
    maximum: Option<RetentionMaximum>,
) -> Result<(), DbError> {
    let refused = |why: TelemetryValidationError| DbError::BadData(why.to_string());
    let in_range = |days: i64| match days {
        0 => Ok(()),
        _ => validate_telemetry_retention_days(days, None, None).map_err(refused),
    };
    if let Some(raw) = data.get("retainTelemetryDataForDays") {
        if !raw.is_null() {
            let days = row_opt_i64(data, "retainTelemetryDataForDays").ok_or_else(|| {
                DbError::BadData(
                    "retainTelemetryDataForDays must be a whole number of days.".to_string(),
                )
            })?;
            in_range(days)?;
            if let Some(maximum) = maximum {
                maximum
                    .check(days as f64, "Telemetry Retention (Days)")
                    .map_err(refused)?;
            }
        }
    }
    if let Some(cfg) = data.get("telemetryRetentionConfig") {
        if !cfg.is_null() {
            let mut days_list = Vec::new();
            collect_retention_config_days(cfg, &mut days_list)?;
            for days in days_list {
                in_range(days)?;
            }
            if let Some(maximum) = maximum {
                maximum.check_config(cfg).map_err(refused)?;
            }
        }
    }
    Ok(())
}

/// Save-time validation hook for resource telemetry retention overrides
/// (`retainTelemetryDataForDays` and `telemetryRetentionConfig`, `#14435` / `#14439`).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct TelemetryRetentionValidationHooks;

#[async_trait]
impl ModelHooks for TelemetryRetentionValidationHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks
            && (create_by.data.contains_key("retainTelemetryDataForDays")
                || create_by.data.contains_key("telemetryRetentionConfig"))
        {
            let project_id = create_by.props.normalized_tenant_id().or_else(|| {
                create_by
                    .data
                    .get("projectId")
                    .and_then(ou_db_pg::relation_id::read)
            });
            let is_root = create_by.props.is_root;
            let maximum = retention_maximum_of(ctx, project_id.as_deref(), is_root).await?;
            validate_resource_retention_patch(&create_by.data, maximum)?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.ignore_hooks
            && (update_by.data.contains_key("retainTelemetryDataForDays")
                || update_by.data.contains_key("telemetryRetentionConfig"))
        {
            let tenant_pid = update_by.props.normalized_tenant_id();
            if let Some(pid) = tenant_pid {
                let is_root = update_by.props.is_root;
                let maximum = retention_maximum_of(ctx, Some(pid.as_str()), is_root).await?;
                validate_resource_retention_patch(&update_by.data, maximum)?;
            } else if update_by.props.is_root {
                validate_resource_retention_patch(&update_by.data, None)?;
            } else {
                let select: Map<String, Value> = [
                    ("_id".to_string(), Value::Bool(true)),
                    ("projectId".to_string(), Value::Bool(true)),
                ]
                .into_iter()
                .collect();
                let rows = ctx
                    .service
                    .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                    .await?;
                let mut checked_projects: HashSet<String> = HashSet::new();
                for row in &rows {
                    let pid = row.get("projectId").and_then(ou_db_pg::relation_id::read);
                    let key = pid.as_deref().unwrap_or_default().to_ascii_lowercase();
                    if checked_projects.insert(key) {
                        let maximum = retention_maximum_of(ctx, pid.as_deref(), false).await?;
                        validate_resource_retention_patch(&update_by.data, maximum)?;
                    }
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Registers save-time telemetry rule, filter, processor, recording rule, and
/// resource retention validation hooks via `register_additional` (`#14435` / `#14439`).
pub fn register_telemetry_validation_hooks(
    registry: &mut PgHookRegistry,
    pool: Option<PgPool>,
) -> Result<(), HookRegistryError> {
    registry.register_additional(
        "TelemetryIngestionTeamLabelBudget",
        Arc::new(TeamLabelBudgetHooks::new(pool)),
    )?;
    registry.register_additional("TelemetryIngestionKey", Arc::new(KeyBudgetHooks))?;
    registry.register_additional(
        "LogScrubRule",
        Arc::new(TelemetryScrubRuleValidationHooks { is_trace: false }),
    )?;
    registry.register_additional(
        "TraceScrubRule",
        Arc::new(TelemetryScrubRuleValidationHooks { is_trace: true }),
    )?;
    registry.register_additional(
        "LogDropFilter",
        Arc::new(TelemetryDropFilterValidationHooks { is_trace: false }),
    )?;
    registry.register_additional(
        "TraceDropFilter",
        Arc::new(TelemetryDropFilterValidationHooks { is_trace: true }),
    )?;
    registry.register_additional(
        "LogPipelineProcessor",
        Arc::new(LogPipelineProcessorValidationHooks),
    )?;
    registry.register_additional(
        "MetricPipelineRule",
        Arc::new(MetricPipelineRuleValidationHooks),
    )?;
    registry.register_additional(
        "LogRecordingRule",
        Arc::new(LogRecordingRuleDefinitionHooks),
    )?;
    for table in [
        "MetricRecordingRule",
        "LogRecordingRule",
        "TraceRecordingRule",
    ] {
        registry.register_additional(table, Arc::new(RecordingRuleValidationHooks))?;
    }
    let retention_hooks: Arc<dyn ModelHooks> = Arc::new(TelemetryRetentionValidationHooks);
    for table in TELEMETRY_RETENTION_RESOURCE_TABLES {
        registry.register_additional(table, Arc::clone(&retention_hooks))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hook_helpers_cover_error_mapping_uuid_parsing_and_value_coercion() {
        assert!(matches!(
            ingestion_key_error_to_db_error(IngestionKeyError::PaymentRequired("pay".into())),
            DbError::PaymentRequired(_)
        ));
        assert!(matches!(
            ingestion_key_error_to_db_error(IngestionKeyError::ProjectBlocked("blk".into())),
            DbError::Forbidden(_)
        ));
        assert!(matches!(
            ingestion_key_error_to_db_error(IngestionKeyError::Unavailable("down".into())),
            DbError::ServiceUnavailable(_)
        ));
        assert!(matches!(
            MonitorPaygHooks::parse_project_uuid("not-a-uuid"),
            Err(DbError::BadData(_))
        ));
        assert!(MonitorPaygHooks::parse_project_uuid(&Uuid::new_v4().to_string()).is_ok());

        let mut row = Map::new();
        row.insert("wrapped".into(), json!({ "value": "env" }));
        row.insert("num_str".into(), json!(" 42.5 "));
        row.insert("int_float".into(), json!(12.0));
        row.insert("frac_float".into(), json!(12.5));
        row.insert("int_str".into(), json!("99"));
        row.insert("bool_val".into(), json!(true));
        assert_eq!(row_opt_str(&row, "wrapped"), Some("env"));
        assert_eq!(row_opt_str(&row, "bool_val"), None);
        assert_eq!(row_opt_f64(&row, "num_str"), Some(42.5));
        assert_eq!(row_opt_f64(&row, "bool_val"), None);
        assert_eq!(row_opt_i64(&row, "int_float"), Some(12));
        assert_eq!(row_opt_i64(&row, "frac_float"), None);
        assert_eq!(row_opt_i64(&row, "int_str"), Some(99));
        assert_eq!(row_opt_i64(&row, "bool_val"), None);
    }
}
