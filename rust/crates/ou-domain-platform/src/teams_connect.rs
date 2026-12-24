//! Connecting a project to Microsoft Teams, and a person to their Microsoft
//! Teams account, as Node's `MicrosoftTeamsAPI` connected them
//! (`/microsoft-teams/admin-consent` and its callback,
//! `/microsoft-teams/sign-in-url` and `/microsoft-teams/auth`,
//! `/microsoft-teams/teams` and `/microsoft-teams/refresh-teams`), with the
//! server's Microsoft Teams app (`MICROSOFT_TEAMS_APP_CLIENT_ID`,
//! `MICROSOFT_TEAMS_APP_CLIENT_SECRET`, `MICROSOFT_TEAMS_APP_TENANT_ID`, in
//! the cloud `MICROSOFT_TEAMS_CLOUD` names).
//!
//! Admin consent comes back in two legs. Microsoft's consent screen names the
//! tenant that consented only as a query parameter, so it chooses nothing but
//! where the admin signs in next: a new single-use state pins the flow to that
//! tenant, with an OpenID Connect nonce, and the sign-in's ID token, which
//! comes straight from Microsoft's token endpoint for this app's secret, must
//! name that tenant, this app, Microsoft's issuer, the nonce and a time not yet
//! past. Only then is the tenant's Graph token fetched and the project bound to
//! it.

use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_crypto::encrypt as encrypt_secret;
use ou_http_kit::ssrf::SsrfPolicy;
use ou_notifications::chat_answers::ChatAnswer;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud, TeamsError};
use ou_notifications::voice_sms::provider_error_text;
use ou_runtime::requests::answer_unexplained;
use ou_wire::ErrorField;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use url::Url;
use uuid::Uuid;

use crate::connect_callback::{
    answer_refusal, authorization_answer, caller_ids, could_not_finish, error_answer,
    provider_refusal, refused, save_person_link, secrets_of, started_by_is_member,
    started_by_may_manage, unusable_link, Refusal,
};
use crate::dashboards_integrations::{json_error_response, pinned_json_call, platform_origin};
use crate::oauth_state::{
    self, ConnectCallbackError, ConnectProvider, ConnectRequestOutcome, ConnectStartPage,
    WorkspaceConnectRequestTeamsPlace, WorkspaceOAuthFlow, WorkspaceOAuthStateRecord,
    CONNECT_REQUEST_OUTCOME_QUERY_PARAM, CONNECT_REQUEST_QUERY_PARAM,
};
use crate::state::PlatformDomainState;
use crate::RequestHeaders;

/// The delegated permissions "sign in with Microsoft Teams" asks for
/// (`MICROSOFT_TEAMS_USER_SIGN_IN_PERMISSIONS`), on this cloud's Graph.
const USER_SIGN_IN_PERMISSIONS: [&str; 4] = [
    "User.Read",
    "Team.ReadBasic.All",
    "Channel.ReadBasic.All",
    "ChannelMessage.Send",
];

/// Microsoft's endpoint for a work or school account of any organization
/// (`MICROSOFT_ANY_ORGANIZATION`).
const ANY_ORGANIZATION: &str = "organizations";

/// Longer than any domain name can be (`MAX_TENANT_LENGTH`).
const MAX_TENANT_LENGTH: usize = 253;

/// Where a bot signs in whose app names no tenant of its own.
const BOT_FRAMEWORK_TENANT: &str = "botframework.com";

/// How many pages of teams one read follows (`MICROSOFT_TEAMS_MAX_PAGES`).
const MAX_PAGES: usize = 500;

/// The longest organization name or domain kept (`MicrosoftTeamsOrganization`).
const MAX_ORGANIZATION_TEXT: usize = 256;

/// `MicrosoftTeamsAPI.CONNECT_PERMISSION_MESSAGE`.
pub const TEAMS_CONNECT_PERMISSION_MESSAGE: &str =
    "You do not have permission to connect this project to Microsoft Teams.";

/// `MicrosoftTeamsAPI.CONNECT_REQUEST_GONE_MESSAGE`.
pub const TEAMS_CONNECT_REQUEST_GONE_MESSAGE: &str =
    "This Connect button has expired or was already used. Press the button in Microsoft Teams again.";

/// What a route that needs the app's client ID answers without it.
const CLIENT_ID_NOT_SET: &str = "Microsoft Teams App Client ID is not set";

/// The server's Microsoft Teams app and where Microsoft is.
#[derive(Debug, Clone)]
pub struct TeamsConnectApp {
    /// `MICROSOFT_TEAMS_APP_CLIENT_ID`.
    pub client_id: Option<String>,
    /// `MICROSOFT_TEAMS_APP_CLIENT_SECRET`.
    pub client_secret: Option<String>,
    /// `MICROSOFT_TEAMS_APP_TENANT_ID`: the tenant the app is registered in,
    /// where a person of a project not connected yet signs in.
    pub app_tenant_id: Option<String>,
    /// `MICROSOFT_TEAMS_CLOUD`: whose sign-in issues the ID tokens, and whose
    /// Graph the scopes name.
    pub cloud: MicrosoftTeamsCloud,
    /// The value of `MICROSOFT_TEAMS_CLOUD` when it names no cloud: nobody is
    /// sent to Microsoft then, and nothing is asked of it.
    pub unknown_cloud: Option<String>,
    /// Where sign-ins and token requests go: the cloud's sign-in origin, or a
    /// test's.
    pub sign_in_origin: String,
    /// Where Graph reads go: the cloud's Graph, or a test's.
    pub graph_origin: String,
    /// What the requests to Microsoft may reach.
    pub ssrf_policy: SsrfPolicy,
    /// `APP_VERSION`, as the image sets it: the app package's version
    /// (`AppVersion`).
    pub app_version: Option<String>,
}

impl Default for TeamsConnectApp {
    fn default() -> Self {
        Self::for_cloud(MicrosoftTeamsCloud::Commercial)
    }
}

impl TeamsConnectApp {
    /// An app with no credentials, in `cloud`.
    fn for_cloud(cloud: MicrosoftTeamsCloud) -> Self {
        let hosts = cloud.hosts();
        Self {
            client_id: None,
            client_secret: None,
            app_tenant_id: None,
            cloud,
            unknown_cloud: None,
            sign_in_origin: hosts.sign_in_origin.trim_end_matches('/').to_owned(),
            graph_origin: hosts.graph_origin.trim_end_matches('/').to_owned(),
            ssrf_policy: SsrfPolicy::default(),
            app_version: None,
        }
    }

