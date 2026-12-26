//! A Slack, Microsoft Teams, Mattermost or Matrix connection, or a rule's channel, that stopped
//! taking posts, written down (Node's `WorkspaceBrokenState` and `WorkspaceBrokenNotice`, #12939;
//! Mattermost's, #13055).
//!
//! A connection counted as connected for as long as its row existed: an uninstalled app, a
//! revoked token, an archived channel made every post fail while the project's pages said
//! Connected, and nobody was told. How each post went ([`crate::workspace_post_refusal`] reads the
//! workspace's answer) is written where it belongs:
//!
//! - the connection's refusal on the project's connection (`WorkspaceProjectAuthToken
//!   .brokenSince`, `brokenReason`), and the project's owners and admins are emailed once, by
//!   whichever server marks it first (one statement claims the mark);
//! - a channel's on the rules that post in it (`WorkspaceNotificationRule.brokenSince`,
//!   `brokenReason`);
//! - a post that goes out clears both, as connecting again clears the connection's;
//! - Slack saying the app was uninstalled, or its bot's token revoked, marks every project
//!   connected through that installation at once ([`mark_connections_broken`]), its owners and
//!   admins told as for a refused post; the connections are kept, for connecting again;
//! - the Bot Framework refusing the server's own Teams bot - a 401, `BotNotRegistered` - on
//!   neither: every project posts as that bot, so it is told to OneUptime Health
//!   ([`crate::workspace_app_outcomes`], #13054), and a Teams post that goes out tells it the bot
//!   is taken again.
//!
//! A message is judged whole, once all its posts are made: a rule that names two channels, one
//! archived, stays marked while the other takes its posts, and a connection one post was refused
//! with is marked whatever another said.
//!
//! Only what changes is written: the post knows the connection's state from the row it read to
//! post, and each rule's from the rules it matched ([`PayloadRule`]), so a post that goes out as
//! before reads and writes nothing more. A workspace not answering now - a rate limit, an outage -
//! marks nothing.
//!
//! Never fails: how a post went is bookkeeping, and the post itself, and the other destinations of
//! the message, carry on whatever happens here.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::escape::escape_html;
use ou_config::{should_block_private_addresses, EnvSource};
use ou_db_pg::project_people::{users_holding, ProjectPerson};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::PgService;
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::email_log::EmailAbout;
use crate::email_service::{
    EmailSendError, EmailSendOptions, MailService, OutgoingEmail, ProviderMailTransports,
};
use crate::email_settings::{read_server_email_environment, SERVER_EMAIL_ENVIRONMENT_VARIABLES};
use crate::email_store::PgEmailStore;
use crate::email_templates::{EmailEnvelope, EmailRenderSettings};
use crate::smtp_egress::EgressPolicy;
use crate::workspace_app_health::MicrosoftTeamsPostOutcome;
use crate::workspace_app_outcomes;
use crate::workspace_post_refusal::{PostRefusal, RefusalScope};
use crate::workspace_refusal::workspace_display_name;

/// The longest reason kept: the columns hold 500 characters (`MAX_REASON_LENGTH`).
const MAX_REASON_LENGTH: usize = 500;

/// How long the mail service is waited on for one person's email (`OWNER_EMAIL_TIMEOUT_IN_MS`).
const OWNER_EMAIL_TIMEOUT: Duration = Duration::from_secs(60);

/// The template the email is written with (`EmailTemplateType.SimpleMessage`).
const SIMPLE_MESSAGE_TEMPLATE: &str = "SimpleMessage.hbs";

/// The permissions whose holders are told a connection stopped working, in the order they are
/// asked for.
const TOLD_PERMISSIONS: [&str; 2] = ["ProjectOwner", "ProjectAdmin"];

/// The installation's own name, as every email names it (`ProductBrandingText.getProductName`).
const PRODUCT_NAME: &str = "OneUptime";

/// The most connections read of one workspace (`LIMIT_MAX`).
const CONNECTIONS_READ_LIMIT: i64 = 10_000;

/// A notification rule whose channel a post is for, and whether that channel had refused its
/// posts already (`WorkspacePayloadRule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayloadRule {
    /// The rule.
    pub id: Uuid,
    /// Whether it was marked when it was read (`brokenSince`).
    pub is_broken: bool,
}

/// A refusal read from a post, with the channel it was for, as people name it: `#incidents`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// What the workspace's answer says.
    pub refusal: PostRefusal,
    /// The channel or chat it was refused for.
    pub destination: String,
}

