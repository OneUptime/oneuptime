//! A project made for a purchase on a cloud marketplace (`MarketplacePurchaseClaim.createProject`,
//! which made it through `ProjectService.create`): billed by the marketplace from the start, and
//! for the rest the project its owner would have got in the Dashboard.

use super::seed::seed_marketplace_project_defaults;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_auth::default_notification_settings::seed_default_notification_settings_via_service;
use ou_billing::SubscriptionPlan;
use ou_db_pg::{
    bind_sqlx_params, compile_insert, find_table, DbError, InteractionProps,
    PermissionRefreshRelay, PgRow, PgService, PgServiceConfig, Slug, SqlxPgExecutor, TakenBy,
};
use ou_domain_core::project_defaults::{
    apply_new_project_defaults, apply_server_retention_defaults, seed_project_defaults,
    DUPLICATE_PROJECT_NAME_MESSAGE,
};
use ou_domain_core::saas_analytics::{AttributionRow, SaasAnalytics};
use ou_notifications::operator_slack::{OperatorSlackWebhooks, ProjectCreatedNotice};
use serde_json::{json, Value};
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, PgExecutor, PgPool, Postgres, Transaction};
use std::sync::Arc;
use uuid::Uuid;

/// The longest a project's slug may be: its column's length.
const MAX_SLUG_LENGTH: usize = 100;

/// Who `$1` is, and the campaign they came from, in the columns a project of theirs keeps it in.
const SELECT_OWNER: &str = r#"SELECT jsonb_build_object(
        'createdOwnerName', "name", 'createdOwnerEmail', "email",
        'createdOwnerPhone', "companyPhoneNumber", 'createdOwnerCompanyName', "companyName",
        'utmCampaign', "utmCampaign", 'utmSource', "utmSource", 'utmMedium', "utmMedium",
        'utmTerm', "utmTerm", 'utmContent', "utmContent", 'utmId', "utmId",
        'utmSourcePlatform', "utmSourcePlatform", 'utmCreativeFormat', "utmCreativeFormat",
        'utmMarketingTactic', "utmMarketingTactic", 'gadSource', "gadSource",
        'gadCampaignId', "gadCampaignId", 'utmUrl', "utmUrl",
        'clickIds', "clickIds", 'firstTouchAttribution', "firstTouchAttribution")
    FROM "User" WHERE "_id" = $1"#;

/// A project to make for a purchase.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MarketplaceProject<'a> {
    pub name: &'a str,
    pub owner: Uuid,
    /// The marketplace that bills it.
    pub marketplace: &'a str,
    /// The plan it is on, its trial beginning `now`.
    pub plan: &'a SubscriptionPlan,
    pub now: DateTime<Utc>,
}

/// The refusal of a new project `name` for `owner`, when another project of theirs has the name:
/// the Dashboard's (`NameTakenException`).
pub(crate) async fn refuse_taken_name(
    database: impl PgExecutor<'_>,
    owner: Uuid,
    name: &str,
) -> Result<Option<DbError>, sqlx::Error> {
    let holder: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT p."_id" FROM "Project" p JOIN "TeamMember" tm ON tm."projectId" = p."_id"
           WHERE tm."userId" = $1 AND tm."hasAcceptedInvitation" AND tm."deletedAt" IS NULL
             AND p."deletedAt" IS NULL AND LOWER(BTRIM(p."name")) = LOWER($2)
           LIMIT 1"#,
    )
    .bind(owner)
    .bind(name.trim())
    .fetch_optional(database)
    .await?;
    Ok(holder.map(|holder| DbError::NameTaken {
        message: DUPLICATE_PROJECT_NAME_MESSAGE.to_string(),
        key_columns: vec!["name".to_string()],
        constraint: None,
        taken_by: Some(Box::new(TakenBy {
            is_archived: false,
            id: Some(holder.to_string()),
        })),
    }))
}