    /// The app `env` sets up, read by the names the settings give them
    /// (`Scripts/Settings/Config/Settings/Integrations.ts`), as Node read them
    /// (`process.env[name] || null`).
    pub fn from_env(env: &EnvSource) -> Self {
        let (cloud, unknown_cloud) =
            MicrosoftTeamsCloud::of_setting(env.get("MICROSOFT_TEAMS_CLOUD"));
        let read = |name: &str| {
            env.get(name)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        Self {
            client_id: read("MICROSOFT_TEAMS_APP_CLIENT_ID"),
            client_secret: read("MICROSOFT_TEAMS_APP_CLIENT_SECRET"),
            app_tenant_id: read("MICROSOFT_TEAMS_APP_TENANT_ID"),
            app_version: env
                .get("APP_VERSION")
                .filter(|version| !version.is_empty())
                .map(str::to_owned),
            unknown_cloud,
            ..Self::for_cloud(cloud)
        }
    }

    /// A Bot Framework and Graph client of this app's cloud, its requests
    /// sent where this app sends them.
    pub fn client(&self) -> MicrosoftTeamsClient {
        let hosts = self.cloud.hosts();
        let is_microsoft = self.sign_in_origin == hosts.sign_in_origin.trim_end_matches('/')
            && self.graph_origin == hosts.graph_origin.trim_end_matches('/');
        let mut client = MicrosoftTeamsClient::new(self.cloud, is_microsoft);
        if !is_microsoft {
            client.sign_in_origin_override = Some(self.sign_in_origin.clone());
            client.graph_origin_override = Some(self.graph_origin.clone());
        }
        client.unknown_cloud = self.unknown_cloud.clone();
        client
    }

    /// The client ID and secret, which a connection cannot be finished
    /// without (`getAppCredentials`).
    fn credentials(&self) -> Option<(&str, &str)> {
        Some((self.client_id.as_deref()?, self.client_secret.as_deref()?))
    }

    /// A delegated or application permission on this cloud's Graph
    /// (`MicrosoftTeamsHosts.getGraphScope`).
    fn graph_scope(&self, permission: &str) -> String {
        format!(
            "{}/{permission}",
            self.cloud.hosts().graph_origin.trim_end_matches('/')
        )
    }

    /// What "sign in with Microsoft Teams" asks for (`getUserSignInScopes`).
    fn user_sign_in_scopes(&self) -> String {
        USER_SIGN_IN_PERMISSIONS
            .iter()
            .map(|permission| self.graph_scope(permission))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The admin-consent sign-in's scopes (`getAdminConsentSignInScopes`).
    fn admin_consent_sign_in_scopes(&self) -> String {
        format!("openid profile {}", self.graph_scope("User.Read"))
    }

    /// `{origin}/{authority}`, the tenant escaped as one path segment
    /// (`getAuthorityUrl`), where every sign-in and every token request goes.
    /// There is none while `MICROSOFT_TEAMS_CLOUD` names no cloud.
    fn authority_url(&self, tenant_id: Option<&str>) -> Result<String, Refusal> {
        if let Some(value) = &self.unknown_cloud {
            let why = TeamsError::InvalidCloud(value.clone()).to_string();
            return Err(refused(ConnectCallbackError::NotConfigured, why));
        }
        let authority = authority(tenant_id);
        Ok(format!(
            "{}/{}",
            self.sign_in_origin,
            url::form_urlencoded::byte_serialize(authority.as_bytes()).collect::<String>()
        ))
    }

    /// Who signs an ID token `tenant_id` issued (`getIssuer`).
    fn issuer(&self, tenant_id: &str) -> String {
        format!(
            "{}/{tenant_id}/v2.0",
            self.cloud.hosts().sign_in_origin.trim_end_matches('/')
        )
    }

    fn graph_url(&self, path: &str) -> String {
        format!("{}/v1.0{path}", self.graph_origin)
    }
}

// ---------------------------------------------------------------------------
// Tenants (`MicrosoftTeamsSignInAuthority`)
// ---------------------------------------------------------------------------

/// Whether `value` is a Microsoft Entra tenant id: a GUID (`isTenantId`).
pub fn is_tenant_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// A tenant a sign-in may go to: a tenant id or a domain, lower-cased
/// (`readTenant`).
pub fn read_tenant(value: Option<&str>) -> Option<String> {
    let tenant = value?.trim().to_ascii_lowercase();
    if tenant.is_empty() || tenant.len() > MAX_TENANT_LENGTH {
        return None;
    }
    let is_domain = tenant.contains('.')
        && tenant.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    (is_tenant_id(&tenant) || is_domain).then_some(tenant)
}

/// The tenant a sign-in goes to (`getAuthority`): the one named, else any
/// organization.
fn authority(tenant_id: Option<&str>) -> String {
    read_tenant(tenant_id).unwrap_or_else(|| ANY_ORGANIZATION.to_owned())
}

/// Where "sign in with Microsoft Teams" goes (`MicrosoftTeamsSignInAuthorityUtil.choose`):
/// the project's tenant, else the app's, else any organization.
pub fn sign_in_tenant(project_tenant: Option<&str>, app_tenant: Option<&str>) -> Option<String> {
    read_tenant(project_tenant).or_else(|| read_tenant(app_tenant))
}

/// Whether a sign-in pinned to `signed_in_to` went to another tenant than the
/// project is connected to now (`isOtherTenant`).
fn is_other_tenant(signed_in_to: Option<&str>, project_tenant: Option<&str>) -> bool {
    match (read_tenant(signed_in_to), read_tenant(project_tenant)) {
        (Some(signed_in), Some(project)) => {
            is_tenant_id(&signed_in) && is_tenant_id(&project) && signed_in != project
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// The admin consent sign-in's ID token (`getVerifiedTenantIdFromIdToken`)
// ---------------------------------------------------------------------------

/// The tenant the admin consent sign-in's ID token names, once every claim
/// that ties it to this flow checks out: `tid` a tenant id, `aud` this app,
/// `iss` Microsoft's for that tenant, `nonce` the state's, `exp` not past,
/// and the tenant the one that consented. The token is not signature-checked:
/// it came from Microsoft's token endpoint over TLS for this app's code and
/// secret (OpenID Connect Core 3.1.3.7).
pub fn verified_tenant_of_id_token(
    app: &TeamsConnectApp,
    id_token: Option<&str>,
    expected_tenant: &str,
    expected_nonce: &str,
    now_seconds: i64,
) -> Result<String, Refusal> {
    let id_token = id_token.ok_or_else(|| {
        could_not_finish("Microsoft did not return an ID token for the admin consent sign-in.")
    })?;
    let malformed = || {
        could_not_finish("Microsoft returned a malformed ID token for the admin consent sign-in.")
    };
    let parts: Vec<&str> = id_token.split('.').collect();
    let payload = match parts.as_slice() {
        [_, payload, _] if !payload.is_empty() => *payload,
        _ => return Err(malformed()),
    };
    let claims: Value = URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(malformed)?;
    let claims = claims.as_object().ok_or_else(malformed)?;
    let tenant = claims
        .get("tid")
        .and_then(Value::as_str)
        .filter(|tid| is_tenant_id(tid))
        .ok_or_else(|| {
            could_not_finish("The admin consent sign-in did not identify a Microsoft 365 tenant.")
        })?
        .to_ascii_lowercase();
    let app_id = app.client_id.as_deref().unwrap_or_default();
    if !claims
        .get("aud")
        .and_then(Value::as_str)
        .is_some_and(|aud| aud.eq_ignore_ascii_case(app_id))
    {
        return Err(could_not_finish(
            "The admin consent sign-in was issued for a different application.",
        ));
    }
    if !claims
        .get("iss")
        .and_then(Value::as_str)
        .is_some_and(|iss| iss.to_ascii_lowercase() == app.issuer(&tenant))
    {
        return Err(could_not_finish(
            "The admin consent sign-in was issued by an unexpected authority.",
        ));
    }
    if claims.get("nonce").and_then(Value::as_str) != Some(expected_nonce) {
        return Err(could_not_finish(
            "The admin consent sign-in does not belong to this connection attempt.",
        ));
    }
    if !claims
        .get("exp")
        .and_then(Value::as_f64)
        .is_some_and(|exp| exp > now_seconds as f64)
    {
        return Err(could_not_finish("The admin consent sign-in has expired."));
    }
    if tenant != expected_tenant.to_ascii_lowercase() {
        return Err(refused(
            ConnectCallbackError::TeamsOtherTenant,
            "The admin consent sign-in was made in a different Microsoft 365 tenant from the one that granted admin consent.",
        ));
    }
    Ok(tenant)
}

// ---------------------------------------------------------------------------
// The organization (`MicrosoftTeamsOrganization`)
// ---------------------------------------------------------------------------

/// What OneUptime keeps of the organization a project is connected to: its
/// name, as a page may draw it, and its domain (`readOrganization`).
pub fn read_organization(
    answer: &Value,
    tenant_id: &str,
) -> Option<(Option<String>, Option<String>)> {
    let tenant_id = tenant_id.trim().to_ascii_lowercase();
    let organization = answer.get("value")?.as_array()?.iter().find(|entry| {
        entry
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| id.trim().to_ascii_lowercase() == tenant_id)
    })?;
    let name = organization
        .get("displayName")
        .and_then(Value::as_str)
        .map(|name| {
            name.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .trim()
                .chars()
                .take(MAX_ORGANIZATION_TEXT)
                .collect::<String>()
        })
        .filter(|name| !name.is_empty());
    let domains: Vec<(String, bool, bool)> = organization
        .get("verifiedDomains")
        .and_then(Value::as_array)
        .map(|domains| {
            domains
                .iter()
                .filter_map(|domain| {
                    let name = domain
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase();
                    let is_domain = !name.is_empty()
                        && name.len() <= MAX_ORGANIZATION_TEXT
                        && read_tenant(Some(&name)).is_some_and(|tenant| !is_tenant_id(&tenant));
                    is_domain.then(|| {
                        (
                            name,
                            domain.get("isDefault") == Some(&Value::Bool(true)),
                            domain.get("isInitial") == Some(&Value::Bool(true)),
                        )
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let domain = domains
        .iter()
        .find(|(_, is_default, _)| *is_default)
        .or_else(|| domains.iter().find(|(_, _, is_initial)| *is_initial))
        .or_else(|| domains.first())
        .map(|(name, _, _)| name.clone());
    (name.is_some() || domain.is_some()).then_some((name, domain))
}

// ---------------------------------------------------------------------------
// The project's connection (`WorkspaceProjectAuthTokenService`)
// ---------------------------------------------------------------------------

/// The project's Microsoft Teams connection: its row, tenant and misc data.
struct ProjectConnection {
    id: Uuid,
    tenant: Option<String>,
    misc_data: Map<String, Value>,
}

async fn project_connection(
    pool: &PgPool,
    project: Uuid,
) -> Result<Option<ProjectConnection>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "workspaceProjectId", "miscData" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams' AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT 1"#,
    )
    .bind(project)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(ProjectConnection {
        id: row.try_get("_id")?,
        tenant: row
            .try_get::<Option<String>, _>("workspaceProjectId")?
            .filter(|tenant| !tenant.trim().is_empty()),
        misc_data: row
            .try_get::<Option<Value>, _>("miscData")?
            .and_then(|misc| misc.as_object().cloned())
            .unwrap_or_default(),
    }))
}

/// `refreshAuthToken` of a project connected again (`isConnecting`): the
/// project's one connection, created or updated - never moved to another
/// tenant - with what was refused before forgotten.
async fn save_project_connection(
    pool: &PgPool,
    project: Uuid,
    tenant: &str,
    encrypted_token: &str,
    expires_at: chrono::DateTime<Utc>,
    misc_data: &Value,
) -> Result<(), Refusal> {
    let existing = project_connection(pool, project)
        .await
        .map_err(|err| could_not_finish(err.to_string()))?;
    match existing {
        Some(connection) => {
            if connection
                .tenant
                .as_deref()
                .is_some_and(|connected| connected != tenant)
            {
                return Err(could_not_finish(
                    "This OneUptime project is already connected to a different Microsoft Teams workspace. Disconnect the existing Microsoft Teams connection in Project Settings before connecting a new one.",
                ));
            }
            sqlx::query(
                r#"UPDATE "WorkspaceProjectAuthToken"
                   SET "authToken" = $2, "authTokenExpiresAt" = $3, "workspaceProjectId" = $4,
                       "miscData" = $5, "brokenSince" = NULL, "brokenReason" = NULL,
                       "updatedAt" = NOW(), "version" = "version" + 1
                   WHERE "_id" = $1"#,
            )
            .bind(connection.id)
            .bind(encrypted_token)
            .bind(expires_at)
            .bind(tenant)
            .bind(misc_data)
            .execute(pool)
            .await
            .map_err(|err| could_not_finish(err.to_string()))?;
        }
        None => {
            sqlx::query(
                r#"INSERT INTO "WorkspaceProjectAuthToken" (
                       "_id", "createdAt", "updatedAt", "version", "projectId", "workspaceType",
                       "workspaceProjectId", "authToken", "authTokenExpiresAt", "miscData",
                       "createdByActorType"
                   ) VALUES ($1, NOW(), NOW(), 1, $2, 'MicrosoftTeams', $3, $4, $5, $6, 'System')"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(tenant)
            .bind(encrypted_token)
            .bind(expires_at)
            .bind(misc_data)
            .execute(pool)
            .await
            .map_err(|err| could_not_finish(err.to_string()))?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Requests to Microsoft
// ---------------------------------------------------------------------------

/// What Microsoft gave as its reason for an error: Entra's `error` with its
/// `error_description`, which begins with the `AADSTS` code, or Graph's
/// `error.code` with its `error.message`.
fn microsoft_said(answer: &Value, secrets: &[&str]) -> Option<String> {
    let text = |pointer: &str| answer.pointer(pointer).and_then(Value::as_str);
    provider_error_text(
        text("/error").or_else(|| text("/error/code")),
        text("/error_description").or_else(|| text("/error/message")),
        secrets,
    )
}

/// A form posted to Microsoft's token endpoint at `tenant`; its JSON answer,
/// or why not (`what` names the request in the log, never the secret).
async fn token_request(
    app: &TeamsConnectApp,
    tenant: Option<&str>,
    form: &[(&str, &str)],
    what: &str,
) -> Result<Value, Refusal> {
    // Made and dropped before the request: the serializer is not `Send`.
    let body = {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in form {
            serializer.append_pair(name, value);
        }
        serializer.finish()
    };
    let url = format!("{}/oauth2/v2.0/token", app.authority_url(tenant)?);
    match pinned_json_call(
        &app.ssrf_policy,
        "Microsoft address",
        Method::POST,
        &url,
        None,
        Some("application/x-www-form-urlencoded"),
        Some(body.into()),
    )
    .await
    {
        Ok((status, answer)) if status.is_success() => Ok(answer),
        Ok((status, answer)) => Err(error_answer(
            &format!("Microsoft answered {what}"),
            status,
            microsoft_said(&answer, &secrets_of(form)),
        )),
        Err(err) => Err(could_not_finish(format!(
            "Microsoft did not answer {what}: {err}"
        ))),
    }
}

/// A Graph read with `token`.
async fn graph_read(
    app: &TeamsConnectApp,
    url: &str,
    token: &str,
    what: &str,
) -> Result<Value, Refusal> {
    match pinned_json_call(
        &app.ssrf_policy,
        "Microsoft address",
        Method::GET,
        url,
        Some(token),
        None,
        None,
    )
    .await
    {
        Ok((status, answer)) if status.is_success() => Ok(answer),
        Ok((status, answer)) => Err(error_answer(
            &format!("Microsoft answered {what}"),
            status,
            microsoft_said(&answer, &[token]),
        )),
        Err(err) => Err(could_not_finish(format!(
            "Microsoft did not answer {what}: {err}"
        ))),
    }
}

/// The tenant's Graph application token (client credentials), and when it
/// expires, a minute early.
async fn app_token(
    app: &TeamsConnectApp,
    tenant: &str,
    what: &str,
) -> Result<(String, chrono::DateTime<Utc>), Refusal> {
    let (client_id, client_secret) = app
        .credentials()
        .ok_or_else(|| refused(ConnectCallbackError::NotConfigured, "no app credentials"))?;
    let scope = app.graph_scope(".default");
    let answer = token_request(
        app,
        Some(tenant),
        &[
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("grant_type", "client_credentials"),
            ("scope", &scope),
        ],
        what,
    )
    .await?;
    let token = answer
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let expires_in = answer
        .get("expires_in")
        .and_then(|value| value.as_i64().or_else(|| value.as_str()?.parse().ok()))
        .unwrap_or(0);
    let expires_at = Utc::now() + ChronoDuration::seconds((expires_in - 60).max(0));
    Ok((token, expires_at))
}

/// The teams of a read of Graph's `/teams` or `/joinedTeams`, by id, each
/// with its name (`Unnamed Team` when it has none).
fn teams_by_id(teams: &[Value]) -> Map<String, Value> {
    let mut by_id = Map::new();
    for team in teams {
        let Some(id) = team.get("id").and_then(Value::as_str) else {
            continue;
        };
        let name = team
            .get("displayName")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or("Unnamed Team");
        by_id.insert(id.to_owned(), json!({ "id": id, "name": name }));
    }
    by_id
}

/// Every team of the tenant, page after page (`refreshTeams`' app read).
async fn tenant_teams(
    app: &TeamsConnectApp,
    token: &str,
    first: String,
) -> Result<Vec<Value>, Refusal> {
    let mut teams = Vec::new();
    let mut next = Some(first);
    let mut pages = 0;
    while let Some(url) = next.take() {
        pages += 1;
        if pages > MAX_PAGES {
            break;
        }
        let answer = graph_read(app, &url, token, "the teams read").await?;
        teams.extend(
            answer
                .get("value")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        );
        // Followed only to this cloud's Graph (`readGraphNextLink`).
        next = answer
            .get("@odata.nextLink")
            .and_then(Value::as_str)
            .filter(|link| link.starts_with(&format!("{}/", app.graph_origin)))
            .map(str::to_owned);
    }
    Ok(teams)
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

/// The admin consent callback, where Microsoft sends the browser back after
/// the consent screen and again after the sign-in.
fn admin_consent_redirect_uri(state: &PlatformDomainState) -> String {
    format!(
        "{}/api/microsoft-teams/admin-consent/callback",
        platform_origin(state)
    )
}

/// Where "sign in with Microsoft Teams" comes back.
fn user_sign_in_redirect_uri(state: &PlatformDomainState) -> String {
    format!("{}/api/microsoft-teams/auth", platform_origin(state))
}

fn with_query(base: &str, pairs: &[(&str, &str)]) -> Result<String, Response> {
    let mut url = Url::parse(base).map_err(|err| answer_unexplained(err, ErrorField::Message))?;
    {
        let mut query = url.query_pairs_mut();
        for (name, value) in pairs {
            query.append_pair(name, value);
        }
    }
    Ok(url.to_string())
}

/// `GET /microsoft-teams/admin-consent`: the Microsoft address where an admin
/// of the organization grants the app consent, for a member who may manage
/// the project's connections (the route's checks ran first).
pub(crate) async fn admin_consent_url(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    query: &HashMap<String, String>,
) -> Response {
    let app = &state.teams_connect;
    let (project, user) = match caller_ids(headers) {
        Ok(ids) => ids,
        Err(answer) => return answer,
    };
    let Some(client_id) = app.client_id.as_deref() else {
        return json_error_response(StatusCode::BAD_REQUEST, CLIENT_ID_NOT_SET);
    };
    // A project bound to an organization consents for that one again.
    let existing_tenant = match state.store.pg_pool() {
        Some(pool) => match project_connection(pool, project).await {
            Ok(connection) => connection.and_then(|c| c.tenant),
            Err(err) => return answer_unexplained(err, ErrorField::Message),
        },
        None => None,
    };
    let authority = match app.authority_url(existing_tenant.as_deref()) {
        Ok(authority) => authority,
        Err(refusal) => return json_error_response(StatusCode::BAD_REQUEST, refusal.reason),
    };
    let created = match oauth_state::create_oauth_state_for_tenant(
        state.oauth_state_cache.as_ref(),
        &state.config,
        headers,
        WorkspaceOAuthFlow::MicrosoftTeamsAdminConsent,
        &project.to_string(),
        &user.to_string(),
        ConnectStartPage::from_query(query.get("from").map(String::as_str)),
        false,
        existing_tenant,
    )
    .await
    {
        Ok(created) => created,
        Err(err) => return answer_unexplained(err, ErrorField::Message),
    };
    let scope = app.graph_scope(".default");
    let redirect_uri = admin_consent_redirect_uri(state);
    let url = match with_query(
        &format!("{authority}/v2.0/adminconsent"),
        &[
            ("client_id", client_id),
            ("scope", &scope),
            ("redirect_uri", &redirect_uri),
            ("state", &created.state),
        ],
    ) {
        Ok(url) => url,
        Err(answer) => return answer,
    };
    authorization_answer(&url, &created.set_cookie)
}

/// `GET /microsoft-teams/admin-consent/callback`: the consent screen's answer
/// (leg 1) or the admin's sign-in (leg 2), each ending on the page the flow
/// started from.
pub(crate) async fn admin_consent_callback(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    query: &HashMap<String, String>,
) -> Response {
    let provider = ConnectProvider::MicrosoftTeams;
    let Some(record) = oauth_state::consume_oauth_state(
        state.oauth_state_cache.as_ref(),
        headers,
        query.get("state").map(String::as_str),
        &[
            WorkspaceOAuthFlow::MicrosoftTeamsAdminConsent,
            WorkspaceOAuthFlow::MicrosoftTeamsAdminConsentSignIn,
        ],
        state.config.now(),
    )
    .await
    else {
        return answer_refusal(state, provider, None, &unusable_link());
    };
    let finished =
        match started_by_may_manage(state, &record, TEAMS_CONNECT_PERMISSION_MESSAGE).await {
            Ok(()) => finish_admin_consent(state, headers, query, &record).await,
            Err(refusal) => Err(refusal),
        };
    finished.unwrap_or_else(|refusal| answer_refusal(state, provider, Some(&record), &refusal))
}

async fn finish_admin_consent(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    query: &HashMap<String, String>,
    record: &WorkspaceOAuthStateRecord,
) -> Result<Response, Refusal> {
    let app = &state.teams_connect;
    if app.credentials().is_none() {
        return Err(refused(
            ConnectCallbackError::NotConfigured,
            "MICROSOFT_TEAMS_APP_CLIENT_ID or MICROSOFT_TEAMS_APP_CLIENT_SECRET is not set.",
        ));
    }
    if let Some(refusal) = provider_refusal(query) {
        return Err(refusal);
    }
    if record.flow == WorkspaceOAuthFlow::MicrosoftTeamsAdminConsent {
        continue_with_sign_in(state, headers, query, record).await
    } else {
        complete_admin_consent(state, query, record).await
    }
}

/// Leg 1: the tenant the consent screen names only chooses where the admin
/// signs in; a new state pins the flow to it (`continueAdminConsentWithSignIn`).
async fn continue_with_sign_in(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    query: &HashMap<String, String>,
    record: &WorkspaceOAuthStateRecord,
) -> Result<Response, Refusal> {
    let app = &state.teams_connect;
    let tenant = query
        .get("tenant")
        .map(|tenant| tenant.trim().to_ascii_lowercase())
        .filter(|tenant| is_tenant_id(tenant))
        .ok_or_else(|| {
            could_not_finish("The admin consent callback named no Microsoft 365 tenant.")
        })?;
    if !query
        .get("admin_consent")
        .is_some_and(|consent| consent.eq_ignore_ascii_case("true"))
    {
        return Err(refused(
            ConnectCallbackError::Cancelled,
            "Microsoft did not report admin consent as granted.",
        ));
    }
    if record
        .tenant_id
        .as_deref()
        .is_some_and(|connected| !connected.eq_ignore_ascii_case(&tenant))
    {
        return Err(refused(
            ConnectCallbackError::TeamsOtherTenant,
            format!(
                "Admin consent came back for tenant {tenant}, but project {} is connected to tenant {}.",
                record.project_id,
                record.tenant_id.as_deref().unwrap_or_default()
            ),
        ));
    }
    let authority = app.authority_url(Some(&tenant))?;
    let created = oauth_state::create_oauth_state_for_tenant(
        state.oauth_state_cache.as_ref(),
        &state.config,
        headers,
        WorkspaceOAuthFlow::MicrosoftTeamsAdminConsentSignIn,
        &record.project_id,
        &record.user_id,
        record.start_page,
        true,
        Some(tenant),
    )
    .await
    .map_err(could_not_finish)?;
    let client_id = app.client_id.as_deref().unwrap_or_default();
    let redirect_uri = admin_consent_redirect_uri(state);
    let scopes = app.admin_consent_sign_in_scopes();
    let nonce = created.oidc_nonce.clone().unwrap_or_default();
    let url = with_query(
        &format!("{authority}/oauth2/v2.0/authorize"),
        &[
            ("client_id", client_id),
            ("response_type", "code"),
            ("redirect_uri", &redirect_uri),
            ("response_mode", "query"),
            ("scope", &scopes),
            ("state", &created.state),
            ("nonce", &nonce),
        ],
    )
    .map_err(|_| could_not_finish("The sign-in address could not be made."))?;
    let mut answer = oauth_state::redirect_response(&url);
    if let Ok(cookie) = HeaderValue::from_str(&created.set_cookie) {
        answer.headers_mut().append(header::SET_COOKIE, cookie);
    }
    Ok(answer)
}

/// Leg 2: the sign-in's ID token proves the tenant; only then is its Graph
/// token fetched and the project bound to it (`completeAdminConsent`).
async fn complete_admin_consent(
    state: &PlatformDomainState,
    query: &HashMap<String, String>,
    record: &WorkspaceOAuthStateRecord,
) -> Result<Response, Refusal> {
    let app = &state.teams_connect;
    let (client_id, client_secret) = app
        .credentials()
        .ok_or_else(|| refused(ConnectCallbackError::NotConfigured, "no app credentials"))?;
    let (Some(code), Some(pinned_tenant), Some(nonce)) = (
        query.get("code").filter(|code| !code.is_empty()),
        record.tenant_id.as_deref(),
        record.oidc_nonce.as_deref(),
    ) else {
        return Err(could_not_finish(
            "Microsoft returned no sign-in for the admin consent.",
        ));
    };
    let redirect_uri = admin_consent_redirect_uri(state);
    let scopes = app.admin_consent_sign_in_scopes();
    let signed_in = token_request(
        app,
        Some(pinned_tenant),
        &[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("redirect_uri", &redirect_uri),
            ("scope", &scopes),
        ],
        "the admin consent sign-in code exchange",
    )
    .await?;
    let tenant = verified_tenant_of_id_token(
        app,
        signed_in.get("id_token").and_then(Value::as_str),
        pinned_tenant,
        nonce,
        Utc::now().timestamp(),
    )?;

    // The organization's name and domain, with the admin's own token: best effort.
    let organization = match signed_in
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
    {
        Some(token) => graph_read(
            app,
            &app.graph_url("/organization?$select=id,displayName,verifiedDomains"),
            token,
            "the organization read",
        )
        .await
        .ok()
        .and_then(|answer| read_organization(&answer, &tenant)),
        None => None,
    };

    let pool = state
        .store
        .pg_pool()
        .ok_or_else(|| could_not_finish("No database to keep the connection in."))?;
    let (project, user) = (
        Uuid::parse_str(&record.project_id).map_err(|err| could_not_finish(err.to_string()))?,
        Uuid::parse_str(&record.user_id).map_err(|err| could_not_finish(err.to_string()))?,
    );
    let existing = project_connection(pool, project)
        .await
        .map_err(|err| could_not_finish(err.to_string()))?;
    let (app_access_token, expires_at) = app_token(
        app,
        &tenant,
        "the Graph app token request after admin consent",
    )
    .await?;

    // The teams the person who consented signed in with, else the tenant's.
    let user_teams: Option<Value> = sqlx::query_scalar(
        r#"SELECT "miscData"->'availableTeams' FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "userId" = $2 AND "workspaceType" = 'MicrosoftTeams'
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project)
    .bind(user)
    .fetch_optional(pool)
    .await
    .map_err(|err| could_not_finish(err.to_string()))?
    .flatten();
    let mut available_teams = user_teams
        .and_then(|teams| teams.as_object().cloned())
        .unwrap_or_default();
    if available_teams.is_empty() {
        let teams = tenant_teams(
            app,
            &app_access_token,
            app.graph_url("/teams?$select=id,displayName"),
        )
        .await?;
        if teams.is_empty() {
            return Err(refused(
                ConnectCallbackError::TeamsNoTeams,
                format!("Microsoft 365 tenant {tenant} has no teams."),
            ));
        }
        available_teams = teams_by_id(&teams);
    }

    // The app token is kept as the token only: miscData is readable by every Viewer.
    let mut misc_data = existing.map(|c| c.misc_data).unwrap_or_default();
    misc_data.insert("tenantId".to_owned(), json!(tenant));
    if let Some((name, domain)) = organization {
        if let Some(name) = name {
            misc_data.insert("organizationName".to_owned(), json!(name));
        }
        if let Some(domain) = domain {
            misc_data.insert("organizationDomain".to_owned(), json!(domain));
        }
    }
    misc_data.insert("adminConsentGranted".to_owned(), json!(true));
    misc_data.insert(
        "adminConsentGrantedAt".to_owned(),
        json!(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
    );
    misc_data.insert("adminConsentGrantedBy".to_owned(), json!(record.user_id));
    misc_data.insert("availableTeams".to_owned(), Value::Object(available_teams));
    misc_data.insert("botId".to_owned(), json!(client_id));

    let encrypted = encrypt_secret(&app_access_token, &state.config.encryption_secret);
    save_project_connection(
        pool,
        project,
        &tenant,
        &encrypted,
        expires_at,
        &Value::Object(misc_data),
    )
    .await?;
    let page = oauth_state::page_url(
        &state.config,
        ConnectProvider::MicrosoftTeams,
        &record.project_id,
        record.start_page,
        &[("adminConsent", "success"), ("tenantId", tenant.as_str())],
    );
    Ok(oauth_state::redirect_response(&page))
}

/// `GET /microsoft-teams/sign-in-url`: where the caller signs in with their
/// Microsoft Teams account - the project's organization, else the app's,
/// else any organization (the route's member check ran first).
pub(crate) async fn sign_in_url(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    query: &HashMap<String, String>,
) -> Response {
    let app = &state.teams_connect;
    let (project, user) = match caller_ids(headers) {
        Ok(ids) => ids,
        Err(answer) => return answer,
    };
    let Some(client_id) = app.client_id.as_deref() else {
        return json_error_response(StatusCode::BAD_REQUEST, CLIENT_ID_NOT_SET);
    };
    let payload = if let Some(raw_token) = query.get(CONNECT_REQUEST_QUERY_PARAM) {
        let valid = oauth_state::peek_connect_request(
            state.workspace_cache.as_ref(),
            state.config.now(),
            raw_token,
            "MicrosoftTeams",
            &project.to_string(),
        )
        .await;
        if valid.is_none() {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                TEAMS_CONNECT_REQUEST_GONE_MESSAGE,
            );
        }
        let mut map = Map::new();
        map.insert(
            "connectToken".to_owned(),
            Value::String(raw_token.trim().to_owned()),
        );
        Some(map)
    } else {
        None
    };
    let project_tenant = match state.store.pg_pool() {
        Some(pool) => match project_connection(pool, project).await {
            Ok(connection) => connection.and_then(|c| c.tenant),
            Err(err) => return answer_unexplained(err, ErrorField::Message),
        },
        None => None,
    };
    let tenant = sign_in_tenant(project_tenant.as_deref(), app.app_tenant_id.as_deref());
    let authority = match app.authority_url(tenant.as_deref()) {
        Ok(authority) => authority,
        Err(refusal) => return json_error_response(StatusCode::BAD_REQUEST, refusal.reason),
    };
    let created = match oauth_state::create_oauth_state_for_tenant_with_payload(
        state.oauth_state_cache.as_ref(),
        &state.config,
        headers,
        WorkspaceOAuthFlow::MicrosoftTeamsUserSignIn,
        &project.to_string(),
        &user.to_string(),
        ConnectStartPage::from_query(query.get("from").map(String::as_str)),
        false,
        payload,
        tenant,
    )
    .await
    {
        Ok(created) => created,
        Err(err) => return answer_unexplained(err, ErrorField::Message),
    };
    let redirect_uri = user_sign_in_redirect_uri(state);
    let scopes = app.user_sign_in_scopes();
    let url = match with_query(
        &format!("{authority}/oauth2/v2.0/authorize"),
        &[
            ("client_id", client_id),
            ("response_type", "code"),
            ("redirect_uri", &redirect_uri),
            ("response_mode", "query"),
            ("scope", &scopes),
            ("state", &created.state),
        ],
    ) {
        Ok(url) => url,
        Err(answer) => return answer,
    };
    authorization_answer(&url, &created.set_cookie)
}

/// `GET /microsoft-teams/auth`: the person's sign-in, exchanged where
/// Microsoft issued it, kept as their account in the project.
pub(crate) async fn user_sign_in_callback(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    query: &HashMap<String, String>,
) -> Response {
    let provider = ConnectProvider::MicrosoftTeams;
    let Some(record) = oauth_state::consume_oauth_state(
        state.oauth_state_cache.as_ref(),
        headers,
        query.get("state").map(String::as_str),
        &[WorkspaceOAuthFlow::MicrosoftTeamsUserSignIn],
        state.config.now(),
    )
    .await
    else {
        return answer_refusal(state, provider, None, &unusable_link());
    };
    let finished = match started_by_is_member(state, &record).await {
        Ok(()) => finish_user_sign_in(state, query, &record).await,
        Err(refusal) => Err(refusal),
    };
    finished.unwrap_or_else(|refusal| answer_refusal(state, provider, Some(&record), &refusal))
}

async fn finish_user_sign_in(
    state: &PlatformDomainState,
    query: &HashMap<String, String>,
    record: &WorkspaceOAuthStateRecord,
) -> Result<Response, Refusal> {
    let app = &state.teams_connect;
    let (client_id, client_secret) = app.credentials().ok_or_else(|| {
        refused(
            ConnectCallbackError::NotConfigured,
            "MICROSOFT_TEAMS_APP_CLIENT_ID or MICROSOFT_TEAMS_APP_CLIENT_SECRET is not set.",
        )
    })?;
    if let Some(refusal) = provider_refusal(query) {
        return Err(refusal);
    }
    let code = query
        .get("code")
        .filter(|code| !code.is_empty())
        .ok_or_else(|| could_not_finish("Microsoft sent no authorization code back."))?;
    let pool = state
        .store
        .pg_pool()
        .ok_or_else(|| could_not_finish("No database to keep the account in."))?;
    let (project, user) = (
        Uuid::parse_str(&record.project_id).map_err(|err| could_not_finish(err.to_string()))?,
        Uuid::parse_str(&record.user_id).map_err(|err| could_not_finish(err.to_string()))?,
    );
    let connection = project_connection(pool, project)
        .await
        .map_err(|err| could_not_finish(err.to_string()))?;
    if is_other_tenant(
        record.tenant_id.as_deref(),
        connection.as_ref().and_then(|c| c.tenant.as_deref()),
    ) {
        return Err(refused(
            ConnectCallbackError::TeamsOtherTenant,
            "The sign-in went to another tenant than the project is connected to now.",
        ));
    }
    let redirect_uri = user_sign_in_redirect_uri(state);
    let scopes = app.user_sign_in_scopes();
    let signed_in = token_request(
        app,
        record.tenant_id.as_deref(),
        &[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("redirect_uri", &redirect_uri),
            ("scope", &scopes),
        ],
        "the sign-in code exchange",
    )
    .await?;
    let access_token = signed_in
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| could_not_finish("Microsoft returned no access token for the sign-in."))?;
    let profile = graph_read(
        app,
        &app.graph_url("/me"),
        access_token,
        "the profile read after sign-in",
    )
    .await?;
    let teams_user_id = profile
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| could_not_finish("Microsoft's profile named no account."))?;
    // Started from a Connect button in Microsoft Teams: verify the Microsoft account signed in
    // matches the Entra object ID that pressed it BEFORE saving any account link.
    let connect_token = record
        .payload
        .as_ref()
        .and_then(|p| p.get("connectToken"))
        .and_then(Value::as_str);
    let peeked_connect_request = match connect_token {
        Some(token) => {
            oauth_state::peek_connect_request(
                state.workspace_cache.as_ref(),
                state.config.now(),
                token,
                "MicrosoftTeams",
                &record.project_id,
            )
            .await
        }
        None => None,
    };
    if let Some(ref req) = peeked_connect_request {
        if !req.workspace_user_id.eq_ignore_ascii_case(teams_user_id) {
            return Err(refused(
                ConnectCallbackError::TeamsOtherAccount,
                "The Microsoft account signed in is not the one that pressed the Connect button.",
            ));
        }
    }
    let email = profile
        .get("mail")
        .and_then(Value::as_str)
        .filter(|mail| !mail.is_empty())
        .or_else(|| profile.get("userPrincipalName").and_then(Value::as_str));
    let misc_data = json!({
        "userId": teams_user_id,
        "displayName": profile.get("displayName").cloned().unwrap_or(Value::Null),
        "email": email,
    });
    let encrypted = encrypt_secret(access_token, &state.config.encryption_secret);
    save_person_link(
        pool,
        project,
        user,
        "MicrosoftTeams",
        teams_user_id,
        &encrypted,
        &misc_data,
    )
    .await
    .map_err(|err| could_not_finish(err.to_string()))?;

    let connect_outcome = match connect_token {
        Some(token) => {
            let spent = if peeked_connect_request.is_some() {
                oauth_state::take_connect_request(
                    state.workspace_lock_cache.as_ref(),
                    state.config.now(),
                    token,
                    "MicrosoftTeams",
                    &record.project_id,
                )
                .await
            } else {
                None
            };
            match spent {
                None => Some(ConnectRequestOutcome::Expired),
                Some(request) => {
                    let (outcome, answer) =
                        oauth_state::complete_connect_request(state, pool, project, user, &request)
                            .await;
                    let is_told = match &request.teams {
                        Some(place) => answer_where_pressed(app, place, &answer).await,
                        None => true,
                    };
                    Some(if outcome.points_to_chat_answer() && !is_told {
                        ConnectRequestOutcome::NotAnswered
                    } else {
                        outcome
                    })
                }
            }
        }
        None => None,
    };

    let consented = connection
        .as_ref()
        .is_some_and(|c| c.misc_data.get("adminConsentGranted") == Some(&Value::Bool(true)));
    let mut params: Vec<(&str, &str)> = Vec::new();
    if consented {
        // Admin consent granted already: the teams are read again.
        refresh_teams(state, project, Some(user)).await?;
    } else {
        params.push(("needAdminConsent", "true"));
    }
    if let Some(outcome) = connect_outcome {
        params.push((CONNECT_REQUEST_OUTCOME_QUERY_PARAM, outcome.as_str()));
    }
    let page = oauth_state::page_url(
        &state.config,
        ConnectProvider::MicrosoftTeams,
        &record.project_id,
        record.start_page,
        &params,
    );
    Ok(oauth_state::redirect_response(&page))
}

/// Says `answer` in the conversation where somebody pressed a button before they connected their
/// account. False when it was not said there.
async fn answer_where_pressed(
    app: &TeamsConnectApp,
    place: &WorkspaceConnectRequestTeamsPlace,
    answer: &ChatAnswer,
) -> bool {
    let Some((client_id, client_secret)) = app.credentials() else {
        return false;
    };
    let teams = app.client();
    let sent = async {
        let tenant = app.app_tenant_id.as_deref().unwrap_or(BOT_FRAMEWORK_TENANT);
        let token = teams.get_bot_access_token(tenant, client_id, client_secret);
        answer.post_in_teams(&teams, &token.await?, place).await
    }
    .await;
    if let Err(error) = &sent {
        tracing::warn!(%error, "Could not answer in Microsoft Teams what was pressed there before the account was connected.");
    }
    sent.is_ok()
}

/// `MicrosoftTeamsUtil.refreshTeams`: the teams of the person's account, read
/// with the tenant's app token (`/users/{email}/joinedTeams`), else every team
/// of the tenant; kept on the connection as `availableTeams`.
async fn refresh_teams(
    state: &PlatformDomainState,
    project: Uuid,
    user: Option<Uuid>,
) -> Result<Map<String, Value>, Refusal> {
    let app = &state.teams_connect;
    let pool = state
        .store
        .pg_pool()
        .ok_or_else(|| could_not_finish("No database to read the connection from."))?;
    let connection = project_connection(pool, project)
        .await
        .map_err(|err| could_not_finish(err.to_string()))?
        .ok_or_else(|| {
            could_not_finish("Microsoft Teams integration not found for this project")
        })?;
    let tenant = connection
        .tenant
        .clone()
        .ok_or_else(|| could_not_finish("Microsoft Teams tenant ID not found for this project"))?;
    let (token, _) = app_token(app, &tenant, "the Graph app token request").await?;

    let mut teams: Vec<Value> = Vec::new();
    if let Some(user) = user {
        let email: Option<String> = sqlx::query_scalar(
            r#"SELECT "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(user)
        .fetch_optional(pool)
        .await
        .map_err(|err| could_not_finish(err.to_string()))?
        .flatten();
        if let Some(email) = email.filter(|email| !email.is_empty()) {
            let encoded: String = url::form_urlencoded::byte_serialize(email.as_bytes()).collect();
            if let Ok(answer) = graph_read(
                app,
                &app.graph_url(&format!("/users/{encoded}/joinedTeams")),
                &token,
                "the joined teams read",
            )
            .await
            {
                teams = answer
                    .get("value")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
            }
        }
    }
    if teams.is_empty() {
        teams = tenant_teams(app, &token, app.graph_url("/teams")).await?;
    }
    let available = teams_by_id(&teams);
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = COALESCE("miscData", '{}'::jsonb)
                   || jsonb_build_object('availableTeams', $2::jsonb, 'tenantId', $3::text),
               "workspaceProjectId" = $3, "updatedAt" = NOW(), "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(connection.id)
    .bind(Value::Object(available.clone()))
    .bind(&tenant)
    .execute(pool)
    .await
    .map_err(|err| could_not_finish(err.to_string()))?;
    Ok(available)
}

/// `GET /microsoft-teams/teams` and `POST /microsoft-teams/refresh-teams`:
/// the project's teams, read again (the route's member check ran first).
pub(crate) async fn list_teams(state: &PlatformDomainState, headers: &RequestHeaders) -> Response {
    let (project, user) = match caller_ids(headers) {
        Ok(ids) => ids,
        Err(answer) => return answer,
    };
    if state.store.pg_pool().is_none() {
        return Json(json!({ "teams": [] })).into_response();
    }
    match refresh_teams(state, project, Some(user)).await {
        Ok(teams) => Json(json!({
            "teams": teams
                .values()
                .map(|team| json!({ "id": team["id"], "name": team["name"] }))
                .collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(refusal) => {
            tracing::info!(
                "The project's Microsoft Teams teams were not read: {}",
                refusal.for_the_log()
            );
            json_error_response(StatusCode::BAD_REQUEST, refusal.reason)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oauth_state::ConnectStartPage;
    use axum::routing::{get, post};
    use axum::Router;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn jwt_with(claims: &Value) -> String {
        let h = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
        let p = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
        format!("{h}.{p}.sig")
    }

    #[test]
    fn tenant_id_token_org_and_teams_helpers_cover_all_validation_branches() {
        let default_app = TeamsConnectApp::for_cloud(MicrosoftTeamsCloud::Commercial);
        let _default_client = default_app.client();

        let mut custom_app = TeamsConnectApp::for_cloud(MicrosoftTeamsCloud::Commercial);
        custom_app.client_id = Some("app-cid".to_string());
        custom_app.sign_in_origin = "http://127.0.0.1:9999".to_string();
        custom_app.graph_origin = "http://127.0.0.1:9999".to_string();
        let custom_client = custom_app.client();
        assert_eq!(
            custom_client.sign_in_origin_override.as_deref(),
            Some("http://127.0.0.1:9999")
        );

        // read_tenant & is_other_tenant.
        assert_eq!(read_tenant(None), None);
        assert_eq!(read_tenant(Some("   ")), None);
        assert_eq!(read_tenant(Some(&"a".repeat(MAX_TENANT_LENGTH + 1))), None);
        assert_eq!(
            read_tenant(Some("Contoso.OnMicrosoft.com")),
            Some("contoso.onmicrosoft.com".to_string())
        );
        let tid_a = "11111111-1111-1111-1111-111111111111";
        let tid_b = "22222222-2222-2222-2222-222222222222";
        assert!(is_other_tenant(Some(tid_a), Some(tid_b)));
        assert!(!is_other_tenant(Some(tid_a), Some(tid_a)));
        assert!(!is_other_tenant(Some("contoso.com"), Some(tid_a)));
        assert!(!is_other_tenant(None, Some(tid_a)));

        // verified_tenant_of_id_token across every error branch + success.
        let now = 1_800_000_000i64;
        assert!(verified_tenant_of_id_token(&custom_app, None, tid_a, "n1", now).is_err());
        assert!(verified_tenant_of_id_token(&custom_app, Some("bad"), tid_a, "n1", now).is_err());
        assert!(
            verified_tenant_of_id_token(&custom_app, Some("a.***bad***.c"), tid_a, "n1", now)
                .is_err()
        );
        let no_tid = jwt_with(&json!({"aud": "app-cid"}));
        assert!(verified_tenant_of_id_token(&custom_app, Some(&no_tid), tid_a, "n1", now).is_err());
        let bad_aud = jwt_with(&json!({"tid": tid_a, "aud": "other"}));
        assert!(
            verified_tenant_of_id_token(&custom_app, Some(&bad_aud), tid_a, "n1", now).is_err()
        );
        let bad_iss = jwt_with(&json!({"tid": tid_a, "aud": "app-cid", "iss": "https://evil"}));
        assert!(
            verified_tenant_of_id_token(&custom_app, Some(&bad_iss), tid_a, "n1", now).is_err()
        );
        let good_iss = custom_app.issuer(tid_a);
        let bad_nonce =
            jwt_with(&json!({"tid": tid_a, "aud": "app-cid", "iss": good_iss, "nonce": "wrong"}));
        assert!(
            verified_tenant_of_id_token(&custom_app, Some(&bad_nonce), tid_a, "n1", now).is_err()
        );
        let expired = jwt_with(
            &json!({"tid": tid_a, "aud": "app-cid", "iss": good_iss, "nonce": "n1", "exp": now - 10}),
        );
        assert!(
            verified_tenant_of_id_token(&custom_app, Some(&expired), tid_a, "n1", now).is_err()
        );
        let other_tid = jwt_with(
            &json!({"tid": tid_b, "aud": "app-cid", "iss": custom_app.issuer(tid_b), "nonce": "n1", "exp": now + 60}),
        );
        assert_eq!(
            verified_tenant_of_id_token(&custom_app, Some(&other_tid), tid_a, "n1", now)
                .err()
                .map(|r| r.code),
            Some(ConnectCallbackError::TeamsOtherTenant)
        );
        let good_tok = jwt_with(
            &json!({"tid": tid_a, "aud": "app-cid", "iss": good_iss, "nonce": "n1", "exp": now + 60}),
        );
        assert_eq!(
            verified_tenant_of_id_token(&custom_app, Some(&good_tok), tid_a, "n1", now)
                .ok()
                .as_deref(),
            Some(tid_a)
        );

        // read_organization fallback order (isInitial, first) + control char stripping + teams_by_id.
        let org_initial = json!({
            "value": [{
                "id": tid_a,
                "displayName": "Acme\nCorp",
                "verifiedDomains": [
                    {"name": "plain.test", "isDefault": false, "isInitial": false},
                    {"name": "init.onmicrosoft.com", "isDefault": false, "isInitial": true}
                ]
            }]
        });
        assert_eq!(
            read_organization(&org_initial, tid_a),
            Some((
                Some("Acme Corp".to_string()),
                Some("init.onmicrosoft.com".to_string())
            ))
        );
        let org_first = json!({
            "value": [{
                "id": tid_a,
                "verifiedDomains": [
                    {"name": "first.example.com", "isDefault": false, "isInitial": false}
                ]
            }]
        });
        assert_eq!(
            read_organization(&org_first, tid_a),
            Some((None, Some("first.example.com".to_string())))
        );

        let by_id = teams_by_id(&[
            json!({"displayName": "No ID"}),
            json!({"id": "t-1", "displayName": ""}),
            json!({"id": "t-2", "displayName": "Ops"}),
        ]);
        assert_eq!(by_id.len(), 2);
        assert_eq!(by_id["t-1"]["name"], "Unnamed Team");
        assert_eq!(by_id["t-2"]["name"], "Ops");
    }

    #[tokio::test]
    async fn teams_http_error_pagination_and_different_tenant_refusal_paths() -> TestResult {
        let app_router = Router::new()
            .route(
                "/11111111-1111-1111-1111-111111111111/oauth2/v2.0/token",
                post(|body: String| async move {
                    if body.contains("code=empty-token") {
                        return (StatusCode::OK, Json(json!({ "access_token": "" })));
                    }
                    if body.contains("code=empty-profile") {
                        return (
                            StatusCode::OK,
                            Json(json!({ "access_token": "tok-empty-profile" })),
                        );
                    }
                    if body.contains("code=ok-user")
                        || body.contains("grant_type=client_credentials")
                    {
                        return (
                            StatusCode::OK,
                            Json(json!({ "access_token": "tok-ok", "expires_in": 3600 })),
                        );
                    }
                    (StatusCode::BAD_GATEWAY, Json(json!({})))
                }),
            )
            .route(
                "/v1.0/me",
                get(|headers: axum::http::HeaderMap| async move {
                    let auth = headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth.contains("tok-empty-profile") {
                        return Json(json!({ "displayName": "NoId" }));
                    }
                    Json(json!({
                        "id": "entra-user-1",
                        "displayName": "Alice",
                        "userPrincipalName": "alice@corp.test"
                    }))
                }),
            )
            .route(
                "/v1.0/users/{email}/joinedTeams",
                get(|| async { Json(json!({ "value": [] })) }),
            )
            .route(
                "/v1.0/teams",
                get(|| async {
                    Json(json!({
                        "value": [{ "id": "team-g1", "displayName": "Core Ops" }]
                    }))
                }),
            )
            .route(
                "/v1.0/fail",
                get(|| async { (StatusCode::FORBIDDEN, Json(json!({}))) }),
            )
            .route(
                "/v1.0/loop",
                get(|headers: axum::http::HeaderMap| async move {
                    let host = headers
                        .get(axum::http::header::HOST)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("127.0.0.1");
                    Json(json!({
                        "value": [{"id": "t1", "displayName": "Page"}],
                        "@odata.nextLink": format!("http://{host}/v1.0/loop")
                    }))
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app_router).await;
        });

        let mut app = TeamsConnectApp::for_cloud(MicrosoftTeamsCloud::Commercial);
        app.client_id = Some("cid".to_string());
        app.client_secret = Some("sec".to_string());
        app.sign_in_origin = origin.clone();
        app.graph_origin = origin.clone();
        app.ssrf_policy = ou_http_kit::ssrf::SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![ou_http_kit::ssrf::AllowlistEntry::ExactHost(
                "127.0.0.1".to_string(),
            )],
            ..ou_http_kit::ssrf::SsrfPolicy::default()
        };

        assert!(
            token_request(&app, Some("11111111-1111-1111-1111-111111111111"), &[], "t")
                .await
                .is_err()
        );
        assert!(graph_read(&app, &app.graph_url("/fail"), "tok", "g")
            .await
            .is_err());
        // Pagination caps at MAX_PAGES without infinite loop.
        let paged = tenant_teams(&app, "tok", app.graph_url("/loop"))
            .await
            .map_err(|r| format!("unexpected refusal: {:?}", r.code))?;
        assert_eq!(paged.len(), MAX_PAGES);

        // Missing credentials in app_token returns NotConfigured.
        let uncfg = TeamsConnectApp::for_cloud(MicrosoftTeamsCloud::Commercial);
        assert_eq!(
            app_token(&uncfg, "11111111-1111-1111-1111-111111111111", "app")
                .await
                .err()
                .map(|r| r.code),
            Some(ConnectCallbackError::NotConfigured)
        );

        // admin_consent_url missing client_id & finish_admin_consent error branches.
        let state = Arc::new(PlatformDomainState::in_memory());
        let anon_hdrs =
            crate::connect_callback::tests::anonymous_request_headers(Arc::clone(&state)).await?;
        let rec = WorkspaceOAuthStateRecord {
            flow: WorkspaceOAuthFlow::MicrosoftTeamsAdminConsent,
            project_id: Uuid::new_v4().to_string(),
            user_id: Uuid::new_v4().to_string(),
            start_page: ConnectStartPage::ProjectSettings,
            browser_binding_hash: String::new(),
            expires_at: None,
            expires_at_ms: None,
            tenant_id: Some("11111111-1111-1111-1111-111111111111".to_string()),
            oidc_nonce: Some("n1".to_string()),
            payload: None,
        };
        assert_eq!(
            finish_admin_consent(&state, &anon_hdrs, &HashMap::new(), &rec)
                .await
                .err()
                .map(|r| r.code),
            Some(ConnectCallbackError::NotConfigured)
        );
        let state_cfg = PlatformDomainState {
            teams_connect: app.clone(),
            ..PlatformDomainState::in_memory()
        };
        let mut denied = HashMap::new();
        denied.insert("error".to_string(), "access_denied".to_string());
        assert_eq!(
            finish_admin_consent(&state_cfg, &anon_hdrs, &denied, &rec)
                .await
                .err()
                .map(|r| r.code),
            Some(ConnectCallbackError::Cancelled)
        );
        let mut no_consent = HashMap::new();
        no_consent.insert(
            "tenant".to_string(),
            "11111111-1111-1111-1111-111111111111".to_string(),
        );
        no_consent.insert("admin_consent".to_string(), "false".to_string());
        assert_eq!(
            finish_admin_consent(&state_cfg, &anon_hdrs, &no_consent, &rec)
                .await
                .err()
                .map(|r| r.code),
            Some(ConnectCallbackError::Cancelled)
        );
        let mut wrong_tenant = HashMap::new();
        wrong_tenant.insert(
            "tenant".to_string(),
            "22222222-2222-2222-2222-222222222222".to_string(),
        );
        wrong_tenant.insert("admin_consent".to_string(), "true".to_string());
        assert_eq!(
            finish_admin_consent(&state_cfg, &anon_hdrs, &wrong_tenant, &rec)
                .await
                .err()
                .map(|r| r.code),
            Some(ConnectCallbackError::TeamsOtherTenant)
        );

        // save_project_connection + user_sign_in_callback + finish_user_sign_in + refresh_teams + list_teams.
        assert_eq!(
            user_sign_in_callback(&state, &anon_hdrs, &HashMap::new())
                .await
                .status(),
            StatusCode::FOUND
        );
        assert_eq!(
            list_teams(&state, &anon_hdrs).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let dummy_proj = Uuid::new_v4();
        let dummy_user = Uuid::new_v4();
        let authed_no_pg = crate::connect_callback::tests::session_request_headers(
            Arc::clone(&state),
            &dummy_user.to_string(),
            Some(&dummy_proj.to_string()),
            &["ProjectOwner"],
            false,
        )
        .await?;
        assert_eq!(
            list_teams(&state, &authed_no_pg).await.status(),
            StatusCode::OK
        );

        // finish_user_sign_in error branches without PG.
        assert_eq!(
            finish_user_sign_in(&state, &HashMap::new(), &rec)
                .await
                .err()
                .map(|r| r.code),
            Some(ConnectCallbackError::NotConfigured)
        );
        assert_eq!(
            finish_user_sign_in(&state_cfg, &denied, &rec)
                .await
                .err()
                .map(|r| r.code),
            Some(ConnectCallbackError::Cancelled)
        );
        assert_eq!(
            finish_user_sign_in(&state_cfg, &HashMap::new(), &rec)
                .await
                .err()
                .map(|r| r.code),
            Some(ConnectCallbackError::CouldNotFinish)
        );
        let mut with_code = HashMap::new();
        with_code.insert("code".to_string(), "ok-user".to_string());
        assert_eq!(
            finish_user_sign_in(&state_cfg, &with_code, &rec)
                .await
                .err()
                .map(|r| r.code),
            Some(ConnectCallbackError::CouldNotFinish)
        );

        if let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? {
            let proj = Uuid::new_v4();
            let usr = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'TConn', $2)"#,
            )
            .bind(proj)
            .bind(format!("tc-{}", proj.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, $2, 'Alice', $3)"#,
            )
            .bind(usr)
            .bind(format!("alice-{}@corp.test", usr.simple()))
            .bind(format!("alice-{}", usr.simple()))
            .execute(&pool)
            .await?;

            let base_pg = PlatformDomainState::in_memory();
            let pg_store = crate::pg_store::PgPlatformStore::new(pool.clone(), &base_pg.config);
            let pg_state = Arc::new(PlatformDomainState {
                store: Arc::new(pg_store),
                teams_connect: app.clone(),
                ..base_pg
            });

            // refresh_teams fails when no project connection exists yet.
            assert!(refresh_teams(&pg_state, proj, Some(usr)).await.is_err());

            save_project_connection(
                &pool,
                proj,
                "11111111-1111-1111-1111-111111111111",
                "enc1",
                Utc::now(),
                &json!({}),
            )
            .await
            .map_err(|r| r.reason)?;
            assert!(save_project_connection(
                &pool,
                proj,
                "22222222-2222-2222-2222-222222222222",
                "enc2",
                Utc::now(),
                &json!({}),
            )
            .await
            .is_err());

            let mk_user_rec = |tenant: &str, payload| WorkspaceOAuthStateRecord {
                flow: WorkspaceOAuthFlow::MicrosoftTeamsUserSignIn,
                project_id: proj.to_string(),
                user_id: usr.to_string(),
                start_page: ConnectStartPage::UserSettings,
                browser_binding_hash: String::new(),
                expires_at: None,
                expires_at_ms: None,
                tenant_id: Some(tenant.to_string()),
                oidc_nonce: None,
                payload,
            };

            // Wrong tenant -> TeamsOtherTenant.
            assert_eq!(
                finish_user_sign_in(
                    &pg_state,
                    &with_code,
                    &mk_user_rec("22222222-2222-2222-2222-222222222222", None),
                )
                .await
                .err()
                .map(|r| r.code),
                Some(ConnectCallbackError::TeamsOtherTenant)
            );

            // Empty access token -> CouldNotFinish.
            let mut empty_tok = HashMap::new();
            empty_tok.insert("code".to_string(), "empty-token".to_string());
            assert_eq!(
                finish_user_sign_in(
                    &pg_state,
                    &empty_tok,
                    &mk_user_rec("11111111-1111-1111-1111-111111111111", None),
                )
                .await
                .err()
                .map(|r| r.code),
                Some(ConnectCallbackError::CouldNotFinish)
            );

            // Empty profile id -> CouldNotFinish.
            let mut empty_prof = HashMap::new();
            empty_prof.insert("code".to_string(), "empty-profile".to_string());
            assert_eq!(
                finish_user_sign_in(
                    &pg_state,
                    &empty_prof,
                    &mk_user_rec("11111111-1111-1111-1111-111111111111", None),
                )
                .await
                .err()
                .map(|r| r.code),
                Some(ConnectCallbackError::CouldNotFinish)
            );

            // Unconsented connection -> saves link & redirects with needAdminConsent=true.
            let unconsented_resp = finish_user_sign_in(
                &pg_state,
                &with_code,
                &mk_user_rec("11111111-1111-1111-1111-111111111111", None),
            )
            .await
            .map_err(|r| r.reason)?;
            assert!(unconsented_resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .contains("needAdminConsent=true"));

            // With expired connectToken + adminConsentGranted=true -> refreshes teams & returns outcome=expired.
            sqlx::query(
                r#"UPDATE "WorkspaceProjectAuthToken"
                   SET "miscData" = '{"adminConsentGranted": true, "tenantId": "11111111-1111-1111-1111-111111111111"}'::jsonb
                   WHERE "projectId" = $1"#,
            )
            .bind(proj)
            .execute(&pool)
            .await?;
            let consented_resp = finish_user_sign_in(
                &pg_state,
                &with_code,
                &mk_user_rec(
                    "11111111-1111-1111-1111-111111111111",
                    json!({ "connectToken": "expired-tok" })
                        .as_object()
                        .cloned(),
                ),
            )
            .await
            .map_err(|r| r.reason)?;
            let loc = consented_resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            assert!(loc.contains("pressed=expired"), "{loc}");

            // list_teams with live PG returns refreshed team.
            let authed_pg = crate::connect_callback::tests::session_request_headers(
                Arc::clone(&pg_state),
                &usr.to_string(),
                Some(&proj.to_string()),
                &["ProjectOwner"],
                false,
            )
            .await?;
            assert_eq!(
                list_teams(&pg_state, &authed_pg).await.status(),
                StatusCode::OK
            );
        }

        server.abort();
        Ok(())
    }
}
