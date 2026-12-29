//! Runs of a test over each store: once over the in-memory store and once
//! over PostgreSQL, in a database of its own made from Node's schema
//! (`ou_db_pg::testing`), so what passes in memory is shown to pass where
//! Node's release keeps its rows.
//!
//! A test seeds its records through [`TwinStore`]: in memory as records, on
//! PostgreSQL as the rows Node's services write for them.

pub mod follow_ups;
mod platform_store;
pub mod refused_writes;
pub mod security_case_ai_project;
mod seeding;

pub use seeding::ensure_project;

use self::seeding::*;
use crate::pg_store::{id_of, PgPlatformStore, SYSTEM_ACTOR};
use crate::state::{
    InMemoryPlatformStore, PlatformConfig, StatusPageMasterPageRecord, StatusPageRecord,
};
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use uuid::Uuid;

/// One `InventoryItem` row that a topology test seeds.
#[derive(Debug, Clone, Default)]
pub struct TopologyInventoryItemRecord {
    /// Item UUID (`_id`).
    pub id: String,
    /// Project UUID (`projectId`).
    pub project_id: String,
    /// Unique entity key (`entityKey`).
    pub entity_key: String,
    /// Entity type (`entityType`, e.g. `"service"`, `"k8s.pod"`, `"network.device"`).
    pub entity_type: String,
    /// Human-readable display name (`displayName`).
    pub display_name: Option<String>,
    /// Lifecycle source (`"discovered"`, `"inventory"`, `"manual"`).
    pub source: String,
    /// First time observed (`firstSeenAt`).
    pub first_seen_at: Option<DateTime<Utc>>,
    /// Most recent heartbeat (`lastSeenAt`).
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Linked typed table name (`resourceType`).
    pub resource_type: Option<String>,
    /// Linked typed table UUID (`resourceId`).
    pub resource_id: Option<String>,
    /// Identifying resource attributes (`identifyingAttributes`).
    pub identifying_attributes: Option<Map<String, Value>>,
    /// Descriptive resource attributes (`descriptiveAttributes`).
    pub descriptive_attributes: Option<Map<String, Value>>,
    /// Whether archived (`isArchived`).
    pub is_archived: bool,
    /// Row creation instant (`createdAt`, used for duplicate-key tie-breaking).
    pub created_at: DateTime<Utc>,
}

/// One `InventoryItemRelationship` row that a topology test seeds.
#[derive(Debug, Clone, Default)]
pub struct TopologyInventoryRelationshipRecord {
    /// Relationship UUID (`_id`).
    pub id: String,
    /// Project UUID (`projectId`).
    pub project_id: String,
    /// Source entity key (`fromEntityKey`).
    pub from_entity_key: String,
    /// Target entity key (`toEntityKey`).
    pub to_entity_key: String,
    /// Relationship type (`"depends-on"`, `"runs-on"`, `"hosted-on"`, `"part-of"`, `"member-of"`, ...).
    pub relationship_type: String,
    /// Observed call count (`callCount`).
    pub call_count: Option<i64>,
    /// Observed error count (`errorCount`).
    pub error_count: Option<i64>,
    /// Observed average latency in ms (`avgDurationMs`).
    pub avg_duration_ms: Option<i64>,
    /// Most recent observation (`lastSeenAt`).
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Row creation instant (`createdAt`).
    pub created_at: DateTime<Utc>,
}

/// What a twin test answers.
pub type TwinResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// What seeding answers.
pub type SeedResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

tokio::task_local! {
    static POSTGRES: Option<PgPool>;
}

/// Runs `test` over the in-memory store.
pub async fn in_memory(test: impl Future<Output = TwinResult>) -> TwinResult {
    POSTGRES.scope(None, test).await
}

/// Runs `test` over PostgreSQL, in a database of its own; skips it when no
/// test database is configured (`OU_TEST_PG_URL`).
pub async fn postgres(test: impl Future<Output = TwinResult>) -> TwinResult {
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let outcome = POSTGRES.scope(Some(pool.clone()), test).await;
    pool.close().await;
    drop(database);
    outcome
}

/// Each named `async fn() -> TwinResult` as two tests, `name::in_memory`
/// and `name::postgres`.
#[macro_export]
macro_rules! twin_tests {
    ($($name:ident),* $(,)?) => {
        $(
            mod $name {
                #[tokio::test]
                async fn in_memory() -> $crate::testing::TwinResult {
                    $crate::testing::in_memory(super::$name()).await
                }

                #[tokio::test]
                async fn postgres() -> $crate::testing::TwinResult {
                    $crate::testing::postgres(super::$name()).await
                }
            }
        )*
    };
}

