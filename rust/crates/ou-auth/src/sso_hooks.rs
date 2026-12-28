//! Anti-lockout guards and provider defaults for SSO/OIDC models (`#14488` Findings 1 & 11).
//!
//! Ports Node's:
//! - `SsoSignInWays.ts` / `SsoRequirementChanges.ts`
//! - `ProjectSsoProviderChanges.ts`
//! - `GlobalSsoProviderChanges.ts`
//! - `SamlProviderDefaults.ts` / `OidcProviderDefaults.ts` / `SsoProviderDefaults.ts`
//! - `IdentityProviderSignOutCheck.ts`
//! - `GlobalSsoProjectService` / `GlobalOidcProjectService` team ownership checks.

use crate::saml::is_usable_single_logout_url;
use crate::session_length::validate_session_length_settings;
use crate::sso_change_lock::{SsoChange, SsoChangeLock, SERVER_RULES};
use async_trait::async_trait;
use ou_db_pg::hooks::create_limit::CreateLimit;
use ou_db_pg::typed_values::stored_url;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, ModelHooks,
    OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use serde_json::{Map, Value};
use sqlx::pool::PoolConnection;
use sqlx::{AssertSqlSafe, PgConnection, PgExecutor, PgPool, Postgres, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Table names guarded by [`register_sso_model_hooks`].
pub const PROJECT_TABLE: &str = "Project";
/// Table name for `GlobalConfig`.
pub const GLOBAL_CONFIG_TABLE: &str = "GlobalConfig";
/// Table name for `ProjectSSO`.
pub const PROJECT_SSO_TABLE: &str = "ProjectSSO";
/// Table name for `ProjectOIDC`.
pub const PROJECT_OIDC_TABLE: &str = "ProjectOIDC";
/// Table name for `GlobalSSO`.
pub const GLOBAL_SSO_TABLE: &str = "GlobalSSO";
/// Table name for `GlobalOIDC`.
pub const GLOBAL_OIDC_TABLE: &str = "GlobalOIDC";
/// Table name for `GlobalSSOProject`.
pub const GLOBAL_SSO_PROJECT_TABLE: &str = "GlobalSSOProject";
/// Table name for `GlobalOIDCProject`.
pub const GLOBAL_OIDC_PROJECT_TABLE: &str = "GlobalOIDCProject";
/// Table name for `StatusPageSSO`.
pub const STATUS_PAGE_SSO_TABLE: &str = "StatusPageSSO";
/// Table name for `StatusPageOIDC`.
pub const STATUS_PAGE_OIDC_TABLE: &str = "StatusPageOIDC";

/// Default SAML signature method (`SamlProviderDefaults.ts`).
pub const DEFAULT_SAML_SIGNATURE_METHOD: &str = "RSA-SHA256";
/// Default SAML digest method (`SamlProviderDefaults.ts`).
pub const DEFAULT_SAML_DIGEST_METHOD: &str = "SHA256";
/// Default OIDC scopes (`OidcProviderDefaults.ts`).
pub const DEFAULT_OIDC_SCOPES: &str = "openid email profile";
/// Default OIDC email claim (`OidcProviderDefaults.ts`).
pub const DEFAULT_OIDC_EMAIL_CLAIM: &str = "email";
/// Default OIDC name claim (`OidcProviderDefaults.ts`).
pub const DEFAULT_OIDC_NAME_CLAIM: &str = "name";
/// OpenID Connect Discovery suffix (`OidcProviderDefaults.ts`).
pub const OIDC_WELL_KNOWN_SUFFIX: &str = "/.well-known/openid-configuration";

/// Exact refusal when turning on project `requireSsoForLogin` with no working provider.
pub const NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE: &str = "No SSO provider can sign people in to this project yet, so requiring SSO would lock everyone out of it, you included. Turn on an SSO provider for it and test it first.";

/// Exact refusal when `requireSsoWithSsoProviderId` cannot sign people in to the project.
pub const REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE: &str = "The SSO provider this project would require cannot sign people in to it: it is off, it was deleted, or it does not sign people in to this project. Turn it on first, or require another provider.";

/// Exact refusal when creating a project while the server requires SSO and no global provider reaches new projects.
pub const SERVER_REQUIRES_SSO_FOR_NEW_PROJECT_MESSAGE: &str = "This server requires SSO for everyone, and no SSO provider would sign people in to a new project, so you would be locked out of the project you create. Ask a server admin to turn on a global SSO provider that signs people in to every project, then try again.";

/// Exact refusal when disabling/deleting the last provider of a project requiring SSO.
pub const LAST_SSO_PROVIDER_MESSAGE: &str = "This project requires SSO, and this is the last SSO provider people can sign in to it with. Turn off Require SSO to Sign In first, so people can still sign in.";

/// Exact refusal when disabling/deleting the provider pinned by `requireSsoWithSsoProviderId`.
pub const REQUIRED_SSO_PROVIDER_MESSAGE: &str = "This project requires sign-in with this SSO provider. Turn off Require SSO to Sign In first, so people can still sign in.";

/// Exact refusal when disabling/deleting the last provider of a project under server-wide Require SSO.
pub const SERVER_LAST_SSO_PROVIDER_MESSAGE: &str = "This server requires SSO for everyone, and this is the last SSO provider people can sign in to this project with. Turn on another SSO provider first, so people can still sign in.";

/// Exact refusal when `signOutOfIdentityProvider` is enabled without a usable `singleLogoutURL`.
pub const NO_SINGLE_LOGOUT_URL_MESSAGE: &str = "This identity provider has no Sign Out URL, so OneUptime cannot sign people out of it. Enter the identity provider's single sign-out URL as the Sign Out URL, or leave Sign Out of the Identity Provider Too off.";

/// Exact refusal when an attachment references teams from another project.
pub const ATTACHMENT_TEAMS_PROJECT_MESSAGE: &str =
    "All selected teams must belong to the project this provider is attached to.";

/// Maximum number of stranded project names shown in a refusal message (`SsoSignInWays.ts`).
pub const STRANDED_PROJECTS_NAMED: usize = 3;

/// Global provider kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlobalProviderKind {
    /// `GlobalSSO`.
    Saml,
    /// `GlobalOIDC`.
    Oidc,
}

/// Project provider kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProjectProviderKind {
    /// `ProjectSSO`.
    Saml,
    /// `ProjectOIDC`.
    Oidc,
}

/// Reason a project would be stranded without SSO sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrandReason {
    /// Its pinned `requireSsoWithSsoProviderId` cannot sign people in to it.
    RequiredProvider,
    /// No enabled SSO provider reaches it.
    NoProvider,
}

/// A project that a proposed SSO configuration change would lock out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrandedProject {
    /// Project ID.
    pub project_id: Uuid,
    /// Project display name.
    pub name: String,
    /// Why it is stranded.
    pub reason: StrandReason,
    /// Whether the project itself has `requireSsoForLogin = true` (as opposed to only server-wide).
    pub requires_sso_itself: bool,
}

/// Summary of stranded projects for one strand reason.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StrandedProjectList {
    /// Up to [`STRANDED_PROJECTS_NAMED`] first stranded projects.
    pub first_projects: Vec<StrandedProject>,
    /// Total count of stranded projects for this reason.
    pub count: usize,
}

impl StrandedProjectList {
    fn push(&mut self, project: StrandedProject) {
        self.count += 1;
        if self.first_projects.len() < STRANDED_PROJECTS_NAMED {
            self.first_projects.push(project);
        }
    }
}

/// All projects stranded by a change, split by reason.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StrandedProjects {
    /// Projects whose pinned required provider would stop working.
    pub required_provider: StrandedProjectList,
    /// Projects left with zero SSO providers.
    pub no_provider: StrandedProjectList,
}

impl StrandedProjects {
    /// Total count of stranded projects across both reasons.
    pub fn total(&self) -> usize {
        self.required_provider.count + self.no_provider.count
    }

    fn push(&mut self, project: StrandedProject) {
        match project.reason {
            StrandReason::RequiredProvider => self.required_provider.push(project),
            StrandReason::NoProvider => self.no_provider.push(project),
        }
    }
}

