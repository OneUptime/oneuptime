//! Domain-engine-backed Wave 2 & Wave 3 pre-`17.0.0` data migrations
//! (notifications, billing, custom domain certs, schedule rosters, permissions,
//! team invitations, incoming request redaction, and webhook log masking):
//!
//! - `MigrateDefaultUserNotificationRule`
//! - `MigrateToMeteredSubscription`
//! - `UpdateActiveMonitorCountToBillingProvider`
//! - `GenerateNewCertsForStatusPage`
//! - `RefreshOnCallSchedulesToAddCurrentUserOnRoster`
//! - `AddScheduledMaintenanceTemplateOwnerPermissions`
//! - `AcceptPendingTeamInvitationsOfProjectMembers`
//! - `AddTelemetryServiceMetricsPermissions`
//! - `NotifyOwnersOfStoppedApiKeysAndScim`
//! - `RedactLatestIncomingRequests`
//! - `MaskWebhookAddressesInLogs`

use crate::custom_domain_certificates::CertificateParts;
use chrono::Utc;
use ou_billing::SubscriptionPlans;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{AtomicCacheBackend, LocalCacheBackend};
use ou_crypto::sha256_hex;
use ou_domain_core::custom_domain_certificates::domains::{DomainRow, FirstOrderOptions};
use ou_domain_core::CustomDomainKind;
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::chat_people::PolicyChannels;
use ou_domain_incidents::policy_runs::schedule_handoff::HandoffDeps;
use ou_domain_incidents::policy_runs::schedule_roster::refresh_one_schedule_roster;
use ou_model_hooks::latest_incoming_request::write_readers_copies_again;
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::user_notification_rule_defaults::{
    add_default_notification_rules_for_verified_method_with_options, DefaultLadderSource,
    VerifiedNotificationMethod,
};
use ou_workers::executors::credentials_at_rest::mask_all_webhook_addresses_in_logs;
use ou_workers::executors::support::bump_cache_generations;
use ou_workers::user_notifications::UserNotificationService;
use ou_workers::ExecutorDeps;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

mod notifications_and_certs;
mod permissions_and_invites;
mod redaction_and_keys;
#[cfg(test)]
mod tests;

use notifications_and_certs::{
    generate_new_certs_for_status_page, migrate_default_user_notification_rule,
    migrate_to_metered_subscription, refresh_on_call_schedules_to_add_current_user_on_roster,
    update_active_monitor_count_to_billing_provider,
};
use permissions_and_invites::{
    accept_pending_team_invitations_of_project_members,
    add_scheduled_maintenance_template_owner_permissions,
    add_telemetry_service_metrics_permissions,
};
use redaction_and_keys::{
    mask_webhook_addresses_in_logs, notify_owners_of_stopped_api_keys_and_scim,
    redact_latest_incoming_requests,
};

const PAGE_SIZE: i64 = 500;
const API_KEY_PERMISSIONS_GENERATION_NAMESPACE: &str = "api-key-permissions-generation";
const DEFAULT_GENERATION_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);

pub(super) async fn run_pre17_access_billing_migration(
    name: &str,
    deps: &ExecutorDeps,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Option<Result<(), String>> {
    match name {
        "MigrateDefaultUserNotificationRule" => {
            Some(migrate_default_user_notification_rule(deps).await)
        }
        "MigrateToMeteredSubscription" => Some(migrate_to_metered_subscription(deps).await),
        "UpdateActiveMonitorCountToBillingProvider" => {
            Some(update_active_monitor_count_to_billing_provider(deps).await)
        }
        "GenerateNewCertsForStatusPage" => Some(generate_new_certs_for_status_page(deps).await),
        "RefreshOnCallSchedulesToAddCurrentUserOnRoster" => Some(
            refresh_on_call_schedules_to_add_current_user_on_roster(
                deps,
                encryption_secret,
                previous_encryption_secret,
            )
            .await,
        ),
        "AddScheduledMaintenanceTemplateOwnerPermissions" => {
            Some(add_scheduled_maintenance_template_owner_permissions(deps).await)
        }
        "AcceptPendingTeamInvitationsOfProjectMembers" => {
            Some(accept_pending_team_invitations_of_project_members(deps).await)
        }
        "AddTelemetryServiceMetricsPermissions" => {
            Some(add_telemetry_service_metrics_permissions(deps).await)
        }
        "NotifyOwnersOfStoppedApiKeysAndScim" => {
            Some(notify_owners_of_stopped_api_keys_and_scim(deps).await)
        }
        "RedactLatestIncomingRequests" => Some(redact_latest_incoming_requests(&deps.pool).await),
        "MaskWebhookAddressesInLogs" => Some(mask_webhook_addresses_in_logs(&deps.pool).await),
        _ => None,
    }
}

async fn drop_user_project_permission_cache(deps: &ExecutorDeps, user_id: Uuid, project_id: Uuid) {
    let key = format!("project-permissions-{user_id}:{project_id}");
    if let Err(err) = deps.cache.delete(&key).await {
        tracing::warn!(%user_id, %project_id, error = %err, "Failed dropping cached project permissions");
    }
}

async fn drop_team_members_permission_cache(
    deps: &ExecutorDeps,
    team_projects: &HashSet<(Uuid, Uuid)>,
) {
    for &(team_id, project_id) in team_projects {
        let user_ids: Vec<Uuid> = match sqlx::query_scalar(
            r#"SELECT DISTINCT "userId"
               FROM "TeamMember"
               WHERE "teamId" = $1
                 AND "projectId" = $2
                 AND "hasAcceptedInvitation" = true
                 AND "deletedAt" IS NULL
                 AND "userId" IS NOT NULL"#,
        )
        .bind(team_id)
        .bind(project_id)
        .fetch_all(&deps.pool)
        .await
        {
            Ok(ids) => ids,
            Err(err) => {
                tracing::warn!(%team_id, %project_id, error = %err, "Failed loading team members for permission cache drop");
                continue;
            }
        };
        for user_id in user_ids {
            drop_user_project_permission_cache(deps, user_id, project_id).await;
        }
    }
}

async fn bump_api_key_permission_generations(deps: &ExecutorDeps, project_ids: &HashSet<Uuid>) {
    if project_ids.is_empty() {
        return;
    }
    let keys: Vec<String> = project_ids
        .iter()
        .map(|id| id.to_string().to_ascii_lowercase())
        .collect();
    bump_cache_generations(
        deps,
        API_KEY_PERMISSIONS_GENERATION_NAMESPACE,
        "API key permissions",
        &keys,
        DEFAULT_GENERATION_TTL,
    )
    .await;
}
