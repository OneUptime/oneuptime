//! MICROSOFT TEAMS TAGS, KEPT IN STEP WITH WHO IS ON CALL (Node's
//! `MicrosoftTeamsTags`, with `MicrosoftTeamsUtil.getValidAccessToken` and
//! `getTeamRoster`).
//!
//! Teams' answer to a Slack user group is a tag: a name in a team
//! (`@Payments on-call`) that notifies everybody it holds. What OneUptime
//! asks:
//!
//! - the team's roster, from its bot (the Bot Connector's `pagedmembers`): a
//!   tag holds only the team's members, and the roster says who they are and
//!   their email addresses, so the people on call are found without a Graph
//!   permission to read people;
//! - Microsoft Graph's teamwork tags: `GET`/`POST /teams/{team}/tags`,
//!   `GET`/`POST /teams/{team}/tags/{tag}/members` and
//!   `DELETE /teams/{team}/tags/{tag}/members/{member}`, with the
//!   application token of the project's tenant.
//!
//! The tags need the `TeamworkTag.ReadWrite.All` application permission,
//! which a Microsoft 365 admin grants with admin consent; until then Graph
//! answers 403, and the card says what to do. A tag has no "turned off":
//! with nobody on call, OneUptime takes everybody out of it. Should Teams
//! delete a tag left empty, OneUptime makes it again, under the same name,
//! when somebody is on call again.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_runtime::job_places::WaitsOutside;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::{Client, Method};
use serde_json::{json, Map, Value};
use url::Url;

use super::{
    first_chars, LeftOut, LeftOutReason, Member, Person, Problem, ProviderResult, SyncCache,
    SyncState, Target, UserGroupError, MICROSOFT_TEAMS_TAG_MAX_MEMBERS,
    MICROSOFT_TEAMS_TAG_MAX_MEMBERS_ON_CREATE, MICROSOFT_TEAMS_TAG_NAME_MAX_LENGTH,
};
use crate::teams::MicrosoftTeamsClient;
use crate::tries::WayOut;

/// JavaScript's `encodeURIComponent`: what it leaves as it is.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// The version every Microsoft Graph request names.
const GRAPH_VERSION: &str = "v1.0";

/// The most pages of tags or members read for one answer.
const MAX_PAGES: usize = 20;

/// The most people of a team's roster read (`MICROSOFT_TEAMS_MAX_ROSTER_MEMBERS`).
const MAX_ROSTER_MEMBERS: usize = 10_000;

/// A page of a team's roster, as the Bot Connector is asked for it.
const ROSTER_PAGE_SIZE: usize = 500;

/// A Graph app token is refreshed when it runs out within five minutes.
const TOKEN_REFRESH_BUFFER_SECONDS: i64 = 300;

/// What a new tag says about itself in Microsoft Teams
/// (`MICROSOFT_TEAMS_TAG_DESCRIPTION`).
pub fn microsoft_teams_tag_description(product_name: &str) -> String {
    format!("Whoever is on call right now. {product_name} keeps this tag up to date.")
}

/// A tag, as Graph tells it (`MicrosoftTeamsTagInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagInfo {
    /// Its id.
    pub id: String,
    /// Its name (`displayName`).
    pub name: String,
    /// How many people it holds; none when Graph did not say.
    pub member_count: Option<i64>,
}

/// Somebody in a tag: the tag member's own id, and who they are.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TagMember {
    member_id: String,
    aad_object_id: String,
}

/// One person of a team, as its roster tells them
/// (`MicrosoftTeamsRosterMember`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterMember {
    /// Their Microsoft Entra object id: what a tag's member is.
    pub aad_object_id: String,
    /// Their email address.
    pub email: String,
    /// Their sign-in name.
    pub user_principal_name: String,
    /// Their name.
    pub name: String,
}

/// The Microsoft Teams app this server is configured with
/// (`MICROSOFT_TEAMS_APP_CLIENT_ID`, `MICROSOFT_TEAMS_APP_CLIENT_SECRET`,
/// `MICROSOFT_TEAMS_APP_TENANT_ID`).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TeamsAppCredentials {
    /// The app's client id, which is also its bot's id.
    pub client_id: Option<String>,
    /// The app's client secret.
    pub client_secret: Option<String>,
    /// The tenant the (single-tenant) bot is registered in.
    pub tenant_id: Option<String>,
}

impl TeamsAppCredentials {
    /// The credentials, each read through `setting` (an `EnvSource`'s
    /// non-empty value of the setting it is handed).
    pub fn from_settings(setting: impl Fn(&str) -> Option<String>) -> Self {
        Self {
            client_id: setting("MICROSOFT_TEAMS_APP_CLIENT_ID"),
            client_secret: setting("MICROSOFT_TEAMS_APP_CLIENT_SECRET"),
            tenant_id: setting("MICROSOFT_TEAMS_APP_TENANT_ID"),
        }
    }

    /// Its client id and secret, when the server names both.
    pub(crate) fn client(&self) -> Option<(&str, &str)> {
        let id = self
            .client_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())?;
        let secret = self
            .client_secret
            .as_deref()
            .map(str::trim)
            .filter(|secret| !secret.is_empty())?;
        Some((id, secret))
    }

    /// The tenant its bot signs in to the Bot Framework at: its own, as Node's single-tenant bot
    /// did (`MicrosoftAppTenantId`), else the Bot Framework's.
    pub(crate) fn bot_tenant(&self) -> &str {
        self.tenant_id
            .as_deref()
            .map(str::trim)
            .filter(|tenant| !tenant.is_empty())
            .unwrap_or("botframework.com")
    }
}

/// The secret is not printed.
impl fmt::Debug for TeamsAppCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TeamsAppCredentials")
            .field("client_id", &self.client_id)
            .field("has_client_secret", &self.client_secret.is_some())
            .field("tenant_id", &self.tenant_id)
            .finish()
    }
}

