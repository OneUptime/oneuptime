//! The PostgreSQL [`FrontendDomainResolver`]: custom domains, status pages'
//! and public dashboards' page data, the first account a server waits for,
//! and sessions, read from Node's rows as Node's frontend serving reads them
//! (`packages/App/FeatureSet/Frontend`).
//!
//! Every read is Node's query: the same tables, columns and conditions, a
//! row soft-deleted (`deletedAt`) - or joined through one - as absent, as
//! TypeORM leaves it out. A custom domain's rows are read by
//! [`PgCustomDomainLookup`], the reader the certificate route
//! (`/api/status-page/custom-domain-allowed`) answers from, so the two never
//! read a name differently; each of Node's questions about a name - which page
//! it opens, which page's data it serves, whether a page's own code is served
//! there - is asked of those rows. Nothing is kept between requests but the answer
//! that a server has had an account, as Node keeps it: a page's data is read
//! fresh on each request, so a change is served at once where Node's caches
//! serve it within a minute.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::{HeaderMap, StatusCode};
use ou_admin::certificates::CustomDomainKind as DomainKind;
use ou_admin::custom_domain_allowed::{CustomDomainRow, PgCustomDomainLookup};
use ou_auth::account_links::js_trim;
use ou_base_api::session_token::decode_session_token;
use ou_base_api::{AuthResolver, PgAuthResolver};
use ou_db_pg::{DbError, PlanType};
use ou_http_kit::request_host::normalize_request_host;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::public_pages::{
    custom_domain_name, is_primary_status_page_host, is_search_engine_indexing_allowed, is_uuid,
    is_valid_domain, public_page_theme_setting, status_page_custom_code_classes,
    status_page_favicon_url, status_page_language_head, status_page_style_setting,
    StatusPageBootstrap, DEFAULT_PUBLIC_DASHBOARD_DESCRIPTION, DEFAULT_PUBLIC_DASHBOARD_TITLE,
    DEFAULT_STATUS_PAGE_DESCRIPTION, DEFAULT_STATUS_PAGE_TITLE,
};
use crate::spa::{
    request_access_token, CustomDomainKind, FrontendDomainResolver, PublicDashboardDocumentMeta,
    RequestSession, SessionReadError, StatusPageDocumentMeta,
};

/// What `PgAuthResolver` answers a token that does not verify, has expired, or whose session
/// has ended (Node's `{ kind: "invalid" }`).
const INVALID_TOKEN_MESSAGE: &str = "AccessToken is invalid or expired. Please refresh your token.";

/// `UserService.isAwaitingFirstAccount`: no user and no project.
const AWAITING_FIRST_ACCOUNT: &str = r#"
SELECT NOT EXISTS (SELECT 1 FROM "User" WHERE "deletedAt" IS NULL)
   AND NOT EXISTS (SELECT 1 FROM "Project" WHERE "deletedAt" IS NULL)"#;

/// What `StatusPageAPI.readSeoEntry` reads of a page, and whether a master admin blocked its
/// project (`BlockedProjectStatusPages.isStatusPageOfBlockedProject`). Whether a master
/// password is set is read, never the password.
const STATUS_PAGE_SEO: &str = r#"
SELECT sp."_id"::text AS "id", sp."pageTitle", sp."pageDescription", sp."name",
  sp."defaultLanguage", sp."enableSearchEngineIndexing", sp."theme", sp."visualTheme",
  sp."isArchived", sp."isPublicStatusPage", sp."ipWhitelist", sp."enableMasterPassword",
  COALESCE(sp."masterPassword", '') <> '' AS "hasMasterPassword", sp."requireSsoForLogin",
  sp."headerHTML", sp."footerHTML", sp."customJavaScript",
  COALESCE((SELECT p."isBlocked" FROM "Project" p
            WHERE p."_id" = sp."projectId" AND p."deletedAt" IS NULL), false) AS "isProjectBlocked"
