//! Runs of a test over each store: once over the in-memory store and once
//! over PostgreSQL, in a database of its own made from Node's schema
//! (`ou_db_pg::testing`), so what passes in memory is shown to pass where
//! Node's release keeps its rows.
//!
//! A test seeds its records through [`TwinStore`]: in memory as records, on
//! PostgreSQL as the rows Node's services write for them.

use crate::maintenance_calendar::TeamMaintenanceCalendarData;
use crate::node_rows::{ContentRead, NodeRow};
use crate::oncall_calendar_feed::ScheduleSegments;
use crate::pg_store::{id_of, PgPlatformStore, SYSTEM_ACTOR};
use crate::state::{
    ActiveFormPrivateUserSession, AttachmentHolder, AttachmentOwner, CalendarFeedFacts,
    CalendarFeedKind, CalendarFeedRecord, CalendarFeedSchedule, DashboardRecord, DataSourceRecord,
    FormFollowUpDetail, FormFollowUpRecord, FormFollowerRecord, FormRecord, FormSecuritySettings,
    HashedSecret, InMemoryPlatformStore, NoticeRecipient, PlatformConfig, PlatformStore,
    PlaybookRunStatus, ScheduledMaintenanceRecord, SecurityBlocklistFeedRecord, SecurityCaseRecord,
    SecurityPlaybookRunRecord, ShortLinkRecord, SloBurnRateRuleRecord,
    SloErrorBudgetPolicyTierRecord, SloRecord, StatusPageBadgeRecord, StatusPageContent,
    StatusPageDomainRecord, StatusPageMasterPageRecord, StatusPageRecord, StatusPageSubscriberFull,
    StatusPageSubscriberPolicy, StatusPageSubscriberRecord, StoreResult, StoredFile,
    SubscriberMessageTemplate, TopologyInventoryItemRecord, TopologyInventoryRelationshipRecord,
    UnsubscribedSubscriberOutcome, UserShiftSchedule,
};
use crate::topology::{
    TopologyCollectionRequest, TopologyCollectionSearchRequest,
    TopologyEntityAllTimeConnectionsRequest, TopologyEntityAllTimeRequest,
    TopologyEntityConnectionsRequest, TopologyEntityRequest,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::Slug;
use sqlx::PgPool;
use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use uuid::Uuid;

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

fn uuid(value: &str) -> Result<Uuid, Box<dyn std::error::Error + Send + Sync>> {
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
            seed_status_page_domain(pool, project, id, domain).await?;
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
            let name = if maybe_img.name.is_empty() {
                "asset.png"
            } else {
                maybe_img.name.as_str()
            };
            let file_type = if maybe_img.file_type.is_empty() {
                "image/png"
            } else {
                maybe_img.file_type.as_str()
            };
            let bytes = maybe_img.bytes.as_deref().unwrap_or(b"PNG");
            insert_file(pool, file_id, file_project, name, file_type, bytes).await?;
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

        for link in &record.header_links {
            sqlx::query(
                r#"INSERT INTO "StatusPageHeaderLink" (
                       "_id", "projectId", "statusPageId", "title", "link", "order",
                       "navigationPath", "isHidden",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, $9, now(), now())"#,
            )
            .bind(uuid(&link.id)?)
            .bind(project)
            .bind(id)
            .bind(&link.title)
            .bind(&link.link)
            .bind(link.order.unwrap_or(0))
            .bind(&link.navigation_path)
            .bind(link.is_hidden)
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

    /// Seeds an `InventoryItem` row for Topology twin tests.
    pub async fn seed_inventory_item(&self, item: TopologyInventoryItemRecord) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_inventory_item(item);
            return Ok(());
        };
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

    /// Seeds an `InventoryItemRelationship` row for Topology twin tests.
    pub async fn seed_inventory_relationship(
        &self,
        rel: TopologyInventoryRelationshipRecord,
    ) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_inventory_relationship(rel);
            return Ok(());
        };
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

    /// Keeps what a status page shows: on PostgreSQL, seeds the underlying
    /// status page resources, monitors, incidents, episodes, scheduled
    /// maintenances, and announcements.
    pub async fn seed_status_page_content(
        &self,
        status_page_id: &str,
        content: StatusPageContent,
    ) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory
                .seed_status_page_content(status_page_id, content);
            return Ok(());
        };
        let Some(page_id) = id_of(status_page_id) else {
            return Ok(());
        };
        let Some(project_id) = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "projectId" FROM "StatusPage" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(page_id)
        .fetch_optional(pool)
        .await?
        else {
            return Ok(());
        };

        let status_name = if content.overall_status.trim().is_empty() {
            "Operational".to_string()
        } else {
            content.overall_status.clone()
        };
        let status_id = Uuid::new_v4();
        let is_operational = status_name.eq_ignore_ascii_case("Operational");
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" (
                   "_id", "projectId", "name", "slug", "color",
                   "isOperationalState", "isOfflineState", "priority",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, $4, '#22C55E', $5, $6, $7, 1, $8, now(), now())"#,
        )
        .bind(status_id)
        .bind(project_id)
        .bind(&status_name)
        .bind(slug_of(&status_name, "monitor-status"))
        .bind(is_operational)
        .bind(!is_operational)
        .bind(if is_operational { 1i32 } else { 3i32 })
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;

        let resource_items = if content.resources.is_empty() && !is_operational {
            vec![serde_json::json!({ "name": "Primary Monitor" })]
        } else {
            content.resources.clone()
        };
        let mut first_monitor_id: Option<Uuid> = None;
        for (idx, res) in resource_items.iter().enumerate() {
            let res_id = res
                .get("id")
                .and_then(serde_json::Value::as_str)
                .and_then(id_of)
                .unwrap_or_else(Uuid::new_v4);
            let res_name = res
                .get("displayName")
                .or_else(|| res.get("name"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Resource");
            let monitor_id = Uuid::new_v4();
            if first_monitor_id.is_none() {
                first_monitor_id = Some(monitor_id);
            }
            sqlx::query(
                r#"INSERT INTO "Monitor" (
                       "_id", "projectId", "name", "slug", "monitorType",
                       "currentMonitorStatusId", "version", "createdByActorType",
                       "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, 'Website', $5, 1, $6, now(), now())"#,
            )
            .bind(monitor_id)
            .bind(project_id)
            .bind(res_name)
            .bind(slug_of(res_name, "monitor"))
            .bind(status_id)
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;

            sqlx::query(
                r#"INSERT INTO "StatusPageResource" (
                       "_id", "projectId", "statusPageId", "monitorId",
                       "displayName", "order", "version", "createdByActorType",
                       "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, $5, $6, 1, $7, now(), now())
                   ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(res_id)
            .bind(project_id)
            .bind(page_id)
            .bind(monitor_id)
            .bind(res_name)
            .bind(i32::try_from(idx + 1).unwrap_or(1))
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }

        let mut first_incident_id: Option<Uuid> = None;
        if !content.incidents.is_empty() || !content.episodes.is_empty() {
            let inc_state_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "IncidentState" (
                       "_id", "projectId", "name", "slug", "color",
                       "isCreatedState", "order", "version", "createdByActorType",
                       "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, 'Investigating', $3, '#EF4444', true, 1, 1, $4, now(), now())"#,
            )
            .bind(inc_state_id)
            .bind(project_id)
            .bind(slug_of("Investigating", "incident-state"))
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;

            let inc_sev_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "IncidentSeverity" (
                       "_id", "projectId", "name", "slug", "color",
                       "order", "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, 'Critical', $3, '#EF4444', 1, 1, $4, now(), now())"#,
            )
            .bind(inc_sev_id)
            .bind(project_id)
            .bind(slug_of("Critical", "incident-severity"))
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;

            for inc in &content.incidents {
                let inc_id = inc
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .and_then(id_of)
                    .unwrap_or_else(Uuid::new_v4);
                if first_incident_id.is_none() {
                    first_incident_id = Some(inc_id);
                }
                let title = inc
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("Incident");
                let desc = inc
                    .get("description")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                sqlx::query(
                    r#"INSERT INTO "Incident" (
                           "_id", "projectId", "title", "description", "slug",
                           "currentIncidentStateId", "incidentSeverityId",
                           "isVisibleOnStatusPage", "isPrivate", "declaredAt",
                           "version", "createdByActorType", "createdAt", "updatedAt"
                       )
                       VALUES ($1, $2, $3, $4, $5, $6, $7, true, false, now(), 1, $8, now(), now())
                       ON CONFLICT ("_id") DO NOTHING"#,
                )
                .bind(inc_id)
                .bind(project_id)
                .bind(title)
                .bind(desc)
                .bind(slug_of(title, "incident"))
                .bind(inc_state_id)
                .bind(inc_sev_id)
                .bind(SYSTEM_ACTOR)
                .execute(pool)
                .await?;
                sqlx::query(
                    r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId")
                       VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                )
                .bind(inc_id)
                .bind(page_id)
                .execute(pool)
                .await?;
                if let Some(monitor_id) = first_monitor_id {
                    sqlx::query(
                        r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
                           VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                    )
                    .bind(inc_id)
                    .bind(monitor_id)
                    .execute(pool)
                    .await?;
                }
            }

            if !content.episodes.is_empty() {
                let member_inc_id = match first_incident_id {
                    Some(id) => id,
                    None => {
                        let helper_id = Uuid::new_v4();
                        sqlx::query(
                            r#"INSERT INTO "Incident" (
                                   "_id", "projectId", "title", "slug",
                                   "currentIncidentStateId", "incidentSeverityId",
                                   "isVisibleOnStatusPage", "isPrivate", "declaredAt",
                                   "version", "createdByActorType", "createdAt", "updatedAt"
                               )
                               VALUES ($1, $2, 'Episode Incident', $3, $4, $5, true, false, now(), 1, $6, now(), now())"#,
                        )
                        .bind(helper_id)
                        .bind(project_id)
                        .bind(slug_of("Episode Incident", "incident"))
                        .bind(inc_state_id)
                        .bind(inc_sev_id)
                        .bind(SYSTEM_ACTOR)
                        .execute(pool)
                        .await?;
                        sqlx::query(
                            r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId")
                               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                        )
                        .bind(helper_id)
                        .bind(page_id)
                        .execute(pool)
                        .await?;
                        if let Some(monitor_id) = first_monitor_id {
                            sqlx::query(
                                r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
                                   VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                            )
                            .bind(helper_id)
                            .bind(monitor_id)
                            .execute(pool)
                            .await?;
                        }
                        helper_id
                    }
                };

                for ep in &content.episodes {
                    let ep_id = ep
                        .get("id")
                        .and_then(serde_json::Value::as_str)
                        .and_then(id_of)
                        .unwrap_or_else(Uuid::new_v4);
                    let title = ep
                        .get("title")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("Episode");
                    let desc = ep
                        .get("description")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("");
                    sqlx::query(
                        r#"INSERT INTO "IncidentEpisode" (
                               "_id", "projectId", "title", "description",
                               "currentIncidentStateId", "incidentSeverityId",
                               "isVisibleOnStatusPage", "isPrivate", "declaredAt",
                               "version", "createdByActorType", "createdAt", "updatedAt"
                           )
                           VALUES ($1, $2, $3, $4, $5, $6, true, false, now(), 1, $7, now(), now())
                           ON CONFLICT ("_id") DO NOTHING"#,
                    )
                    .bind(ep_id)
                    .bind(project_id)
                    .bind(title)
                    .bind(desc)
                    .bind(inc_state_id)
                    .bind(inc_sev_id)
                    .bind(SYSTEM_ACTOR)
                    .execute(pool)
                    .await?;
                    sqlx::query(
                        r#"INSERT INTO "IncidentEpisodeMember" (
                               "_id", "projectId", "incidentEpisodeId", "incidentId",
                               "version", "createdByActorType", "createdAt", "updatedAt"
                           )
                           VALUES ($1, $2, $3, $4, 1, $5, now(), now())"#,
                    )
                    .bind(Uuid::new_v4())
                    .bind(project_id)
                    .bind(ep_id)
                    .bind(member_inc_id)
                    .bind(SYSTEM_ACTOR)
                    .execute(pool)
                    .await?;
                }
            }
        }

        if !content.scheduled_maintenances.is_empty() {
            let sm_state_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenanceState" (
                       "_id", "projectId", "name", "slug", "color",
                       "isScheduledState", "order", "version", "createdByActorType",
                       "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, 'Scheduled', $3, '#4A90E2', true, 1, 1, $4, now(), now())"#,
            )
            .bind(sm_state_id)
            .bind(project_id)
            .bind(slug_of("Scheduled", "sm-state"))
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;

            for sm in &content.scheduled_maintenances {
                let sm_id = sm
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .and_then(id_of)
                    .unwrap_or_else(Uuid::new_v4);
                let title = sm
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("Scheduled Maintenance");
                let desc = sm
                    .get("description")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                sqlx::query(
                    r#"INSERT INTO "ScheduledMaintenance" (
                           "_id", "projectId", "title", "description", "slug",
                           "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
                           "isVisibleOnStatusPage", "version", "createdByActorType",
                           "createdAt", "updatedAt"
                       )
                       VALUES (
                           $1, $2, $3, $4, $5, $6, now(), now() + interval '1 hour',
                           true, 1, $7, now(), now()
                       )
                       ON CONFLICT ("_id") DO NOTHING"#,
                )
                .bind(sm_id)
                .bind(project_id)
                .bind(title)
                .bind(desc)
                .bind(slug_of(title, "scheduled-maintenance"))
                .bind(sm_state_id)
                .bind(SYSTEM_ACTOR)
                .execute(pool)
                .await?;
                sqlx::query(
                    r#"INSERT INTO "ScheduledMaintenanceStatusPage"
                           ("scheduledMaintenanceId", "statusPageId")
                       VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                )
                .bind(sm_id)
                .bind(page_id)
                .execute(pool)
                .await?;
            }
        }

        for ann in &content.announcements {
            let ann_id = ann
                .get("id")
                .and_then(serde_json::Value::as_str)
                .and_then(id_of)
                .unwrap_or_else(Uuid::new_v4);
            let title = ann
                .get("title")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Announcement");
            let desc = ann
                .get("description")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            sqlx::query(
                r#"INSERT INTO "StatusPageAnnouncement" (
                       "_id", "projectId", "title", "description", "showAnnouncementAt",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, now() - interval '1 minute', 1, $5, now(), now())
                   ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(ann_id)
            .bind(project_id)
            .bind(title)
            .bind(desc)
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId")
                   VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
            )
            .bind(ann_id)
            .bind(page_id)
            .execute(pool)
            .await?;
        }

        Ok(())
    }

    /// Keeps an ACME challenge's answer (`AcmeChallenge`).
    pub async fn seed_acme_challenge(&self, token: &str, challenge: &str) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_acme_challenge(token, challenge);
            return Ok(());
        };
        sqlx::query(
            r#"INSERT INTO "AcmeChallenge" ("_id", "domain", "token", "challenge", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 'status.example.test', $2, $3, 1, $4, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(token)
        .bind(challenge)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Turns a status page's overall status badge on, with its token: on
    /// PostgreSQL `enableEmbeddedOverallStatus` and the token, encrypted.
    pub async fn seed_status_page_badge(
        &self,
        status_page_id: &str,
        token: Option<&str>,
    ) -> SeedResult {
        let Some(store) = &self.postgres else {
            self.memory.seed_status_page_badge(status_page_id, token);
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "StatusPage" SET "enableEmbeddedOverallStatus" = true,
                   "embeddedOverallStatusToken" = $2 WHERE "_id" = $1"#,
        )
        .bind(uuid(status_page_id)?)
        .bind(token.map(|token| store.encrypted(token)))
        .execute(store.pool())
        .await?;
        Ok(())
    }

    /// Keeps a scheduled maintenance event: on PostgreSQL its state
    /// (`ScheduledMaintenanceState`), its row and its status pages.
    pub async fn seed_scheduled_maintenance(
        &self,
        record: ScheduledMaintenanceRecord,
    ) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_scheduled_maintenance(record);
            return Ok(());
        };
        let project = uuid(&record.project_id)?;
        ensure_project(pool, project).await?;
        let state = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug",
                   "color", "order", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, '#4A90E2', 1, 1, $5, now(), now())"#,
        )
        .bind(state)
        .bind(project)
        .bind(&record.current_state_name)
        .bind(slug_of(&record.current_state_name, "state"))
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;
        let id = uuid(&record.id)?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "description",
                   "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
                   "isVisibleOnStatusPage", "publishOnStatusPageAt", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, $11, now(), $12)"#,
        )
        .bind(id)
        .bind(project)
        .bind(&record.title)
        .bind(&record.description)
        .bind(slug_of(&record.title, "scheduled-maintenance"))
        .bind(state)
        .bind(record.starts_at)
        .bind(record.ends_at)
        .bind(record.is_visible_on_status_page)
        .bind(record.publish_on_status_page_at)
        .bind(SYSTEM_ACTOR)
        .bind(record.updated_at)
        .execute(pool)
        .await?;
        for page in &record.status_page_ids {
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenanceStatusPage"
                       ("scheduledMaintenanceId", "statusPageId") VALUES ($1, $2)"#,
            )
            .bind(id)
            .bind(uuid(page)?)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    /// Keeps an announcement or a note with the files attached to it.
    pub async fn seed_attachment_holder(&self, holder: AttachmentHolder) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_attachment_holder(holder);
            return Ok(());
        };
        let id = uuid(&holder.id)?;
        let project = uuid(&holder.project_id)?;
        ensure_project(pool, project).await?;
        let (row, files) = match holder.owner {
            AttachmentOwner::StatusPageAnnouncement => (
                sqlx::query(
                    r#"INSERT INTO "StatusPageAnnouncement" ("_id", "projectId", "title",
                           "showAnnouncementAt", "description", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, 'Announcement', COALESCE($3, now()), '', 1, $4, now(),
                           now())"#,
                )
                .bind(id)
                .bind(project)
                .bind(holder.show_at)
                .bind(SYSTEM_ACTOR),
                r#"INSERT INTO "StatusPageAnnouncementFile" ("statusPageAnnouncementId", "fileId")
                   VALUES ($1, $2)"#,
            ),
            AttachmentOwner::ScheduledMaintenancePublicNote => (
                sqlx::query(
                    r#"INSERT INTO "ScheduledMaintenancePublicNote" ("_id", "projectId",
                           "scheduledMaintenanceId", "note", "isPublished", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, 'Note', $4, 1, $5, now(), now())"#,
                )
                .bind(id)
                .bind(project)
                .bind(holder.scheduled_maintenance_id.as_deref().and_then(id_of))
                .bind(holder.is_published)
                .bind(SYSTEM_ACTOR),
                r#"INSERT INTO "ScheduledMaintenancePublicNoteFile"
                       ("scheduledMaintenancePublicNoteId", "fileId") VALUES ($1, $2)"#,
            ),
            AttachmentOwner::ScheduledMaintenanceInternalNote => (
                sqlx::query(
                    r#"INSERT INTO "ScheduledMaintenanceInternalNote" ("_id", "projectId",
                           "scheduledMaintenanceId", "note", "version", "createdByActorType",
                           "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, 'Note', 1, $4, now(), now())"#,
                )
                .bind(id)
                .bind(project)
                .bind(holder.scheduled_maintenance_id.as_deref().and_then(id_of))
                .bind(SYSTEM_ACTOR),
                r#"INSERT INTO "ScheduledMaintenanceInternalNoteFile"
                       ("scheduledMaintenanceInternalNoteId", "fileId") VALUES ($1, $2)"#,
            ),
        };
        row.execute(pool).await?;
        for file in &holder.file_ids {
            sqlx::query(sqlx::AssertSqlSafe(files))
                .bind(id)
                .bind(uuid(file)?)
                .execute(pool)
                .await?;
        }
        for page in &holder.status_page_ids {
            sqlx::query(
                r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId")
                   VALUES ($1, $2)"#,
            )
            .bind(id)
            .bind(uuid(page)?)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    /// Keeps a file (`File`).
    pub async fn seed_file(&self, file: StoredFile) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_file(file);
            return Ok(());
        };
        let project = file.project_id.as_deref().map(uuid).transpose()?;
        if let Some(project) = project {
            ensure_project(pool, project).await?;
        }
        insert_file(
            pool,
            uuid(&file.id)?,
            project,
            &file.name,
            &file.file_type,
            &file.bytes,
        )
        .await
    }

    /// Keeps a form: on PostgreSQL its `Form` row and, with a custom
    /// domain, its `Domain` and `FormDomain` rows.
    pub async fn seed_form(&self, form: FormRecord) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_form(form);
            return Ok(());
        };
        let id = uuid(&form.id)?;
        let project = uuid(&form.project_id)?;
        ensure_project(pool, project).await?;
        let logo_file_id = form.logo_file_id.as_deref().map(uuid).transpose()?;
        let favicon_file_id = form.favicon_file_id.as_deref().map(uuid).transpose()?;
        if let (Some(fid), Some((file_type, bytes))) = (logo_file_id, &form.branding_logo) {
            sqlx::query(
                r#"INSERT INTO "File" ("_id", "projectId", "file", "name", "fileType", "slug",
                       "isPublic", "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, 'form-logo', $4, $5, false, 1, $6, now(), now())
                   ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(fid)
            .bind(project)
            .bind(bytes)
            .bind(file_type)
            .bind(slug_of("form-logo", "file"))
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }
        if let (Some(fid), Some((file_type, bytes))) = (favicon_file_id, &form.branding_favicon) {
            sqlx::query(
                r#"INSERT INTO "File" ("_id", "projectId", "file", "name", "fileType", "slug",
                       "isPublic", "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, 'form-favicon', $4, $5, false, 1, $6, now(), now())
                   ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(fid)
            .bind(project)
            .bind(bytes)
            .bind(file_type)
            .bind(slug_of("form-favicon", "file"))
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "Form" ("_id", "projectId", "name", "description", "isEnabled",
                   "shareKey", "fields", "ipWhitelist", "requireSignIn",
                   "targetType", "targetSettings", "templates", "successMessage",
                   "enableFollowUps", "logoFileId", "logoAltText", "faviconFileId",
                   "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                   1, $18, now(), now())"#,
        )
        .bind(id)
        .bind(project)
        .bind(&form.title)
        .bind(&form.description)
        .bind(form.is_enabled)
        .bind(uuid(&form.share_key)?)
        .bind(serde_json::Value::Array(form.fields.clone()))
        .bind(form.ip_allowlist.join("\n"))
        .bind(form.require_sign_in)
        .bind(&form.target_type)
        .bind(&form.target_settings)
        .bind(&form.templates)
        .bind(&form.success_message)
        .bind(form.enable_follow_ups)
        .bind(logo_file_id)
        .bind(&form.logo_alt_text)
        .bind(favicon_file_id)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;
        if let Some(full_domain) = &form.custom_domain {
            let domain = seed_domain(pool, project, full_domain).await?;
            sqlx::query(
                r#"INSERT INTO "FormDomain" ("_id", "projectId", "domainId", "formId",
                       "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified",
                       "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, '', $5, $6, true, 1, $7, now(), now())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(domain)
            .bind(id)
            .bind(full_domain)
            .bind(form.cname_verification_token.clone().unwrap_or_default())
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }
        Ok(())
    }
}

/// A slug as Node's `Slug.getSlug` makes one for a row named `name`; a row
/// a test leaves unnamed is slugged by what it is, as no two slugs may match.
fn slug_of(name: &str, fallback: &str) -> String {
    Slug::get_slug(
        if name.trim().is_empty() {
            fallback
        } else {
            name
        },
        Some(100),
    )
}

/// The project a row belongs to (`Project`), made once.
pub async fn ensure_project(pool: &PgPool, project: Uuid) -> SeedResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType",
               "createdAt", "updatedAt") VALUES ($1, 'Project', $2, 1, $3, now(), now())
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(project)
    .bind(Slug::get_slug("Project", Some(100)))
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_file(
    pool: &PgPool,
    id: Uuid,
    project: Option<Uuid>,
    name: &str,
    file_type: &str,
    bytes: &[u8],
) -> SeedResult {
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "projectId", "file", "name", "fileType", "slug",
               "isPublic", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, false, 1, $7, now(), now())"#,
    )
    .bind(id)
    .bind(project)
    .bind(bytes)
    .bind(name)
    .bind(file_type)
    .bind(slug_of(name, "file"))
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_domain(
    pool: &PgPool,
    project: Uuid,
    full_domain: &str,
) -> Result<Uuid, Box<dyn std::error::Error + Send + Sync>> {
    let domain = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "slug", "isVerified",
               "domainVerificationText", "version", "createdByActorType", "createdAt",
               "updatedAt")
           VALUES ($1, $2, $3, $4, true, $5, 1, $6, now(), now())"#,
    )
    .bind(domain)
    .bind(project)
    .bind(full_domain)
    .bind(slug_of(full_domain, "domain"))
    .bind(format!("oneuptime-verification-{}", domain.simple()))
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await?;
    Ok(domain)
}