/// One post of a message, once it was made (`WorkspacePostOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostOutcome {
    /// The workspace.
    pub workspace_type: WorkspaceType,
    /// The connection it was posted with.
    pub connection_id: Uuid,
    /// Whether that connection was marked when it was read to post.
    pub connection_was_broken: bool,
    /// The rules whose channel it was posted in.
    pub rules: Vec<PayloadRule>,
    /// The refusals it met: per channel, or what stopped it as a whole.
    pub refusals: Vec<Refused>,
    /// Whether it went out in some channel.
    pub is_posted: bool,
}

/// A project's connection to a workspace, as [`mark_connections_broken`] marks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectConnection {
    /// The connection (`WorkspaceProjectAuthToken`).
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
}

/// A channel as people name it (`getDestination`): Slack's with its `#`, the others' as they are.
pub fn destination_of(workspace_type: WorkspaceType, name: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        return "the channel".to_string();
    }
    if workspace_type == WorkspaceType::Slack && !name.starts_with('#') {
        return format!("#{name}");
    }
    name.to_string()
}

/// A reason as kept: at most [`MAX_REASON_LENGTH`] characters.
fn cut(text: &str) -> String {
    text.chars().take(MAX_REASON_LENGTH).collect()
}

/// How a connection's posts of one message went.
struct ConnectionOutcome {
    workspace_type: WorkspaceType,
    connection_id: Uuid,
    was_broken: bool,
    refusal: Option<String>,
    is_posted: bool,
}

/// How the posts to a rule's channels of one message went.
struct RuleOutcome {
    rule: PayloadRule,
    refusal: Option<String>,
    is_posted: bool,
}

/// What a message's posts change: the marks to write and to clear, and what OneUptime Health is
/// told of the server's Teams bot.
#[derive(Debug, Default, PartialEq, Eq)]
struct Changes {
    /// Connections to mark, with their workspace and what it answered.
    connections_broken: Vec<(Uuid, WorkspaceType, String)>,
    connections_cleared: Vec<Uuid>,
    /// Rules to mark, with the channel and what its workspace answered: `#ops: is_archived`.
    rules_broken: Vec<(Uuid, String)>,
    rules_cleared: Vec<Uuid>,
    teams_bot: Option<MicrosoftTeamsPostOutcome>,
}

/// What the posts of one message change (`recordPosts`' judgment): a refusal wins over a post
/// that went out, and only a change is written.
fn changes_of(posts: &[PostOutcome]) -> Changes {
    let mut connections: Vec<ConnectionOutcome> = Vec::new();
    let mut rules: Vec<RuleOutcome> = Vec::new();
    // How the server's own Teams bot fared in this message (#13054).
    let mut is_teams_bot_posted = false;
    let mut teams_bot_refusal: Option<String> = None;
    for post in posts {
        let first = |scope: RefusalScope| {
            post.refusals
                .iter()
                .find(|refused| refused.refusal.scope == scope)
        };
        if post.workspace_type == WorkspaceType::MicrosoftTeams {
            is_teams_bot_posted |= post.is_posted;
            if teams_bot_refusal.is_none() {
                teams_bot_refusal = first(RefusalScope::App).map(|app| app.refusal.code.clone());
            }
        }
        let connection_refusal = first(RefusalScope::Connection);
        let channel_refusal = first(RefusalScope::Channel);
        let at = match connections
            .iter()
            .position(|known| known.connection_id == post.connection_id)
        {
            Some(at) => at,
            None => {
                connections.push(ConnectionOutcome {
                    workspace_type: post.workspace_type,
                    connection_id: post.connection_id,
                    was_broken: post.connection_was_broken,
                    refusal: None,
                    is_posted: false,
                });
                connections.len() - 1
            }
        };
        if let Some(connection) = connections.get_mut(at) {
            if connection.refusal.is_none() {
                connection.refusal = connection_refusal.map(|refused| refused.refusal.code.clone());
            }
            connection.is_posted |= post.is_posted;
        }
        // The connection refused for the rules: their channels said nothing.
        if connection_refusal.is_some() {
            continue;
        }
        for rule in &post.rules {
            let at = match rules.iter().position(|known| known.rule.id == rule.id) {
                Some(at) => at,
                None => {
                    rules.push(RuleOutcome {
                        rule: *rule,
                        refusal: None,
                        is_posted: false,
                    });
                    rules.len() - 1
                }
            };
            if let Some(outcome) = rules.get_mut(at) {
                if outcome.refusal.is_none() {
                    outcome.refusal = channel_refusal.map(|refused| {
                        format!("{}: {}", refused.destination, refused.refusal.code)
                    });
                }
                outcome.is_posted |= post.is_posted;
            }
        }
    }
    let mut changes = Changes::default();
    // A post that went out says the Bot Framework takes the bot; a refusal of the bot itself says
    // it does not, for every project.
    if is_teams_bot_posted {
        changes.teams_bot = Some(MicrosoftTeamsPostOutcome::Posted);
    } else if let Some(refusal) = teams_bot_refusal {
        changes.teams_bot = Some(MicrosoftTeamsPostOutcome::Refused(refusal));
    }
    for connection in connections {
        match connection.refusal {
            Some(reason) if !connection.was_broken => changes.connections_broken.push((
                connection.connection_id,
                connection.workspace_type,
                reason,
            )),
            Some(_) => {}
            None if connection.is_posted && connection.was_broken => {
                changes.connections_cleared.push(connection.connection_id);
            }
            None => {}
        }
    }
    for outcome in rules {
        match outcome.refusal {
            Some(reason) if !outcome.rule.is_broken => {
                changes.rules_broken.push((outcome.rule.id, reason));
            }
            Some(_) => {}
            None if outcome.is_posted && outcome.rule.is_broken => {
                changes.rules_cleared.push(outcome.rule.id);
            }
            None => {}
        }
    }
    changes
}

