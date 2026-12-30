//! The model hooks of the platform's security, data, and SLO tables: each table's writes
//! through `PgService` store, refuse, queue and record what Node's service of it does.
//!
//! - `SecurityBlock` (`SecurityBlockService`): [`security_block`], with real PostgreSQL
//!   protection & destination lookup ([`security_block_targets`]), the blocklist's rules
//!   ([`security_block_rules`], [`security_block_indicator`], [`network_address_block`]), its
//!   case timeline lines ([`security_block_timeline`], [`security_case_feed`],
//!   [`security_case_step_checks`]) and its reconciles ([`security_blocklist_jobs`]).
//! - `SecurityAutomaticResponsePolicy` (`SecurityAutomaticResponsePolicyService`):
//!   [`security_automatic_response_policy`].
//! - `SecurityCase` (`SecurityCaseService`): [`security_case`].
//! - `DataCheck` (`DataCheckService`'s create and update): [`data_check`].
//! - `DetectionRule` (`DetectionRuleService`): [`detection_rule`].
//! - `DetectionRuleException` (`DetectionRuleExceptionService`): [`detection_rule_exception`].
//! - `SecurityLogSource` (`SecurityLogSourceService`): [`security_log_source`].
//! - `SecurityTelemetrySource` (`SecurityTelemetrySourceService`): [`security_telemetry_source`].
//! - `SecurityCaseNote`, `SecurityCaseTask`, `SecurityCaseEvidence`: [`security_case_note`],
//!   [`security_case_task`], [`security_case_evidence`], their changes on the case's timeline
//!   ([`security_case_lines`]).
//! - `SecurityCasePullRequest` and `DataSecurityIssuePullRequest`: [`security_case_pull_request`]
//!   and [`data_security_issue_pull_request`], a pull request linked to a case or to a Data
//!   Security issue as its fix, read through its repository (`ou_code_host::linked_pull_requests`)
//!   by what both share ([`pull_request_links`]).
//! - `SecurityEntityCriticality`, `SecurityProtectedEntity`: [`security_entity_criticality`],
//!   [`security_protected_entity`].
//! - `SecurityBlockEnforcement` (its read): [`security_block_enforcement`].
//! - `DataSource`, `DataObservabilitySetting`, `DataSecuritySetting`, `DataBiConnection`,
//!   `DataSecurityCheckSetting`, `DataSecurityResidencyRule`: [`data_source`],
//!   [`data_observability_setting`], [`data_security_setting`], [`data_bi_connection`],
//!   [`data_security_check_setting`], [`data_security_residency_rule`], queueing Data
//!   Security's work as Node does ([`data_security_jobs`]).
//! - `DataProduct`, `DataIssueReport`, `DataStoreFinding`: [`data_product`],
//!   [`data_issue_report`], [`data_store_finding`].
//! - `DataSecurityCustomDataType`: [`data_security_custom_data_type`], its pattern held to what
//!   the linear matcher runs ([`ou_model_hooks::linear_pattern`]).
//! - `DataSecurityComplianceSetting`: [`data_security_compliance_setting`], against the
//!   frameworks' catalog ([`compliance_catalog`]).
//! - `DataAsset` and `DataStore`: [`data_asset`], [`data_store`], their labels and owners given
//!   by the project's rules through the shared engine (`ou_model_hooks::resource_rules`), and a
//!   probe's stores made due at once ([`probe_stores`]).
//! - `CloudConnection`: a change that lets its stores' content be scanned makes them due, as one
//!   of a store or of the project's settings does (`content_scans_due`).
//! - `DataSecurityIssue`: [`data_security_issue`].
//! - `SecurityEventDestination`, `SecurityEventConnection`: [`security_event_destination`],
//!   [`security_event_connection`], the addresses their forms name held to what the server may
//!   reach ([`egress`]).
//! - `SecurityUserErasureRequest`, `SecurityBlocklistFeed`: [`security_record_hooks`].
//! - `SecurityBlockCloudWaf` (`SecurityBlockCloudWafService`): [`security_block_cloud_waf`].
//! - `SecurityHunt` (`SecurityHuntService`): [`security_hunt`].
//! - `ThreatIntelFeed` (`ThreatIntelFeedService`): [`threat_intel_feed`].
//! - `SecurityWatchlist` (`SecurityWatchlistService`): [`security_watchlist`].
//! - `SecurityWatchlistItem` (`SecurityWatchlistItemService`): [`security_watchlist_item`].
//! - `ServiceLevelObjective`, `ServiceLevelObjectiveBurnRateRule`,
//!   `ServiceLevelObjectiveErrorBudgetPolicyTier`: [`slo_hooks`], and what an SLO's feed hears of
//!   the first two's changes: [`slo_history_hooks`].

