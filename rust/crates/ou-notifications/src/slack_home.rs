//! Slack App Home tab rendering, multi-project choice persistence
//! (`WorkspaceHomeChoice`), and immediate post-connect refresh
//! (`SlackHome.refreshAfterConnect`, #15851).
//!
//! When a person connects their Slack account (either by installing the app or
//! through "Sign in with Slack"), their Home tab fills in immediately via
//! `views.publish`, detached from the browser redirect. When their Slack
//! account belongs to several projects connected to the same workspace, the
//! project they connected in is remembered in `WorkspaceHomeChoice` so later
//! `app_home_opened` events open on it too.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use chrono::Utc;
use ou_base_api::AuthResolver;
use ou_db_pg::{find_table, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::chat_members::{
    count_readable, find_readable, member_in_project, member_props, ChatMember, ChatRefusal,
    ChatWorkspace, TRY_AGAIN_MESSAGE,
};
use crate::slack::SlackClient;

const SLACK: &str = "Slack";
const MAX_SWITCH_PROJECT_LABEL_LEN: usize = 75;

/// A project option offered in the Slack Home project switcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceProjectChoice {
    /// Project UUID.
    pub project_id: Uuid,
    /// Project display name.
    pub name: String,
}

/// Which project a person's Slack Home shows, whether they belong to several in
/// the workspace, and their project choices for the Switch project menu.
#[derive(Debug, Clone)]
pub struct ResolvedSlackHome {
    /// The OneUptime member acting in the shown project.
    pub member: ChatMember,
    /// `true` when this Slack account is a connected active member in 2+
    /// projects connected to the same Slack workspace.
    pub is_in_several_projects: bool,
    /// All connected member projects of this person in the workspace, in the
    /// order the projects were connected.
    pub member_project_ids: Vec<Uuid>,
    /// Project choices (ID + name) when `is_in_several_projects` is `true`.
    pub choices: Vec<WorkspaceProjectChoice>,
}

/// Dependencies needed to refresh a person's Slack Home tab after connecting
/// their Slack account (`SlackHome.refreshAfterConnect`).
#[derive(Clone)]
pub struct SlackHomeRefreshContext {
    /// Primary PostgreSQL pool.
    pub pool: PgPool,
    /// `PgService` used to decrypt `WorkspaceProjectAuthToken` and read the
    /// member's visible records under RBAC/privacy.
    pub service: Arc<PgService>,
    /// Optional auth resolver for plan/edition enrichment on member props.
    pub auth_resolver: Option<Arc<dyn AuthResolver>>,
    /// Slack Web API client (points at `https://slack.com/api` in production
    /// or a fake Slack server in tests).
    pub slack: SlackClient,
}

impl fmt::Debug for SlackHomeRefreshContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlackHomeRefreshContext")
            .field("has_auth_resolver", &self.auth_resolver.is_some())
            .field("slack", &self.slack)
            .finish_non_exhaustive()
    }
}

