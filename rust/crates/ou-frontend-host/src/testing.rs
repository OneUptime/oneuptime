//! A test's pages over each resolver: [`InMemoryFrontendResolver`], or [`PgFrontendResolver`]
//! over the rows Node writes for them, in a database of the test's own holding Node's
//! schema (`ou_db_pg::testing`). A test describes its pages once ([`Pages`]) and runs over
//! each [`Store`], so what passes in memory is shown to pass where Node keeps its rows.

use std::collections::HashMap;
use std::sync::Arc;

pub mod docs;

use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_testkit::TestPgDatabase;
use sqlx::PgPool;
use uuid::Uuid;

use crate::pg_resolver::{PgFrontendResolver, PgFrontendSettings};
use crate::public_pages::{
    is_search_engine_indexing_allowed, public_page_theme_setting, status_page_custom_code_classes,
    status_page_favicon_url, status_page_language_head, status_page_style_setting,
    StatusPageBootstrap,
};
use crate::spa::{
    CustomDomainKind, FrontendDomainResolver, InMemoryFrontendResolver,
    PublicDashboardDocumentMeta, RequestSession, SessionReadError, StatusPageDocumentMeta,
};

/// What a test's pages fail with.
pub type TestError = Box<dyn std::error::Error>;

/// The key sessions are signed and checked with on PostgreSQL.
pub const SIGNING_KEY: &str = concat!("frontend-", "pages-", "test-", "key");

/// The installation's own host (`HOST`).
pub const PRIMARY_HOST: &str = "oneuptime.test";

/// Which resolver a test's pages are found by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Store {
    /// `InMemoryFrontendResolver`.
    Memory,
    /// `PgFrontendResolver`, over Node's rows.
    Postgres,
}

/// Each store, in memory first.
pub const STORES: [Store; 2] = [Store::Memory, Store::Postgres];

/// A status page as a test describes it.
#[derive(Debug, Clone)]
pub struct Page {
    /// Its title (`pageTitle`, and its `name`).
    pub title: String,
    /// Its description (`pageDescription`).
    pub description: String,
    /// `Light`, `Dark` or `System`.
    pub theme: String,
    /// `Modern`, `Bold`, `Minimal` or `Compact`.
    pub visual_theme: String,
    /// Its language (`defaultLanguage`).
    pub language: String,
    /// Whether search engines may index it (`enableSearchEngineIndexing`).
    pub indexing: bool,
    /// Whether it is archived.
    pub archived: bool,
}

impl Page {
    /// A page titled `title`, described as `description`, as a new page is.
    pub fn titled(title: &str, description: &str) -> Self {
        Self {
            title: title.to_string(),
            description: description.to_string(),
            theme: "Light".to_string(),
            visual_theme: "Modern".to_string(),
            language: "en".to_string(),
            indexing: true,
            archived: false,
        }
    }
}

/// A dashboard as a test describes it.
#[derive(Debug, Clone)]
pub struct Dashboard {
    /// Its title (`pageTitle`, and its `name`).
    pub title: String,
    /// Its description (`pageDescription`).
    pub description: String,
    /// `Light`, `Dark` or `System`.
    pub theme: String,
    /// Whether anyone with its link may see it (`isPublicDashboard`).
    pub public: bool,
}

impl Dashboard {
    /// A public dashboard titled `title`, described as `description`.
    pub fn titled(title: &str, description: &str) -> Self {
        Self {
            title: title.to_string(),
            description: description.to_string(),
            theme: "Light".to_string(),
            public: true,
        }
    }
}

/// What a PostgreSQL store holds besides its rows.
#[derive(Debug)]
struct PgPages {
    _database: TestPgDatabase,
    pool: PgPool,
    auth: Arc<PgAuthResolver>,
    project_id: Option<String>,
}

/// A test's pages, in the store it runs over.
#[derive(Debug)]
pub struct Pages {
    store: Store,
    memory: InMemoryFrontendResolver,
    pg: Option<PgPages>,
    pages: HashMap<String, Page>,
    dashboards: HashMap<String, Dashboard>,
    awaiting_first_account: bool,
}

