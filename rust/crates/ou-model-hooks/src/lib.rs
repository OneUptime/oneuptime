//! The hooks of the models no domain crate owns (`ou-model-hooks`): what Node's
//! `DatabaseService` subclasses for them override, run by `PgService` where Node runs it.
//!
//! [`register_model_hooks`] registers every one of them; the server calls it, as it calls
//! each crate's, into the one `PgHookRegistry` it hands every `PgService`. It also registers
//! the hooks of Node's generic base classes under the tables of the services that extend them
//! (`PgHookRegistry::register_base`), so they run beneath whatever hooks each table's own
//! crate registers.
//!
//! What every crate's hooks may use beside the service, the app's pool, its Valkey, where its
//! dashboard is and where access changes are announced, is a [`ModelHookDeps`] the app builds
//! once and hands to each crate's `register_model_hooks`.

pub mod account_addresses;
pub mod account_writes;
pub mod activation_milestones;
mod added_by_hand;
pub mod alert_episode_feed;
pub mod alert_feed;
pub mod api_key;
pub mod api_key_permission;
pub mod archivable_value_guard;
mod archive_decision;
pub mod audit_log_export;
pub mod backup_setting;
pub mod budgets;
pub mod cache_generations;
mod call_sms_providers;
pub mod card_facts;
pub mod cloud_account;
pub mod cloud_cost_report;
pub mod code_repository;
pub mod column_value;
pub mod column_writers;
pub mod common;
pub mod connections;
pub mod created_entries;
pub mod cron;
pub mod custom_fields;
pub mod custom_role_sync;
pub mod dashboard;
pub mod dashboard_playlist;
pub mod dashboard_widget_sorts;
pub mod data_alert;
pub mod data_alert_cause;
pub mod defaults;
pub mod deps;
pub mod discovered_names;
pub mod edit_entries;
pub mod email_rollup;
mod entry_text;
pub mod entry_words;
pub mod episode_members;
pub mod feed;
pub mod feed_posts;
pub mod form;
pub mod global_config;
pub mod host_log_sessions;
mod hours_columns;
pub mod incident_episode_feed;
pub mod incident_feed;
pub mod incoming_calls;
pub mod incoming_request_keys;
mod infrastructure_binding;
pub mod js;
pub mod label_and_owner_rules;
pub mod label_deletes;
pub mod latest_incoming_request;
pub mod line_items;
pub mod linear_pattern;
pub mod llm_costs;
pub mod managed_devices;
pub mod metric_name;
pub mod metric_type;
pub mod monitor_fingerprint;
pub mod monitor_of_template;
pub mod monitor_owner_feeds;
pub mod monitor_probe;
pub mod monitor_rules;
pub mod monitor_steps;
pub mod monitor_steps_identity;
pub mod monitor_template_change;
pub mod monitoring_interval;
pub mod network_device_owners;
pub mod network_device_status;
pub mod note_entries;
pub mod off_hours;
pub mod on_call_now;
mod openstack_alert_links;
pub mod openstack_notice_deliveries;
pub mod openstack_scoped_rules;
pub mod owed_lines;
pub mod owner_feeds;
pub mod owner_lines;
pub mod owner_picks;
pub mod packet_capture;
pub mod private_user_invitations;
pub mod probe_disagreement;
pub mod probe_flags;
pub mod probe_pending_work;
pub mod probe_status_monitors;
pub mod project_default_row;
mod project_plan;
mod project_records;
pub mod recommendation;
pub mod record_entries;
pub mod record_follow_up;
pub mod report_schedule;
pub mod required_tags;
pub mod resource_ai_access;
pub mod resource_defaults;
pub mod resource_feeds;
pub mod resource_rules;
pub mod rule_criteria;
mod rule_criteria_hooks;
pub mod rule_evaluation;
pub mod rule_matching;
pub mod rule_patterns;
mod rule_settings;
pub mod rum_application;
pub mod rum_pages;
pub mod rum_questions;
pub mod rum_saved_views;
mod rum_session_erasure;
pub mod rum_session_pin;
pub mod runbook;
pub mod runbook_access;
pub mod runbook_execution;
pub mod runbook_rule;
pub mod runbook_run_steps;
pub mod runbook_starter;
pub mod runbook_step_ids;
pub mod runbook_variable;
pub mod runner;
pub mod runner_job;
pub mod runner_job_timeout;
pub mod saved_credentials;
pub mod saved_monitor_steps;
pub mod saved_views;
pub mod schedules_due;
pub mod scim_team_locks;
pub mod security_playbook;
pub mod security_playbook_steps;
pub mod service_ai_note;
pub mod service_hours;
pub mod service_references;
pub mod set_by_environment;
pub mod settings;
pub mod settings_changes;
mod settings_checks;
pub mod slo_owners;
pub mod state_changes;
pub mod state_labels;
pub mod state_lists;
pub mod state_order;
pub mod state_order_guard;
pub mod status_page_lists;
mod storage_names;
pub mod subscriber_messages;
pub mod subscriber_templates;
pub mod team_compliance;
pub mod team_owned_rules;
pub mod telemetry_exception;
pub mod telemetry_exception_activity;
pub mod telemetry_source_map;
pub mod told_to_others;
pub mod unique_name;
pub mod user_session;
pub mod user_totp_auth;
pub mod user_web_authn;
pub mod vercel_marketplace_installation;
pub mod views;
mod webhook_addresses;
mod weekly_windows;
pub mod workflow;
pub mod workspace_conditions;
pub mod workspace_destinations;
pub mod workspace_project_auth_token;
pub mod xcp_ng_events;
mod xcp_ng_pool_collection;

