//! Projects, members' onboarding, teams and team members, over Node's
//! `Project`, `ProjectUserPreference`, `ProjectSSO`, `ProjectOIDC`, `Team`,
//! `TeamMember` and `User`.
//!
//! Kept in Node's columns: a project's name, plan (`planName`), trial end,
//! SMS and call balance, SSO switches, record numbering (counters and
//! prefixes), how long resolved incidents and alerts are kept, the products
//! it shows (`productSettings.hidden`, the hideable products it does not
//! show), its people's pins and onboarding state (`ProjectUserPreference`),
//! its onboarding settings (`memberOnboardingConfig`) and its sign-in
//! providers (`ProjectSSO`, `ProjectOIDC`, read only: their own CRUD writes
//! them). Not in Node's tables, so answered as `ProjectRecord::new` holds them
//! and never written: whether the plan is billed yearly and the invoices
//! (Stripe's), the Auto Recharge state (billing's), what the project can
//! send (the server's settings), how long scheduled maintenance is kept, the
//! server's maximum and the counts of records due, and the telemetry limits.
//!
//! A team member is a `TeamMember` row: its invitee's email and name in
//! `inviteeEmail` and `inviteeName`, else its user's. Node keeps no column
//! for whether its invitation email went out (that is `EmailLog`'s) nor a
//! token of its own: the invitation is the row, so its token is its ID.

use super::{
    at, count4, failed, flag, id_of, int4, ms_of, nonempty, text, unsigned, uuid_text, PgCoreStore,
    SYSTEM_ACTOR,
};
use crate::state::{
    LegacyChecklistCounts, MemberOnboardingState, ProjectPlanLimits, ProjectRecord, ProjectStore,
    ProjectWelcomeChecklistRow, TeamMemberRecord, TeamRecord, WelcomeChecklistMutation,
};
use crate::welcome_checklist::{
    apply_welcome_checklist_mutation, extract_operative_on_call_policy_ids, MAX_MONITORS_READ,
    MAX_POLICIES_CHECKED_FOR_RESPONDERS,
};
use crate::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_auth::default_notification_settings::seed_default_notification_settings_for_user;
use ou_db_pg::{PlanType, Slug};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use tracing::warn;
use uuid::Uuid;

/// Every product, in the order the products menu lists them (Node's
/// `PRODUCT_KEYS`, `Types/Product/ProductKey.ts`).
pub const PRODUCT_KEYS: [&str; 48] = [
    "monitors",
    "incidents",
    "alerts",
    "on-call",
    "status-pages",
    "scheduled-maintenance",
    "slos",
    "logs",
    "metrics",
    "traces",
    "profiles",
    "exceptions",
    "llm",
    "data-observability",
    "topology",
    "security-events",
    "data-security",
    "ai-chat",
    "ai-insights",
    "code",
    "inventory",
    "services",
    "databases",
    "queues",
    "rum",
    "hosts",
    "kubernetes",
    "docker",
    "docker-swarm",
    "podman",
    "proxmox",
    "openstack",
    "vmware",
    "xcp-ng",
    "ceph",
    "storage-arrays",
    "network",
    "iot",
    "cloud",
    "app-platforms",
    "serverless",
    "dashboards",
    "workflows",
    "runbooks",
    "forms",
    "users",
    "teams",
    "project-settings",
];

/// The products no project can hide (Node's `ALWAYS_SHOWN_PRODUCTS`).
pub const ALWAYS_SHOWN_PRODUCTS: [&str; 3] = ["users", "teams", "project-settings"];

/// The products a project may hide, in the menu's order.
fn hideable_products() -> impl Iterator<Item = &'static str> {
    PRODUCT_KEYS
        .into_iter()
        .filter(|key| !ALWAYS_SHOWN_PRODUCTS.contains(key))
}

/// The hideable products a project shows, from its `productSettings`: all
/// of them while it holds none (Node shows everything until somebody
/// chooses).
pub fn visible_products_of(settings: Option<&Value>) -> Vec<String> {
    let hidden: Vec<&str> = settings
        .and_then(|s| s.get("hidden"))
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    hideable_products()
        .filter(|key| !hidden.contains(key))
        .map(ToString::to_string)
        .collect()
}

