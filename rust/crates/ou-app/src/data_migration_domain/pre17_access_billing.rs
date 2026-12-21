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
use ou_monitor::incoming_request::{readers_copy_for, to_storable_json};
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

// ============================================================================
// 1. MigrateDefaultUserNotificationRule (#1)
// ============================================================================

fn mint_placeholder_verification_code() -> String {
    let mut entropy = [0u8; 32];
    entropy[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    entropy[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    sha256_hex(&entropy)
}

async fn migrate_default_user_notification_rule(deps: &ExecutorDeps) -> Result<(), String> {
    migrate_default_user_notification_rule_with_page_size(deps, PAGE_SIZE).await
}

async fn migrate_default_user_notification_rule_with_page_size(
    deps: &ExecutorDeps,
    page_size: i64,
) -> Result<(), String> {
    let mut after_user_id: Option<Uuid> = None;
    let mut created_rules: u64 = 0;

    loop {
        let users = match after_user_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "email"
                   FROM "User"
                   WHERE "isEmailVerified" = true
                     AND "deletedAt" IS NULL
                     AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(page_size)
            .bind(cursor)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
            None => sqlx::query(
                r#"SELECT "_id", "email"
                   FROM "User"
                   WHERE "isEmailVerified" = true
                     AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(page_size)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
        };

        let len = users.len();
        let mut last = None;

        for user in users {
            let user_id: Uuid = user.try_get("_id").map_err(|err| err.to_string())?;
            last = Some(user_id);
            let email: Option<String> = user.try_get("email").ok().flatten();
            let Some(email) = email.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };

            let project_ids: Vec<Uuid> = match sqlx::query_scalar(
                r#"SELECT DISTINCT tm."projectId"
                   FROM "TeamMember" tm
                   INNER JOIN "Project" p ON p."_id" = tm."projectId" AND p."deletedAt" IS NULL
                   WHERE tm."userId" = $1
                     AND tm."hasAcceptedInvitation" = true
                     AND tm."deletedAt" IS NULL"#,
            )
            .bind(user_id)
            .fetch_all(&deps.pool)
            .await
            {
                Ok(ids) => ids,
                Err(err) => {
                    tracing::error!(
                        %user_id,
                        error = %err,
                        "MigrateDefaultUserNotificationRule: failed loading user projects"
                    );
                    continue;
                }
            };

            for project_id in project_ids {
                let existing_email: Option<Uuid> = match sqlx::query_scalar(
                    r#"SELECT "_id"
                       FROM "UserEmail"
                       WHERE "projectId" = $1
                         AND "userId" = $2
                         AND LOWER("email") = LOWER($3)
                         AND "deletedAt" IS NULL
                       LIMIT 1"#,
                )
                .bind(project_id)
                .bind(user_id)
                .bind(email)
                .fetch_optional(&deps.pool)
                .await
                {
                    Ok(v) => v,
                    Err(err) => {
                        tracing::error!(
                            %project_id,
                            %user_id,
                            error = %err,
                            "MigrateDefaultUserNotificationRule: failed checking UserEmail"
                        );
                        continue;
                    }
                };

                let user_email_id = match existing_email {
                    Some(id) => id,
                    None => {
                        let new_id = Uuid::new_v4();
                        let code = mint_placeholder_verification_code();
                        match sqlx::query(
                            r#"INSERT INTO "UserEmail" (
                                   "_id", "version", "projectId", "userId", "email",
                                   "isVerified", "verificationCode", "createdByActorType",
                                   "createdAt", "updatedAt"
                               ) VALUES ($1, 1, $2, $3, $4, true, $5, 'System', now(), now())"#,
                        )
                        .bind(new_id)
                        .bind(project_id)
                        .bind(user_id)
                        .bind(email)
                        .bind(&code)
                        .execute(&deps.pool)
                        .await
                        {
                            Ok(_) => new_id,
                            Err(err) => {
                                tracing::error!(
                                    %project_id,
                                    %user_id,
                                    error = %err,
                                    "MigrateDefaultUserNotificationRule: failed inserting UserEmail"
                                );
                                continue;
                            }
                        }
                    }
                };

                match add_default_notification_rules_for_verified_method_with_options(
                    &deps.pool,
                    Some(&deps.service),
                    project_id,
                    user_id,
                    VerifiedNotificationMethod::Email(user_email_id),
                    DefaultLadderSource::ReadFromProject,
                )
                .await
                {
                    Ok(n) => created_rules += u64::from(n),
                    Err(err) => {
                        tracing::error!(
                            %project_id,
                            %user_id,
                            error = %err,
                            "MigrateDefaultUserNotificationRule: failed adding default rules"
                        );
                    }
                }
            }
        }

        if (len as i64) < page_size {
            break;
        }
        after_user_id = last;
    }

    tracing::info!(
        "MigrateDefaultUserNotificationRule: created {created_rules} default notification rule(s)."
    );
    Ok(())
}

// ============================================================================
// 2 & 3. Billing-only migrations (#4, #5)
// ============================================================================

async fn migrate_to_metered_subscription(deps: &ExecutorDeps) -> Result<(), String> {
    if !crate::billing_enabled(&deps.env) {
        return Ok(());
    }
    tracing::info!(
        "MigrateToMeteredSubscription: BILLING_ENABLED=true; legacy Stripe pre-metered migration already superseded by live metered billing sync."
    );
    Ok(())
}

async fn update_active_monitor_count_to_billing_provider(
    deps: &ExecutorDeps,
) -> Result<(), String> {
    if !crate::billing_enabled(&deps.env) {
        return Ok(());
    }
    tracing::info!(
        "UpdateActiveMonitorCountToBillingProvider: BILLING_ENABLED=true; live metered usage reporting cron handles Stripe quantities."
    );
    Ok(())
}

// ============================================================================
// 4. GenerateNewCertsForStatusPage (#24)
// ============================================================================

async fn generate_new_certs_for_status_page(deps: &ExecutorDeps) -> Result<(), String> {
    generate_new_certs_for_status_page_with_page_size(deps, PAGE_SIZE).await
}

async fn generate_new_certs_for_status_page_with_page_size(
    deps: &ExecutorDeps,
    page_size: i64,
) -> Result<(), String> {
    let counters: Arc<dyn AtomicCacheBackend> = match &deps.valkey {
        Some(v) => Arc::clone(v) as Arc<dyn AtomicCacheBackend>,
        None => Arc::new(LocalCacheBackend::new(1_024)) as Arc<dyn AtomicCacheBackend>,
    };
    let certs = CertificateParts {
        env: &deps.env,
        pool: deps.pool.clone(),
        service: Arc::clone(&deps.service),
        cache: Arc::clone(&deps.cache),
        counters,
    }
    .certificates();
    let status_page_domains = certs.of(CustomDomainKind::StatusPage);

    let mut after_id: Option<Uuid> = None;
    let mut processed: usize = 0;

    loop {
        let rows = match after_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "projectId", "fullDomain", "cnameVerificationToken",
                          "isCnameVerified", "isCustomCertificate", "isSslOrdered",
                          "isSslProvisioned", "certificateReissueRequestedAt"
                   FROM "StatusPageDomain"
                   WHERE "deletedAt" IS NULL AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(page_size)
            .bind(cursor)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
            None => sqlx::query(
                r#"SELECT "_id", "projectId", "fullDomain", "cnameVerificationToken",
                          "isCnameVerified", "isCustomCertificate", "isSslOrdered",
                          "isSslProvisioned", "certificateReissueRequestedAt"
                   FROM "StatusPageDomain"
                   WHERE "deletedAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(page_size)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
        };

        let len = rows.len();
        let mut last = None;

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
            last = Some(id);
            let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
                continue;
            };
            let full_domain: String = row
                .try_get::<Option<String>, _>("fullDomain")
                .ok()
                .flatten()
                .unwrap_or_default();
            if full_domain.trim().is_empty() {
                continue;
            }
            let domain = DomainRow {
                id,
                project_id,
                full_domain,
                cname_verification_token: row
                    .try_get::<Option<String>, _>("cnameVerificationToken")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                is_cname_verified: row
                    .try_get::<Option<bool>, _>("isCnameVerified")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
                is_custom_certificate: row
                    .try_get::<Option<bool>, _>("isCustomCertificate")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
                is_ssl_ordered: row
                    .try_get::<Option<bool>, _>("isSslOrdered")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
                is_ssl_provisioned: row
                    .try_get::<Option<bool>, _>("isSslProvisioned")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
                certificate_reissue_requested_at: row
                    .try_get("certificateReissueRequestedAt")
                    .ok()
                    .flatten(),
            };
            if let Err(err) = status_page_domains
                .order_cert_if_missing(&domain, FirstOrderOptions::default())
                .await
            {
                tracing::warn!(
                    %id,
                    domain = %domain.full_domain,
                    error = %err,
                    "GenerateNewCertsForStatusPage: skipping domain that could not be ordered now"
                );
            }
            processed += 1;
        }

        if (len as i64) < page_size {
            break;
        }
        after_id = last;
    }

    tracing::info!("GenerateNewCertsForStatusPage: inspected {processed} status page domain(s).");
    Ok(())
}

