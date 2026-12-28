//! Asking every member of a project to connect their chat account, at once
//! (Node's `WorkspaceAskToConnect`).
//!
//! A Slack or Microsoft Teams account is connected to a member only by the
//! member signing in to it (`WorkspaceUserAuthToken`). With hundreds of
//! people to bring in, an admin asks them all instead, from Project Settings
//! > Workspace > Slack or Microsoft Teams:
//!
//! 1. Every member of the project whose account in the workspace is not
//!    connected, and who was not asked in the last day, is to be asked.
//! 2. Each is looked for in the workspace by their OneUptime email address:
//!    in Slack among the workspace's people, in Microsoft Teams in the
//!    rosters of the teams OneUptime's app is installed in. Nobody with that
//!    address, a bot or a deactivated account: not found, and named on the
//!    page.
//! 3. Each one found gets a direct message from OneUptime's bot: who asked,
//!    what connecting does, and a Connect button - the link to their own
//!    settings in OneUptime that connects their account in one click
//!    (`?connectAccount=true`). It carries no token.
//!
//! Asking goes on after the request answers, on the server that took it -
//! one run per project and workspace at a time, under a lock it keeps
//! extending. How far it got is kept in the cache, under Node's keys, for
//! the page to read (`GET /workspace-ask-to-connect/:workspaceType`).

use chrono::{SecondsFormat, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_db_pg::PgService;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::{redirect, Client};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::no_answer::not_reached;
use crate::slack::{slack_sections, SlackClient};
use crate::teams::{MicrosoftTeamsClient, MicrosoftTeamsServiceUrl, TeamsCardButton, TeamsError};
use crate::workspace_connection::{read_project_auth, ProjectAuth};
use crate::workspace_user_groups::organization;
use crate::workspace_user_groups::teams::TeamsAppCredentials;
use ou_http_kit::trusting_process_roots;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_runtime::job_places::WaitsOutside;

/// The last run, for the page: by project and workspace.
pub const RUN_NAMESPACE: &str = "workspace-ask-to-connect-run";

/// Held while a server is asking.
pub const LOCK_NAMESPACE: &str = "workspace-ask-to-connect-lock";

/// Who was asked lately: by project, workspace and member.
pub const ASKED_NAMESPACE: &str = "workspace-ask-to-connect-asked";

/// How long the page can show the last run (`RUN_KEPT_FOR_SECONDS`).
const RUN_KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How long the lock outlives the last sign of life of the server asking
/// (`LOCK_SECONDS`): extended before every person, and around every wait
/// for a busy Slack.
const LOCK_FOR: Duration = Duration::from_secs(3 * 60);

/// Somebody asked within this many hours is not asked again yet
/// (`WORKSPACE_ASK_TO_CONNECT_AGAIN_AFTER_HOURS`).
pub const ASK_AGAIN_AFTER_HOURS: u64 = 24;

/// How many of the people it could not find a run names
/// (`WORKSPACE_ASK_TO_CONNECT_MAX_NAMED`).
pub const MAX_NAMED: usize = 50;

/// The pause after each message: about four a second, inside Slack's limit
/// for a workspace and the Bot Connector's for a tenant.
pub const PAUSE_BETWEEN_MESSAGES: Duration = Duration::from_millis(250);

/// Slack: up to this many people are looked up one by one
/// (`users.lookupByEmail`); more, by reading the workspace's people page by
/// page (`users.list`), 200 at a time.
pub const SLACK_LOOKUP_ONE_BY_ONE_MAX: usize = 20;

/// How many people a page of `users.list` asks for (`MEMBERS_PAGE_SIZE`).
const SLACK_PEOPLE_PAGE_SIZE: usize = 200;

/// The most pages of a workspace's people read: 100,000 people.
const SLACK_MAX_PEOPLE_PAGES: usize = 500;

/// How often a busy Slack is asked again, waiting longer each time.
const SLACK_BUSY_TRIES: u32 = 5;

/// How long the first wait for a busy Slack lasts (`SLACK_BUSY_WAIT_MS`).
pub const SLACK_BUSY_WAIT: Duration = Duration::from_secs(30);

/// The most members of a team's roster read (`MICROSOFT_TEAMS_MAX_ROSTER_MEMBERS`).
const MICROSOFT_TEAMS_MAX_ROSTER_MEMBERS: usize = 10_000;

/// Slackbot is in no list as a bot: it is left out by its id.
const SLACKBOT_USER_ID: &str = "USLACKBOT";

/// Slack's answers that mean it could not answer now (`SLACK_UNAVAILABLE_ERRORS`).
const SLACK_UNAVAILABLE_ERRORS: [&str; 9] = [
    "ratelimited",
    "rate_limited",
    "service_unavailable",
    "internal_error",
    "fatal_error",
    "request_timeout",
    "team_added_to_org",
    "org_login_required",
    "no_answer",
];

/// The query a member's settings page connects their account with
/// (`CONNECT_ACCOUNT_QUERY_PARAM=CONNECT_ACCOUNT_QUERY_VALUE`).
pub(crate) const CONNECT_ACCOUNT_QUERY: &str = "connectAccount=true";

/// The Connect button's action id (`WorkspaceHome.CONNECT_ACTION_ID`).
pub const CONNECT_ACTION_ID: &str = "ConnectSlackAccount";

/// `encodeURIComponent`'s set.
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

/// What asking is refused with when a run is going already
/// (`WORKSPACE_ASK_TO_CONNECT_ALREADY_ASKING_MESSAGE`).
pub const ALREADY_ASKING_MESSAGE: &str = "OneUptime is already asking this project's members to connect their accounts. Wait for it to finish.";

/// The workspaces members can be asked to connect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskWorkspace {
    Slack,
    MicrosoftTeams,
}

impl AskWorkspace {
    /// The workspace a path names: `Slack` or `MicrosoftTeams`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Slack" => Some(Self::Slack),
            "MicrosoftTeams" => Some(Self::MicrosoftTeams),
            _ => None,
        }
    }

    /// The `workspaceType` value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "MicrosoftTeams",
        }
    }

    /// Its name, as people read it (`getWorkspaceTypeDisplayName`).
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "Microsoft Teams",
        }
    }

    /// The member's settings page that connects an account.
    const fn settings_page(self) -> &'static str {
        match self {
            Self::Slack => "slack-integration",
            Self::MicrosoftTeams => "microsoft-teams-integration",
        }
    }

    /// The Connect button's words (`WORKSPACE_HOME_TEXT.connect`).
    pub const fn connect_button(self) -> &'static str {
        match self {
            Self::Slack => "Connect Slack account",
            Self::MicrosoftTeams => "Connect Microsoft Teams account",
        }
    }
}