/// The page `id` answers with, by its id (a preview link) or at `host`, as Node's
/// `getStatusPageData` reads it from the rows [`rows::status_page`] writes.
fn page_meta(id: &str, page: &Page, host: Option<&str>) -> StatusPageDocumentMeta {
    if page.archived {
        return StatusPageDocumentMeta::not_found();
    }
    let (lang, dir) = status_page_language_head(Some(&page.language));
    StatusPageDocumentMeta {
        id: id.to_string(),
        title: page.title.trim().to_string(),
        description: page.description.clone(),
        favicon_url: status_page_favicon_url(host.unwrap_or(id)),
        allow_search_engine_indexing: is_search_engine_indexing_allowed(
            host.is_none(),
            Some(page.indexing),
        ),
        theme: public_page_theme_setting(Some(&page.theme)).to_string(),
        visual_theme: status_page_style_setting(Some(&page.visual_theme)).to_string(),
        lang,
        dir: dir.to_string(),
        bootstrap: host.and_then(|host| StatusPageBootstrap::for_page(id, host, true)),
        has_custom_code: false,
        custom_code_classes: status_page_custom_code_classes(None, None, None),
        host: host.map(ToString::to_string),
        is_open_to_everyone: true,
        is_archived_or_missing: false,
    }
}

/// The dashboard `id` answers with (`getPublicDashboardData`).
fn dashboard_meta(id: &str, dashboard: &Dashboard) -> PublicDashboardDocumentMeta {
    if !dashboard.public {
        return PublicDashboardDocumentMeta::not_found();
    }
    PublicDashboardDocumentMeta {
        id: id.to_string(),
        title: dashboard.title.clone(),
        description: dashboard.description.clone(),
        theme: public_page_theme_setting(Some(&dashboard.theme)).to_string(),
        is_private_or_missing: false,
    }
}

impl Pages {
    /// No pages yet, in `store`; `None` when no PostgreSQL server is set to run on.
    pub async fn new(store: Store) -> Result<Option<Self>, TestError> {
        let pg = match store {
            Store::Memory => Some(None),
            Store::Postgres => ou_db_pg::testing::fresh_pool()
                .await?
                .map(|(database, pool)| {
                    let auth = PgAuthResolver::with_signing_key(
                        pool.clone(),
                        PgAuthSettings::default(),
                        SIGNING_KEY.to_string(),
                    );
                    Some(PgPages {
                        _database: database,
                        pool,
                        auth: Arc::new(auth),
                        project_id: None,
                    })
                }),
        };
        Ok(pg.map(|pg| Self {
            store,
            memory: InMemoryFrontendResolver::default(),
            pg,
            pages: HashMap::new(),
            dashboards: HashMap::new(),
            awaiting_first_account: false,
        }))
    }

    /// The store the pages are in.
    pub fn store(&self) -> Store {
        self.store
    }

    /// The PostgreSQL store's pool; `None` in memory.
    pub fn pool(&self) -> Option<PgPool> {
        self.pg.as_ref().map(|pg| pg.pool.clone())
    }

    /// The PostgreSQL store's pool, and the project every row is written in, written the
    /// first time; `None` in memory.
    pub async fn project(&mut self) -> Result<Option<(PgPool, String)>, TestError> {
        let Some(pg) = self.pg.as_mut() else {
            return Ok(None);
        };
        if pg.project_id.is_none() {
            pg.project_id = Some(rows::project(&pg.pool, "Acme").await?);
        }
        Ok(pg.project_id.clone().map(|id| (pg.pool.clone(), id)))
    }

    /// A status page; its id.
    pub async fn status_page(&mut self, page: Page) -> Result<String, TestError> {
        let id = match self.project().await? {
            Some((pool, project)) => rows::status_page(&pool, &project, &page).await?,
            None => Uuid::new_v4().to_string(),
        };
        let meta = page_meta(&id, &page, None);
        self.memory.status_pages.insert(id.clone(), meta);
        self.pages.insert(id.clone(), page);
        Ok(id)
    }

    /// `host` as status page `id`'s own domain, its CNAME and its domain verified.
    pub async fn status_page_domain(&mut self, id: &str, host: &str) -> Result<(), TestError> {
        let page = self.pages.get(id).cloned().ok_or("no such status page")?;
        if let Some((pool, project)) = self.project().await? {
            let domain = rows::domain(&pool, &project, rows::apex_of(host), true).await?;
            rows::status_page_domain(&pool, &project, &domain, id, host, true).await?;
        }
        let status_page_id = id.to_string();
        let kind = CustomDomainKind::StatusPage { status_page_id };
        self.memory.custom_domains.insert(host.to_string(), kind);
        let meta = page_meta(id, &page, Some(host));
        self.memory.status_pages.insert(host.to_string(), meta);
        let customizations = &mut self.memory.customization_hosts;
        customizations.insert(host.to_string(), id.to_string());
        Ok(())
    }