/// Describes stranded projects in Node's exact phrasing (`describeStrandedProjects`).
pub fn describe_stranded_projects(list: &StrandedProjectList) -> String {
    let names: Vec<String> = list
        .first_projects
        .iter()
        .map(|p| format!("\"{}\"", p.name))
        .collect();
    if list.count <= 1 {
        return format!("the project {}", names.first().map_or("", String::as_str))
            .trim()
            .to_string();
    }
    if list.count == names.len() {
        return format!("the projects {}", join_with_and(&names));
    }
    format!(
        "{} projects ({} and {} more)",
        list.count,
        names.join(", "),
        list.count - names.len()
    )
}

fn join_with_and(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        n => format!("{} and {}", items[..n - 1].join(", "), items[n - 1]),
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

/// Formats Node's refusal when turning on server-wide `GlobalConfig.requireSsoForLogin`.
pub fn format_server_rule_refusal_message(stranded: &StrandedProjects) -> String {
    let mut sentences = Vec::new();
    if stranded.no_provider.count > 0 {
        let is_one = stranded.no_provider.count == 1;
        sentences.push(format!(
            "{} {} no SSO provider people can sign in with, so requiring SSO for everyone would lock {} members out. Turn on a global SSO provider, or an SSO provider in {}, first.",
            capitalize(&describe_stranded_projects(&stranded.no_provider)),
            if is_one { "has" } else { "have" },
            if is_one { "its" } else { "their" },
            if is_one { "that project" } else { "each of them" },
        ));
    }
    if stranded.required_provider.count > 0 {
        let is_one = stranded.required_provider.count == 1;
        sentences.push(format!(
            "{} {} sign-in with an SSO provider that cannot sign people in to {} - it is off, it was deleted, or it does not sign people in there - so requiring SSO for everyone would lock {} members out. Turn that provider on, or require another provider there, first.",
            capitalize(&describe_stranded_projects(&stranded.required_provider)),
            if is_one { "requires" } else { "require" },
            if is_one { "it" } else { "them" },
            if is_one { "its" } else { "their" },
        ));
    }
    sentences.join(" ")
}

/// Formats Node's refusal when disabling, deleting, restricting, or altering attachments of a global provider.
pub fn format_global_change_refusal_message(stranded: &StrandedProjects) -> String {
    let mut sentences = Vec::new();
    if stranded.required_provider.count > 0 {
        let is_one = stranded.required_provider.count == 1;
        sentences.push(format!(
            "{} {} sign-in with this SSO provider. Require another provider there, or turn off Require SSO to Sign In, first, so people can still sign in.",
            capitalize(&describe_stranded_projects(&stranded.required_provider)),
            if is_one { "requires" } else { "require" },
        ));
    }
    if stranded.no_provider.count > 0 {
        let projects = describe_stranded_projects(&stranded.no_provider);
        let is_one = stranded.no_provider.count == 1;
        let them = if is_one { "it" } else { "them" };
        if stranded
            .no_provider
            .first_projects
            .iter()
            .all(|p| p.requires_sso_itself)
        {
            sentences.push(format!(
                "This change would leave {projects} with no SSO provider people can sign in with, and {} SSO. Turn on another SSO provider for {them} first, or turn off Require SSO to Sign In there.",
                if is_one { "it requires" } else { "they require" },
            ));
        } else {
            sentences.push(format!(
                "This server requires SSO for everyone, and this change would leave {projects} with no SSO provider people can sign in with. Turn on another SSO provider for {them} first.",
            ));
        }
    }
    sentences.join(" ")
}

// ============================================================================
// Provider defaults & SAML sign-out URL validation (#14488 Finding 11)
// ============================================================================

fn is_blank_field(row: &PgRow, key: &str) -> bool {
    match row.get(key) {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        Some(Value::Object(map)) => map
            .get("value")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().is_empty()),
        _ => false,
    }
}

fn read_text_field(row: &PgRow, key: &str) -> Option<String> {
    match row.get(key) {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Some(Value::Object(map)) => map
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        _ => None,
    }
}

fn fill_sso_provider_description(row: &mut PgRow) {
    if is_blank_field(row, "description") {
        if let Some(name) = read_text_field(row, "name") {
            row.insert(
                "description".to_string(),
                Value::String(format!("Sign in with {name}")),
            );
        }
    }
}

/// Fills missing `signatureMethod`, `digestMethod`, and `description` on a SAML provider create row.
pub fn fill_saml_provider_defaults(row: &mut PgRow) {
    if is_blank_field(row, "signatureMethod") {
        row.insert(
            "signatureMethod".to_string(),
            Value::String(DEFAULT_SAML_SIGNATURE_METHOD.to_string()),
        );
    }
    if is_blank_field(row, "digestMethod") {
        row.insert(
            "digestMethod".to_string(),
            Value::String(DEFAULT_SAML_DIGEST_METHOD.to_string()),
        );
    }
    fill_sso_provider_description(row);
}

/// JavaScript's line terminators, which a regular expression's `.` does not match.
fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// An issuer pasted as its discovery document's address, as its issuer and that address, any
/// query kept and a fragment dropped (`splitOidcDiscoveryUrl`:
/// `^(.+?)\/\.well-known\/openid-configuration\/?(\?[^#]*)?(#.*)?$`, in any case, of the trimmed
/// text). `None` for anything else, and for an issuer that would be nothing but slashes.
pub fn split_oidc_discovery_url(value: &str) -> Option<(String, String)> {
    let text = crate::account_links::js_trim(value);
    let lower = text.to_ascii_lowercase();
    // `.+?` takes at least the first character.
    let mut from = text.chars().next().map_or(1, char::len_utf8);
    while let Some(found) = lower
        .get(from..)
        .and_then(|rest| rest.find(OIDC_WELL_KNOWN_SUFFIX))
    {
        let at = from + found;
        from = at + 1;
        let issuer = &text[..at];
        if issuer.chars().any(is_line_terminator) {
            return None;
        }
        let rest = &text[at + OIDC_WELL_KNOWN_SUFFIX.len()..];
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        let (query, fragment) = match rest.find('#') {
            Some(hash) => rest.split_at(hash),
            None => (rest, ""),
        };
        let query_ok = query.is_empty() || query.starts_with('?');
        if !query_ok || fragment.chars().any(is_line_terminator) {
            continue;
        }
        let base = issuer.trim_end_matches('/');
        if base.is_empty() {
            return None;
        }
        return Some((
            issuer.to_string(),
            format!("{base}{OIDC_WELL_KNOWN_SUFFIX}{query}"),
        ));
    }
    None
}

/// The address of an issuer's discovery document (`getOidcDiscoveryUrl`).
pub fn oidc_discovery_url(issuer: &str) -> String {
    if let Some((_, discovery)) = split_oidc_discovery_url(issuer) {
        return discovery;
    }
    let trimmed = crate::account_links::js_trim(issuer);
    if trimmed.is_empty() {
        return String::new();
    }
    format!("{}{OIDC_WELL_KNOWN_SUFFIX}", trimmed.trim_end_matches('/'))
}

/// Whether an issuer is written as an http(s) URL (`isOidcIssuerUrl`: `^https?:\/\/\S+`, in any
/// case).
fn is_oidc_issuer_url(value: &str) -> bool {
    let text = crate::account_links::js_trim(value);
    let lower = text.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    rest.and_then(|rest| rest.chars().next())
        .is_some_and(|c| !is_js_space(c))
}