/// How far the last ask of a project's members got (`WorkspaceAskToConnectRun`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskRun {
    /// `asking`, `done` or `stopped`.
    pub state: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub asked_by_name: String,
    /// Members it set out to ask: not connected, and not asked lately.
    pub to_ask_count: u64,
    /// Sent a message.
    pub asked_count: u64,
    /// Nobody in the workspace has their email address.
    pub not_found_count: u64,
    /// The workspace refused the message.
    pub failed_count: u64,
    /// The first of the people it could not find, by name.
    pub not_found_names: Vec<String>,
}

impl AskRun {
    /// The run as it is kept and answered (`runToJSON`).
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// The page's answer (`WorkspaceAskToConnectStatus`, `statusToJSON`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskStatus {
    pub member_count: u64,
    pub connected_count: u64,
    pub run: AskRun,
}

impl AskStatus {
    /// The status as the page reads it.
    pub fn to_json(&self) -> Value {
        json!({
            "memberCount": self.member_count,
            "connectedCount": self.connected_count,
            "run": self.run.to_json(),
        })
    }
}

/// A member to ask, as the run knows them (`WorkspaceAskToConnectPerson`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskPerson {
    pub user_id: Uuid,
    /// Their id, lower-cased: what the run keys people by.
    pub key: String,
    pub name: String,
    pub email: String,
}

/// Why asking could not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AskError {
    /// What the caller is told, as a `BadDataException`.
    #[error("{0}")]
    Refused(String),
    /// The database or the cache could not be read.
    #[error("{0}")]
    Failed(String),
}

/// A Slack account, as `users.info`, `users.lookupByEmail` and `users.list`
/// tell it (`SlackPersonFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackPerson {
    pub id: String,
    pub name: String,
    pub email: String,
    pub is_bot: bool,
    pub is_deactivated: bool,
}

/// What Slack answered when it did not say ok: its code, `no_answer` when it
/// did not answer, or `http_<status>` (`SlackChannelMembersError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Slack answered {0}")]
pub struct SlackAnswer(pub String);

impl SlackAnswer {
    /// Whether Slack could not answer now: ask again later (`isUnavailable`).
    pub fn is_unavailable(&self) -> bool {
        SLACK_UNAVAILABLE_ERRORS.contains(&self.0.as_str())
            || self.0.starts_with("http_5")
            || self.0 == "http_429"
    }
}

/// A Slack user's name, as Slack shows it (`readName`).
fn slack_name(user: &Value) -> String {
    let profile = user.get("profile");
    [
        profile.and_then(|p| p.get("display_name")),
        profile.and_then(|p| p.get("real_name")),
        user.get("real_name"),
        user.get("name"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .map(str::trim)
    .find(|name| !name.is_empty())
    .unwrap_or_default()
    .to_string()
}

/// A Slack user object as a person (`toPersonFacts`); none without an id.
fn slack_person(user: &Value) -> Option<SlackPerson> {
    let id = user
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    let is = |key: &str| user.get(key).and_then(Value::as_bool) == Some(true);
    Some(SlackPerson {
        id: id.to_string(),
        name: slack_name(user),
        email: user
            .pointer("/profile/email")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string(),
        is_bot: is("is_bot") || is("is_app_user") || id == SLACKBOT_USER_ID,
        is_deactivated: is("deleted"),
    })
}

/// One Slack Web API call, form-encoded as Node sends it (`SlackChannelMembers.call`):
/// its answer when Slack says ok, Slack's code otherwise.
async fn slack_call(
    http: &Client,
    api_base_url: &str,
    auth_token: &str,
    method: &str,
    form: &[(&str, String)],
) -> Result<Value, SlackAnswer> {
    let url = format!("{}/{method}", api_base_url.trim_end_matches('/'));
    let response = http
        .post(&url)
        .bearer_auth(auth_token)
        .form(form)
        .send()
        .outside()
        .await
        .map_err(|_| SlackAnswer("no_answer".to_string()))?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    let code = body
        .get("error")
        .and_then(Value::as_str)
        .filter(|code| !code.is_empty())
        .map(str::to_string);
    if !status.is_success() {
        return Err(SlackAnswer(
            code.unwrap_or_else(|| format!("http_{}", status.as_u16())),
        ));
    }
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(SlackAnswer(
            code.unwrap_or_else(|| "unknown_error".to_string()),
        ));
    }
    Ok(body)
}

/// Asks members of a project to connect their Slack or Microsoft Teams accounts.
#[derive(Clone)]
pub struct WorkspaceAskToConnect {
    pool: PgPool,
    service: Arc<PgService>,
    /// Where runs are kept and read, under Node's keys.
    cache: Arc<dyn CacheBackend>,
    /// The same cache, for the lock's one-step changes.
    atomic: Arc<dyn AtomicCacheBackend>,
    slack: SlackClient,
    teams: MicrosoftTeamsClient,
    http: Client,
    /// The Dashboard's address (`https://host/dashboard`); none draws no button.
    dashboard_url: Option<String>,
    /// The product's name, as people read it (`ProductBrandingText`).
    product_name: String,
    /// The Microsoft Teams app whose bot asks.
    teams_app: TeamsAppCredentials,
    /// The waits, shortened by tests.
    pause: Duration,
    slack_busy_wait: Duration,
}

impl std::fmt::Debug for WorkspaceAskToConnect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceAskToConnect")
            .field("dashboard_url", &self.dashboard_url)
            .finish_non_exhaustive()
    }
}

/// A cache key in `namespace`, as Node's `GlobalCache` writes it.
fn cache_key(namespace: &str, key: &str) -> String {
    format!("{namespace}-{key}")
}