    /// A dashboard; its id.
    pub async fn dashboard(&mut self, dashboard: Dashboard) -> Result<String, TestError> {
        let id = match self.project().await? {
            Some((pool, project)) => rows::dashboard(&pool, &project, &dashboard).await?,
            None => Uuid::new_v4().to_string(),
        };
        let meta = dashboard_meta(&id, &dashboard);
        self.memory.public_dashboards.insert(id.clone(), meta);
        self.dashboards.insert(id.clone(), dashboard);
        Ok(id)
    }

    /// `host` as dashboard `id`'s own domain, verified.
    pub async fn dashboard_domain(&mut self, id: &str, host: &str) -> Result<(), TestError> {
        let dashboard = self
            .dashboards
            .get(id)
            .cloned()
            .ok_or("no such dashboard")?;
        if let Some((pool, project)) = self.project().await? {
            let domain = rows::domain(&pool, &project, rows::apex_of(host), true).await?;
            rows::dashboard_domain(&pool, &project, &domain, id, host).await?;
        }
        let dashboard_id = id.to_string();
        let kind = CustomDomainKind::DashboardDomain { dashboard_id };
        self.memory.custom_domains.insert(host.to_string(), kind);
        let meta = dashboard_meta(id, &dashboard);
        self.memory.public_dashboards.insert(host.to_string(), meta);
        Ok(())
    }

    /// Deletes dashboard `id`; its domains stay, answering that no dashboard is there.
    pub async fn delete_dashboard(&mut self, id: &str) -> Result<(), TestError> {
        if let Some((pool, _)) = self.project().await? {
            rows::soft_delete(&pool, "Dashboard", id).await?;
        }
        let dashboards = &mut self.memory.public_dashboards;
        dashboards.retain(|_, meta| meta.id != id);
        Ok(())
    }

    /// `host` as the own domain, verified, of a form named `name` that anyone may fill in.
    pub async fn form_domain(&mut self, host: &str, name: &str) -> Result<(), TestError> {
        if let Some((pool, project)) = self.project().await? {
            let form = rows::form(&pool, &project, name, true, None).await?;
            let domain = rows::domain(&pool, &project, rows::apex_of(host), true).await?;
            rows::form_domain(&pool, &project, &domain, &form.id, host).await?;
        }
        let memory = &mut self.memory;
        memory
            .custom_domains
            .insert(host.to_string(), CustomDomainKind::FormDomain);
        memory.form_names.insert(host.to_string(), name.to_string());
        Ok(())
    }

    /// A live session of someone who is a master admin or not; its access token.
    pub async fn session(&mut self, is_master_admin: bool) -> Result<String, TestError> {
        if let Some((pool, _)) = self.project().await? {
            let user = rows::user(&pool, is_master_admin, false).await?;
            let session = rows::user_session(&pool, &user, false).await?;
            return Ok(sign(&user, &session, is_master_admin));
        }
        let token = format!("token-{}", Uuid::new_v4().simple());
        let session = RequestSession::Signed { is_master_admin };
        self.memory.sessions.insert(token.clone(), session);
        Ok(token)
    }

    /// Sessions can no longer be read: in memory, they say so; on PostgreSQL, the pool is
    /// closed.
    pub async fn sessions_unreadable(&mut self) {
        if let Some(pg) = &self.pg {
            pg.pool.close().await;
        }
        self.memory.session_read_error = Some(SessionReadError {
            status: axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            message: "Sessions cannot be read just now.".to_string(),
        });
    }

    /// A server that has no account yet: no person and no project.
    pub fn awaiting_first_account(&mut self) {
        self.awaiting_first_account = true;
        self.memory.first_account_setup = true;
    }

    /// The resolver the pages are found by; a server that does not wait for its first
    /// account has one.
    pub async fn resolver(&mut self) -> Result<Arc<dyn FrontendDomainResolver>, TestError> {
        if !self.awaiting_first_account {
            self.project().await?;
        }
        Ok(match &self.pg {
            Some(pg) => Arc::new(PgFrontendResolver::new(
                pg.pool.clone(),
                pg.auth.clone(),
                PgFrontendSettings {
                    billing_enabled: false,
                    host: PRIMARY_HOST.to_string(),
                },
            )),
            None => Arc::new(std::mem::take(&mut self.memory)),
        })
    }
}

/// A session's access token, signed as Node signs one.
pub fn sign(user_id: &str, session_id: &str, is_master_admin: bool) -> String {
    let fields = SessionTokenFields {
        user_id: user_id.to_string(),
        email: format!("{user_id}@example.com"),
        name: "Someone".to_string(),
        timezone: None,
        is_master_admin,
        is_global_login: true,
        session_id: session_id.to_string(),
        signed_in_at_ms: None,
        last_active_at_ms: None,
    };
    sign_session_token(SIGNING_KEY, &fields, chrono::Utc::now().timestamp(), 3600)
}

