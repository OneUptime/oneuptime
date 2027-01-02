//! The platform's store over the tables Node's release keeps (#13962):
//! SLOs, status pages and their computed contents, domains, ACME challenges,
//! subscribers, scheduled maintenance events, attachments, files, forms and
//! follow-ups, security cases, playbook runs, blocklist feeds, data sources,
//! dashboards, calendar feeds and on-call shifts, short links, and tool
//! import runs — read and written in the columns and shapes Node's services
//! read and write, so either release reads what the other wrote.

use crate::maintenance_calendar::TeamMaintenanceCalendarData;
use crate::node_rows::{ContentRead, NodeRow};
use crate::oncall_calendar_feed::ScheduleSegments;
use crate::pg_subscribers::is_subscription_status_active;
use crate::public_form::FORM_LOGO_MAX_BYTES;
use crate::security_protected_addresses::{ProtectedAddressGroup, ProtectedAddresses};
use crate::state::{
    ActiveFormPrivateUserSession, AttachmentHolder, AttachmentOwner, CalendarFeedFacts,
    CalendarFeedKind, CalendarFeedRecord, CalendarFeedSchedule, DashboardRecord, DataSourceRecord,
    FormFollowUpDetail, FormFollowUpRecord, FormFollowerRecord, FormRecord, FormSecuritySettings,
    HashedSecret, ImageOwner, NoticeRecipient, PlatformConfig, PlatformStore, PlaybookRunStatus,
    ScheduledMaintenanceRecord, SecurityBlocklistFeedRecord, SecurityCaseRecord,
    SecurityPlaybookRunRecord, ShortLinkRecord, SloBurnRateRuleRecord,
    SloErrorBudgetPolicyTierRecord, SloRecord, StatusPageBadgeRecord, StatusPageContent,
    StatusPageDomainRecord, StatusPageMasterPageRecord, StatusPageRecord, StatusPageSubscriberFull,
    StatusPageSubscriberPolicy, StatusPageSubscriberRecord, StoreResult, StoredFile,
    SubscriberMessageTemplate, UnsubscribedSubscriberOutcome, UserShiftSchedule, VisitorRequests,
};
use crate::topology::{
    TopologyCollectionRequest, TopologyCollectionSearchRequest,
    TopologyEntityAllTimeConnectionsRequest, TopologyEntityAllTimeRequest,
    TopologyEntityConnectionsRequest, TopologyEntityRequest,
};
use crate::PlatformError;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_base_api::SubscriptionPlan;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::hooks::create_limit::CreateLimit;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::milestones::{ProjectMilestones, ProjectMilestonesRelay};
use ou_db_pg::{AccessChangeRelay, DbError, PlanType, PostgresErrorTranslator, ReadCondition};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_security::page_ip_allowlist_entries;
use ou_wire::ExceptionCode;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Who Node records as having written a row no user wrote.
pub const SYSTEM_ACTOR: &str = "System";

/// What a caller is told when the database cannot be read or written.
pub const STORE_UNAVAILABLE_MESSAGE: &str =
    "OneUptime could not reach its database. Please try again in a moment.";

/// The platform's store over PostgreSQL (and optional ClickHouse for SLO history).
#[derive(Debug, Clone)]
pub struct PgPlatformStore {
    pool: PgPool,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    ch_client: Option<ClickHouseClient>,
    is_billing_enabled: bool,
    subscription_plans: Vec<SubscriptionPlan>,
    /// What a project protects, which its blocklist feeds hold their entries to.
    protected_addresses: Arc<ProtectedAddresses>,
    milestones: ProjectMilestonesRelay,
    /// What the inventory that Topology shows is held to; `None` for every item of it.
    inventory_read: Option<ReadCondition>,
}

impl PgPlatformStore {
    /// A store over `pool`, reading and writing encrypted columns with the
    /// installation's encryption secret (and the one before it, to read).
    pub fn new(pool: PgPool, config: &PlatformConfig) -> Self {
        let ch_client = config
            .clickhouse
            .as_ref()
            .and_then(|cfg| ClickHouseClient::new(cfg.clone()).ok());
        Self {
            protected_addresses: Arc::new(ProtectedAddresses::new(
                pool.clone(),
                String::new(),
                SsrfPolicy::default(),
            )),
            pool,
            encryption_secret: config.encryption_secret.clone(),
            previous_encryption_secret: config.previous_encryption_secret.clone(),
            ch_client,
            is_billing_enabled: config.is_billing_enabled,
            subscription_plans: config.subscription_plans.clone(),
            milestones: ProjectMilestonesRelay::new(),
            inventory_read: None,
        }
    }

    /// Wires a shared [`ProjectMilestones`] recorder (`#14805`).
    #[must_use]
    pub fn with_milestones(self, milestones: Arc<ProjectMilestones>) -> Self {
        self.milestones.fill(milestones);
        self
    }

    pub(crate) fn milestones(&self) -> Arc<ProjectMilestones> {
        if let Some(existing) = self.milestones.get() {
            return Arc::clone(existing);
        }
        let created = Arc::new(ProjectMilestones::new(
            self.pool.clone(),
            AccessChangeRelay::new(),
            None,
        ));
        let _ = self.milestones.fill(created);
        self.milestones.get().cloned().unwrap_or_else(|| {
            Arc::new(ProjectMilestones::new(
                self.pool.clone(),
                AccessChangeRelay::new(),
                None,
            ))
        })
    }

    /// The same, holding feeds to what `protected_addresses` reads: the server's, which knows
    /// OneUptime Cloud's probe addresses and how it may reach an edge's published ranges.
    #[must_use]
    pub fn with_protected_addresses(
        mut self,
        protected_addresses: Arc<ProtectedAddresses>,
    ) -> Self {
        self.protected_addresses = protected_addresses;
        self
    }

    /// What a project protects.
    pub(crate) fn protected_addresses(&self) -> &ProtectedAddresses {
        &self.protected_addresses
    }

    /// Evaluates whether a project row satisfies `required` when billing is enabled.
    pub(crate) fn project_satisfies_plan(
        &self,
        required: PlanType,
        plan_id: Option<&str>,
        subscription_status: Option<&str>,
        metered_status: Option<&str>,
    ) -> bool {
        if !self.is_billing_enabled || required == PlanType::Free {
            return true;
        }
        if ![subscription_status, metered_status]
            .into_iter()
            .all(is_subscription_status_active)
        {
            return false;
        }
        crate::state::resolve_plan_type_from_list(&self.subscription_plans, plan_id)
            .is_some_and(|plan| plan.satisfies(required))
    }

    /// Attaches a ClickHouse client for reading `SloHistory` event buckets.
    pub fn with_clickhouse(mut self, client: ClickHouseClient) -> Self {
        self.ch_client = Some(client);
        self
    }

    /// The optional ClickHouse client, for the reads of an SLO's requests and counts.
    pub fn clickhouse(&self) -> Option<&ClickHouseClient> {
        self.ch_client.as_ref()
    }

    /// The pool the store reads and writes through.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// What the inventory that Topology shows is held to.
    pub(crate) fn inventory_read(&self) -> Option<&ReadCondition> {
        self.inventory_read.as_ref()
    }