/// The hideable products `visible` leaves out, in the menu's order: what
/// `productSettings.hidden` holds.
pub fn hidden_products_of(visible: &[String]) -> Vec<&'static str> {
    hideable_products()
        .filter(|key| !visible.iter().any(|shown| shown == key))
        .collect()
}

/// A member's onboarding state as `ProjectUserPreference.memberOnboardingState`
/// holds it: when they completed or deferred it, as ISO timestamps, keeping
/// the moment already kept for a step they had taken before.
pub fn onboarding_state_json(state: &MemberOnboardingState, kept: Option<&Value>) -> Value {
    let moment = state
        .updated_at_ms
        .and_then(at)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    let keep = |key: &str, taken: bool| -> Value {
        if !taken {
            return Value::Null;
        }
        kept.and_then(|k| k.get(key))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map_or_else(|| Value::String(moment.clone()), |s| json!(s))
    };
    json!({
        "completedAt": keep("completedAt", state.completed),
        "deferredAt": keep("deferredAt", state.deferred),
    })
}

/// A member's onboarding state from what `memberOnboardingState` holds.
pub fn onboarding_state_of(value: Option<&Value>) -> MemberOnboardingState {
    let moment = |key: &str| -> Option<i64> {
        value
            .and_then(|v| v.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                DateTime::parse_from_rfc3339(s)
                    .map_or(0, |t| t.with_timezone(&Utc).timestamp_millis())
            })
    };
    let completed = moment("completedAt");
    let deferred = moment("deferredAt");
    MemberOnboardingState {
        completed: completed.is_some(),
        deferred: deferred.is_some(),
        updated_at_ms: completed.max(deferred),
    }
}

const SELECT_PROJECTS: &str = r#"SELECT "_id", "name", "planName", "trialEndsAt",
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

fn opt_u64(row: &PgRow, column: &str) -> Result<Option<u64>, sqlx::Error> {
    let val: Option<i32> = row.try_get(column)?;
    Ok(val.and_then(|v| u64::try_from(v).ok()))
}