pub use deps::{
    AiFirstResponderHandoff, AiFirstResponderHandoffRelay, DashboardUrl, DomainTxtRecord,
    DomainTxtRecords, HookCache, ModelHookDeps, ReadinessCacheInvalidator,
    ReadinessCacheInvalidatorRelay, ScheduleRosterRefresher, ScheduleRosterRefresherRelay,
    ServerEmailStatus, UserSeatLimitChecker, WorkflowChanges,
};
pub use openstack_alert_links::link_older_monitors;
pub use ou_db_pg::archivable_values;
use ou_db_pg::{HookRegistryError, ModelHooks, PgHookRegistry};
#[cfg(any(test, feature = "testing"))]
pub use ou_sandbox::{DnsLookup, SandboxError};
pub use private_user_invitations::{
    InvitationCount, InvitationDecision, PrivateUserInvitation, PrivateUserInvitations,
    PrivateUserInvitationsRelay, PrivateUserResource,
};
use std::sync::Arc;
pub use subscriber_messages::{
    AddedSubscriber, CountedMessages, StatusPageSubscriberMessages,
    StatusPageSubscriberMessagesRelay,
};
pub use webhook_addresses::{
    is_valid_teams_incoming_webhook_url, WebhookAddresses, TEAMS_WEBHOOK_DOMAINS,
};

