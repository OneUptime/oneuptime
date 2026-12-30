//! Notification rules, billing migrations, custom domain certs, and schedule rosters.

use super::*;

// ============================================================================
// 1. MigrateDefaultUserNotificationRule (#1)
// ============================================================================

fn mint_placeholder_verification_code() -> String {
    let mut entropy = [0u8; 32];
    entropy[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    entropy[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    sha256_hex(&entropy)
}

pub(super) async fn migrate_default_user_notification_rule(
    deps: &ExecutorDeps,
) -> Result<(), String> {
    migrate_default_user_notification_rule_with_page_size(deps, PAGE_SIZE).await
}

pub(super) async fn migrate_default_user_notification_rule_with_page_size(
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

pub(super) async fn migrate_to_metered_subscription(deps: &ExecutorDeps) -> Result<(), String> {
    if !crate::billing_enabled(&deps.env) {
        return Ok(());
    }
    tracing::info!(
        "MigrateToMeteredSubscription: BILLING_ENABLED=true; legacy Stripe pre-metered migration already superseded by live metered billing sync."
    );
    Ok(())
}

pub(super) async fn update_active_monitor_count_to_billing_provider(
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

pub(super) async fn generate_new_certs_for_status_page(deps: &ExecutorDeps) -> Result<(), String> {
    generate_new_certs_for_status_page_with_page_size(deps, PAGE_SIZE).await
}

pub(super) async fn generate_new_certs_for_status_page_with_page_size(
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

pub(super) async fn refresh_on_call_schedules_to_add_current_user_on_roster(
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

pub(super) async fn refresh_on_call_schedules_to_add_current_user_on_roster_with_page_size(
    deps: &ExecutorDeps,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    page_size: i64,
) -> Result<(), String> {
    let oncall_store = PgOnCallStore::for_server(
        deps.pool.clone(),
        encryption_secret.to_string(),
        previous_encryption_secret.map(str::to_string),
        Arc::clone(&deps.milestones),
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