pub mod common;
pub mod compliance_catalog;
mod content_scans_due;
pub mod data_asset;
pub mod data_bi_connection;
pub mod data_check;
pub mod data_issue_report;
pub mod data_observability_setting;
pub mod data_product;
mod data_rows;
pub mod data_security_check_setting;
pub mod data_security_compliance_setting;
pub mod data_security_custom_data_type;
pub mod data_security_issue;
pub mod data_security_issue_pull_request;
pub mod data_security_jobs;
pub mod data_security_residency_rule;
pub mod data_security_setting;
pub mod data_source;
pub mod data_store;
pub mod data_store_finding;
pub mod detection_rule;
pub mod detection_rule_exception;
pub mod egress;
pub mod network_address_block;
pub mod probe_stores;
pub mod pull_request_links;
pub mod security_automatic_response_policy;
pub mod security_block;
pub mod security_block_cloud_waf;
pub mod security_block_enforcement;
pub mod security_block_indicator;
pub mod security_block_rules;
pub mod security_block_targets;
pub mod security_block_timeline;
pub mod security_blocklist_jobs;
pub mod security_case;
pub mod security_case_evidence;
pub mod security_case_feed;
pub mod security_case_lines;
pub mod security_case_note;
pub mod security_case_pull_request;
pub mod security_case_step_checks;
pub mod security_case_task;
pub mod security_entity_criticality;
pub mod security_event_connection;
pub mod security_event_destination;
pub mod security_hunt;
pub mod security_log_source;
pub mod security_protected_entity;
pub mod security_record_hooks;
pub mod security_telemetry_source;
pub mod security_watchlist;
pub mod security_watchlist_item;
mod slo_history_hooks;
pub mod slo_hooks;
pub mod slo_left_open;
pub mod threat_intel_feed;

pub use common::SecurityDataHookDeps;

use crate::data_observability::set_up_on_save::{RecordKind, SetUpOnSaveHooks};
use content_scans_due::ConnectionScansDueHooks;
use data_asset::DataAssetHooks;
use data_bi_connection::DataBiConnectionHooks;
use data_check::DataCheckHooks;
use data_issue_report::DataIssueReportHooks;
use data_observability_setting::DataObservabilitySettingHooks;
use data_product::DataProductHooks;
use data_security_check_setting::DataSecurityCheckSettingHooks;
use data_security_compliance_setting::DataSecurityComplianceSettingHooks;
use data_security_custom_data_type::DataSecurityCustomDataTypeHooks;
use data_security_issue::DataSecurityIssueHooks;
use data_security_issue_pull_request::DataSecurityIssuePullRequestHooks;
use data_security_residency_rule::DataSecurityResidencyRuleHooks;
use data_security_setting::DataSecuritySettingHooks;
use data_source::DataSourceHooks;
use data_store::DataStoreHooks;
use data_store_finding::DataStoreFindingHooks;
use detection_rule::DetectionRuleHooks;
use detection_rule_exception::DetectionRuleExceptionHooks;
use ou_cache::redis_semaphore::Semaphore;
use ou_db_pg::{HookRegistryError, PgHookRegistry};
use security_automatic_response_policy::SecurityAutomaticResponsePolicyHooks;
use security_block::SecurityBlockHooks;
use security_block_cloud_waf::SecurityBlockCloudWafHooks;
use security_block_enforcement::SecurityBlockEnforcementHooks;
use security_block_targets::PgBlockTargets;
use security_case::SecurityCaseHooks;
use security_case_evidence::SecurityCaseEvidenceHooks;
use security_case_note::SecurityCaseNoteHooks;
use security_case_pull_request::SecurityCasePullRequestHooks;
use security_case_task::SecurityCaseTaskHooks;
use security_entity_criticality::SecurityEntityCriticalityHooks;
use security_event_connection::SecurityEventConnectionHooks;
use security_event_destination::SecurityEventDestinationHooks;
use security_hunt::SecurityHuntHooks;
use security_log_source::SecurityLogSourceHooks;
use security_protected_entity::SecurityProtectedEntityHooks;
use security_record_hooks::{SecurityBlocklistFeedHooks, SecurityUserErasureRequestHooks};
use security_telemetry_source::SecurityTelemetrySourceHooks;
use security_watchlist::SecurityWatchlistHooks;
use security_watchlist_item::SecurityWatchlistItemHooks;
use slo_history_hooks::{BurnRateRuleHistoryHooks, SloHistoryHooks};
use slo_hooks::{
    SloBurnRateRuleHooks, SloErrorBudgetPolicyTierHooks, SloValidationAndCleanupHooks,
};
use std::sync::Arc;
use threat_intel_feed::ThreatIntelFeedHooks;