fn cloud_account_and_platform_hooks(
    deps: &ModelHookDeps,
) -> Vec<(&'static str, Arc<dyn ModelHooks>)> {
    vec![
        (
            "CloudAccount",
            Arc::new(cloud_account::CloudAccountHooks::new(
                deps.dashboard_url.clone(),
                deps.postgres.clone(),
            )),
        ),
        (
            "CloudCostLineItem",
            Arc::new(line_items::CloudCostLineItemHooks),
        ),
        (
            "CloudCostReport",
            Arc::new(cloud_cost_report::CloudCostReportHooks::new(
                deps.postgres.clone(),
            )),
        ),
        (
            "CloudCostSetting",
            Arc::new(settings::CloudCostSettingHooks),
        ),
        ("CloudCostView", Arc::new(views::CloudCostViewHooks)),
        (
            "CloudOffHoursSchedule",
            Arc::new(off_hours::CloudOffHoursScheduleHooks),
        ),
        (
            "CloudRequiredTag",
            Arc::new(required_tags::CloudRequiredTagHooks),
        ),
        ("OpenStackBudget", Arc::new(budgets::OpenStackBudgetHooks)),
        (
            "RecommendationDismissal",
            Arc::new(recommendation::RecommendationDismissalHooks),
        ),
        (
            "ApiKey",
            Arc::new(api_key::ApiKeyHooks::new(deps.cache.clone())),
        ),
        (
            "UserSession",
            Arc::new(user_session::UserSessionHooks::new(
                deps.access_changes.clone(),
            )),
        ),
        (
            account_writes::USER_TABLE,
            Arc::new(
                account_writes::AccountWriteHooks::new(
                    deps.cache.clone(),
                    deps.access_changes.clone(),
                )
                .with_seat_limit_checker(deps.seat_limit_checker.clone())
                .with_server_email(deps.server_email.clone()),
            ),
        ),
        (
            "ApiKeyPermission",
            Arc::new(api_key_permission::ApiKeyPermissionHooks::new(
                deps.cache.clone(),
            )),
        ),
        (
            "GlobalConfig",
            Arc::new(
                global_config::GlobalConfigHooks::new(
                    deps.cache.clone(),
                    deps.access_changes.clone(),
                )
                .with_change_log(deps.postgres.clone(), deps.app_version.clone())
                .with_webhook_addresses(deps.webhook_addresses.clone())
                .with_readiness_cache(deps.readiness_cache.clone()),
            ),
        ),
        (
            "Runner",
            Arc::new(runner::RunnerHooks::new(deps.cache.clone())),
        ),
        ("Workflow", Arc::new(workflow::WorkflowHooks::new(deps))),
        (
            "RunbookExecution",
            Arc::new(runbook_execution::RunbookExecutionHooks),
        ),
        (
            "RunnerJob",
            Arc::new(runner_job::RunnerJobHooks::new(deps.cache.clone())),
        ),
        (
            "MonitorProbe",
            Arc::new(monitor_probe::MonitorProbeHooks::new(deps.cache.clone())),
        ),
        (
            "UserTotpAuth",
            Arc::new(user_totp_auth::UserTotpAuthHooks::new(deps.cache.clone())),
        ),
        (
            "UserWebAuthn",
            Arc::new(user_web_authn::UserWebAuthnHooks::new(deps.cache.clone())),
        ),
        (
            "Dashboard",
            Arc::new(dashboard::DashboardHooks::new(deps.billing_enabled)),
        ),
        (
            "DashboardPlaylist",
            Arc::new(dashboard_playlist::DashboardPlaylistHooks),
        ),
        (
            "ExceptionSavedView",
            Arc::new(saved_views::SavedViewHooks::of_a_project()),
        ),
        (
            "LogSavedView",
            Arc::new(saved_views::SavedViewHooks::of_logs()),
        ),
        (
            "MetricSavedView",
            Arc::new(saved_views::SavedViewHooks::of_metrics()),
        ),
        (
            "TraceSavedView",
            Arc::new(saved_views::SavedViewHooks::of_a_project()),
        ),
        (
            "RumProductAnalyticsSavedView",
            Arc::new(rum_saved_views::RumProductAnalyticsSavedViewHooks),
        ),
        (
            "RumSessionPin",
            Arc::new(rum_session_pin::RumSessionPinHooks),
        ),
        (
            "TeamComplianceSetting",
            Arc::new(team_compliance::TeamComplianceSettingHooks),
        ),
        (
            "IncomingCallLogItem",
            Arc::new(incoming_calls::IncomingCallLogItemHooks),
        ),
        (
            "IncomingCallPolicyPhoneNumber",
            Arc::new(incoming_calls::IncomingCallPolicyPhoneNumberHooks),
        ),
        ("LlmCostBudget", Arc::new(llm_costs::LlmCostBudgetHooks)),
        ("LlmModelPrice", Arc::new(llm_costs::LlmModelPriceHooks)),
        ("RunbookRule", Arc::new(runbook_rule::RunbookRuleHooks)),
        (
            "RunbookVariable",
            Arc::new(runbook_variable::RunbookVariableHooks),
        ),
        (
            "ServiceAINote",
            Arc::new(service_ai_note::ServiceAiNoteHooks),
        ),
        (
            "ServiceLevelObjectiveLabelRule",
            Arc::new(rule_patterns::SLO_RULE_PATTERNS),
        ),
        (
            "ServiceLevelObjectiveOwnerRule",
            Arc::new(rule_patterns::SLO_RULE_PATTERNS),
        ),
        (
            "StatusPageHeaderLink",
            Arc::new(status_page_lists::HEADER_LINKS),
        ),
        (
            "StatusPageFooterLink",
            Arc::new(status_page_lists::FOOTER_LINKS),
        ),
        (
            "StatusPageHistoryChartBarColorRule",
            Arc::new(status_page_lists::HISTORY_CHART_BAR_COLOR_RULES),
        ),
        (
            "UserNotificationEmailRollupSetting",
            Arc::new(email_rollup::EmailRollupSettingHooks),
        ),
        ("Form", Arc::new(form::FormHooks)),
        ("Runbook", Arc::new(runbook::RunbookHooks)),
    ]
}