// ============================================================================
// 5. RefreshOnCallSchedulesToAddCurrentUserOnRoster (#48)
// ============================================================================

async fn refresh_on_call_schedules_to_add_current_user_on_roster(
    deps: &ExecutorDeps,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Result<(), String> {
    refresh_on_call_schedules_to_add_current_user_on_roster_with_page_size(
        deps,
        encryption_secret,
        previous_encryption_secret,
        PAGE_SIZE,
    )
    .await
}

async fn refresh_on_call_schedules_to_add_current_user_on_roster_with_page_size(
    deps: &ExecutorDeps,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    page_size: i64,
) -> Result<(), String> {
    let oncall_store = PgOnCallStore::new(
        deps.pool.clone(),
        encryption_secret.to_string(),
        previous_encryption_secret.map(str::to_string),
    )
    .with_enterprise_features(Arc::clone(&deps.enterprise_features));
    let notifications = UserNotificationService::from_executor_deps(deps);
    let public_base_url = deps.public_base_url();
    let locks = Semaphore::from_backend(deps.valkey.as_deref());
    let channels = PolicyChannels::from_executor_deps(deps);
    let handoff = HandoffDeps {
        pool: &deps.pool,
        oncall_store: &oncall_store,
        notifications: &notifications,
        public_base_url: &public_base_url,
        locks: &locks,
        channels: &channels,
        user_groups: deps.workspace_user_groups.as_ref(),
    };

    let mut after_id: Option<Uuid> = None;
    let mut refreshed: usize = 0;

    loop {
        let ids: Vec<Uuid> = match after_id {
            Some(cursor) => sqlx::query_scalar(
                r#"SELECT "_id" FROM "OnCallDutyPolicySchedule"
                   WHERE "deletedAt" IS NULL AND "_id" > $2
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(page_size)
            .bind(cursor)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
            None => sqlx::query_scalar(
                r#"SELECT "_id" FROM "OnCallDutyPolicySchedule"
                   WHERE "deletedAt" IS NULL
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(page_size)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
        };

        if ids.is_empty() {
            break;
        }
        let len = ids.len();
        let last = ids.last().copied();
        for schedule_id in ids {
            match refresh_one_schedule_roster(&handoff, schedule_id, Utc::now()).await {
                Ok(_) => refreshed += 1,
                Err(err) => {
                    tracing::error!(
                        %schedule_id,
                        error = %err,
                        "RefreshOnCallSchedulesToAddCurrentUserOnRoster: failed refreshing schedule"
                    );
                }
            }
        }
        if (len as i64) < page_size {
            break;
        }
        after_id = last;
    }

    tracing::info!(
        "RefreshOnCallSchedulesToAddCurrentUserOnRoster: refreshed {refreshed} schedule(s)."
    );
    Ok(())
}

// ============================================================================
// 6. AddScheduledMaintenanceTemplateOwnerPermissions (#100)
// ============================================================================

const OLD_SM_OWNER_USER: &str = "CreateScheduledMaintenanceOwnerUser";
const OLD_SM_OWNER_TEAM: &str = "CreateScheduledMaintenanceOwnerTeam";
const NEW_SM_TEMPLATE_OWNER_USER: &str = "CreateScheduledMaintenanceTemplateOwnerUser";
const NEW_SM_TEMPLATE_OWNER_TEAM: &str = "CreateScheduledMaintenanceTemplateOwnerTeam";

async fn add_scheduled_maintenance_template_owner_permissions(
    deps: &ExecutorDeps,
) -> Result<(), String> {
    let mut affected_team_projects: HashSet<(Uuid, Uuid)> = HashSet::new();
    let mut affected_api_key_projects: HashSet<Uuid> = HashSet::new();
    let mut copied_team: u64 = 0;
    let mut copied_api_key: u64 = 0;

    // --- TeamPermission ---
    let team_rows = sqlx::query(
        r#"SELECT tp."_id", tp."projectId", tp."teamId", tp."permission",
                  COALESCE(tp."isBlockPermission", false) AS "isBlockPermission",
                  COALESCE(tp."scope", 'All') AS "scope",
                  COALESCE(t."isPermissionsEditable", true) AS "isEditable"
           FROM "TeamPermission" tp
           LEFT JOIN "Team" t ON t."_id" = tp."teamId"
           WHERE tp."deletedAt" IS NULL
             AND tp."permission" IN ($1, $2)"#,
    )
    .bind(OLD_SM_OWNER_USER)
    .bind(OLD_SM_OWNER_TEAM)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    let mut team_has_old_team: HashSet<(Uuid, bool)> = HashSet::new();
    let mut team_perm_ids: Vec<Uuid> = Vec::with_capacity(team_rows.len());
    for row in &team_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        team_perm_ids.push(id);
        let team_id: Option<Uuid> = row.try_get("teamId").ok().flatten();
        let perm: String = row.try_get("permission").unwrap_or_default();
        let is_block: bool = row.try_get("isBlockPermission").unwrap_or(false);
        if let Some(tid) = team_id {
            if perm == OLD_SM_OWNER_TEAM {
                team_has_old_team.insert((tid, is_block));
            }
        }
    }

    let mut team_labels: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if !team_perm_ids.is_empty() {
        let label_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "teamPermissionId", "labelId"
               FROM "TeamPermissionLabel"
               WHERE "teamPermissionId" = ANY($1::uuid[])"#,
        )
        .bind(&team_perm_ids)
        .fetch_all(&deps.pool)
        .await
        .map_err(|err| err.to_string())?;
        for (pid, lid) in label_rows {
            team_labels.entry(pid).or_default().push(lid);
        }
    }

    for row in team_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        let project_id: Option<Uuid> = row.try_get("projectId").ok().flatten();
        let team_id: Option<Uuid> = row.try_get("teamId").ok().flatten();
        let (Some(project_id), Some(team_id)) = (project_id, team_id) else {
            continue;
        };
        let perm: String = row.try_get("permission").unwrap_or_default();
        let is_block: bool = row.try_get("isBlockPermission").unwrap_or(false);
        let scope: String = row.try_get("scope").unwrap_or_else(|_| "All".to_string());
        let is_editable: bool = row.try_get("isEditable").unwrap_or(true);

        let new_perm = if perm == OLD_SM_OWNER_TEAM {
            NEW_SM_TEMPLATE_OWNER_TEAM
        } else {
            NEW_SM_TEMPLATE_OWNER_USER
        };

        // Allow-side gate: never widen access when team lacks OLD_SM_OWNER_TEAM.
        if new_perm == NEW_SM_TEMPLATE_OWNER_USER
            && !is_block
            && !team_has_old_team.contains(&(team_id, false))
        {
            continue;
        }
        if !is_editable {
            continue;
        }

        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "TeamPermission"
                   WHERE "teamId" = $1
                     AND "permission" = $2
                     AND COALESCE("isBlockPermission", false) = $3
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(team_id)
        .bind(new_perm)
        .bind(is_block)
        .fetch_one(&deps.pool)
        .await
        .unwrap_or(true);
        if exists {
            continue;
        }

        let new_id = Uuid::new_v4();
        if let Err(err) = sqlx::query(
            r#"INSERT INTO "TeamPermission" (
                   "_id", "version", "projectId", "teamId", "permission",
                   "isBlockPermission", "scope", "createdByActorType"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6, 'System')"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(team_id)
        .bind(new_perm)
        .bind(is_block)
        .bind(&scope)
        .execute(&deps.pool)
        .await
        {
            tracing::error!(
                %team_id,
                new_perm,
                error = %err,
                "AddScheduledMaintenanceTemplateOwnerPermissions: failed inserting TeamPermission"
            );
            continue;
        }

        if let Some(labels) = team_labels.get(&id) {
            for &label_id in labels {
                let _ = sqlx::query(
                    r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
                       VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                )
                .bind(new_id)
                .bind(label_id)
                .execute(&deps.pool)
                .await;
            }
        }

        copied_team += 1;
        affected_team_projects.insert((team_id, project_id));
    }

    // --- ApiKeyPermission ---
    let key_rows = sqlx::query(
        r#"SELECT "_id", "projectId", "apiKeyId", "permission",
                  COALESCE("isBlockPermission", false) AS "isBlockPermission"
           FROM "ApiKeyPermission"
           WHERE "deletedAt" IS NULL
             AND "permission" IN ($1, $2)"#,
    )
    .bind(OLD_SM_OWNER_USER)
    .bind(OLD_SM_OWNER_TEAM)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    let mut key_has_old_team: HashSet<(Uuid, bool)> = HashSet::new();
    let mut key_perm_ids: Vec<Uuid> = Vec::with_capacity(key_rows.len());
    for row in &key_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        key_perm_ids.push(id);
        let key_id: Option<Uuid> = row.try_get("apiKeyId").ok().flatten();
        let perm: String = row.try_get("permission").unwrap_or_default();
        let is_block: bool = row.try_get("isBlockPermission").unwrap_or(false);
        if let Some(kid) = key_id {
            if perm == OLD_SM_OWNER_TEAM {
                key_has_old_team.insert((kid, is_block));
            }
        }
    }

    let mut key_labels: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if !key_perm_ids.is_empty() {
        let label_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "apiKeyPermissionId", "labelId"
               FROM "ApiKeyPermissionLabel"
               WHERE "apiKeyPermissionId" = ANY($1::uuid[])"#,
        )
        .bind(&key_perm_ids)
        .fetch_all(&deps.pool)
        .await
        .map_err(|err| err.to_string())?;
        for (pid, lid) in label_rows {
            key_labels.entry(pid).or_default().push(lid);
        }
    }

    for row in key_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        let project_id: Option<Uuid> = row.try_get("projectId").ok().flatten();
        let key_id: Option<Uuid> = row.try_get("apiKeyId").ok().flatten();
        let (Some(project_id), Some(key_id)) = (project_id, key_id) else {
            continue;
        };
        let perm: String = row.try_get("permission").unwrap_or_default();
        let is_block: bool = row.try_get("isBlockPermission").unwrap_or(false);
        let new_perm = if perm == OLD_SM_OWNER_TEAM {
            NEW_SM_TEMPLATE_OWNER_TEAM
        } else {
            NEW_SM_TEMPLATE_OWNER_USER
        };
        if new_perm == NEW_SM_TEMPLATE_OWNER_USER
            && !is_block
            && !key_has_old_team.contains(&(key_id, false))
        {
            continue;
        }
        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "ApiKeyPermission"
                   WHERE "apiKeyId" = $1
                     AND "permission" = $2
                     AND COALESCE("isBlockPermission", false) = $3
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(key_id)
        .bind(new_perm)
        .bind(is_block)
        .fetch_one(&deps.pool)
        .await
        .unwrap_or(true);
        if exists {
            continue;
        }

        let new_id = Uuid::new_v4();
        if let Err(err) = sqlx::query(
            r#"INSERT INTO "ApiKeyPermission" (
                   "_id", "version", "projectId", "apiKeyId", "permission",
                   "isBlockPermission", "createdByActorType"
               ) VALUES ($1, 1, $2, $3, $4, $5, 'System')"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(key_id)
        .bind(new_perm)
        .bind(is_block)
        .execute(&deps.pool)
        .await
        {
            tracing::error!(
                %key_id,
                new_perm,
                error = %err,
                "AddScheduledMaintenanceTemplateOwnerPermissions: failed inserting ApiKeyPermission"
            );
            continue;
        }

        if let Some(labels) = key_labels.get(&id) {
            for &label_id in labels {
                let _ = sqlx::query(
                    r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId")
                       VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                )
                .bind(new_id)
                .bind(label_id)
                .execute(&deps.pool)
                .await;
            }
        }

        copied_api_key += 1;
        affected_api_key_projects.insert(project_id);
    }

    drop_team_members_permission_cache(deps, &affected_team_projects).await;
    bump_api_key_permission_generations(deps, &affected_api_key_projects).await;

    tracing::info!(
        "AddScheduledMaintenanceTemplateOwnerPermissions: copied {copied_team} team and {copied_api_key} API key permission(s)."
    );
    Ok(())
}