/// What tells a project's owners and admins that a connection stopped taking posts: the mail
/// service, and the Dashboard's address the email links to.
#[derive(Clone, Default)]
pub struct BrokenNotice {
    /// The mail service; the server's own, built from its settings when first needed, by default.
    pub mail: Option<Arc<MailService>>,
    /// The Dashboard's address (`DashboardClientUrl`): `https://oneuptime.example.com/dashboard`.
    /// None when the server's address is not configured (no `HOST`), and the email names no page.
    pub dashboard_url: Option<String>,
}

impl std::fmt::Debug for BrokenNotice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrokenNotice")
            .field("dashboard_url", &self.dashboard_url)
            .finish_non_exhaustive()
    }
}

impl BrokenNotice {
    /// The notice as the server's settings configure it: the Dashboard at `HTTP_PROTOCOL://HOST`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            mail: None,
            dashboard_url: dashboard_url(env),
        }
    }
}

/// The Dashboard's address: none on a server without a `HOST`.
pub(crate) fn dashboard_url(env: &EnvSource) -> Option<String> {
    let host = env.get("HOST")?.trim().trim_end_matches('/');
    let protocol = env.http_protocol();
    (!host.is_empty()).then(|| format!("{protocol}://{host}/dashboard"))
}

/// The page of each workspace, under a project's settings, where the project is connected, and
/// under a person's own, where they connect their account.
pub(crate) const fn integration_page(workspace_type: WorkspaceType) -> &'static str {
    match workspace_type {
        WorkspaceType::Slack => "slack-integration",
        WorkspaceType::MicrosoftTeams => "microsoft-teams-integration",
        WorkspaceType::Mattermost => "mattermost-integration",
        WorkspaceType::Matrix => "matrix-integration",
    }
}