/// A project's connection to Microsoft Teams, as the tags read it.
#[derive(Clone, PartialEq, Eq)]
pub struct TeamsConnection {
    /// The project.
    pub project_id: String,
    /// The tenant (`workspaceProjectId`).
    pub tenant_id: String,
    /// The Graph app token the row keeps (`authToken`, decrypted).
    pub auth_token: String,
    /// When it runs out (`authTokenExpiresAt`).
    pub auth_token_expires_at: Option<DateTime<Utc>>,
    /// The row's `miscData`: the teams OneUptime's app is in.
    pub misc_data: Value,
}

/// The token is not printed.
impl fmt::Debug for TeamsConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TeamsConnection")
            .field("project_id", &self.project_id)
            .field("tenant_id", &self.tenant_id)
            .field("auth_token_expires_at", &self.auth_token_expires_at)
            .finish_non_exhaustive()
    }
}

/// A team OneUptime's app is installed in (`MicrosoftTeamsInstalledTeam`),
/// as `miscData.installedTeams` keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledTeam {
    /// Its Microsoft Graph id.
    pub graph_team_id: String,
    /// Its thread id (`19:...@thread.tacv2`): what the bot reads it by.
    pub teams_thread_id: String,
    /// Its name, as the install named it.
    pub name: String,
    /// The Bot Framework service URL captured on install.
    pub service_url: String,
}

/// `installedTeams`, by Graph team id
/// (`MicrosoftTeamsUtil.indexInstalledTeamsByGraphTeamId`): records that
/// could not be resolved to a Graph id are left out.
pub fn installed_teams(misc_data: &Value) -> Vec<InstalledTeam> {
    let mut teams: Vec<InstalledTeam> = Vec::new();
    let Some(installed) = misc_data.get("installedTeams").and_then(Value::as_object) else {
        return teams;
    };
    for team in installed.values() {
        let text = |key: &str| {
            team.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let graph_team_id = text("graphTeamId");
        if graph_team_id.is_empty() {
            continue;
        }
        let entry = InstalledTeam {
            teams_thread_id: text("teamsThreadId"),
            name: text("name"),
            service_url: text("serviceUrl"),
            graph_team_id,
        };
        // A later record of the same team takes its place, as an index does.
        match teams
            .iter_mut()
            .find(|kept| kept.graph_team_id == entry.graph_team_id)
        {
            Some(kept) => *kept = entry,
            None => teams.push(entry),
        }
    }
    teams
}

/// Why the Bot Connector gave no roster: its answer's status, when it
/// answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RosterRefusal {
    /// The HTTP status it answered with.
    pub status: Option<u16>,
}

/// What the tags ask of Microsoft Graph and the Bot Connector.
#[derive(Clone)]
pub struct MicrosoftTeamsTags {
    http: Client,
    teams: MicrosoftTeamsClient,
    app: TeamsAppCredentials,
    service: Arc<PgService>,
}

impl fmt::Debug for MicrosoftTeamsTags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MicrosoftTeamsTags")
            .field("cloud", &self.teams.cloud)
            .field("app", &self.app)
            .finish_non_exhaustive()
    }
}

/// How a Graph request is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GraphMethod {
    Get,
    Post,
    Delete,
}

impl MicrosoftTeamsTags {
    /// The tags of `teams`' cloud, asked through `http` with the app `app`;
    /// a refreshed Graph token is kept on the project's connection through
    /// `service`.
    pub fn new(
        http: Client,
        teams: MicrosoftTeamsClient,
        app: TeamsAppCredentials,
        service: Arc<PgService>,
    ) -> Self {
        Self {
            http,
            teams,
            app,
            service,
        }
    }

    /// A Microsoft Graph address: `path` under the version every request
    /// names, on this server's cloud (`MicrosoftTeamsHosts.getGraphUrl`).
    fn graph_url(&self, path: &str) -> String {
        format!("{}/{GRAPH_VERSION}{path}", self.teams.graph_origin())
    }

    fn team_url(&self, team_id: &str) -> String {
        self.graph_url(&format!("/teams/{}", encode(team_id)))
    }

    fn tag_url(&self, team_id: &str, tag_id: &str) -> String {
        format!("{}/tags/{}", self.team_url(team_id), encode(tag_id))
    }

    /// One Graph request: its answer, or a [`UserGroupError`] saying what
    /// the refusal means for the card; `not_found` is the problem a 404 is
    /// (`MicrosoftTeamsTags.request`).
    async fn request(
        &self,
        method: GraphMethod,
        url: &str,
        access_token: &str,
        body: Option<&Value>,
        not_found: Problem,
    ) -> Result<Map<String, Value>, UserGroupError> {
        let verb = match method {
            GraphMethod::Get => Method::GET,
            GraphMethod::Delete => Method::DELETE,
            GraphMethod::Post => Method::POST,
        };
        let mut builder = self
            .http
            .request(verb, url)
            .bearer_auth(access_token)
            .header(reqwest::header::CONTENT_TYPE, "application/json");
        if method == GraphMethod::Post {
            builder = builder.json(body.unwrap_or(&json!({})));
        }
        let response = match builder.send().outside().await {
            Ok(response) => response,
            Err(err) => {
                tracing::debug!(error = %err, "Microsoft Graph did not answer a tag request.");
                return Err(UserGroupError::with_detail(Problem::Unavailable, "graph"));
            }
        };
        let status = response.status().as_u16();
        let retry_after = super::retry_after_seconds(response.headers());
        let answer: Map<String, Value> = match response.json::<Value>().await {
            Ok(Value::Object(answer)) => answer,
            _ => Map::new(),
        };
        if (200..300).contains(&status) {
            return Ok(answer);
        }
        Err(read_error(status, &answer, retry_after, not_found))
    }