async fn seed_status_page_domain(
    pool: &PgPool,
    project: Uuid,
    status_page: Uuid,
    domain: &StatusPageDomainRecord,
) -> SeedResult {
    let domain_id = seed_domain(pool, project, &domain.full_domain).await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain" ("_id", "projectId", "domainId", "statusPageId",
               "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified",
               "isSslProvisioned", "isCustomCertificate", "version", "createdByActorType",
               "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, '', $5, $6, $7, $8, $9, 1, $10, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(domain_id)
    .bind(status_page)
    .bind(&domain.full_domain)
    .bind(&domain.cname_verification_token)
    .bind(domain.is_cname_verified)
    .bind(domain.is_ssl_provisioned)
    .bind(domain.is_custom_certificate)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await?;
    Ok(())
}

#[async_trait]
impl PlatformStore for TwinStore {
    fn pg_pool(&self) -> Option<&PgPool> {
        self.postgres.as_ref().and_then(|store| store.pg_pool())
    }

    fn clickhouse_client(&self) -> Option<&ou_db_ch::ClickHouseClient> {
        self.postgres
            .as_ref()
            .and_then(|store| store.clickhouse_client())
    }

    async fn get_slo(&self, project_id: &str, slo_id: &str) -> StoreResult<Option<SloRecord>> {
        match &self.postgres {
            Some(store) => store.get_slo(project_id, slo_id).await,
            None => self.memory.get_slo(project_id, slo_id).await,
        }
    }

