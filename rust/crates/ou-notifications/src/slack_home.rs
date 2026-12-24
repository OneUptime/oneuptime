//! The Home tab of the app in Slack (Node's `SlackHome`). What a Home shows, every chat shares:
//! [`crate::chat_home`].
//!
//! It shows one project, and its buttons act there. Somebody who is in several of the projects
//! their Slack workspace is connected to switches it with a menu: it opens on the project they
//! switched to last, or connected their account in last (`WorkspaceHomeChoice`). The menu offers
//! no other project, and what is picked is checked again.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use chrono::Utc;
use ou_base_api::AuthResolver;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_markdown::FeedMarkdown;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::chat_commands::{CommandStyle, SLACK_COMMAND};
use crate::chat_home::{greeting, not_connected_blocks, HomeButtons};
use crate::chat_members::{
    connected_projects, member_props, ChatMember, ChatRefusal, ChatWorkspace, TRY_AGAIN_MESSAGE,
};
use crate::chat_reader::{server_address, ChatReader};
use crate::connect_requests::connect_account_url;
use crate::router::slack_handlers::form::{option, plain};
use crate::router::slack_handlers::form_origin::FormOrigin;
use crate::slack::SlackClient;
use crate::workspace_bot_posts::{slack_blocks_of, PostBlock};

const SLACK: &str = "Slack";

/// What the tab's buttons send. The app's shortcuts, and an older app's own commands, open their
/// forms under the same names.
pub(crate) const DECLARE_INCIDENT: &str = "/incident";
pub(crate) const SCHEDULE_MAINTENANCE: &str = "/maintenance";
pub(crate) const PAGE_SOMEONE: &str = "PageSomeone";
pub(crate) const WHO_IS_ON_CALL: &str = "ShowOnCall";

/// What the menu that switches the project sends.
pub(crate) const SWITCH_PROJECT: &str = "SwitchHomeProject";

const BUTTONS: HomeButtons = HomeButtons {
    declare_incident: DECLARE_INCIDENT,
    page_someone: PAGE_SOMEONE,
    schedule_maintenance: Some(SCHEDULE_MAINTENANCE),
    who_is_on_call: WHO_IS_ON_CALL,
    refresh: None,
};

/// The most projects the menu lists: as many as Slack takes.
const MAX_LISTED_PROJECTS: usize = 100;

/// What somebody is told who may not switch to the project they picked, or no longer may.
const SWITCH_REFUSED: &str = "⚠️ You can't switch to that project: you're no longer a member of it, or your Slack account isn't connected there.";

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
    /// What the installation calls itself.
    pub product_name: String,
    /// The Dashboard's address, for the links; none where the server does not know it.
    pub dashboard_url: Option<String>,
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
         AND p."workspaceProjectId" = ANY($2)
         AND p."deletedAt" IS NULL
        WHERE u."workspaceType" = $1
          AND u."workspaceUserId" = $3
          AND u."deletedAt" IS NULL
          AND u."userId" IS NOT NULL
        ORDER BY p."createdAt" ASC, p."_id" ASC, u."updatedAt" DESC
        "#,
    )
    .bind(workspace.workspace_type())
    .bind(workspace.connection_ids())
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

/// What a Home tab is read with.
pub(crate) struct HomeReader<'a> {
    pub(crate) pool: &'a PgPool,
    pub(crate) service: &'a PgService,
    pub(crate) auth: Option<&'a dyn AuthResolver>,
    pub(crate) product_name: &'a str,
    /// The Dashboard's address.
    pub(crate) dashboard_url: Option<&'a str>,
}

/// A Home tab, as Slack takes it.
pub(crate) struct HomeTab {
    /// Its project, whose bot shows it.
    pub(crate) project_id: Uuid,
    pub(crate) view: Value,
}

impl HomeReader<'_> {
    /// Somebody's Home tab, as it is now. `chosen` is the project they switch it to, which is
    /// kept. None in a workspace that is connected to no project.
    pub(crate) async fn home_tab(
        &self,
        workspace: ChatWorkspace<'_>,
        slack_user_id: &str,
        chosen: Option<Uuid>,
    ) -> Option<HomeTab> {
        let projects = connected_projects(self.pool, workspace)
            .await
            .unwrap_or_default();
        let first = *projects.first()?;
        let pool = self.pool;
        let home = resolve_home_member(pool, self.auth, workspace, slack_user_id, chosen).await;
        let (project_id, blocks) = match home {
            Ok(home) => {
                let project_id = home.member.project_id;
                let is_switched = chosen == Some(project_id);
                if is_switched && home.is_in_several_projects {
                    remember_chosen_project(pool, SLACK, slack_user_id, project_id).await;
                }
                let is_refused = chosen.is_some() && !is_switched;
                (project_id, self.home_blocks(&home, is_refused).await)
            }
            Err(ChatRefusal::NotConnected) => {
                let connect_url = self.connect_url(&projects);
                let blocks = not_connected_blocks(
                    WorkspaceType::Slack,
                    self.product_name,
                    connect_url.as_deref(),
                );
                (first, slack_blocks_of(&blocks))
            }
            Err(ChatRefusal::Said(why) | ChatRefusal::Unavailable(why)) => {
                let why = FeedMarkdown::builder().text(&why).build();
                let blocks = [greeting(None), PostBlock::Markdown(why.into_string())];
                (first, slack_blocks_of(&blocks))
            }
        };
        let shown = FormOrigin {
            project_id: Some(project_id),
            ..FormOrigin::default()
        };
        let view = json!({
            "type": "home",
            "private_metadata": shown.write(""),
            "blocks": blocks,
        });
        Some(HomeTab { project_id, view })
    }

    /// Where somebody connects their account in a workspace connected to `projects`. None where
    /// they are several: nothing tells which is theirs.
    pub(crate) fn connect_url(&self, projects: &[Uuid]) -> Option<String> {
        match (projects, self.dashboard_url) {
            ([only], Some(dashboard_url)) => Some(connect_account_url(
                dashboard_url,
                *only,
                WorkspaceType::Slack,
            )),
            _ => None,
        }
    }

    /// The Home of a member, with the menu of their other projects beside the name of this one.
    async fn home_blocks(&self, home: &ResolvedSlackHome, is_switch_refused: bool) -> Vec<Value> {
        let reader = ChatReader {
            pool: self.pool,
            service: self.service,
            member: &home.member,
            product_name: self.product_name,
            base_url: self.dashboard_url.and_then(server_address),
        };
        let read = reader.home().await;
        let mut blocks = slack_blocks_of(&[read.greeting()]);
        if is_switch_refused {
            let notice = PostBlock::Markdown(SWITCH_REFUSED.to_owned());
            blocks.extend(slack_blocks_of(&[notice]));
        }
        let mut project = slack_blocks_of(read.project_line().as_slice());
        if let (Some(line), Some(menu)) = (project.first_mut(), project_menu(home)) {
            line["accessory"] = menu;
            // Slack keeps what was picked in a menu while its block keeps its id.
            line["block_id"] = json!(format!("{SWITCH_PROJECT}:{}", Uuid::new_v4()));
        }
        blocks.extend(project);
        let style = CommandStyle::Slack(SLACK_COMMAND);
        blocks.extend(slack_blocks_of(&read.body(style, BUTTONS)));
        blocks
    }
}