/// JavaScript's white space and line terminators, as a regular expression's `\s` reads them.
fn is_js_space(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// Fills an OIDC provider's defaults as it is made (`fillOidcProviderDefaults`): an issuer pasted
/// as its discovery document's address is taken apart, an issuer is kept trimmed, a discovery
/// URL left out is the issuer's own when the issuer is an http(s) URL, and the scopes, the claim
/// names and the description each have theirs.
pub fn fill_oidc_provider_defaults(row: &mut PgRow) {
    if let Some(Value::String(issuer)) = row.get("issuerURL").cloned() {
        let split = split_oidc_discovery_url(&issuer);
        let kept = match &split {
            Some((issuer, _)) => issuer.clone(),
            None => crate::account_links::js_trim(&issuer).to_string(),
        };
        row.insert("issuerURL".to_string(), Value::String(kept));
        if let Some((_, discovery)) = split.filter(|_| is_blank_field(row, "discoveryURL")) {
            row.insert("discoveryURL".to_string(), Value::String(discovery));
        }
    }
    let issuer = row
        .get("issuerURL")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if is_blank_field(row, "discoveryURL") && is_oidc_issuer_url(&issuer) {
        row.insert(
            "discoveryURL".to_string(),
            Value::String(oidc_discovery_url(&issuer)),
        );
    }
    if is_blank_field(row, "scopes") {
        row.insert(
            "scopes".to_string(),
            Value::String(DEFAULT_OIDC_SCOPES.to_string()),
        );
    }
    if is_blank_field(row, "emailClaimName") {
        row.insert(
            "emailClaimName".to_string(),
            Value::String(DEFAULT_OIDC_EMAIL_CLAIM.to_string()),
        );
    }
    if is_blank_field(row, "nameClaimName") {
        row.insert(
            "nameClaimName".to_string(),
            Value::String(DEFAULT_OIDC_NAME_CLAIM.to_string()),
        );
    }
    fill_sso_provider_description(row);
}

/// Validates `signOutOfIdentityProvider` requires a usable `singleLogoutURL` on SAML providers.
pub fn validate_saml_sign_out_on_create(row: &PgRow) -> Result<(), DbError> {
    if row
        .get("signOutOfIdentityProvider")
        .and_then(Value::as_bool)
        != Some(true)
    {
        return Ok(());
    }
    let url = read_text_field(row, "singleLogoutURL").unwrap_or_default();
    if !is_usable_single_logout_url(&url) {
        return Err(DbError::BadData(NO_SINGLE_LOGOUT_URL_MESSAGE.to_string()));
    }
    Ok(())
}

// ============================================================================
// Database snapshot & simulation for anti-lockout checks (#14488 Finding 1)
// ============================================================================

#[derive(Debug, Clone)]
struct ProjectRow {
    id: Uuid,
    name: String,
    require_sso_for_login: bool,
    required_provider_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
struct GlobalProviderRow {
    id: Uuid,
    kind: GlobalProviderKind,
    is_enabled: bool,
    restrict_to_attached: bool,
}

#[derive(Debug, Clone)]
struct AttachmentRow {
    id: Uuid,
    provider_id: Uuid,
    kind: GlobalProviderKind,
    project_id: Uuid,
    is_enabled: bool,
}

#[derive(Debug, Clone)]
struct SsoWorld {
    server_requires_sso: bool,
    projects: Vec<ProjectRow>,
    /// Enabled project-scoped SAML/OIDC providers: `(provider_id, project_id)`.
    project_providers: Vec<(Uuid, ProjectProviderKind, Uuid)>,
    global_providers: Vec<GlobalProviderRow>,
    attachments: Vec<AttachmentRow>,
}

/// Whether the server requires single sign-on of everybody.
async fn read_server_rule(executor: impl PgExecutor<'_>) -> Result<bool, DbError> {
    let is_required: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("requireSsoForLogin", false)
           FROM "GlobalConfig"
           WHERE "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 1"#,
    )
    .fetch_optional(executor)
    .await
    .map_err(|e| DbError::Database(format!("Failed reading GlobalConfig SSO setting: {e}")))?;
    Ok(is_required.unwrap_or(false))
}

/// A connection to read the rules with.
async fn connect(pool: &PgPool) -> Result<PoolConnection<Postgres>, DbError> {
    pool.acquire()
        .await
        .map_err(|e| DbError::Database(format!("Failed reading the SSO rules: {e}")))
}

impl SsoWorld {
    /// What every project of the server is judged by.
    async fn load(pool: &PgPool) -> Result<Self, DbError> {
        let mut connection = connect(pool).await?;
        let mut world = Self::load_for_new_project(&mut connection).await?;

        let proj_rows = sqlx::query(
            r#"SELECT _id, COALESCE(name, '') AS name,
                      COALESCE("requireSsoForLogin", false) AS require_sso,
                      "requireSsoWithSsoProviderId"
               FROM "Project"
               WHERE "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, _id ASC"#,
        )
        .fetch_all(&mut *connection)
        .await
        .map_err(|e| DbError::Database(format!("Failed reading projects for SSO check: {e}")))?;
        world.projects = proj_rows
            .into_iter()
            .map(|r| {
                let col_err = |col: &'static str| {
                    move |e: sqlx::Error| {
                        DbError::Database(format!(
                            "Failed reading Project.{col} for SSO check: {e}"
                        ))
                    }
                };
                Ok(ProjectRow {
                    id: r.try_get("_id").map_err(col_err("_id"))?,
                    name: r.try_get("name").map_err(col_err("name"))?,
                    require_sso_for_login: r
                        .try_get("require_sso")
                        .map_err(col_err("requireSsoForLogin"))?,
                    required_provider_id: r
                        .try_get("requireSsoWithSsoProviderId")
                        .map_err(col_err("requireSsoWithSsoProviderId"))?,
                })
            })
            .collect::<Result<Vec<_>, DbError>>()?;

        for (table, kind) in [
            (PROJECT_SSO_TABLE, ProjectProviderKind::Saml),
            (PROJECT_OIDC_TABLE, ProjectProviderKind::Oidc),
        ] {
            let sql = format!(
                r#"SELECT _id, "projectId" FROM "{table}"
                   WHERE COALESCE("isEnabled", false) = true AND "deletedAt" IS NULL"#
            );
            let rows = sqlx::query(AssertSqlSafe(sql))
                .fetch_all(&mut *connection)
                .await
                .map_err(|e| {
                    DbError::Database(format!("Failed reading {table} for SSO check: {e}"))
                })?;
            for r in rows {
                let id: Uuid = r.try_get("_id").map_err(|e| {
                    DbError::Database(format!("Failed reading {table}._id for SSO check: {e}"))
                })?;
                let project_id: Uuid = r.try_get("projectId").map_err(|e| {
                    DbError::Database(format!(
                        "Failed reading {table}.projectId for SSO check: {e}"
                    ))
                })?;
                world.project_providers.push((id, kind, project_id));
            }
        }
        Ok(world)
    }

    /// What a project that is being created is judged by: it has no provider of its own yet, so
    /// only the server's can sign people in to it.
    async fn load_for_new_project(connection: &mut PgConnection) -> Result<Self, DbError> {
        let server_requires_sso = read_server_rule(&mut *connection).await?;

        let mut global_providers = Vec::new();
        for (table, kind) in [
            (GLOBAL_SSO_TABLE, GlobalProviderKind::Saml),
            (GLOBAL_OIDC_TABLE, GlobalProviderKind::Oidc),
        ] {
            let sql = format!(
                r#"SELECT _id,
                          COALESCE("isEnabled", false) AS is_enabled,
                          COALESCE("restrictToAttachedProjects", false) AS restrict_to_attached
                   FROM "{table}"
                   WHERE "deletedAt" IS NULL"#
            );
            let rows = sqlx::query(AssertSqlSafe(sql))
                .fetch_all(&mut *connection)
                .await
                .map_err(|e| {
                    DbError::Database(format!("Failed reading {table} for SSO check: {e}"))
                })?;
            for r in rows {
                let col_err = |col: &'static str| {
                    move |e: sqlx::Error| {
                        DbError::Database(format!(
                            "Failed reading {table}.{col} for SSO check: {e}"
                        ))
                    }
                };
                global_providers.push(GlobalProviderRow {
                    id: r.try_get("_id").map_err(col_err("_id"))?,
                    kind,
                    is_enabled: r.try_get("is_enabled").map_err(col_err("isEnabled"))?,
                    restrict_to_attached: r
                        .try_get("restrict_to_attached")
                        .map_err(col_err("restrictToAttachedProjects"))?,
                });
            }
        }

        let mut attachments = Vec::new();
        for (table, fk, kind) in [
            (
                GLOBAL_SSO_PROJECT_TABLE,
                "globalSsoId",
                GlobalProviderKind::Saml,
            ),
            (
                GLOBAL_OIDC_PROJECT_TABLE,
                "globalOidcId",
                GlobalProviderKind::Oidc,
            ),
        ] {
            let sql = format!(
                r#"SELECT _id, "{fk}" AS provider_id, "projectId",
                          COALESCE("isEnabled", true) AS is_enabled
                   FROM "{table}"
                   WHERE "deletedAt" IS NULL"#
            );
            let rows = sqlx::query(AssertSqlSafe(sql))
                .fetch_all(&mut *connection)
                .await
                .map_err(|e| {
                    DbError::Database(format!("Failed reading {table} for SSO check: {e}"))
                })?;
            for r in rows {
                let col_err = |col: &'static str| {
                    move |e: sqlx::Error| {
                        DbError::Database(format!(
                            "Failed reading {table}.{col} for SSO check: {e}"
                        ))
                    }
                };
                attachments.push(AttachmentRow {
                    id: r.try_get("_id").map_err(col_err("_id"))?,
                    provider_id: r.try_get("provider_id").map_err(col_err(fk))?,
                    kind,
                    project_id: r.try_get("projectId").map_err(col_err("projectId"))?,
                    is_enabled: r.try_get("is_enabled").map_err(col_err("isEnabled"))?,
                });
            }
        }

        Ok(Self {
            server_requires_sso,
            projects: Vec::new(),
            project_providers: Vec::new(),
            global_providers,
            attachments,
        })
    }

    /// Computes whether a global provider reaches `project_id` under Node's `SsoSignInWays` rule:
    /// - must be enabled;
    /// - if `restrict_to_attached == false`, reaches every project;
    /// - if `restrict_to_attached == true` and it has zero non-deleted attachments, reaches every project;
    /// - if `restrict_to_attached == true` and it has at least one attachment, reaches only projects
    ///   with an enabled attachment.
    fn global_provider_reaches(&self, gp: &GlobalProviderRow, project_id: Uuid) -> bool {
        if !gp.is_enabled {
            return false;
        }
        if !gp.restrict_to_attached {
            return true;
        }
        let mut has_any_attachment = false;
        let mut reaches_project = false;
        for att in &self.attachments {
            if att.provider_id == gp.id && att.kind == gp.kind {
                has_any_attachment = true;
                if att.is_enabled && att.project_id == project_id {
                    reaches_project = true;
                }
            }
        }
        !has_any_attachment || reaches_project
    }

    /// The enabled global providers that sign people in to a project as soon as it is created.
    fn ways_into_new_project(&self) -> HashSet<Uuid> {
        let is_attached = |gp: &GlobalProviderRow| {
            self.attachments
                .iter()
                .any(|att| att.provider_id == gp.id && att.kind == gp.kind)
        };
        self.global_providers
            .iter()
            .filter(|gp| gp.is_enabled && (!gp.restrict_to_attached || !is_attached(gp)))
            .map(|gp| gp.id)
            .collect()
    }

    /// Returns all enabled provider IDs that currently reach `project_id`.
    fn ways_into_project(&self, project_id: Uuid) -> HashSet<Uuid> {
        let mut ways = HashSet::new();
        for (pid, _kind, proj_id) in &self.project_providers {
            if *proj_id == project_id {
                ways.insert(*pid);
            }
        }
        for gp in &self.global_providers {
            if self.global_provider_reaches(gp, project_id) {
                ways.insert(gp.id);
            }
        }
        ways
    }

    fn strand_reason_for_project(&self, proj: &ProjectRow) -> Option<StrandReason> {
        let requires = proj.require_sso_for_login || self.server_requires_sso;
        if !requires {
            return None;
        }
        let ways = self.ways_into_project(proj.id);
        if let Some(required_id) = proj.required_provider_id {
            if !ways.contains(&required_id) {
                return Some(StrandReason::RequiredProvider);
            }
            return None;
        }
        if ways.is_empty() {
            return Some(StrandReason::NoProvider);
        }
        None
    }

    /// Projects newly stranded in `after` that were NOT already stranded in `self`
    /// (for subtractive changes: turning off/deleting/restricting providers or attachments).
    fn newly_stranded_projects(&self, after: &SsoWorld) -> StrandedProjects {
        let before_by_id: HashMap<Uuid, &ProjectRow> =
            self.projects.iter().map(|p| (p.id, p)).collect();
        let mut stranded = StrandedProjects::default();
        for proj in &after.projects {
            let Some(reason) = after.strand_reason_for_project(proj) else {
                continue;
            };
            // Do not blame this change for a project that was already broken beforehand.
            if let Some(before_proj) = before_by_id.get(&proj.id) {
                if self.strand_reason_for_project(before_proj).is_some() {
                    continue;
                }
            }
            stranded.push(StrandedProject {
                project_id: proj.id,
                name: proj.name.clone(),
                reason,
                requires_sso_itself: proj.require_sso_for_login,
            });
        }
        stranded
    }
}