/// A moment as English readers read it (`formatEnglishTime`): `2026-12-19 17:25 UTC`.
pub(crate) fn english_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// The email a project's owners and admins get when its connection stops taking posts
/// (`WorkspaceBrokenNotice.getEmail`): its subject, and its message as HTML - since when, what the
/// workspace said, what stops (the rules' posts), and the page where it is connected again.
pub fn broken_email(
    dashboard_url: Option<&str>,
    project_id: Uuid,
    project_name: &str,
    workspace_type: WorkspaceType,
    broken_since: DateTime<Utc>,
    reason: &str,
) -> (String, String) {
    let workspace = workspace_display_name(workspace_type);
    // What usually happened, and what to do first: a project connects Mattermost and Matrix with
    // its own bot's access token, Slack and Microsoft Teams by installing the app.
    let cause = if matches!(
        workspace_type,
        WorkspaceType::Mattermost | WorkspaceType::Matrix
    ) {
        format!("This usually means the access token of {PRODUCT_NAME}'s bot was revoked in {workspace}, or the bot account was deactivated. Create a new access token for the bot, then connect {workspace} again in Project Settings > Workspace > {workspace}")
    } else {
        format!("This usually means the {PRODUCT_NAME} app was removed from {workspace}, or its access was revoked. Connect {workspace} again in Project Settings > Workspace > {workspace}")
    };
    let mut parts = vec![
        escape_html(&format!(
            "{workspace} has refused every post {PRODUCT_NAME} makes for {project_name} since {}, so the incidents, alerts and other updates your notification rules post there don't arrive. Pages by SMS, phone call, push and email still go out.",
            english_time(broken_since)
        )),
        format!("{} said: {}", escape_html(workspace), escape_html(reason)),
        escape_html(&format!(
            "{cause}: the notification rules are kept, and post again once it is connected. {PRODUCT_NAME} emails you once each time the connection stops working."
        )),
    ];
    if let Some(dashboard) = dashboard_url.filter(|url| !url.trim().is_empty()) {
        let link = escape_html(&format!(
            "{}/{project_id}/settings/{}",
            dashboard.trim_end_matches('/'),
            integration_page(workspace_type)
        ));
        parts.push(format!("<a href=\"{link}\">{link}</a>"));
    }
    (
        format!("{workspace} stopped taking {PRODUCT_NAME}'s posts for {project_name}"),
        parts.join(" <br/> <br/> "),
    )
}

fn server_mail_service_from_env(service: Arc<PgService>, env: &EnvSource) -> MailService {
    let mut warnings = Vec::new();
    let is_billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, &mut warnings);
    let block_private = should_block_private_addresses(env, is_billing_enabled, &mut warnings);
    let environment: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
        .iter()
        .filter_map(|&name| Some((name.to_string(), env.get(name)?.to_string())))
        .collect();
    let notice = BrokenNotice::from_env(env);
    let admin_dashboard_url = notice
        .dashboard_url
        .as_deref()
        .and_then(|dashboard| dashboard.strip_suffix("/dashboard"))
        .map_or_else(
            || "http://localhost/admin".to_string(),
            |base| format!("{base}/admin"),
        );
    MailService::new(
        Arc::new(PgEmailStore::new(service)),
        Arc::new(ProviderMailTransports::new(
            Arc::new(LocalCacheBackend::new(16)),
            EgressPolicy::new(block_private),
        )),
        read_server_email_environment(&environment),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled,
            server_support_email: None,
            year: None,
        },
        admin_dashboard_url,
    )
}

/// The server's own mail service, as the process's settings configure it (`MailService`): its
/// `GLOBAL_EMAIL_` variables, else the email settings saved in OneUptime.
fn server_mail_service(service: Arc<PgService>) -> MailService {
    let env = EnvSource::from_process_env().unwrap_or_default();
    server_mail_service_from_env(service, &env)
}

/// Writes how the posts of one message went (`recordPosts`): on the project's connections and on
/// the rules whose channels they were, and to OneUptime Health for the server's Teams bot. Never
/// fails: what cannot be written is logged.
pub async fn record_posts(
    pool: &PgPool,
    service: &Arc<PgService>,
    notice: &BrokenNotice,
    project_id: Uuid,
    posts: &[PostOutcome],
) {
    if posts.is_empty() {
        return;
    }
    let changes = changes_of(posts);
    // Told, never waited for.
    if let Some(outcome) = changes.teams_bot {
        let _ = workspace_app_outcomes::microsoft_teams_post(outcome);
    }
    let written = async {
        for (connection_id, workspace_type, reason) in &changes.connections_broken {
            mark_connection_broken(
                pool,
                service,
                notice,
                project_id,
                *workspace_type,
                *connection_id,
                reason,
            )
            .await?;
        }
        for connection_id in &changes.connections_cleared {
            sqlx::query(
                r#"UPDATE "WorkspaceProjectAuthToken"
                   SET "brokenSince" = NULL, "brokenReason" = NULL
                   WHERE "_id" = $1"#,
            )
            .bind(connection_id)
            .execute(pool)
            .await?;
        }
        // A rule marked already keeps the time it was first.
        for (rule_id, reason) in &changes.rules_broken {
            sqlx::query(
                r#"UPDATE "WorkspaceNotificationRule"
                   SET "brokenSince" = $2, "brokenReason" = $3
                   WHERE "_id" = $1 AND "brokenSince" IS NULL"#,
            )
            .bind(rule_id)
            .bind(Utc::now())
            .bind(cut(reason))
            .execute(pool)
            .await?;
        }
        for rule_id in &changes.rules_cleared {
            sqlx::query(
                r#"UPDATE "WorkspaceNotificationRule"
                   SET "brokenSince" = NULL, "brokenReason" = NULL
                   WHERE "_id" = $1"#,
            )
            .bind(rule_id)
            .execute(pool)
            .await?;
        }
        Ok::<(), sqlx::Error>(())
    };
    if let Err(error) = written.await {
        tracing::warn!(
            %project_id,
            %error,
            "Could not write down how the posts of a message went."
        );
    }
}