    async fn list_slos(&self, project_id: &str) -> StoreResult<Vec<SloRecord>> {
        match &self.postgres {
            Some(store) => store.list_slos(project_id).await,
            None => self.memory.list_slos(project_id).await,
        }
    }

    async fn list_burn_rate_rules(&self, slo_id: &str) -> StoreResult<Vec<SloBurnRateRuleRecord>> {
        match &self.postgres {
            Some(store) => store.list_burn_rate_rules(slo_id).await,
            None => self.memory.list_burn_rate_rules(slo_id).await,
        }
    }

    async fn add_burn_rate_rules(&self, rules: Vec<SloBurnRateRuleRecord>) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.add_burn_rate_rules(rules).await,
            None => self.memory.add_burn_rate_rules(rules).await,
        }
    }

    async fn list_policy_tiers(
        &self,
        slo_id: &str,
    ) -> StoreResult<Vec<SloErrorBudgetPolicyTierRecord>> {
        match &self.postgres {
            Some(store) => store.list_policy_tiers(slo_id).await,
            None => self.memory.list_policy_tiers(slo_id).await,
        }
    }

    async fn add_policy_tiers(
        &self,
        tiers: Vec<SloErrorBudgetPolicyTierRecord>,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.add_policy_tiers(tiers).await,
            None => self.memory.add_policy_tiers(tiers).await,
        }
    }

    async fn find_status_page(&self, id_or_domain: &str) -> StoreResult<Option<StatusPageRecord>> {
        match &self.postgres {
            Some(store) => store.find_status_page(id_or_domain).await,
            None => self.memory.find_status_page(id_or_domain).await,
        }
    }

    async fn status_page_content(&self, status_page_id: &str) -> StoreResult<StatusPageContent> {
        match &self.postgres {
            Some(store) => store.status_page_content(status_page_id).await,
            None => self.memory.status_page_content(status_page_id).await,
        }
    }

    async fn find_status_page_domains(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageDomainRecord>> {
        match &self.postgres {
            Some(store) => store.find_status_page_domains(status_page_id).await,
            None => self.memory.find_status_page_domains(status_page_id).await,
        }
    }

    async fn has_verified_status_page_custom_domain(
        &self,
        status_page_id: &str,
        normalized_host: &str,
    ) -> StoreResult<bool> {
        match &self.postgres {
            Some(store) => {
                store
                    .has_verified_status_page_custom_domain(status_page_id, normalized_host)
                    .await
            }
            None => {
                self.memory
                    .has_verified_status_page_custom_domain(status_page_id, normalized_host)
                    .await
            }
        }
    }

    async fn get_status_page_master_page(
        &self,
        status_page_id: &str,
        include_customizations: bool,
        include_image_files: bool,
    ) -> StoreResult<Option<StatusPageMasterPageRecord>> {
        match &self.postgres {
            Some(store) => {
                store
                    .get_status_page_master_page(
                        status_page_id,
                        include_customizations,
                        include_image_files,
                    )
                    .await
            }
            None => {
                self.memory
                    .get_status_page_master_page(
                        status_page_id,
                        include_customizations,
                        include_image_files,
                    )
                    .await
            }
        }
    }

    async fn find_acme_challenge(&self, token: &str) -> StoreResult<Option<String>> {
        match &self.postgres {
            Some(store) => store.find_acme_challenge(token).await,
            None => self.memory.find_acme_challenge(token).await,
        }
    }

    async fn read_content(&self, read: &ContentRead) -> StoreResult<Vec<NodeRow>> {
        match &self.postgres {
            Some(store) => store.read_content(read).await,
            None => self.memory.read_content(read).await,
        }
    }

    async fn find_status_page_badge(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageBadgeRecord>> {
        match &self.postgres {
            Some(store) => store.find_status_page_badge(status_page_id).await,
            None => self.memory.find_status_page_badge(status_page_id).await,
        }
    }

    async fn get_subscriber(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberRecord>> {
        match &self.postgres {
            Some(store) => store.get_subscriber(subscriber_id).await,
            None => self.memory.get_subscriber(subscriber_id).await,
        }
    }

    async fn list_subscribers(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberRecord>> {
        match &self.postgres {
            Some(store) => store.list_subscribers(status_page_id).await,
            None => self.memory.list_subscribers(status_page_id).await,
        }
    }

    async fn upsert_subscriber(&self, subscriber: StatusPageSubscriberRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.upsert_subscriber(subscriber).await,
            None => self.memory.upsert_subscriber(subscriber).await,
        }
    }

    async fn get_subscriber_full(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberFull>> {
        match &self.postgres {
            Some(store) => store.get_subscriber_full(subscriber_id).await,
            None => self.memory.get_subscriber_full(subscriber_id).await,
        }
    }

    async fn list_subscribers_full(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberFull>> {
        match &self.postgres {
            Some(store) => store.list_subscribers_full(status_page_id).await,
            None => self.memory.list_subscribers_full(status_page_id).await,
        }
    }

    async fn upsert_subscriber_full(
        &self,
        subscriber: StatusPageSubscriberFull,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.upsert_subscriber_full(subscriber).await,
            None => self.memory.upsert_subscriber_full(subscriber).await,
        }
    }

    async fn soft_delete_subscriber(&self, subscriber_id: &str) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.soft_delete_subscriber(subscriber_id).await,
            None => self.memory.soft_delete_subscriber(subscriber_id).await,
        }
    }

    async fn atomic_unsubscribe_subscriber(
        &self,
        status_page_id: &str,
        subscriber_id: &str,
        unsubscribed_at: DateTime<Utc>,
    ) -> StoreResult<Option<UnsubscribedSubscriberOutcome>> {
        match &self.postgres {
            Some(store) => {
                store
                    .atomic_unsubscribe_subscriber(status_page_id, subscriber_id, unsubscribed_at)
                    .await
            }
            None => {
                self.memory
                    .atomic_unsubscribe_subscriber(status_page_id, subscriber_id, unsubscribed_at)
                    .await
            }
        }
    }

    async fn get_status_page_subscriber_policy(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberPolicy>> {
        match &self.postgres {
            Some(store) => {
                store
                    .get_status_page_subscriber_policy(status_page_id)
                    .await
            }
            None => {
                self.memory
                    .get_status_page_subscriber_policy(status_page_id)
                    .await
            }
        }
    }

    async fn get_subscriber_message_template(
        &self,
        status_page_id: &str,
        event_type: &str,
        method: &str,
    ) -> StoreResult<Option<SubscriberMessageTemplate>> {
        match &self.postgres {
            Some(store) => {
                store
                    .get_subscriber_message_template(status_page_id, event_type, method)
                    .await
            }
            None => {
                self.memory
                    .get_subscriber_message_template(status_page_id, event_type, method)
                    .await
            }
        }
    }

    async fn signed_in_status_page_reader(
        &self,
        status_page_id: &str,
        session_id: &str,
        private_user_id: &str,
    ) -> StoreResult<Option<String>> {
        match &self.postgres {
            Some(store) => {
                store
                    .signed_in_status_page_reader(status_page_id, session_id, private_user_id)
                    .await
            }
            None => {
                self.memory
                    .signed_in_status_page_reader(status_page_id, session_id, private_user_id)
                    .await
            }
        }
    }

    async fn validate_status_page_resource_ids(
        &self,
        status_page_id: &str,
        resource_ids: &[String],
    ) -> StoreResult<bool> {
        match &self.postgres {
            Some(store) => {
                store
                    .validate_status_page_resource_ids(status_page_id, resource_ids)
                    .await
            }
            None => {
                self.memory
                    .validate_status_page_resource_ids(status_page_id, resource_ids)
                    .await
            }
        }
    }

    async fn find_status_page_notice_recipients(
        &self,
        status_page_id: &str,
        creator_user_id: Option<&str>,
    ) -> StoreResult<Vec<NoticeRecipient>> {
        match &self.postgres {
            Some(store) => {
                store
                    .find_status_page_notice_recipients(status_page_id, creator_user_id)
                    .await
            }
            None => {
                self.memory
                    .find_status_page_notice_recipients(status_page_id, creator_user_id)
                    .await
            }
        }
    }

    async fn find_user_name_or_email(&self, user_id: &str) -> StoreResult<Option<String>> {
        match &self.postgres {
            Some(store) => store.find_user_name_or_email(user_id).await,
            None => self.memory.find_user_name_or_email(user_id).await,
        }
    }

    async fn find_status_page_name(&self, status_page_id: &str) -> StoreResult<Option<String>> {
        match &self.postgres {
            Some(store) => store.find_status_page_name(status_page_id).await,
            None => self.memory.find_status_page_name(status_page_id).await,
        }
    }

    async fn get_scheduled_maintenance(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<ScheduledMaintenanceRecord>> {
        match &self.postgres {
            Some(store) => store.get_scheduled_maintenance(project_id, id).await,
            None => self.memory.get_scheduled_maintenance(project_id, id).await,
        }
    }

    async fn list_scheduled_maintenances(
        &self,
        project_id: &str,
    ) -> StoreResult<Vec<ScheduledMaintenanceRecord>> {
        match &self.postgres {
            Some(store) => store.list_scheduled_maintenances(project_id).await,
            None => self.memory.list_scheduled_maintenances(project_id).await,
        }
    }

    async fn find_attachment_holder(
        &self,
        owner: AttachmentOwner,
        id: &str,
    ) -> StoreResult<Option<AttachmentHolder>> {
        match &self.postgres {
            Some(store) => store.find_attachment_holder(owner, id).await,
            None => self.memory.find_attachment_holder(owner, id).await,
        }
    }

    async fn get_file(&self, file_id: &str) -> StoreResult<Option<StoredFile>> {
        match &self.postgres {
            Some(store) => store.get_file(file_id).await,
            None => self.memory.get_file(file_id).await,
        }
    }

    async fn find_form_by_share_key(&self, share_key: &str) -> StoreResult<Option<FormRecord>> {
        match &self.postgres {
            Some(store) => store.find_form_by_share_key(share_key).await,
            None => self.memory.find_form_by_share_key(share_key).await,
        }
    }

    async fn find_form_by_custom_domain(&self, domain: &str) -> StoreResult<Option<FormRecord>> {
        match &self.postgres {
            Some(store) => store.find_form_by_custom_domain(domain).await,
            None => self.memory.find_form_by_custom_domain(domain).await,
        }
    }

    async fn get_form(&self, form_id: &str) -> StoreResult<Option<FormRecord>> {
        match &self.postgres {
            Some(store) => store.get_form(form_id).await,
            None => self.memory.get_form(form_id).await,
        }
    }

    async fn get_follow_up(
        &self,
        record_type: &str,
        record_id: &str,
    ) -> StoreResult<Option<FormFollowUpRecord>> {
        match &self.postgres {
            Some(store) => store.get_follow_up(record_type, record_id).await,
            None => self.memory.get_follow_up(record_type, record_id).await,
        }
    }

    async fn upsert_follow_up(&self, record: FormFollowUpRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.upsert_follow_up(record).await,
            None => self.memory.upsert_follow_up(record).await,
        }
    }

    async fn set_follow_up_follower_token(
        &self,
        follower_id: &str,
        access_token: &str,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => {
                store
                    .set_follow_up_follower_token(follower_id, access_token)
                    .await
            }
            None => {
                self.memory
                    .set_follow_up_follower_token(follower_id, access_token)
                    .await
            }
        }
    }

    async fn find_form_follow_up_by_id(
        &self,
        form_id: &str,
        submission_or_record_id: &str,
    ) -> StoreResult<Option<FormFollowUpDetail>> {
        match &self.postgres {
            Some(store) => {
                store
                    .find_form_follow_up_by_id(form_id, submission_or_record_id)
                    .await
            }
            None => {
                self.memory
                    .find_form_follow_up_by_id(form_id, submission_or_record_id)
                    .await
            }
        }
    }

    async fn find_form_follow_up_by_follower(
        &self,
        form_id: &str,
        follower_id: &str,
    ) -> StoreResult<Option<(FormFollowUpDetail, FormFollowerRecord)>> {
        match &self.postgres {
            Some(store) => {
                store
                    .find_form_follow_up_by_follower(form_id, follower_id)
                    .await
            }
            None => {
                self.memory
                    .find_form_follow_up_by_follower(form_id, follower_id)
                    .await
            }
        }
    }

    async fn list_form_follow_ups(&self, form_id: &str) -> StoreResult<Vec<FormFollowUpDetail>> {
        match &self.postgres {
            Some(store) => store.list_form_follow_ups(form_id).await,
            None => self.memory.list_form_follow_ups(form_id).await,
        }
    }

    async fn get_form_security_settings(&self, form_id: &str) -> StoreResult<FormSecuritySettings> {
        match &self.postgres {
            Some(store) => store.get_form_security_settings(form_id).await,
            None => self.memory.get_form_security_settings(form_id).await,
        }
    }

    async fn find_active_form_private_user_session(
        &self,
        form_id: &str,
        session_id: &str,
        private_user_id: &str,
        require_sso_for_login: bool,
        now: DateTime<Utc>,
    ) -> StoreResult<Option<ActiveFormPrivateUserSession>> {
        match &self.postgres {
            Some(store) => {
                store
                    .find_active_form_private_user_session(
                        form_id,
                        session_id,
                        private_user_id,
                        require_sso_for_login,
                        now,
                    )
                    .await
            }
            None => {
                self.memory
                    .find_active_form_private_user_session(
                        form_id,
                        session_id,
                        private_user_id,
                        require_sso_for_login,
                        now,
                    )
                    .await
            }
        }
    }

    async fn get_security_case(
        &self,
        project_id: &str,
        case_id: &str,
    ) -> StoreResult<Option<SecurityCaseRecord>> {
        match &self.postgres {
            Some(store) => store.get_security_case(project_id, case_id).await,
            None => self.memory.get_security_case(project_id, case_id).await,
        }
    }

    async fn list_security_cases(&self, project_id: &str) -> StoreResult<Vec<SecurityCaseRecord>> {
        match &self.postgres {
            Some(store) => store.list_security_cases(project_id).await,
            None => self.memory.list_security_cases(project_id).await,
        }
    }

    async fn upsert_security_case(&self, record: SecurityCaseRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.upsert_security_case(record).await,
            None => self.memory.upsert_security_case(record).await,
        }
    }

    async fn get_playbook_run(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> StoreResult<Option<SecurityPlaybookRunRecord>> {
        match &self.postgres {
            Some(store) => store.get_playbook_run(project_id, run_id).await,
            None => self.memory.get_playbook_run(project_id, run_id).await,
        }
    }

    async fn cas_playbook_run(
        &self,
        expected_version: u64,
        expected_status: PlaybookRunStatus,
        updated: SecurityPlaybookRunRecord,
    ) -> StoreResult<bool> {
        match &self.postgres {
            Some(store) => {
                store
                    .cas_playbook_run(expected_version, expected_status, updated)
                    .await
            }
            None => {
                self.memory
                    .cas_playbook_run(expected_version, expected_status, updated)
                    .await
            }
        }
    }

    async fn upsert_playbook_run(&self, record: SecurityPlaybookRunRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.upsert_playbook_run(record).await,
            None => self.memory.upsert_playbook_run(record).await,
        }
    }

    async fn get_blocklist_feed(
        &self,
        feed_id: &str,
    ) -> StoreResult<Option<SecurityBlocklistFeedRecord>> {
        match &self.postgres {
            Some(store) => store.get_blocklist_feed(feed_id).await,
            None => self.memory.get_blocklist_feed(feed_id).await,
        }
    }

    async fn hold_blocklist_feed_to_protections(
        &self,
        feed: SecurityBlocklistFeedRecord,
    ) -> StoreResult<SecurityBlocklistFeedRecord> {
        match &self.postgres {
            Some(store) => store.hold_blocklist_feed_to_protections(feed).await,
            None => self.memory.hold_blocklist_feed_to_protections(feed).await,
        }
    }

    fn protected_addresses(
        &self,
    ) -> Option<Arc<crate::security_protected_addresses::ProtectedAddresses>> {
        self.postgres
            .as_ref()
            .and_then(crate::state::PlatformStore::protected_addresses)
    }

    async fn list_automatic_protections(
        &self,
        project_id: &str,
        props: &ou_db_pg::InteractionProps,
    ) -> StoreResult<Option<Vec<crate::security_protected_addresses::ProtectedAddressGroup>>> {
        match &self.postgres {
            Some(store) => store.list_automatic_protections(project_id, props).await,
            None => {
                self.memory
                    .list_automatic_protections(project_id, props)
                    .await
            }
        }
    }

    async fn upsert_blocklist_feed(&self, record: SecurityBlocklistFeedRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.upsert_blocklist_feed(record).await,
            None => self.memory.upsert_blocklist_feed(record).await,
        }
    }

    async fn record_blocklist_feed_fetch(
        &self,
        feed_id: &str,
        fetched_at: DateTime<Utc>,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.record_blocklist_feed_fetch(feed_id, fetched_at).await,
            None => {
                self.memory
                    .record_blocklist_feed_fetch(feed_id, fetched_at)
                    .await
            }
        }
    }

    async fn get_data_source(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<DataSourceRecord>> {
        match &self.postgres {
            Some(store) => store.get_data_source(project_id, id).await,
            None => self.memory.get_data_source(project_id, id).await,
        }
    }

    async fn find_dashboard(&self, id_or_domain: &str) -> StoreResult<Option<DashboardRecord>> {
        match &self.postgres {
            Some(store) => store.find_dashboard(id_or_domain).await,
            None => self.memory.find_dashboard(id_or_domain).await,
        }
    }

    async fn update_status_page_master_password(
        &self,
        status_page_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => {
                store
                    .update_status_page_master_password(status_page_id, secret)
                    .await
            }
            None => {
                self.memory
                    .update_status_page_master_password(status_page_id, secret)
                    .await
            }
        }
    }

    async fn update_dashboard_master_password(
        &self,
        dashboard_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => {
                store
                    .update_dashboard_master_password(dashboard_id, secret)
                    .await
            }
            None => {
                self.memory
                    .update_dashboard_master_password(dashboard_id, secret)
                    .await
            }
        }
    }

    async fn find_calendar_feed_by_token_hash(
        &self,
        kind: CalendarFeedKind,
        token_hash: &str,
    ) -> StoreResult<Option<(CalendarFeedRecord, bool)>> {
        match &self.postgres {
            Some(store) => {
                store
                    .find_calendar_feed_by_token_hash(kind, token_hash)
                    .await
            }
            None => {
                self.memory
                    .find_calendar_feed_by_token_hash(kind, token_hash)
                    .await
            }
        }
    }

    async fn find_calendar_feed_by_scope(
        &self,
        kind: CalendarFeedKind,
        project_id: &str,
        user_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> StoreResult<Option<CalendarFeedRecord>> {
        match &self.postgres {
            Some(store) => {
                store
                    .find_calendar_feed_by_scope(kind, project_id, user_id, schedule_id)
                    .await
            }
            None => {
                self.memory
                    .find_calendar_feed_by_scope(kind, project_id, user_id, schedule_id)
                    .await
            }
        }
    }

    async fn upsert_calendar_feed(&self, feed: CalendarFeedRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.upsert_calendar_feed(feed).await,
            None => self.memory.upsert_calendar_feed(feed).await,
        }
    }

    async fn record_calendar_feed_fetch(&self, fetched: &CalendarFeedRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.record_calendar_feed_fetch(fetched).await,
            None => self.memory.record_calendar_feed_fetch(fetched).await,
        }
    }

    async fn list_member_project_ids(&self, user_id: &str) -> StoreResult<Vec<String>> {
        match &self.postgres {
            Some(store) => store.list_member_project_ids(user_id).await,
            None => self.memory.list_member_project_ids(user_id).await,
        }
    }

    async fn list_user_shift_schedules(
        &self,
        user_id: &str,
        project_ids: &[String],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<Vec<UserShiftSchedule>> {
        match &self.postgres {
            Some(store) => {
                store
                    .list_user_shift_schedules(user_id, project_ids, window_start, window_end)
                    .await
            }
            None => {
                self.memory
                    .list_user_shift_schedules(user_id, project_ids, window_start, window_end)
                    .await
            }
        }
    }

    async fn read_calendar_feed_facts(
        &self,
        feed: &CalendarFeedRecord,
        schedule_filter: Option<&str>,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<CalendarFeedFacts> {
        match &self.postgres {
            Some(store) => {
                store
                    .read_calendar_feed_facts(feed, schedule_filter, window_start, window_end)
                    .await
            }
            None => {
                self.memory
                    .read_calendar_feed_facts(feed, schedule_filter, window_start, window_end)
                    .await
            }
        }
    }

    async fn materialize_calendar_schedules(
        &self,
        project_id: &str,
        schedules: &[CalendarFeedSchedule],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> StoreResult<Vec<ScheduleSegments>> {
        match &self.postgres {
            Some(store) => {
                store
                    .materialize_calendar_schedules(
                        project_id,
                        schedules,
                        window_start,
                        window_end,
                        now,
                    )
                    .await
            }
            None => {
                self.memory
                    .materialize_calendar_schedules(
                        project_id,
                        schedules,
                        window_start,
                        window_end,
                        now,
                    )
                    .await
            }
        }
    }

    async fn read_project_name(&self, project_id: &str) -> StoreResult<Option<String>> {
        match &self.postgres {
            Some(store) => store.read_project_name(project_id).await,
            None => self.memory.read_project_name(project_id).await,
        }
    }

    async fn read_team_maintenance_calendar(
        &self,
        project_id: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<TeamMaintenanceCalendarData> {
        match &self.postgres {
            Some(store) => {
                store
                    .read_team_maintenance_calendar(project_id, window_start, window_end)
                    .await
            }
            None => {
                self.memory
                    .read_team_maintenance_calendar(project_id, window_start, window_end)
                    .await
            }
        }
    }

    async fn find_short_link(&self, short_id: &str) -> StoreResult<Option<ShortLinkRecord>> {
        match &self.postgres {
            Some(store) => store.find_short_link(short_id).await,
            None => self.memory.find_short_link(short_id).await,
        }
    }

    async fn delete_short_link(&self, short_id: &str) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.delete_short_link(short_id).await,
            None => self.memory.delete_short_link(short_id).await,
        }
    }

    async fn topology_service_map(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_service_map(project_id, range_start, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_service_map(project_id, range_start, generated_at)
                    .await
            }
        }
    }

    async fn topology_infrastructure(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_infrastructure(project_id, range_start, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_infrastructure(project_id, range_start, generated_at)
                    .await
            }
        }
    }

    async fn topology_collection_page(
        &self,
        project_id: &str,
        req: &TopologyCollectionRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_collection_page(project_id, req, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_collection_page(project_id, req, generated_at)
                    .await
            }
        }
    }

    async fn topology_collection_search(
        &self,
        project_id: &str,
        req: &TopologyCollectionSearchRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_collection_search(project_id, req, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_collection_search(project_id, req, generated_at)
                    .await
            }
        }
    }

    async fn topology_entity(
        &self,
        project_id: &str,
        req: &TopologyEntityRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => store.topology_entity(project_id, req, generated_at).await,
            None => {
                self.memory
                    .topology_entity(project_id, req, generated_at)
                    .await
            }
        }
    }

    async fn topology_entity_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_entity_connections(project_id, req, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_entity_connections(project_id, req, generated_at)
                    .await
            }
        }
    }

    async fn topology_entity_all_time(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_entity_all_time(project_id, req, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_entity_all_time(project_id, req, generated_at)
                    .await
            }
        }
    }

    async fn topology_entity_all_time_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_entity_all_time_connections(project_id, req, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_entity_all_time_connections(project_id, req, generated_at)
                    .await
            }
        }
    }
}