/// What a project that is being created asks of single sign-on
/// (`SsoRequirementChanges.beforeProjectCreate`).
#[derive(Debug)]
struct NewProjectRule {
    lock: SsoChangeLock,
    /// It requires single sign-on itself, whatever the server does.
    requires_sso: bool,
    /// With this provider.
    required_provider_id: Option<Uuid>,
}

impl NewProjectRule {
    /// None for a project a server admin creates that asks nothing of single sign-on itself: the
    /// server's rule does not hold them.
    fn of(create_by: &CreateBy, lock: SsoChangeLock) -> Option<Self> {
        let CreateBy { data, props, .. } = create_by;
        let requires_sso = data.get("requireSsoForLogin").and_then(Value::as_bool) == Some(true);
        let required_provider_id = data
            .get("requireSsoWithSsoProviderId")
            .and_then(extract_uuid_value);
        let is_held_to_server_rule = !props.is_root && !props.is_master_admin;
        let is_held = requires_sso || required_provider_id.is_some() || is_held_to_server_rule;
        is_held.then_some(Self {
            lock,
            requires_sso,
            required_provider_id,
        })
    }

    /// Holds `create_by` to it: refused now when nobody could sign in to the project, before
    /// anything is prepared for it, and asked again with its `INSERT`, when the server's rules
    /// can no longer change meanwhile. A server that starts to require single sign-on at that
    /// moment is seen by the project, or sees it.
    async fn hold(self, pool: &PgPool, create_by: &mut CreateBy) -> Result<(), DbError> {
        let mut connection = connect(pool).await?;
        self.check(&mut connection).await?;
        create_by.limits.push(Arc::new(self));
        Ok(())
    }
}

#[async_trait]
impl CreateLimit for NewProjectRule {
    fn lock_key(&self) -> &str {
        SERVER_RULES
    }

    /// New projects share it, so they do not wait for each other.
    async fn lock(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        self.lock.hold_for_new_project(connection).await
    }

    async fn check(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        // No provider is read for a project that nothing requires single sign-on of.
        if !self.requires_sso && !read_server_rule(&mut *connection).await? {
            return Ok(());
        }
        let world = SsoWorld::load_for_new_project(connection).await?;
        let ways = world.ways_into_new_project();
        let refusal = match self.required_provider_id {
            Some(required_id) if ways.contains(&required_id) => return Ok(()),
            Some(_) => REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE,
            None if !ways.is_empty() => return Ok(()),
            None if self.requires_sso => NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE,
            None => SERVER_REQUIRES_SSO_FOR_NEW_PROJECT_MESSAGE,
        };
        Err(DbError::BadData(refusal.to_string()))
    }
}