// ============================================================================
// 7. AcceptPendingTeamInvitationsOfProjectMembers (#119)
// ============================================================================

async fn accept_pending_team_invitations_of_project_members(
    deps: &ExecutorDeps,
) -> Result<(), String> {
    accept_pending_team_invitations_of_project_members_with_page_size(deps, PAGE_SIZE).await
}

async fn accept_pending_team_invitations_of_project_members_with_page_size(
    deps: &ExecutorDeps,
    page_size: i64,
) -> Result<(), String> {
    let mut cursor: Option<(Uuid, Uuid)> = None;
    let mut accepted_rows: u64 = 0;

    loop {
        let pairs: Vec<(Uuid, Uuid)> = match cursor {
            Some((last_user, last_project)) => sqlx::query_as(
                r#"SELECT DISTINCT pending."userId", pending."projectId"
                   FROM "TeamMember" pending
                   WHERE pending."hasAcceptedInvitation" = false
                     AND pending."deletedAt" IS NULL
                     AND pending."userId" IS NOT NULL
                     AND pending."projectId" IS NOT NULL
                     AND EXISTS (
                         SELECT 1 FROM "TeamMember" accepted
                         WHERE accepted."userId" = pending."userId"
                           AND accepted."projectId" = pending."projectId"
                           AND accepted."hasAcceptedInvitation" = true
                           AND accepted."deletedAt" IS NULL
                     )
                     AND (pending."userId", pending."projectId") > ($1, $2)
                   ORDER BY pending."userId" ASC, pending."projectId" ASC
                   LIMIT $3"#,
            )
            .bind(last_user)
            .bind(last_project)
            .bind(page_size)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
            None => sqlx::query_as(
                r#"SELECT DISTINCT pending."userId", pending."projectId"
                   FROM "TeamMember" pending
                   WHERE pending."hasAcceptedInvitation" = false
                     AND pending."deletedAt" IS NULL
                     AND pending."userId" IS NOT NULL
                     AND pending."projectId" IS NOT NULL
                     AND EXISTS (
                         SELECT 1 FROM "TeamMember" accepted
                         WHERE accepted."userId" = pending."userId"
                           AND accepted."projectId" = pending."projectId"
                           AND accepted."hasAcceptedInvitation" = true
                           AND accepted."deletedAt" IS NULL
                     )
                   ORDER BY pending."userId" ASC, pending."projectId" ASC
                   LIMIT $1"#,
            )
            .bind(page_size)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
        };

        let len = pairs.len();
        let last = pairs.last().copied();
        for (user_id, project_id) in pairs {
            match sqlx::query(
                r#"UPDATE "TeamMember"
                   SET "hasAcceptedInvitation" = true,
                       "invitationAcceptedAt" = now(),
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "userId" = $1
                     AND "projectId" = $2
                     AND "hasAcceptedInvitation" = false
                     AND "deletedAt" IS NULL"#,
            )
            .bind(user_id)
            .bind(project_id)
            .execute(&deps.pool)
            .await
            {
                Ok(done) if done.rows_affected() > 0 => {
                    accepted_rows += done.rows_affected();
                    drop_user_project_permission_cache(deps, user_id, project_id).await;
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::error!(
                        %user_id,
                        %project_id,
                        error = %err,
                        "AcceptPendingTeamInvitationsOfProjectMembers: failed accepting invitations"
                    );
                }
            }
        }
        if (len as i64) < page_size {
            break;
        }
        cursor = last;
    }

    tracing::info!(
        "AcceptPendingTeamInvitationsOfProjectMembers: accepted {accepted_rows} pending invitation(s)."
    );
    Ok(())
}