    /// Every tag of a team (`MicrosoftTeamsTags.list`).
    pub async fn list(
        &self,
        access_token: &str,
        team_id: &str,
    ) -> Result<Vec<TagInfo>, UserGroupError> {
        let mut tags = Vec::new();
        let mut url = Some(format!("{}/tags", self.team_url(team_id)));
        let mut pages = 0;
        while let Some(next) = url.take() {
            if pages >= MAX_PAGES {
                break;
            }
            pages += 1;
            let answer = self
                .request(
                    GraphMethod::Get,
                    &next,
                    access_token,
                    None,
                    Problem::TeamGone,
                )
                .await?;
            tags.extend(values_of(&answer).iter().filter_map(read_tag));
            url = self.next_link(&answer);
        }
        Ok(tags)
    }

    /// The people a tag holds (`MicrosoftTeamsTags.getMembers`).
    async fn members(
        &self,
        access_token: &str,
        team_id: &str,
        tag_id: &str,
    ) -> Result<Vec<TagMember>, UserGroupError> {
        let mut members = Vec::new();
        let mut url = Some(format!("{}/members", self.tag_url(team_id, tag_id)));
        let mut pages = 0;
        while let Some(next) = url.take() {
            if pages >= MAX_PAGES {
                break;
            }
            pages += 1;
            let answer = self
                .request(GraphMethod::Get, &next, access_token, None, Problem::Gone)
                .await?;
            for value in values_of(&answer) {
                if let (Some(member_id), Some(aad_object_id)) = (
                    value.get("id").and_then(Value::as_str),
                    value.get("userId").and_then(Value::as_str),
                ) {
                    members.push(TagMember {
                        member_id: member_id.to_string(),
                        aad_object_id: aad_object_id.to_string(),
                    });
                }
            }
            url = self.next_link(&answer);
        }
        Ok(members)
    }

    /// A new tag with its first people - Teams makes no empty tag, and takes
    /// at most 25 people with a new one; the rest are added after
    /// (`MicrosoftTeamsTags.create`).
    pub async fn create(
        &self,
        access_token: &str,
        team_id: &str,
        name: &str,
        aad_object_ids: &[String],
        product_name: &str,
    ) -> Result<TagInfo, UserGroupError> {
        let first: Vec<&String> = aad_object_ids
            .iter()
            .take(MICROSOFT_TEAMS_TAG_MAX_MEMBERS_ON_CREATE)
            .collect();
        let body = json!({
            "displayName": first_chars(name, MICROSOFT_TEAMS_TAG_NAME_MAX_LENGTH),
            "description": microsoft_teams_tag_description(product_name),
            "members": first
                .iter()
                .map(|aad_object_id| json!({ "userId": aad_object_id }))
                .collect::<Vec<Value>>(),
        });
        let answer = self
            .request(
                GraphMethod::Post,
                &format!("{}/tags", self.team_url(team_id)),
                access_token,
                Some(&body),
                Problem::TeamGone,
            )
            .await?;
        let tag = read_tag(&Value::Object(answer))
            .ok_or_else(|| UserGroupError::with_detail(Problem::Refused, "no_tag_returned"))?;
        for aad_object_id in aad_object_ids.iter().skip(first.len()) {
            self.add_member(access_token, team_id, &tag.id, aad_object_id)
                .await?;
        }
        Ok(tag)
    }

    async fn add_member(
        &self,
        access_token: &str,
        team_id: &str,
        tag_id: &str,
        aad_object_id: &str,
    ) -> Result<(), UserGroupError> {
        self.request(
            GraphMethod::Post,
            &format!("{}/members", self.tag_url(team_id, tag_id)),
            access_token,
            Some(&json!({ "userId": aad_object_id })),
            Problem::Gone,
        )
        .await
        .map(|_| ())
    }