/// Records that `workspace_user_id` chose `project_id` for its Home in
/// `workspace_type` (`WorkspaceHomeProject.rememberChosenProject` /
/// `WorkspaceHomeChoiceService.recordChoice`).
///
/// Upserts on `(projectId, workspaceType, workspaceUserId)` so switching back
/// to a previously chosen project updates `chosenAt` instead of colliding with
/// the unique index. Never fails the caller.
pub async fn remember_chosen_project(
    pool: &PgPool,
    workspace_type: &str,
    workspace_user_id: &str,
    project_id: Uuid,
) {
    let user_id = workspace_user_id.trim();
    if user_id.is_empty() {
        return;
    }
    let now = Utc::now();
    if let Err(err) = sqlx::query(
        r#"
        INSERT INTO "WorkspaceHomeChoice" (
            "_id", "projectId", "workspaceType", "workspaceUserId",
            "chosenAt", "createdAt", "updatedAt", "version"
        ) VALUES ($1, $2, $3, $4, $5, $5, $5, 1)
        ON CONFLICT ("projectId", "workspaceType", "workspaceUserId")
        DO UPDATE SET
            "chosenAt" = EXCLUDED."chosenAt",
            "updatedAt" = EXCLUDED."updatedAt",
            "deletedAt" = NULL,
            "version" = "WorkspaceHomeChoice"."version" + 1
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(workspace_type)
    .bind(user_id)
    .bind(now)
    .execute(pool)
    .await
    {
        tracing::error!(
            project_id = %project_id,
            workspace_type = %workspace_type,
            error = %err,
            "Could not record the project a chat Home was switched to."
        );
    }
}

/// The project among `member_project_ids` that `workspace_user_id` last chose
/// for its Home (`WorkspaceHomeProject.getChosenProject`), or `None` when none
/// was chosen or it cannot be read.
pub async fn get_chosen_project(
    pool: &PgPool,
    workspace_type: &str,
    workspace_user_id: &str,
    member_project_ids: &[Uuid],
) -> Option<Uuid> {
    let user_id = workspace_user_id.trim();
    if user_id.is_empty() || member_project_ids.is_empty() {
        return None;
    }
    let chosen: Option<Uuid> = match sqlx::query_scalar(
        r#"
        SELECT "projectId"
        FROM "WorkspaceHomeChoice"
        WHERE "workspaceType" = $1
          AND "workspaceUserId" = $2
          AND "projectId" = ANY($3)
          AND "deletedAt" IS NULL
        ORDER BY "chosenAt" DESC
        LIMIT 1
        "#,
    )
    .bind(workspace_type)
    .bind(user_id)
    .bind(member_project_ids)
    .fetch_optional(pool)
    .await
    {
        Ok(chosen) => chosen,
        Err(err) => {
            tracing::debug!(
                error = %err,
                "Could not read the project a chat Home was last switched to; showing the first."
            );
            return None;
        }
    };
    chosen.filter(|pid| member_project_ids.contains(pid))
}

/// Loads project names for `project_ids`, preserving `project_ids` order.
async fn load_project_choices(pool: &PgPool, project_ids: &[Uuid]) -> Vec<WorkspaceProjectChoice> {
    if project_ids.is_empty() {
        return Vec::new();
    }
    let rows = match sqlx::query(
        r#"
        SELECT "_id", "name"
        FROM "Project"
        WHERE "_id" = ANY($1)
          AND "deletedAt" IS NULL
        "#,
    )
    .bind(project_ids)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::debug!(error = %err, "Could not read project names for Slack Home switcher.");
            return Vec::new();
        }
    };
    let mut names = std::collections::HashMap::with_capacity(rows.len());
    for row in rows {
        if let Ok(id) = row.try_get::<Uuid, _>("_id") {
            let name = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Project".to_owned());
            names.insert(id, name);
        }
    }
    project_ids
        .iter()
        .filter_map(|pid| {
            names.get(pid).map(|name| WorkspaceProjectChoice {
                project_id: *pid,
                name: name.clone(),
            })
        })
        .collect()
}