/// A run's key: the project, lower-cased, and the workspace (`getRunKey`).
pub fn run_key(project_id: Uuid, workspace: AskWorkspace) -> String {
    format!(
        "{}:{}",
        project_id.to_string().to_ascii_lowercase(),
        workspace.as_str()
    )
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn failed(err: impl std::fmt::Display) -> AskError {
    AskError::Failed(err.to_string())
}

impl WorkspaceAskToConnect {
    /// Asks with these stores and clients.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        cache: Arc<dyn CacheBackend>,
        atomic: Arc<dyn AtomicCacheBackend>,
    ) -> Self {
        let teams_cloud = std::env::var("MICROSOFT_TEAMS_CLOUD").ok();
        Self {
            pool,
            service,
            cache,
            atomic,
            slack: SlackClient::default(),
            teams: MicrosoftTeamsClient::of_setting(teams_cloud.as_deref()),
            http: trusting_process_roots(Client::builder())
                .redirect(redirect::Policy::none())
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap_or_default(),
            dashboard_url: None,
            product_name: "OneUptime".to_string(),
            teams_app: TeamsAppCredentials::of_process(),
            pause: PAUSE_BETWEEN_MESSAGES,
            slack_busy_wait: SLACK_BUSY_WAIT,
        }
    }

    /// The Slack client to ask through (a local fake in tests).
    pub fn with_slack_client(mut self, slack: SlackClient) -> Self {
        self.slack = slack;
        self
    }

    /// The Microsoft Teams client to ask through.
    pub fn with_teams_client(mut self, teams: MicrosoftTeamsClient) -> Self {
        self.teams = teams;
        self
    }

    /// The Dashboard's address, `<protocol>://<host>/dashboard`, for the Connect button.
    pub fn with_dashboard_url(mut self, dashboard_url: Option<String>) -> Self {
        self.dashboard_url = dashboard_url.filter(|url| !url.trim().is_empty());
        self
    }

    /// The product's name, as the message says it.
    pub fn with_product_name(mut self, product_name: impl Into<String>) -> Self {
        self.product_name = product_name.into();
        self
    }

    /// The Microsoft Teams app this server is configured with.
    pub fn with_teams_app(mut self, app: TeamsAppCredentials) -> Self {
        self.teams_app = app;
        self
    }

    /// Shorter waits, for tests.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_waits(mut self, pause: Duration, slack_busy_wait: Duration) -> Self {
        self.pause = pause;
        self.slack_busy_wait = slack_busy_wait;
        self
    }

    /// Asks every member who has not connected and was not asked lately, and
    /// answers at once with who it set out to ask (`WorkspaceAskToConnect.start`).
    /// The messages go on being sent after the answer: the handle is the run.
    pub async fn start(
        &self,
        project_id: Uuid,
        workspace: AskWorkspace,
        asked_by_user_id: Uuid,
    ) -> Result<(AskStatus, Option<JoinHandle<()>>), AskError> {
        let project = project_id.to_string();
        let auth = read_project_auth(&self.service, &project, workspace.as_str()).await;
        let auth = auth.map_err(failed)?;
        let Some(auth) = auth.filter(|auth| !auth.auth_token.trim().is_empty()) else {
            return Err(AskError::Refused(format!(
                "{} is not connected to this project. Connect it first.",
                workspace.display_name()
            )));
        };
        if workspace == AskWorkspace::MicrosoftTeams {
            let refused = |no_cloud: TeamsError| AskError::Refused(no_cloud.to_string());
            self.teams.check_cloud().map_err(refused)?;
        }
        let key = run_key(project_id, workspace);
        let holder = Uuid::new_v4().simple().to_string();
        let is_first = self
            .atomic
            .set_if_absent(&cache_key(LOCK_NAMESPACE, &key), holder.clone(), LOCK_FOR)
            .await
            .map_err(failed)?;
        if !is_first {
            return Err(AskError::Refused(ALREADY_ASKING_MESSAGE.to_string()));
        }

        let prepared = self
            .prepare(project_id, workspace, asked_by_user_id, &key)
            .await;
        let (member_count, connected_count, people, run) = match prepared {
            Ok(prepared) => prepared,
            Err(err) => {
                self.release_lock(&key, &holder).await;
                return Err(err);
            }
        };
        let status = AskStatus {
            member_count,
            connected_count,
            run: run.clone(),
        };

        if run.state != "asking" {
            self.release_lock(&key, &holder).await;
            return Ok((status, None));
        }
        let asker = self.clone();
        let handle = ou_runtime::requests::spawn(async move {
            asker
                .ask(project_id, workspace, auth, people, run, holder)
                .await;
        });
        Ok((status, Some(handle)))
    }

    /// The members, those connected, those to ask, and the run that asks them.
    async fn prepare(
        &self,
        project_id: Uuid,
        workspace: AskWorkspace,
        asked_by_user_id: Uuid,
        key: &str,
    ) -> Result<(u64, u64, Vec<AskPerson>, AskRun), AskError> {
        let member_ids = self.member_ids(project_id).await?;
        let connected = self.connected_user_ids(project_id, workspace).await?;
        let not_connected: Vec<String> = member_ids
            .iter()
            .filter(|id| !connected.contains(*id))
            .cloned()
            .collect();
        let mut to_ask = Vec::new();
        for user_id in not_connected {
            let asked = self
                .cache
                .get(&cache_key(ASKED_NAMESPACE, &format!("{key}:{user_id}")))
                .await
                .map_err(failed)?;
            if asked.filter(|at| !at.is_empty()).is_none() {
                to_ask.push(user_id);
            }
        }
        let people = self.people(&to_ask).await?;
        let now = now_iso();
        let is_asking = !people.is_empty();
        let run = AskRun {
            state: if is_asking { "asking" } else { "done" }.to_string(),
            started_at: now.clone(),
            finished_at: (!is_asking).then_some(now),
            asked_by_name: self.name_of(asked_by_user_id).await?,
            to_ask_count: people.len() as u64,
            asked_count: 0,
            not_found_count: 0,
            failed_count: 0,
            not_found_names: Vec::new(),
        };
        self.write_run(key, &run).await;
        let connected_count = member_ids
            .iter()
            .filter(|id| connected.contains(*id))
            .count() as u64;
        Ok((member_ids.len() as u64, connected_count, people, run))
    }

    /// Finds the people in the workspace and messages each one found, keeping
    /// the run up to date in the cache as it goes (`WorkspaceAskToConnect.ask`).
    /// A message the workspace refuses is counted, and the rest go on.
    async fn ask(
        &self,
        project_id: Uuid,
        workspace: AskWorkspace,
        auth: ProjectAuth,
        people: Vec<AskPerson>,
        mut run: AskRun,
        holder: String,
    ) {
        let key = run_key(project_id, workspace);
        match self
            .find_accounts(project_id, workspace, &auth, &people, &key)
            .await
        {
            Ok(accounts) => {
                let project_name = self.project_name(project_id).await;
                let message =
                    self.message(workspace, &run.asked_by_name, &project_name, project_id);
                for person in &people {
                    self.keep_lock(&key, &holder).await;
                    let Some(workspace_user_id) = accounts.get(&person.key) else {
                        run.not_found_count += 1;
                        if run.not_found_names.len() < MAX_NAMED {
                            run.not_found_names.push(if person.name.is_empty() {
                                person.email.clone()
                            } else {
                                person.name.clone()
                            });
                        }
                        self.write_run(&key, &run).await;
                        continue;
                    };
                    match self
                        .send_message(workspace, &auth, workspace_user_id, &message)
                        .await
                    {
                        Ok(()) => {
                            run.asked_count += 1;
                            self.mark_asked(&key, &person.key).await;
                        }
                        Err(err) => {
                            run.failed_count += 1;
                            tracing::error!(%project_id, error = %err, "The workspace refused the message asking a member to connect their account.");
                        }
                    }
                    self.write_run(&key, &run).await;
                    tokio::time::sleep(self.pause).await;
                }
            }
            Err(err) => {
                // Nobody could be looked up: whoever was not asked yet was not asked.
                run.failed_count = run
                    .to_ask_count
                    .saturating_sub(run.asked_count + run.not_found_count);
                tracing::error!(%project_id, error = %err, "Could not look up a project's members in the workspace to ask them to connect.");
            }
        }
        run.state = "done".to_string();
        run.finished_at = Some(now_iso());
        self.write_run(&key, &run).await;
        self.release_lock(&key, &holder).await;
    }

    /// The direct message: its Markdown lines, its button, and what its
    /// notification says (`getMessage`).
    fn message(
        &self,
        workspace: AskWorkspace,
        asked_by_name: &str,
        project_name: &str,
        project_id: Uuid,
    ) -> AskMessage {
        let product = self.product_name.as_str();
        let workspace_name = workspace.display_name();
        let md = |literals: &[&str], values: &[MarkdownArg<'_>]| {
            FeedMarkdown::template(literals, values)
        };
        let asked_by = if asked_by_name.is_empty() {
            md(&["A Project Admin"], &[])
        } else {
            md(&["**", "**"], &[MarkdownArg::Text(asked_by_name)])
        };
        let in_project = if project_name.is_empty() {
            md(&[""], &[])
        } else {
            md(
                &[" in the **", "** project"],
                &[MarkdownArg::Text(project_name)],
            )
        };
        let mut lines = vec![
            md(
                &["👋 ", " asks you to connect your ", " account to ", "", "."],
                &[
                    MarkdownArg::Markdown(&asked_by),
                    MarkdownArg::Text(workspace_name),
                    MarkdownArg::Text(product),
                    MarkdownArg::Markdown(&in_project),
                ],
            ),
            md(
                &[
                    "Once it is connected, ",
                    "'s buttons and commands in ",
                    " act as you, with your permissions in the project: acknowledge and resolve incidents, add notes and page people without leaving ",
                    ".",
                ],
                &[
                    MarkdownArg::Text(product),
                    MarkdownArg::Text(workspace_name),
                    MarkdownArg::Text(workspace_name),
                ],
            ),
        ];
        let connect_url = self.dashboard_url.as_ref().map(|dashboard| {
            format!(
                "{}/{}/user-settings/{}?{CONNECT_ACCOUNT_QUERY}",
                dashboard.trim_end_matches('/'),
                utf8_percent_encode(&project_id.to_string(), URI_COMPONENT),
                workspace.settings_page()
            )
        });
        let last = if connect_url.is_some() {
            md(
                &[
                    "It takes one click: sign in to ",
                    " if it asks, then allow ",
                    ".",
                ],
                &[
                    MarkdownArg::Text(product),
                    MarkdownArg::Text(workspace_name),
                ],
            )
        } else {
            md(
                &[
                    "In ",
                    ", go to **User Settings → Workspace → ",
                    "** and press **Connect my account with ",
                    "**.",
                ],
                &[
                    MarkdownArg::Text(product),
                    MarkdownArg::Text(workspace_name),
                    MarkdownArg::Text(workspace_name),
                ],
            )
        };
        lines.push(last);
        AskMessage {
            lines,
            connect_url,
            button: workspace.connect_button().to_string(),
            text: format!("You're asked to connect your {workspace_name} account to {product}."),
        }
    }

    /// The workspace account of each person found, by the person's key
    /// (`findAccounts`).
    async fn find_accounts(
        &self,
        project_id: Uuid,
        workspace: AskWorkspace,
        auth: &ProjectAuth,
        people: &[AskPerson],
        key: &str,
    ) -> Result<HashMap<String, String>, String> {
        let mut wanted: HashMap<String, String> = HashMap::new();
        for person in people {
            let email = person.email.trim().to_lowercase();
            if !email.is_empty() {
                wanted.insert(email, person.key.clone());
            }
        }
        if wanted.is_empty() {
            return Ok(HashMap::new());
        }
        match workspace {
            AskWorkspace::MicrosoftTeams => Ok(self.find_teams_accounts(auth, &wanted).await),
            AskWorkspace::Slack => {
                let slack_team_ids = organization::get_of_connection(
                    &self.pool,
                    &self.slack,
                    project_id,
                    &auth.workspace_project_id,
                    &auth.auth_token,
                    &auth.misc_data,
                    false,
                )
                .await
                .map(|org| organization::workspace_ids_to_search(&org, None));
                self.find_slack_accounts(auth, &wanted, key, slack_team_ids.as_deref())
                    .await
                    .map_err(|answer| answer.to_string())
            }
        }
    }

    /// A Slack call, asked again - after a longer wait each time - while Slack
    /// says it is busy (`whenSlackAnswers`).
    async fn when_slack_answers(
        &self,
        auth: &ProjectAuth,
        key: &str,
        method: &str,
        form: &[(&str, String)],
    ) -> Result<Value, SlackAnswer> {
        let mut attempt = 1u32;
        loop {
            match slack_call(
                &self.http,
                &self.slack.api_base_url,
                &auth.auth_token,
                method,
                form,
            )
            .await
            {
                Ok(body) => return Ok(body),
                Err(answer) if attempt < SLACK_BUSY_TRIES && answer.is_unavailable() => {
                    self.refresh_lock(key).await;
                    tokio::time::sleep(self.slack_busy_wait * attempt).await;
                    self.refresh_lock(key).await;
                    attempt += 1;
                }
                Err(answer) => return Err(answer),
            }
        }
    }

    /// Slack accounts by email (`findSlackAccounts`): one by one for a few
    /// people, the workspace's people page by page for more (across each
    /// workspace of an Enterprise organization's installation when `team_ids`
    /// is provided, since `users.list` requires `team_id` on an org token).
    async fn find_slack_accounts(
        &self,
        auth: &ProjectAuth,
        wanted: &HashMap<String, String>,
        key: &str,
        team_ids: Option<&[String]>,
    ) -> Result<HashMap<String, String>, SlackAnswer> {
        let mut found: HashMap<String, String> = HashMap::new();
        let take = |person: Option<SlackPerson>, found: &mut HashMap<String, String>| {
            let Some(person) = person.filter(|p| !p.is_bot && !p.is_deactivated) else {
                return;
            };
            if let Some(person_key) = wanted.get(&person.email.trim().to_lowercase()) {
                found.entry(person_key.clone()).or_insert(person.id);
            }
        };
        if wanted.len() <= SLACK_LOOKUP_ONE_BY_ONE_MAX {
            let mut emails: Vec<&String> = wanted.keys().collect();
            emails.sort();
            for email in emails {
                let answer = self
                    .when_slack_answers(
                        auth,
                        key,
                        "users.lookupByEmail",
                        &[("email", email.clone())],
                    )
                    .await;
                let person = match answer {
                    Ok(body) => body.get("user").and_then(slack_person),
                    Err(SlackAnswer(code))
                        if matches!(
                            code.as_str(),
                            "users_not_found" | "user_not_found" | "missing_scope"
                        ) =>
                    {
                        None
                    }
                    Err(answer) => return Err(answer),
                };
                take(person, &mut found);
            }
            return Ok(found);
        }
        // One workspace's people (None), or each of an organization's workspaces in turn.
        let targets: Vec<Option<&str>> = match team_ids {
            Some(ids) => ids.iter().map(|id| Some(id.as_str())).collect(),
            None => vec![None],
        };
        let mut pages = 0usize;
        let mut read_workspaces = 0usize;
        let mut first_error: Option<SlackAnswer> = None;
        for team_id in targets {
            let mut cursor = String::new();
            let workspace_result: Result<(), SlackAnswer> = async {
                loop {
                    let mut form = vec![("limit", SLACK_PEOPLE_PAGE_SIZE.to_string())];
                    if let Some(tid) = team_id.filter(|s| !s.is_empty()) {
                        form.push(("team_id", tid.to_owned()));
                    }
                    if !cursor.is_empty() {
                        form.push(("cursor", cursor.clone()));
                    }
                    let body = self
                        .when_slack_answers(auth, key, "users.list", &form)
                        .await?;
                    for user in body
                        .get("members")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        take(slack_person(user), &mut found);
                    }
                    cursor = body
                        .pointer("/response_metadata/next_cursor")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    pages += 1;
                    if cursor.is_empty()
                        || found.len() >= wanted.len()
                        || pages >= SLACK_MAX_PEOPLE_PAGES
                    {
                        break;
                    }
                }
                Ok(())
            }
            .await;
            match workspace_result {
                Ok(()) => read_workspaces += 1,
                Err(err) => {
                    if team_ids.is_none() {
                        return Err(err);
                    }
                    tracing::error!(
                        team_id = team_id.unwrap_or_default(),
                        error = %err,
                        "Could not read the people of a Slack workspace of an organization's installation."
                    );
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
            if found.len() >= wanted.len() || pages >= SLACK_MAX_PEOPLE_PAGES {
                break;
            }
        }
        if read_workspaces == 0 {
            if let Some(err) = first_error {
                return Err(err);
            }
        }
        Ok(found)
    }

    /// Microsoft Teams accounts by email or user principal name, in the
    /// rosters of the teams the app is installed in (`findMicrosoftTeamsAccounts`).
    async fn find_teams_accounts(
        &self,
        auth: &ProjectAuth,
        wanted: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        let mut found: HashMap<String, String> = HashMap::new();
        let teams: Vec<&Value> = auth
            .misc_data
            .get("installedTeams")
            .and_then(Value::as_object)
            .map(|teams| teams.values().collect())
            .unwrap_or_default();
        for team in teams {
            if team
                .get("graphTeamId")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                continue;
            }
            let roster = match self.team_roster(team).await {
                Ok(roster) => roster,
                Err(err) => {
                    tracing::error!(error = %err, "Could not read a team's roster to find the project's members in Microsoft Teams.");
                    continue;
                }
            };
            for member in roster {
                for address in [&member.email, &member.user_principal_name] {
                    if let Some(person_key) = wanted.get(&address.trim().to_lowercase()) {
                        found
                            .entry(person_key.clone())
                            .or_insert_with(|| member.aad_object_id.clone());
                    }
                }
            }
            if found.len() >= wanted.len() {
                break;
            }
        }
        found
    }

    /// The token the bot asks with.
    async fn teams_bot_token(&self) -> Result<String, String> {
        let token = self.teams.get_bot_access_token(&self.teams_app);
        token.outside().await.map_err(|err| err.to_string())
    }

    /// The members of an installed team (`getTeamRoster`): the Bot Framework's
    /// paged members of its team thread, 500 at a time.
    async fn team_roster(&self, team: &Value) -> Result<Vec<TeamsRosterMember>, String> {
        let Some(thread_id) = team
            .get("teamsThreadId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return Ok(Vec::new());
        };
        let service_url =
            self.trusted_service_url(team.get("serviceUrl").and_then(Value::as_str))?;
        let bot_token = self.teams_bot_token().await?;
        let mut members = Vec::new();
        let mut continuation: Option<String> = None;
        loop {
            let mut url = format!(
                "{}/v3/conversations/{}/pagedmembers?pageSize=500",
                service_url.trim_end_matches('/'),
                utf8_percent_encode(thread_id, URI_COMPONENT)
            );
            if let Some(token) = &continuation {
                url.push_str(&format!(
                    "&continuationToken={}",
                    utf8_percent_encode(token, URI_COMPONENT)
                ));
            }
            let response = self
                .http
                .get(&url)
                .bearer_auth(&bot_token)
                .send()
                .outside()
                .await
                .map_err(|err| not_reached("Microsoft Teams", err))?;
            let status = response.status();
            let body: Value = response.json().await.unwrap_or(Value::Null);
            if !status.is_success() {
                return Err(format!("The Bot Framework answered {}", status.as_u16()));
            }
            for member in body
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
                let aad_object_id = text("aadObjectId");
                if aad_object_id.is_empty() {
                    continue;
                }
                members.push(TeamsRosterMember {
                    aad_object_id,
                    email: text("email"),
                    user_principal_name: text("userPrincipalName"),
                });
            }
            continuation = body
                .get("continuationToken")
                .and_then(Value::as_str)
                .filter(|token| !token.is_empty())
                .map(str::to_string);
            if continuation.is_none() || members.len() >= MICROSOFT_TEAMS_MAX_ROSTER_MEMBERS {
                return Ok(members);
            }
        }
    }

    /// A stored Bot Framework address when it is Microsoft's, else the cloud's
    /// default; any address in a test (the client does not enforce hosts).
    fn trusted_service_url(&self, stored: Option<&str>) -> Result<String, String> {
        self.teams
            .service_url_of(stored)
            .map_err(|err| err.to_string())
    }

    /// Sends the direct message (`sendMessage`): Slack's `chat.postMessage`
    /// to the member's id, or a Microsoft Teams card in their personal chat
    /// with the bot.
    async fn send_message(
        &self,
        workspace: AskWorkspace,
        auth: &ProjectAuth,
        workspace_user_id: &str,
        message: &AskMessage,
    ) -> Result<(), String> {
        match workspace {
            AskWorkspace::Slack => {
                let mut blocks: Vec<Value> =
                    message.lines.iter().flat_map(slack_sections).collect();
                if let Some(url) = &message.connect_url {
                    blocks.push(json!({
                        "type": "actions",
                        "elements": [{
                            "type": "button",
                            "text": { "type": "plain_text", "text": message.button, "emoji": true },
                            "action_id": CONNECT_ACTION_ID,
                            "url": url,
                            "style": "primary"
                        }]
                    }));
                }
                let body = json!({
                    "channel": workspace_user_id,
                    "blocks": blocks,
                    "unfurl_links": false,
                    "text": message
                        .text
                        .replace('&', "&amp;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;"),
                });
                let response = self
                    .http
                    .post(format!(
                        "{}/chat.postMessage",
                        self.slack.api_base_url.trim_end_matches('/')
                    ))
                    .bearer_auth(&auth.auth_token)
                    .json(&body)
                    .send()
                    .outside()
                    .await
                    .map_err(|err| not_reached("Slack", err))?;
                let answer: Value = response.json().await.unwrap_or(Value::Null);
                if answer.get("ok").and_then(Value::as_bool) == Some(true) {
                    Ok(())
                } else {
                    Err(format!(
                        "Slack answered {}",
                        answer
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown_error")
                    ))
                }
            }
            AskWorkspace::MicrosoftTeams => {
                self.send_teams_message(auth, workspace_user_id, message)
                    .await
            }
        }
    }

    /// A Microsoft Teams direct message as the bot (`sendDirectMessageToUserAsBot`):
    /// in a personal chat the bot already has with the member, or one it opens.
    async fn send_teams_message(
        &self,
        auth: &ProjectAuth,
        aad_object_id: &str,
        message: &AskMessage,
    ) -> Result<(), String> {
        let tenant_id = auth.workspace_project_id.trim();
        if tenant_id.is_empty() {
            return Err("Tenant ID not found in Microsoft Teams integration".to_string());
        }
        let bot_token = self.teams_bot_token().await?;
        let chats: Vec<&Value> = auth
            .misc_data
            .get("availableChats")
            .and_then(Value::as_object)
            .map(|chats| chats.values().collect())
            .unwrap_or_default();
        let captured = chats.iter().find(|chat| {
            chat.get("chatType").and_then(Value::as_str) == Some("personal")
                && chat
                    .get("memberAadObjectIds")
                    .and_then(Value::as_array)
                    .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(aad_object_id)))
        });
        let buttons: Vec<TeamsCardButton> = message
            .connect_url
            .iter()
            .map(|url| TeamsCardButton {
                title: message.button.clone(),
                url: Some(url.clone()),
                data: None,
            })
            .collect();
        let lines: Vec<&str> = message.lines.iter().map(MarkdownText::as_str).collect();
        let markdown = lines.join("\n\n");
        let (service_url, conversation_id) = match captured
            .and_then(|chat| chat.get("id").and_then(Value::as_str).map(|id| (chat, id)))
        {
            Some((chat, chat_id)) => (
                self.trusted_service_url(chat.get("serviceUrl").and_then(Value::as_str))?,
                chat_id.to_string(),
            ),
            None => {
                let stored = chats
                    .iter()
                    .filter_map(|chat| chat.get("serviceUrl").and_then(Value::as_str))
                    .chain(
                        auth.misc_data
                            .get("installedTeams")
                            .and_then(Value::as_object)
                            .into_iter()
                            .flat_map(|teams| teams.values())
                            .filter_map(|team| team.get("serviceUrl").and_then(Value::as_str)),
                    )
                    .find(|url| {
                        !self.teams.enforce_microsoft_hosts
                            || MicrosoftTeamsServiceUrl::is_trusted(url)
                    });
                let service_url = self.trusted_service_url(stored)?;
                let conversation = self
                    .teams
                    .create_personal_conversation(
                        Some(&service_url),
                        &self.teams_app,
                        &bot_token,
                        aad_object_id,
                        tenant_id,
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                (service_url, conversation)
            }
        };
        self.teams
            .send_proactive_card(
                Some(&service_url),
                &conversation_id,
                &bot_token,
                "",
                &markdown,
                &buttons,
            )
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    /// The members of the project - an accepted invitation to one of its
    /// teams - by lower-cased id.
    async fn member_ids(&self, project_id: Uuid) -> Result<Vec<String>, AskError> {
        let ids: Vec<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut seen = HashSet::new();
        Ok(ids
            .into_iter()
            .flatten()
            .map(|id| id.to_string().to_ascii_lowercase())
            .filter(|id| seen.insert(id.clone()))
            .collect())
    }

    /// The people whose account in the workspace is connected, by lower-cased id.
    async fn connected_user_ids(
        &self,
        project_id: Uuid,
        workspace: AskWorkspace,
    ) -> Result<HashSet<String>, AskError> {
        let ids: Vec<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "userId" FROM "WorkspaceUserAuthToken"
               WHERE "projectId" = $1 AND "workspaceType" = $2
                 AND "createdByUserId" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(workspace.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(ids
            .into_iter()
            .flatten()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect())
    }

    /// The people to ask, with their names and email addresses, by name
    /// (`getPeople`).
    async fn people(&self, user_ids: &[String]) -> Result<Vec<AskPerson>, AskError> {
        let ids: Vec<Uuid> = user_ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "name", "email" FROM "User"
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut people: Vec<AskPerson> = rows
            .into_iter()
            .map(|(id, name, email)| AskPerson {
                user_id: id,
                key: id.to_string().to_ascii_lowercase(),
                name: name.unwrap_or_default(),
                email: email.unwrap_or_default(),
            })
            .collect();
        people.sort_by_key(|person| {
            if person.name.is_empty() {
                person.email.to_lowercase()
            } else {
                person.name.to_lowercase()
            }
        });
        Ok(people)
    }

    /// Who asked, by name, else email (`getName`).
    async fn name_of(&self, user_id: Uuid) -> Result<String, AskError> {
        let row: Option<(Option<String>, Option<String>)> =
            sqlx::query_as(r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1"#)
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed)?;
        Ok(row
            .and_then(|(name, email)| name.filter(|n| !n.is_empty()).or(email))
            .unwrap_or_default())
    }

    /// The project's name, for its members' message; none when it cannot be read.
    async fn project_name(&self, project_id: Uuid) -> String {
        sqlx::query_scalar::<_, Option<String>>(r#"SELECT "name" FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
            .flatten()
            .unwrap_or_default()
    }

    async fn write_run(&self, key: &str, run: &AskRun) {
        if let Err(err) = self
            .cache
            .set(
                &cache_key(RUN_NAMESPACE, key),
                run.to_json().to_string(),
                RUN_KEPT_FOR,
            )
            .await
        {
            tracing::debug!(error = %err, "Could not keep how asking members to connect is going.");
        }
    }

    async fn mark_asked(&self, key: &str, user_key: &str) {
        if let Err(err) = self
            .cache
            .set(
                &cache_key(ASKED_NAMESPACE, &format!("{key}:{user_key}")),
                now_iso(),
                Duration::from_secs(ASK_AGAIN_AFTER_HOURS * 60 * 60),
            )
            .await
        {
            tracing::debug!(error = %err, "Could not remember that a member was asked to connect.");
        }
    }

    /// Extends the lock while this server holds it (`keepLock`).
    async fn keep_lock(&self, key: &str, holder: &str) {
        let lock = cache_key(LOCK_NAMESPACE, key);
        match self.cache.get(&lock).await {
            Ok(Some(current)) if current == holder => {
                if let Err(err) = self.cache.set(&lock, holder.to_string(), LOCK_FOR).await {
                    tracing::debug!(error = %err, "Could not extend the lock of asking members to connect.");
                }
            }
            Ok(_) => {}
            Err(err) => {
                tracing::debug!(error = %err, "Could not extend the lock of asking members to connect.");
            }
        }
    }

    /// Extends whatever holds the lock now, around a wait for a busy Slack.
    async fn refresh_lock(&self, key: &str) {
        let lock = cache_key(LOCK_NAMESPACE, key);
        if let Ok(Some(current)) = self.cache.get(&lock).await {
            let _ = self.cache.set(&lock, current, LOCK_FOR).await;
        }
    }

    /// Gives the lock back, if it is still this server's (`releaseLock`).
    async fn release_lock(&self, key: &str, holder: &str) {
        if let Err(err) = self
            .atomic
            .delete_if_value(&cache_key(LOCK_NAMESPACE, key), holder)
            .await
        {
            tracing::debug!(error = %err, "Could not release the lock of asking members to connect.");
        }
    }
}

/// The direct message: Markdown lines, a Connect button, and what its
/// notification says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskMessage {
    pub lines: Vec<MarkdownText>,
    pub connect_url: Option<String>,
    pub button: String,
    pub text: String,
}

/// A member of a team's roster (`MicrosoftTeamsRosterMember`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct TeamsRosterMember {
    aad_object_id: String,
    email: String,
    user_principal_name: String,
}

