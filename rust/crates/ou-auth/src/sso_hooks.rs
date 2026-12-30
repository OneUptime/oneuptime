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
use crate::sso_hooks_world::{
    attached_project_ids_for_providers, connect, fetch_project_page, find_newly_stranded,
    read_server_rule, AttachmentRow, ProjectPageFilter, SsoGlobalFacts, SsoWorld,
    PROJECT_PAGE_SIZE,
};
use async_trait::async_trait;
use ou_db_pg::hooks::create_limit::CreateLimit;
use ou_db_pg::typed_values::stored_url;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, ModelHooks,
    OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool, Row};
use std::collections::HashSet;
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
    pub(crate) fn push(&mut self, project: StrandedProject) {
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

    pub(crate) fn push(&mut self, project: StrandedProject) {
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
        let facts = SsoGlobalFacts::load(connection).await?;
        let ways = facts.ways_into_new_project();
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

/// Checks whether turning on server-wide `GlobalConfig.requireSsoForLogin` would lock out any
/// project that does not already require SSO itself, scanning in keyset pages of
/// [`PROJECT_PAGE_SIZE`].
pub async fn assert_server_require_sso_valid(pool: &PgPool) -> Result<(), DbError> {
    assert_server_require_sso_valid_with_page_size(pool, PROJECT_PAGE_SIZE).await
}

async fn assert_server_require_sso_valid_with_page_size(
    pool: &PgPool,
    page_size: usize,
) -> Result<(), DbError> {
    let mut connection = connect(pool).await?;
    let facts = SsoGlobalFacts::load(&mut connection).await?;
    // Only projects that do not already require SSO themselves are newly governed by turning on
    // the server-wide rule (Node's `SsoSignInWays`: `{ requireSsoForLogin: false }`).
    let mut stranded = StrandedProjects::default();
    let mut cursor = None;
    let page_size = page_size.max(1);
    loop {
        let page = fetch_project_page(
            &mut connection,
            ProjectPageFilter::OnlyNotRequiringSso,
            cursor,
            page_size,
        )
        .await?;
        if page.is_empty() {
            break;
        }
        let fetched = page.len();
        cursor = page.last().map(|(ts, proj)| (*ts, proj.id));
        let projects = page.into_iter().map(|(_, proj)| proj).collect();
        let mut after = SsoWorld::from_projects(&mut connection, &facts, projects).await?;
        after.server_requires_sso = true;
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
        if fetched < page_size {
            break;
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
        let id_list: Vec<Uuid> = ids.into_iter().collect();
        let mut connection = connect(pool).await?;
        let facts = SsoGlobalFacts::load(&mut connection).await?;
        for chunk in id_list.chunks(PROJECT_PAGE_SIZE) {
            let world = SsoWorld::load_projects_by_ids(&mut connection, &facts, chunk).await?;
            for proj in &world.projects {
                let effective_require = new_require_opt.unwrap_or(proj.require_sso_for_login);
                let effective_provider = new_provider_opt.unwrap_or(proj.required_provider_id);
                let requires_sso = effective_require || world.server_requires_sso;
                if !requires_sso {
                    continue;
                }
                let ways = world.ways_into_project(proj.id);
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
        affected_project_ids: &HashSet<Uuid>,
    ) -> Result<(), DbError> {
        let project_ids: Vec<Uuid> = affected_project_ids.iter().copied().collect();
        if project_ids.is_empty() {
            return Ok(());
        }
        let mut connection = connect(pool).await?;
        let facts = SsoGlobalFacts::load(&mut connection).await?;
        for chunk in project_ids.chunks(PROJECT_PAGE_SIZE) {
            let world = SsoWorld::load_projects_by_ids(&mut connection, &facts, chunk).await?;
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
            self.check_removing_providers(pool, &ids, &projects).await?;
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
        self.check_removing_providers(pool, &ids_in(&rows, "_id"), &projects)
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

impl GlobalSsoProviderHooks {
    async fn check_provider_change(
        &self,
        pool: &PgPool,
        ids: &HashSet<Uuid>,
        mut mutate_after: impl FnMut(&mut SsoGlobalFacts),
    ) -> Result<(), DbError> {
        let mut connection = connect(pool).await?;
        let facts = SsoGlobalFacts::load(&mut connection).await?;
        let mut after_facts = facts.clone();
        mutate_after(&mut after_facts);
        let (scan_filter, explicit_ids) =
            if facts.any_provider_loses_server_wide_reach(&after_facts) {
                let filter = if facts.server_requires_sso {
                    ProjectPageFilter::All
                } else {
                    ProjectPageFilter::OnlyRequiringSso
                };
                (Some(filter), Vec::new())
            } else {
                let id_vec: Vec<Uuid> = ids.iter().copied().collect();
                let attached =
                    attached_project_ids_for_providers(&mut connection, self.kind, &id_vec).await?;
                (None, attached)
            };
        let stranded = find_newly_stranded(
            &mut connection,
            &facts,
            scan_filter,
            &explicit_ids,
            PROJECT_PAGE_SIZE,
            |before| {
                let mut after = before.clone();
                after.global_providers = after_facts.global_providers.clone();
                after.attachment_counts = after_facts.attachment_counts.clone();
                after
            },
        )
        .await?;
        if stranded.total() > 0 {
            return Err(DbError::BadData(format_global_change_refusal_message(
                &stranded,
            )));
        }
        Ok(())
    }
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
            self.check_provider_change(pool, &ids, |after_facts| {
                for gp in &mut after_facts.global_providers {
                    if gp.kind == self.kind && ids.contains(&gp.id) {
                        if turns_off {
                            gp.is_enabled = false;
                        }
                        if restricts {
                            gp.restrict_to_attached = true;
                        }
                    }
                }
            })
            .await?;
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
        self.check_provider_change(pool, &ids, |after_facts| {
            after_facts
                .global_providers
                .retain(|gp| !(gp.kind == self.kind && ids.contains(&gp.id)));
        })
        .await?;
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
            let mut connection = connect(pool).await?;
            let facts = SsoGlobalFacts::load(&mut connection).await?;
            let mut after_facts = facts.clone();
            *after_facts
                .attachment_counts
                .entry((self.kind, provider_id))
                .or_insert(0) += 1;
            let scan_filter = if facts.any_provider_loses_server_wide_reach(&after_facts) {
                Some(if facts.server_requires_sso {
                    ProjectPageFilter::All
                } else {
                    ProjectPageFilter::OnlyRequiringSso
                })
            } else {
                None
            };
            let new_att = AttachmentRow {
                id: Uuid::new_v4(),
                provider_id,
                kind: self.kind,
                project_id,
                is_enabled,
            };
            let stranded = find_newly_stranded(
                &mut connection,
                &facts,
                scan_filter,
                &[project_id],
                PROJECT_PAGE_SIZE,
                |before| {
                    let mut after = before.clone();
                    after.attachment_counts = after_facts.attachment_counts.clone();
                    if before.projects.iter().any(|p| p.id == project_id) {
                        after.attachments.push(new_att.clone());
                    }
                    after
                },
            )
            .await?;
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
        let rows =
            rows_to_update(ctx, &mut update_by, &["_id", "projectId", fk, "isEnabled"]).await?;
        if rows.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let touched: Vec<AttachmentRow> = rows
            .iter()
            .filter_map(|row| {
                Some(AttachmentRow {
                    id: row.get("_id").and_then(extract_uuid_value)?,
                    provider_id: row.get(fk).and_then(extract_uuid_value)?,
                    kind: self.kind,
                    project_id: row.get("projectId").and_then(extract_uuid_value)?,
                    is_enabled: row
                        .get("isEnabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                })
            })
            .collect();
        let ids: HashSet<Uuid> = touched.iter().map(|att| att.id).collect();
        let held = self.lock.hold(pool, SsoChange::Server).await?;

        let new_enabled = update_by.data.get("isEnabled").and_then(Value::as_bool);
        let new_project = update_by.data.get("projectId").and_then(extract_uuid_value);
        let new_provider = update_by.data.get(fk).and_then(extract_uuid_value);

        if touches_teams {
            if let Some(teams_val) = update_by.data.get("teams") {
                let team_ids = extract_team_ids(teams_val);
                for att in &touched {
                    let target_project = new_project.unwrap_or(att.project_id);
                    validate_attachment_teams_belong_to_project(pool, target_project, &team_ids)
                        .await?;
                }
            }
        }

        if touches_enabled || touches_project || touches_provider {
            let mut connection = connect(pool).await?;
            let facts = SsoGlobalFacts::load(&mut connection).await?;
            let mut after_facts = facts.clone();
            let mut explicit_set: HashSet<Uuid> = HashSet::new();
            for att in &touched {
                explicit_set.insert(att.project_id);
                if let Some(np) = new_project {
                    explicit_set.insert(np);
                }
                if let Some(np) = new_provider {
                    if np != att.provider_id {
                        *after_facts
                            .attachment_counts
                            .entry((self.kind, att.provider_id))
                            .or_insert(0) -= 1;
                        *after_facts
                            .attachment_counts
                            .entry((self.kind, np))
                            .or_insert(0) += 1;
                    }
                }
            }
            let scan_filter = if facts.any_provider_loses_server_wide_reach(&after_facts) {
                Some(if facts.server_requires_sso {
                    ProjectPageFilter::All
                } else {
                    ProjectPageFilter::OnlyRequiringSso
                })
            } else {
                None
            };
            let explicit_ids: Vec<Uuid> = explicit_set.into_iter().collect();
            let stranded = find_newly_stranded(
                &mut connection,
                &facts,
                scan_filter,
                &explicit_ids,
                PROJECT_PAGE_SIZE,
                |before| {
                    let mut after = before.clone();
                    after.attachment_counts = after_facts.attachment_counts.clone();
                    let page_projects: HashSet<Uuid> =
                        before.projects.iter().map(|p| p.id).collect();
                    let mut updated_ids = HashSet::new();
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
                            updated_ids.insert(att.id);
                        }
                    }
                    for orig in &touched {
                        if updated_ids.contains(&orig.id) {
                            continue;
                        }
                        let target_proj = new_project.unwrap_or(orig.project_id);
                        if page_projects.contains(&target_proj) {
                            after.attachments.push(AttachmentRow {
                                id: orig.id,
                                provider_id: new_provider.unwrap_or(orig.provider_id),
                                kind: self.kind,
                                project_id: target_proj,
                                is_enabled: new_enabled.unwrap_or(orig.is_enabled),
                            });
                        }
                    }
                    after
                },
            )
            .await?;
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
        let fk = self.provider_fk();
        let rows = rows_to_delete(ctx, &mut delete_by, &["_id", "projectId", fk]).await?;
        if rows.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }
        let ids = ids_in(&rows, "_id");
        let explicit_ids: Vec<Uuid> = ids_in(&rows, "projectId").into_iter().collect();
        let held = self.lock.hold(pool, SsoChange::Server).await?;
        let mut connection = connect(pool).await?;
        let facts = SsoGlobalFacts::load(&mut connection).await?;
        let mut after_facts = facts.clone();
        for row in &rows {
            if let Some(provider_id) = row.get(fk).and_then(extract_uuid_value) {
                *after_facts
                    .attachment_counts
                    .entry((self.kind, provider_id))
                    .or_insert(0) -= 1;
            }
        }
        let stranded = find_newly_stranded(
            &mut connection,
            &facts,
            None,
            &explicit_ids,
            PROJECT_PAGE_SIZE,
            |before| {
                let mut after = before.clone();
                after.attachment_counts = after_facts.attachment_counts.clone();
                after
                    .attachments
                    .retain(|att| !(att.kind == self.kind && ids.contains(&att.id)));
                after
            },
        )
        .await?;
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

        let mut connection = connect(&pool).await?;
        let facts = SsoGlobalFacts::load(&mut connection).await?;
        let world = SsoWorld::load_projects_by_ids(&mut connection, &facts, &[project_id]).await?;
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

    #[tokio::test]
    async fn server_require_sso_skips_projects_already_requiring_sso_and_paginates(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let locked_project_id = Uuid::new_v4();
        let disabled_provider_id = Uuid::new_v4();
        let global_sso_id = Uuid::new_v4();

        // Project that already requires SSO itself with a disabled required provider (old broken
        // data): turning on server-wide Require SSO changes nothing for it and must succeed when
        // a global provider covers all projects that do not require SSO themselves.
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "requireSsoForLogin", "requireSsoWithSsoProviderId")
               VALUES ($1, 1, 'Already Broken', $2, true, $3)"#,
        )
        .bind(locked_project_id)
        .bind(format!("ab-{}", locked_project_id.simple()))
        .bind(disabled_provider_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ProjectSSO" (
                   "_id", "version", "projectId", "name", "description", "signatureMethod",
                   "digestMethod", "signOnURL", "issuerURL", "publicCertificate",
                   "isEnabled", "signOutOfIdentityProvider"
               ) VALUES (
                   $1, 1, $2, 'Disabled Okta', 'Sign in', 'RSA-SHA256', 'SHA256',
                   'https://idp.example.com/saml', 'https://idp.example.com', 'cert',
                   false, false
               )"#,
        )
        .bind(disabled_provider_id)
        .bind(locked_project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "GlobalSSO" (
                   "_id", "version", "name", "description", "signatureMethod",
                   "digestMethod", "signOnURL", "issuerURL", "publicCertificate",
                   "isEnabled", "restrictToAttachedProjects", "signOutOfIdentityProvider"
               ) VALUES (
                   $1, 1, 'Corp SAML', 'Sign in', 'RSA-SHA256', 'SHA256',
                   'https://idp.example.com/saml', 'https://idp.example.com', 'cert',
                   true, false, false
               )"#,
        )
        .bind(global_sso_id)
        .execute(&pool)
        .await?;

        // Insert 5 projects that do NOT require SSO themselves (more than page_size = 2).
        let mut non_requiring_ids = Vec::new();
        for idx in 0..5 {
            let pid = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "requireSsoForLogin")
                   VALUES ($1, 1, $2, $3, false)"#,
            )
            .bind(pid)
            .bind(format!("PageProj {idx}"))
            .bind(format!("pp-{idx}-{}", pid.simple()))
            .execute(&pool)
            .await?;
            non_requiring_ids.push(pid);
        }

        // With the global provider enabled, turning on server-wide Require SSO succeeds even
        // though `Already Broken` has a disabled required provider!
        assert_server_require_sso_valid_with_page_size(&pool, 2).await?;

        // Now turn off the global provider and give only the first 4 projects a project provider,
        // leaving the 5th project (on page 3 at page_size = 2) stranded.
        sqlx::query(r#"UPDATE "GlobalSSO" SET "isEnabled" = false WHERE _id = $1"#)
            .bind(global_sso_id)
            .execute(&pool)
            .await?;
        for pid in &non_requiring_ids[..4] {
            sqlx::query(
                r#"INSERT INTO "ProjectSSO" (
                       "_id", "version", "projectId", "name", "description", "signatureMethod",
                       "digestMethod", "signOnURL", "issuerURL", "publicCertificate",
                       "isEnabled", "signOutOfIdentityProvider"
                   ) VALUES (
                       $1, 1, $2, 'Local Okta', 'Sign in', 'RSA-SHA256', 'SHA256',
                       'https://idp.example.com/saml', 'https://idp.example.com', 'cert',
                       true, false
                   )"#,
            )
            .bind(Uuid::new_v4())
            .bind(*pid)
            .execute(&pool)
            .await?;
        }

        let err = assert_server_require_sso_valid_with_page_size(&pool, 2)
            .await
            .err()
            .ok_or("expected server SSO refusal for project on page 3")?;
        assert!(
            matches!(err, DbError::BadData(ref msg) if msg.contains("\"PageProj 4\"") && !msg.contains("\"Already Broken\"")),
            "unexpected error: {err:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn disabling_project_provider_reads_only_touched_project_not_all_projects(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let target_project_id = Uuid::new_v4();
        let psso_one = Uuid::new_v4();
        let psso_two = Uuid::new_v4();

        // Insert 500 unrelated projects in one statement and ANALYZE so PostgreSQL uses the
        // primary-key index for `_id = ANY($1)` rather than a tiny-table seq scan.
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "requireSsoForLogin")
               SELECT gen_random_uuid(), 1, 'Unrelated ' || g::text || repeat('x', 70),
                      'unrel-' || g::text || '-' || md5(g::text), false
               FROM generate_series(1, 500) AS g"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "requireSsoForLogin")
               VALUES ($1, 1, 'Target Proj', $2, true)"#,
        )
        .bind(target_project_id)
        .bind(format!("target-{}", target_project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(r#"ANALYZE "Project""#).execute(&pool).await?;
        for (pid, name) in [(psso_one, "Okta 1"), (psso_two, "Okta 2")] {
            sqlx::query(
                r#"INSERT INTO "ProjectSSO" (
                       "_id", "version", "projectId", "name", "description", "signatureMethod",
                       "digestMethod", "signOnURL", "issuerURL", "publicCertificate",
                       "isEnabled", "signOutOfIdentityProvider"
                   ) VALUES (
                       $1, 1, $2, $3, 'Sign in', 'RSA-SHA256', 'SHA256',
                       'https://idp.example.com/saml', 'https://idp.example.com', 'cert',
                       true, false
                   )"#,
            )
            .bind(pid)
            .bind(target_project_id)
            .bind(name)
            .execute(&pool)
            .await?;
        }

        pool.close().await;
        let check_pool = PgPool::connect(db.url()).await?;
        sqlx::query("SELECT pg_stat_reset()")
            .execute(&check_pool)
            .await?;

        let measure_pool = PgPool::connect(db.url()).await?;
        let mut hooks = PgHookRegistry::new();
        register_sso_model_hooks(&mut hooks)?;
        let service = ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(measure_pool.clone(), None)),
            ou_db_pg::PgServiceConfig {
                hooks,
                ..ou_db_pg::PgServiceConfig::default()
            },
        );
        let psso_table = ou_db_pg::find_table(PROJECT_SSO_TABLE).ok_or("ProjectSSO table")?;
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(psso_one.to_string()));
        let mut data = Map::new();
        data.insert("isEnabled".to_string(), json!(false));
        service
            .update_by(
                psso_table,
                UpdateBy::new(query, data, ou_db_pg::InteractionProps::root()),
            )
            .await?;
        measure_pool.close().await;

        sqlx::query("SELECT pg_stat_clear_snapshot()")
            .execute(&check_pool)
            .await?;
        let project_rows_read: i64 = sqlx::query_scalar(
            r#"SELECT COALESCE(seq_tup_read + idx_tup_fetch, 0)::bigint
               FROM pg_stat_user_tables
               WHERE relname = 'Project'"#,
        )
        .fetch_one(&check_pool)
        .await?;
        check_pool.close().await;
        // With 501 projects in the table, toggling one project's SSO provider must read only that
        // project, never scan all 501 rows.
        assert!(
            project_rows_read < 20,
            "expected scoped Project read (< 20 rows), got {project_rows_read}"
        );
        Ok(())
    }
}