    /// The installation's encryption secret, and the one before it while it is rotated.
    pub(crate) fn encryption_secrets(&self) -> (&str, Option<&str>) {
        (
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
    }

    /// A value as Node keeps an encrypted column (`Encryption.encrypt`).
    pub(crate) fn encrypted(&self, value: &str) -> String {
        ou_crypto::encrypt(value, &self.encryption_secret)
    }

    /// An encrypted column as Node reads it (`Encryption.decrypt`): a value
    /// that is not ciphertext was kept before the column was encrypted and
    /// is read as it is; ciphertext that decrypts under neither secret is
    /// read as nothing, which matches nothing.
    pub(crate) fn decrypted(&self, stored: String) -> String {
        ou_crypto::read_stored_value(
            &stored,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
        .unwrap_or_default()
    }

    fn subscriber_of(&self, row: &PgRow) -> Result<StatusPageSubscriberRecord, sqlx::Error> {
        let unsubscribe_token = row
            .try_get::<Option<String>, _>("unsubscribeToken")?
            .map(|stored| self.decrypted(stored))
            .unwrap_or_default();
        Ok(StatusPageSubscriberRecord {
            id: id_text(row, "_id")?,
            status_page_id: id_text(row, "statusPageId")?,
            project_id: id_text(row, "projectId")?,
            subscriber_email: row.try_get("subscriberEmail")?,
            unsubscribe_token,
            is_confirmed: row.try_get("isSubscriptionConfirmed")?,
            is_unsubscribed: row.try_get("isUnsubscribed")?,
            subscribed_resource_ids: row.try_get("resourceIds")?,
        })
    }
}

/// The column a write left empty that the table requires (`not_null_violation`).
fn required_column(err: &sqlx::Error) -> Option<String> {
    let err = err.as_database_error()?;
    if err.code().as_deref() != Some("23502") {
        return None;
    }
    err.try_downcast_ref::<sqlx::postgres::PgDatabaseError>()?
        .column()
        .map(str::to_string)
}

/// Maps a translated [`DbError`] from [`PostgresErrorTranslator`] into a [`PlatformError`],
/// returning `None` when the error remained an untranslated database failure.
fn translated_db_error(err: DbError) -> Option<PlatformError> {
    match err {
        DbError::BadData(msg)
        | DbError::NameTaken { message: msg, .. }
        | DbError::ValueTaken { message: msg, .. } => Some(PlatformError::BadData(msg)),
        DbError::QueryTimeout(message) => Some(PlatformError::Refused {
            code: ExceptionCode::QueryTimeoutException,
            message,
        }),
        _ => None,
    }
}

/// A database failure as the store reports it: translates PostgreSQL constraint, invalid-input,
/// length, and query-timeout SQLSTATEs into actionable errors; anything else reports that the
/// database could not be reached right now.
pub fn failed(err: sqlx::Error) -> PlatformError {
    if let Some(column) = required_column(&err) {
        return PlatformError::BadData(format!(
            "{column} is required. Fill in {column}, then try again."
        ));
    }
    if let Some(mapped) = translated_db_error(PostgresErrorTranslator::translate_sqlx(&err, None)) {
        return mapped;
    }
    tracing::warn!(error = %err, "The platform store could not read or write its database.");
    PlatformError::ServiceUnavailable {
        message: STORE_UNAVAILABLE_MESSAGE.to_string(),
        retry_after_secs: None,
    }
}

/// An ID as Node's `ObjectID.isValidUUID` takes one: 8-4-4-4-12 hex digits.
pub fn id_of(value: &str) -> Option<Uuid> {
    let is_hyphenated = value.len() == 36
        && value
            .char_indices()
            .all(|(index, c)| matches!(index, 8 | 13 | 18 | 23) == (c == '-'));
    is_hyphenated.then(|| Uuid::parse_str(value).ok()).flatten()
}

pub(crate) fn id_text(row: &PgRow, column: &str) -> Result<String, sqlx::Error> {
    Ok(row.try_get::<Uuid, _>(column)?.to_string())
}

pub(crate) fn ids_of(values: &[String]) -> Vec<Uuid> {
    values.iter().filter_map(|value| id_of(value)).collect()
}

/// The columns a status page is read with, and the page's sign-in and form
/// links alongside: its forms in the order they were made.
const STATUS_PAGE_COLUMNS: &str = r#"
    sp."_id", sp."projectId", sp."name", sp."pageTitle", sp."description", sp."pageDescription",
    sp."defaultLanguage", sp."theme", sp."visualTheme", sp."isPublicStatusPage",
    sp."isArchived", sp."enableSearchEngineIndexing", sp."enableMasterPassword",
    sp."masterPassword", sp."masterPasswordSalt", sp."ipWhitelist", sp."requireSsoForLogin",
    sp."showAnnouncementsOnStatusPage",
    sp."showScheduledMaintenanceEventsOnStatusPage",
    COALESCE((SELECT p."isBlocked" FROM "Project" p WHERE p."_id" = sp."projectId" AND p."deletedAt" IS NULL LIMIT 1), FALSE) AS "isProjectBlocked",
    EXISTS (SELECT 1 FROM "StatusPageSSO" sso WHERE sso."statusPageId" = sp."_id"
            AND sso."isEnabled" AND sso."deletedAt" IS NULL) AS "ssoEnabled",
    EXISTS (SELECT 1 FROM "StatusPageOIDC" oidc WHERE oidc."statusPageId" = sp."_id"
            AND oidc."isEnabled" AND oidc."deletedAt" IS NULL) AS "oidcEnabled",
    ARRAY(SELECT form."_id"::text FROM "StatusPageForm" spf
          JOIN "Form" form ON form."_id" = spf."formId"
          WHERE spf."statusPageId" = sp."_id"
          ORDER BY form."createdAt" ASC, form."_id" ASC) AS "formIds",
    ARRAY(SELECT spl."labelId"::text FROM "StatusPageLabel" spl
          WHERE spl."statusPageId" = sp."_id"
          ORDER BY spl."labelId" ASC) AS "labelIds"
"#;

const DOMAIN_COLUMNS: &str = r#""fullDomain", "cnameVerificationToken", "isCnameVerified",
    "isSslProvisioned", "isCustomCertificate""#;

fn domain_of(row: &PgRow) -> Result<StatusPageDomainRecord, sqlx::Error> {
    Ok(StatusPageDomainRecord {
        full_domain: row.try_get("fullDomain")?,
        cname_verification_token: row.try_get("cnameVerificationToken")?,
        is_cname_verified: row.try_get("isCnameVerified")?,
        is_ssl_provisioned: row.try_get("isSslProvisioned")?,
        is_custom_certificate: row.try_get("isCustomCertificate")?,
    })
}

const SUBSCRIBER_COLUMNS: &str = r#"
    s."_id", s."statusPageId", s."projectId", s."subscriberEmail", s."unsubscribeToken",
    s."isSubscriptionConfirmed", s."isUnsubscribed",
    ARRAY(SELECT r."statusPageResourceId"::text FROM "StatusPageSubscriberStatusPageResource" r
          WHERE r."statusPageSubscriberId" = s."_id"
          ORDER BY r."statusPageResourceId") AS "resourceIds"
"#;

const MAINTENANCE_COLUMNS: &str = r#"
    m."_id", m."projectId", m."title", m."description", m."startsAt", m."endsAt",
    state."name" AS "stateName", m."isVisibleOnStatusPage", m."publishOnStatusPageAt",
    m."updatedAt",
    ARRAY(SELECT j."statusPageId"::text FROM "ScheduledMaintenanceStatusPage" j
          WHERE j."scheduledMaintenanceId" = m."_id" ORDER BY j."statusPageId") AS "statusPageIds"
"#;

fn maintenance_of(row: &PgRow) -> Result<ScheduledMaintenanceRecord, sqlx::Error> {
    Ok(ScheduledMaintenanceRecord {
        id: id_text(row, "_id")?,
        project_id: id_text(row, "projectId")?,
        title: row.try_get("title")?,
        description: row
            .try_get::<Option<String>, _>("description")?
            .unwrap_or_default(),
        starts_at: row.try_get("startsAt")?,
        ends_at: row.try_get("endsAt")?,
        current_state_name: row.try_get("stateName")?,
        status_page_ids: row.try_get("statusPageIds")?,
        // Node asks for `isVisibleOnStatusPage: true`: an unset one is not.
        is_visible_on_status_page: row
            .try_get::<Option<bool>, _>("isVisibleOnStatusPage")?
            .unwrap_or(false),
        publish_on_status_page_at: row.try_get("publishOnStatusPageAt")?,
        updated_at: row.try_get("updatedAt")?,
    })
}

const FORM_COLUMNS: &str = r#"
    f."_id", f."projectId", f."shareKey", f."name", f."description", f."fields",
    f."isEnabled", f."requireSignIn", f."ipWhitelist",
    f."targetType", f."targetSettings", f."templates", f."successMessage",
    f."enableFollowUps", f."logoFileId", f."logoAltText", f."faviconFileId",
    p."paymentProviderPlanId", p."paymentProviderSubscriptionStatus",
    p."paymentProviderMeteredSubscriptionStatus"
"#;

const FORM_PROJECT_JOIN: &str = r#"
    JOIN "Project" p ON p."_id" = f."projectId"
      AND p."deletedAt" IS NULL
      AND COALESCE(p."isBlocked", FALSE) = FALSE
"#;

/// The entries of a form's `ipWhitelist` column (`getFormIpAllowlistEntries`): one a line,
/// trimmed, blanks dropped.
fn ip_allowlist_of(stored: Option<String>) -> Vec<String> {
    stored
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// What a form's own row holds of it; [`PgPlatformStore::complete_form`] adds the rest.
fn form_of(store: &PgPlatformStore, row: &PgRow) -> Result<FormRecord, sqlx::Error> {
    let fields = match row.try_get::<Option<Value>, _>("fields")? {
        Some(Value::Array(fields)) => fields,
        _ => Vec::new(),
    };
    let ip_allowlist = ip_allowlist_of(row.try_get("ipWhitelist")?);
    let plan_id: Option<String> = row.try_get("paymentProviderPlanId")?;
    let sub_status: Option<String> = row.try_get("paymentProviderSubscriptionStatus")?;
    let metered_status: Option<String> = row.try_get("paymentProviderMeteredSubscriptionStatus")?;
    let project_on_forms_plan = store.project_satisfies_plan(
        PlanType::Growth,
        plan_id.as_deref(),
        sub_status.as_deref(),
        metered_status.as_deref(),
    );
    Ok(FormRecord {
        id: id_text(row, "_id")?,
        project_id: id_text(row, "projectId")?,
        share_key: id_text(row, "shareKey")?,
        domains: Vec::new(),
        title: row.try_get("name")?,
        description: row
            .try_get::<Option<String>, _>("description")?
            .unwrap_or_default(),
        fields,
        is_enabled: row.try_get("isEnabled")?,
        require_sign_in: row.try_get("requireSignIn")?,
        ip_allowlist,
        target_type: row
            .try_get::<Option<String>, _>("targetType")?
            .unwrap_or_else(|| "Incident".to_string()),
        target_settings: row.try_get("targetSettings")?,
        templates: row.try_get("templates")?,
        success_message: row.try_get("successMessage")?,
        enable_follow_ups: row
            .try_get::<Option<bool>, _>("enableFollowUps")?
            .unwrap_or(true),
        logo_file_id: row
            .try_get::<Option<Uuid>, _>("logoFileId")?
            .map(|u| u.to_string()),
        logo_alt_text: row.try_get("logoAltText")?,
        favicon_file_id: row
            .try_get::<Option<Uuid>, _>("faviconFileId")?
            .map(|u| u.to_string()),
        branding_logo: None,
        branding_favicon: None,
        project_on_forms_plan,
    })
}

impl PgPlatformStore {
    async fn status_page_where(
        &self,
        condition: &str,
        key: &str,
    ) -> Result<Option<StatusPageRecord>, sqlx::Error> {
        let sql = format!(
            r#"SELECT {STATUS_PAGE_COLUMNS} FROM "StatusPage" sp
               WHERE sp."deletedAt" IS NULL AND {condition}"#
        );
        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(key)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        let id: Uuid = row.try_get("_id")?;
        let project_id_uuid: Uuid = row.try_get("projectId")?;
        let domains = self
            .domains_of("StatusPageDomain", "statusPageId", id)
            .await?;
        // `verifyHashedColumnValue` is asked only of a page whose master
        // password is turned on and set.
        let enabled: bool = row.try_get("enableMasterPassword")?;
        let salt: Option<String> = row.try_get("masterPasswordSalt")?;
        let master_password = row
            .try_get::<Option<String>, _>("masterPassword")?
            .filter(|hash| enabled && !hash.is_empty())
            .map(|hash| HashedSecret { hash, salt });
        Ok(Some(StatusPageRecord {
            id: id.to_string(),
            project_id: project_id_uuid.to_string(),
            name: row.try_get("name")?,
            page_title: row.try_get("pageTitle")?,
            description: row
                .try_get::<Option<String>, _>("description")?
                .unwrap_or_default(),
            page_description: row.try_get("pageDescription")?,
            default_language: row.try_get("defaultLanguage")?,
            theme: row.try_get("theme")?,
            visual_theme: row.try_get("visualTheme")?,
            domains,
            is_public: row.try_get("isPublicStatusPage")?,
            is_archived: row.try_get("isArchived")?,
            is_project_blocked: row.try_get("isProjectBlocked")?,
            ip_allowlist: page_ip_allowlist_entries(
                row.try_get::<Option<&str>, _>("ipWhitelist")?
                    .unwrap_or_default(),
            ),
            require_sso_for_login: row.try_get("requireSsoForLogin")?,
            is_search_engine_indexing_enabled: row.try_get("enableSearchEngineIndexing")?,
            master_password,
            sso_enabled: row.try_get("ssoEnabled")?,
            oidc_enabled: row.try_get("oidcEnabled")?,
            sso_providers: Vec::new(),
            oidc_providers: Vec::new(),
            show_announcements: row.try_get("showAnnouncementsOnStatusPage")?,
            show_scheduled_maintenance_events: row
                .try_get("showScheduledMaintenanceEventsOnStatusPage")?,
            embedded_form_ids: row.try_get("formIds")?,
            label_ids: row.try_get("labelIds")?,
            assets: BTreeMap::new(),
            asset_file_types: BTreeMap::new(),
        }))
    }

    /// The custom domains that `table` keeps for the page or the form in its column `owner`, the
    /// newest first.
    pub(crate) async fn domains_of(
        &self,
        table: &str,
        owner: &str,
        owner_id: Uuid,
    ) -> Result<Vec<StatusPageDomainRecord>, sqlx::Error> {
        let sql = format!(
            r#"SELECT {DOMAIN_COLUMNS} FROM "{table}"
               WHERE "{owner}" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id""#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(owner_id)
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(domain_of)
            .collect()
    }

    async fn subscribers_where(
        &self,
        condition: &str,
        key: Uuid,
    ) -> Result<Vec<StatusPageSubscriberRecord>, sqlx::Error> {
        let sql = format!(
            r#"SELECT {SUBSCRIBER_COLUMNS} FROM "StatusPageSubscriber" s
               WHERE s."deletedAt" IS NULL AND {condition}
               ORDER BY s."createdAt", s."_id""#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(key)
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|row| self.subscriber_of(row))
            .collect()
    }

    async fn write_subscriber(
        &self,
        subscriber: &StatusPageSubscriberRecord,
    ) -> Result<(), sqlx::Error> {
        let (Some(id), Some(status_page_id), Some(project_id)) = (
            id_of(&subscriber.id),
            id_of(&subscriber.status_page_id),
            id_of(&subscriber.project_id),
        ) else {
            return Err(sqlx::Error::Protocol(
                "A subscriber's IDs must be UUIDs.".to_string(),
            ));
        };
        let resources = ids_of(&subscriber.subscribed_resource_ids);
        let mut transaction = self.pool.begin().await?;
        // The token is written once, encrypted, when the row is made; an
        // update never changes it (the column is computed in Node).
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriber" ("_id", "projectId", "statusPageId",
                   "subscriberEmail", "unsubscribeToken", "isSubscriptionConfirmed",
                   "isUnsubscribed", "unsubscribedAt", "isSubscribedToAllResources", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, CASE WHEN $7 THEN now() END, $8, 1, $9,
                   now(), now())
               ON CONFLICT ("_id") DO UPDATE SET
                   "subscriberEmail" = EXCLUDED."subscriberEmail",
                   "isSubscriptionConfirmed" = EXCLUDED."isSubscriptionConfirmed",
                   "isUnsubscribed" = EXCLUDED."isUnsubscribed",
                   "unsubscribedAt" = CASE WHEN EXCLUDED."isUnsubscribed"
                       THEN COALESCE("StatusPageSubscriber"."unsubscribedAt", now()) END,
                   "isSubscribedToAllResources" = EXCLUDED."isSubscribedToAllResources",
                   "version" = "StatusPageSubscriber"."version" + 1,
                   "updatedAt" = now()"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(status_page_id)
        .bind(&subscriber.subscriber_email)
        .bind(self.encrypted(&subscriber.unsubscribe_token))
        .bind(subscriber.is_confirmed)
        .bind(subscriber.is_unsubscribed)
        .bind(resources.is_empty())
        .bind(SYSTEM_ACTOR)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"DELETE FROM "StatusPageSubscriberStatusPageResource"
               WHERE "statusPageSubscriberId" = $1"#,
        )
        .bind(id)
        .execute(&mut *transaction)
        .await?;
        // Only the page's own resources are linked.
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriberStatusPageResource"
                   ("statusPageSubscriberId", "statusPageResourceId")
               SELECT $1, r."_id" FROM "StatusPageResource" r
               WHERE r."_id" = ANY($2) AND r."statusPageId" = $3 AND r."deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(&resources)
        .bind(status_page_id)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await
    }

    async fn maintenances_where(
        &self,
        project_id: Uuid,
        id: Option<Uuid>,
    ) -> Result<Vec<ScheduledMaintenanceRecord>, sqlx::Error> {
        let sql = format!(
            r#"SELECT {MAINTENANCE_COLUMNS} FROM "ScheduledMaintenance" m
               JOIN "ScheduledMaintenanceState" state
                 ON state."_id" = m."currentScheduledMaintenanceStateId"
               WHERE m."deletedAt" IS NULL AND m."projectId" = $1
                 AND ($2::uuid IS NULL OR m."_id" = $2)
               ORDER BY m."startsAt", m."_id""#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(id)
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(maintenance_of)
            .collect()
    }

    async fn holder_of(
        &self,
        owner: AttachmentOwner,
        id: Uuid,
    ) -> Result<Option<AttachmentHolder>, sqlx::Error> {
        let sql = match owner {
            AttachmentOwner::StatusPageAnnouncement => {
                r#"SELECT a."_id", a."projectId", a."showAnnouncementAt" AS "showAt",
                       NULL::uuid AS "scheduledMaintenanceId", true AS "isPublished",
                       ARRAY(SELECT f."fileId"::text FROM "StatusPageAnnouncementFile" f
                             WHERE f."statusPageAnnouncementId" = a."_id"
                             ORDER BY f."fileId") AS "fileIds",
                       ARRAY(SELECT s."statusPageId"::text FROM "AnnouncementStatusPage" s
                             WHERE s."announcementId" = a."_id"
                             ORDER BY s."statusPageId") AS "statusPageIds"
                   FROM "StatusPageAnnouncement" a
                   WHERE a."_id" = $1 AND a."deletedAt" IS NULL"#
            }
            AttachmentOwner::ScheduledMaintenancePublicNote => {
                r#"SELECT n."_id", n."projectId", NULL::timestamptz AS "showAt",
                       n."scheduledMaintenanceId", n."isPublished",
                       ARRAY(SELECT f."fileId"::text FROM "ScheduledMaintenancePublicNoteFile" f
                             WHERE f."scheduledMaintenancePublicNoteId" = n."_id"
                             ORDER BY f."fileId") AS "fileIds",
                       ARRAY[]::text[] AS "statusPageIds"
                   FROM "ScheduledMaintenancePublicNote" n
                   WHERE n."_id" = $1 AND n."deletedAt" IS NULL"#
            }
            AttachmentOwner::ScheduledMaintenanceInternalNote => {
                r#"SELECT n."_id", n."projectId", NULL::timestamptz AS "showAt",
                       n."scheduledMaintenanceId", true AS "isPublished",
                       ARRAY(SELECT f."fileId"::text FROM "ScheduledMaintenanceInternalNoteFile" f
                             WHERE f."scheduledMaintenanceInternalNoteId" = n."_id"
                             ORDER BY f."fileId") AS "fileIds",
                       ARRAY[]::text[] AS "statusPageIds"
                   FROM "ScheduledMaintenanceInternalNote" n
                   WHERE n."_id" = $1 AND n."deletedAt" IS NULL"#
            }
        };
        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(AttachmentHolder {
            id: id_text(&row, "_id")?,
            owner,
            project_id: id_text(&row, "projectId")?,
            file_ids: row.try_get("fileIds")?,
            status_page_ids: row.try_get("statusPageIds")?,
            show_at: row.try_get::<Option<DateTime<Utc>>, _>("showAt")?,
            scheduled_maintenance_id: row
                .try_get::<Option<Uuid>, _>("scheduledMaintenanceId")?
                .map(|id| id.to_string()),
            is_published: row.try_get("isPublished")?,
        }))
    }

    /// `form` with what its own row does not hold: its custom domains and its images.
    async fn complete_form(&self, mut form: FormRecord) -> Result<FormRecord, sqlx::Error> {
        if let Some(id) = id_of(&form.id) {
            form.domains = self.domains_of("FormDomain", "formId", id).await?;
        }
        self.hydrate_form_branding(form).await
    }

    async fn hydrate_form_branding(&self, mut form: FormRecord) -> Result<FormRecord, sqlx::Error> {
        let logo_uuid = form.logo_file_id.as_deref().and_then(id_of);
        let favicon_uuid = form.favicon_file_id.as_deref().and_then(id_of);
        let Some(project_uuid) = id_of(&form.project_id) else {
            return Ok(form);
        };
        let mut ids = Vec::new();
        if let Some(u) = logo_uuid {
            ids.push(u);
        }
        if let Some(u) = favicon_uuid {
            if !ids.contains(&u) {
                ids.push(u);
            }
        }
        if ids.is_empty() {
            return Ok(form);
        }
        // A larger one is not shown, whichever of the two it is.
        let files = sqlx::query(
            r#"SELECT "_id", "fileType", "file" FROM "File"
               WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL
                 AND octet_length("file") <= $3"#,
        )
        .bind(&ids)
        .bind(project_uuid)
        .bind(i64::try_from(FORM_LOGO_MAX_BYTES).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?;
        for row in &files {
            let fid: Uuid = row.try_get("_id")?;
            let file_type: String = row.try_get("fileType")?;
            let bytes: Vec<u8> = row.try_get("file")?;
            if logo_uuid == Some(fid) {
                form.branding_logo = Some((file_type.clone(), bytes.clone()));
            }
            if favicon_uuid == Some(fid) {
                form.branding_favicon = Some((file_type, bytes));
            }
        }
        Ok(form)
    }

    async fn form_where(
        &self,
        condition: &str,
        key: Uuid,
    ) -> Result<Option<FormRecord>, sqlx::Error> {
        let sql = format!(
            r#"SELECT {FORM_COLUMNS} FROM "Form" f {FORM_PROJECT_JOIN}
               WHERE f."deletedAt" IS NULL AND {condition}"#
        );
        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(key)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        let form = form_of(self, &row)?;
        self.complete_form(form).await.map(Some)
    }
}

#[async_trait]
impl PlatformStore for PgPlatformStore {
    fn pg_pool(&self) -> Option<&sqlx::PgPool> {
        Some(self.pool())
    }

    fn project_milestones(&self) -> Option<Arc<ProjectMilestones>> {
        Some(self.milestones())
    }

    fn clickhouse_client(&self) -> Option<&ClickHouseClient> {
        self.clickhouse()
    }

    async fn get_slo(&self, project_id: &str, slo_id: &str) -> StoreResult<Option<SloRecord>> {
        self.pg_get_slo(project_id, slo_id).await
    }

    async fn list_slos(&self, project_id: &str) -> StoreResult<Vec<SloRecord>> {
        self.pg_list_slos(project_id).await
    }

    async fn list_burn_rate_rules(&self, slo_id: &str) -> StoreResult<Vec<SloBurnRateRuleRecord>> {
        self.pg_list_burn_rate_rules(slo_id).await
    }

    async fn add_burn_rate_rules(&self, rules: Vec<SloBurnRateRuleRecord>) -> StoreResult<()> {
        self.pg_add_burn_rate_rules(rules).await
    }

    async fn list_policy_tiers(
        &self,
        slo_id: &str,
    ) -> StoreResult<Vec<SloErrorBudgetPolicyTierRecord>> {
        self.pg_list_policy_tiers(slo_id).await
    }

    async fn find_status_page(&self, id_or_domain: &str) -> StoreResult<Option<StatusPageRecord>> {
        let needle = id_or_domain.trim();
        let found = if id_of(needle).is_some() {
            self.status_page_where(r#"sp."_id" = $1::uuid"#, needle)
                .await
        } else {
            self.status_page_where(
                // A custom domain opens its page while the project's domain it is under is
                // verified (`StatusPageService.resolveCustomDomainOrNull`).
                r#"sp."_id" = (SELECT d."statusPageId" FROM "StatusPageDomain" d
                   JOIN "Domain" parent ON parent."_id" = d."domainId"
                     AND parent."isVerified" = true AND parent."deletedAt" IS NULL
                   WHERE lower(d."fullDomain") = lower($1) AND d."deletedAt" IS NULL
                   ORDER BY d."createdAt" DESC LIMIT 1)"#,
                needle,
            )
            .await
        };
        found.map_err(failed)
    }

    async fn status_page_content(&self, status_page_id: &str) -> StoreResult<StatusPageContent> {
        self.pg_status_page_content(status_page_id).await
    }

    async fn find_status_page_domains(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageDomainRecord>> {
        let Some(id) = id_of(status_page_id) else {
            return Ok(Vec::new());
        };
        self.domains_of("StatusPageDomain", "statusPageId", id)
            .await
            .map_err(failed)
    }

    async fn has_verified_status_page_custom_domain(
        &self,
        status_page_id: &str,
        normalized_host: &str,
    ) -> StoreResult<bool> {
        self.pg_has_verified_status_page_custom_domain(status_page_id, normalized_host)
            .await
    }

    async fn get_status_page_master_page(
        &self,
        status_page_id: &str,
        include_customizations: bool,
    ) -> StoreResult<Option<StatusPageMasterPageRecord>> {
        self.pg_get_status_page_master_page(status_page_id, include_customizations)
            .await
    }

    async fn find_acme_challenge(&self, token: &str) -> StoreResult<Option<String>> {
        sqlx::query_scalar(
            r#"SELECT "challenge" FROM "AcmeChallenge"
               WHERE "token" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(token)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)
    }

    async fn read_content(&self, read: &ContentRead) -> StoreResult<Vec<NodeRow>> {
        self.read_content_rows(read).await
    }

    async fn find_status_page_badge(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageBadgeRecord>> {
        let Some(id) = id_of(status_page_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "projectId", "embeddedOverallStatusToken" FROM "StatusPage"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
                 AND "enableEmbeddedOverallStatus" = true AND "isArchived" = false
                 AND NOT EXISTS (SELECT 1 FROM "Project" p
                                 WHERE p."_id" = "StatusPage"."projectId" AND p."isBlocked")"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.map(|row| {
            Ok(StatusPageBadgeRecord {
                project_id: id_text(&row, "projectId")?,
                token: row
                    .try_get::<Option<String>, _>("embeddedOverallStatusToken")?
                    .map(|stored| self.decrypted(stored)),
            })
        })
        .transpose()
        .map_err(failed)
    }

    async fn get_subscriber(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberRecord>> {
        let Some(id) = id_of(subscriber_id) else {
            return Ok(None);
        };
        Ok(self
            .subscribers_where(r#"s."_id" = $1"#, id)
            .await
            .map_err(failed)?
            .into_iter()
            .next())
    }

    async fn list_subscribers(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberRecord>> {
        let Some(id) = id_of(status_page_id) else {
            return Ok(Vec::new());
        };
        self.subscribers_where(r#"s."statusPageId" = $1"#, id)
            .await
            .map_err(failed)
    }

    async fn upsert_subscriber(&self, subscriber: StatusPageSubscriberRecord) -> StoreResult<()> {
        self.write_subscriber(&subscriber).await.map_err(failed)
    }

    async fn get_subscriber_full(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberFull>> {
        self.pg_get_subscriber_full(subscriber_id).await
    }

    async fn list_subscribers_with(
        &self,
        status_page_id: &str,
        column: &str,
        contact: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberFull>> {
        self.pg_list_subscribers_with(status_page_id, column, contact)
            .await
    }

    async fn upsert_subscriber_full(
        &self,
        subscriber: StatusPageSubscriberFull,
    ) -> StoreResult<()> {
        self.pg_upsert_subscriber_full(subscriber, &[], &[]).await
    }

    async fn update_subscriber(
        &self,
        subscriber: StatusPageSubscriberFull,
        changed: &Map<String, Value>,
    ) -> StoreResult<()> {
        self.pg_update_subscriber(&subscriber, changed).await
    }

    async fn add_subscriber(
        &self,
        subscriber: StatusPageSubscriberFull,
        limits: Vec<Arc<dyn CreateLimit>>,
        jobs: Vec<JobWithRecord>,
    ) -> StoreResult<()> {
        self.pg_upsert_subscriber_full(subscriber, &limits, &jobs)
            .await
    }

    async fn soft_delete_subscriber(&self, subscriber_id: &str) -> StoreResult<()> {
        self.pg_soft_delete_subscriber(subscriber_id).await
    }

    async fn confirm_subscriber(&self, subscriber_id: &str, code: &str) -> StoreResult<bool> {
        self.pg_confirm_subscriber(subscriber_id, code).await
    }

    async fn give_up_confirmation_code(&self, subscriber_id: &str, code: &str) -> StoreResult<()> {
        self.pg_give_up_confirmation_code(subscriber_id, code).await
    }

    async fn atomic_unsubscribe_subscriber(
        &self,
        status_page_id: &str,
        subscriber_id: &str,
        unsubscribed_at: DateTime<Utc>,
    ) -> StoreResult<Option<UnsubscribedSubscriberOutcome>> {
        self.pg_atomic_unsubscribe_subscriber(status_page_id, subscriber_id, unsubscribed_at)
            .await
    }

    async fn get_status_page_subscriber_policy(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberPolicy>> {
        self.pg_get_status_page_subscriber_policy(status_page_id)
            .await
    }

    async fn get_subscriber_message_template(
        &self,
        status_page_id: &str,
        event_type: &str,
        method: &str,
    ) -> StoreResult<Option<SubscriberMessageTemplate>> {
        self.pg_get_subscriber_message_template(status_page_id, event_type, method)
            .await
    }

    async fn signed_in_status_page_reader(
        &self,
        status_page_id: &str,
        session_id: &str,
        private_user_id: &str,
    ) -> StoreResult<Option<String>> {
        self.pg_signed_in_status_page_reader(status_page_id, session_id, private_user_id)
            .await
    }

    async fn resources_shown_to_visitors(
        &self,
        status_page_id: &str,
        resource_ids: &[String],
    ) -> StoreResult<HashSet<String>> {
        self.pg_resources_shown_to_visitors(status_page_id, resource_ids)
            .await
    }

    async fn find_status_page_notice_recipients(
        &self,
        status_page_id: &str,
        creator_user_id: Option<&str>,
    ) -> StoreResult<Vec<NoticeRecipient>> {
        self.pg_find_status_page_notice_recipients(status_page_id, creator_user_id)
            .await
    }

    async fn find_user_name_or_email(&self, user_id: &str) -> StoreResult<Option<String>> {
        self.pg_find_user_name_or_email(user_id).await
    }

    async fn find_status_page_name(&self, status_page_id: &str) -> StoreResult<Option<String>> {
        self.pg_find_status_page_name(status_page_id).await
    }

    async fn get_scheduled_maintenance(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<ScheduledMaintenanceRecord>> {
        let (Some(project_id), Some(id)) = (id_of(project_id), id_of(id)) else {
            return Ok(None);
        };
        Ok(self
            .maintenances_where(project_id, Some(id))
            .await
            .map_err(failed)?
            .into_iter()
            .next())
    }

    async fn list_scheduled_maintenances(
        &self,
        project_id: &str,
    ) -> StoreResult<Vec<ScheduledMaintenanceRecord>> {
        let Some(project_id) = id_of(project_id) else {
            return Ok(Vec::new());
        };
        self.maintenances_where(project_id, None)
            .await
            .map_err(failed)
    }

    async fn find_attachment_holder(
        &self,
        owner: AttachmentOwner,
        id: &str,
    ) -> StoreResult<Option<AttachmentHolder>> {
        let Some(id) = id_of(id) else {
            return Ok(None);
        };
        self.holder_of(owner, id).await.map_err(failed)
    }

    async fn get_file(&self, file_id: &str) -> StoreResult<Option<StoredFile>> {
        self.pg_get_file(file_id).await
    }

    async fn image_of(
        &self,
        owner: ImageOwner,
        owner_id: &str,
        name: &str,
    ) -> StoreResult<Option<StoredFile>> {
        self.pg_image_of(owner, owner_id, name).await
    }

    async fn find_form_by_share_key(&self, share_key: &str) -> StoreResult<Option<FormRecord>> {
        let Some(key) = id_of(share_key.trim()) else {
            return Ok(None);
        };
        self.form_where(r#"f."shareKey" = $1"#, key)
            .await
            .map_err(failed)
    }

    async fn find_form_by_custom_domain(&self, domain: &str) -> StoreResult<Option<FormRecord>> {
        let sql = format!(
            r#"SELECT {FORM_COLUMNS} FROM "Form" f
               {FORM_PROJECT_JOIN}
               JOIN "FormDomain" fd ON fd."formId" = f."_id" AND fd."deletedAt" IS NULL
               JOIN "Domain" parent ON parent."_id" = fd."domainId"
                 AND parent."isVerified" = true AND parent."deletedAt" IS NULL
               WHERE f."deletedAt" IS NULL AND lower(fd."fullDomain") = lower($1)
               ORDER BY fd."createdAt" DESC LIMIT 1"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            // A Host header's port is not part of the domain.
            .bind(domain.split(':').next().unwrap_or(domain).trim())
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let form = form_of(self, &row).map_err(failed)?;
        self.complete_form(form).await.map(Some).map_err(failed)
    }

    async fn get_form(&self, form_id: &str) -> StoreResult<Option<FormRecord>> {
        let Some(id) = id_of(form_id) else {
            return Ok(None);
        };
        self.form_where(r#"f."_id" = $1"#, id).await.map_err(failed)
    }

    async fn get_follow_up(
        &self,
        record_type: &str,
        record_id: &str,
    ) -> StoreResult<Option<FormFollowUpRecord>> {
        self.pg_get_follow_up(record_type, record_id).await
    }

    async fn create_follow_up(&self, record: FormFollowUpRecord) -> StoreResult<()> {
        self.pg_create_follow_up(record).await
    }

    async fn add_follow_up_follower(
        &self,
        detail: &FormFollowUpDetail,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()> {
        self.pg_add_follow_up_follower(detail, follower).await
    }

    async fn remove_follow_up_follower(
        &self,
        detail: &FormFollowUpDetail,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()> {
        self.pg_remove_follow_up_follower(detail, follower).await
    }

    async fn add_follow_up_message(
        &self,
        detail: &FormFollowUpDetail,
        message: &Value,
    ) -> StoreResult<()> {
        self.pg_add_follow_up_message(detail, message).await
    }

    async fn set_follow_up_follower_token(
        &self,
        follower_id: &str,
        access_token: &str,
    ) -> StoreResult<()> {
        self.pg_set_follow_up_follower_token(follower_id, access_token)
            .await
    }

    async fn find_form_follow_up_by_id(
        &self,
        form_id: &str,
        submission_or_record_id: &str,
    ) -> StoreResult<Option<FormFollowUpDetail>> {
        self.pg_find_form_follow_up_by_id(form_id, submission_or_record_id)
            .await
    }

    async fn find_form_follow_up_by_follower(
        &self,
        form_id: &str,
        follower_id: &str,
    ) -> StoreResult<Option<(FormFollowUpDetail, FormFollowerRecord)>> {
        self.pg_find_form_follow_up_by_follower(form_id, follower_id)
            .await
    }

    async fn list_requests_of_visitor(
        &self,
        form_id: &str,
        email: &str,
        all: bool,
    ) -> StoreResult<VisitorRequests> {
        self.pg_list_requests_of_visitor(form_id, email, all).await
    }

    async fn get_form_security_settings(&self, form_id: &str) -> StoreResult<FormSecuritySettings> {
        self.pg_get_form_security_settings(form_id).await
    }

    async fn find_active_form_private_user_session(
        &self,
        form_id: &str,
        session_id: &str,
        private_user_id: &str,
        require_sso_for_login: bool,
        now: DateTime<Utc>,
    ) -> StoreResult<Option<ActiveFormPrivateUserSession>> {
        self.pg_find_active_form_private_user_session(
            form_id,
            session_id,
            private_user_id,
            require_sso_for_login,
            now,
        )
        .await
    }

    async fn get_security_case(
        &self,
        project_id: &str,
        case_id: &str,
    ) -> StoreResult<Option<SecurityCaseRecord>> {
        self.pg_get_security_case(project_id, case_id).await
    }

    async fn list_security_cases(&self, project_id: &str) -> StoreResult<Vec<SecurityCaseRecord>> {
        self.pg_list_security_cases(project_id).await
    }

    #[cfg(any(test, feature = "testkit"))]
    async fn upsert_security_case(&self, record: SecurityCaseRecord) -> StoreResult<()> {
        self.pg_upsert_security_case(record).await
    }

    async fn get_playbook_run(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> StoreResult<Option<SecurityPlaybookRunRecord>> {
        self.pg_get_playbook_run(project_id, run_id).await
    }

    async fn cas_playbook_run(
        &self,
        expected_version: u64,
        expected_status: PlaybookRunStatus,
        updated: SecurityPlaybookRunRecord,
    ) -> StoreResult<bool> {
        self.pg_cas_playbook_run(expected_version, expected_status, updated)
            .await
    }

    #[cfg(any(test, feature = "testkit"))]
    async fn upsert_playbook_run(&self, record: SecurityPlaybookRunRecord) -> StoreResult<()> {
        self.pg_upsert_playbook_run(record).await
    }

    async fn get_blocklist_feed(
        &self,
        feed_id: &str,
    ) -> StoreResult<Option<SecurityBlocklistFeedRecord>> {
        self.pg_get_blocklist_feed(feed_id).await
    }

    async fn hold_blocklist_feed_to_protections(
        &self,
        feed: SecurityBlocklistFeedRecord,
    ) -> StoreResult<SecurityBlocklistFeedRecord> {
        self.pg_hold_blocklist_feed_to_protections(feed).await
    }

    fn protected_addresses(&self) -> Option<Arc<ProtectedAddresses>> {
        Some(Arc::clone(&self.protected_addresses))
    }

    async fn list_automatic_protections(
        &self,
        project_id: &str,
        props: &ou_db_pg::InteractionProps,
    ) -> StoreResult<Option<Vec<ProtectedAddressGroup>>> {
        let Ok(project) = Uuid::parse_str(project_id.trim()) else {
            return Ok(Some(Vec::new()));
        };
        // Read as the reader reads, with the platform's secrets and the same RBAC as its other
        // reads.
        let service = ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(self.pool.clone(), None)),
            ou_db_pg::PgServiceConfig {
                encryption_secret: self.encryption_secret.clone(),
                previous_encryption_secret: self.previous_encryption_secret.clone(),
                rbac: ou_db_pg::RbacEngine::new().with_billing_enabled(self.is_billing_enabled),
                ..ou_db_pg::PgServiceConfig::without_key()
            },
        );
        Ok(Some(
            self.protected_addresses
                .list_automatic_protections(project, &service, props)
                .await,
        ))
    }

    async fn upsert_blocklist_feed(&self, record: SecurityBlocklistFeedRecord) -> StoreResult<()> {
        self.pg_upsert_blocklist_feed(record).await
    }

    async fn record_blocklist_feed_fetch(
        &self,
        feed_id: &str,
        fetched_at: DateTime<Utc>,
    ) -> StoreResult<()> {
        self.pg_record_blocklist_feed_fetch(feed_id, fetched_at)
            .await
    }

    async fn get_data_source(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<DataSourceRecord>> {
        self.pg_get_data_source(project_id, id).await
    }

    async fn find_dashboard(&self, id_or_domain: &str) -> StoreResult<Option<DashboardRecord>> {
        self.pg_find_dashboard(id_or_domain).await
    }

    async fn update_status_page_master_password(
        &self,
        status_page_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        let Some(page_uuid) = id_of(status_page_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "StatusPage"
               SET "masterPassword" = $2,
                   "masterPasswordSalt" = $3,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(page_uuid)
        .bind(secret.hash)
        .bind(secret.salt)
        .execute(self.pool())
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn update_dashboard_master_password(
        &self,
        dashboard_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        self.pg_update_dashboard_master_password(dashboard_id, secret)
            .await
    }

    async fn find_calendar_feed_by_token_hash(
        &self,
        kind: CalendarFeedKind,
        token_hash: &str,
    ) -> StoreResult<Option<(CalendarFeedRecord, bool)>> {
        self.pg_find_calendar_feed_by_token_hash(kind, token_hash)
            .await
    }

    async fn find_calendar_feed_by_scope(
        &self,
        kind: CalendarFeedKind,
        project_id: &str,
        user_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> StoreResult<Option<CalendarFeedRecord>> {
        self.pg_find_calendar_feed_by_scope(kind, project_id, user_id, schedule_id)
            .await
    }

    async fn upsert_calendar_feed(&self, feed: CalendarFeedRecord) -> StoreResult<()> {
        self.pg_upsert_calendar_feed(feed).await
    }

    async fn record_calendar_feed_fetch(&self, fetched: &CalendarFeedRecord) -> StoreResult<()> {
        self.pg_record_calendar_feed_fetch(fetched).await
    }

    async fn list_member_project_ids(&self, user_id: &str) -> StoreResult<Vec<String>> {
        self.pg_list_member_project_ids(user_id).await
    }

    async fn list_user_shift_schedules(
        &self,
        user_id: &str,
        project_ids: &[String],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<Vec<UserShiftSchedule>> {
        self.pg_list_user_shift_schedules(user_id, project_ids, window_start, window_end)
            .await
    }

    async fn read_calendar_feed_facts(
        &self,
        feed: &CalendarFeedRecord,
        schedule_filter: Option<&str>,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<CalendarFeedFacts> {
        self.pg_read_calendar_feed_facts(feed, schedule_filter, window_start, window_end)
            .await
    }

    async fn materialize_calendar_schedules(
        &self,
        project_id: &str,
        schedules: &[CalendarFeedSchedule],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> StoreResult<Vec<ScheduleSegments>> {
        self.pg_materialize_calendar_schedules(project_id, schedules, window_start, window_end, now)
            .await
    }

    async fn read_project_name(&self, project_id: &str) -> StoreResult<Option<String>> {
        self.pg_read_project_name(project_id).await
    }

    async fn read_team_maintenance_calendar(
        &self,
        project_id: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<TeamMaintenanceCalendarData> {
        self.pg_read_team_maintenance_calendar(project_id, window_start, window_end)
            .await
    }

    async fn find_short_link(&self, short_id: &str) -> StoreResult<Option<ShortLinkRecord>> {
        self.pg_find_short_link(short_id).await
    }

    async fn delete_short_link(&self, short_id: &str) -> StoreResult<()> {
        self.pg_delete_short_link(short_id).await
    }

    fn topology_for(&self, read: ReadCondition) -> Option<Arc<dyn PlatformStore>> {
        Some(Arc::new(Self {
            inventory_read: Some(read),
            ..self.clone()
        }))
    }

    async fn topology_service_map(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.pg_topology_service_map(project_id, range_start, generated_at)
            .await
    }

    async fn topology_infrastructure(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.pg_topology_infrastructure(project_id, range_start, generated_at)
            .await
    }

    async fn topology_collection_page(
        &self,
        project_id: &str,
        req: &TopologyCollectionRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.pg_topology_collection_page(project_id, req, generated_at)
            .await
    }

    async fn topology_collection_search(
        &self,
        project_id: &str,
        req: &TopologyCollectionSearchRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.pg_topology_collection_search(project_id, req, generated_at)
            .await
    }

    async fn topology_entity(
        &self,
        project_id: &str,
        req: &TopologyEntityRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.pg_topology_entity(project_id, req, generated_at).await
    }

    async fn topology_entity_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.pg_topology_entity_connections(project_id, req, generated_at)
            .await
    }

    async fn topology_entity_all_time(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.pg_topology_entity_all_time(project_id, req, generated_at)
            .await
    }

    async fn topology_entity_all_time_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.pg_topology_entity_all_time_connections(project_id, req, generated_at)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pg_store_loads_form_with_branding_logo_and_favicon_files_live(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let logo_id = Uuid::new_v4();
        let favicon_id = Uuid::new_v4();
        let form_id = Uuid::new_v4();
        let share_key = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'Brand Form', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("bf-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "File" ("_id", "version", "projectId", "name", "slug", "fileType", "file", "isPublic", "createdAt", "updatedAt")
               VALUES
                 ($1, 1, $3, 'logo.png', $4, 'image/png', E'\\x89504e47', true, NOW(), NOW()),
                 ($2, 1, $3, 'fav.ico', $5, 'image/x-icon', E'\\x00000100', true, NOW(), NOW())"#,
        )
        .bind(logo_id)
        .bind(favicon_id)
        .bind(project_id)
        .bind(format!("logo-{}", logo_id.simple()))
        .bind(format!("fav-{}", favicon_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Form"
                 ("_id", "version", "projectId", "name", "shareKey", "targetType", "isEnabled", "logoFileId", "faviconFileId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Support Form', $3, 'Incident', true, $4, $5, NOW(), NOW())"#,
        )
        .bind(form_id)
        .bind(project_id)
        .bind(share_key)
        .bind(logo_id)
        .bind(favicon_id)
        .execute(&pool)
        .await?;

        let cfg = PlatformConfig::default();
        let store = PgPlatformStore::new(pool.clone(), &cfg);
        let form = store
            .find_form_by_share_key(&share_key.to_string())
            .await?
            .ok_or("expected form")?;
        assert_eq!(form.id, form_id.to_string());
        assert_eq!(
            form.branding_logo.as_ref().map(|(t, _)| t.as_str()),
            Some("image/png")
        );
        assert_eq!(
            form.branding_favicon.as_ref().map(|(t, _)| t.as_str()),
            Some("image/x-icon")
        );
        assert!(store.get_form(&form_id.to_string()).await?.is_some());

        // A logo that is too large to be shown is not read, and the favicon still is.
        sqlx::query(
            r#"UPDATE "File" SET "file" = decode(repeat('00', $2), 'hex') WHERE "_id" = $1"#,
        )
        .bind(logo_id)
        .bind(i32::try_from(FORM_LOGO_MAX_BYTES + 1)?)
        .execute(&pool)
        .await?;
        let form = store.get_form(&form_id.to_string()).await?.ok_or("form")?;
        assert_eq!(form.branding_logo, None);
        assert!(form.branding_favicon.is_some());
        assert!(store.get_form("not-a-uuid").await?.is_none());
        Ok(())
    }

    #[test]
    fn failed_translates_db_errors_and_keeps_transport_outages_503() {
        assert!(matches!(
            translated_db_error(DbError::BadData("missing ref".into())),
            Some(PlatformError::BadData(ref m)) if m == "missing ref"
        ));
        assert!(matches!(
            translated_db_error(DbError::NameTaken {
                message: "already exists".into(),
                key_columns: vec!["name".into()],
                constraint: None,
                taken_by: None,
            }),
            Some(PlatformError::BadData(ref m)) if m == "already exists"
        ));
        assert!(matches!(
            translated_db_error(DbError::ValueTaken {
                message: "duplicate value".into(),
                key_columns: vec!["projectId".into()],
                constraint: None,
                field: Some("projectId".into()),
                taken_by: None,
            }),
            Some(PlatformError::BadData(ref m)) if m == "duplicate value"
        ));
        assert!(matches!(
            translated_db_error(DbError::QueryTimeout("Database query timed out.".into())),
            Some(PlatformError::Refused {
                code: ExceptionCode::QueryTimeoutException,
                ref message,
            }) if message == "Database query timed out."
        ));
        assert!(translated_db_error(DbError::Database("connection reset".into())).is_none());
        assert!(matches!(
            failed(sqlx::Error::PoolTimedOut),
            PlatformError::ServiceUnavailable { ref message, .. } if message == STORE_UNAVAILABLE_MESSAGE
        ));
    }

    #[tokio::test]
    async fn failed_translates_postgres_constraint_and_timeout_sqlstates(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        // 23503: inserting a calendar feed for a nonexistent Project returns 400 BadData, not 503.
        let missing_project = Uuid::new_v4();
        let fk_err = sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceCalendarFeed"
                 ("_id", "projectId", "tokenHash", "token", "tokenHint", "isEnabled", "rotatedAt", "fetchCount", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'hash', 'enc', 'hint', true, now(), 0, 1, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(missing_project)
        .execute(&pool)
        .await
        .err()
        .ok_or("expected foreign key violation")?;
        let mapped_fk = failed(fk_err);
        assert!(
            matches!(&mapped_fk, PlatformError::BadData(m) if m.contains("Project")),
            "expected 400 naming Project, got {mapped_fk:?}"
        );

        // 23502: missing required column returns 400 BadData naming the column, not 503.
        let nn_err = sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, NULL, 'nn-slug', 1, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await
        .err()
        .ok_or("expected not-null violation")?;
        let mapped_nn = failed(nn_err);
        assert!(
            matches!(&mapped_nn, PlatformError::BadData(m) if m.contains("name is required")),
            "expected 400 for not-null column, got {mapped_nn:?}"
        );

        // 57014: statement timeout returns 504 QueryTimeout, not 503.
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL statement_timeout = '10ms'")
            .execute(&mut *tx)
            .await?;
        let timeout_err = sqlx::query("SELECT pg_sleep(0.2)")
            .execute(&mut *tx)
            .await
            .err()
            .ok_or("expected statement timeout")?;
        let mapped_timeout = failed(timeout_err);
        assert!(
            matches!(
                &mapped_timeout,
                PlatformError::Refused {
                    code: ExceptionCode::QueryTimeoutException,
                    ..
                }
            ),
            "expected 504 QueryTimeout, got {mapped_timeout:?}"
        );
        Ok(())
    }
}
