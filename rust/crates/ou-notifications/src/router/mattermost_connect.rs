//! What somebody whose Mattermost account is not connected is told when they press a button there
//! (Node's `MattermostActions.getConnectPromptMarkdown`): to connect it, with a link to where they
//! do. Mattermost shows a button to nobody alone, and keeps nothing for them: they press again.

use ou_db_pg::workspace_messaging::WorkspaceType;
use sqlx::PgPool;
use uuid::Uuid;

use super::workspace_common::name_of_one_of;
use crate::chat_answers::{connect_button_title, connect_prompt, pressed_button};
use crate::chat_members::{connected_projects, ChatWorkspace};
use crate::connect_requests::{settings_page, ConnectLink};
use crate::mattermost_text::message_text;

/// Asks whoever pressed `action_id` in the team `team_id`, on a message about something in the
/// project `project_id`, to connect their account there. `base_url` is the server's address.
pub async fn connect_prompt_in_mattermost(
    pool: &PgPool,
    base_url: &str,
    product_name: &str,
    (team_id, project_id): (&str, Uuid),
    action_id: &str,
) -> String {
    let workspace = WorkspaceType::Mattermost;
    let projects = connected_projects(pool, ChatWorkspace::Mattermost(team_id)).await;
    let project_name = name_of_one_of(pool, &projects.unwrap_or_default(), project_id).await;
    let dashboard_url = format!("{base_url}/dashboard");
    let page = settings_page(&dashboard_url, &project_id.to_string(), workspace);
    let press = pressed_button(action_id, "", None, product_name);
    let title = connect_button_title(workspace);
    let link = format!("[{title}]({page})");
    let to_settings = ConnectLink::SettingsPage(page);
    let project_name = project_name.as_deref();
    let prompt = connect_prompt(workspace, &press, &to_settings, product_name, project_name);
    message_text(&format!("{}\n\n{link}", prompt.markdown), &[])
}