#[cfg(test)]
mod ask_to_connect_unit_tests {
    use super::*;
    use crate::teams::fake_microsoft::FakeMicrosoft;
    use axum::extract::{Path, Query};
    use axum::http::StatusCode;
    use axum::routing::{any, get, post};
    use axum::{Json, Router};
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn ask_to_connect_parse_debug_slack_pagination_retry_org_and_teams_personal_chat(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(AskWorkspace::parse("Slack"), Some(AskWorkspace::Slack));
        assert_eq!(
            AskWorkspace::parse("MicrosoftTeams"),
            Some(AskWorkspace::MicrosoftTeams)
        );
        assert_eq!(AskWorkspace::parse("Matrix"), None);
        assert_eq!(failed("boom"), AskError::Failed("boom".to_owned()));

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let slack_calls = Arc::new(AtomicUsize::new(0));
        let slack_mode = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/slack/{method}",
                post({
                    let slack_calls = Arc::clone(&slack_calls);
                    let slack_mode = Arc::clone(&slack_mode);
                    move |Path(method): Path<String>, body: String| {
                        let slack_calls = Arc::clone(&slack_calls);
                        let slack_mode = Arc::clone(&slack_mode);
                        async move {
                            let m = slack_mode.load(Ordering::SeqCst);
                            match method.as_str() {
                                "users.list" => {
                                    let n = slack_calls.fetch_add(1, Ordering::SeqCst);
                                    if m == 1 {
                                        return (
                                            StatusCode::OK,
                                            Json(json!({ "ok": false, "error": "fatal_error" })),
                                        );
                                    }
                                    if n == 0 {
                                        // Trigger rate-limit retry (calls refresh_lock + slack_busy_wait!)
                                        return (
                                            StatusCode::TOO_MANY_REQUESTS,
                                            Json(json!({ "ok": false, "error": "ratelimited" })),
                                        );
                                    }
                                    if !body.contains("cursor=next-page") {
                                        (
                                            StatusCode::OK,
                                            Json(json!({
                                                "ok": true,
                                                "members": [{ "id": "UOTHER", "profile": { "email": "other@ask.test" } }],
                                                "response_metadata": { "next_cursor": "next-page" }
                                            })),
                                        )
                                    } else {
                                        (
                                            StatusCode::OK,
                                            Json(json!({
                                                "ok": true,
                                                "members": [{ "id": "UALICE", "profile": { "email": "alice@ask.test" } }],
                                                "response_metadata": { "next_cursor": "" }
                                            })),
                                        )
                                    }
                                }
                                "conversations.open" => (
                                    StatusCode::OK,
                                    Json(json!({ "ok": true, "channel": { "id": "D12345" } })),
                                ),
                                "chat.postMessage" => (
                                    StatusCode::OK,
                                    Json(json!({ "ok": false, "error": "cannot_dm_bot" })),
                                ),
                                _ => (StatusCode::OK, Json(json!({ "ok": true }))),
                            }
                        }
                    }
                }),
            )
            .route(
                "/{tenant}/oauth2/v2.0/token",
                post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({ "access_token": "bot-tok", "expires_in": 3600 })),
                    )
                }),
            )
            .route(
                "/v3/conversations/{conv}/pagedmembers",
                get(|Path(conv): Path<String>, Query(q): Query<HashMap<String, String>>| async move {
                    if conv.contains("badteam") {
                        return (StatusCode::FORBIDDEN, Json(json!({ "error": "forbidden" })));
                    }
                    if !q.contains_key("continuationToken") {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "continuationToken": "tok-2",
                                "members": [{ "aadObjectId": "aad-x", "email": "other@ask.test", "userPrincipalName": "other@ask.test" }]
                            })),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "members": [{ "aadObjectId": "aad-alice", "email": "alice@ask.test", "userPrincipalName": "alice@ask.test" }]
                            })),
                        )
                    }
                }),
            )
            .route(
                "/v3/conversations/{conv}/activities",
                post(|| async { (StatusCode::OK, Json(json!({ "id": "act-1" }))) }),
            )
            .fallback(any(|| async { (StatusCode::OK, Json(json!({ "ok": true }))) }));

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let secret = "0123456789abcdef0123456789abcdef";
        let svc = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: secret.to_owned(),
                ..PgServiceConfig::default()
            },
        ));
        let cache = Arc::new(LocalCacheBackend::new(64));
        let mut teams =
            MicrosoftTeamsClient::new(crate::teams::MicrosoftTeamsCloud::Commercial, false);
        teams.sign_in_origin_override = Some(base.clone());
        teams.graph_origin_override = Some(base.clone());
        teams.retry_base_delay = Duration::from_millis(1);
        teams.retry_max_delay = Duration::from_millis(5);
        let ask = WorkspaceAskToConnect::new(
            pool.clone(),
            Arc::clone(&svc),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
            Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>,
        )
        .with_slack_client(SlackClient::new(format!("{base}/slack"), false))
        .with_teams_client(teams)
        .with_product_name("AcmeUptime")
        .with_teams_app(FakeMicrosoft::app())
        .with_waits(Duration::from_millis(1), Duration::from_millis(1));
        assert!(format!("{ask:?}").contains("WorkspaceAskToConnect"));

        // Seed Project, Team, and SLACK_LOOKUP_ONE_BY_ONE_MAX + 1 (21) users so Slack uses users.list pagination!
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Ask Proj', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project_id)
        .bind(format!("ask-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Ops', $3, NOW(), NOW(), 1)"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(format!("t-{}", team_id.simple()))
        .execute(&pool)
        .await?;
        for i in 0..=SLACK_LOOKUP_ONE_BY_ONE_MAX {
            let uid = if i == 0 { user_id } else { Uuid::new_v4() };
            let email = if i == 0 {
                "alice@ask.test".to_owned()
            } else {
                format!("user{i}@ask.test")
            };
            let name = if i == 0 {
                "Alice".to_owned()
            } else {
                format!("User {i}")
            };
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
            )
            .bind(uid)
            .bind(name)
            .bind(email)
            .bind(format!("u-{}", uid.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(team_id)
            .bind(uid)
            .execute(&pool)
            .await?;
        }

        // 1. Slack run: rate-limit retry + cursor pagination + chat.postMessage refusal -> failed_count = 1
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Slack', 'T123', $3, '{"teamId":"T123"}'::jsonb, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ou_crypto::encrypt("xoxb-ask", secret))
        .execute(&pool)
        .await?;

        let (started, handle) = ask.start(project_id, AskWorkspace::Slack, user_id).await?;
        assert_eq!(
            started.run.to_ask_count,
            (SLACK_LOOKUP_ONE_BY_ONE_MAX + 1) as u64
        );
        if let Some(h) = handle {
            let _ = h.await;
        }
        let raw_slack = cache
            .get(&cache_key(
                RUN_NAMESPACE,
                &run_key(project_id, AskWorkspace::Slack),
            ))
            .await?
            .ok_or("expected slack run in cache")?;
        let val_slack: Value = serde_json::from_str(&raw_slack)?;
        assert_eq!(val_slack["failedCount"].as_u64(), Some(1));

        // 2. Slack org installation multi-team users.list error handling
        slack_mode.store(1, Ordering::SeqCst);
        let org_misc = json!({
            "isEnterpriseInstall": true,
            "enterpriseId": "E123",
            "workspacesReadAt": Utc::now().to_rfc3339(),
            "workspaces": [
                { "id": "T1", "name": "One" },
                { "id": "T2", "name": "Two" }
            ]
        });
        sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "miscData" = $2
               WHERE "projectId" = $1 AND "workspaceType" = 'Slack'"#,
        )
        .bind(project_id)
        .bind(org_misc)
        .execute(&pool)
        .await?;
        let (_, handle2) = ask.start(project_id, AskWorkspace::Slack, user_id).await?;
        if let Some(h) = handle2 {
            let _ = h.await;
        }
        let raw_org = cache
            .get(&cache_key(
                RUN_NAMESPACE,
                &run_key(project_id, AskWorkspace::Slack),
            ))
            .await?
            .ok_or("expected org run in cache")?;
        let val_org: Value = serde_json::from_str(&raw_org)?;
        assert!(
            val_org["failedCount"].as_u64().unwrap_or(0) >= 1,
            "unexpected org run: {val_org}"
        );

        // 3. Teams run: bad team roster skipped + good team continuationToken pagination + personal chat reuse!
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'MicrosoftTeams', 'tenant-1', $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ou_crypto::encrypt("ms-tok", secret))
        .bind(json!({
            "serviceUrl": base,
            "tenantId": "tenant-1",
            "installedTeams": {
                "19:badteam@thread.tacv2": { "id": "19:badteam@thread.tacv2", "graphTeamId": "g-bad", "teamsThreadId": "19:badteam@thread.tacv2", "serviceUrl": base, "name": "Bad" },
                "19:goodteam@thread.tacv2": { "id": "19:goodteam@thread.tacv2", "graphTeamId": "g-good", "teamsThreadId": "19:goodteam@thread.tacv2", "serviceUrl": base, "name": "Good" }
            },
            "availableChats": {
                "19:personal-alice@unq.gbl.spaces": {
                    "id": "19:personal-alice@unq.gbl.spaces",
                    "chatType": "personal",
                    "serviceUrl": base,
                    "memberAadObjectIds": ["aad-alice"]
                }
            }
        }))
        .execute(&pool)
        .await?;
        let (_, asking) = ask
            .start(project_id, AskWorkspace::MicrosoftTeams, user_id)
            .await?;
        asking.ok_or("nobody was asked in Teams")?.await?;
        let key = run_key(project_id, AskWorkspace::MicrosoftTeams);
        let of_teams = cache.get(&cache_key(RUN_NAMESPACE, &key)).await?;
        let of_teams: Value = serde_json::from_str(&of_teams.ok_or("no run in Teams")?)?;
        assert_eq!(
            of_teams["askedCount"],
            json!(1),
            "Alice is found: {of_teams}"
        );
        assert_eq!(
            of_teams["notFoundCount"],
            json!(SLACK_LOOKUP_ONE_BY_ONE_MAX)
        );
        assert_eq!(of_teams["failedCount"], json!(0));

        srv.abort();
        Ok(())
    }

    #[tokio::test]
    async fn connected_user_ids_ignores_links_with_a_creator(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let typed_user = Uuid::new_v4();
        let signed_user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Ask Links', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project_id)
        .bind(format!("al-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        for (uid, tag) in [(typed_user, "typed"), (signed_user, "signed")] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
            )
            .bind(uid)
            .bind(format!("{tag}@example.com"))
            .bind(tag)
            .bind(format!("{tag}-{}", uid.simple()))
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" (
                   "_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken",
                   "miscData", "createdByUserId", "createdAt", "updatedAt", "version"
               ) VALUES
                   ($1, $2, $3, 'Slack', 'U_TYPED', '', '{}'::jsonb, $3, NOW(), NOW(), 1),
                   ($4, $2, $5, 'Slack', 'U_SIGNED', '', '{}'::jsonb, NULL, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(typed_user)
        .bind(Uuid::new_v4())
        .bind(signed_user)
        .execute(&pool)
        .await?;

        let svc = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let cache = Arc::new(LocalCacheBackend::new(16));
        let ask = WorkspaceAskToConnect::new(
            pool,
            svc,
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
            Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>,
        );
        let connected = ask
            .connected_user_ids(project_id, AskWorkspace::Slack)
            .await?;
        assert!(!connected.contains(&typed_user.to_string().to_ascii_lowercase()));
        assert!(connected.contains(&signed_user.to_string().to_ascii_lowercase()));
        Ok(())
    }
}