/// Checks whether setting `require_sso` / `required_provider_id` on `project_id` is safe.
pub async fn assert_project_sso_requirement_valid(
    pool: &PgPool,
    project_id: Uuid,
    require_sso: bool,
    required_provider_id: Option<Uuid>,
) -> Result<(), DbError> {
    if !require_sso {
        return Ok(());
    }
    let world = SsoWorld::load(pool).await?;
    let ways = world.ways_into_project(project_id);
    if let Some(required_id) = required_provider_id {
        if !ways.contains(&required_id) {
            return Err(DbError::BadData(
                REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE.to_string(),
            ));
        }
        return Ok(());
    }
    if ways.is_empty() {
        return Err(DbError::BadData(
            NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Checks whether turning on server-wide `GlobalConfig.requireSsoForLogin` would lock out any project.
pub async fn assert_server_require_sso_valid(pool: &PgPool) -> Result<(), DbError> {
    let world = SsoWorld::load(pool).await?;
    let mut after = world.clone();
    after.server_requires_sso = true;
    let mut stranded = StrandedProjects::default();
    for proj in &after.projects {
        if let Some(reason) = after.strand_reason_for_project(proj) {
            stranded.push(StrandedProject {
                project_id: proj.id,
                name: proj.name.clone(),
                reason,
                requires_sso_itself: proj.require_sso_for_login,
            });
        }
    }
    if stranded.total() > 0 {
        return Err(DbError::BadData(format_server_rule_refusal_message(
            &stranded,
        )));
    }
    Ok(())
}

fn extract_uuid_value(val: &Value) -> Option<Uuid> {
    match val {
        Value::String(s) => Uuid::parse_str(s.trim()).ok(),
        Value::Object(map) => map
            .get("_id")
            .or_else(|| map.get("id"))
            .or_else(|| map.get("value"))
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok()),
        _ => None,
    }
}

fn extract_team_ids(val: &Value) -> Vec<Uuid> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter().filter_map(extract_uuid_value).collect()
}

async fn validate_attachment_teams_belong_to_project(
    pool: &PgPool,
    project_id: Uuid,
    team_ids: &[Uuid],
) -> Result<(), DbError> {
    if team_ids.is_empty() {
        return Ok(());
    }
    let valid_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT _id FROM "Team"
           WHERE "projectId" = $1 AND _id = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(team_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(format!("Failed validating attachment teams: {e}")))?;
    let valid_set: HashSet<Uuid> = valid_ids.into_iter().collect();
    if team_ids.iter().any(|id| !valid_set.contains(id)) {
        return Err(DbError::BadData(
            ATTACHMENT_TEAMS_PROJECT_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

fn select_columns(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

/// These columns of the rows `update_by` writes. It is held to them from here on, so that it
/// writes none that was not judged.
async fn rows_to_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    columns: &[&str],
) -> Result<Vec<PgRow>, DbError> {
    let select = select_columns(columns);
    ctx.service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await
}

/// The same of the rows `delete_by` deletes.
async fn rows_to_delete(
    ctx: HookContext<'_>,
    delete_by: &mut DeleteBy,
    columns: &[&str],
) -> Result<Vec<PgRow>, DbError> {
    let select = select_columns(columns);
    ctx.service
        .find_rows_and_hold_delete_to_them(ctx.table, delete_by, &select)
        .await
}

/// The ids in `column` of `rows`.
fn ids_in(rows: &[PgRow], column: &str) -> HashSet<Uuid> {
    rows.iter()
        .filter_map(|row| row.get(column).and_then(extract_uuid_value))
        .collect()
}

// ============================================================================
// ModelHooks implementations
// ============================================================================

/// Layered hook on `Project` preventing creation/updates that would lock out SSO users.
#[derive(Debug)]
pub struct ProjectSsoLockoutHooks {
    lock: SsoChangeLock,
}

#[async_trait]
impl ModelHooks for ProjectSsoLockoutHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let rule = NewProjectRule::of(&create_by, self.lock.clone());
        if let (Some(rule), Some(pool)) = (rule, ctx.service.primary_pool()) {
            rule.hold(pool, &mut create_by).await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let new_require_opt = update_by
            .data
            .get("requireSsoForLogin")
            .and_then(Value::as_bool);
        let new_provider_opt = update_by
            .data
            .get("requireSsoWithSsoProviderId")
            .map(extract_uuid_value);
        // Asking for less locks nobody out.
        if new_require_opt != Some(true) && new_provider_opt.flatten().is_none() {
            return Ok(OnUpdate::new(update_by));
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnUpdate::new(update_by));
        };
        let rows = rows_to_update(ctx, &mut update_by, &["_id"]).await?;
        if rows.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let ids = ids_in(&rows, "_id");
        let held = self.lock.hold(pool, SsoChange::Projects(&ids)).await?;
        let world = SsoWorld::load(pool).await?;
        for pid in ids {
            let Some(proj) = world.projects.iter().find(|p| p.id == pid) else {
                continue;
            };
            let effective_require = new_require_opt.unwrap_or(proj.require_sso_for_login);
            let effective_provider = new_provider_opt.unwrap_or(proj.required_provider_id);
            let requires_sso = effective_require || world.server_requires_sso;
            if !requires_sso {
                continue;
            }
            let ways = world.ways_into_project(pid);
            if let Some(req_id) = effective_provider {
                if !ways.contains(&req_id) {
                    return Err(DbError::BadData(
                        REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE.to_string(),
                    ));
                }
            } else if ways.is_empty() {
                return Err(DbError::BadData(
                    NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE.to_string(),
                ));
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(held),
        ))
    }
}

/// Layered hook on `GlobalConfig` preventing turning on server-wide `requireSsoForLogin` when any project lacks SSO.
#[derive(Debug)]
pub struct GlobalConfigSsoLockoutHooks {
    lock: SsoChangeLock,
}

#[async_trait]
impl ModelHooks for GlobalConfigSsoLockoutHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Err(problem) = validate_session_length_settings(&create_by.data) {
            return Err(DbError::BadData(problem.to_string()));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Err(problem) = validate_session_length_settings(&update_by.data) {
            return Err(DbError::BadData(problem.to_string()));
        }
        if update_by
            .data
            .get("requireSsoForLogin")
            .and_then(Value::as_bool)
            != Some(true)
        {
            return Ok(OnUpdate::new(update_by));
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnUpdate::new(update_by));
        };
        let held = self.lock.hold(pool, SsoChange::Server).await?;
        assert_server_require_sso_valid(pool).await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(held),
        ))
    }
}

/// Hooks for `ProjectSSO` and `ProjectOIDC`: defaults, SAML sign-out URL validation, and anti-lockout guards.
#[derive(Debug)]
pub struct ProjectSsoProviderHooks {
    kind: ProjectProviderKind,
    lock: SsoChangeLock,
}