/// Each named `async fn() -> TwinResult` as a test over PostgreSQL alone, `name::postgres`: what
/// the store in memory does not hold.
#[macro_export]
macro_rules! postgres_tests {
    ($($name:ident),* $(,)?) => {
        $(
            mod $name {
                #[tokio::test]
                async fn postgres() -> $crate::testing::TwinResult {
                    $crate::testing::postgres(super::$name()).await
                }
            }
        )*
    };
}

/// The store of the run in progress: in memory, or over the run's database.
pub fn store(config: &PlatformConfig) -> Arc<TwinStore> {
    let pool = POSTGRES.try_with(Clone::clone).ok().flatten();
    Arc::new(TwinStore {
        memory: InMemoryPlatformStore::new(),
        postgres: pool.map(|pool| PgPlatformStore::new(pool, config)),
    })
}

/// The store a twin test reads and seeds.
#[derive(Debug)]
pub struct TwinStore {
    memory: InMemoryPlatformStore,
    postgres: Option<PgPlatformStore>,
}

pub(super) fn uuid(value: &str) -> Result<Uuid, Box<dyn std::error::Error + Send + Sync>> {
    id_of(value).ok_or_else(|| format!("{value:?} is not an ID Node could keep").into())
}

impl TwinStore {
    /// A store over `pool` outside a twin run, to seed rows a test then
    /// reads some other way.
    pub fn over(pool: PgPool, config: &PlatformConfig) -> Arc<TwinStore> {
        Arc::new(TwinStore {
            memory: InMemoryPlatformStore::new(),
            postgres: Some(PgPlatformStore::new(pool, config)),
        })
    }

    /// The run's database, on a PostgreSQL run.
    pub fn pool(&self) -> Option<&PgPool> {
        self.postgres.as_ref().map(PgPlatformStore::pool)
    }