// ============================================================================
// 8. AddTelemetryServiceMetricsPermissions (#127)
// ============================================================================

const READ_TRACES_PERM: &str = "ReadTelemetryServiceTraces";
const READ_METRICS_PERM: &str = "ReadTelemetryServiceMetrics";
const TELEMETRY_METRICS_INPUT_PERMS: &[&str] = &[
    "ReadTelemetryServiceTraces",
    "ReadTelemetryServiceMetrics",
    "CreateTelemetryServiceTraces",
    "CreateTelemetryServiceMetrics",
    "DeleteTelemetryServiceTraces",
    "DeleteTelemetryServiceMetrics",
];

#[derive(Debug, Clone)]
pub(crate) struct MetricPermissionGrant {
    pub row_id: Option<Uuid>,
    pub grantee_id: Uuid,
    pub project_id: Uuid,
    pub permission: String,
    pub is_block: bool,
    pub scope: Option<String>,
    pub label_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlannedMetricCopy {
    pub grantee_id: Uuid,
    pub project_id: Uuid,
    pub scope: Option<String>,
    pub label_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlannedMetricUpdate {
    pub row_id: Uuid,
    pub grantee_id: Uuid,
    pub project_id: Uuid,
    pub scope: Option<String>,
    pub label_ids: Vec<Uuid>,
}

#[derive(Debug, Default)]
pub(crate) struct MetricPermissionPlan {
    pub copies: Vec<PlannedMetricCopy>,
    pub updates: Vec<PlannedMetricUpdate>,
    pub conflicts: usize,
}

fn metric_reach(scope: Option<&str>, label_ids: &[Uuid]) -> String {
    if scope == Some("Owned") {
        return "owned".to_string();
    }
    if label_ids.is_empty() {
        return "all".to_string();
    }
    let mut sorted: Vec<String> = label_ids.iter().map(Uuid::to_string).collect();
    sorted.sort();
    sorted.dedup();
    format!("labels:{}", sorted.join(","))
}

pub(crate) fn plan_metric_permission_copies(
    grants: &[MetricPermissionGrant],
) -> MetricPermissionPlan {
    let mut allows: HashMap<(Uuid, String), MetricPermissionGrant> = HashMap::new();
    let mut labelled_metric_blocks: HashSet<Uuid> = HashSet::new();

    for grant in grants {
        if grant.is_block {
            if grant.permission == READ_METRICS_PERM && !grant.label_ids.is_empty() {
                labelled_metric_blocks.insert(grant.grantee_id);
            }
        } else {
            allows
                .entry((grant.grantee_id, grant.permission.clone()))
                .or_insert_with(|| grant.clone());
        }
    }

    let mut plan = MetricPermissionPlan::default();
    for grant in grants {
        if grant.is_block || grant.permission != READ_TRACES_PERM {
            continue;
        }
        let target_labels = if grant.scope.as_deref() == Some("Owned") {
            Vec::new()
        } else {
            grant.label_ids.clone()
        };
        let target_reach = metric_reach(grant.scope.as_deref(), &target_labels);

        if let Some(existing) = allows.get(&(grant.grantee_id, READ_METRICS_PERM.to_string())) {
            let existing_reach = metric_reach(existing.scope.as_deref(), &existing.label_ids);
            if existing_reach == target_reach {
                continue;
            }
            let Some(existing_row_id) = existing.row_id else {
                continue;
            };
            if !target_labels.is_empty() && labelled_metric_blocks.contains(&grant.grantee_id) {
                plan.conflicts += 1;
                continue;
            }
            plan.updates.push(PlannedMetricUpdate {
                row_id: existing_row_id,
                grantee_id: grant.grantee_id,
                project_id: grant.project_id,
                scope: grant.scope.clone(),
                label_ids: target_labels,
            });
        } else {
            if !target_labels.is_empty() && labelled_metric_blocks.contains(&grant.grantee_id) {
                plan.conflicts += 1;
                continue;
            }
            plan.copies.push(PlannedMetricCopy {
                grantee_id: grant.grantee_id,
                project_id: grant.project_id,
                scope: grant.scope.clone(),
                label_ids: target_labels.clone(),
            });
            allows.insert(
                (grant.grantee_id, READ_METRICS_PERM.to_string()),
                MetricPermissionGrant {
                    row_id: None,
                    grantee_id: grant.grantee_id,
                    project_id: grant.project_id,
                    permission: READ_METRICS_PERM.to_string(),
                    is_block: false,
                    scope: grant.scope.clone(),
                    label_ids: target_labels,
                },
            );
        }
    }

    plan
}

async fn add_telemetry_service_metrics_permissions(deps: &ExecutorDeps) -> Result<(), String> {
    let mut affected_team_projects: HashSet<(Uuid, Uuid)> = HashSet::new();
    let mut affected_api_key_projects: HashSet<Uuid> = HashSet::new();

    // --- Teams ---
    let team_rows = sqlx::query(
        r#"SELECT tp."_id", tp."projectId", tp."teamId", tp."permission",
                  COALESCE(tp."isBlockPermission", false) AS "isBlockPermission",
                  tp."scope",
                  COALESCE(t."isPermissionsEditable", true) AS "isEditable"
           FROM "TeamPermission" tp
           LEFT JOIN "Team" t ON t."_id" = tp."teamId"
           WHERE tp."deletedAt" IS NULL
             AND tp."permission" = ANY($1::text[])
           ORDER BY tp."_id" ASC"#,
    )
    .bind(TELEMETRY_METRICS_INPUT_PERMS)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    let mut team_perm_ids: Vec<Uuid> = Vec::with_capacity(team_rows.len());
    let mut team_editable: HashMap<Uuid, bool> = HashMap::new();
    for row in &team_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        team_perm_ids.push(id);
        if let Ok(Some(tid)) = row.try_get::<Option<Uuid>, _>("teamId") {
            let editable: bool = row.try_get("isEditable").unwrap_or(true);
            team_editable.insert(tid, editable);
        }
    }

    let mut team_labels: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if !team_perm_ids.is_empty() {
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "teamPermissionId", "labelId"
               FROM "TeamPermissionLabel"
               WHERE "teamPermissionId" = ANY($1::uuid[])"#,
        )
        .bind(&team_perm_ids)
        .fetch_all(&deps.pool)
        .await
        .map_err(|err| err.to_string())?;
        for (pid, lid) in rows {
            team_labels.entry(pid).or_default().push(lid);
        }
    }