fn project_from(row: &PgRow) -> Result<(Uuid, ProjectRecord), sqlx::Error> {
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
fn provider_from(row: &PgRow) -> Result<(Uuid, Value), sqlx::Error> {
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
    async fn projects_from(&self, rows: Vec<PgRow>) -> Result<Vec<ProjectRecord>, DomainError> {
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
    async fn member_user(&self, member: &TeamMemberRecord) -> Result<Uuid, DomainError> {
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

const SELECT_TEAM_MEMBERS: &str = r#"SELECT m."_id", m."projectId", m."teamId", m."userId",
    m."hasAcceptedInvitation", COALESCE(m."inviteeEmail", u."email") AS "email",
    COALESCE(m."inviteeName", u."name") AS "name", u."password" IS NOT NULL AS "hasSignedUp"
    FROM "TeamMember" m LEFT JOIN "User" u ON u."_id" = m."userId" AND u."deletedAt" IS NULL
    WHERE m."deletedAt" IS NULL"#;

fn team_member_from(row: &PgRow) -> Result<TeamMemberRecord, sqlx::Error> {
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

fn team_from(row: &PgRow) -> Result<TeamRecord, sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    Ok(TeamRecord {
        id: id.to_string(),
        project_id: uuid_text(row, "projectId")?.unwrap_or_default(),
        name: text(row, "name")?,
        should_have_at_least_one_member: flag(row, "shouldHaveAtLeastOneMember")?,
    })
}

async fn members(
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
        let Some(uid) = id_of(user_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"
            SELECT DISTINCT ON (p."_id")
                p."_id",
                p."name",
                p."trialEndsAt",
                p."paymentProviderPlanId",
                p."resellerId",
                p."billingMarketplace",
                p."isFeatureFlagMonitorGroupsEnabled",
                p."enableAi",
                p."defaultTableColumns",
                p."productSettings",
                p."paymentProviderMeteredSubscriptionStatus",
                p."paymentProviderSubscriptionStatus",
                p."isBlocked",
                p."createdByUserId",
                r."_id" AS "reseller__id",
                r."enableTelemetryFeatures" AS "reseller_enableTelemetryFeatures",
                r."name" AS "reseller_name",
                r."description" AS "reseller_description",
                r."changePlanLink" AS "reseller_changePlanLink"
            FROM "Project" p
            LEFT JOIN "Reseller" r
                ON r."_id" = p."resellerId" AND r."deletedAt" IS NULL
            WHERE p."deletedAt" IS NULL
              AND (
                EXISTS (
                    SELECT 1
                    FROM "TeamMember" tm
                    WHERE tm."projectId" = p."_id"
                      AND tm."userId" = $1
                      AND tm."hasAcceptedInvitation" = TRUE
                      AND tm."deletedAt" IS NULL
                )
                OR ($2 AND COALESCE(p."letCustomerSupportAccessProject", FALSE) = TRUE)
              )
            ORDER BY p."_id" ASC
            "#,
        )
        .bind(uid)
        .bind(include_customer_support)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let pid: Uuid = row.try_get("_id").map_err(failed)?;
            let name: Option<String> = row.try_get("name").map_err(failed)?;
            let trial_ends_at: Option<DateTime<Utc>> =
                row.try_get("trialEndsAt").map_err(failed)?;
            let plan_id: Option<String> = row.try_get("paymentProviderPlanId").map_err(failed)?;
            let reseller_id: Option<Uuid> = row.try_get("resellerId").map_err(failed)?;
            let billing_marketplace: Option<String> =
                row.try_get("billingMarketplace").map_err(failed)?;
            let monitor_groups: Option<bool> = row
                .try_get("isFeatureFlagMonitorGroupsEnabled")
                .map_err(failed)?;
            let enable_ai: Option<bool> = row.try_get("enableAi").map_err(failed)?;
            let default_table_columns: Option<Value> =
                row.try_get("defaultTableColumns").map_err(failed)?;
            let product_settings: Option<Value> = row.try_get("productSettings").map_err(failed)?;
            let metered_status: Option<String> = row
                .try_get("paymentProviderMeteredSubscriptionStatus")
                .map_err(failed)?;
            let sub_status: Option<String> = row
                .try_get("paymentProviderSubscriptionStatus")
                .map_err(failed)?;
            let is_blocked: Option<bool> = row.try_get("isBlocked").map_err(failed)?;
            let created_by_user_id: Option<Uuid> =
                row.try_get("createdByUserId").map_err(failed)?;

            let mut obj = serde_json::Map::new();
            obj.insert("_id".to_string(), Value::String(pid.to_string()));
            if let Some(v) = name {
                obj.insert("name".to_string(), Value::String(v));
            }
            if let Some(dt) = trial_ends_at {
                obj.insert(
                    "trialEndsAt".to_string(),
                    json!({
                        "_type": "DateTime",
                        "value": dt.to_rfc3339_opts(SecondsFormat::Millis, true),
                    }),
                );
            }
            if let Some(v) = plan_id {
                obj.insert("paymentProviderPlanId".to_string(), Value::String(v));
            }
            if let Some(rid) = reseller_id {
                obj.insert(
                    "resellerId".to_string(),
                    json!({ "_type": "ObjectID", "value": rid.to_string() }),
                );
            }
            if let Some(v) = billing_marketplace {
                obj.insert("billingMarketplace".to_string(), Value::String(v));
            }
            if let Some(v) = monitor_groups {
                obj.insert(
                    "isFeatureFlagMonitorGroupsEnabled".to_string(),
                    Value::Bool(v),
                );
            }
            if let Some(v) = enable_ai {
                obj.insert("enableAi".to_string(), Value::Bool(v));
            }
            if let Some(v) = default_table_columns {
                obj.insert("defaultTableColumns".to_string(), v);
            }
            if let Some(v) = product_settings {
                obj.insert("productSettings".to_string(), v);
            }
            if let Some(v) = metered_status {
                obj.insert(
                    "paymentProviderMeteredSubscriptionStatus".to_string(),
                    Value::String(v),
                );
            }
            if let Some(v) = sub_status {
                obj.insert(
                    "paymentProviderSubscriptionStatus".to_string(),
                    Value::String(v),
                );
            }
            if let Some(v) = is_blocked {
                obj.insert("isBlocked".to_string(), Value::Bool(v));
            }
            if let Some(cb) = created_by_user_id {
                obj.insert(
                    "createdByUserId".to_string(),
                    json!({ "_type": "ObjectID", "value": cb.to_string() }),
                );
            }
            if let Some(rid) = row
                .try_get::<Option<Uuid>, _>("reseller__id")
                .map_err(failed)?
            {
                let mut res_obj = serde_json::Map::new();
                res_obj.insert("_id".to_string(), Value::String(rid.to_string()));
                if let Some(v) = row
                    .try_get::<Option<bool>, _>("reseller_enableTelemetryFeatures")
                    .map_err(failed)?
                {
                    res_obj.insert("enableTelemetryFeatures".to_string(), Value::Bool(v));
                }
                if let Some(v) = row
                    .try_get::<Option<String>, _>("reseller_name")
                    .map_err(failed)?
                {
                    res_obj.insert("name".to_string(), Value::String(v));
                }
                if let Some(v) = row
                    .try_get::<Option<String>, _>("reseller_description")
                    .map_err(failed)?
                {
                    res_obj.insert("description".to_string(), Value::String(v));
                }
                if let Some(v) = row
                    .try_get::<Option<String>, _>("reseller_changePlanLink")
                    .map_err(failed)?
                {
                    res_obj.insert(
                        "changePlanLink".to_string(),
                        json!({ "_type": "URL", "value": v }),
                    );
                }
                obj.insert("reseller".to_string(), Value::Object(res_obj));
            }
            out.push(Value::Object(obj));
        }
        Ok(out)
    }

    async fn get_project_welcome_checklist(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectWelcomeChecklistRow>, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "goals", "welcomeChecklistState", "planName", "paymentProviderPlanId"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(ProjectWelcomeChecklistRow {
            goals: row.try_get("goals").map_err(failed)?,
            welcome_checklist_state: row.try_get("welcomeChecklistState").map_err(failed)?,
            plan_name: row.try_get("planName").map_err(failed)?,
            payment_provider_plan_id: row.try_get("paymentProviderPlanId").map_err(failed)?,
        }))
    }

    async fn mutate_project_welcome_checklist(
        &self,
        project_id: &str,
        mutation: WelcomeChecklistMutation,
    ) -> Result<Value, DomainError> {
        let pid = id_of(project_id)
            .ok_or_else(|| DomainError::NotFound("Project not found.".to_string()))?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        let row = sqlx::query(
            r#"SELECT "welcomeChecklistState"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               FOR UPDATE"#,
        )
        .bind(pid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Err(DomainError::NotFound("Project not found.".to_string()));
        };
        let current_raw: Option<Value> = row.try_get("welcomeChecklistState").map_err(failed)?;
        let (next_state, next_goals, changed) =
            apply_welcome_checklist_mutation(current_raw.as_ref(), &mutation);
        if let Some(goals_json) = next_goals {
            sqlx::query(
                r#"UPDATE "Project"
                   SET "goals" = $1, "welcomeChecklistState" = $2
                   WHERE "_id" = $3"#,
            )
            .bind(&goals_json)
            .bind(&next_state)
            .bind(pid)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        } else if changed {
            sqlx::query(
                r#"UPDATE "Project"
                   SET "welcomeChecklistState" = $1
                   WHERE "_id" = $2"#,
            )
            .bind(&next_state)
            .bind(pid)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        tx.commit().await.map_err(failed)?;
        Ok(next_state)
    }

    async fn list_project_milestones(&self, project_id: &str) -> Result<Vec<String>, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(Vec::new());
        };
        let rows: Vec<String> = sqlx::query_scalar(
            r#"SELECT "milestone"
               FROM "ProjectMilestone"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(rows)
    }

    async fn read_legacy_checklist_counts(
        &self,
        project_id: &str,
    ) -> Result<LegacyChecklistCounts, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(LegacyChecklistCounts::default());
        };
        let (monitors, status_pages, team_members, on_call_policies): (i64, i64, i64, i64) =
            sqlx::query_as(
                r#"SELECT
                     (SELECT COUNT(*)::bigint FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL),
                     (SELECT COUNT(*)::bigint FROM "StatusPage" WHERE "projectId" = $1 AND "deletedAt" IS NULL),
                     (SELECT COUNT(*)::bigint FROM "TeamMember" WHERE "projectId" = $1 AND "deletedAt" IS NULL),
                     (SELECT COUNT(*)::bigint FROM "OnCallDutyPolicy" WHERE "projectId" = $1 AND "deletedAt" IS NULL)"#,
            )
            .bind(pid)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)?;
        Ok(LegacyChecklistCounts {
            monitors: u64::try_from(monitors.max(0)).unwrap_or(0),
            status_pages: u64::try_from(status_pages.max(0)).unwrap_or(0),
            team_members: u64::try_from(team_members.max(0)).unwrap_or(0),
            on_call_policies: u64::try_from(on_call_policies.max(0)).unwrap_or(0),
        })
    }

    async fn has_finished_tool_import(&self, project_id: &str) -> Result<bool, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(false);
        };
        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1 FROM "ToolImportRun"
                 WHERE "projectId" = $1 AND "status" = 'Completed' AND "deletedAt" IS NULL
               )"#,
        )
        .bind(pid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        Ok(exists)
    }

    async fn has_policy_that_pages_someone(
        &self,
        project_id: &str,
        custom_channels_are_active: bool,
    ) -> Result<bool, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(false);
        };
        let rule_policy_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT j."onCallDutyPolicyId"
               FROM "IncidentOnCallRule" r
               JOIN "IncidentOnCallRuleOnCallDutyPolicy" j ON j."incidentOnCallRuleId" = r."_id"
               WHERE r."projectId" = $1 AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL
               UNION
               SELECT DISTINCT j."onCallDutyPolicyId"
               FROM "AlertOnCallRule" r
               JOIN "AlertOnCallRuleOnCallDutyPolicy" j ON j."alertOnCallRuleId" = r."_id"
               WHERE r."projectId" = $1 AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL
               UNION
               SELECT DISTINCT j."onCallDutyPolicyId"
               FROM "IncidentEpisodeOnCallRule" r
               JOIN "IncidentEpisodeOnCallRuleOnCallDutyPolicy" j ON j."incidentEpisodeOnCallRuleId" = r."_id"
               WHERE r."projectId" = $1 AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL
               UNION
               SELECT DISTINCT j."onCallDutyPolicyId"
               FROM "AlertEpisodeOnCallRule" r
               JOIN "AlertEpisodeOnCallRuleOnCallDutyPolicy" j ON j."alertEpisodeOnCallRuleId" = r."_id"
               WHERE r."projectId" = $1 AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL
               UNION
               SELECT DISTINCT j."onCallDutyPolicyId"
               FROM "IncidentGroupingRule" r
               JOIN "IncidentGroupingRuleOnCallDutyPolicy" j ON j."incidentGroupingRuleId" = r."_id"
               WHERE r."projectId" = $1 AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL
               UNION
               SELECT DISTINCT j."onCallDutyPolicyId"
               FROM "AlertGroupingRule" r
               JOIN "AlertGroupingRuleOnCallDutyPolicy" j ON j."alertGroupingRuleId" = r."_id"
               WHERE r."projectId" = $1 AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let monitor_steps_rows: Vec<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "monitorSteps"
               FROM "Monitor"
               WHERE "projectId" = $1
                 AND "disableActiveMonitoring" = FALSE
                 AND "isArchived" = FALSE
                 AND "deletedAt" IS NULL
               LIMIT $2"#,
        )
        .bind(pid)
        .bind(MAX_MONITORS_READ)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let mut candidate_ids: Vec<Uuid> = Vec::new();
        let mut seen: HashSet<Uuid> = HashSet::new();
        for id in rule_policy_ids {
            if seen.insert(id) {
                candidate_ids.push(id);
            }
        }
        for steps in monitor_steps_rows.into_iter().flatten() {
            for raw_id in extract_operative_on_call_policy_ids(&steps) {
                if let Some(id) = id_of(&raw_id) {
                    if seen.insert(id) {
                        candidate_ids.push(id);
                    }
                }
            }
        }
        if candidate_ids.is_empty() {
            return Ok(false);
        }

        let active_rows: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "OnCallDutyPolicy"
               WHERE "projectId" = $1
                 AND "_id" = ANY($2)
                 AND "isArchived" = FALSE
                 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(&candidate_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let active_set: HashSet<Uuid> = active_rows.into_iter().collect();
        let in_service: Vec<Uuid> = candidate_ids
            .into_iter()
            .filter(|id| active_set.contains(id))
            .take(MAX_POLICIES_CHECKED_FOR_RESPONDERS)
            .collect();
        if in_service.is_empty() {
            return Ok(false);
        }

        let allow_unverified_admin_phone: bool = sqlx::query_scalar(
            r#"SELECT "allowUnverifiedAdminPhoneNotifications"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?
        .unwrap_or(false);

        // A custom channel paging everyone reaches every responder, while custom channels are
        // active: none does otherwise, as readiness counts none (`getChannelsThatAreOn`).
        let has_default_custom_channel: bool = custom_channels_are_active
            && sqlx::query_scalar(
                r#"SELECT EXISTS (
                     SELECT 1 FROM "CustomNotificationChannel"
                     WHERE "isEnabled" = TRUE
                       AND "pageEveryoneByDefault" = TRUE
                       AND "deletedAt" IS NULL
                   )"#,
            )
            .fetch_one(&self.pool)
            .await
            .map_err(failed)?;

        for policy_id in in_service {
            let responder_ids: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT DISTINCT tm."userId"
                   FROM "TeamMember" tm
                   WHERE tm."projectId" = $1
                     AND tm."hasAcceptedInvitation" = TRUE
                     AND tm."deletedAt" IS NULL
                     AND tm."userId" IN (
                       SELECT u."userId"
                       FROM "OnCallDutyPolicyEscalationRuleUser" u
                       JOIN "OnCallDutyPolicyEscalationRule" r
                         ON r."_id" = u."onCallDutyPolicyEscalationRuleId"
                       WHERE r."onCallDutyPolicyId" = $2
                         AND r."deletedAt" IS NULL
                         AND u."deletedAt" IS NULL
                         AND u."userId" IS NOT NULL
                       UNION
                       SELECT m."userId"
                       FROM "OnCallDutyPolicyEscalationRuleTeam" t
                       JOIN "OnCallDutyPolicyEscalationRule" r
                         ON r."_id" = t."onCallDutyPolicyEscalationRuleId"
                       JOIN "TeamMember" m
                         ON m."teamId" = t."teamId"
                         AND m."projectId" = $1
                         AND m."hasAcceptedInvitation" = TRUE
                         AND m."deletedAt" IS NULL
                       WHERE r."onCallDutyPolicyId" = $2
                         AND r."deletedAt" IS NULL
                         AND t."deletedAt" IS NULL
                         AND t."teamId" IS NOT NULL
                       UNION
                       SELECT lu."userId"
                       FROM "OnCallDutyPolicyEscalationRuleSchedule" s
                       JOIN "OnCallDutyPolicyEscalationRule" r
                         ON r."_id" = s."onCallDutyPolicyEscalationRuleId"
                       JOIN "OnCallDutyPolicySchedule" sc
                         ON sc."_id" = s."onCallDutyPolicyScheduleId"
                         AND sc."deletedAt" IS NULL
                       JOIN "OnCallDutyPolicyScheduleLayer" sl
                         ON sl."onCallDutyPolicyScheduleId" = sc."_id"
                         AND sl."deletedAt" IS NULL
                       JOIN "OnCallDutyPolicyScheduleLayerUser" lu
                         ON lu."onCallDutyPolicyScheduleLayerId" = sl."_id"
                         AND lu."deletedAt" IS NULL
                       WHERE r."onCallDutyPolicyId" = $2
                         AND r."deletedAt" IS NULL
                         AND s."deletedAt" IS NULL
                         AND s."onCallDutyPolicyScheduleId" IS NOT NULL
                     )"#,
            )
            .bind(pid)
            .bind(policy_id)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
            if responder_ids.is_empty() {
                continue;
            }
            if has_default_custom_channel {
                return Ok(true);
            }
            let reachable: bool = sqlx::query_scalar(
                r#"SELECT EXISTS (
                     SELECT 1
                     FROM "UserNotificationRule" nr
                     WHERE nr."projectId" = $1
                       AND nr."userId" = ANY($2)
                       AND COALESCE(nr."isOptOut", FALSE) = FALSE
                       AND nr."deletedAt" IS NULL
                       AND (
                         EXISTS (SELECT 1 FROM "UserEmail" e WHERE e."projectId" = $1 AND e."userId" = nr."userId" AND e."isVerified" = TRUE AND e."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserPush" p WHERE p."projectId" = $1 AND p."userId" = nr."userId" AND p."isVerified" = TRUE AND p."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserSMS" s WHERE s."projectId" = $1 AND s."userId" = nr."userId" AND (s."isVerified" = TRUE OR ($3 AND s."isAddedByAdmin" = TRUE)) AND s."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserCall" c WHERE c."projectId" = $1 AND c."userId" = nr."userId" AND (c."isVerified" = TRUE OR ($3 AND c."isAddedByAdmin" = TRUE)) AND c."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserWhatsApp" w WHERE w."projectId" = $1 AND w."userId" = nr."userId" AND w."isVerified" = TRUE AND w."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserSlack" sk WHERE sk."projectId" = $1 AND sk."userId" = nr."userId" AND sk."isVerified" = TRUE AND sk."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserMicrosoftTeams" mt WHERE mt."projectId" = $1 AND mt."userId" = nr."userId" AND mt."isVerified" = TRUE AND mt."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserMattermost" mm WHERE mm."projectId" = $1 AND mm."userId" = nr."userId" AND mm."isVerified" = TRUE AND mm."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserTelegram" tg WHERE tg."projectId" = $1 AND tg."userId" = nr."userId" AND tg."isVerified" = TRUE AND tg."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserWebhook" wh WHERE wh."projectId" = $1 AND wh."userId" = nr."userId" AND wh."deletedAt" IS NULL)
                       )
                   )"#,
            )
            .bind(pid)
            .bind(&responder_ids)
            .bind(allow_unverified_admin_phone)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)?;
            if reachable {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn has_pending_project_invitation(&self, project_id: &str) -> Result<bool, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(false);
        };
        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1 FROM "TeamMember"
                 WHERE "projectId" = $1
                   AND "hasAcceptedInvitation" = FALSE
                   AND "deletedAt" IS NULL
               )"#,
        )
        .bind(pid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        Ok(exists)
    }

    async fn can_user_be_paged_by_phone_or_app(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<bool>, DomainError> {
        let (Some(pid), Some(uid)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(None);
        };
        let is_member: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1 FROM "TeamMember"
                 WHERE "projectId" = $1
                   AND "userId" = $2
                   AND "hasAcceptedInvitation" = TRUE
                   AND "deletedAt" IS NULL
               )"#,
        )
        .bind(pid)
        .bind(uid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        if !is_member {
            return Ok(None);
        }
        let reachable: bool = sqlx::query_scalar(
            r#"SELECT (
                 EXISTS (SELECT 1 FROM "UserSMS" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                 OR EXISTS (SELECT 1 FROM "UserCall" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                 OR EXISTS (SELECT 1 FROM "UserWhatsApp" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                 OR EXISTS (SELECT 1 FROM "UserPush" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
               )"#,
        )
        .bind(pid)
        .bind(uid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        Ok(Some(reachable))
    }
}