FROM "StatusPage" sp
WHERE sp."_id" = $1::uuid AND sp."deletedAt" IS NULL"#;

/// What `DashboardService.getPublicAccessForEveryone` and `DashboardAPI.getSeoByIdOrDomain`
/// read of a dashboard, and whether its project is blocked.
const DASHBOARD_SEO: &str = r#"
SELECT db."_id"::text AS "id", db."name", db."pageTitle", db."description",
  db."pageDescription", db."theme", db."isPublicDashboard", db."ipWhitelist",
  db."enableMasterPassword", db."isArchived", db."requireSignIn",
  COALESCE((SELECT p."isBlocked" FROM "Project" p
            WHERE p."_id" = db."projectId" AND p."deletedAt" IS NULL), false) AS "isProjectBlocked"
FROM "Dashboard" db
WHERE db."_id" = $1::uuid AND db."deletedAt" IS NULL"#;

/// The form a verified domain opens, by its share key (`FormDomainService
/// .getShareKeyOfFormOnDomain`), found by that key as a visit finds it
/// (`FormService.findFormByShareKey`), with what `assertPubliclyReachable` checks.
const FORM_OF_DOMAIN: &str = r#"
SELECT f."projectId"::text AS "projectId", f."name", f."isEnabled", f."ipWhitelist"
FROM "Form" f
WHERE f."deletedAt" IS NULL AND f."shareKey" = (
  SELECT linked."shareKey" FROM "Form" linked
  WHERE linked."_id" = $1::uuid AND linked."deletedAt" IS NULL
)
LIMIT 1"#;

/// The installation's settings the pages depend on.
#[derive(Debug, Clone, Default)]
pub struct PgFrontendSettings {
    /// `BILLING_ENABLED`: such a server never waits for its first account, and holds a
    /// form's page to its project's plan.
    pub billing_enabled: bool,
    /// `HOST` as it is set: the installation's own host, where no status page's own code is
    /// served (`isPrimaryStatusPageHost`).
    pub host: String,
}

/// [`FrontendDomainResolver`] over Node's PostgreSQL tables (see the module).
#[derive(Debug)]
pub struct PgFrontendResolver {
    pool: PgPool,
    /// The custom domains' rows, read as the certificate route reads them.
    domains: PgCustomDomainLookup,
    auth: Arc<PgAuthResolver>,
    settings: PgFrontendSettings,
    /// Whether this server has had an account: it then never waits for one again.
    has_had_an_account: AtomicBool,
}

/// What `StatusPageAPI.getSeoByIdOrDomain` answers of a page that answers.
struct StatusPageSeo {
    id: String,
    title: String,
    description: Option<String>,
    default_language: Option<String>,
    indexing_flag: Option<bool>,
    theme: Option<String>,
    visual_theme: Option<String>,
    has_custom_code: bool,
    custom_code_classes: Option<Vec<String>>,
    is_open_to_everyone: bool,
}

/// What `DashboardAPI.getSeoByIdOrDomain` answers of a dashboard that answers.
struct DashboardSeo {
    id: String,
    title: String,
    description: String,
    /// The theme's head setting; `None` where the answer names none (an address the
    /// dashboard's IP allowlist refuses).
    theme: Option<&'static str>,
}

/// A text that is not empty, as JavaScript's `||` takes it.
fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

/// `getStatusPagePublicName`: the page's title, trimmed, else its name, trimmed.
fn status_page_public_name(page_title: Option<&str>, name: Option<&str>) -> String {
    let title = js_trim(page_title.unwrap_or_default());
    if title.is_empty() {
        js_trim(name.unwrap_or_default()).to_string()
    } else {
        title.to_string()
    }
}

/// The page the first of a name's rows on a verified domain opens: what
/// `findOneBy({ fullDomain, domain: { isVerified: true } })` finds.
fn on_verified_domain(rows: &[CustomDomainRow]) -> Option<String> {
    rows.iter()
        .find(|row| row.is_domain_verified)
        .map(|row| row.page_id.to_string())
}

