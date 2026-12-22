//! PostgreSQL `ProjectStore` implementation split into `products_onboarding`, `helpers`,
//! and `checklist_paging`.

mod checklist_paging;
mod helpers;
mod products_onboarding;

pub use products_onboarding::{
    hidden_products_of, onboarding_state_json, onboarding_state_of, visible_products_of,
    ALWAYS_SHOWN_PRODUCTS, PRODUCT_KEYS,
};

use self::helpers::*;
use super::{at, count4, failed, id_of, int4, nonempty, PgCoreStore, SYSTEM_ACTOR};
use crate::state::{
    LegacyChecklistCounts, MemberOnboardingState, ProjectPlanLimits, ProjectRecord, ProjectStore,
    ProjectWelcomeChecklistRow, TeamMemberRecord, TeamRecord, WelcomeChecklistMutation,
};
use crate::DomainError;
use async_trait::async_trait;
use chrono::Utc;
use ou_auth::default_notification_settings::seed_default_notification_settings_for_user;
use ou_db_pg::Slug;
use serde_json::{json, Value};
use std::collections::HashMap;
use tracing::warn;
use uuid::Uuid;

#[async_trait]
impl ProjectStore for PgCoreStore {
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, DomainError> {
        let Some(id) = id_of(project_id) else {
            return Ok(None);
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{SELECT_PROJECTS} AND "_id" = $1"#
        )))
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(self.projects_from(rows).await?.pop())
    }

    async fn get_project_plan_limits(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectPlanLimits>, DomainError> {
        let Some(id) = id_of(project_id) else {
            return Ok(None);
        };
        let row: Option<(Option<String>, Option<i32>)> = sqlx::query_as(
            r#"SELECT "paymentProviderPlanId", "activeMonitorsLimit" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(row.map(|(plan_id, limit)| ProjectPlanLimits {
            payment_provider_plan_id: plan_id,
            active_monitors_limit: limit.map(i64::from),
        }))
    }

    async fn upsert_project(&self, project: ProjectRecord) -> Result<(), DomainError> {
        let id = id_of(&project.id)
            .ok_or_else(|| DomainError::BadData("A project's ID must be a UUID.".to_string()))?;
        if project.is_deleted {
            // Node deletes a project outright (`DatabaseService._deleteBy`);
            // what hangs off it goes with it by its foreign keys.
            sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            return Ok(());
        }
        let numbering = &project.numbering;
        let hidden_list = hidden_products_of(&project.visible_products);
        let hidden = json!(&hidden_list);
        let explicit_product_settings = project.product_settings_raw.as_ref().and_then(|raw| {
            let raw_hidden: Vec<&str> = raw
                .get("hidden")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let same = raw_hidden.len() == hidden_list.len()
                && hidden_list.iter().all(|h| raw_hidden.contains(h));
            same.then(|| raw.clone())
        });
        let default_config = ProjectRecord::new(&project.id, "").onboarding_config;
        let opt_i32 = |v: Option<u64>, label: &str| -> Result<Option<i32>, DomainError> {
            v.map(|n| count4(n, label)).transpose()
        };
        sqlx::query(
            r#"INSERT INTO "Project" AS p ("_id", "name", "slug", "planName", "trialEndsAt",
               "smsOrCallCurrentBalanceInUSDCents", "aiCurrentBalanceInUSDCents",
               "requireSsoForLogin", "manageSignInWithSso",
               "incidentCounter", "alertCounter", "scheduledMaintenanceCounter",
               "incidentEpisodeCounter", "alertEpisodeCounter", "securityCaseCounter",
               "incidentNumberPrefix", "alertNumberPrefix", "scheduledMaintenanceNumberPrefix",
               "incidentEpisodeNumberPrefix", "alertEpisodeNumberPrefix", "securityCaseNumberPrefix",
               "incidentNumbersStartAt", "incidentEpisodeNumbersStartAt",
               "alertNumbersStartAt", "alertEpisodeNumbersStartAt",
               "scheduledMaintenanceNumbersStartAt", "securityCaseNumbersStartAt",
               "incidentRetentionInDays", "alertRetentionInDays", "productSettings",
               "memberOnboardingConfig",
               "paymentProviderPlanId", "paymentProviderCustomerId",
               "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
               "paymentProviderSubscriptionSeats",
               "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
               "billingMarketplace",
               "enableSmsNotifications", "enableCallNotifications", "enableWhatsAppNotifications",
               "enableAutoRechargeSmsOrCallBalance",
               "autoRechargeSmsOrCallByBalanceInUSD",
               "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD",
               "enableAutoRechargeAiBalance",
               "autoAiRechargeByBalanceInUSD",
               "autoRechargeAiWhenCurrentBalanceFallsInUSD",
               "lowCallAndSMSBalanceNotificationSentToOwners",
               "failedCallAndSMSBalanceChargeNotificationSentToOwners",
               "notEnabledSmsOrCallNotificationSentToOwners",
               "lowAiBalanceNotificationSentToOwners",
               "failedAiBalanceChargeNotificationSentToOwners",
               "notEnabledAiNotificationSentToOwners",
               "maxTelemetryRetentionInDays", "defaultPagingLadder", "gitHubAppInstallationId",
               "sendInvoicesByEmail", "financeAccountingEmail",
               "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
               $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, $29,
               COALESCE($30::jsonb, CASE WHEN $31::jsonb = '[]'::jsonb THEN NULL ELSE jsonb_build_object('hidden', $31::jsonb,
               'keptHiddenWithData', '[]'::jsonb, 'chosenBy', 'member') END),
               CASE WHEN $32::jsonb = $33::jsonb THEN NULL ELSE $32::jsonb END,
               $34, $35, $36, $37, $38, $39, $40, $41,
               $42, $43, $44, $45, $46, $47, $48, $49, $50,
               $51, $52, $53, $54, $55, $56, $57, $58, $59,
               $60, $61,
               1, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
               "planName" = EXCLUDED."planName", "trialEndsAt" = EXCLUDED."trialEndsAt",
               "smsOrCallCurrentBalanceInUSDCents" = EXCLUDED."smsOrCallCurrentBalanceInUSDCents",
               "aiCurrentBalanceInUSDCents" = EXCLUDED."aiCurrentBalanceInUSDCents",
               "requireSsoForLogin" = EXCLUDED."requireSsoForLogin",
               "manageSignInWithSso" = EXCLUDED."manageSignInWithSso",
               "incidentCounter" = EXCLUDED."incidentCounter",
               "alertCounter" = EXCLUDED."alertCounter",
               "scheduledMaintenanceCounter" = EXCLUDED."scheduledMaintenanceCounter",
               "incidentEpisodeCounter" = EXCLUDED."incidentEpisodeCounter",
               "alertEpisodeCounter" = EXCLUDED."alertEpisodeCounter",
               "securityCaseCounter" = EXCLUDED."securityCaseCounter",
               "incidentNumberPrefix" = EXCLUDED."incidentNumberPrefix",
               "alertNumberPrefix" = EXCLUDED."alertNumberPrefix",
               "scheduledMaintenanceNumberPrefix" = EXCLUDED."scheduledMaintenanceNumberPrefix",
               "incidentEpisodeNumberPrefix" = EXCLUDED."incidentEpisodeNumberPrefix",
               "alertEpisodeNumberPrefix" = EXCLUDED."alertEpisodeNumberPrefix",
               "securityCaseNumberPrefix" = EXCLUDED."securityCaseNumberPrefix",
               "incidentNumbersStartAt" = EXCLUDED."incidentNumbersStartAt",
               "incidentEpisodeNumbersStartAt" = EXCLUDED."incidentEpisodeNumbersStartAt",
               "alertNumbersStartAt" = EXCLUDED."alertNumbersStartAt",
               "alertEpisodeNumbersStartAt" = EXCLUDED."alertEpisodeNumbersStartAt",
               "scheduledMaintenanceNumbersStartAt" = EXCLUDED."scheduledMaintenanceNumbersStartAt",
               "securityCaseNumbersStartAt" = EXCLUDED."securityCaseNumbersStartAt",
               "incidentRetentionInDays" = EXCLUDED."incidentRetentionInDays",
               "alertRetentionInDays" = EXCLUDED."alertRetentionInDays",
               "productSettings" = CASE
                 WHEN $30::jsonb IS NOT NULL THEN $30::jsonb
                 WHEN COALESCE(p."productSettings" -> 'hidden', '[]'::jsonb) @> $31::jsonb
                  AND $31::jsonb @> COALESCE(p."productSettings" -> 'hidden', '[]'::jsonb)
                 THEN p."productSettings"
                 ELSE jsonb_build_object('hidden', $31::jsonb, 'keptHiddenWithData',
                   COALESCE(p."productSettings" -> 'keptHiddenWithData', '[]'::jsonb),
                   'chosenBy', 'member') END,
               "memberOnboardingConfig" = CASE
                 WHEN p."memberOnboardingConfig" IS NULL AND $32::jsonb = $33::jsonb THEN NULL
                 ELSE $32::jsonb END,
               "paymentProviderPlanId" = EXCLUDED."paymentProviderPlanId",
               "paymentProviderCustomerId" = EXCLUDED."paymentProviderCustomerId",
               "paymentProviderSubscriptionId" = EXCLUDED."paymentProviderSubscriptionId",
               "paymentProviderMeteredSubscriptionId" = EXCLUDED."paymentProviderMeteredSubscriptionId",
               "paymentProviderSubscriptionSeats" = EXCLUDED."paymentProviderSubscriptionSeats",
               "paymentProviderSubscriptionStatus" = EXCLUDED."paymentProviderSubscriptionStatus",
               "paymentProviderMeteredSubscriptionStatus" = EXCLUDED."paymentProviderMeteredSubscriptionStatus",
               "billingMarketplace" = EXCLUDED."billingMarketplace",
               "enableSmsNotifications" = EXCLUDED."enableSmsNotifications",
               "enableCallNotifications" = EXCLUDED."enableCallNotifications",
               "enableWhatsAppNotifications" = EXCLUDED."enableWhatsAppNotifications",
               "enableAutoRechargeSmsOrCallBalance" = EXCLUDED."enableAutoRechargeSmsOrCallBalance",
               "autoRechargeSmsOrCallByBalanceInUSD" = EXCLUDED."autoRechargeSmsOrCallByBalanceInUSD",
               "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD" = EXCLUDED."autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD",
               "enableAutoRechargeAiBalance" = EXCLUDED."enableAutoRechargeAiBalance",
               "autoAiRechargeByBalanceInUSD" = EXCLUDED."autoAiRechargeByBalanceInUSD",
               "autoRechargeAiWhenCurrentBalanceFallsInUSD" = EXCLUDED."autoRechargeAiWhenCurrentBalanceFallsInUSD",
               "lowCallAndSMSBalanceNotificationSentToOwners" = EXCLUDED."lowCallAndSMSBalanceNotificationSentToOwners",
               "failedCallAndSMSBalanceChargeNotificationSentToOwners" = EXCLUDED."failedCallAndSMSBalanceChargeNotificationSentToOwners",
               "notEnabledSmsOrCallNotificationSentToOwners" = EXCLUDED."notEnabledSmsOrCallNotificationSentToOwners",
               "lowAiBalanceNotificationSentToOwners" = EXCLUDED."lowAiBalanceNotificationSentToOwners",
               "failedAiBalanceChargeNotificationSentToOwners" = EXCLUDED."failedAiBalanceChargeNotificationSentToOwners",
               "notEnabledAiNotificationSentToOwners" = EXCLUDED."notEnabledAiNotificationSentToOwners",
               "maxTelemetryRetentionInDays" = EXCLUDED."maxTelemetryRetentionInDays",
               "defaultPagingLadder" = EXCLUDED."defaultPagingLadder",
               "gitHubAppInstallationId" = EXCLUDED."gitHubAppInstallationId",
               "sendInvoicesByEmail" = EXCLUDED."sendInvoicesByEmail",
               "financeAccountingEmail" = EXCLUDED."financeAccountingEmail",
               "version" = p."version" + 1, "updatedAt" = now()"#,
        )
        .bind(id)
        .bind(&project.name)
        .bind(Slug::get_slug(nonempty(&project.name).unwrap_or("project"), Some(100)))
        .bind(project.plan.as_str())
        .bind(project.trial_ends_at_ms.and_then(at))
        .bind(int4(project.sms_or_call_balance_cents, "The SMS and call balance")?)
        .bind(int4(project.ai_balance_cents, "The AI balance")?)
        .bind(project.require_sso_for_login)
        .bind(project.manage_sign_in_with_sso)
        .bind(count4(numbering.incident_counter, "The incident counter")?)
        .bind(count4(numbering.alert_counter, "The alert counter")?)
        .bind(count4(numbering.scheduled_maintenance_counter, "The scheduled maintenance counter")?)
        .bind(count4(numbering.incident_episode_counter, "The incident episode counter")?)
        .bind(count4(numbering.alert_episode_counter, "The alert episode counter")?)
        .bind(count4(numbering.security_case_counter, "The security case counter")?)
        .bind(nonempty(&numbering.incident_prefix))
        .bind(nonempty(&numbering.alert_prefix))
        .bind(nonempty(&numbering.scheduled_maintenance_prefix))
        .bind(nonempty(&numbering.incident_episode_prefix))
        .bind(nonempty(&numbering.alert_episode_prefix))
        .bind(nonempty(&numbering.security_case_prefix))
        .bind(opt_i32(numbering.incident_numbers_start_at, "Incident start")?)
        .bind(opt_i32(numbering.incident_episode_numbers_start_at, "Incident episode start")?)
        .bind(opt_i32(numbering.alert_numbers_start_at, "Alert start")?)
        .bind(opt_i32(numbering.alert_episode_numbers_start_at, "Alert episode start")?)
        .bind(opt_i32(numbering.scheduled_maintenance_numbers_start_at, "Scheduled maintenance start")?)
        .bind(opt_i32(numbering.security_case_numbers_start_at, "Security case start")?)
        .bind(count4(u64::from(project.retention.incident_days), "The incident retention")?)
        .bind(count4(u64::from(project.retention.alert_days), "The alert retention")?)
        .bind(&explicit_product_settings)
        .bind(&hidden)
        .bind(&project.onboarding_config)
        .bind(&default_config)
        .bind(&project.payment_provider_plan_id)
        .bind(&project.payment_provider_customer_id)
        .bind(&project.payment_provider_subscription_id)
        .bind(&project.payment_provider_metered_subscription_id)
        .bind(project.payment_provider_subscription_seats)
        .bind(&project.payment_provider_subscription_status)
        .bind(&project.payment_provider_metered_subscription_status)
        .bind(&project.billing_marketplace)
        .bind(project.enable_sms_notifications)
        .bind(project.enable_call_notifications)
        .bind(project.enable_whatsapp_notifications)
        .bind(project.enable_auto_recharge_sms_or_call_balance)
        .bind(int4(project.auto_recharge_sms_or_call_by_balance_in_usd, "SMS auto-recharge amount")?)
        .bind(int4(project.auto_recharge_sms_or_call_when_current_balance_falls_in_usd, "SMS auto-recharge threshold")?)
        .bind(project.enable_auto_recharge_ai_balance)
        .bind(int4(project.auto_ai_recharge_by_balance_in_usd, "AI auto-recharge amount")?)
        .bind(int4(project.auto_recharge_ai_when_current_balance_falls_in_usd, "AI auto-recharge threshold")?)
        .bind(project.low_sms_or_call_notification_sent)
        .bind(project.failed_sms_or_call_notification_sent)
        .bind(project.not_enabled_sms_or_call_notification_sent)
        .bind(project.low_ai_notification_sent)
        .bind(project.failed_ai_notification_sent)
        .bind(project.not_enabled_ai_notification_sent)
        .bind(project.max_telemetry_retention_in_days)
        .bind(&project.default_paging_ladder)
        .bind(&project.github_app_installation_id)
        .bind(project.send_invoices_by_email)
        .bind(&project.finance_accounting_email)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        for (user, pins) in &project.user_pinned_products {
            let Some(user) = id_of(user) else { continue };
            // `ProjectUserPreferenceService.setPinnedProducts`, statement for statement.
            sqlx::query(
                r#"INSERT INTO "ProjectUserPreference" ("projectId", "userId", "pinnedProducts", "version")
                   VALUES ($1, $2, $3, 1) ON CONFLICT ("projectId", "userId") DO UPDATE SET
                   "pinnedProducts" = EXCLUDED."pinnedProducts", "updatedAt" = now(),
                   "version" = "ProjectUserPreference"."version" + 1
                   WHERE "ProjectUserPreference"."pinnedProducts" IS DISTINCT FROM EXCLUDED."pinnedProducts""#,
            )
            .bind(id)
            .bind(user)
            .bind(json!(pins))
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        }
        Ok(())
    }

    async fn list_projects(&self) -> Result<Vec<ProjectRecord>, DomainError> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{SELECT_PROJECTS} ORDER BY "createdAt", "_id""#
        )))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        self.projects_from(rows).await
    }

    async fn get_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<MemberOnboardingState, DomainError> {
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(MemberOnboardingState::default());
        };
        let kept: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "memberOnboardingState" FROM "ProjectUserPreference"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(onboarding_state_of(kept.flatten().as_ref()))
    }

    async fn set_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
        state: MemberOnboardingState,
    ) -> Result<(), DomainError> {
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Err(DomainError::BadData(
                "A project's and a user's ID must be UUIDs.".to_string(),
            ));
        };
        let kept: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "memberOnboardingState" FROM "ProjectUserPreference"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let written = onboarding_state_json(&state, kept.flatten().as_ref());
        sqlx::query(
            r#"INSERT INTO "ProjectUserPreference" ("projectId", "userId", "memberOnboardingState", "version")
               VALUES ($1, $2, $3, 1) ON CONFLICT ("projectId", "userId") DO UPDATE SET
               "memberOnboardingState" = EXCLUDED."memberOnboardingState", "updatedAt" = now(),
               "version" = "ProjectUserPreference"."version" + 1"#,
        )
        .bind(project)
        .bind(user)
        .bind(written)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
        let Some(id) = id_of(team_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "shouldHaveAtLeastOneMember" FROM "Team"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.as_ref().map(team_from).transpose().map_err(failed)
    }

    async fn list_teams_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<TeamRecord>, DomainError> {
        let Some(id) = id_of(project_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "shouldHaveAtLeastOneMember" FROM "Team"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt", "_id""#,
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        rows.iter()
            .map(team_from)
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn get_team_member(&self, id: &str) -> Result<Option<TeamMemberRecord>, DomainError> {
        let Some(id) = id_of(id) else {
            return Ok(None);
        };
        Ok(members(self, r#" AND m."_id" = $1"#, Some(id)).await?.pop())
    }

    async fn list_team_members_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError> {
        let Some(id) = id_of(project_id) else {
            return Ok(Vec::new());
        };
        members(self, r#" AND m."projectId" = $1"#, Some(id)).await
    }

    async fn list_team_members_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError> {
        let Some(id) = id_of(user_id) else {
            return Ok(Vec::new());
        };
        members(self, r#" AND m."userId" = $1"#, Some(id)).await
    }

    async fn list_all_team_members(&self) -> Result<Vec<TeamMemberRecord>, DomainError> {
        members(self, "", None).await
    }

    async fn upsert_team_member(&self, member: TeamMemberRecord) -> Result<(), DomainError> {
        let (Some(id), Some(project), Some(team)) = (
            id_of(&member.id),
            id_of(&member.project_id),
            id_of(&member.team_id),
        ) else {
            return Err(DomainError::BadData(
                "A team member's, its project's and its team's IDs must be UUIDs.".to_string(),
            ));
        };
        let user = self.member_user(&member).await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" AS m ("_id", "projectId", "teamId", "userId",
               "hasAcceptedInvitation", "invitationAcceptedAt", "inviteeEmail", "inviteeName",
               "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, CASE WHEN $5 THEN now() END, $6, $7, 1, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "projectId" = EXCLUDED."projectId",
               "teamId" = EXCLUDED."teamId", "userId" = EXCLUDED."userId",
               "hasAcceptedInvitation" = EXCLUDED."hasAcceptedInvitation",
               "invitationAcceptedAt" = CASE WHEN NOT EXCLUDED."hasAcceptedInvitation" THEN NULL
                 ELSE COALESCE(m."invitationAcceptedAt", now()) END,
               "inviteeEmail" = EXCLUDED."inviteeEmail", "inviteeName" = EXCLUDED."inviteeName",
               "version" = m."version" + 1, "updatedAt" = now()"#,
        )
        .bind(id)
        .bind(project)
        .bind(team)
        .bind(user)
        .bind(member.has_accepted_invitation)
        .bind(nonempty(member.email.trim()).map(str::to_ascii_lowercase))
        .bind(nonempty(&member.name))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        if member.has_accepted_invitation {
            if let Err(err) =
                seed_default_notification_settings_for_user(&self.pool, project, user).await
            {
                warn!(
                    project_id = %project,
                    user_id = %user,
                    error = %err,
                    "failed to seed default notification settings after team member upsert"
                );
            }
        }
        Ok(())
    }

    async fn delete_team_member(&self, id: &str) -> Result<bool, DomainError> {
        let Some(id) = id_of(id) else {
            return Ok(false);
        };
        // Node deletes the membership outright (`DatabaseService._deleteBy`).
        let done = sqlx::query(r#"DELETE FROM "TeamMember" WHERE "_id" = $1"#)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    async fn is_active_project_member(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, DomainError> {
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(false);
        };
        sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2
               AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL)"#,
        )
        .bind(project)
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)
    }

    async fn record_deleted_project(
        &self,
        project: &ProjectRecord,
        deletion_reason: Option<&str>,
        deleted_by_user_id: Option<&str>,
    ) -> Result<(), DomainError> {
        let Some(pid) = id_of(&project.id) else {
            return Ok(());
        };
        let deleter = deleted_by_user_id.and_then(id_of);
        let slug = Slug::get_slug(nonempty(&project.name).unwrap_or("project"), Some(100));
        sqlx::query(
            r#"INSERT INTO "DeletedProject"
               ("_id", "projectId", "projectName", "projectSlug", "projectDeletedAt",
                "deletionReason", "projectDeletedByUserId", "planName",
                "paymentProviderPlanId", "paymentProviderCustomerId",
                "paymentProviderSubscriptionId", "paymentProviderSubscriptionStatus",
                "paymentProviderSubscriptionSeats", "trialEndsAt",
                "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, now(), $5, $6, $7, $8, $9, $10, $11, $12, $13, 1, $14, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(&project.name)
        .bind(&slug)
        .bind(deletion_reason)
        .bind(deleter)
        .bind(project.plan.as_str())
        .bind(&project.payment_provider_plan_id)
        .bind(&project.payment_provider_customer_id)
        .bind(&project.payment_provider_subscription_id)
        .bind(&project.payment_provider_subscription_status)
        .bind(project.payment_provider_subscription_seats)
        .bind(project.trial_ends_at_ms.and_then(at))
        .bind(SYSTEM_ACTOR)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn update_billing_invoice_status(
        &self,
        project_id: &str,
        payment_provider_invoice_id: &str,
        status: &str,
    ) -> Result<(), DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "BillingInvoice"
               SET "status" = $3, "version" = "version" + 1, "updatedAt" = now()
               WHERE "projectId" = $1 AND "paymentProviderInvoiceId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(payment_provider_invoice_id)
        .bind(status)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn set_project_balance_and_reset_flags(
        &self,
        project_id: &str,
        balance_type: &str,
        new_balance_cents: i64,
        reset_flags: bool,
    ) -> Result<(), DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(());
        };
        let bal = int4(new_balance_cents, "Project balance")?;
        if balance_type == "AI" {
            let sql = if reset_flags {
                r#"UPDATE "Project"
                   SET "aiCurrentBalanceInUSDCents" = $2,
                       "lowAiBalanceNotificationSentToOwners" = false,
                       "failedAiBalanceChargeNotificationSentToOwners" = false,
                       "notEnabledAiNotificationSentToOwners" = false,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            } else {
                r#"UPDATE "Project"
                   SET "aiCurrentBalanceInUSDCents" = $2,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            };
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(pid)
                .bind(bal)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
        } else {
            let sql = if reset_flags {
                r#"UPDATE "Project"
                   SET "smsOrCallCurrentBalanceInUSDCents" = $2,
                       "lowCallAndSMSBalanceNotificationSentToOwners" = false,
                       "failedCallAndSMSBalanceChargeNotificationSentToOwners" = false,
                       "notEnabledSmsOrCallNotificationSentToOwners" = false,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            } else {
                r#"UPDATE "Project"
                   SET "smsOrCallCurrentBalanceInUSDCents" = $2,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            };
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(pid)
                .bind(bal)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
        }
        Ok(())
    }

    async fn count_due_resolved_records(
        &self,
        project_id: &str,
        kind: &str,
        retention_in_days: i64,
        keep_completed_postmortem: bool,
        keep_postmortem_status_ids: &[String],
    ) -> Result<(u64, bool), DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok((0, false));
        };
        let cutoff = ou_tz::earlier(
            Utc::now(),
            chrono::Duration::try_days(retention_in_days.max(0)),
        );
        let limit: i64 = 10_001;
        let rows_count: i64 = if kind == "Alert" {
            sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM (
                     SELECT a."_id"
                     FROM "Alert" a
                     INNER JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
                     WHERE a."projectId" = $1
                       AND a."deletedAt" IS NULL
                       AND s."isResolvedState" = true
                       AND COALESCE(
                             (SELECT MAX(t."createdAt") FROM "AlertStateTimeline" t
                              WHERE t."alertId" = a."_id" AND t."deletedAt" IS NULL),
                             a."updatedAt"
                           ) <= $2
                     LIMIT $3
                   ) sub"#,
            )
            .bind(pid)
            .bind(cutoff)
            .bind(limit)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)?
        } else {
            let status_uuids: Vec<Uuid> = keep_postmortem_status_ids
                .iter()
                .filter_map(|s| id_of(s))
                .collect();
            sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM (
                     SELECT i."_id"
                     FROM "Incident" i
                     INNER JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
                     WHERE i."projectId" = $1
                       AND i."deletedAt" IS NULL
                       AND s."isResolvedState" = true
                       AND (NOT $3 OR i."postmortemPostedAt" IS NULL)
                       AND (cardinality($4::uuid[]) = 0
                            OR i."postmortemStatusId" IS NULL
                            OR NOT (i."postmortemStatusId" = ANY($4::uuid[])))
                       AND COALESCE(
                             (SELECT MAX(t."createdAt") FROM "IncidentStateTimeline" t
                              WHERE t."incidentId" = i."_id" AND t."deletedAt" IS NULL),
                             i."updatedAt"
                           ) <= $2
                     LIMIT $5
                   ) sub"#,
            )
            .bind(pid)
            .bind(cutoff)
            .bind(keep_completed_postmortem)
            .bind(&status_uuids)
            .bind(limit)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)?
        };
        let is_at_least = rows_count > 10_000;
        let capped = u64::try_from(rows_count.clamp(0, 10_000)).unwrap_or(0);
        Ok((capped, is_at_least))
    }

    async fn get_project_product_usage(
        &self,
        project_id: &str,
    ) -> Result<HashMap<String, bool>, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(HashMap::new());
        };
        // Single lightweight UNION query checking record presence for core product tables.
        let checks: &[(&str, &str)] = &[
            ("monitors", "Monitor"),
            ("incidents", "Incident"),
            ("alerts", "Alert"),
            ("on-call", "OnCallDutyPolicy"),
            ("status-pages", "StatusPage"),
            ("scheduled-maintenance", "ScheduledMaintenance"),
            ("slos", "ServiceLevelObjective"),
            ("code", "CodeRepository"),
            ("services", "Service"),
            ("dashboards", "Dashboard"),
            ("workflows", "Workflow"),
            ("runbooks", "Runbook"),
            ("forms", "Form"),
        ];
        let mut parts = Vec::with_capacity(checks.len());
        for (key, table) in checks {
            parts.push(format!(
                r#"SELECT '{key}'::text AS k WHERE EXISTS (SELECT 1 FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT 1)"#
            ));
        }
        let sql = parts.join(" UNION ALL ");
        let used: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(pid)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        Ok(used.into_iter().map(|k| (k, true)).collect())
    }

    async fn list_user_projects_wire(
        &self,
        user_id: &str,
        include_customer_support: bool,
    ) -> Result<Vec<Value>, DomainError> {
        self.list_user_projects_wire_impl(user_id, include_customer_support)
            .await
    }

    async fn get_project_welcome_checklist(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectWelcomeChecklistRow>, DomainError> {
        self.get_project_welcome_checklist_impl(project_id).await
    }

    async fn mutate_project_welcome_checklist(
        &self,
        project_id: &str,
        mutation: WelcomeChecklistMutation,
    ) -> Result<Value, DomainError> {
        self.mutate_project_welcome_checklist_impl(project_id, mutation)
            .await
    }

    async fn list_project_milestones(&self, project_id: &str) -> Result<Vec<String>, DomainError> {
        self.list_project_milestones_impl(project_id).await
    }

    async fn read_legacy_checklist_counts(
        &self,
        project_id: &str,
    ) -> Result<LegacyChecklistCounts, DomainError> {
        self.read_legacy_checklist_counts_impl(project_id).await
    }

    async fn has_finished_tool_import(&self, project_id: &str) -> Result<bool, DomainError> {
        self.has_finished_tool_import_impl(project_id).await
    }

    async fn has_policy_that_pages_someone(
        &self,
        project_id: &str,
        custom_channels_are_active: bool,
    ) -> Result<bool, DomainError> {
        self.has_policy_that_pages_someone_impl(project_id, custom_channels_are_active)
            .await
    }

    async fn has_pending_project_invitation(&self, project_id: &str) -> Result<bool, DomainError> {
        self.has_pending_project_invitation_impl(project_id).await
    }

    async fn can_user_be_paged_by_phone_or_app(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<bool>, DomainError> {
        self.can_user_be_paged_by_phone_or_app_impl(project_id, user_id)
            .await
    }
}