/// Resolves which project's Home `slack_user_id` should see in `workspace`
/// (`SlackHome.getPersonHome`).
///
/// For a person connected as a current member in two or more projects of
/// `workspace`: shows `chosen_project_id` if given and valid, else the project
/// last remembered in `WorkspaceHomeChoice`, else the first of their projects
/// in connection order.
pub async fn resolve_home_member(
    pool: &PgPool,
    auth: Option<&dyn AuthResolver>,
    workspace: ChatWorkspace<'_>,
    slack_user_id: &str,
    chosen_project_id: Option<Uuid>,
) -> Result<ResolvedSlackHome, ChatRefusal> {
    let user_id = slack_user_id.trim();
    if user_id.is_empty() || workspace.id().trim().is_empty() {
        return Err(ChatRefusal::NotConnected);
    }
    let rows = sqlx::query(
        r#"
        SELECT u."projectId", u."userId", p."createdAt" AS "connectedAt", u."updatedAt" AS "linkedAt"
        FROM "WorkspaceUserAuthToken" u
        INNER JOIN "WorkspaceProjectAuthToken" p
          ON p."projectId" = u."projectId"
         AND p."workspaceType" = u."workspaceType"
         AND p."workspaceProjectId" = $2
         AND p."deletedAt" IS NULL
        WHERE u."workspaceType" = $1
          AND u."workspaceUserId" = $3
          AND u."deletedAt" IS NULL
          AND u."userId" IS NOT NULL
        ORDER BY p."createdAt" ASC, p."_id" ASC, u."updatedAt" DESC
        "#,
    )
    .bind(workspace.workspace_type())
    .bind(workspace.id())
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(|err| {
        tracing::warn!(error = %err, "Could not read Slack Home connected projects.");
        ChatRefusal::Unavailable(TRY_AGAIN_MESSAGE.to_owned())
    })?;

    // Deduplicate by projectId, preserving connection order (`connectedAt ASC`).
    let mut seen = HashSet::new();
    let mut links: Vec<(Uuid, Uuid)> = Vec::new();
    for row in rows {
        let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
            continue;
        };
        let Ok(oneuptime_user_id) = row.try_get::<Uuid, _>("userId") else {
            continue;
        };
        if !seen.insert(project_id) {
            continue;
        }
        links.push((project_id, oneuptime_user_id));
    }

    let mut members: Vec<ChatMember> = Vec::new();
    let mut first_refusal: Option<ChatRefusal> = None;
    for (project_id, oneuptime_user_id) in links {
        match member_props(pool, auth, project_id, oneuptime_user_id).await {
            Ok(props) => members.push(ChatMember {
                project_id,
                user_id: oneuptime_user_id,
                props,
            }),
            Err(refusal) => {
                first_refusal.get_or_insert(refusal);
            }
        }
    }

    if members.is_empty() {
        return Err(first_refusal.unwrap_or(ChatRefusal::NotConnected));
    }

    let member_project_ids: Vec<Uuid> = members.iter().map(|m| m.project_id).collect();
    let is_in_several_projects = members.len() >= 2;

    let selected_id = if is_in_several_projects {
        if let Some(chosen) = chosen_project_id.filter(|pid| member_project_ids.contains(pid)) {
            chosen
        } else if let Some(remembered) = get_chosen_project(
            pool,
            workspace.workspace_type(),
            user_id,
            &member_project_ids,
        )
        .await
        {
            remembered
        } else {
            member_project_ids[0]
        }
    } else {
        member_project_ids[0]
    };

    let member = members
        .into_iter()
        .find(|m| m.project_id == selected_id)
        .ok_or(ChatRefusal::NotConnected)?;

    let choices = if is_in_several_projects {
        load_project_choices(pool, &member_project_ids).await
    } else {
        Vec::new()
    };

    Ok(ResolvedSlackHome {
        member,
        is_in_several_projects,
        member_project_ids,
        choices,
    })
}

/// A summary of the project as `member` may read it: the open incidents and
/// alerts they see, and the on-call policies they may read.
pub async fn summarize_for_member(service: &PgService, member: &ChatMember) -> String {
    let open = |relation: &str| {
        let mut query = Map::new();
        query.insert(relation.to_owned(), json!({ "isResolvedState": false }));
        query
    };
    let open_incidents =
        count_readable(service, member, "Incident", open("currentIncidentState")).await;
    let open_alerts = count_readable(service, member, "Alert", open("currentAlertState")).await;
    let mut select = Map::new();
    select.insert("name".to_owned(), Value::Bool(true));
    let mut sort = Map::new();
    sort.insert("name".to_owned(), json!("ASC"));
    let policies: Vec<String> = find_readable(
        service,
        member,
        "OnCallDutyPolicy",
        Map::new(),
        &select,
        &sort,
        10,
    )
    .await
    .into_iter()
    .filter_map(|row| row.get("name").and_then(Value::as_str).map(str::to_owned))
    .collect();
    let policy_line = if policies.is_empty() {
        "None configured".to_owned()
    } else {
        policies.join(", ")
    };
    format!(
        "Open incidents: *{open_incidents}* | Open alerts: *{open_alerts}*\nOn-call policies: {policy_line}"
    )
}