fn telemetry_and_resource_default_hooks(
    deps: &ModelHookDeps,
) -> Vec<(&'static str, Arc<dyn ModelHooks>)> {
    vec![
        (
            "CodeRepository",
            Arc::new(code_repository::CodeRepositoryHooks),
        ),
        (
            "BackupSetting",
            Arc::new(backup_setting::BackupSettingHooks),
        ),
        ("DataAlert", Arc::new(data_alert::DataAlertHooks)),
        (
            "MetricType",
            Arc::new(metric_type::MetricTypeHooks::new(deps.cache.clone())),
        ),
        (
            "TelemetryException",
            Arc::new(telemetry_exception::TelemetryExceptionHooks::new(
                deps.cache.clone(),
            )),
        ),
        (
            "TelemetryExceptionActivity",
            Arc::new(telemetry_exception_activity::TelemetryExceptionActivityHooks),
        ),
        (
            "TelemetrySourceMap",
            Arc::new(telemetry_source_map::TelemetrySourceMapHooks::with_limits(
                deps.postgres.clone(),
                deps.source_map_limits.max_file_size_bytes,
                u64::try_from(deps.source_map_limits.max_maps_per_release).unwrap_or(u64::MAX),
            )),
        ),
        (
            "RumApplication",
            Arc::new(rum_application::RumApplicationHooks),
        ),
        (
            "VercelMarketplaceInstallation",
            Arc::new(vercel_marketplace_installation::VercelMarketplaceInstallationHooks),
        ),
        (
            "WorkspaceProjectAuthToken",
            Arc::new(workspace_project_auth_token::WorkspaceProjectAuthTokenHooks),
        ),
        (
            "Domain",
            Arc::new(resource_defaults::DomainHooks::new(
                deps.domain_txt_records.clone(),
            )),
        ),
        (
            "Monitor",
            Arc::new(
                resource_defaults::MonitorHooks::new(deps.postgres.clone(), deps.record_feeds())
                    .with_cache(deps.cache.clone())
                    .with_inbound_email_domain(deps.inbound_email_domain.clone()),
            ),
        ),
        (
            "ScheduledMaintenance",
            Arc::new(resource_defaults::ScheduledMaintenanceHooks::new(
                deps.postgres.clone(),
            )),
        ),
        (
            "ServiceLevelObjective",
            Arc::new(resource_defaults::ServiceLevelObjectiveHooks),
        ),
        (
            "MonitorSecret",
            Arc::new(resource_defaults::MonitorSecretHooks),
        ),
        (
            "Probe",
            Arc::new(resource_defaults::ProbeHooks::new(
                deps.cache.clone(),
                deps.postgres.clone(),
                deps.billing_enabled,
            )),
        ),
        (
            "TelemetryIngestionKey",
            Arc::new(resource_defaults::TelemetryIngestionKeyHooks::new(
                deps.cache.clone(),
            )),
        ),
        (
            "OnCallDutyPolicyScheduleLayer",
            Arc::new(
                resource_defaults::OnCallDutyPolicyScheduleLayerHooks::new(deps.cache.clone())
                    .with_schedule_roster_refresher(deps.schedule_roster_refresher.clone()),
            ),
        ),
        (
            "OnCallDutyPolicyScheduleLayerUser",
            Arc::new(
                resource_defaults::OnCallDutyPolicyScheduleLayerUserHooks::new(deps.cache.clone())
                    .with_schedule_roster_refresher(deps.schedule_roster_refresher.clone()),
            ),
        ),
        (
            "StatusPage",
            Arc::new(
                resource_defaults::StatusPageHooks::new(deps.billing_enabled)
                    .with_free_plan_limit(deps.free_plan.status_pages),
            ),
        ),
        (
            "StatusPageGroup",
            Arc::new(resource_defaults::StatusPageGroupHooks),
        ),
        (
            "StatusPageResource",
            Arc::new(resource_defaults::StatusPageResourceHooks),
        ),
        (
            "StatusPagePrivateUser",
            Arc::new(
                resource_defaults::PrivateUserHooks::new(
                    resource_defaults::PrivateUserTableKind::StatusPage,
                )
                .with_invitations(deps.private_user_invitations.clone()),
            ),
        ),
        (
            "DashboardPrivateUser",
            Arc::new(
                resource_defaults::PrivateUserHooks::new(
                    resource_defaults::PrivateUserTableKind::Dashboard,
                )
                .with_invitations(deps.private_user_invitations.clone()),
            ),
        ),
        (
            "FormPrivateUser",
            Arc::new(
                resource_defaults::PrivateUserHooks::new(
                    resource_defaults::PrivateUserTableKind::Form,
                )
                .with_invitations(deps.private_user_invitations.clone()),
            ),
        ),
        (
            "StatusPageSubscriber",
            Arc::new(
                resource_defaults::StatusPageSubscriberHooks::new(
                    deps.billing_enabled,
                    deps.postgres.clone(),
                )
                .with_messages(deps.status_page_subscriber_messages.clone())
                .with_webhook_addresses(deps.webhook_addresses.clone())
                .with_free_plan_limit(deps.free_plan.subscribers),
            ),
        ),
        (
            "IncidentCustomField",
            Arc::new(resource_defaults::IncidentCustomFieldHooks),
        ),
        (
            "WorkspaceNotificationRule",
            Arc::new(resource_defaults::WorkspaceNotificationRuleHooks),
        ),
        (
            "StatusPageDomain",
            Arc::new(resource_defaults::CustomDomainHooks::new(
                resource_defaults::CustomDomainTableKind::StatusPage,
            )),
        ),
        (
            "DashboardDomain",
            Arc::new(resource_defaults::CustomDomainHooks::new(
                resource_defaults::CustomDomainTableKind::Dashboard,
            )),
        ),
        (
            "FormDomain",
            Arc::new(resource_defaults::CustomDomainHooks::new(
                resource_defaults::CustomDomainTableKind::Form,
            )),
        ),
    ]
}