/// Registers the hooks of the platform's security, data, and SLO tables into `registry`,
/// reaching `deps`.
pub fn register_model_hooks(
    registry: &mut PgHookRegistry,
    deps: &SecurityDataHookDeps,
) -> Result<(), HookRegistryError> {
    let targets = Arc::new(PgBlockTargets::new(deps.clone()));
    let block = SecurityBlockHooks::new(deps.clone(), targets);
    registry.register("SecurityBlock", Arc::new(block))?;
    registry.register("DetectionRule", Arc::new(DetectionRuleHooks))?;
    registry.register(
        "DetectionRuleException",
        Arc::new(DetectionRuleExceptionHooks),
    )?;
    registry.register("SecurityLogSource", Arc::new(SecurityLogSourceHooks))?;
    registry.register(
        "SecurityTelemetrySource",
        Arc::new(SecurityTelemetrySourceHooks),
    )?;
    registry.register("SecurityCaseNote", Arc::new(SecurityCaseNoteHooks))?;
    registry.register(
        "SecurityCaseTask",
        Arc::new(SecurityCaseTaskHooks::new(deps.clone())),
    )?;
    registry.register(
        "SecurityCaseEvidence",
        Arc::new(SecurityCaseEvidenceHooks::new(deps.clone())),
    )?;
    registry.register(
        "SecurityCasePullRequest",
        Arc::new(SecurityCasePullRequestHooks::new(deps.clone())),
    )?;
    registry.register(
        "DataSecurityIssuePullRequest",
        Arc::new(DataSecurityIssuePullRequestHooks::new(deps.clone())),
    )?;
    registry.register(
        "SecurityEntityCriticality",
        Arc::new(SecurityEntityCriticalityHooks::new(deps.clone())),
    )?;
    registry.register(
        "SecurityProtectedEntity",
        Arc::new(SecurityProtectedEntityHooks),
    )?;
    registry.register(
        "SecurityBlockEnforcement",
        Arc::new(SecurityBlockEnforcementHooks::new(deps.clone())),
    )?;
    registry.register(
        "SecurityAutomaticResponsePolicy",
        Arc::new(SecurityAutomaticResponsePolicyHooks),
    )?;
    registry.register(
        "SecurityEventDestination",
        Arc::new(SecurityEventDestinationHooks::default()),
    )?;
    registry.register(
        "SecurityEventConnection",
        Arc::new(SecurityEventConnectionHooks::new(deps.clone())),
    )?;
    registry.register("ThreatIntelFeed", Arc::new(ThreatIntelFeedHooks::default()))?;
    registry.register_additional("SecurityWatchlist", Arc::new(SecurityWatchlistHooks))?;
    registry.register_additional(
        "SecurityWatchlistItem",
        Arc::new(SecurityWatchlistItemHooks),
    )?;
    registry.register_additional(
        "SecurityCase",
        Arc::new(SecurityCaseHooks::new(deps.clone())),
    )?;
    registry.register_additional(
        "SecurityUserErasureRequest",
        Arc::new(SecurityUserErasureRequestHooks),
    )?;
    registry.register_additional("DataStore", Arc::new(DataStoreHooks::new(deps.clone())))?;
    registry.register_additional("CloudConnection", Arc::new(ConnectionScansDueHooks))?;
    registry.register_additional(
        "DataSecurityIssue",
        Arc::new(DataSecurityIssueHooks::new(deps.clone())),
    )?;
    registry.register_additional("DataCheck", Arc::new(DataCheckHooks::new(deps.clone())))?;
    registry.register_additional("DataSource", Arc::new(DataSourceHooks))?;
    registry.register_additional(
        "DataObservabilitySetting",
        Arc::new(DataObservabilitySettingHooks),
    )?;
    registry.register_additional(
        "DataSecuritySetting",
        Arc::new(DataSecuritySettingHooks::new(deps.clone())),
    )?;
    registry.register_additional("DataBiConnection", Arc::new(DataBiConnectionHooks))?;
    registry.register_additional(
        "DataSecurityCheckSetting",
        Arc::new(DataSecurityCheckSettingHooks::new(deps.clone())),
    )?;
    registry.register_additional(
        "DataSecurityResidencyRule",
        Arc::new(DataSecurityResidencyRuleHooks::new(deps.clone())),
    )?;
    registry.register_additional("DataProduct", Arc::new(DataProductHooks))?;
    registry.register_additional(
        "DataIssueReport",
        Arc::new(DataIssueReportHooks::new(deps.clone())),
    )?;
    registry.register_additional(
        "DataStoreFinding",
        Arc::new(DataStoreFindingHooks::new(deps.clone())),
    )?;
    registry.register_additional(
        "DataSecurityCustomDataType",
        Arc::new(DataSecurityCustomDataTypeHooks::new(deps.clone())),
    )?;
    registry.register_additional(
        "DataSecurityComplianceSetting",
        Arc::new(DataSecurityComplianceSettingHooks::new(deps.clone())),
    )?;
    registry.register_additional("DataAsset", Arc::new(DataAssetHooks::new(deps.clone())))?;
    registry.register_additional(
        "SecurityBlocklistFeed",
        Arc::new(SecurityBlocklistFeedHooks::new(deps.clone())),
    )?;
    registry.register_additional(
        "SecurityBlockCloudWaf",
        Arc::new(SecurityBlockCloudWafHooks::new(deps.clone())),
    )?;
    registry.register_additional("SecurityHunt", Arc::new(SecurityHuntHooks))?;
    // What a change is comes first in the feed, and then what it closes.
    registry.register_additional(
        "ServiceLevelObjective",
        Arc::new(SloHistoryHooks::new(deps.dashboard_url.clone())),
    )?;
    registry.register_additional(
        "ServiceLevelObjective",
        Arc::new(SloValidationAndCleanupHooks::new(deps.clone())),
    )?;
    registry.register_additional(
        "ServiceLevelObjectiveBurnRateRule",
        Arc::new(BurnRateRuleHistoryHooks::new(deps.dashboard_url.clone())),
    )?;
    registry.register_additional(
        "ServiceLevelObjectiveBurnRateRule",
        Arc::new(SloBurnRateRuleHooks::new(deps.clone())),
    )?;
    registry.register_additional(
        "ServiceLevelObjectiveErrorBudgetPolicyTier",
        Arc::new(SloErrorBudgetPolicyTierHooks::new(deps.clone())),
    )?;
    // After the hooks above, which judge the record and bring what else hangs on it in step.
    let valkey = deps.cache.as_deref().and_then(|cache| cache.as_valkey());
    let turns = Semaphore::from_backend(valkey);
    for (table, kind) in [
        ("DataCheck", RecordKind::Check),
        ("DataReconciliation", RecordKind::Reconciliation),
        ("DataProduct", RecordKind::DataProduct),
        ("DataBiConnection", RecordKind::BiTool),
    ] {
        let hooks = SetUpOnSaveHooks::new(kind, deps.postgres.clone(), turns.clone());
        registry.register_additional(table, Arc::new(hooks))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::data_security::kinds::{DATA_STORE_KINDS, DECLARED_KINDS};
    use crate::detection_rule_exceptions::EXCEPTION_ENTITY_TYPES;
    use crate::security_entity_risk::score::{DETECTION_SOURCES, RISK_ENTITY_TYPES};
    use crate::security_hunts::hunt::SECURITY_HUNT_TIME_RANGES;
    use crate::security_protected_entities::PROTECTED_ENTITY_TYPES;
    use ou_schema_ir::{find_pg_table, PgColumnDescriptor};

    /// A column as the API reference, the Terraform provider and the MCP server read it.
    fn field(table: &str, column: &str) -> Option<&'static PgColumnDescriptor> {
        find_pg_table(table).and_then(|table| table.find_column(column))
    }

    #[test]
    fn the_reference_names_the_words_the_server_takes() {
        for (table, column, takes) in [
            (
                "SecurityProtectedEntity",
                "entityType",
                PROTECTED_ENTITY_TYPES.to_vec(),
            ),
            (
                "DetectionRuleException",
                "entityType",
                EXCEPTION_ENTITY_TYPES.to_vec(),
            ),
            (
                "SecurityEntityCriticality",
                "entityType",
                RISK_ENTITY_TYPES.to_vec(),
            ),
            (
                "SecurityWatchlist",
                "entityType",
                super::security_watchlist::ENTITY_TYPES.to_vec(),
            ),
            (
                "SecurityHunt",
                "timeRange",
                SECURITY_HUNT_TIME_RANGES.map(|(range, _)| range).to_vec(),
            ),
            (
                "SecurityPlaybook",
                "detectionSource",
                DETECTION_SOURCES.to_vec(),
            ),
            (
                "DataStore",
                "kind",
                DATA_STORE_KINDS.iter().map(|info| info.kind).collect(),
            ),
        ] {
            let named = field(table, column).map(PgColumnDescriptor::values_it_takes);
            assert_eq!(named, Some(takes.as_slice()), "{table}.{column}");
        }
    }

    /// OneUptime adds some kinds of store itself: the list holds them, a create refuses them.
    #[test]
    fn the_reference_says_which_data_stores_nobody_adds() {
        let [others @ .., last] = &DECLARED_KINDS;
        let says = format!(
            "A create takes every kind but {} and {last}:",
            others.join(", ")
        );
        let said = field("DataStore", "kind").and_then(|kind| kind.description);
        assert!(said.is_some_and(|said| said.contains(&says)), "{said:?}");
    }
}