/// Truncates a Slack `plain_text` label to at most `max_chars` characters.
fn truncate_plain_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let prefix: String = text.chars().take(keep).collect();
    format!("{prefix}…")
}

/// Builds the Slack App Home `view` JSON payload for `views.publish`.
///
/// - When `member_project_id` is `Some(pid)`, includes the project's action
///   buttons (`Declare Incident`, `Who Is On Call`) and, when `choices` names
///   other projects the person belongs to, a `SwitchHomeProject` select menu.
/// - Always stamps `private_metadata` with `projectId` when `metadata_project_id`
///   is known, matching Node's `SlackHome.viewsPublish`.
pub fn home_view(
    text: &str,
    member_project_id: Option<Uuid>,
    metadata_project_id: Option<Uuid>,
    choices: &[WorkspaceProjectChoice],
) -> Value {
    let mut blocks = vec![json!({
        "type": "header",
        "text": { "type": "plain_text", "text": "OneUptime Home" }
    })];

    if let Some(pid) = member_project_id {
        let other_choices: Vec<&WorkspaceProjectChoice> =
            choices.iter().filter(|c| c.project_id != pid).collect();
        if !other_choices.is_empty() {
            let shown_name = choices
                .iter()
                .find(|c| c.project_id == pid)
                .map(|c| c.name.as_str())
                .unwrap_or("Project");
            let options: Vec<Value> = other_choices
                .iter()
                .map(|choice| {
                    json!({
                        "text": {
                            "type": "plain_text",
                            "text": truncate_plain_text(&choice.name, MAX_SWITCH_PROJECT_LABEL_LEN)
                        },
                        "value": choice.project_id.to_string()
                    })
                })
                .collect();
            blocks.push(json!({
                "type": "section",
                "text": { "type": "mrkdwn", "text": format!("*{shown_name}*") },
                "accessory": {
                    "type": "static_select",
                    "action_id": "SwitchHomeProject",
                    "placeholder": { "type": "plain_text", "text": "Switch project" },
                    "options": options
                }
            }));
        }
    }

    blocks.push(json!({
        "type": "section",
        "text": { "type": "mrkdwn", "text": text }
    }));

    if let Some(pid) = member_project_id {
        blocks.push(json!({
            "type": "actions",
            "elements": [
                {
                    "type": "button",
                    "text": { "type": "plain_text", "text": "Declare Incident" },
                    "style": "primary",
                    "action_id": "NewIncident",
                    "value": pid.to_string()
                },
                {
                    "type": "button",
                    "text": { "type": "plain_text", "text": "Who Is On Call" },
                    "action_id": "ShowOnCall",
                    "value": pid.to_string()
                }
            ]
        }));
    }

    let mut view = json!({ "type": "home", "blocks": blocks });
    if let Some(pid) = metadata_project_id.or(member_project_id) {
        if let Some(obj) = view.as_object_mut() {
            obj.insert(
                "private_metadata".to_owned(),
                json!(json!({ "projectId": pid.to_string() }).to_string()),
            );
        }
    }
    view
}

