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
    MemberOnboardingState, ProjectPlanLimits, ProjectRecord, ProjectStore, TeamMemberRecord,
    TeamRecord,
};
use crate::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::{PlanType, Slug};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::collections::HashMap;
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
    "smsOrCallCurrentBalanceInUSDCents", "requireSsoForLogin", "manageSignInWithSso",
    "incidentCounter", "alertCounter", "scheduledMaintenanceCounter", "incidentEpisodeCounter",
    "alertEpisodeCounter", "securityCaseCounter", "incidentNumberPrefix", "alertNumberPrefix",
    "scheduledMaintenanceNumberPrefix", "incidentRetentionInDays", "alertRetentionInDays",
    "productSettings", "memberOnboardingConfig"
    FROM "Project" WHERE "deletedAt" IS NULL"#;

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
    project.retention.incident_days =
        u32::try_from(unsigned(row, "incidentRetentionInDays")?).unwrap_or(u32::MAX);
    project.retention.alert_days =
        u32::try_from(unsigned(row, "alertRetentionInDays")?).unwrap_or(u32::MAX);
    project.visible_products =
        visible_products_of(row.try_get::<Option<Value>, _>("productSettings")?.as_ref());
    if let Some(config) = row.try_get::<Option<Value>, _>("memberOnboardingConfig")? {
        project.onboarding_config = config;
    }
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
            let rows = sqlx::query(sql)
                .bind(&ids)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
            for row in &rows {
                let (project, provider) = provider_from(row).map_err(failed)?;
                providers[slot].entry(project).or_default().push(provider);
            }
        }
        Ok(projects
            .into_iter()
            .map(|(id, mut project)| {
                project.user_pinned_products = pinned.remove(&id).unwrap_or_default();
                project.sso_providers = providers[0].remove(&id).unwrap_or_default();
                project.oidc_providers = providers[1].remove(&id).unwrap_or_default();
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
    let mut query = sqlx::query(&sql);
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
        let rows = sqlx::query(&format!(r#"{SELECT_PROJECTS} AND "_id" = $1"#))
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
        let hidden = json!(hidden_products_of(&project.visible_products));
        let default_config = ProjectRecord::new(&project.id, "").onboarding_config;
        sqlx::query(
            r#"INSERT INTO "Project" AS p ("_id", "name", "slug", "planName", "trialEndsAt",
               "smsOrCallCurrentBalanceInUSDCents", "requireSsoForLogin", "manageSignInWithSso",
               "incidentCounter", "alertCounter", "scheduledMaintenanceCounter",
               "incidentEpisodeCounter", "alertEpisodeCounter", "securityCaseCounter",
               "incidentNumberPrefix", "alertNumberPrefix", "scheduledMaintenanceNumberPrefix",
               "incidentRetentionInDays", "alertRetentionInDays", "productSettings",
               "memberOnboardingConfig", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
               $18, $19,
               CASE WHEN $20::jsonb = '[]'::jsonb THEN NULL ELSE jsonb_build_object('hidden', $20::jsonb,
               'keptHiddenWithData', '[]'::jsonb, 'chosenBy', 'member') END,
               CASE WHEN $21::jsonb = $22::jsonb THEN NULL ELSE $21::jsonb END, 1, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
               "planName" = EXCLUDED."planName", "trialEndsAt" = EXCLUDED."trialEndsAt",
               "smsOrCallCurrentBalanceInUSDCents" = EXCLUDED."smsOrCallCurrentBalanceInUSDCents",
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
               "incidentRetentionInDays" = EXCLUDED."incidentRetentionInDays",
               "alertRetentionInDays" = EXCLUDED."alertRetentionInDays",
               "productSettings" = CASE
                 WHEN COALESCE(p."productSettings" -> 'hidden', '[]'::jsonb) @> $20::jsonb
                  AND $20::jsonb @> COALESCE(p."productSettings" -> 'hidden', '[]'::jsonb)
                 THEN p."productSettings"
                 ELSE jsonb_build_object('hidden', $20::jsonb, 'keptHiddenWithData',
                   COALESCE(p."productSettings" -> 'keptHiddenWithData', '[]'::jsonb),
                   'chosenBy', 'member') END,
               "memberOnboardingConfig" = CASE
                 WHEN p."memberOnboardingConfig" IS NULL AND $21::jsonb = $22::jsonb THEN NULL
                 ELSE $21::jsonb END,
               "version" = p."version" + 1, "updatedAt" = now()"#,
        )
        .bind(id)
        .bind(&project.name)
        .bind(Slug::get_slug(nonempty(&project.name).unwrap_or("project"), Some(100)))
        .bind(project.plan.as_str())
        .bind(project.trial_ends_at_ms.and_then(at))
        .bind(int4(project.sms_or_call_balance_cents, "The SMS and call balance")?)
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
        .bind(count4(u64::from(project.retention.incident_days), "The incident retention")?)
        .bind(count4(u64::from(project.retention.alert_days), "The alert retention")?)
        .bind(&hidden)
        .bind(&project.onboarding_config)
        .bind(&default_config)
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
        let rows = sqlx::query(&format!(r#"{SELECT_PROJECTS} ORDER BY "createdAt", "_id""#))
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
}
