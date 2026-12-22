//! Row mappers and membership helpers for PostgreSQL `ProjectStore`.

use super::super::{
    failed, flag, id_of, ms_of, text, unsigned, uuid_text, PgCoreStore, SYSTEM_ACTOR,
};
use super::products_onboarding::visible_products_of;
use crate::state::{ProjectRecord, TeamMemberRecord, TeamRecord};
use crate::DomainError;
use ou_db_pg::{PlanType, Slug};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::collections::HashMap;
use uuid::Uuid;

pub(super) const SELECT_PROJECTS: &str = r#"SELECT "_id", "name", "planName", "trialEndsAt",
    "smsOrCallCurrentBalanceInUSDCents", "aiCurrentBalanceInUSDCents",
    "requireSsoForLogin", "manageSignInWithSso",
    "incidentCounter", "alertCounter", "scheduledMaintenanceCounter", "incidentEpisodeCounter",
    "alertEpisodeCounter", "securityCaseCounter",
    "incidentNumberPrefix", "alertNumberPrefix", "scheduledMaintenanceNumberPrefix",
    "incidentEpisodeNumberPrefix", "alertEpisodeNumberPrefix", "securityCaseNumberPrefix",
    "incidentNumbersStartAt", "incidentEpisodeNumbersStartAt",
    "alertNumbersStartAt", "alertEpisodeNumbersStartAt",
    "scheduledMaintenanceNumbersStartAt", "securityCaseNumbersStartAt",
    "incidentRetentionInDays", "alertRetentionInDays",
    "productSettings", "memberOnboardingConfig",
    "paymentProviderPlanId", "paymentProviderCustomerId",
    "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
    "paymentProviderSubscriptionSeats",
    "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
    "billingMarketplace", "sendInvoicesByEmail", "financeAccountingEmail",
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
    "maxTelemetryRetentionInDays", "defaultPagingLadder", "gitHubAppInstallationId"
    FROM "Project" WHERE "deletedAt" IS NULL"#;

pub(super) fn opt_u64(row: &PgRow, column: &str) -> Result<Option<u64>, sqlx::Error> {
    let val: Option<i32> = row.try_get(column)?;
    Ok(val.and_then(|v| u64::try_from(v).ok()))
}