    let mut team_grants = Vec::with_capacity(team_rows.len());
    for row in team_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        let (Ok(Some(project_id)), Ok(Some(team_id))) = (
            row.try_get::<Option<Uuid>, _>("projectId"),
            row.try_get::<Option<Uuid>, _>("teamId"),
        ) else {
            continue;
        };
        team_grants.push(MetricPermissionGrant {
            row_id: Some(id),
            grantee_id: team_id,
            project_id,
            permission: row.try_get("permission").unwrap_or_default(),
            is_block: row.try_get("isBlockPermission").unwrap_or(false),
            scope: row.try_get("scope").ok().flatten(),
            label_ids: team_labels.remove(&id).unwrap_or_default(),
        });
    }

    let team_plan = plan_metric_permission_copies(&team_grants);
    for copy in &team_plan.copies {
        if !team_editable.get(&copy.grantee_id).copied().unwrap_or(true) {
            continue;
        }
        let new_id = Uuid::new_v4();
        let scope = copy.scope.as_deref().unwrap_or("All");
        if let Err(err) = sqlx::query(
            r#"INSERT INTO "TeamPermission" (
                   "_id", "version", "projectId", "teamId", "permission",
                   "isBlockPermission", "scope", "createdByActorType"
               ) VALUES ($1, 1, $2, $3, $4, false, $5, 'System')"#,
        )
        .bind(new_id)
        .bind(copy.project_id)
        .bind(copy.grantee_id)
        .bind(READ_METRICS_PERM)
        .bind(scope)
        .execute(&deps.pool)
        .await
        {
            tracing::error!(team_id = %copy.grantee_id, error = %err, "AddTelemetryServiceMetricsPermissions: copy failed");
            continue;
        }
        for &lid in &copy.label_ids {
            let _ = sqlx::query(
                r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
                   VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
            )
            .bind(new_id)
            .bind(lid)
            .execute(&deps.pool)
            .await;
        }
        affected_team_projects.insert((copy.grantee_id, copy.project_id));
    }

    for upd in &team_plan.updates {
        if !team_editable.get(&upd.grantee_id).copied().unwrap_or(true) {
            continue;
        }
        let scope = upd.scope.as_deref().unwrap_or("All");
        let res: Result<(), sqlx::Error> = async {
            let mut tx = deps.pool.begin().await?;
            sqlx::query(
                r#"UPDATE "TeamPermission"
                   SET "scope" = $2, "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(upd.row_id)
            .bind(scope)
            .execute(&mut *tx)
            .await?;
            sqlx::query(r#"DELETE FROM "TeamPermissionLabel" WHERE "teamPermissionId" = $1"#)
                .bind(upd.row_id)
                .execute(&mut *tx)
                .await?;
            for &lid in &upd.label_ids {
                sqlx::query(
                    r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
                       VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                )
                .bind(upd.row_id)
                .bind(lid)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await
        }
        .await;
        if let Err(err) = res {
            tracing::error!(row_id = %upd.row_id, error = %err, "AddTelemetryServiceMetricsPermissions: update failed");
        } else {
            affected_team_projects.insert((upd.grantee_id, upd.project_id));
        }
    }

    // --- API Keys ---
    let key_rows = sqlx::query(
        r#"SELECT "_id", "projectId", "apiKeyId", "permission",
                  COALESCE("isBlockPermission", false) AS "isBlockPermission"
           FROM "ApiKeyPermission"
           WHERE "deletedAt" IS NULL
             AND "permission" = ANY($1::text[])
           ORDER BY "_id" ASC"#,
    )
    .bind(TELEMETRY_METRICS_INPUT_PERMS)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    let key_perm_ids: Vec<Uuid> = key_rows
        .iter()
        .filter_map(|r| r.try_get::<Uuid, _>("_id").ok())
        .collect();
    let mut key_labels: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if !key_perm_ids.is_empty() {
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "apiKeyPermissionId", "labelId"
               FROM "ApiKeyPermissionLabel"
               WHERE "apiKeyPermissionId" = ANY($1::uuid[])"#,
        )
        .bind(&key_perm_ids)
        .fetch_all(&deps.pool)
        .await
        .map_err(|err| err.to_string())?;
        for (pid, lid) in rows {
            key_labels.entry(pid).or_default().push(lid);
        }
    }

    let mut key_grants = Vec::with_capacity(key_rows.len());
    for row in key_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        let (Ok(Some(project_id)), Ok(Some(api_key_id))) = (
            row.try_get::<Option<Uuid>, _>("projectId"),
            row.try_get::<Option<Uuid>, _>("apiKeyId"),
        ) else {
            continue;
        };
        key_grants.push(MetricPermissionGrant {
            row_id: Some(id),
            grantee_id: api_key_id,
            project_id,
            permission: row.try_get("permission").unwrap_or_default(),
            is_block: row.try_get("isBlockPermission").unwrap_or(false),
            scope: None,
            label_ids: key_labels.remove(&id).unwrap_or_default(),
        });
    }

    let key_plan = plan_metric_permission_copies(&key_grants);
    for copy in &key_plan.copies {
        let new_id = Uuid::new_v4();
        if let Err(err) = sqlx::query(
            r#"INSERT INTO "ApiKeyPermission" (
                   "_id", "version", "projectId", "apiKeyId", "permission",
                   "isBlockPermission", "createdByActorType"
               ) VALUES ($1, 1, $2, $3, $4, false, 'System')"#,
        )
        .bind(new_id)
        .bind(copy.project_id)
        .bind(copy.grantee_id)
        .bind(READ_METRICS_PERM)
        .execute(&deps.pool)
        .await
        {
            tracing::error!(api_key_id = %copy.grantee_id, error = %err, "AddTelemetryServiceMetricsPermissions: API key copy failed");
            continue;
        }
        for &lid in &copy.label_ids {
            let _ = sqlx::query(
                r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId")
                   VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
            )
            .bind(new_id)
            .bind(lid)
            .execute(&deps.pool)
            .await;
        }
        affected_api_key_projects.insert(copy.project_id);
    }

    for upd in &key_plan.updates {
        let res: Result<(), sqlx::Error> = async {
            let mut tx = deps.pool.begin().await?;
            sqlx::query(r#"DELETE FROM "ApiKeyPermissionLabel" WHERE "apiKeyPermissionId" = $1"#)
                .bind(upd.row_id)
                .execute(&mut *tx)
                .await?;
            for &lid in &upd.label_ids {
                sqlx::query(
                    r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId")
                       VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                )
                .bind(upd.row_id)
                .bind(lid)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await
        }
        .await;
        if let Err(err) = res {
            tracing::error!(row_id = %upd.row_id, error = %err, "AddTelemetryServiceMetricsPermissions: API key update failed");
        } else {
            affected_api_key_projects.insert(upd.project_id);
        }
    }

    drop_team_members_permission_cache(deps, &affected_team_projects).await;
    bump_api_key_permission_generations(deps, &affected_api_key_projects).await;

    tracing::info!(
        team_copies = team_plan.copies.len(),
        team_updates = team_plan.updates.len(),
        team_conflicts = team_plan.conflicts,
        key_copies = key_plan.copies.len(),
        key_updates = key_plan.updates.len(),
        key_conflicts = key_plan.conflicts,
        "AddTelemetryServiceMetricsPermissions completed."
    );
    Ok(())
}

// ============================================================================
// 9. NotifyOwnersOfStoppedApiKeysAndScim (#132)
// ============================================================================

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

async fn load_project_owner_emails(pool: &PgPool, project_id: Uuid) -> Result<Vec<String>, String> {
    let perm_rows = sqlx::query(
        r#"SELECT tp."teamId",
                  COALESCE(tp."isBlockPermission", false) AS "isBlockPermission",
                  EXISTS (
                      SELECT 1 FROM "TeamPermissionLabel" tpl
                      WHERE tpl."teamPermissionId" = tp."_id"
                  ) AS "hasLabels"
           FROM "TeamPermission" tp
           WHERE tp."projectId" = $1
             AND tp."permission" = 'ProjectOwner'
             AND tp."deletedAt" IS NULL
             AND tp."teamId" IS NOT NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|err| err.to_string())?;

    let mut allow_teams: HashSet<Uuid> = HashSet::new();
    let mut block_teams: HashSet<Uuid> = HashSet::new();
    for row in perm_rows {
        let team_id: Uuid = row.try_get("teamId").map_err(|err| err.to_string())?;
        let is_block: bool = row.try_get("isBlockPermission").unwrap_or(false);
        let has_labels: bool = row.try_get("hasLabels").unwrap_or(false);
        if is_block {
            if !has_labels {
                block_teams.insert(team_id);
            }
        } else {
            allow_teams.insert(team_id);
        }
    }
    if allow_teams.is_empty() {
        return Ok(Vec::new());
    }

    let all_teams: Vec<Uuid> = allow_teams.union(&block_teams).copied().collect();
    let member_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "userId", "teamId"
           FROM "TeamMember"
           WHERE "projectId" = $1
             AND "teamId" = ANY($2::uuid[])
             AND "hasAcceptedInvitation" = true
             AND "deletedAt" IS NULL
             AND "userId" IS NOT NULL"#,
    )
    .bind(project_id)
    .bind(&all_teams)
    .fetch_all(pool)
    .await
    .map_err(|err| err.to_string())?;

    let mut teams_by_user: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (uid, tid) in member_rows {
        teams_by_user.entry(uid).or_default().push(tid);
    }
    let owner_ids: Vec<Uuid> = teams_by_user
        .into_iter()
        .filter(|(_, teams)| {
            teams.iter().any(|t| allow_teams.contains(t))
                && !teams.iter().any(|t| block_teams.contains(t))
        })
        .map(|(uid, _)| uid)
        .collect();
    if owner_ids.is_empty() {
        return Ok(Vec::new());
    }

    let emails: Vec<String> = sqlx::query_scalar(
        r#"SELECT DISTINCT "email"
           FROM "User"
           WHERE "_id" = ANY($1::uuid[])
             AND "deletedAt" IS NULL
             AND "email" IS NOT NULL
             AND "email" <> ''"#,
    )
    .bind(&owner_ids)
    .fetch_all(pool)
    .await
    .map_err(|err| err.to_string())?;
    Ok(emails)
}