/// Reads the project's decrypted Slack bot token and workspace team/org ID via
/// `PgService` (`WorkspaceProjectAuthTokenService.getProjectAuth`).
async fn project_slack_auth(service: &PgService, project_id: Uuid) -> Option<(String, String)> {
    let table = find_table("WorkspaceProjectAuthToken")?;
    let mut query = Map::new();
    query.insert(
        "projectId".to_owned(),
        Value::String(project_id.to_string()),
    );
    query.insert("workspaceType".to_owned(), Value::String(SLACK.to_owned()));
    let mut select = Map::new();
    select.insert("authToken".to_owned(), Value::Bool(true));
    select.insert("workspaceProjectId".to_owned(), Value::Bool(true));
    let mut sort = Map::new();
    sort.insert("updatedAt".to_owned(), json!("DESC"));
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            Some(&sort),
            0,
            1,
            &props,
            false,
        )
        .await
        .ok()?;
    let row = found.rows.into_iter().next()?;
    let bot_token = row
        .get("authToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let team_id = row
        .get("workspaceProjectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    Some((bot_token, team_id))
}

/// Draws the Slack Home tab of somebody who just connected their Slack account
/// (`SlackHome.refreshAfterConnect`).
///
/// - When they are a connected active member in two or more projects of the
///   workspace, remembers `project_id` in `WorkspaceHomeChoice` so later Home
///   openings show it too.
/// - Publishes the Home tab via `views.publish`.
/// - Never fails or throws: errors are logged at debug level so the OAuth
///   connection stays completed.
pub async fn refresh_after_connect(
    ctx: &SlackHomeRefreshContext,
    project_id: Uuid,
    slack_user_id: &str,
) {
    let slack_user_id = slack_user_id.trim();
    if slack_user_id.is_empty() {
        return;
    }

    let Some((bot_token, team_id)) = project_slack_auth(&ctx.service, project_id).await else {
        tracing::debug!(
            project_id = %project_id,
            "No Slack bot token found while drawing Slack Home after connect."
        );
        return;
    };

    let workspace = ChatWorkspace::Slack(&team_id);

    if !team_id.is_empty() {
        if let Ok(home) = resolve_home_member(
            &ctx.pool,
            ctx.auth_resolver.as_deref(),
            workspace,
            slack_user_id,
            Some(project_id),
        )
        .await
        {
            if home.member.project_id == project_id {
                if home.is_in_several_projects {
                    remember_chosen_project(&ctx.pool, SLACK, slack_user_id, project_id).await;
                }
                let summary = summarize_for_member(&ctx.service, &home.member).await;
                let view = home_view(&summary, Some(project_id), Some(project_id), &home.choices);
                if let Err(err) = ctx
                    .slack
                    .views_publish(&bot_token, slack_user_id, &view)
                    .await
                {
                    tracing::debug!(
                        project_id = %project_id,
                        error = %err,
                        "Could not draw the Slack Home of an account just connected."
                    );
                }
                return;
            }
        }
    }

    // Fallback when team_id is empty or the account is not a member of
    // `project_id` (matches Node's `SlackHome.publish` fallback): draw the
    // Home for `project_id` alone and remember nothing in WorkspaceHomeChoice.
    let view = match member_in_project(
        &ctx.pool,
        ctx.auth_resolver.as_deref(),
        workspace,
        project_id,
        slack_user_id,
    )
    .await
    {
        Ok(member) => {
            let summary = summarize_for_member(&ctx.service, &member).await;
            home_view(&summary, Some(project_id), Some(project_id), &[])
        }
        Err(refusal) => home_view(&refusal.text(workspace), None, Some(project_id), &[]),
    };
    if let Err(err) = ctx
        .slack
        .views_publish(&bot_token, slack_user_id, &view)
        .await
    {
        tracing::debug!(
            project_id = %project_id,
            error = %err,
            "Could not draw the Slack Home of an account just connected."
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use axum::{Json, Router};

    #[test]
    fn home_view_includes_metadata_buttons_and_switcher_only_when_applicable() {
        let p1 = Uuid::new_v4();
        let p2 = Uuid::new_v4();

        // Single connected project: buttons + private_metadata, no SwitchHomeProject menu.
        let single = home_view("Open incidents: *1*", Some(p1), Some(p1), &[]);
        assert_eq!(single["type"], json!("home"));
        assert_eq!(
            single["private_metadata"],
            json!(json!({ "projectId": p1.to_string() }).to_string())
        );
        let single_blocks = single["blocks"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        assert_eq!(single_blocks.len(), 3);
        assert_eq!(single_blocks[2]["type"], json!("actions"));

        // Multiple projects: SwitchHomeProject menu offers only the other project.
        let choices = vec![
            WorkspaceProjectChoice {
                project_id: p1,
                name: "Prod".to_owned(),
            },
            WorkspaceProjectChoice {
                project_id: p2,
                name: "Staging".to_owned(),
            },
        ];
        let multi = home_view("Open incidents: *2*", Some(p2), Some(p2), &choices);
        let multi_blocks = multi["blocks"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        assert_eq!(multi_blocks.len(), 4);
        assert_eq!(
            multi_blocks[1]["accessory"]["action_id"],
            json!("SwitchHomeProject")
        );
        assert_eq!(
            multi_blocks[1]["accessory"]["options"],
            json!([{
                "text": { "type": "plain_text", "text": "Prod" },
                "value": p1.to_string()
            }])
        );

        // Refused view: keeps metadata_project_id, omits buttons and switcher.
        let refused = home_view("Not a member.", None, Some(p1), &choices);
        assert_eq!(
            refused["private_metadata"],
            json!(json!({ "projectId": p1.to_string() }).to_string())
        );
        let refused_blocks = refused["blocks"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        assert_eq!(refused_blocks.len(), 2);
    }

    #[test]
    fn truncate_plain_text_respects_slack_char_limit() {
        assert_eq!(truncate_plain_text("short", 10), "short");
        assert_eq!(truncate_plain_text("abcdefghijk", 5), "abcd…");
    }

    #[tokio::test]
    async fn slack_home_refresh_after_connect_missing_token_fallback_and_multi_project(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let app = Router::new().route(
            "/api/views.publish",
            post(|| async { Json(json!({"ok": false, "error": "invalid_auth"})) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/api", listener.local_addr()?);
        let _srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = Arc::new(PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let ctx = SlackHomeRefreshContext {
            pool: pool.clone(),
            service: Arc::clone(&svc),
            auth_resolver: None,
            slack: SlackClient::new(&base, false),
        };

        // Empty user / missing bot token return cleanly
        refresh_after_connect(&ctx, Uuid::new_v4(), "   ").await;
        refresh_after_connect(&ctx, Uuid::new_v4(), "U1").await;
        assert!(get_chosen_project(&pool, "Slack", "   ", &[Uuid::new_v4()])
            .await
            .is_none());
        assert!(get_chosen_project(&pool, "Slack", "U1", &[])
            .await
            .is_none());
        remember_chosen_project(&pool, "Slack", "   ", Uuid::new_v4()).await;
        assert!(load_project_choices(&pool, &[]).await.is_empty());

        // Seed Project + WorkspaceProjectAuthToken -> refresh_after_connect hits fallback (no team_id) & views_publish error logging!
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Home Proj', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project_id)
        .bind(format!("hp-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Slack', 'T_HOME', 'xoxb-home', '{"teamId":"T_HOME"}'::jsonb, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .execute(&pool)
        .await?;

        let choices = load_project_choices(&pool, &[project_id]).await;
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].name, "Home Proj");

        // Fallback path -> member_in_project returns NotConnected -> views_publish fails on closed port -> logs debug
        refresh_after_connect(&ctx, project_id, "U_NOT_CONN").await;
        assert_eq!(
            resolve_home_member(&pool, None, ChatWorkspace::Slack("T_HOME"), "   ", None)
                .await
                .err(),
            Some(ChatRefusal::NotConnected)
        );
        Ok(())
    }
}