/// Every project connected under `workspace_project_id` - a Slack workspace's team id, or an
/// Enterprise organization's id - one connection each (a project connected twice is one project),
/// the oldest connection first (`WorkspaceProjectResolver.findConnections`).
pub async fn connections_of(
    pool: &PgPool,
    workspace_type: WorkspaceType,
    workspace_project_id: &str,
) -> Result<Vec<ProjectConnection>, sqlx::Error> {
    let rows: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "_id", "projectId" FROM "WorkspaceProjectAuthToken"
           WHERE "workspaceType" = $1 AND "workspaceProjectId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(workspace_type.as_str())
    .bind(workspace_project_id)
    .bind(CONNECTIONS_READ_LIMIT)
    .fetch_all(pool)
    .await?;
    let mut connections: Vec<ProjectConnection> = Vec::new();
    for (id, project_id) in rows {
        let Some(project_id) = project_id else {
            continue;
        };
        if !connections
            .iter()
            .any(|known| known.project_id == project_id)
        {
            connections.push(ProjectConnection { id, project_id });
        }
    }
    Ok(connections)
}

/// Slack said the app was uninstalled from a workspace, or its token revoked (`app_uninstalled`,
/// `tokens_revoked`): every project connected to it is marked at once, before a post finds out,
/// and its owners and admins are told once (`markConnectionsBroken`). The connections are kept,
/// for connecting again. Never fails: a connection that cannot be marked is logged, and the others
/// are marked all the same.
pub async fn mark_connections_broken(
    pool: &PgPool,
    service: &Arc<PgService>,
    notice: &BrokenNotice,
    workspace_type: WorkspaceType,
    connections: &[ProjectConnection],
    reason: &str,
) {
    for connection in connections {
        let marked = mark_connection_broken(
            pool,
            service,
            notice,
            connection.project_id,
            workspace_type,
            connection.id,
            reason,
        )
        .await;
        if let Err(error) = marked {
            tracing::warn!(
                project_id = %connection.project_id,
                workspace = workspace_type.as_str(),
                %error,
                "Could not mark a project's workspace connection as not working."
            );
        }
    }
}

/// Marks the connection as not working since now, once (`markConnectionBroken`): the statement
/// that finds it working marks it, and only that server tells the project's owners and admins.
async fn mark_connection_broken(
    pool: &PgPool,
    service: &Arc<PgService>,
    notice: &BrokenNotice,
    project_id: Uuid,
    workspace_type: WorkspaceType,
    connection_id: Uuid,
    reason: &str,
) -> Result<(), sqlx::Error> {
    let broken_since = Utc::now();
    let reason = cut(reason);
    let marked = sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "brokenSince" = $2, "brokenReason" = $3
           WHERE "_id" = $1 AND "brokenSince" IS NULL"#,
    )
    .bind(connection_id)
    .bind(broken_since)
    .bind(&reason)
    .execute(pool)
    .await?;
    if marked.rows_affected() == 0 {
        return Ok(());
    }
    tracing::warn!(
        %project_id,
        workspace = workspace_type.as_str(),
        %reason,
        "A project's workspace connection stopped taking posts."
    );
    tell_owners_and_admins(
        pool,
        service,
        notice,
        project_id,
        workspace_type,
        broken_since,
        &reason,
    )
    .await;
    Ok(())
}

/// The people who hold Project Owner or Project Admin in the project, each once.
async fn owners_and_admins(
    service: &PgService,
    project_id: Uuid,
) -> Result<Vec<ProjectPerson>, ou_db_pg::DbError> {
    let mut people: Vec<ProjectPerson> = Vec::new();
    for permission in TOLD_PERMISSIONS {
        for person in users_holding(service, project_id, permission).await? {
            if !people.iter().any(|known| known.id == person.id) {
                people.push(person);
            }
        }
    }
    Ok(people)
}