async fn notify_owners_of_stopped_api_keys_and_scim(deps: &ExecutorDeps) -> Result<(), String> {
    if !crate::billing_enabled(&deps.env) {
        return Ok(());
    }

    let env_pairs: Vec<(String, String)> = [
        "SUBSCRIPTION_PLAN_FREE",
        "SUBSCRIPTION_PLAN_GROWTH",
        "SUBSCRIPTION_PLAN_SCALE",
        "SUBSCRIPTION_PLAN_ENTERPRISE",
    ]
    .into_iter()
    .filter_map(|k| Some((k.to_string(), deps.env.get(k)?.to_string())))
    .collect();
    let plans = SubscriptionPlans::from_env(env_pairs);
    let now = Utc::now();

    let project_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "projectId" FROM "ApiKey"
           WHERE "deletedAt" IS NULL AND "projectId" IS NOT NULL AND "expiresAt" > $1
           UNION
           SELECT "projectId" FROM "ProjectSCIM"
           WHERE "deletedAt" IS NULL AND "projectId" IS NOT NULL
           UNION
           SELECT "projectId" FROM "StatusPageSCIM"
           WHERE "deletedAt" IS NULL AND "projectId" IS NOT NULL"#,
    )
    .bind(now)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    let mail = deps.effective_mail_service();
    let dashboard_base = deps.public_base_url();
    let mut notified: usize = 0;

    for project_id in project_ids {
        let project_row = match sqlx::query(
            r#"SELECT "name", "paymentProviderPlanId"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        {
            Ok(Some(r)) => r,
            _ => continue,
        };
        let plan_id: Option<String> = project_row.try_get("paymentProviderPlanId").ok().flatten();
        let Some(plan_id) = plan_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let Ok(plan_name) = plans.plan_type(plan_id) else {
            continue;
        };
        let api_key_allowed = plans
            .is_feature_accessible_on_current_plan("Growth", plan_name)
            .unwrap_or(true);
        let scim_allowed = plans
            .is_feature_accessible_on_current_plan("Scale", plan_name)
            .unwrap_or(true);
        if api_key_allowed && scim_allowed {
            continue;
        }

        let api_keys_count: i64 = if !api_key_allowed {
            sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "ApiKey"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "expiresAt" > now()"#,
            )
            .bind(project_id)
            .fetch_one(&deps.pool)
            .await
            .unwrap_or(0)
        } else {
            0
        };
        let scim_count: i64 = if !scim_allowed {
            let p: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "ProjectSCIM"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_one(&deps.pool)
            .await
            .unwrap_or(0);
            let sp: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "StatusPageSCIM"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_one(&deps.pool)
            .await
            .unwrap_or(0);
            p + sp
        } else {
            0
        };

        if api_keys_count == 0 && scim_count == 0 {
            continue;
        }

        let owner_emails = match load_project_owner_emails(&deps.pool, project_id).await {
            Ok(emails) if !emails.is_empty() => emails,
            _ => continue,
        };

        let claimed_at = Utc::now();
        let claimed: Option<Uuid> = match sqlx::query_scalar(
            r#"WITH "updated" AS (
                   UPDATE "Project"
                   SET "planCutoffNoticeSentAt" = $1
                   WHERE "_id" = $2
                     AND "deletedAt" IS NULL
                     AND "planCutoffNoticeSentAt" IS NULL
                   RETURNING "_id"
               ) SELECT "_id" FROM "updated""#,
        )
        .bind(claimed_at)
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        {
            Ok(v) => v,
            Err(_) => continue,
        };
        if claimed.is_none() {
            continue;
        }

        let project_name: String = project_row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_else(|| "your project".to_string());
        let subject = match (api_keys_count > 0, scim_count > 0) {
            (true, true) => {
                format!("API keys stopped working and SCIM stopped adding people in {project_name}")
            }
            (true, false) => format!("API keys stopped working in {project_name}"),
            _ => format!("SCIM stopped adding people in {project_name}"),
        };

        let billing_url = format!(
            "{}/dashboard/{project_id}/settings/billing",
            dashboard_base.trim_end_matches('/')
        );
        let mut paragraphs = Vec::new();
        paragraphs.push(format!(
            "Your project {} is on the {} plan.",
            escape_html(&project_name),
            escape_html(plan_name)
        ));
        if api_keys_count > 0 {
            paragraphs.push(format!(
                "It has {api_keys_count} active API key(s) that require the Growth plan or higher."
            ));
        }
        if scim_count > 0 {
            paragraphs.push(format!(
                "It has {scim_count} active SCIM connection(s) that require the Scale plan or higher."
            ));
        }
        paragraphs.push(format!(
            "Nothing was deleted. Upgrade the project in Project Settings &gt; Billing and Invoices &gt; Billing and they work fully again as they are: <br/> <a href=\"{}\">{}</a>",
            escape_html(&billing_url),
            escape_html(&billing_url)
        ));
        paragraphs.push(
            "Project Owners get this email once, because the project was already below the required plan.".to_string(),
        );
        let message = paragraphs.join(" <br/> <br/> ");

        let mut delivered = 0usize;
        for email in &owner_emails {
            let mut vars = Map::new();
            vars.insert("subject".to_string(), Value::String(subject.clone()));
            vars.insert("message".to_string(), Value::String(message.clone()));
            let outgoing = OutgoingEmail {
                to_email: email.clone(),
                envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("SimpleMessage.hbs".to_string()),
                    vars,
                    body: Some(String::new()),
                    language: None,
                },
                ..OutgoingEmail::default()
            };
            let opts = EmailSendOptions {
                timeout: Some(Duration::from_secs(60)),
                ..EmailSendOptions::default()
            };
            if mail.send(&outgoing, &opts).await.is_ok() {
                delivered += 1;
            }
        }

        if delivered == 0 {
            let _ = sqlx::query(
                r#"UPDATE "Project"
                   SET "planCutoffNoticeSentAt" = NULL
                   WHERE "_id" = $1 AND "planCutoffNoticeSentAt" = $2"#,
            )
            .bind(project_id)
            .bind(claimed_at)
            .execute(&deps.pool)
            .await;
        } else {
            notified += 1;
        }
    }

    tracing::info!("NotifyOwnersOfStoppedApiKeysAndScim: notified {notified} project(s).");
    Ok(())
}

