//! Model hooks implementing server-side defaults, generated fields, and
//! invariants matching Node's `DatabaseService` subclasses for:
//!
//! - `Domain` (`DomainService`)
//! - `Monitor` (`MonitorService`: default operational status, secret keys, `monitorSteps` IDs, probe attachment, its channels' follow-up job, "Monitor Created" and "Monitor Updated")
//! - `ScheduledMaintenance` (`ScheduledMaintenanceService`: scheduled state, atomic counter/prefix, initial timeline row)
//! - `ServiceLevelObjective` (`ServiceLevelObjectiveService`: downtime statuses, numeric coercion, `nextEvaluationAt`, 3 recommended burn-rate rules)
//! - `MonitorSecret` (`MonitorSecretService`: `monitorAccess` validation and unused list clearing)
//! - `Probe` (`ProbeService`: default `key` and `probeVersion`)
//! - `TelemetryIngestionKey` (`TelemetryIngestionKeyService`: default `secretKey`, `keyType`, `allowedOrigins`, update guards)
//! - `OnCallDutyPolicyScheduleLayer` (`OnCallDutyPolicyScheduleLayerService`: default `rotation`, `restrictionTimes`, append `order`)
//! - `OnCallDutyPolicyScheduleLayerUser`, `StatusPageGroup`, `StatusPageResource` (append `order` on create)
//! - `IncidentCustomField` (`IncidentCustomFieldService`: unique `variableKey` generation + immutability)
//! - `WorkspaceNotificationRule` (`WorkspaceNotificationRuleService`: default `updatesToPost` for On-Call rules, and whether it can post at all)

mod domain_monitor_maint;
mod lists_fields_domains;
pub(crate) mod monitor_lifecycle_helpers;
mod oncall_schedule_layers;
mod probe_hooks;
mod slo_secrets_keys;
mod status_page_event_types;
mod status_page_group_subscribers;
mod status_page_reports;
mod status_page_users;
mod subscriber_contacts;
mod subscriber_notifications;
mod subscribers_roles;
mod subscribers_told_again;
#[cfg(test)]
mod tests;
mod workspace_rule_updates;
mod written_with_monitor;

pub use domain_monitor_maint::*;
pub use lists_fields_domains::*;
pub use monitor_lifecycle_helpers::telemetry_next_run_at;
pub use oncall_schedule_layers::*;
pub use probe_hooks::*;
pub use slo_secrets_keys::*;
pub use status_page_event_types::*;
pub(crate) use status_page_group_subscribers::GroupSubscribersHooks;
pub use status_page_users::*;
pub use subscriber_contacts::*;
pub use subscriber_notifications::*;
pub use subscribers_roles::*;
pub use subscribers_told_again::*;

pub(super) use crate::archivable_value_guard::same_text;
pub(super) use crate::cache_generations::{bump_cache_generations, DEFAULT_GENERATION_TTL};
pub(super) use crate::cloud_cost_report::holds_any_of;
pub(super) use crate::deps::HookCache;
pub(super) use crate::edit_entries::select_to_tell;
pub(super) use crate::js;
pub(super) use crate::monitor_probe::is_probable_monitor;
pub(super) use crate::owed_lines::OwedLines;
pub(super) use crate::owner_picks::{check_owners_picked_on_create, OwnerPicks};
pub(super) use crate::private_user_invitations::{
    InvitationCarry, InvitationDecision, PrivateUserInvitation, PrivateUserInvitationsRelay,
    PrivateUserResource,
};
pub(super) use crate::project_plan::{ProjectPlan, WHO_MAY_TURN_IT_ON};
pub(super) use crate::record_entries::RecordFeeds;
pub(super) use crate::record_follow_up;
pub(super) use crate::resource_rules::{apply_rules_to_new_resource, ruled_resource};
pub(super) use crate::service_references::{check_create_for_table, table_named};
pub(super) use crate::subscriber_messages::StatusPageSubscriberMessagesRelay;
pub(super) use crate::webhook_addresses::WebhookAddresses;
pub(super) use async_trait::async_trait;
pub(super) use chrono::{
    DateTime, Datelike, Duration as ChronoDuration, NaiveDate, NaiveDateTime, SecondsFormat,
    TimeZone, Utc,
};
pub(super) use ou_crypto::{generate_password_salt, legacy_hash_bare};
pub(super) use ou_db_pg::hooks::create_limit::ProjectCountLimit;
pub(super) use ou_db_pg::metadata::find_table;
pub(super) use ou_db_pg::query::validate_uuid;
pub(super) use ou_db_pg::relation_id;
pub(super) use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
pub(super) use ou_db_pg::{
    describe_references, refusal_message, resolve_reference_ids,
    validate_references_belong_to_project, CarryForward, CreateBy, DbError, DeleteBy,
    FailedStatement, HookContext, HookRegistryError, InteractionProps, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgHookRegistry, PgRow, PlanType, ProjectScopedReference, UpdateBy,
};
pub(super) use ou_security::subscriber_messages::{phone_line, webhook_address};
pub(super) use serde_json::{json, Map, Number, Value};
pub(super) use sqlx::PgPool;
pub(super) use std::collections::{HashMap, HashSet};
pub(super) use std::sync::Arc;
pub(super) use url::Url;
pub(super) use uuid::Uuid;

pub(super) const LIMIT_PER_PROJECT: u32 = 10_000;

pub(super) fn root_props() -> InteractionProps {
    InteractionProps::root()
}

pub(super) fn parse_timestamp(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = match value? {
        Value::String(s) => s.as_str(),
        Value::Object(obj)
            if matches!(
                obj.get("_type").and_then(Value::as_str),
                Some("Date" | "DateTime")
            ) =>
        {
            obj.get("value")?.as_str()?
        }
        _ => return None,
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
    ]
    .iter()
    .find_map(|fmt| NaiveDateTime::parse_from_str(trimmed, fmt).ok())
    .or_else(|| {
        NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
            .ok()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
    })
    .map(|dt| dt.and_utc())
}

pub(super) fn project_id_of(data: &PgRow, props: &InteractionProps) -> Option<String> {
    data.get("projectId")
        .and_then(ou_db_pg::relation_id::read)
        .or_else(|| props.normalized_tenant_id())
}

pub(super) fn is_missing_str(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        Some(Value::Object(obj)) => obj
            .get("value")
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty()),
        _ => false,
    }
}

pub(super) fn extract_str(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        _ => None,
    }
}