/// Emails the project's owners and admins that the connection stopped taking posts
/// (`tellOwnersAndAdmins`). A failure to email is logged: the project's page and OneUptime Health
/// still say it.
async fn tell_owners_and_admins(
    pool: &PgPool,
    service: &Arc<PgService>,
    notice: &BrokenNotice,
    project_id: Uuid,
    workspace_type: WorkspaceType,
    broken_since: DateTime<Utc>,
    reason: &str,
) {
    let people = match owners_and_admins(service, project_id).await {
        Ok(people) => people,
        Err(error) => {
            tracing::error!(
                %project_id,
                %error,
                "Could not read who to tell that a project's workspace connection stopped taking posts."
            );
            return;
        }
    };
    if people.is_empty() {
        return;
    }
    let project_name: Option<String> =
        sqlx::query_scalar(r#"SELECT "name" FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    let project_name = project_name
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "your project".to_string());
    let (subject, html) = broken_email(
        notice.dashboard_url.as_deref(),
        project_id,
        &project_name,
        workspace_type,
        broken_since,
        reason,
    );
    let mail = notice
        .mail
        .clone()
        .unwrap_or_else(|| Arc::new(server_mail_service(Arc::clone(service))));
    for person in people {
        if let Err(error) = email_person(&mail, project_id, person, &subject, &html).await {
            tracing::error!(
                %project_id,
                %error,
                "Could not tell a Project Owner or Project Admin that the project's workspace connection stopped taking posts."
            );
        }
    }
}