/// The menu that switches the Home to another of their projects. None for somebody in one.
fn project_menu(home: &ResolvedSlackHome) -> Option<Value> {
    let options: Vec<Value> = home
        .choices
        .iter()
        .filter(|project| project.project_id != home.member.project_id)
        .take(MAX_LISTED_PROJECTS)
        .map(|project| option(&project.name, &project.project_id.to_string()))
        .collect();
    (!options.is_empty()).then(|| {
        json!({
            "type": "static_select",
            "action_id": SWITCH_PROJECT,
            "placeholder": plain("Switch project"),
            "options": options,
        })
    })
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

/// Draws the Home tab of somebody who has just connected their Slack account in `project_id`
/// (`SlackHome.refreshAfterConnect`): the tab they may have connected from fills in, and opens on
/// that project from then on. Their account is connected whatever becomes of it.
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
        tracing::debug!(%project_id, "No Slack bot to draw the Home of somebody who connected with.");
        return;
    };
    let reader = HomeReader {
        pool: &ctx.pool,
        service: &ctx.service,
        auth: ctx.auth_resolver.as_deref(),
        product_name: &ctx.product_name,
        dashboard_url: ctx.dashboard_url.as_deref(),
    };
    let workspace = ChatWorkspace::Slack(&team_id);
    let tab = reader.home_tab(workspace, slack_user_id, Some(project_id));
    let Some(tab) = tab.await else {
        return;
    };
    let published = ctx
        .slack
        .views_publish(&bot_token, slack_user_id, &tab.view, None)
        .await;
    if let Err(error) = published {
        tracing::debug!(%project_id, %error, "Could not draw the Home of somebody who connected their Slack account.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use axum::{Json, Router};

    #[test]
    fn the_menu_lists_the_other_projects() {
        let project = |number, name: &str| WorkspaceProjectChoice {
            project_id: Uuid::from_u128(number),
            name: name.to_owned(),
        };
        let home = |choices: Vec<WorkspaceProjectChoice>| ResolvedSlackHome {
            member: ChatMember {
                project_id: Uuid::from_u128(2),
                user_id: Uuid::from_u128(9),
                props: InteractionProps::default(),
            },
            is_in_several_projects: choices.len() > 1,
            member_project_ids: choices.iter().map(|choice| choice.project_id).collect(),
            choices,
        };
        assert_eq!(project_menu(&home(Vec::new())), None);
        assert_eq!(project_menu(&home(vec![project(2, "Staging")])), None);

        let long = "x".repeat(80);
        let both = home(vec![
            project(1, "Production"),
            project(2, "Staging"),
            project(3, &long),
        ]);
        let menu = project_menu(&both).unwrap_or_default();
        assert_eq!(menu["action_id"], "SwitchHomeProject");
        let offered = |at: usize| {
            let option = &menu["options"][at];
            (option["text"]["text"].clone(), option["value"].clone())
        };
        assert_eq!(offered(0), (json!("Production"), json!(Uuid::from_u128(1))));
        assert_eq!(
            offered(1),
            (
                json!(format!("{}…", "x".repeat(74))),
                json!(Uuid::from_u128(3))
            )
        );
        assert_eq!(menu["options"].as_array().map(Vec::len), Some(2));
    }

    #[tokio::test]
    async fn a_home_that_cannot_be_drawn_stops_nothing() -> Result<(), Box<dyn std::error::Error>> {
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
            product_name: "Acme Ops".to_owned(),
            dashboard_url: None,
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

        // Slack refuses the view.
        refresh_after_connect(&ctx, project_id, "U_NOT_CONN").await;
        let not_kept = get_chosen_project(&pool, "Slack", "U_NOT_CONN", &[project_id]).await;
        assert_eq!(not_kept, None);
        assert_eq!(
            resolve_home_member(&pool, None, ChatWorkspace::Slack("T_HOME"), "   ", None)
                .await
                .err(),
            Some(ChatRefusal::NotConnected)
        );
        Ok(())
    }
}