/// Makes `project` in `tx`, and answers its id: with the settings every new project starts with,
/// who made it and the campaign they came from, and the teams, statuses, severities and roles
/// nothing in it works without. [`NewProjects::complete`] does the rest, once `tx` is through.
pub(crate) async fn insert_marketplace_project(
    tx: &mut Transaction<'_, Postgres>,
    project: MarketplaceProject<'_>,
) -> Result<Uuid, sqlx::Error> {
    let Json(mut row): Json<PgRow> = sqlx::query_scalar(SELECT_OWNER)
        .bind(project.owner)
        .fetch_one(&mut **tx)
        .await?;
    let id = Uuid::new_v4();
    let trial = project.plan.trial_period().filter(|days| *days > 0);
    let trial_ends_at = trial.map(|days| project.now + ChronoDuration::days(days));
    for (column, value) in [
        ("_id", json!(id)),
        ("version", json!(1)),
        ("name", json!(project.name)),
        (
            "slug",
            json!(Slug::get_slug(project.name, Some(MAX_SLUG_LENGTH))),
        ),
        ("createdByUserId", json!(project.owner)),
        ("createdByActorType", json!("User")),
        ("createdByActorId", json!(project.owner)),
        ("billingMarketplace", json!(project.marketplace)),
        (
            "paymentProviderPlanId",
            json!(project.plan.monthly_plan_id()),
        ),
        ("planName", json!(project.plan.name())),
        (
            "trialEndsAt",
            json!(trial_ends_at.map(|ends_at| ends_at.to_rfc3339())),
        ),
        ("paymentProviderSubscriptionStatus", json!("active")),
        ("paymentProviderMeteredSubscriptionStatus", json!("active")),
        (
            "welcomeChecklistState",
            json!({ "startedWithOutcomes": true }),
        ),
    ] {
        row.insert(column.to_string(), value);
    }
    apply_new_project_defaults(&mut row);
    let table = find_table("Project").ok_or(sqlx::Error::RowNotFound)?;
    let insert = compile_insert(table, &row)
        .map_err(Into::into)
        .map_err(sqlx::Error::Encode)?;
    bind_sqlx_params(sqlx::query(AssertSqlSafe(insert.sql)), &insert.params)
        .execute(&mut **tx)
        .await?;
    seed_marketplace_project_defaults(tx, id, project.owner).await?;
    Ok(id)
}

/// What a project made for a purchase gets once the purchase pays for it, and who hears of it:
/// as after one made in the Dashboard (`ProjectService.onCreateSuccess`).
#[derive(Debug, Clone)]
pub struct NewProjects {
    /// The server's records, with every table's hooks.
    pub records: Arc<PgService>,
    /// What builds its owner's permissions again.
    pub permissions: PermissionRefreshRelay,
    /// The operator's Slack channel for new projects.
    pub operator_slack: OperatorSlackWebhooks,
    pub analytics: Arc<SaasAnalytics>,
}

impl NewProjects {
    /// Written straight into `pool`, and told to nobody.
    pub fn on(pool: PgPool) -> Self {
        let executor = SqlxPgExecutor::new(pool, None);
        Self {
            records: Arc::new(PgService::new(
                Arc::new(executor),
                PgServiceConfig::without_key(),
            )),
            permissions: PermissionRefreshRelay::new(),
            operator_slack: OperatorSlackWebhooks::default(),
            analytics: Arc::default(),
        }
    }

    /// Completes `project_id`, made for `owner`: the default records and the retention its
    /// purchase did not wait for, and the owner's own settings and permissions. Then the operator
    /// and the analytics hear of it. The purchase pays for it by now, so what fails is in the log,
    /// and undoes nothing.
    pub(crate) async fn complete(&self, project_id: Uuid, owner: Uuid) {
        let records = self.records.as_ref();
        let (id, owner) = (project_id.to_string(), owner.to_string());
        let seeded = seed_project_defaults(records, &id, Some(&owner), &self.permissions).await;
        let settings = seed_default_notification_settings_via_service(records, &id, &owner).await;
        let made = self.with_the_servers_retention(project_id).await;
        if let Ok(Some(project)) = &made {
            self.tell(&id, project);
        }
        for (step, failure) in [
            ("its default records were not made", seeded.err()),
            ("its owner's notifications were not set up", settings.err()),
            ("nobody was told of it", made.err()),
        ] {
            if let Some(failure) = failure {
                tracing::error!("Project {id} was bought on a marketplace, and {step}: {failure}");
            }
        }
    }

    /// The project `id`, once it keeps its records as long as the server says new projects do.
    async fn with_the_servers_retention(&self, id: Uuid) -> Result<Option<PgRow>, DbError> {
        let records = self.records.as_ref();
        let table = find_table("Project").ok_or(DbError::NotFound("Project".to_string()))?;
        apply_server_retention_defaults(records, table, &id.to_string()).await;
        records
            .find_one_by_id(table, id, None, &InteractionProps::root())
            .await
    }

    /// Tells the analytics and the operator's Slack channel of a new project.
    fn tell(&self, id: &str, project: &PgRow) {
        let text = |column: &str| {
            let text = project.get(column).and_then(Value::as_str);
            text.map(str::to_string)
        };
        let (owner_email, plan_name) = (text("createdOwnerEmail"), text("planName"));
        self.analytics.on_project_created(
            id,
            owner_email.as_deref().unwrap_or_default(),
            plan_name.as_deref().unwrap_or_default(),
            &AttributionRow::from_pg_row(project),
        );
        self.operator_slack
            .notify_project_created(&ProjectCreatedNotice {
                project_id: Some(id.to_string()),
                project_name: text("name"),
                created_owner_name: text("createdOwnerName"),
                created_owner_email: owner_email,
                plan_name,
                subscription_status: text("paymentProviderSubscriptionStatus"),
                is_billing_enabled: true,
            });
    }
}