/// `readSeoEntry` of the row read, or `None` for an archived page or a blocked project's.
fn status_page_seo_of(row: &PgRow) -> Result<Option<StatusPageSeo>, sqlx::Error> {
    let is_true = |column: &str| -> Result<bool, sqlx::Error> {
        Ok(row.try_get::<Option<bool>, _>(column)? == Some(true))
    };
    if is_true("isProjectBlocked")? || is_true("isArchived")? {
        return Ok(None);
    }
    let header_html: Option<String> = row.try_get("headerHTML")?;
    let footer_html: Option<String> = row.try_get("footerHTML")?;
    let custom_java_script: Option<String> = row.try_get("customJavaScript")?;
    let ip_whitelist: Option<String> = row.try_get("ipWhitelist")?;
    let page_title: Option<String> = row.try_get("pageTitle")?;
    let name: Option<String> = row.try_get("name")?;
    let is_open_to_everyone = is_true("isPublicStatusPage")?
        && js_trim(ip_whitelist.as_deref().unwrap_or_default()).is_empty()
        && !is_true("requireSsoForLogin")?
        && !(is_true("enableMasterPassword")? && is_true("hasMasterPassword")?);
    Ok(Some(StatusPageSeo {
        id: row.try_get("id")?,
        title: status_page_public_name(page_title.as_deref(), name.as_deref()),
        description: row.try_get("pageDescription")?,
        default_language: non_empty(row.try_get("defaultLanguage")?),
        indexing_flag: row.try_get("enableSearchEngineIndexing")?,
        theme: row.try_get("theme")?,
        visual_theme: row.try_get("visualTheme")?,
        has_custom_code: [&header_html, &footer_html, &custom_java_script]
            .iter()
            .any(|code| code.as_deref().is_some_and(|code| !code.is_empty())),
        custom_code_classes: status_page_custom_code_classes(
            header_html.as_deref(),
            footer_html.as_deref(),
            custom_java_script.as_deref(),
        ),
        is_open_to_everyone,
    }))
}

/// `DashboardAPI.getSeoByIdOrDomain` of the row read, with an unknown visitor
/// (`PublicDashboardAccessPolicy.decide`): `None` for a dashboard that answers nobody.
fn dashboard_seo_of(row: &PgRow) -> Result<Option<DashboardSeo>, sqlx::Error> {
    let is_true = |column: &str| -> Result<bool, sqlx::Error> {
        Ok(row.try_get::<Option<bool>, _>(column)? == Some(true))
    };
    if is_true("isProjectBlocked")? || is_true("isArchived")? || !is_true("isPublicDashboard")? {
        return Ok(None);
    }
    let id: String = row.try_get("id")?;
    // An unknown visitor's address is outside every list (`getAddressRefusal`).
    if non_empty(row.try_get("ipWhitelist")?).is_some() {
        return Ok(Some(DashboardSeo {
            id,
            title: DEFAULT_PUBLIC_DASHBOARD_TITLE.to_string(),
            description: DEFAULT_PUBLIC_DASHBOARD_DESCRIPTION.to_string(),
            theme: None,
        }));
    }
    // Granted to everyone, or locked behind a sign-in or a password.
    let is_open_to_everyone = !is_true("requireSignIn")? && !is_true("enableMasterPassword")?;
    let theme: Option<String> = row.try_get("theme")?;
    let description = if is_open_to_everyone {
        non_empty(row.try_get("pageDescription")?).or(non_empty(row.try_get("description")?))
    } else {
        None
    };
    Ok(Some(DashboardSeo {
        id,
        title: non_empty(row.try_get("pageTitle")?)
            .or(non_empty(row.try_get("name")?))
            .unwrap_or_else(|| DEFAULT_PUBLIC_DASHBOARD_TITLE.to_string()),
        description: description
            .unwrap_or_else(|| DEFAULT_PUBLIC_DASHBOARD_DESCRIPTION.to_string()),
        theme: Some(public_page_theme_setting(theme.as_deref())),
    }))
}