// ============================================================================
// 10. RedactLatestIncomingRequests (#162)
// ============================================================================

fn should_keep_response_content(monitor_steps: Option<&Value>) -> bool {
    let Some(steps) = monitor_steps
        .and_then(Value::as_object)
        .and_then(|o| o.get("value").or(monitor_steps))
        .and_then(Value::as_object)
        .and_then(|v| v.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    steps.iter().any(|step| {
        step.as_object()
            .and_then(|o| o.get("value").and_then(Value::as_object).or(Some(o)))
            .and_then(|s| s.get("doNotRedactResponseContent"))
            .and_then(Value::as_bool)
            == Some(true)
    })
}

async fn redact_latest_incoming_requests(pool: &PgPool) -> Result<(), String> {
    redact_latest_incoming_requests_with_page_size(pool, PAGE_SIZE).await
}

async fn redact_latest_incoming_requests_with_page_size(
    pool: &PgPool,
    page_size: i64,
) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut rewritten: u64 = 0;

    loop {
        let ids: Vec<Uuid> = match after_id {
            Some(cursor) => sqlx::query_scalar(
                r#"SELECT "_id" FROM "Monitor"
                   WHERE "incomingMonitorRequest" IS NOT NULL
                     AND "deletedAt" IS NULL
                     AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(page_size)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?,
            None => sqlx::query_scalar(
                r#"SELECT "_id" FROM "Monitor"
                   WHERE "incomingMonitorRequest" IS NOT NULL
                     AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(page_size)
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?,
        };

        if ids.is_empty() {
            break;
        }
        let len = ids.len();
        let last = ids.last().copied();

        for monitor_id in ids {
            let row = match sqlx::query(
                r#"SELECT "incomingMonitorRequest",
                          "incomingMonitorRequestAsReceived",
                          "monitorSteps"
                   FROM "Monitor"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(monitor_id)
            .fetch_optional(pool)
            .await
            {
                Ok(Some(r)) => r,
                Ok(None) => continue,
                Err(err) => {
                    tracing::error!(
                        %monitor_id,
                        error = %err,
                        "RedactLatestIncomingRequests: failed reading monitor"
                    );
                    continue;
                }
            };
            let current_req: Option<Value> = row.try_get("incomingMonitorRequest").ok().flatten();
            let Some(current_req) = current_req else {
                continue;
            };
            let current_as_received: Option<Value> = row
                .try_get("incomingMonitorRequestAsReceived")
                .ok()
                .flatten();
            let monitor_steps: Option<Value> = row.try_get("monitorSteps").ok().flatten();

            let keep_response = should_keep_response_content(monitor_steps.as_ref());
            let as_received = current_as_received
                .clone()
                .unwrap_or_else(|| current_req.clone());
            let storable_as_received = to_storable_json(&as_received);
            let storable_readers_copy =
                to_storable_json(&readers_copy_for(&as_received, keep_response));

            match sqlx::query(
                r#"UPDATE "Monitor"
                   SET "incomingMonitorRequest" = $1::jsonb,
                       "incomingMonitorRequestAsReceived" = $2::jsonb
                   WHERE "_id" = $3
                     AND "deletedAt" IS NULL
                     AND "incomingMonitorRequest" IS NOT DISTINCT FROM $4::jsonb
                     AND "incomingMonitorRequestAsReceived" IS NOT DISTINCT FROM $5::jsonb"#,
            )
            .bind(&storable_readers_copy)
            .bind(&storable_as_received)
            .bind(monitor_id)
            .bind(&current_req)
            .bind(&current_as_received)
            .execute(pool)
            .await
            {
                Ok(done) => rewritten += done.rows_affected(),
                Err(err) => {
                    tracing::error!(
                        %monitor_id,
                        error = %err,
                        "RedactLatestIncomingRequests: failed updating monitor"
                    );
                }
            }
        }

        if (len as i64) < page_size {
            break;
        }
        after_id = last;
    }

    tracing::info!("RedactLatestIncomingRequests: rewrote {rewritten} monitor row(s).");
    Ok(())
}

// ============================================================================
// 11. MaskWebhookAddressesInLogs (#189)
// ============================================================================

async fn mask_webhook_addresses_in_logs(pool: &PgPool) -> Result<(), String> {
    let ok = mask_all_webhook_addresses_in_logs(pool).await;
    tracing::info!(
        all_pages_masked = ok,
        "MaskWebhookAddressesInLogs completed."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_config::EnvSource;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};

    #[test]
    fn plan_metric_permission_copies_respects_owned_scope_and_labelled_block_conflicts() {
        let project = Uuid::new_v4();
        let team_copy = Uuid::new_v4();
        let team_conflict = Uuid::new_v4();
        let team_owned = Uuid::new_v4();
        let label = Uuid::new_v4();

        let grants = vec![
            MetricPermissionGrant {
                row_id: Some(Uuid::new_v4()),
                grantee_id: team_copy,
                project_id: project,
                permission: READ_TRACES_PERM.to_string(),
                is_block: false,
                scope: Some("All".to_string()),
                label_ids: vec![label],
            },
            MetricPermissionGrant {
                row_id: Some(Uuid::new_v4()),
                grantee_id: team_conflict,
                project_id: project,
                permission: READ_TRACES_PERM.to_string(),
                is_block: false,
                scope: Some("All".to_string()),
                label_ids: vec![label],
            },
            MetricPermissionGrant {
                row_id: Some(Uuid::new_v4()),
                grantee_id: team_conflict,
                project_id: project,
                permission: READ_METRICS_PERM.to_string(),
                is_block: true,
                scope: Some("All".to_string()),
                label_ids: vec![label],
            },
            MetricPermissionGrant {
                row_id: Some(Uuid::new_v4()),
                grantee_id: team_owned,
                project_id: project,
                permission: READ_TRACES_PERM.to_string(),
                is_block: false,
                scope: Some("Owned".to_string()),
                label_ids: vec![label],
            },
        ];

        let plan = plan_metric_permission_copies(&grants);
        assert_eq!(plan.conflicts, 1);
        assert_eq!(plan.copies.len(), 2);
        let owned_copy = plan.copies.iter().find(|c| c.grantee_id == team_owned);
        assert!(owned_copy.is_some_and(|c| c.label_ids.is_empty()));
        let labelled_copy = plan.copies.iter().find(|c| c.grantee_id == team_copy);
        assert!(labelled_copy.is_some_and(|c| c.label_ids == vec![label]));
    }

    #[tokio::test]
    async fn pre17_access_billing_cursor_pagination_and_billing_switches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        crate::test_logged();
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let billing_env = ou_config::EnvSource::from_pairs([("BILLING_ENABLED", "true")]);
        let deps = ExecutorDeps::new(pool.clone(), service, Arc::new(LocalCacheBackend::new(32)))
            .with_env(billing_env);

        migrate_to_metered_subscription(&deps).await?;
        update_active_monitor_count_to_billing_provider(&deps).await?;

        let project_id = Uuid::new_v4();
        let u1 = Uuid::new_v4();
        let u2 = Uuid::new_v4();
        let team1 = Uuid::new_v4();
        let team2 = Uuid::new_v4();
        let sp = Uuid::new_v4();
        let dom1 = Uuid::new_v4();
        let dom2 = Uuid::new_v4();
        let ms = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'AccPag', 'acc-pag')"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified")
               VALUES
                 ($1, 1, 'acc1@example.com', 'acc1', true),
                 ($2, 1, 'acc2@example.com', 'acc2', true)"#,
        )
        .bind(u1)
        .bind(u2)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES
                 ($1, 1, $3, 'T1', 'acc-t1'),
                 ($2, 1, $3, 'T2', 'acc-t2')"#,
        )
        .bind(team1)
        .bind(team2)
        .bind(project_id)
        .execute(&pool)
        .await?;
        for uid in [u1, u2] {
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES
                     ($1, 1, $3, $4, $6, true),
                     ($2, 1, $3, $5, $6, false)"#,
            )
            .bind(Uuid::new_v4())
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(team1)
            .bind(team2)
            .bind(uid)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'SP', 'acc-sp')"#,
        )
        .bind(sp)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "slug", "domainVerificationText", "isVerified")
               VALUES
                 ($1, 1, $3, 'a.example.test', 'a-example-test', 'verify-a', true),
                 ($2, 1, $3, 'b.example.test', 'b-example-test', 'verify-b', true)"#,
        )
        .bind(dom1)
        .bind(dom2)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageDomain" ("_id", "version", "projectId", "domainId", "statusPageId", "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified", "isCustomCertificate", "isSslOrdered", "isSslProvisioned")
               VALUES
                 ($1, 1, $3, $4, $6, 's1', 's1.a.example.test', 'tok1', false, true, false, false),
                 ($2, 1, $3, $5, $6, 's2', 's2.b.example.test', 'tok2', false, true, false, false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(dom1)
        .bind(dom2)
        .bind(sp)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug")
               VALUES
                 ($1, 1, $3, 'S1', 'acc-s1'),
                 ($2, 1, $3, 'S2', 'acc-s2')"#,
        )
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
               VALUES ($1, 1, $2, 'Up', 'ap-up', '#22c55e', 1, true)"#,
        )
        .bind(ms)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "incomingMonitorRequest")
               VALUES
                 ($1, 1, $3, 'Inc1', 'inc1', 'Incoming Request', $4, '{"requestHeaders":{"authorization":"Bearer secret"}}'::jsonb),
                 ($2, 1, $3, 'Inc2', 'inc2', 'Incoming Request', $4, '{"requestHeaders":{"authorization":"Bearer secret2"}}'::jsonb)"#,
        )
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ms)
        .execute(&pool)
        .await?;

        migrate_default_user_notification_rule_with_page_size(&deps, 1).await?;
        generate_new_certs_for_status_page_with_page_size(&deps, 1).await?;
        refresh_on_call_schedules_to_add_current_user_on_roster_with_page_size(
            &deps,
            "test-secret",
            None,
            1,
        )
        .await?;
        accept_pending_team_invitations_of_project_members_with_page_size(&deps, 1).await?;
        redact_latest_incoming_requests_with_page_size(&pool, 1).await?;

        let still_pending: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "TeamMember" WHERE "projectId" = $1 AND "hasAcceptedInvitation" = false"#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(still_pending, 0);

        // Billing-enabled no-op logging branches
        let mut billing_deps = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&deps.service),
            Arc::clone(&deps.cache),
        );
        billing_deps.env = Arc::new(EnvSource::from_pairs([("BILLING_ENABLED", "true")]));
        migrate_to_metered_subscription(&billing_deps).await?;
        update_active_monitor_count_to_billing_provider(&billing_deps).await?;

        // GrantReadMetricsToTraceReaders: seed TeamPermission + ApiKeyPermission with ReadTraces -> copies ReadMetrics
        let team_id = Uuid::new_v4();
        let api_key_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'TraceTeam', 'trace-team')"#,
        )
        .bind(team_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
               VALUES ($1, 1, $2, $3, $4, false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(READ_TRACES_PERM)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "apiKey", "expiresAt")
               VALUES ($1, 1, $2, 'TraceKey', 'trace-key', $3, now() + interval '30 days')"#,
        )
        .bind(api_key_id)
        .bind(project_id)
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ApiKeyPermission" ("_id", "version", "projectId", "apiKeyId", "permission", "isBlockPermission")
               VALUES ($1, 1, $2, $3, $4, false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(api_key_id)
        .bind(READ_TRACES_PERM)
        .execute(&pool)
        .await?;
        add_telemetry_service_metrics_permissions(&deps).await?;
        let metric_team_perms: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "TeamPermission" WHERE "teamId" = $1 AND "permission" = $2"#,
        )
        .bind(team_id)
        .bind(READ_METRICS_PERM)
        .fetch_one(&pool)
        .await?;
        assert_eq!(metric_team_perms, 1);

        // Dead-pool error paths across access/billing migrations
        let dead_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(25))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let dead_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(dead_pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let dead_deps = ExecutorDeps::new(
            dead_pool.clone(),
            dead_service,
            Arc::new(LocalCacheBackend::new(8)),
        );
        assert!(migrate_default_user_notification_rule(&dead_deps)
            .await
            .is_err());
        assert!(generate_new_certs_for_status_page(&dead_deps)
            .await
            .is_err());
        assert!(
            refresh_on_call_schedules_to_add_current_user_on_roster(&dead_deps, "sec", None)
                .await
                .is_err()
        );
        assert!(
            add_scheduled_maintenance_template_owner_permissions(&dead_deps)
                .await
                .is_err()
        );
        assert!(
            accept_pending_team_invitations_of_project_members(&dead_deps)
                .await
                .is_err()
        );
        assert!(add_telemetry_service_metrics_permissions(&dead_deps)
            .await
            .is_err());
        assert!(redact_latest_incoming_requests(&dead_pool).await.is_err());
        // MaskWebhookAddressesInLogs logs and returns Ok(()) even when a page fails
        mask_webhook_addresses_in_logs(&dead_pool).await?;
        Ok(())
    }
}