/// The rows of Node's tables a page's answer is read from, written as Node's services write
/// them: each column by its entity's column name, and every column Node requires.
pub mod rows {
    use serde_json::json;
    use sqlx::PgPool;
    use uuid::Uuid;

    use super::{Dashboard, Page, TestError};

    /// A slug as `Slug.getSlug` makes one: the name, and a random suffix.
    fn slug(name: &str) -> String {
        ou_db_pg::Slug::get_slug(name, Some(100))
    }

    /// The part of `full_domain` before its domain (`subdomain`).
    fn subdomain_of(full_domain: &str) -> &str {
        full_domain.split('.').next().unwrap_or_default()
    }

    /// The domain `full_domain` is a name on: all but its first label.
    pub fn apex_of(full_domain: &str) -> &str {
        full_domain
            .split_once('.')
            .map_or(full_domain, |(_, apex)| apex)
    }

    /// A project; its id.
    pub async fn project(pool: &PgPool, name: &str) -> Result<String, TestError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $3)"#,
        )
        .bind(id)
        .bind(name)
        .bind(slug(name))
        .execute(pool)
        .await?;
        Ok(id.to_string())
    }

    /// A domain of `project` named `name`: `isVerified` once its TXT record was found.
    pub async fn domain(
        pool: &PgPool,
        project: &str,
        name: &str,
        verified: bool,
    ) -> Result<String, TestError> {
        let id = Uuid::new_v4();
        let text = format!("oneuptime-verification-{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "slug", "isVerified",
                 "domainVerificationText")
               VALUES ($1, 1, $2::uuid, $3, $4, $5, $6)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(slug(name))
        .bind(verified)
        .bind(text)
        .execute(pool)
        .await?;
        Ok(id.to_string())
    }

    /// A status page of `project`; its id.
    pub async fn status_page(
        pool: &PgPool,
        project: &str,
        page: &Page,
    ) -> Result<String, TestError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "pageTitle",
                 "pageDescription", "theme", "visualTheme", "defaultLanguage",
                 "enableSearchEngineIndexing", "isArchived")
               VALUES ($1, 1, $2::uuid, $3, $4, $3, $5, $6, $7, $8, $9, $10)"#,
        )
        .bind(id)
        .bind(project)
        .bind(&page.title)
        .bind(slug(&page.title))
        .bind(&page.description)
        .bind(&page.theme)
        .bind(&page.visual_theme)
        .bind(&page.language)
        .bind(page.indexing)
        .bind(page.archived)
        .execute(pool)
        .await?;
        Ok(id.to_string())
    }

    /// `full_domain` as status page `status_page`'s, on domain `domain`.
    pub async fn status_page_domain(
        pool: &PgPool,
        project: &str,
        domain: &str,
        status_page: &str,
        full_domain: &str,
        cname_verified: bool,
    ) -> Result<String, TestError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPageDomain" ("_id", "version", "projectId", "domainId",
                 "statusPageId", "subdomain", "fullDomain", "cnameVerificationToken",
                 "isCnameVerified")
               VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid, $5, $6, $7, $8)"#,
        )
        .bind(id)
        .bind(project)
        .bind(domain)
        .bind(status_page)
        .bind(subdomain_of(full_domain))
        .bind(full_domain)
        .bind(Uuid::new_v4().to_string())
        .bind(cname_verified)
        .execute(pool)
        .await?;
        Ok(id.to_string())
    }

    /// A dashboard of `project`; its id.
    pub async fn dashboard(
        pool: &PgPool,
        project: &str,
        dashboard: &Dashboard,
    ) -> Result<String, TestError> {
        let id = Uuid::new_v4();
        let view = json!({ "_type": "DashboardViewConfig", "components": [] });
        sqlx::query(
            r#"INSERT INTO "Dashboard" ("_id", "version", "projectId", "name", "slug",
                 "dashboardViewConfig", "pageTitle", "pageDescription", "theme",
                 "isPublicDashboard")
               VALUES ($1, 1, $2::uuid, $3, $4, $5, $3, $6, $7, $8)"#,
        )
        .bind(id)
        .bind(project)
        .bind(&dashboard.title)
        .bind(slug(&dashboard.title))
        .bind(view)
        .bind(&dashboard.description)
        .bind(&dashboard.theme)
        .bind(dashboard.public)
        .execute(pool)
        .await?;
        Ok(id.to_string())
    }

    /// `full_domain` as dashboard `dashboard`'s, on domain `domain`.
    pub async fn dashboard_domain(
        pool: &PgPool,
        project: &str,
        domain: &str,
        dashboard: &str,
        full_domain: &str,
    ) -> Result<String, TestError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DashboardDomain" ("_id", "version", "projectId", "domainId",
                 "dashboardId", "subdomain", "fullDomain", "cnameVerificationToken",
                 "isCnameVerified")
               VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid, $5, $6, $7, true)"#,
        )
        .bind(id)
        .bind(project)
        .bind(domain)
        .bind(dashboard)
        .bind(subdomain_of(full_domain))
        .bind(full_domain)
        .bind(Uuid::new_v4().to_string())
        .execute(pool)
        .await?;
        Ok(id.to_string())
    }

    /// A form: its id, and the key its link carries.
    #[derive(Debug, Clone)]
    pub struct Form {
        /// Its id.
        pub id: String,
        /// Its share key.
        pub share_key: String,
    }

    /// A form of `project` named `name`, taking answers from the addresses `ip_whitelist`
    /// lists (one a line), or from anyone.
    pub async fn form(
        pool: &PgPool,
        project: &str,
        name: &str,
        enabled: bool,
        ip_whitelist: Option<&str>,
    ) -> Result<Form, TestError> {
        let (id, share_key) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Form" ("_id", "version", "projectId", "name", "isEnabled", "shareKey",
                 "ipWhitelist")
               VALUES ($1, 1, $2::uuid, $3, $4, $5, $6)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(enabled)
        .bind(share_key)
        .bind(ip_whitelist)
        .execute(pool)
        .await?;
        Ok(Form {
            id: id.to_string(),
            share_key: share_key.to_string(),
        })
    }

    /// `full_domain` as form `form`'s, on domain `domain`.
    pub async fn form_domain(
        pool: &PgPool,
        project: &str,
        domain: &str,
        form: &str,
        full_domain: &str,
    ) -> Result<String, TestError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "FormDomain" ("_id", "version", "projectId", "domainId", "formId",
                 "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified")
               VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid, $5, $6, $7, true)"#,
        )
        .bind(id)
        .bind(project)
        .bind(domain)
        .bind(form)
        .bind(subdomain_of(full_domain))
        .bind(full_domain)
        .bind(Uuid::new_v4().to_string())
        .execute(pool)
        .await?;
        Ok(id.to_string())
    }

    /// A person, a master admin or not, blocked or not; their id.
    pub async fn user(
        pool: &PgPool,
        is_master_admin: bool,
        is_blocked: bool,
    ) -> Result<String, TestError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin",
                 "isBlocked")
               VALUES ($1, 1, 'Someone', $2, $3, $4, $5)"#,
        )
        .bind(id)
        .bind(format!("{id}@example.com"))
        .bind(slug("someone"))
        .bind(is_master_admin)
        .bind(is_blocked)
        .execute(pool)
        .await?;
        Ok(id.to_string())
    }

    /// A session of `user`, revoked or not; its id.
    pub async fn user_session(
        pool: &PgPool,
        user: &str,
        revoked: bool,
    ) -> Result<String, TestError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken",
                 "refreshTokenExpiresAt", "isRevoked")
               VALUES ($1, 1, $2::uuid, $3, now() + interval '30 days', $4)"#,
        )
        .bind(id)
        .bind(user)
        .bind(Uuid::new_v4().simple().to_string())
        .bind(revoked)
        .execute(pool)
        .await?;
        Ok(id.to_string())
    }

    /// Deletes row `id` of `table` as TypeORM's soft delete does (`deletedAt`).
    pub async fn soft_delete(pool: &PgPool, table: &str, id: &str) -> Result<(), TestError> {
        let statement =
            format!(r#"UPDATE "{table}" SET "deletedAt" = now() WHERE "_id" = $1::uuid"#);
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .bind(id)
            .execute(pool)
            .await?;
        Ok(())
    }

    /// Sets `column` of row `id` of `table` to `value`, as an edit in Node's dashboard does.
    pub async fn set<T>(
        pool: &PgPool,
        table: &str,
        id: &str,
        column: &str,
        value: T,
    ) -> Result<(), TestError>
    where
        T: for<'q> sqlx::Encode<'q, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send,
    {
        let statement = format!(r#"UPDATE "{table}" SET "{column}" = $2 WHERE "_id" = $1::uuid"#);
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .bind(id)
            .bind(value)
            .execute(pool)
            .await?;
        Ok(())
    }
}

/// `LETS_ENCRYPT_ACCOUNT_KEY` set to the private key `pem` as `config.example.env` documents it:
/// the PEM encoded in base64 (`LS0tLS...`).
pub fn lets_encrypt_account_key_setting(pem: &str) -> String {
    BASE64_STD.encode(pem)
}