pub(super) fn project_from(row: &PgRow) -> Result<(Uuid, ProjectRecord), sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    let mut project = ProjectRecord::new(id.to_string(), text(row, "name")?);
    // No plan (a server that does not bill) or one this release does not
    // know: a new project's.
    project.plan = row
        .try_get::<Option<String>, _>("planName")?
        .as_deref()
        .and_then(PlanType::parse)
        .unwrap_or(project.plan);
    project.trial_ends_at_ms = ms_of(row, "trialEndsAt")?;
    project.sms_or_call_balance_cents =
        i64::from(row.try_get::<i32, _>("smsOrCallCurrentBalanceInUSDCents")?);
    project.ai_balance_cents = i64::from(row.try_get::<i32, _>("aiCurrentBalanceInUSDCents")?);
    project.require_sso_for_login = flag(row, "requireSsoForLogin")?;
    project.manage_sign_in_with_sso = flag(row, "manageSignInWithSso")?;
    let numbering = &mut project.numbering;
    numbering.incident_counter = unsigned(row, "incidentCounter")?;
    numbering.alert_counter = unsigned(row, "alertCounter")?;
    numbering.scheduled_maintenance_counter = unsigned(row, "scheduledMaintenanceCounter")?;
    numbering.incident_episode_counter = unsigned(row, "incidentEpisodeCounter")?;
    numbering.alert_episode_counter = unsigned(row, "alertEpisodeCounter")?;
    numbering.security_case_counter = unsigned(row, "securityCaseCounter")?;
    numbering.incident_prefix = text(row, "incidentNumberPrefix")?;
    numbering.alert_prefix = text(row, "alertNumberPrefix")?;
    numbering.scheduled_maintenance_prefix = text(row, "scheduledMaintenanceNumberPrefix")?;
    numbering.incident_episode_prefix = text(row, "incidentEpisodeNumberPrefix")?;
    numbering.alert_episode_prefix = text(row, "alertEpisodeNumberPrefix")?;
    numbering.security_case_prefix = text(row, "securityCaseNumberPrefix")?;
    numbering.incident_numbers_start_at = opt_u64(row, "incidentNumbersStartAt")?;
    numbering.incident_episode_numbers_start_at = opt_u64(row, "incidentEpisodeNumbersStartAt")?;
    numbering.alert_numbers_start_at = opt_u64(row, "alertNumbersStartAt")?;
    numbering.alert_episode_numbers_start_at = opt_u64(row, "alertEpisodeNumbersStartAt")?;
    numbering.scheduled_maintenance_numbers_start_at =
        opt_u64(row, "scheduledMaintenanceNumbersStartAt")?;
    numbering.security_case_numbers_start_at = opt_u64(row, "securityCaseNumbersStartAt")?;
    project.retention.incident_days =
        u32::try_from(unsigned(row, "incidentRetentionInDays")?).unwrap_or(u32::MAX);
    project.retention.alert_days =
        u32::try_from(unsigned(row, "alertRetentionInDays")?).unwrap_or(u32::MAX);
    let product_settings = row.try_get::<Option<Value>, _>("productSettings")?;
    project.visible_products = visible_products_of(product_settings.as_ref());
    project.product_settings_raw = product_settings;
    if let Some(config) = row.try_get::<Option<Value>, _>("memberOnboardingConfig")? {
        project.onboarding_config = config;
    }
    project.payment_provider_plan_id = row.try_get("paymentProviderPlanId")?;
    project.payment_provider_customer_id = row.try_get("paymentProviderCustomerId")?;
    project.payment_provider_subscription_id = row.try_get("paymentProviderSubscriptionId")?;
    project.payment_provider_metered_subscription_id =
        row.try_get("paymentProviderMeteredSubscriptionId")?;
    project.payment_provider_subscription_seats =
        row.try_get::<Option<i32>, _>("paymentProviderSubscriptionSeats")?;
    project.payment_provider_subscription_status =
        row.try_get("paymentProviderSubscriptionStatus")?;
    project.payment_provider_metered_subscription_status =
        row.try_get("paymentProviderMeteredSubscriptionStatus")?;
    project.billing_marketplace = row.try_get("billingMarketplace")?;
    project.send_invoices_by_email = flag(row, "sendInvoicesByEmail")?;
    project.finance_accounting_email = row.try_get("financeAccountingEmail")?;
    project.enable_sms_notifications = flag(row, "enableSmsNotifications")?;
    project.enable_call_notifications = flag(row, "enableCallNotifications")?;
    project.enable_whatsapp_notifications = flag(row, "enableWhatsAppNotifications")?;
    project.enable_auto_recharge_sms_or_call_balance =
        flag(row, "enableAutoRechargeSmsOrCallBalance")?;
    project.auto_recharge_sms_or_call_by_balance_in_usd =
        i64::from(row.try_get::<i32, _>("autoRechargeSmsOrCallByBalanceInUSD")?);
    project.auto_recharge_sms_or_call_when_current_balance_falls_in_usd =
        i64::from(row.try_get::<i32, _>("autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD")?);
    project.enable_auto_recharge_ai_balance = flag(row, "enableAutoRechargeAiBalance")?;
    project.auto_ai_recharge_by_balance_in_usd =
        i64::from(row.try_get::<i32, _>("autoAiRechargeByBalanceInUSD")?);
    project.auto_recharge_ai_when_current_balance_falls_in_usd =
        i64::from(row.try_get::<i32, _>("autoRechargeAiWhenCurrentBalanceFallsInUSD")?);
    project.low_sms_or_call_notification_sent =
        flag(row, "lowCallAndSMSBalanceNotificationSentToOwners")?;
    project.failed_sms_or_call_notification_sent =
        flag(row, "failedCallAndSMSBalanceChargeNotificationSentToOwners")?;
    project.not_enabled_sms_or_call_notification_sent =
        flag(row, "notEnabledSmsOrCallNotificationSentToOwners")?;
    project.low_ai_notification_sent = flag(row, "lowAiBalanceNotificationSentToOwners")?;
    project.failed_ai_notification_sent =
        flag(row, "failedAiBalanceChargeNotificationSentToOwners")?;
    project.not_enabled_ai_notification_sent = flag(row, "notEnabledAiNotificationSentToOwners")?;
    project.max_telemetry_retention_in_days = row.try_get("maxTelemetryRetentionInDays")?;
    project.default_paging_ladder = row.try_get("defaultPagingLadder")?;
    project.github_app_installation_id = row.try_get("gitHubAppInstallationId")?;
    Ok((id, project))
}