    /// Keeps `row` in Node's table `table`, on PostgreSQL only: a status
    /// page's contents are read from nowhere else (#14031). The columns it
    /// names are written as PostgreSQL reads them from JSON; the table's
    /// defaults fill in the rest, and a row of one of Node's models with no
    /// `_id`, `version`, `createdByActorType` or `slug` is given one, as
    /// Node's services give it. A join table's row is kept as it is.
    pub async fn seed_row(&self, table: &str, row: serde_json::Value) -> SeedResult {
        let pool = self
            .pool()
            .ok_or("a status page's contents are kept on PostgreSQL only")?;
        let mut row = match row {
            serde_json::Value::Object(row) => row,
            other => return Err(format!("a row is a JSON object, not {other}").into()),
        };
        if let Some(model) = ou_db_pg::find_table(table) {
            let has = |column: &str| ou_db_pg::find_column(model, column).is_some();
            let id = row
                .entry("_id")
                .or_insert_with(|| serde_json::Value::String(Uuid::new_v4().to_string()))
                .clone();
            for (column, value) in [
                ("version", serde_json::json!(1)),
                ("createdByActorType", serde_json::json!(SYSTEM_ACTOR)),
            ] {
                if has(column) {
                    row.entry(column).or_insert(value);
                }
            }
            if has("slug") {
                let id = id.as_str().unwrap_or_default().to_string();
                row.entry("slug")
                    .or_insert_with(|| serde_json::Value::String(slug_of(&id, table)));
            }
        }
        if let Some(project) = row.get("projectId").and_then(serde_json::Value::as_str) {
            ensure_project(pool, uuid(project)?).await?;
        }
        let columns = row
            .keys()
            .map(|column| format!("\"{}\"", column.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(", ");
        let table = format!("\"{}\"", table.replace('"', "\"\""));
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {table} ({columns}) SELECT {columns} FROM jsonb_populate_record(NULL::{table}, $1)"
        )))
        .bind(sqlx::types::Json(serde_json::Value::Object(row)))
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Keeps a status page: on PostgreSQL its `StatusPage` row, its
    /// domains (`Domain`, `StatusPageDomain`), its images (`File`), its
    /// sign-in configurations (`StatusPageSSO`, `StatusPageOIDC`) and its
    /// embedded forms (`StatusPageForm`).
    pub async fn seed_status_page(&self, page: StatusPageRecord) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_status_page(page);
            return Ok(());
        };
        let id = uuid(&page.id)?;
        let project = uuid(&page.project_id)?;
        ensure_project(pool, project).await?;
        let (password, salt) = page
            .master_password
            .clone()
            .map(|secret| (Some(secret.hash), secret.salt))
            .unwrap_or_default();
        sqlx::query(
            r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "description",
                   "isPublicStatusPage", "isArchived", "enableSearchEngineIndexing",
                   "enableMasterPassword", "masterPassword", "masterPasswordSalt",
                   "showAnnouncementsOnStatusPage", "showScheduledMaintenanceEventsOnStatusPage",
                   "ipWhitelist", "requireSsoForLogin",
                   "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $15, $16, 1, $14,
                   now(), now())"#,
        )
        .bind(id)
        .bind(project)
        .bind(&page.name)
        .bind(slug_of(&page.name, "status-page"))
        .bind(&page.description)
        .bind(page.is_public)
        .bind(page.is_archived)
        .bind(page.is_search_engine_indexing_enabled)
        .bind(password.is_some())
        .bind(password)
        .bind(salt)
        .bind(page.show_announcements)
        .bind(page.show_scheduled_maintenance_events)
        .bind(SYSTEM_ACTOR)
        .bind((!page.ip_allowlist.is_empty()).then(|| page.ip_allowlist.join("\n")))
        .bind(page.require_sso_for_login)
        .execute(pool)
        .await?;
        if page.is_project_blocked {
            sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#)
                .bind(project)
                .execute(pool)
                .await?;
        }
        for domain in &page.domains {
            let page_domains = ("StatusPageDomain", "statusPageId");
            seed_custom_domain(pool, project, page_domains, id, domain).await?;
        }
        for (name, bytes) in &page.assets {
            let column = match name.as_str() {
                "favicon" => "faviconFileId",
                "logo" => "logoFileId",
                "dark-theme-logo" => "darkThemeLogoFileId",
                _ => "coverImageFileId",
            };
            let file = Uuid::new_v4();
            insert_file(pool, file, Some(project), name, "image/png", bytes).await?;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "StatusPage" SET "{column}" = $1 WHERE "_id" = $2"#
            )))
            .bind(file)
            .bind(id)
            .execute(pool)
            .await?;
        }
        if page.sso_enabled {
            sqlx::query(
                r#"INSERT INTO "StatusPageSSO" ("_id", "projectId", "statusPageId", "name",
                       "description", "signatureMethod", "digestMethod", "signOnURL",
                       "issuerURL", "publicCertificate", "isEnabled", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, 'SSO', '', 'RSA-SHA256', 'SHA256',
                       'https://idp.example.test/sso', 'https://idp.example.test', '', true, 1,
                       $4, now(), now())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(id)
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }
        if page.oidc_enabled {
            sqlx::query(
                r#"INSERT INTO "StatusPageOIDC" ("_id", "projectId", "statusPageId", "name",
                       "description", "discoveryURL", "issuerURL", "clientId", "clientSecret",
                       "scopes", "emailClaimName", "isEnabled", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, 'OIDC', '',
                       'https://idp.example.test/.well-known/openid-configuration',
                       'https://idp.example.test', 'client', '', 'openid email', 'email', true,
                       1, $4, now(), now())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(id)
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }
        for form in &page.embedded_form_ids {
            sqlx::query(
                r#"INSERT INTO "StatusPageForm" ("statusPageId", "formId") VALUES ($1, $2)"#,
            )
            .bind(id)
            .bind(uuid(form)?)
            .execute(pool)
            .await?;
        }
        for label in &page.label_ids {
            let label_id = uuid(label)?;
            sqlx::query(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, '#000000', now(), now())
                   ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(label_id)
            .bind(project)
            .bind(format!("Label {label_id}"))
            .bind(slug_of(&label_id.to_string(), "label"))
            .execute(pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "StatusPageLabel" ("statusPageId", "labelId") VALUES ($1, $2)"#,
            )
            .bind(id)
            .bind(label_id)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    /// Seeds a full `StatusPageMasterPageRecord` (status page columns, custom
    /// content, header/footer links, SSO count, image files, and attached forms)
    /// into whichever store the twin run uses.
    pub async fn seed_status_page_master_page(
        &self,
        record: StatusPageMasterPageRecord,
    ) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_status_page_master_page(record);
            return Ok(());
        };
        let id = uuid(&record.id)?;
        let project = uuid(&record.project_id)?;
        ensure_project(pool, project).await?;
        let plan_id = if record.project_on_forms_plan {
            "Growth"
        } else {
            "Free"
        };
        sqlx::query(
            r#"UPDATE "Project"
               SET "isBlocked" = $2,
                   "paymentProviderPlanId" = $3
               WHERE "_id" = $1"#,
        )
        .bind(project)
        .bind(record.is_project_blocked)
        .bind(plan_id)
        .execute(pool)
        .await?;

        let mut seeded_files = HashSet::new();
        for maybe_img in [
            &record.cover_image_file,
            &record.logo_file,
            &record.dark_theme_logo_file,
            &record.favicon_file,
        ]
        .into_iter()
        .flatten()
        {
            let file_id = uuid(&maybe_img.id)?;
            if !seeded_files.insert(file_id) {
                continue;
            }
            let file_project = match &maybe_img.project_id {
                Some(pid) => {
                    let pu = uuid(pid)?;
                    ensure_project(pool, pu).await?;
                    Some(pu)
                }
                None => None,
            };
            insert_file(
                pool,
                file_id,
                file_project,
                "asset.png",
                "image/png",
                b"PNG",
            )
            .await?;
        }

        let cover_id = record
            .cover_image_file_id
            .as_deref()
            .map(uuid)
            .transpose()?;
        let logo_id = record.logo_file_id.as_deref().map(uuid).transpose()?;
        let dark_logo_id = record
            .dark_theme_logo_file_id
            .as_deref()
            .map(uuid)
            .transpose()?;
        let favicon_id = record.favicon_file_id.as_deref().map(uuid).transpose()?;
        let slug = record
            .slug
            .clone()
            .unwrap_or_else(|| slug_of(&record.name, "status-page"));
        let master_pw = record
            .has_master_password
            .then(|| "scrypt$seeded-master-password-hash".to_string());

        sqlx::query(
            r#"INSERT INTO "StatusPage" (
                   "_id", "projectId", "name", "slug", "isArchived",
                   "coverImageFileId", "logoFileId", "darkThemeLogoFileId", "faviconFileId",
                   "logoAltText", "coverImageAltText", "pageTitle", "pageDescription", "copyrightText",
                   "hidePoweredByOneUptimeBranding",
                   "enableEmailSubscribers", "enableSlackSubscribers", "enableMicrosoftTeamsSubscribers",
                   "enableWebhookSubscribers", "enableSmsSubscribers",
                   "isPublicStatusPage", "enableMasterPassword", "masterPassword",
                   "allowSubscribersToChooseResources", "allowSubscribersToChooseEventTypes",
                   "limitSubscribersToPrivateUsers", "requireSsoForLogin", "enableMagicLinkLogin",
                   "showIncidentsOnStatusPage", "showAnnouncementsOnStatusPage",
                   "showScheduledMaintenanceEventsOnStatusPage", "showSubscriberPageOnStatusPage",
                   "defaultLanguage", "enabledLanguages", "theme", "visualTheme", "ipWhitelist",
                   "customCSS", "customJavaScript", "headerHTML", "footerHTML",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES (
                   $1, $2, $3, $4, $5,
                   $6, $7, $8, $9,
                   $10, $11, $12, $13, $14,
                   $15,
                   $16, $17, $18,
                   $19, $20,
                   $21, $22, $23,
                   $24, $25,
                   $26, $27, $28,
                   $29, $30,
                   $31, $32,
                   $33, $34, $35, $36, $37,
                   $38, $39, $40, $41,
                   1, $42, now(), now()
               )"#,
        )
        .bind(id)
        .bind(project)
        .bind(&record.name)
        .bind(&slug)
        .bind(record.is_archived)
        .bind(cover_id)
        .bind(logo_id)
        .bind(dark_logo_id)
        .bind(favicon_id)
        .bind(&record.logo_alt_text)
        .bind(&record.cover_image_alt_text)
        .bind(&record.page_title)
        .bind(&record.page_description)
        .bind(&record.copyright_text)
        .bind(record.hide_powered_by_oneuptime_branding)
        .bind(record.enable_email_subscribers)
        .bind(record.enable_slack_subscribers)
        .bind(record.enable_microsoft_teams_subscribers)
        .bind(record.enable_webhook_subscribers)
        .bind(record.enable_sms_subscribers)
        .bind(record.is_public_status_page)
        .bind(record.enable_master_password)
        .bind(master_pw)
        .bind(record.allow_subscribers_to_choose_resources)
        .bind(record.allow_subscribers_to_choose_event_types)
        .bind(record.limit_subscribers_to_private_users)
        .bind(record.require_sso_for_login)
        .bind(record.enable_magic_link_login)
        .bind(record.show_incidents_on_status_page)
        .bind(record.show_announcements_on_status_page)
        .bind(record.show_scheduled_maintenance_events_on_status_page)
        .bind(record.show_subscriber_page_on_status_page)
        .bind(&record.default_language)
        .bind(&record.enabled_languages)
        .bind(&record.theme)
        .bind(&record.visual_theme)
        .bind(&record.ip_whitelist)
        .bind(&record.custom_css)
        .bind(&record.custom_javascript)
        .bind(&record.header_html)
        .bind(&record.footer_html)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;

        if let Some(reports) = &record.reports {
            sqlx::query(
                r#"UPDATE "StatusPage"
                   SET "isReportEnabled" = true,
                       "sendReportsToNewSubscribers" = ($2->>'sendReportsToNewSubscribers')::boolean,
                       "sendNextReportBy" = ($2->>'sendNextReportBy')::timestamptz,
                       "reportStartDateTime" = ($2->>'reportStartDateTime')::timestamptz,
                       "reportRecurringInterval" = $2->'reportRecurringInterval',
                       "reportTimezone" = $2->>'reportTimezone',
                       "reportPeriodType" = $2->>'reportPeriodType',
                       "reportDataInDays" = ($2->>'reportDataInDays')::integer
                   WHERE "_id" = $1"#,
            )
            .bind(id)
            .bind(reports)
            .execute(pool)
            .await?;
        }

        for link in &record.header_links {
            sqlx::query(
                r#"INSERT INTO "StatusPageHeaderLink" (
                       "_id", "projectId", "statusPageId", "title", "link", "order",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, $5, $6, 1, $7, now(), now())"#,
            )
            .bind(uuid(&link.id)?)
            .bind(project)
            .bind(id)
            .bind(&link.title)
            .bind(&link.link)
            .bind(link.order.unwrap_or(0))
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }

        for link in &record.footer_links {
            sqlx::query(
                r#"INSERT INTO "StatusPageFooterLink" (
                       "_id", "projectId", "statusPageId", "title", "link", "order",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, $5, $6, 1, $7, now(), now())"#,
            )
            .bind(uuid(&link.id)?)
            .bind(project)
            .bind(id)
            .bind(&link.title)
            .bind(&link.link)
            .bind(link.order.unwrap_or(0))
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }

        for idx in 0..record.has_enabled_sso {
            sqlx::query(
                r#"INSERT INTO "StatusPageSSO" (
                       "_id", "projectId", "statusPageId", "name", "description",
                       "signatureMethod", "digestMethod", "signOnURL", "issuerURL",
                       "publicCertificate", "isEnabled", "version", "createdByActorType",
                       "createdAt", "updatedAt"
                   )
                   VALUES (
                       $1, $2, $3, $4, '', 'RSA-SHA256', 'SHA256',
                       'https://idp.example.test/sso', 'https://idp.example.test', '',
                       true, 1, $5, now(), now()
                   )"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(id)
            .bind(format!("SSO {idx}"))
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }

        for form in &record.forms {
            let form_id = uuid(&form.id)?;
            let form_project = uuid(&form.project_id)?;
            ensure_project(pool, form_project).await?;
            sqlx::query(
                r#"INSERT INTO "Form" (
                       "_id", "projectId", "name", "shareKey", "isEnabled", "requireSignIn",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, 'Attached Form', $3, $4, $5, 1, $6, now(), now())
                   ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(form_id)
            .bind(form_project)
            .bind(Uuid::new_v4())
            .bind(form.is_enabled)
            .bind(form.require_sign_in)
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "StatusPageForm" ("statusPageId", "formId") VALUES ($1, $2)"#,
            )
            .bind(id)
            .bind(form_id)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    /// Seeds a `StatusPageDomain` + `Domain` pair with explicit CNAME and domain verification flags.
    pub async fn seed_status_page_verified_domain(
        &self,
        project_id: &str,
        status_page_id: &str,
        full_domain: &str,
        is_cname_verified: bool,
        is_domain_verified: bool,
    ) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_status_page_verified_domain(
                status_page_id,
                full_domain,
                is_cname_verified,
                is_domain_verified,
            );
            return Ok(());
        };
        let project = uuid(project_id)?;
        let status_page = uuid(status_page_id)?;
        ensure_project(pool, project).await?;
        let domain_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Domain" (
                   "_id", "projectId", "domain", "slug", "isVerified",
                   "domainVerificationText", "version", "createdByActorType",
                   "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, $4, $5, $6, 1, $7, now(), now())"#,
        )
        .bind(domain_id)
        .bind(project)
        .bind(full_domain)
        .bind(slug_of(full_domain, "domain"))
        .bind(is_domain_verified)
        .bind(format!("oneuptime-verification-{}", domain_id.simple()))
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageDomain" (
                   "_id", "projectId", "domainId", "statusPageId", "subdomain",
                   "fullDomain", "cnameVerificationToken", "isCnameVerified",
                   "isSslProvisioned", "isCustomCertificate", "version",
                   "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, $4, '', $5, $6, $7, true, false, 1, $8, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(domain_id)
        .bind(status_page)
        .bind(full_domain)
        .bind(format!("cname-{}", Uuid::new_v4().simple()))
        .bind(is_cname_verified)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Seeds an `InventoryItem` row.
    pub async fn seed_inventory_item(&self, item: TopologyInventoryItemRecord) -> SeedResult {
        let pool = self.pool().ok_or("a topology test runs over PostgreSQL")?;
        let id = uuid(&item.id)?;
        let project = uuid(&item.project_id)?;
        ensure_project(pool, project).await?;
        let resource_id = item.resource_id.as_deref().map(uuid).transpose()?;
        let ident = item.identifying_attributes.map(serde_json::Value::Object);
        let desc = item.descriptive_attributes.map(serde_json::Value::Object);
        sqlx::query(
            r#"INSERT INTO "InventoryItem" (
                   "_id", "projectId", "entityKey", "entityType", "displayName",
                   "source", "firstSeenAt", "lastSeenAt", "resourceType", "resourceId",
                   "identifyingAttributes", "descriptiveAttributes", "isArchived",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES (
                   $1, $2, $3, $4, $5,
                   $6, $7, $8, $9, $10,
                   $11, $12, $13,
                   1, $14, $15, $15
               )"#,
        )
        .bind(id)
        .bind(project)
        .bind(&item.entity_key)
        .bind(&item.entity_type)
        .bind(&item.display_name)
        .bind(&item.source)
        .bind(item.first_seen_at)
        .bind(item.last_seen_at)
        .bind(&item.resource_type)
        .bind(resource_id)
        .bind(ident)
        .bind(desc)
        .bind(item.is_archived)
        .bind(SYSTEM_ACTOR)
        .bind(item.created_at)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Seeds an `InventoryItemRelationship` row.
    pub async fn seed_inventory_relationship(
        &self,
        rel: TopologyInventoryRelationshipRecord,
    ) -> SeedResult {
        let pool = self.pool().ok_or("a topology test runs over PostgreSQL")?;
        let id = uuid(&rel.id)?;
        let project = uuid(&rel.project_id)?;
        ensure_project(pool, project).await?;
        sqlx::query(
            r#"INSERT INTO "InventoryItemRelationship" (
                   "_id", "projectId", "fromEntityKey", "toEntityKey", "relationshipType",
                   "callCount", "errorCount", "avgDurationMs", "lastSeenAt", "source",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES (
                   $1, $2, $3, $4, $5,
                   $6, $7, $8, $9, 'discovered',
                   1, $10, $11, $11
               )"#,
        )
        .bind(id)
        .bind(project)
        .bind(&rel.from_entity_key)
        .bind(&rel.to_entity_key)
        .bind(&rel.relationship_type)
        .bind(rel.call_count.and_then(|v| i32::try_from(v).ok()))
        .bind(rel.error_count.and_then(|v| i32::try_from(v).ok()))
        .bind(rel.avg_duration_ms.and_then(|v| i32::try_from(v).ok()))
        .bind(rel.last_seen_at)
        .bind(SYSTEM_ACTOR)
        .bind(rel.created_at)
        .execute(pool)
        .await?;
        Ok(())
    }
}