impl ProjectSsoProviderHooks {
    async fn check_removing_providers(
        &self,
        pool: &PgPool,
        removing_ids: &HashSet<Uuid>,
    ) -> Result<(), DbError> {
        let world = SsoWorld::load(pool).await?;
        let mut after = world.clone();
        after
            .project_providers
            .retain(|(id, kind, _)| !(*kind == self.kind && removing_ids.contains(id)));

        let mut affected_projects = Vec::new();
        for (id, kind, proj_id) in &world.project_providers {
            if *kind == self.kind && removing_ids.contains(id) {
                affected_projects.push((*id, *proj_id));
            }
        }
        for (removed_id, proj_id) in affected_projects {
            let Some(proj) = world.projects.iter().find(|p| p.id == proj_id) else {
                continue;
            };
            if world.strand_reason_for_project(proj).is_some() {
                continue;
            }
            if let Some(reason) = after.strand_reason_for_project(proj) {
                return Err(DbError::BadData(match reason {
                    StrandReason::RequiredProvider
                        if proj.required_provider_id == Some(removed_id) =>
                    {
                        REQUIRED_SSO_PROVIDER_MESSAGE.to_string()
                    }
                    StrandReason::RequiredProvider => REQUIRED_SSO_PROVIDER_MESSAGE.to_string(),
                    StrandReason::NoProvider if proj.require_sso_for_login => {
                        LAST_SSO_PROVIDER_MESSAGE.to_string()
                    }
                    StrandReason::NoProvider => SERVER_LAST_SSO_PROVIDER_MESSAGE.to_string(),
                }));
            }
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for ProjectSsoProviderHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        match self.kind {
            ProjectProviderKind::Saml => {
                fill_saml_provider_defaults(&mut create_by.data);
                validate_saml_sign_out_on_create(&create_by.data)?;
            }
            ProjectProviderKind::Oidc => {
                fill_oidc_provider_defaults(&mut create_by.data);
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let turns_off = update_by.data.get("isEnabled").and_then(Value::as_bool) == Some(false);
        let turns_on_sign_out = update_by
            .data
            .get("signOutOfIdentityProvider")
            .and_then(Value::as_bool)
            == Some(true);
        let turns_off_sign_out = update_by
            .data
            .get("signOutOfIdentityProvider")
            .and_then(Value::as_bool)
            == Some(false);
        let moves_slo_url = update_by.data.contains_key("singleLogoutURL");
        let check_sign_out = self.kind == ProjectProviderKind::Saml
            && !turns_off_sign_out
            && (turns_on_sign_out || moves_slo_url);

        if !turns_off && !check_sign_out {
            return Ok(OnUpdate::new(update_by));
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnUpdate::new(update_by));
        };
        let rows = rows_to_update(ctx, &mut update_by, &["_id", "projectId"]).await?;
        if rows.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let ids = ids_in(&rows, "_id");
        let projects = ids_in(&rows, "projectId");
        let held = self.lock.hold(pool, SsoChange::Projects(&projects)).await?;

        if check_sign_out {
            let id_vec: Vec<Uuid> = ids.iter().copied().collect();
            let rows = sqlx::query(
                r#"SELECT _id, COALESCE("signOutOfIdentityProvider", false) AS sign_out,
                          "singleLogoutURL"
                   FROM "ProjectSSO"
                   WHERE _id = ANY($1) AND "deletedAt" IS NULL"#,
            )
            .bind(&id_vec)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DbError::Database(format!("Failed reading ProjectSSO for sign-out check: {e}"))
            })?;
            for row in rows {
                let was_on: bool = row.try_get("sign_out").map_err(|e| {
                    DbError::Database(format!(
                        "Failed reading ProjectSSO.signOutOfIdentityProvider for sign-out check: {e}"
                    ))
                })?;
                if !turns_on_sign_out && !was_on {
                    continue;
                }
                let effective_url = if moves_slo_url {
                    read_text_field(&update_by.data, "singleLogoutURL").unwrap_or_default()
                } else {
                    let existing: Option<&str> = row.try_get("singleLogoutURL").map_err(|e| {
                        DbError::Database(format!(
                            "Failed reading ProjectSSO.singleLogoutURL for sign-out check: {e}"
                        ))
                    })?;
                    stored_url(existing.unwrap_or_default())
                };
                if !is_usable_single_logout_url(&effective_url) {
                    return Err(DbError::BadData(NO_SINGLE_LOGOUT_URL_MESSAGE.to_string()));
                }
            }
        }

        if turns_off {
            self.check_removing_providers(pool, &ids).await?;
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(held),
        ))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnDelete::new(delete_by));
        };
        let rows = rows_to_delete(ctx, &mut delete_by, &["_id", "projectId"]).await?;
        if rows.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }
        let projects = ids_in(&rows, "projectId");
        let held = self.lock.hold(pool, SsoChange::Projects(&projects)).await?;
        self.check_removing_providers(pool, &ids_in(&rows, "_id"))
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(held),
        ))
    }
}

/// Hooks for `GlobalSSO` and `GlobalOIDC`: defaults, SAML sign-out URL validation, and anti-lockout guards.
#[derive(Debug)]
pub struct GlobalSsoProviderHooks {
    kind: GlobalProviderKind,
    lock: SsoChangeLock,
}

#[async_trait]
impl ModelHooks for GlobalSsoProviderHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        match self.kind {
            GlobalProviderKind::Saml => {
                fill_saml_provider_defaults(&mut create_by.data);
                validate_saml_sign_out_on_create(&create_by.data)?;
            }
            GlobalProviderKind::Oidc => {
                fill_oidc_provider_defaults(&mut create_by.data);
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let turns_off = update_by.data.get("isEnabled").and_then(Value::as_bool) == Some(false);
        let restricts = update_by
            .data
            .get("restrictToAttachedProjects")
            .and_then(Value::as_bool)
            == Some(true);
        let turns_on_sign_out = update_by
            .data
            .get("signOutOfIdentityProvider")
            .and_then(Value::as_bool)
            == Some(true);
        let turns_off_sign_out = update_by
            .data
            .get("signOutOfIdentityProvider")
            .and_then(Value::as_bool)
            == Some(false);
        let moves_slo_url = update_by.data.contains_key("singleLogoutURL");
        let check_sign_out = self.kind == GlobalProviderKind::Saml
            && !turns_off_sign_out
            && (turns_on_sign_out || moves_slo_url);

        if !turns_off && !restricts && !check_sign_out {
            return Ok(OnUpdate::new(update_by));
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnUpdate::new(update_by));
        };
        let rows = rows_to_update(ctx, &mut update_by, &["_id"]).await?;
        if rows.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let ids = ids_in(&rows, "_id");
        let held = self.lock.hold(pool, SsoChange::Server).await?;

        if check_sign_out {
            let id_vec: Vec<Uuid> = ids.iter().copied().collect();
            let rows = sqlx::query(
                r#"SELECT _id, COALESCE("signOutOfIdentityProvider", false) AS sign_out,
                          "singleLogoutURL"
                   FROM "GlobalSSO"
                   WHERE _id = ANY($1) AND "deletedAt" IS NULL"#,
            )
            .bind(&id_vec)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DbError::Database(format!("Failed reading GlobalSSO for sign-out check: {e}"))
            })?;
            for row in rows {
                let was_on: bool = row.try_get("sign_out").map_err(|e| {
                    DbError::Database(format!(
                        "Failed reading GlobalSSO.signOutOfIdentityProvider for sign-out check: {e}"
                    ))
                })?;
                if !turns_on_sign_out && !was_on {
                    continue;
                }
                let effective_url = if moves_slo_url {
                    read_text_field(&update_by.data, "singleLogoutURL").unwrap_or_default()
                } else {
                    let existing: Option<&str> = row.try_get("singleLogoutURL").map_err(|e| {
                        DbError::Database(format!(
                            "Failed reading GlobalSSO.singleLogoutURL for sign-out check: {e}"
                        ))
                    })?;
                    stored_url(existing.unwrap_or_default())
                };
                if !is_usable_single_logout_url(&effective_url) {
                    return Err(DbError::BadData(NO_SINGLE_LOGOUT_URL_MESSAGE.to_string()));
                }
            }
        }

        if turns_off || restricts {
            let world = SsoWorld::load(pool).await?;
            let mut after = world.clone();
            for gp in &mut after.global_providers {
                if gp.kind == self.kind && ids.contains(&gp.id) {
                    if turns_off {
                        gp.is_enabled = false;
                    }
                    if restricts {
                        gp.restrict_to_attached = true;
                    }
                }
            }
            let stranded = world.newly_stranded_projects(&after);
            if stranded.total() > 0 {
                return Err(DbError::BadData(format_global_change_refusal_message(
                    &stranded,
                )));
            }
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(held),
        ))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnDelete::new(delete_by));
        };
        let rows = rows_to_delete(ctx, &mut delete_by, &["_id"]).await?;
        if rows.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }
        let ids = ids_in(&rows, "_id");
        let held = self.lock.hold(pool, SsoChange::Server).await?;
        let world = SsoWorld::load(pool).await?;
        let mut after = world.clone();
        after
            .global_providers
            .retain(|gp| !(gp.kind == self.kind && ids.contains(&gp.id)));
        let stranded = world.newly_stranded_projects(&after);
        if stranded.total() > 0 {
            return Err(DbError::BadData(format_global_change_refusal_message(
                &stranded,
            )));
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(held),
        ))
    }
}

/// Hooks for `GlobalSSOProject` and `GlobalOIDCProject`: team ownership validation and anti-lockout guards.
#[derive(Debug)]
pub struct GlobalSsoAttachmentHooks {
    kind: GlobalProviderKind,
    lock: SsoChangeLock,
}

impl GlobalSsoAttachmentHooks {
    const fn provider_fk(&self) -> &'static str {
        match self.kind {
            GlobalProviderKind::Saml => "globalSsoId",
            GlobalProviderKind::Oidc => "globalOidcId",
        }
    }
}