/// A provider row as the sign-in page's listing reads it.
pub(super) fn provider_from(row: &PgRow) -> Result<(Uuid, Value), sqlx::Error> {
    let project: Uuid = row.try_get("projectId")?;
    let id: Uuid = row.try_get("_id")?;
    Ok((
        project,
        json!({
            "_id": id.to_string(),
            "name": text(row, "name")?,
            "description": row.try_get::<Option<String>, _>("description")?,
            "isEnabled": flag(row, "isEnabled")?,
        }),
    ))
}

impl PgCoreStore {
    /// The projects `rows` hold, each with its people's pins and its sign-in
    /// providers.
    pub(super) async fn projects_from(
        &self,
        rows: Vec<PgRow>,
    ) -> Result<Vec<ProjectRecord>, DomainError> {
        let mut projects = Vec::with_capacity(rows.len());
        for row in &rows {
            projects.push(project_from(row).map_err(failed)?);
        }
        let ids: Vec<Uuid> = projects.iter().map(|(id, _)| *id).collect();
        let pins = sqlx::query(
            r#"SELECT "projectId", "userId", "pinnedProducts" FROM "ProjectUserPreference"
               WHERE "projectId" = ANY($1) AND "deletedAt" IS NULL AND "pinnedProducts" IS NOT NULL"#,
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut pinned: HashMap<Uuid, HashMap<String, Vec<String>>> = HashMap::new();
        for row in &pins {
            let project: Uuid = row.try_get("projectId").map_err(failed)?;
            let user = uuid_text(row, "userId")
                .map_err(failed)?
                .unwrap_or_default();
            let list: Vec<String> = row
                .try_get::<Option<Value>, _>("pinnedProducts")
                .map_err(failed)?
                .as_ref()
                .and_then(Value::as_array)
                .map(|l| {
                    l.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            pinned.entry(project).or_default().insert(user, list);
        }
        let mut providers: [HashMap<Uuid, Vec<Value>>; 2] = [HashMap::new(), HashMap::new()];
        for (slot, sql) in [
            r#"SELECT "_id", "projectId", "name", "description", "isEnabled" FROM "ProjectSSO"
               WHERE "projectId" = ANY($1) AND "deletedAt" IS NULL ORDER BY "createdAt", "_id""#,
            r#"SELECT "_id", "projectId", "name", "description", "isEnabled" FROM "ProjectOIDC"
               WHERE "projectId" = ANY($1) AND "deletedAt" IS NULL ORDER BY "createdAt", "_id""#,
        ]
        .into_iter()
        .enumerate()
        {
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(&ids)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
            for row in &rows {
                let (project, provider) = provider_from(row).map_err(failed)?;
                providers[slot].entry(project).or_default().push(provider);
            }
        }
        let twilio_rows = sqlx::query(
            r#"SELECT "projectId", "usedFor", "isProjectDefault", "isProjectDefaultForSms",
               "isProjectDefaultForCalls", "twilioAccountSID", "twilioAuthToken",
               "providerType", "providerConfig", "sendingHealth"
               FROM "ProjectCallSMSConfig"
               WHERE "projectId" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut twilio_caps: HashMap<Uuid, (bool, bool)> = HashMap::new();
        for row in &twilio_rows {
            let pid: Uuid = row.try_get("projectId").map_err(failed)?;
            let is_default = flag(row, "isProjectDefault").map_err(failed)?;
            let default_sms = flag(row, "isProjectDefaultForSms").map_err(failed)?;
            let default_calls = flag(row, "isProjectDefaultForCalls").map_err(failed)?;
            let sid = text(row, "twilioAccountSID").map_err(failed)?;
            let token = text(row, "twilioAuthToken").map_err(failed)?;
            let provider_type = text(row, "providerType").map_err(failed)?;
            let provider_cfg: Option<Value> = row.try_get("providerConfig").map_err(failed)?;
            let configured =
                if provider_type.eq_ignore_ascii_case("Twilio") || provider_type.is_empty() {
                    !sid.trim().is_empty() && !token.trim().is_empty()
                } else {
                    provider_cfg.is_some()
                };
            if !configured {
                continue;
            }
            let health: Option<Value> = row.try_get("sendingHealth").map_err(failed)?;
            let health_failing = health
                .as_ref()
                .and_then(|h| h.get("status"))
                .and_then(Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("failing"));
            if health_failing {
                continue;
            }
            let used_for = text(row, "usedFor").map_err(failed)?;
            let for_sms = matches!(used_for.as_str(), "" | "Calls and SMS" | "SMS only");
            let for_calls = matches!(used_for.as_str(), "" | "Calls and SMS" | "Calls only");
            let entry = twilio_caps.entry(pid).or_insert((false, false));
            if for_sms && (default_sms || is_default) {
                entry.0 = true;
            }
            if for_calls && (default_calls || is_default) {
                entry.1 = true;
            }
        }
        Ok(projects
            .into_iter()
            .map(|(id, mut project)| {
                project.user_pinned_products = pinned.remove(&id).unwrap_or_default();
                project.sso_providers = providers[0].remove(&id).unwrap_or_default();
                project.oidc_providers = providers[1].remove(&id).unwrap_or_default();
                if let Some((can_sms, can_call)) = twilio_caps.remove(&id) {
                    project.project_twilio_can_send_sms = can_sms;
                    project.project_twilio_can_send_call = can_call;
                }
                project
            })
            .collect())
    }

    /// `member`'s user: the one its `user_id` names, else the account of its
    /// invitee's email, made as Node's `UserService.createByEmail` makes it
    /// when there is none (`TeamMemberService.onBeforeCreate`).
    pub(super) async fn member_user(&self, member: &TeamMemberRecord) -> Result<Uuid, DomainError> {
        if let Some(id) = member.user_id.as_deref() {
            return id_of(id)
                .ok_or_else(|| DomainError::BadData("A user's ID must be a UUID.".to_string()));
        }
        let email = member.email.trim().to_ascii_lowercase();
        if email.is_empty() {
            return Err(DomainError::BadData("Email is required.".to_string()));
        }
        let found: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "User" WHERE "email" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(&email)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        if let Some(id) = found {
            return Ok(id);
        }
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "isBlocked",
               "isMasterAdmin", "enableTwoFactorAuth", "isPasswordGenerated", "version",
               "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, false, false, false, false, false, 1, $4, now(), now())"#,
        )
        .bind(id)
        .bind(&email)
        .bind(Slug::get_slug(&email, Some(100)))
        .bind(SYSTEM_ACTOR)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(id)
    }
}

pub(super) const SELECT_TEAM_MEMBERS: &str = r#"SELECT m."_id", m."projectId", m."teamId", m."userId",
    m."hasAcceptedInvitation", COALESCE(m."inviteeEmail", u."email") AS "email",
    COALESCE(m."inviteeName", u."name") AS "name", u."password" IS NOT NULL AS "hasSignedUp"
    FROM "TeamMember" m LEFT JOIN "User" u ON u."_id" = m."userId" AND u."deletedAt" IS NULL
    WHERE m."deletedAt" IS NULL"#;

pub(super) fn team_member_from(row: &PgRow) -> Result<TeamMemberRecord, sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    Ok(TeamMemberRecord {
        id: id.to_string(),
        project_id: uuid_text(row, "projectId")?.unwrap_or_default(),
        team_id: uuid_text(row, "teamId")?.unwrap_or_default(),
        user_id: uuid_text(row, "userId")?,
        email: text(row, "email")?,
        name: text(row, "name")?,
        has_accepted_invitation: flag(row, "hasAcceptedInvitation")?,
        has_signed_up: flag(row, "hasSignedUp")?,
        invitation_email_sent: true,
        invitation_token: id.to_string(),
    })
}

pub(super) fn team_from(row: &PgRow) -> Result<TeamRecord, sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    Ok(TeamRecord {
        id: id.to_string(),
        project_id: uuid_text(row, "projectId")?.unwrap_or_default(),
        name: text(row, "name")?,
        should_have_at_least_one_member: flag(row, "shouldHaveAtLeastOneMember")?,
    })
}

pub(super) async fn members(
    store: &PgCoreStore,
    filter: &str,
    bind: Option<Uuid>,
) -> Result<Vec<TeamMemberRecord>, DomainError> {
    let sql = format!(r#"{SELECT_TEAM_MEMBERS}{filter} ORDER BY m."createdAt", m."_id""#);
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
    if let Some(id) = bind {
        query = query.bind(id);
    }
    let rows = query.fetch_all(&store.pool).await.map_err(failed)?;
    rows.iter()
        .map(team_member_from)
        .collect::<Result<_, _>>()
        .map_err(failed)
}