    async fn remove_member(
        &self,
        access_token: &str,
        team_id: &str,
        tag_id: &str,
        member_id: &str,
    ) -> Result<(), UserGroupError> {
        match self
            .request(
                GraphMethod::Delete,
                &format!(
                    "{}/members/{}",
                    self.tag_url(team_id, tag_id),
                    encode(member_id)
                ),
                access_token,
                None,
                Problem::Gone,
            )
            .await
        {
            Ok(_) => Ok(()),
            // Somebody took them out already.
            Err(err) if err.problem == Problem::Gone => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// The next page of a Graph answer: only this cloud's Graph is followed,
    /// so an answer cannot send the token elsewhere
    /// (`MicrosoftTeamsHosts.readGraphNextLink`).
    fn next_link(&self, answer: &Map<String, Value>) -> Option<String> {
        let next = answer
            .get("@odata.nextLink")
            .and_then(Value::as_str)
            .filter(|next| !next.is_empty())?;
        let parsed = Url::parse(next).ok()?;
        let graph = Url::parse(self.teams.graph_origin()).ok()?;
        let is_graph = parsed.scheme() == graph.scheme()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.host_str() == graph.host_str()
            && parsed.port_or_known_default() == graph.port_or_known_default();
        is_graph.then(|| parsed.to_string())
    }

    /// A Microsoft Graph token for the project's tenant
    /// (`MicrosoftTeamsUtil.getValidAccessToken`): the one the connection
    /// keeps while it lasts five more minutes, else a new one (kept on the
    /// connection), else the kept one while it may still work. None while this
    /// server's cloud is not known.
    pub async fn access_token(
        &self,
        connection: &TeamsConnection,
    ) -> Result<String, UserGroupError> {
        self.teams.check_cloud().map_err(|no_cloud| {
            // The card and the forms end the sentence themselves.
            let why = no_cloud.to_string();
            UserGroupError::with_detail(Problem::Refused, why.trim_end_matches('.'))
        })?;
        let not_connected = || UserGroupError::new(Problem::NotConnected);
        if connection.misc_data.is_null() {
            return Err(not_connected());
        }
        let tenant_id = connection.tenant_id.trim();
        if tenant_id.is_empty() {
            return Err(not_connected());
        }
        let cached = connection.auth_token.as_str();
        let has_cached = cached.contains('.');
        let now = Utc::now();
        let mut is_expired = false;
        if let (true, Some(expires_at)) = (has_cached, connection.auth_token_expires_at) {
            is_expired = now > expires_at;
            if !is_expired && (expires_at - now).num_seconds() > TOKEN_REFRESH_BUFFER_SECONDS {
                return Ok(cached.to_string());
            }
        }
        if let Some(token) = self.refresh_access_token(connection, tenant_id).await {
            return Ok(token);
        }
        // A token known to have run out is useless; one that may still work is not.
        if has_cached && !is_expired {
            return Ok(cached.to_string());
        }
        Err(not_connected())
    }

    /// A new app token from the sign-in of this server's cloud, kept on the
    /// project's connection (`MicrosoftTeamsUtil.refreshAccessToken`); none
    /// when there is no app to ask with, the sign-in refuses, or it cannot be
    /// kept.
    async fn refresh_access_token(
        &self,
        connection: &TeamsConnection,
        tenant_id: &str,
    ) -> Option<String> {
        let Some((client_id, client_secret)) = self.app.client() else {
            tracing::error!("Microsoft Teams app client credentials are not configured.");
            return None;
        };
        let url = format!(
            "{}/{}/oauth2/v2.0/token",
            self.teams.sign_in_origin(),
            encode(tenant_id)
        );
        let scope = format!("{}/.default", self.teams.cloud.hosts().graph_origin);
        let form = [
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("grant_type", "client_credentials"),
            ("scope", scope.as_str()),
        ];
        let response = self
            .teams
            .ask(WayOut::ChatRequest, "Microsoft Entra ID", || {
                self.http
                    .post(&url)
                    .header(reqwest::header::ACCEPT, "application/json")
                    .form(&form)
            })
            .await
            .map_err(|err| tracing::error!(error = %err, "Could not refresh the Microsoft Teams access token."))
            .ok()?;
        if !response.status().is_success() {
            tracing::error!(
                status = response.status().as_u16(),
                "Could not refresh the Microsoft Teams access token."
            );
            return None;
        }
        let answer: Value = response.json().await.ok()?;
        let token = answer
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())?
            .to_string();
        let expires_in = answer
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(3_600);
        let expires_at =
            Utc::now() + ChronoDuration::seconds(expires_in - TOKEN_REFRESH_BUFFER_SECONDS);
        // Only the token columns are written: miscData is readable by every
        // project Viewer, so the token never goes there.
        let table = find_table("WorkspaceProjectAuthToken")?;
        let mut query = Map::new();
        query.insert("projectId".into(), json!(connection.project_id));
        query.insert("workspaceType".into(), json!("MicrosoftTeams"));
        query.insert("workspaceProjectId".into(), json!(tenant_id));
        let mut data = Map::new();
        data.insert("authToken".into(), json!(token));
        data.insert(
            "authTokenExpiresAt".into(),
            json!(super::iso_time(expires_at)),
        );
        if let Err(err) = self
            .service
            .update_one_by(table, query, data, &InteractionProps::root())
            .await
        {
            tracing::error!(error = %err, "Could not keep the refreshed Microsoft Teams access token.");
            return None;
        }
        Some(token)
    }

    /// The people of a team OneUptime's app is installed in, as the Bot
    /// Connector tells them (`MicrosoftTeamsUtil.getTeamRoster`). None when
    /// OneUptime does not know the app to be in the team, since only then can
    /// its bot read the roster.
    pub async fn team_roster(
        &self,
        connection: &TeamsConnection,
        team_id: &str,
    ) -> Result<Option<Vec<RosterMember>>, RosterRefusal> {
        let Some(client_id) = self
            .app
            .client_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            return Ok(None);
        };
        let Some(team) = installed_teams(&connection.misc_data)
            .into_iter()
            .find(|team| team.graph_team_id == team_id)
            .filter(|team| !team.teams_thread_id.is_empty())
        else {
            return Ok(None);
        };
        let no_answer = RosterRefusal { status: None };
        let service_url = self
            .teams
            .service_url_of(Some(team.service_url.as_str()).filter(|url| !url.is_empty()))
            .map_err(|_| no_answer)?;
        let client_secret = self
            .app
            .client_secret
            .as_deref()
            .map(str::trim)
            .filter(|secret| !secret.is_empty())
            .ok_or(no_answer)?;
        let bot_tenant = self.app.bot_tenant();
        let bot_token = self
            .teams
            .get_bot_access_token(bot_tenant, client_id, client_secret)
            .await
            .map_err(|err| {
                tracing::debug!(error = %err, "No Bot Framework token to read a team's roster.");
                no_answer
            })?;
        let mut members: Vec<RosterMember> = Vec::new();
        let mut continuation: Option<String> = None;
        loop {
            let mut url = format!(
                "{}/v3/conversations/{}/pagedmembers?pageSize={ROSTER_PAGE_SIZE}",
                service_url.trim_end_matches('/'),
                encode(&team.teams_thread_id)
            );
            if let Some(token) = &continuation {
                url.push_str(&format!("&continuationToken={}", encode(token)));
            }
            let response = self
                .teams
                .ask(WayOut::ChatRequest, "Microsoft Teams", || {
                    self.http.get(&url).bearer_auth(&bot_token)
                })
                .await
                .map_err(|_| no_answer)?;
            let status = response.status();
            if !status.is_success() {
                return Err(RosterRefusal {
                    status: Some(status.as_u16()),
                });
            }
            let page: Value = response.json().await.map_err(|_| no_answer)?;
            for member in page
                .get("members")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let text = |key: &str| {
                    member
                        .get(key)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_string()
                };
                let aad_object_id = member
                    .get("aadObjectId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if aad_object_id.is_empty() {
                    continue;
                }
                members.push(RosterMember {
                    aad_object_id,
                    email: text("email"),
                    user_principal_name: text("userPrincipalName"),
                    name: text("name"),
                });
            }
            continuation = page
                .get("continuationToken")
                .and_then(Value::as_str)
                .filter(|token| !token.is_empty())
                .map(str::to_string);
            if continuation.is_none() || members.len() >= MAX_ROSTER_MEMBERS {
                break;
            }
        }
        Ok(Some(members))
    }

    /// KEEPING ONE TAG IN STEP (`MicrosoftTeamsTags.sync`).
    ///
    /// The team's roster says who of the people on call can be in the tag.
    /// The tag then gets whoever it lacks and loses whoever it should not
    /// hold - everybody, while nobody is on call. A tag that is gone is made
    /// again under its name only when OneUptime emptied it; one somebody
    /// deleted stays gone, and the card says so.
    pub async fn sync(
        &self,
        target: &Target,
        connection: &TeamsConnection,
        people: &[Person],
        previous: Option<&SyncState>,
        cache: &mut SyncCache,
        product_name: &str,
    ) -> Result<ProviderResult, UserGroupError> {
        let team_id = target.workspace_team_id.clone().unwrap_or_default();
        if team_id.is_empty() {
            return Err(UserGroupError::new(Problem::TeamGone));
        }
        let access_token = self.access_token(connection).await.inspect_err(
            |err| tracing::debug!(error = %err, "No Microsoft Graph token for a tag sync."),
        )?;

        if !cache.teams_rosters.contains_key(&team_id) {
            let roster = match self.team_roster(connection, &team_id).await {
                Ok(Some(roster)) => roster,
                Ok(None) => return Err(UserGroupError::new(Problem::TeamGone)),
                Err(refusal) => {
                    let problem = match refusal.status {
                        Some(403 | 404) => Problem::TeamGone,
                        _ => Problem::Unavailable,
                    };
                    let detail = refusal.status.map_or_else(
                        || "roster".to_string(),
                        |status| format!("roster HTTP {status}"),
                    );
                    return Err(UserGroupError::with_detail(problem, detail));
                }
            };
            cache.teams_rosters.insert(team_id.clone(), roster);
        }
        if !cache.teams_tags.contains_key(&team_id) {
            let tags = self.list(&access_token, &team_id).await?;
            cache.teams_tags.insert(team_id.clone(), tags);
        }
        let roster = cache
            .teams_rosters
            .get(&team_id)
            .cloned()
            .unwrap_or_default();

        let mut members: Vec<Member> = Vec::new();
        let mut left_out: Vec<LeftOut> = Vec::new();
        for person in people {
            let Some(found) = find_person(&roster, person) else {
                left_out.push(LeftOut {
                    user_id: person.user_id.clone(),
                    reason: LeftOutReason::NotInTeam,
                });
                continue;
            };
            let is_there_already = members.iter().any(|member| {
                member
                    .workspace_user_id
                    .eq_ignore_ascii_case(&found.aad_object_id)
            });
            if !is_there_already && members.len() < MICROSOFT_TEAMS_TAG_MAX_MEMBERS {
                members.push(Member {
                    user_id: person.user_id.clone(),
                    workspace_user_id: found.aad_object_id.clone(),
                });
            }
        }

        let tag = cache.teams_tags.get(&team_id).and_then(|tags| {
            tags.iter()
                .find(|tag| tag.id == target.workspace_group_id)
                .cloned()
        });
        let wanted: Vec<String> = members
            .iter()
            .map(|member| member.workspace_user_id.clone())
            .collect();

        let Some(tag) = tag else {
            if !previous.is_some_and(|state| state.is_turned_off) {
                return Err(UserGroupError::new(Problem::Gone));
            }
            // Teams deleted the tag OneUptime emptied.
            if wanted.is_empty() {
                return Ok(ProviderResult {
                    left_out,
                    is_turned_off: true,
                    ..ProviderResult::default()
                });
            }
            let made = self
                .create(&access_token, &team_id, &target.name, &wanted, product_name)
                .await?;
            if let Some(tags) = cache.teams_tags.get_mut(&team_id) {
                tags.push(made.clone());
            }
            return Ok(ProviderResult {
                members,
                left_out,
                name: Some(made.name),
                workspace_group_id: Some(made.id),
                ..ProviderResult::default()
            });
        };

        let current = self.members(&access_token, &team_id, &tag.id).await?;
        let wanted_set: HashSet<String> = wanted.iter().map(|id| id.to_lowercase()).collect();
        let current_set: HashSet<String> = current
            .iter()
            .map(|member| member.aad_object_id.to_lowercase())
            .collect();

        let mut kept: Vec<Member> = Vec::with_capacity(members.len());
        for member in members {
            if current_set.contains(&member.workspace_user_id.to_lowercase()) {
                kept.push(member);
                continue;
            }
            match self
                .add_member(&access_token, &team_id, &tag.id, &member.workspace_user_id)
                .await
            {
                Ok(()) => kept.push(member),
                // Refused for this person alone: not someone the team's tag can hold.
                Err(err) if err.problem == Problem::Refused => left_out.push(LeftOut {
                    user_id: member.user_id,
                    reason: LeftOutReason::NotInTeam,
                }),
                Err(err) => return Err(err),
            }
        }
        for member in &current {
            if wanted_set.contains(&member.aad_object_id.to_lowercase()) {
                continue;
            }
            self.remove_member(&access_token, &team_id, &tag.id, &member.member_id)
                .await?;
        }

        Ok(ProviderResult {
            is_turned_off: kept.is_empty(),
            members: kept,
            left_out,
            name: Some(tag.name),
            ..ProviderResult::default()
        })
    }
}