#[async_trait]
impl ModelHooks for GlobalSsoAttachmentHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnCreate::new(create_by));
        };
        let held = self.lock.hold(pool, SsoChange::Server).await?;
        let project_id = create_by.data.get("projectId").and_then(extract_uuid_value);
        if let (Some(pid), Some(teams_val)) = (project_id, create_by.data.get("teams")) {
            let team_ids = extract_team_ids(teams_val);
            validate_attachment_teams_belong_to_project(pool, pid, &team_ids).await?;
        }
        let provider_id = create_by
            .data
            .get(self.provider_fk())
            .and_then(extract_uuid_value);
        if let (Some(provider_id), Some(project_id)) = (provider_id, project_id) {
            let is_enabled = create_by
                .data
                .get("isEnabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let world = SsoWorld::load(pool).await?;
            let mut after = world.clone();
            after.attachments.push(AttachmentRow {
                id: Uuid::new_v4(),
                provider_id,
                kind: self.kind,
                project_id,
                is_enabled,
            });
            let stranded = world.newly_stranded_projects(&after);
            if stranded.total() > 0 {
                return Err(DbError::BadData(format_global_change_refusal_message(
                    &stranded,
                )));
            }
        }
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(held),
        ))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let fk = self.provider_fk();
        let touches_enabled = update_by.data.contains_key("isEnabled");
        let touches_project = update_by.data.contains_key("projectId");
        let touches_provider = update_by.data.contains_key(fk);
        let touches_teams = update_by.data.contains_key("teams");
        if !touches_enabled && !touches_project && !touches_provider && !touches_teams {
            return Ok(OnUpdate::new(update_by));
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnUpdate::new(update_by));
        };
        let rows = rows_to_update(ctx, &mut update_by, &["_id"]).await?;
        if rows.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let ids = ids_in(&rows, "_id");
        let held = self.lock.hold(pool, SsoChange::Server).await?;

        let world = SsoWorld::load(pool).await?;
        let new_enabled = update_by.data.get("isEnabled").and_then(Value::as_bool);
        let new_project = update_by.data.get("projectId").and_then(extract_uuid_value);
        let new_provider = update_by.data.get(fk).and_then(extract_uuid_value);

        if touches_teams {
            if let Some(teams_val) = update_by.data.get("teams") {
                let team_ids = extract_team_ids(teams_val);
                for att in &world.attachments {
                    if att.kind == self.kind && ids.contains(&att.id) {
                        let target_project = new_project.unwrap_or(att.project_id);
                        validate_attachment_teams_belong_to_project(
                            pool,
                            target_project,
                            &team_ids,
                        )
                        .await?;
                    }
                }
            }
        }

        if touches_enabled || touches_project || touches_provider {
            let mut after = world.clone();
            for att in &mut after.attachments {
                if att.kind == self.kind && ids.contains(&att.id) {
                    if let Some(enabled) = new_enabled {
                        att.is_enabled = enabled;
                    }
                    if let Some(proj) = new_project {
                        att.project_id = proj;
                    }
                    if let Some(prov) = new_provider {
                        att.provider_id = prov;
                    }
                }
            }
            let stranded = world.newly_stranded_projects(&after);
            if stranded.total() > 0 {
                return Err(DbError::BadData(format_global_change_refusal_message(
                    &stranded,
                )));
            }
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(held),
        ))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnDelete::new(delete_by));
        };
        let rows = rows_to_delete(ctx, &mut delete_by, &["_id"]).await?;
        if rows.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }
        let ids = ids_in(&rows, "_id");
        let held = self.lock.hold(pool, SsoChange::Server).await?;
        let world = SsoWorld::load(pool).await?;
        let mut after = world.clone();
        after
            .attachments
            .retain(|att| !(att.kind == self.kind && ids.contains(&att.id)));
        let stranded = world.newly_stranded_projects(&after);
        if stranded.total() > 0 {
            return Err(DbError::BadData(format_global_change_refusal_message(
                &stranded,
            )));
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(held),
        ))
    }
}

/// Hooks for `StatusPageSSO` and `StatusPageOIDC` filling optional provider defaults on create.
#[derive(Debug)]
pub struct StatusPageSsoDefaultsHooks {
    is_oidc: bool,
}

#[async_trait]
impl ModelHooks for StatusPageSsoDefaultsHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if self.is_oidc {
            fill_oidc_provider_defaults(&mut create_by.data);
        } else {
            fill_saml_provider_defaults(&mut create_by.data);
        }
        Ok(OnCreate::new(create_by))
    }
}

/// Registers all SSO/OIDC anti-lockout, defaults, sign-out URL, and attachment-team hooks into `registry`.
///
/// Uses `register_additional` so these layer cleanly on top of any existing `Project` or `GlobalConfig` hooks.
pub fn register_sso_model_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    register_with_lock(registry, SsoChangeLock::default())
}