/// Emails `person` something about a project of theirs, through the server's own mail service.
/// Somebody without an address is left out.
pub(crate) async fn email_person(
    mail: &MailService,
    project_id: Uuid,
    person: ProjectPerson,
    subject: &str,
    html: &str,
) -> Result<(), EmailSendError> {
    let Some(to_email) = person.email.filter(|email| !email.trim().is_empty()) else {
        return Ok(());
    };
    let mut vars = Map::new();
    vars.insert("subject".to_string(), Value::String(subject.to_string()));
    vars.insert("message".to_string(), Value::String(html.to_string()));
    let outgoing = OutgoingEmail {
        to_email,
        envelope: EmailEnvelope {
            subject: subject.to_string(),
            is_subject_literal: true,
            template_type: Some(SIMPLE_MESSAGE_TEMPLATE.to_string()),
            vars,
            body: None,
            language: None,
        },
        ..OutgoingEmail::default()
    };
    let options = EmailSendOptions {
        project_id: Some(project_id.to_string()),
        timeout: Some(OWNER_EMAIL_TIMEOUT),
        about: EmailAbout {
            user_id: Some(person.id.to_string()),
            ..EmailAbout::default()
        },
        ..EmailSendOptions::default()
    };
    mail.send(&outgoing, &options).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email_settings::{EmailServer, MailTransportType};
    use chrono::TimeZone;
    use ou_db_pg::{InMemoryPgExecutor, PgServiceConfig};

    const SLACK: WorkspaceType = WorkspaceType::Slack;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn refused(scope: RefusalScope, code: &str, destination: &str) -> Refused {
        Refused {
            refusal: PostRefusal {
                scope,
                code: code.to_string(),
            },
            destination: destination.to_string(),
        }
    }

    fn post(rules: &[PayloadRule], refusals: Vec<Refused>, is_posted: bool) -> PostOutcome {
        PostOutcome {
            workspace_type: SLACK,
            connection_id: id(1),
            connection_was_broken: false,
            rules: rules.to_vec(),
            refusals,
            is_posted,
        }
    }

    fn rule(n: u128, is_broken: bool) -> PayloadRule {
        PayloadRule {
            id: id(n),
            is_broken,
        }
    }

    #[test]
    fn a_channels_refusal_marks_the_rules_posting_there_and_no_other() {
        let changes = changes_of(&[
            post(
                &[rule(10, false)],
                vec![refused(RefusalScope::Channel, "is_archived", "#ops")],
                false,
            ),
            post(&[rule(11, false)], Vec::new(), true),
        ]);
        assert_eq!(
            changes.rules_broken,
            [(id(10), "#ops: is_archived".to_string())]
        );
        assert!(changes.rules_cleared.is_empty());
        assert!(changes.connections_broken.is_empty());
        assert!(changes.connections_cleared.is_empty());
    }

    #[test]
    fn a_refusal_wins_over_a_post_that_went_out_in_the_same_message() {
        // A rule that names two channels, one archived, stays marked while the other takes posts.
        let broken = rule(10, true);
        let changes = changes_of(&[
            post(&[broken], Vec::new(), true),
            post(
                &[broken],
                vec![refused(RefusalScope::Channel, "is_archived", "#old")],
                false,
            ),
        ]);
        assert_eq!(changes, Changes::default());
        // And a connection one post was refused with stays marked whatever another said.
        let mut went_out = post(&[], Vec::new(), true);
        went_out.connection_was_broken = true;
        let mut refused_too = post(
            &[],
            vec![refused(RefusalScope::Connection, "token_revoked", "#ops")],
            false,
        );
        refused_too.connection_was_broken = true;
        assert_eq!(changes_of(&[went_out, refused_too]), Changes::default());
    }

    #[test]
    fn a_connections_refusal_marks_it_once_and_says_nothing_of_the_rules() {
        let changes = changes_of(&[post(
            &[rule(10, false)],
            vec![refused(RefusalScope::Connection, "token_revoked", "#ops")],
            false,
        )]);
        assert_eq!(
            changes.connections_broken,
            [(id(1), SLACK, "token_revoked".to_string())]
        );
        assert!(changes.rules_broken.is_empty());
        // Marked already: nothing is written again.
        let mut again = post(
            &[],
            vec![refused(RefusalScope::Connection, "token_revoked", "#ops")],
            false,
        );
        again.connection_was_broken = true;
        assert_eq!(changes_of(&[again]), Changes::default());
    }

    #[test]
    fn a_post_that_goes_out_clears_what_was_marked_and_writes_nothing_else() {
        let mut went_out = post(&[rule(10, true), rule(11, false)], Vec::new(), true);
        went_out.connection_was_broken = true;
        let changes = changes_of(&[went_out]);
        assert_eq!(changes.connections_cleared, [id(1)]);
        assert_eq!(changes.rules_cleared, [id(10)]);
        assert!(changes.rules_broken.is_empty());
        // Nothing posted and nothing refused - a rate limit - changes nothing.
        let mut limited = post(&[rule(10, true)], Vec::new(), false);
        limited.connection_was_broken = true;
        assert_eq!(changes_of(&[limited]), Changes::default());
    }

    #[test]
    fn the_teams_bots_refusal_is_told_and_marks_no_connection() {
        let teams = |refusals: Vec<Refused>, is_posted: bool| PostOutcome {
            workspace_type: WorkspaceType::MicrosoftTeams,
            ..post(&[], refusals, is_posted)
        };
        let refused_bot = teams(
            vec![refused(RefusalScope::App, "403 BotNotRegistered", "ops")],
            false,
        );
        let changes = changes_of(std::slice::from_ref(&refused_bot));
        assert_eq!(
            changes.teams_bot,
            Some(MicrosoftTeamsPostOutcome::Refused(
                "403 BotNotRegistered".to_string()
            ))
        );
        assert!(changes.connections_broken.is_empty());
        // A post the bot made in the same message says it is taken.
        let changes = changes_of(&[refused_bot, teams(Vec::new(), true)]);
        assert_eq!(changes.teams_bot, Some(MicrosoftTeamsPostOutcome::Posted));
        // Another workspace's posts say nothing of it.
        assert_eq!(changes_of(&[post(&[], Vec::new(), true)]).teams_bot, None);
    }

    #[test]
    fn a_channel_is_named_as_people_name_it() {
        assert_eq!(destination_of(SLACK, "ops"), "#ops");
        assert_eq!(destination_of(SLACK, "#ops"), "#ops");
        assert_eq!(
            destination_of(WorkspaceType::Mattermost, " town-square "),
            "town-square"
        );
        assert_eq!(
            destination_of(WorkspaceType::MicrosoftTeams, ""),
            "the channel"
        );
    }

    #[test]
    fn the_email_says_since_when_what_was_said_and_where_to_connect_again() {
        let since = Utc
            .with_ymd_and_hms(2026, 12, 19, 17, 25, 9)
            .single()
            .unwrap_or_default();
        let (subject, html) = broken_email(
            Some("https://ou.test/dashboard"),
            id(7),
            "Acme <Ops>",
            SLACK,
            since,
            "token_revoked",
        );
        assert_eq!(
            subject,
            "Slack stopped taking OneUptime's posts for Acme <Ops>"
        );
        assert_eq!(
            html,
            format!(
                "Slack has refused every post OneUptime makes for Acme &lt;Ops&gt; since 2026-12-19 17:25 UTC, so the incidents, alerts and other updates your notification rules post there don&#39;t arrive. Pages by SMS, phone call, push and email still go out. <br/> <br/> Slack said: token_revoked <br/> <br/> This usually means the OneUptime app was removed from Slack, or its access was revoked. Connect Slack again in Project Settings &gt; Workspace &gt; Slack: the notification rules are kept, and post again once it is connected. OneUptime emails you once each time the connection stops working. <br/> <br/> <a href=\"https://ou.test/dashboard/{0}/settings/slack-integration\">https://ou.test/dashboard/{0}/settings/slack-integration</a>",
                id(7)
            )
        );
        let (_, html) = broken_email(None, id(7), "Acme", WorkspaceType::Mattermost, since, "401");
        assert!(html.contains("the access token of OneUptime&#39;s bot was revoked in Mattermost"));
        assert!(!html.contains("<a href"));
    }

    #[test]
    fn the_dashboard_is_where_the_server_says_it_is() {
        let settings = |host: Option<&'static str>, protocol: Option<&'static str>| {
            let set = [("HOST", host), ("HTTP_PROTOCOL", protocol)];
            let set = set
                .into_iter()
                .filter_map(|(name, value)| Some((name, value?)));
            BrokenNotice::from_env(&EnvSource::from_pairs(set)).dashboard_url
        };
        assert_eq!(
            settings(Some("ou.test"), Some("https")).as_deref(),
            Some("https://ou.test/dashboard")
        );
        assert_eq!(
            settings(Some("ou.test/"), Some("HTTPS")).as_deref(),
            Some("http://ou.test/dashboard")
        );
        assert_eq!(settings(None, Some("https")), None);
    }

    #[tokio::test]
    async fn matrix_settings_path_and_default_server_mail_service_construct_cleanly(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let since = Utc
            .with_ymd_and_hms(2026, 12, 19, 17, 25, 0)
            .single()
            .ok_or("date")?;
        let (_, html) = broken_email(
            Some("https://ou.test/dashboard"),
            id(9),
            "Acme",
            WorkspaceType::Matrix,
            since,
            "M_UNKNOWN_TOKEN",
        );
        assert!(html.contains("/settings/matrix-integration"), "{html}");

        if let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? {
            let svc = Arc::new(ou_db_pg::PgService::new(
                Arc::new(ou_db_pg::SqlxPgExecutor::new(pool, None)),
                ou_db_pg::PgServiceConfig::default(),
            ));
            let mail = server_mail_service(svc);
            let _ = mail.is_server_email_configured().await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn broken_state_mail_service_blocks_private_smtp_when_billing_enabled_even_if_env_false(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let svc = Arc::new(PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        ));
        let cloud_env = EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]);
        let cloud_mail = server_mail_service_from_env(Arc::clone(&svc), &cloud_env);
        assert!(format!("{cloud_mail:?}").contains("block_private_addresses: true"));
        for host in ["10.0.0.1", "192.168.1.10"] {
            let email = OutgoingEmail {
                to_email: "admin@acme.test".to_string(),
                envelope: EmailEnvelope {
                    subject: "Workspace disconnected".to_string(),
                    is_subject_literal: true,
                    body: Some("<p>reconnect</p>".to_string()),
                    ..EmailEnvelope::default()
                },
                ..OutgoingEmail::default()
            };
            let opts = EmailSendOptions {
                email_server: Some(EmailServer {
                    id: Some("smtp-1".to_string()),
                    transport_type: MailTransportType::Smtp,
                    host: Some(host.to_string()),
                    port: Some(2525),
                    from_email: "noreply@acme.test".to_string(),
                    from_name: "Acme".to_string(),
                    ..EmailServer::default()
                }),
                ..EmailSendOptions::default()
            };
            let err = cloud_mail
                .send(&email, &opts)
                .await
                .err()
                .ok_or("expected private SMTP refusal")?;
            assert!(
                err.to_string().contains("private network address"),
                "expected private network refusal for {host}, got: {err}"
            );
        }

        let self_hosted_env = EnvSource::from_pairs([
            ("BILLING_ENABLED", "false"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]);
        let self_hosted_mail = server_mail_service_from_env(svc, &self_hosted_env);
        assert!(format!("{self_hosted_mail:?}").contains("block_private_addresses: false"));
        Ok(())
    }
}