/// What a refusal from Graph means for the card
/// (`MicrosoftTeamsTags.readError`).
fn read_error(
    status: u16,
    answer: &Map<String, Value>,
    retry_after: Option<u64>,
    not_found: Problem,
) -> UserGroupError {
    let code = answer
        .get("error")
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let or_status = || {
        if code.is_empty() {
            format!("HTTP {status}")
        } else {
            code.to_string()
        }
    };
    match status {
        429 | 500..=u16::MAX => {
            UserGroupError::with_detail(Problem::Unavailable, or_status()).retry_after(retry_after)
        }
        401 => UserGroupError::with_detail(Problem::NotConnected, or_status()),
        403 => UserGroupError::with_detail(Problem::MissingPermission, or_status()),
        404 => UserGroupError::with_detail(not_found, or_status()),
        _ => UserGroupError::with_detail(
            Problem::Refused,
            if code.is_empty() {
                format!("HTTP {status}")
            } else {
                format!("{code} (HTTP {status})")
            },
        ),
    }
}

/// Who somebody on call is in a team (`MicrosoftTeamsTags.findPerson`): the
/// account they connected to OneUptime, or else the member with their
/// OneUptime email address (or sign-in name). Nobody else can be in the
/// team's tag.
pub fn find_person<'a>(roster: &'a [RosterMember], person: &Person) -> Option<&'a RosterMember> {
    let connected = person
        .connected_workspace_user_id
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    if !connected.is_empty() {
        if let Some(by_account) = roster
            .iter()
            .find(|member| member.aad_object_id.to_lowercase() == connected)
        {
            return Some(by_account);
        }
    }
    let email = person.email.trim().to_lowercase();
    if email.is_empty() {
        return None;
    }
    roster.iter().find(|member| {
        member.email.to_lowercase() == email || member.user_principal_name.to_lowercase() == email
    })
}