/// The same, with `lock` for the changes that could lock somebody out.
pub(crate) fn register_with_lock(
    registry: &mut PgHookRegistry,
    lock: SsoChangeLock,
) -> Result<(), HookRegistryError> {
    registry.register_additional(
        PROJECT_TABLE,
        Arc::new(ProjectSsoLockoutHooks { lock: lock.clone() }),
    )?;
    registry.register_additional(
        GLOBAL_CONFIG_TABLE,
        Arc::new(GlobalConfigSsoLockoutHooks { lock: lock.clone() }),
    )?;
    registry.register_additional(
        PROJECT_SSO_TABLE,
        Arc::new(ProjectSsoProviderHooks {
            kind: ProjectProviderKind::Saml,
            lock: lock.clone(),
        }),
    )?;
    registry.register_additional(
        PROJECT_OIDC_TABLE,
        Arc::new(ProjectSsoProviderHooks {
            kind: ProjectProviderKind::Oidc,
            lock: lock.clone(),
        }),
    )?;
    registry.register_additional(
        GLOBAL_SSO_TABLE,
        Arc::new(GlobalSsoProviderHooks {
            kind: GlobalProviderKind::Saml,
            lock: lock.clone(),
        }),
    )?;
    registry.register_additional(
        GLOBAL_OIDC_TABLE,
        Arc::new(GlobalSsoProviderHooks {
            kind: GlobalProviderKind::Oidc,
            lock: lock.clone(),
        }),
    )?;
    registry.register_additional(
        GLOBAL_SSO_PROJECT_TABLE,
        Arc::new(GlobalSsoAttachmentHooks {
            kind: GlobalProviderKind::Saml,
            lock: lock.clone(),
        }),
    )?;
    registry.register_additional(
        GLOBAL_OIDC_PROJECT_TABLE,
        Arc::new(GlobalSsoAttachmentHooks {
            kind: GlobalProviderKind::Oidc,
            lock,
        }),
    )?;
    registry.register_additional(
        STATUS_PAGE_SSO_TABLE,
        Arc::new(StatusPageSsoDefaultsHooks { is_oidc: false }),
    )?;
    registry.register_additional(
        STATUS_PAGE_OIDC_TABLE,
        Arc::new(StatusPageSsoDefaultsHooks { is_oidc: true }),
    )?;
    // When a provider is turned off, its dashboard and form defaults, and its teams.
    crate::sso_provider_writes::register_sso_provider_write_hooks(registry)?;
    // An OpenID Connect provider asks for `openid`.
    crate::oidc_scopes::register_oidc_scopes_check(registry)?;
    // An OpenID Connect provider set to sign people out of itself too can.
    crate::oidc_sign_out_check::register_oidc_sign_out_checks(registry)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fills_saml_and_oidc_defaults_without_overwriting_existing_values() {
        let mut saml = PgRow::new();
        saml.insert("name".into(), json!("Okta"));
        fill_saml_provider_defaults(&mut saml);
        assert_eq!(saml.get("signatureMethod"), Some(&json!("RSA-SHA256")));
        assert_eq!(saml.get("digestMethod"), Some(&json!("SHA256")));
        assert_eq!(saml.get("description"), Some(&json!("Sign in with Okta")));

        let mut custom_saml = PgRow::new();
        custom_saml.insert("name".into(), json!("Okta"));
        custom_saml.insert("signatureMethod".into(), json!("RSA-SHA512"));
        custom_saml.insert("digestMethod".into(), json!("SHA512"));
        custom_saml.insert("description".into(), json!("Custom desc"));
        fill_saml_provider_defaults(&mut custom_saml);
        assert_eq!(
            custom_saml.get("signatureMethod"),
            Some(&json!("RSA-SHA512"))
        );
        assert_eq!(custom_saml.get("digestMethod"), Some(&json!("SHA512")));
        assert_eq!(custom_saml.get("description"), Some(&json!("Custom desc")));

        let mut oidc = PgRow::new();
        oidc.insert("name".into(), json!("Keycloak"));
        oidc.insert(
            "issuerURL".into(),
            json!("https://idp.example.com/realms/a/"),
        );
        fill_oidc_provider_defaults(&mut oidc);
        assert_eq!(
            oidc.get("discoveryURL"),
            Some(&json!(
                "https://idp.example.com/realms/a/.well-known/openid-configuration"
            ))
        );
        assert_eq!(oidc.get("scopes"), Some(&json!("openid email profile")));
        assert_eq!(oidc.get("emailClaimName"), Some(&json!("email")));
        assert_eq!(oidc.get("nameClaimName"), Some(&json!("name")));
        assert_eq!(
            oidc.get("description"),
            Some(&json!("Sign in with Keycloak"))
        );
    }

    #[test]
    fn saml_sign_out_validation_requires_usable_url() {
        let mut row = PgRow::new();
        row.insert("signOutOfIdentityProvider".into(), json!(true));
        let err = validate_saml_sign_out_on_create(&row);
        assert!(matches!(err, Err(DbError::BadData(m)) if m == NO_SINGLE_LOGOUT_URL_MESSAGE));

        row.insert(
            "singleLogoutURL".into(),
            json!("https://idp.example.com/slo"),
        );
        assert!(validate_saml_sign_out_on_create(&row).is_ok());
    }

    #[test]
    fn formats_server_and_global_refusal_messages_matching_node() {
        let mut stranded = StrandedProjects::default();
        stranded.push(StrandedProject {
            project_id: Uuid::new_v4(),
            name: "Alpha".to_string(),
            reason: StrandReason::NoProvider,
            requires_sso_itself: true,
        });
        let msg = format_server_rule_refusal_message(&stranded);
        assert_eq!(
            msg,
            r#"The project "Alpha" has no SSO provider people can sign in with, so requiring SSO for everyone would lock its members out. Turn on a global SSO provider, or an SSO provider in that project, first."#
        );
        let global_msg = format_global_change_refusal_message(&stranded);
        assert_eq!(
            global_msg,
            r#"This change would leave the project "Alpha" with no SSO provider people can sign in with, and it requires SSO. Turn on another SSO provider for it first, or turn off Require SSO to Sign In there."#
        );

        // Exercise >3 stranded projects, join_with_and, RequiredProvider, and server-wide refusal.
        let mut many = StrandedProjects::default();
        for (idx, name) in ["Alpha", "Beta", "Gamma", "Delta"].into_iter().enumerate() {
            many.push(StrandedProject {
                project_id: Uuid::new_v4(),
                name: name.to_string(),
                reason: if idx < 2 {
                    StrandReason::RequiredProvider
                } else {
                    StrandReason::NoProvider
                },
                requires_sso_itself: false,
            });
        }
        many.push(StrandedProject {
            project_id: Uuid::new_v4(),
            name: "Epsilon".to_string(),
            reason: StrandReason::NoProvider,
            requires_sso_itself: false,
        });
        many.push(StrandedProject {
            project_id: Uuid::new_v4(),
            name: "Zeta".to_string(),
            reason: StrandReason::NoProvider,
            requires_sso_itself: false,
        });
        assert_eq!(many.total(), 6);
        let server_msg = format_server_rule_refusal_message(&many);
        assert!(server_msg.contains("and 1 more"));
        assert!(server_msg.contains("require sign-in with an SSO provider"));
        let global_many = format_global_change_refusal_message(&many);
        assert!(global_many.contains("This server requires SSO for everyone"));
        assert!(global_many.contains(r#"The projects "Alpha" and "Beta" require sign-in"#));

        assert_eq!(join_with_and(&[]), "");
        assert_eq!(join_with_and(&["One".to_string()]), "One");
        assert_eq!(capitalize(""), "");

        // Wrapped JSON object values for is_blank_field, read_text_field, extract_uuid_value, extract_team_ids.
        let mut wrapped = PgRow::new();
        wrapped.insert("name".into(), json!({ "value": "  Entra  " }));
        wrapped.insert("description".into(), json!({ "value": "   " }));
        wrapped.insert("other".into(), json!(42));
        assert!(is_blank_field(&wrapped, "description"));
        assert!(!is_blank_field(&wrapped, "other"));
        assert_eq!(read_text_field(&wrapped, "name").as_deref(), Some("Entra"));
        assert_eq!(read_text_field(&wrapped, "other"), None);

        let id = Uuid::new_v4();
        assert_eq!(
            extract_uuid_value(&json!({ "_id": id.to_string() })),
            Some(id)
        );
        assert_eq!(
            extract_uuid_value(&json!({ "id": id.to_string() })),
            Some(id)
        );
        assert_eq!(
            extract_uuid_value(&json!({ "value": id.to_string() })),
            Some(id)
        );
        assert_eq!(extract_uuid_value(&json!(123)), None);
        assert_eq!(extract_team_ids(&json!([id.to_string()])), vec![id]);
        assert!(extract_team_ids(&json!("not-array")).is_empty());
    }

    #[tokio::test]
    async fn sso_world_load_handles_nullable_columns_without_panicking(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        let project_sso_id = Uuid::new_v4();
        let global_sso_id = Uuid::new_v4();
        let global_oidc_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "requireSsoForLogin", "requireSsoWithSsoProviderId")
               VALUES ($1, 1, 'Null Sso Proj', $2, false, NULL)"#,
        )
        .bind(project_id)
        .bind(format!("nsp-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ProjectSSO" (
                   "_id", "version", "projectId", "name", "description", "signatureMethod",
                   "digestMethod", "signOnURL", "issuerURL", "publicCertificate",
                   "isEnabled", "signOutOfIdentityProvider", "singleLogoutURL"
               ) VALUES (
                   $1, 1, $2, 'Okta', 'Sign in', 'RSA-SHA256', 'SHA256',
                   'https://idp.example.com/saml', 'https://idp.example.com', 'cert',
                   true, false, NULL
               )"#,
        )
        .bind(project_sso_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "GlobalSSO" (
                   "_id", "version", "name", "description", "signatureMethod",
                   "digestMethod", "signOnURL", "issuerURL", "publicCertificate",
                   "isEnabled", "restrictToAttachedProjects", "signOutOfIdentityProvider", "singleLogoutURL"
               ) VALUES (
                   $1, 1, 'Corp SAML', 'Sign in', 'RSA-SHA256', 'SHA256',
                   'https://idp.example.com/saml', 'https://idp.example.com', 'cert',
                   true, false, false, NULL
               )"#,
        )
        .bind(global_sso_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "GlobalOIDC" (
                   "_id", "version", "name", "description", "discoveryURL",
                   "issuerURL", "clientId", "clientSecret", "scopes", "emailClaimName", "nameClaimName",
                   "isEnabled", "restrictToAttachedProjects"
               ) VALUES (
                   $1, 1, 'Corp OIDC', 'Sign in',
                   'https://idp.example.com/.well-known/openid-configuration',
                   'https://idp.example.com', 'cid', 'secret', 'openid email profile',
                   'email', 'name', true, false
               )"#,
        )
        .bind(global_oidc_id)
        .execute(&pool)
        .await?;

        let world = SsoWorld::load(&pool).await?;
        assert!(world
            .projects
            .iter()
            .any(|proj| proj.id == project_id && proj.required_provider_id.is_none()));
        assert!(world
            .project_providers
            .iter()
            .any(|(id, _, pid)| *id == project_sso_id && *pid == project_id));
        assert!(world
            .global_providers
            .iter()
            .any(|gp| gp.id == global_sso_id));
        assert!(world
            .global_providers
            .iter()
            .any(|gp| gp.id == global_oidc_id));
        Ok(())
    }
}