/// The tables whose own hooks this crate registers directly (beside state lists, notification logs,
/// and base-class hooks).
fn model_hooks(deps: &ModelHookDeps) -> Vec<(&'static str, Arc<dyn ModelHooks>)> {
    let mut hooks = cloud_account_and_platform_hooks(deps);
    hooks.extend(telemetry_and_resource_default_hooks(deps));
    hooks
}

/// Registers the hooks of every model this crate owns into `registry`, and those of Node's
/// generic base classes under the tables of their subclasses.
pub fn register_model_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    for (table, hooks) in model_hooks(deps) {
        registry.register(table, hooks)?;
    }
    registry.register(
        "SecurityPlaybook",
        Arc::new(security_playbook::SecurityPlaybookHooks),
    )?;
    registry.register(
        subscriber_templates::TEMPLATE_TABLE,
        Arc::new(subscriber_templates::SubscriberTemplateHooks),
    )?;
    registry.register(
        subscriber_templates::TEMPLATE_STATUS_PAGE_TABLE,
        Arc::new(subscriber_templates::SubscriberTemplateStatusPageHooks),
    )?;
    for kind in slo_owners::SLO_OWNER_TABLES {
        registry.register(
            kind.table(),
            Arc::new(slo_owners::SloOwnerHooks::new(
                kind,
                deps.dashboard_url.clone(),
            )),
        )?;
    }
    for (table, refusal) in email_rollup::EMAIL_ROLLUP_TABLES {
        registry.register(
            table,
            Arc::new(email_rollup::ServerWritesOnlyHooks::new(refusal)),
        )?;
    }
    for table in account_writes::CONFIRMED_BY_MASTER_ADMIN_TABLES {
        registry.register_additional(
            table,
            Arc::new(account_writes::ConfirmedByMasterAdminHooks::new(
                deps.cache.clone(),
            )),
        )?;
    }
    registry.register(
        "AcmeChallenge",
        Arc::new(account_writes::ServerOnlyAccountTokenHooks::new(true)),
    )?;
    registry.register(
        "EmailVerificationToken",
        Arc::new(account_writes::ServerOnlyAccountTokenHooks::new(true)),
    )?;
    registry.register(
        "UserTwoFactorBackupCode",
        Arc::new(account_writes::ServerOnlyAccountTokenHooks::new(false)),
    )?;
    state_lists::register_state_list_hooks(registry, deps.postgres.as_ref())?;
    label_and_owner_rules::register_label_and_owner_rule_hooks(registry)?;
    service_references::register_service_reference_hooks(registry)?;
    custom_role_sync::register_custom_role_sync_hooks(registry, deps)?;
    registry.register_additional(
        "Label",
        Arc::new(label_deletes::LabelDeleteHooks::new(deps)),
    )?;
    monitor_rules::register_monitor_rule_hooks(registry, deps)?;
    custom_fields::register(registry)?;
    defaults::register_wave4_hooks(registry, deps)?;
    added_by_hand::register(registry, deps)?;
    registry.register_additional(
        "RumSessionErasureRequest",
        Arc::new(rum_session_erasure::RumSessionErasureRequestHooks),
    )?;
    registry.register_additional(
        "XcpNgPool",
        Arc::new(xcp_ng_pool_collection::XcpNgPoolCollectionHooks),
    )?;
    resource_defaults::register_subscriber_notification_hooks(registry)?;
    registry.register_additional(
        "StatusPageResource",
        Arc::new(resource_defaults::GroupSubscribersHooks::new(
            deps.postgres.clone(),
        )),
    )?;
    owner_feeds::register_owner_feed_hooks(registry, deps)?;
    resource_feeds::register_resource_feed_hooks(registry, deps)?;
    resource_defaults::register_subscribers_told_again_hooks(registry)?;
    discovered_names::register_discovered_name_hooks(registry)?;
    unique_name::register_unique_name_hooks(registry)?;
    resource_ai_access::hooks::register_resource_ai_access_hooks(registry, deps)?;
    archive_decision::register(registry)?;
    rum_application::replay_gate::register_replay_gate_hooks(registry, deps)?;
    team_owned_rules::register_team_owned_rule_hooks(registry)?;
    // Each kind's rules, once its feed says how it came; a monitor's own hooks apply its rules.
    resource_rules::register_new_resource_rule_hooks(registry, deps)?;
    activation_milestones::register_activation_milestone_hooks(registry)?;
    settings_checks::register_settings_checks(registry)?;
    rule_criteria_hooks::register_rule_criteria_hooks(registry)?;
    saved_credentials::register(registry)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All tables registered with activation milestone hooks.
    const ACTIVATION_MILESTONE_HOOK_TABLES: &[&str] = &[
        "Monitor",
        "StatusPageResource",
        "StatusPageSubscriber",
        "TeamMember",
        "UserOnCallLogTimeline",
        "OnCallDutyPolicyExecutionLog",
        "IncidentStateTimeline",
        "AlertStateTimeline",
    ];

    /// Tables registered by [`register_subscriber_notification_hooks`].
    const SUBSCRIBER_NOTIFICATION_HOOK_TABLES: [&str; 8] = [
        "Incident",
        "IncidentStateTimeline",
        "IncidentEpisodeStateTimeline",
        "IncidentEpisode",
        "StatusPageAnnouncement",
        "IncidentPublicNote",
        "IncidentEpisodePublicNote",
        "ScheduledMaintenancePublicNote",
    ];

    /// Tables registered by [`register_wave4_hooks`].
    const WAVE4_HOOK_TABLES: &[&str] = &[
        "IoTDeviceCredential",
        "NetworkDeviceRole",
        "InventoryItem",
        "IncomingRequestSecret",
        "AIAgent",
        "Probe",
        "Runner",
        "IncidentMeasurement",
        "AlertMeasurement",
        "ScheduledMaintenanceMeasurement",
        "ScheduledMaintenanceCalendarFeed",
        "UserEmail",
        "UserSMS",
        "UserCall",
        "UserWhatsApp",
        "UserTelegram",
        "UserIncomingCallNumber",
        "CustomNotificationChannel",
        "MetricRecordingRule",
        "LogRecordingRule",
        "TraceRecordingRule",
        "IncidentCustomField",
        "AlertCustomField",
        "MonitorCustomField",
        "ScheduledMaintenanceCustomField",
        "Alert",
        "Incident",
        "ScheduledMaintenance",
        "StatusPageCustomField",
        "SecurityCaseCustomField",
        "InventoryItemCustomField",
        "ServiceCustomField",
        "OnCallDutyPolicyCustomField",
        "TeamCustomField",
        "TeamMemberCustomField",
        "Monitor",
        "MonitorTest",
        "MonitorSecret",
        "UserNotificationRule",
        "UserNotificationSetting",
        "IncidentOnCallRule",
        "AlertOnCallRule",
        "IncidentEpisodeOnCallRule",
        "AlertEpisodeOnCallRule",
        "IncidentReminderRule",
        "AlertReminderRule",
        "ScheduledMaintenanceReminderRule",
        "AutoRemediationRule",
        "AIPostmortemRule",
        "CodeRepository",
        "Team",
        "TeamOwnerUser",
        "TeamOwnerTeam",
        "User",
    ];

    #[test]
    fn every_hook_registers_once() -> Result<(), HookRegistryError> {
        let mut registry = PgHookRegistry::new();
        register_model_hooks(&mut registry, &ModelHookDeps::default())?;
        let mut tables = vec![
            // Cloud & budget hooks
            "CloudAccount",
            "CloudCostLineItem",
            "CloudCostReport",
            "CloudCostSetting",
            "CloudCostView",
            "CloudOffHoursSchedule",
            "CloudRequiredTag",
            "CloudResource",
            "OpenStackBudget",
            "RecommendationDismissal",
            // Core hooks
            "ApiKey",
            "UserSession",
            "ApiKeyPermission",
            "GlobalConfig",
            "Runner",
            "Workflow",
            "RunbookExecution",
            "RunnerJob",
            "MonitorProbe",
            "UserTotpAuth",
            "UserWebAuthn",
            "User",
            "GlobalSSO",
            "GlobalOIDC",
            "Dashboard",
            "DashboardPlaylist",
            "Form",
            "Runbook",
            "CodeRepository",
            "BackupSetting",
            "DataAlert",
            "MetricType",
            "TelemetryException",
            "TelemetryExceptionActivity",
            "TelemetrySourceMap",
            "VercelMarketplaceInstallation",
            "WorkspaceProjectAuthToken",
            // Resource default / identity hooks
            "Domain",
            "Monitor",
            "MonitorSecret",
            "ScheduledMaintenance",
            "ServiceLevelObjective",
            "Probe",
            "TelemetryIngestionKey",
            "OnCallDutyPolicyScheduleLayer",
            "OnCallDutyPolicyScheduleLayerUser",
            "StatusPage",
            "StatusPageGroup",
            "StatusPageResource",
            "StatusPagePrivateUser",
            "DashboardPrivateUser",
            "FormPrivateUser",
            "StatusPageSubscriber",
            "IncidentCustomField",
            "WorkspaceNotificationRule",
            "StatusPageDomain",
            "DashboardDomain",
            "FormDomain",
            "CustomRole",
            "CustomRolePermission",
            "TeamCustomRole",
            "ApiKeyCustomRole",
            // Remaining state list & archivable value hooks
            "MonitorStatus",
            "ScheduledMaintenanceState",
            "SecurityCaseStatus",
            "SecurityCasePriority",
            "Label",
            // Saved views
            "ExceptionSavedView",
            "LogSavedView",
            "MetricSavedView",
            "RumProductAnalyticsSavedView",
            "TraceSavedView",
            // Rules that fill status pages and SLOs, and what they match
            "MonitorGroup",
            "ServiceLevelObjectiveMonitorRule",
            "StatusPageMonitorGroupRule",
            "StatusPageMonitorRule",
            // Checks on what is written
            "IncomingCallLogItem",
            "IncomingCallPolicyPhoneNumber",
            "TeamComplianceSetting",
            "LlmCostBudget",
            "LlmModelPrice",
            "RumSessionPin",
            "RunbookRule",
            "RunbookVariable",
            "ServiceAINote",
            "ServiceLevelObjectiveLabelRule",
            "ServiceLevelObjectiveOwnerRule",
            "StatusPageHeaderLink",
            "StatusPageFooterLink",
            "StatusPageHistoryChartBarColorRule",
            "UserNotificationEmailRollupSetting",
        ];
        tables.extend(email_rollup::EMAIL_ROLLUP_TABLES.map(|(table, _)| table));
        tables.extend([
            "SecurityPlaybook",
            subscriber_templates::TEMPLATE_TABLE,
            subscriber_templates::TEMPLATE_STATUS_PAGE_TABLE,
        ]);
        tables.extend(slo_owners::SLO_OWNER_TABLES.map(|kind| kind.table()));
        tables.extend(label_and_owner_rules::LABEL_AND_OWNER_RULE_TABLES);
        tables.extend(
            service_references::TAKEOVERS
                .iter()
                .map(|takeover| takeover.table),
        );
        tables.extend(WAVE4_HOOK_TABLES);
        tables.extend(SUBSCRIBER_NOTIFICATION_HOOK_TABLES);
        tables.extend(owner_feeds::owner_hook_tables());
        tables.extend(resource_feeds::resource_feed_tables());
        tables.extend(resource_defaults::SUBSCRIBER_NOTIFICATIONS.map(|(table, _, _)| table));
        tables.extend(discovered_names::discovered_name_tables());
        tables.extend(unique_name::UNIQUE_NAME_TABLES.map(|(table, _)| table));
        tables.extend(resource_ai_access::hooks::resource_tables());
        for kind in &team_owned_rules::TEAM_OWNED_RULE_KINDS {
            tables.extend([kind.table, kind.owning_team_table]);
        }
        tables.extend(
            resource_rules::RULED_RESOURCES
                .iter()
                .map(|kind| kind.table),
        );
        tables.extend(ACTIVATION_MILESTONE_HOOK_TABLES);
        tables.extend([
            "AcmeChallenge",
            "DatabaseServer",
            "DatabaseServerEndpoint",
            "EmailVerificationToken",
            "MessageQueue",
            "UserTwoFactorBackupCode",
        ]);
        tables.push("RumSessionErasureRequest");
        tables.extend(settings_checks::checked_tables());
        tables.extend(rule_criteria_hooks::rule_tables());
        tables.extend(saved_credentials::tables());
        tables.sort_unstable();
        tables.dedup();
        assert_eq!(registry.table_names(), tables);
        assert_eq!(
            register_model_hooks(&mut registry, &ModelHookDeps::default()),
            Err(HookRegistryError::AlreadyRegistered("CloudAccount"))
        );
        Ok(())
    }
}