/// The refusal a session that could not be read is answered with.
fn session_read_error(error: &DbError) -> SessionReadError {
    SessionReadError {
        status: StatusCode::from_u16(error.http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        message: error.to_string(),
    }
}

impl PgFrontendResolver {
    /// A resolver reading `pool`, reading sessions through `auth` - the server's
    /// `PgAuthResolver`, whose caches every route shares.
    pub fn new(pool: PgPool, auth: Arc<PgAuthResolver>, settings: PgFrontendSettings) -> Self {
        Self {
            domains: PgCustomDomainLookup::new(pool.clone()),
            pool,
            auth,
            settings,
            has_had_an_account: AtomicBool::new(false),
        }
    }

    /// The page an id or a domain names (`resolveStatusPageIdOrThrow`,
    /// `resolveDashboardIdOrThrow`): a domain - a name with a dot - on a verified
    /// domain, as it is asked for, else an id.
    async fn page_id_of(
        &self,
        kind: DomainKind,
        id_or_domain: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        if id_or_domain.contains('.') {
            return Ok(on_verified_domain(
                &self.domains.rows(kind, id_or_domain).await?,
            ));
        }
        Ok(is_uuid(id_or_domain).then(|| id_or_domain.to_string()))
    }

    /// `StatusPageAPI.getSeoByIdOrDomain`: `Ok(None)` where no page answers.
    async fn status_page_seo(
        &self,
        id_or_domain: &str,
    ) -> Result<Option<StatusPageSeo>, sqlx::Error> {
        let Some(id) = self
            .page_id_of(DomainKind::StatusPage, id_or_domain)
            .await?
        else {
            return Ok(None);
        };
        let row = sqlx::query(STATUS_PAGE_SEO)
            .bind(&id)
            .fetch_optional(&self.pool)
            .await?;
        match row {
            Some(row) => status_page_seo_of(&row),
            None => Ok(None),
        }
    }

    /// `DashboardAPI.getSeoByIdOrDomain`: `Ok(None)` where no dashboard answers.
    async fn dashboard_seo(&self, id_or_domain: &str) -> Result<Option<DashboardSeo>, sqlx::Error> {
        let Some(id) = self.page_id_of(DomainKind::Dashboard, id_or_domain).await? else {
            return Ok(None);
        };
        let row = sqlx::query(DASHBOARD_SEO)
            .bind(&id)
            .fetch_optional(&self.pool)
            .await?;
        match row {
            Some(row) => dashboard_seo_of(&row),
            None => Ok(None),
        }
    }

    /// `FormService.isProjectOnPlan`: always without billing; else a paid plan that includes
    /// forms (Growth and above). A plan that cannot be read is below plan.
    async fn is_project_on_plan(&self, project_id: &str) -> bool {
        if !self.settings.billing_enabled {
            return true;
        }
        match self.auth.get_current_plan(project_id).await {
            Ok(Some(plan)) => !plan.is_subscription_unpaid && plan.plan.satisfies(PlanType::Growth),
            Ok(None) => true,
            Err(error) => {
                tracing::warn!(%error, project_id, "Could not read a project's plan; its form is treated as below plan.");
                false
            }
        }
    }

    /// `FormService.getFormNameOnCustomDomain`, which never fails: `None` for any doubt.
    async fn form_name(
        &self,
        hostname: &str,
        client_ip: Option<&str>,
    ) -> Result<Option<String>, sqlx::Error> {
        let name = js_trim(hostname).to_lowercase();
        if !is_valid_domain(&name) {
            return Ok(None);
        }
        let Some(form_id) = on_verified_domain(&self.domains.rows(DomainKind::Form, &name).await?)
        else {
            return Ok(None);
        };
        let Some(form) = sqlx::query(FORM_OF_DOMAIN)
            .bind(&form_id)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        let project_id: String = form.try_get("projectId")?;
        if form.try_get::<Option<bool>, _>("isEnabled")? != Some(true)
            || !self.is_project_on_plan(&project_id).await
        {
            return Ok(None);
        }
        // `getFormIpAllowlistEntries`: one entry a line.
        let ip_whitelist: Option<String> = form.try_get("ipWhitelist")?;
        let entries: Vec<String> = ip_whitelist
            .unwrap_or_default()
            .split('\n')
            .map(|line| js_trim(line.strip_suffix('\r').unwrap_or(line)).to_string())
            .filter(|entry| !entry.is_empty())
            .collect();
        if !ou_domain_platform::ip_allowlist_allows(&entries, client_ip) {
            return Ok(None);
        }
        let form_name: Option<String> = form.try_get("name")?;
        let form_name = js_trim(form_name.as_deref().unwrap_or_default());
        Ok((!form_name.is_empty()).then(|| form_name.to_string()))
    }
}

#[async_trait]
impl FrontendDomainResolver for PgFrontendResolver {
    async fn resolve_custom_domain(&self, raw_host: &str) -> Option<CustomDomainKind> {
        let name = custom_domain_name(raw_host);
        if name.is_empty() {
            return None;
        }
        // A dashboard's domain opens its dashboard whether or not it is verified.
        match self.domains.rows(DomainKind::Dashboard, &name).await {
            Ok(rows) => {
                if let Some(row) = rows.first() {
                    let dashboard_id = row.page_id.to_string();
                    return Some(CustomDomainKind::DashboardDomain { dashboard_id });
                }
            }
            Err(error) => {
                tracing::error!(%error, "Error checking if domain is a dashboard domain.");
                return None;
            }
        }
        // `isFormDomain` never fails: a read that fails says no.
        if is_valid_domain(&name)
            && self
                .domains
                .rows(DomainKind::Form, &name)
                .await
                .is_ok_and(|rows| !rows.is_empty())
        {
            return Some(CustomDomainKind::FormDomain);
        }
        match self.domains.rows(DomainKind::StatusPage, &name).await {
            Ok(rows) => on_verified_domain(&rows)
                .map(|status_page_id| CustomDomainKind::StatusPage { status_page_id }),
            Err(error) => {
                tracing::debug!(%error, "The status page domain lookup failed.");
                None
            }
        }
    }

    async fn resolve_status_page(
        &self,
        id_or_host: &str,
        is_preview_path: bool,
    ) -> Option<StatusPageDocumentMeta> {
        let asked = id_or_host;
        if asked.is_empty() {
            return None;
        }
        let seo = match self.status_page_seo(asked).await {
            Ok(Some(seo)) => seo,
            Ok(None) => return Some(StatusPageDocumentMeta::not_found()),
            Err(error) => {
                tracing::error!(%error, "Error getting status page data.");
                return None;
            }
        };
        let id = if is_preview_path {
            asked.to_string()
        } else {
            seo.id
        };
        let host = (!is_preview_path).then(|| asked.to_string());
        let (lang, dir) = status_page_language_head(seo.default_language.as_deref());
        Some(StatusPageDocumentMeta {
            bootstrap: host
                .as_deref()
                .and_then(|host| StatusPageBootstrap::for_page(&id, host, seo.is_open_to_everyone)),
            id,
            title: non_empty(Some(seo.title))
                .unwrap_or_else(|| DEFAULT_STATUS_PAGE_TITLE.to_string()),
            description: non_empty(seo.description)
                .unwrap_or_else(|| DEFAULT_STATUS_PAGE_DESCRIPTION.to_string()),
            favicon_url: status_page_favicon_url(asked),
            allow_search_engine_indexing: is_search_engine_indexing_allowed(
                is_preview_path,
                seo.indexing_flag,
            ),
            theme: public_page_theme_setting(seo.theme.as_deref()).to_string(),
            visual_theme: status_page_style_setting(seo.visual_theme.as_deref()).to_string(),
            lang,
            dir: dir.to_string(),
            has_custom_code: seo.has_custom_code,
            custom_code_classes: seo.custom_code_classes,
            host,
            is_open_to_everyone: seo.is_open_to_everyone,
            is_archived_or_missing: false,
        })
    }

    async fn resolve_public_dashboard(
        &self,
        id_or_host: &str,
        is_preview_path: bool,
    ) -> Option<PublicDashboardDocumentMeta> {
        let asked = id_or_host;
        if asked.is_empty() {
            return None;
        }
        let seo = match self.dashboard_seo(asked).await {
            Ok(Some(seo)) => seo,
            Ok(None) => return Some(PublicDashboardDocumentMeta::not_found()),
            Err(error) => {
                tracing::error!(%error, "Error getting public dashboard data.");
                return None;
            }
        };
        Some(PublicDashboardDocumentMeta {
            id: if is_preview_path {
                asked.to_string()
            } else {
                seo.id
            },
            title: seo.title,
            description: seo.description,
            // `getDashboardThemeHead(null)` follows the device.
            theme: seo.theme.unwrap_or("system").to_string(),
            is_private_or_missing: false,
        })
    }

    async fn form_name_on_custom_domain(
        &self,
        hostname: &str,
        client_ip: Option<&str>,
    ) -> Option<String> {
        self.form_name(hostname, client_ip)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "Could not read the form of a custom domain.");
                None
            })
    }

    async fn can_serve_status_page_customizations(
        &self,
        raw_host: &str,
        status_page_id: &str,
    ) -> bool {
        let Some(host) = normalize_request_host(raw_host) else {
            return false;
        };
        if is_primary_status_page_host(&host, &self.settings.host) || !is_uuid(status_page_id) {
            return false;
        }
        // The page's own domain, its CNAME and its domain verified; a read that fails says no.
        let asked = status_page_id.to_ascii_lowercase();
        let rows = self.domains.rows(DomainKind::StatusPage, &host).await;
        rows.unwrap_or_default().iter().any(|row| {
            row.is_cname_verified && row.is_domain_verified && row.page_id.to_string() == asked
        })
    }

    async fn needs_first_account_setup(&self) -> bool {
        if self.settings.billing_enabled || self.has_had_an_account.load(Ordering::Relaxed) {
            return false;
        }
        match sqlx::query_scalar::<_, bool>(AWAITING_FIRST_ACCOUNT)
            .fetch_one(&self.pool)
            .await
        {
            Ok(true) => true,
            Ok(false) => {
                self.has_had_an_account.store(true, Ordering::Relaxed);
                false
            }
            Err(error) => {
                tracing::warn!(%error, "Could not tell whether this server has an account yet; showing the usual sign-in page.");
                false
            }
        }
    }

    async fn read_session(&self, headers: &HeaderMap) -> Result<RequestSession, SessionReadError> {
        let Some(token) = request_access_token(headers) else {
            return Ok(RequestSession::None);
        };
        let claims = match self.auth.resolve_user_session(token).await {
            Ok(claims) => claims,
            Err(DbError::NotAuthenticated(message)) if message == INVALID_TOKEN_MESSAGE => {
                return Ok(RequestSession::Invalid);
            }
            Err(error) => return Err(session_read_error(&error)),
        };
        // A blocked person's session is what their token says (`{ kind: "blocked" }`): the
        // server is not asked whether they are a master admin still. Whether they are blocked
        // was read with the session, and is kept with it.
        let is_blocked = self.auth.is_user_blocked(&claims.user_id).await;
        let is_master_admin = if matches!(is_blocked, Ok(true)) {
            let now_ms = chrono::Utc::now().timestamp_millis();
            decode_session_token(token, self.auth.signing_key(), now_ms)
                .map_or(claims.is_master_admin, |token| token.is_master_admin)
        } else {
            claims.is_master_admin
        };
        Ok(RequestSession::Signed { is_master_admin })
    }
}