fn read_tag(value: &Value) -> Option<TagInfo> {
    let tag = value.as_object()?;
    let id = tag
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    Some(TagInfo {
        id: id.to_string(),
        name: tag
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        member_count: tag.get("memberCount").and_then(Value::as_i64),
    })
}

fn values_of(answer: &Map<String, Value>) -> &[Value] {
    answer
        .get("value")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// JavaScript's `encodeURIComponent`.
fn encode(value: &str) -> String {
    utf8_percent_encode(value, URI_COMPONENT).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Query;
    use axum::http::StatusCode;
    use axum::routing::{any, delete, get, post};
    use axum::{Json, Router};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    fn member(aad: &str, email: &str, upn: &str) -> RosterMember {
        RosterMember {
            aad_object_id: aad.into(),
            email: email.into(),
            user_principal_name: upn.into(),
            name: String::new(),
        }
    }

    #[test]
    fn somebody_on_call_is_found_in_the_team_by_account_then_address() {
        let roster = vec![
            member("AAD-ANA", "ana@acme.test", "ana@acme.test"),
            member("aad-bob", "Bob@Acme.Test", "bob@acme.test"),
            member("aad-carol", "", "carol@acme.test"),
        ];
        let person = |email: &str, connected: Option<&str>| Person {
            user_id: "u".into(),
            email: email.into(),
            connected_workspace_user_id: connected.map(str::to_string),
        };
        assert_eq!(
            find_person(&roster, &person("x@y", Some("aad-ana"))).map(|m| m.aad_object_id.as_str()),
            Some("AAD-ANA")
        );
        assert_eq!(
            find_person(&roster, &person(" bob@acme.test ", None))
                .map(|m| m.aad_object_id.as_str()),
            Some("aad-bob")
        );
        assert_eq!(
            find_person(&roster, &person("carol@acme.test", Some("gone")))
                .map(|m| m.aad_object_id.as_str()),
            Some("aad-carol")
        );
        assert_eq!(find_person(&roster, &person("dave@acme.test", None)), None);
        assert_eq!(find_person(&roster, &person("", None)), None);
    }

    #[test]
    fn graphs_refusals_are_put_in_the_cards_words() {
        let with_code = |code: &str| {
            let mut answer = Map::new();
            answer.insert("error".into(), json!({ "code": code }));
            answer
        };
        let none = Map::new();
        let unavailable = read_error(429, &none, Some(300), Problem::Gone);
        assert_eq!(unavailable.problem, Problem::Unavailable);
        assert_eq!(unavailable.retry_after_seconds, Some(300));
        assert_eq!(unavailable.detail.as_deref(), Some("HTTP 429"));
        assert_eq!(
            read_error(503, &none, None, Problem::Gone).problem,
            Problem::Unavailable
        );
        assert_eq!(
            read_error(401, &none, None, Problem::Gone).problem,
            Problem::NotConnected
        );
        let forbidden = read_error(403, &with_code("Forbidden"), None, Problem::Gone);
        assert_eq!(forbidden.problem, Problem::MissingPermission);
        assert_eq!(forbidden.detail.as_deref(), Some("Forbidden"));
        assert_eq!(
            read_error(404, &none, None, Problem::TeamGone).problem,
            Problem::TeamGone
        );
        let refused = read_error(400, &with_code("BadRequest"), None, Problem::Gone);
        assert_eq!(refused.problem, Problem::Refused);
        assert_eq!(refused.detail.as_deref(), Some("BadRequest (HTTP 400)"));
    }

    #[test]
    fn installed_teams_are_read_by_their_graph_ids() {
        let misc = json!({
            "installedTeams": {
                "19:a@thread.tacv2": { "id": "19:a@thread.tacv2", "graphTeamId": "team-a", "teamsThreadId": "19:a@thread.tacv2", "name": "Payments" },
                "19:b@thread.tacv2": { "id": "19:b@thread.tacv2", "teamsThreadId": "19:b@thread.tacv2" },
            }
        });
        let teams = installed_teams(&misc);
        assert_eq!(teams.len(), 1);
        assert_eq!(teams[0].graph_team_id, "team-a");
        assert_eq!(teams[0].name, "Payments");
        assert!(installed_teams(&json!({})).is_empty());
        assert_eq!(encode("19:a@thread.tacv2"), "19%3Aa%40thread.tacv2");
        assert_eq!(
            microsoft_teams_tag_description("OneUptime"),
            "Whoever is on call right now. OneUptime keeps this tag up to date."
        );
    }

    #[tokio::test]
    async fn teams_tags_debug_next_link_token_refresh_roster_and_sync_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let mode = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/{tenant}/oauth2/v2.0/token",
                post({
                    let mode = Arc::clone(&mode);
                    move || {
                        let mode = Arc::clone(&mode);
                        async move {
                            if mode.load(Ordering::SeqCst) == 1 {
                                (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "server_error" })))
                            } else {
                                (
                                    StatusCode::OK,
                                    Json(json!({ "access_token": "fresh-tok", "expires_in": 3600 })),
                                )
                            }
                        }
                    }
                }),
            )
            .route(
                "/v3/conversations/{conv}/pagedmembers",
                get({
                    let mode = Arc::clone(&mode);
                    move |Query(q): Query<HashMap<String, String>>| {
                        let mode = Arc::clone(&mode);
                        async move {
                            match mode.load(Ordering::SeqCst) {
                                2 => (StatusCode::FORBIDDEN, Json(json!({ "error": "forbidden" }))),
                                3 => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "boom" }))),
                                _ => {
                                    if !q.contains_key("continuationToken") {
                                        (
                                            StatusCode::OK,
                                            Json(json!({
                                                "continuationToken": "page2",
                                                "members": [
                                                    { "aadObjectId": "", "email": "skip@t.test" },
                                                    { "aadObjectId": "aad-1", "email": "alice@t.test", "userPrincipalName": "alice@t.test", "name": "Alice" }
                                                ]
                                            })),
                                        )
                                    } else {
                                        (
                                            StatusCode::OK,
                                            Json(json!({
                                                "members": [
                                                    { "aadObjectId": "aad-2", "email": "bob@t.test", "userPrincipalName": "bob@t.test", "name": "Bob" }
                                                ]
                                            })),
                                        )
                                    }
                                }
                            }
                        }
                    }
                }),
            )
            .route(
                "/v1.0/teams/{team}/tags",
                get(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({ "value": [{ "id": "tag-1", "displayName": "OnCall", "memberCount": 1 }] })),
                    )
                })
                .post(|| async {
                    (
                        StatusCode::CREATED,
                        Json(json!({ "id": "tag-new", "displayName": "OnCall", "memberCount": 1 })),
                    )
                }),
            )
            .route(
                "/v1.0/teams/{team}/tags/{tag}",
                delete(|| async { StatusCode::NO_CONTENT }),
            )
            .route(
                "/v1.0/teams/{team}/tags/{tag}/members",
                get(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({ "value": [{ "id": "mem-1", "userId": "aad-old" }] })),
                    )
                })
                .post({
                    let mode = Arc::clone(&mode);
                    move || {
                        let mode = Arc::clone(&mode);
                        async move {
                            if mode.load(Ordering::SeqCst) == 4 {
                                (StatusCode::BAD_REQUEST, Json(json!({ "error": { "code": "BadRequest" } })))
                            } else {
                                (StatusCode::CREATED, Json(json!({ "id": "m-added" })))
                            }
                        }
                    }
                }),
            )
            .route(
                "/v1.0/teams/{team}/tags/{tag}/members/{mid}",
                delete(|| async { (StatusCode::NOT_FOUND, Json(json!({ "error": { "code": "NotFound" } }))) }),
            )
            .fallback(any(|| async { (StatusCode::NOT_FOUND, Json(json!({}))) }));

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mut teams_client =
            MicrosoftTeamsClient::new(crate::teams::MicrosoftTeamsCloud::Commercial, false);
        teams_client.graph_origin_override = Some(base.clone());
        teams_client.sign_in_origin_override = Some(base.clone());

        let tags = MicrosoftTeamsTags::new(
            ou_http_kit::trusting_process_roots(Client::builder()).build()?,
            teams_client.clone(),
            TeamsAppCredentials {
                client_id: Some("cid".to_owned()),
                client_secret: Some("csec".to_owned()),
                tenant_id: Some("t1".to_owned()),
            },
            Arc::clone(&svc),
        );
        assert!(format!("{tags:?}").contains("MicrosoftTeamsTags"));

        // next_link same-origin vs cross-origin/userinfo
        let mut good_next = Map::new();
        good_next.insert(
            "@odata.nextLink".to_owned(),
            json!(format!("{base}/v1.0/teams/t/tags?skiptoken=2")),
        );
        assert!(tags.next_link(&good_next).is_some());
        let mut bad_next = Map::new();
        bad_next.insert(
            "@odata.nextLink".to_owned(),
            json!("https://evil.example/v1.0/tags"),
        );
        assert!(tags.next_link(&bad_next).is_none());

        // TeamsConnection Debug + access_token error & cached-valid fallback paths
        let null_conn = TeamsConnection {
            project_id: "proj-1".to_owned(),
            tenant_id: String::new(),
            auth_token: String::new(),
            auth_token_expires_at: None,
            misc_data: Value::Null,
        };
        assert!(format!("{null_conn:?}").contains("TeamsConnection"));
        assert_eq!(
            tags.access_token(&null_conn).await.err().map(|e| e.problem),
            Some(Problem::NotConnected)
        );

        let no_tenant = TeamsConnection {
            misc_data: json!({}),
            ..null_conn.clone()
        };
        assert_eq!(
            tags.access_token(&no_tenant).await.err().map(|e| e.problem),
            Some(Problem::NotConnected)
        );

        // Token refresh returns HTTP 500 -> falls back to valid unexpired cached token!
        mode.store(1, Ordering::SeqCst);
        let cached_ok = TeamsConnection {
            tenant_id: "t1".to_owned(),
            auth_token: "still.good.jwt".to_owned(),
            auth_token_expires_at: Some(Utc::now() + chrono::Duration::seconds(30)),
            misc_data: json!({}),
            ..null_conn.clone()
        };
        assert_eq!(tags.access_token(&cached_ok).await?, "still.good.jwt");

        // Expired token + unconfigured app credentials -> NotConnected
        let unconf_tags = MicrosoftTeamsTags::new(
            ou_http_kit::trusting_process_roots(Client::builder()).build()?,
            teams_client.clone(),
            TeamsAppCredentials::default(),
            Arc::clone(&svc),
        );
        let expired = TeamsConnection {
            tenant_id: "t1".to_owned(),
            auth_token: "old".to_owned(),
            auth_token_expires_at: Some(Utc::now() - chrono::Duration::hours(1)),
            misc_data: json!({}),
            ..null_conn.clone()
        };
        assert_eq!(
            unconf_tags
                .access_token(&expired)
                .await
                .err()
                .map(|e| e.problem),
            Some(Problem::NotConnected)
        );

        // create with 2 members triggers add_member for 2nd member; remove_member 404 -> Ok(())
        mode.store(0, Ordering::SeqCst);
        let created = tags
            .create(
                "tok",
                "team-1",
                "OnCall",
                &["aad-1".to_owned(), "aad-2".to_owned()],
                "OneUptime",
            )
            .await?;
        assert_eq!(created.id, "tag-new");
        tags.remove_member("tok", "team-1", "tag-new", "mem-1")
            .await?;

        // team_roster pagination + HTTP 403 -> TeamGone + HTTP 500 -> Unavailable + sync empty/refused
        let conn_with_team = TeamsConnection {
            tenant_id: "t1".to_owned(),
            auth_token: "fresh.tok.jwt".to_owned(),
            auth_token_expires_at: Some(Utc::now() + chrono::Duration::hours(2)),
            misc_data: json!({
                "serviceUrl": base,
                "installedTeams": {
                    "19:t@thread.tacv2": {
                        "id": "19:t@thread.tacv2",
                        "graphTeamId": "team-1",
                        "teamsThreadId": "19:t@thread.tacv2",
                        "serviceUrl": base,
                        "name": "Ops"
                    }
                }
            }),
            ..null_conn
        };
        let roster = tags
            .team_roster(&conn_with_team, "team-1")
            .await
            .map_err(|r| format!("roster refusal {:?}", r.status))?;
        assert_eq!(roster.as_ref().map(Vec::len), Some(2));
        // Missing team in installedTeams -> Ok(None) -> sync returns TeamGone
        assert!(tags
            .team_roster(&conn_with_team, "team-missing")
            .await
            .map_err(|r| format!("roster refusal {:?}", r.status))?
            .is_none());

        let make_target = |team_id: &str| Target {
            project_id: "proj-1".to_owned(),
            auth_token: "fresh-tok".to_owned(),
            workspace_project_id: "t1".to_owned(),
            workspace_group_id: "tag-1".to_owned(),
            workspace_team_id: Some(team_id.to_owned()),
            name: "OnCall".to_owned(),
        };
        let one_person = [Person {
            user_id: "u1".to_owned(),
            email: "alice@t.test".to_owned(),
            connected_workspace_user_id: None,
        }];
        let mut cache = SyncCache::default();
        let missing_sync = tags
            .sync(
                &make_target("team-missing"),
                &conn_with_team,
                &one_person,
                None,
                &mut cache,
                "OneUptime",
            )
            .await;
        assert_eq!(
            missing_sync.err().map(|e| e.problem),
            Some(Problem::TeamGone)
        );

        // Roster HTTP 403 -> TeamGone; HTTP 500 -> Unavailable
        mode.store(2, Ordering::SeqCst);
        let mut cache_403 = SyncCache::default();
        let sync_403 = tags
            .sync(
                &make_target("team-1"),
                &conn_with_team,
                &one_person,
                None,
                &mut cache_403,
                "OneUptime",
            )
            .await;
        assert_eq!(sync_403.err().map(|e| e.problem), Some(Problem::TeamGone));

        mode.store(3, Ordering::SeqCst);
        let mut cache_500 = SyncCache::default();
        let sync_500 = tags
            .sync(
                &make_target("team-1"),
                &conn_with_team,
                &one_person,
                None,
                &mut cache_500,
                "OneUptime",
            )
            .await;
        assert_eq!(
            sync_500.err().map(|e| e.problem),
            Some(Problem::Unavailable)
        );

        // Sync with no wanted members -> is_turned_off = true
        mode.store(0, Ordering::SeqCst);
        let mut cache_empty = SyncCache::default();
        let turned_off = tags
            .sync(
                &make_target("team-1"),
                &conn_with_team,
                &[],
                None,
                &mut cache_empty,
                "OneUptime",
            )
            .await?;
        assert!(turned_off.is_turned_off);

        // Sync with no wanted members when tag was deleted in Teams and previously turned off -> stays turned off
        mode.store(0, Ordering::SeqCst);
        let mut cache_gone_empty = SyncCache::default();
        let prev_off = SyncState {
            members: Vec::new(),
            left_out: Vec::new(),
            is_turned_off: true,
            problem: None,
            problem_detail: None,
            checked_at: String::new(),
        };
        let mut gone_target = make_target("team-1");
        gone_target.workspace_group_id = "tag-deleted-in-teams".to_owned();
        let stayed_off = tags
            .sync(
                &gone_target,
                &conn_with_team,
                &[],
                Some(&prev_off),
                &mut cache_gone_empty,
                "OneUptime",
            )
            .await?;
        assert!(stayed_off.is_turned_off);

        // Sync where add_member returns 400 Refused -> LeftOutReason::NotInTeam
        mode.store(4, Ordering::SeqCst);
        let mut cache_refused = SyncCache::default();
        let refused_sync = tags
            .sync(
                &make_target("team-1"),
                &conn_with_team,
                &one_person,
                None,
                &mut cache_refused,
                "OneUptime",
            )
            .await?;
        assert_eq!(refused_sync.left_out.len(), 1);
        assert_eq!(refused_sync.left_out[0].reason, LeftOutReason::NotInTeam);

        // Network error on dead Graph origin
        let mut dead_client = teams_client;
        dead_client.graph_origin_override = Some("http://127.0.0.1:1".to_owned());
        let dead_tags = MicrosoftTeamsTags::new(
            ou_http_kit::trusting_process_roots(Client::builder()).build()?,
            dead_client,
            TeamsAppCredentials::default(),
            svc,
        );
        assert_eq!(
            dead_tags
                .list("tok", "team-1")
                .await
                .err()
                .map(|e| e.problem),
            Some(Problem::Unavailable)
        );

        srv.abort();
        Ok(())
    }
}
