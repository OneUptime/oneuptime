//! The bot's Home in Microsoft Teams, and its hello where somebody adds the app (Node's
//! `MicrosoftTeamsHome`). What a Home shows, every chat shares: [`crate::chat_home`].
//!
//! It shows one project, and its buttons act there. Somebody who is in several of the projects
//! their organization is connected to switches it under the line that names the project
//! ([`crate::chat_project::resolve_home_member`]).

use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{fit_text_to_length, FeedMarkdown, MarkdownArg};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::commands::Asked;
use super::messages::TeamsMessage;
use super::place::TeamsPlace;
use super::which_project::member_of;
use crate::chat_commands::CommandStyle;
use crate::chat_home::{not_connected_blocks, Home, HomeButtons};
use crate::chat_members::ChatRefusal;
use crate::chat_project::{
    remember_chosen_project, resolve_home_member, switch_refused, NamedProject, NoMember,
    ResolvedHome,
};
use crate::connect_requests::{ConnectPress, WorkspaceConnectRequestAgainKind};
use crate::router::workspace_common::{chat_reader_of, database_of, product_name_of};
use crate::router::NotificationRouterState;
use crate::teams::answer_card::{card_of, CardLink};
use crate::workspace_bot_posts::{teams_card_of, PostBlock};

/// What is typed to see it.
pub(super) const HOME: &str = "home";

/// What its buttons send. Node's cards send the same.
pub(super) const DECLARE_INCIDENT: &str = "home-declare-incident";
pub(super) const PAGE_SOMEONE: &str = "home-page-someone";
pub(super) const WHO_IS_ON_CALL: &str = "home-who-is-on-call";
pub(super) const REFRESH: &str = "home-refresh";
pub(super) const SWITCH_PROJECT: &str = "home-switch-project";

const BUTTONS: HomeButtons = HomeButtons {
    declare_incident: DECLARE_INCIDENT,
    page_someone: PAGE_SOMEONE,
    schedule_maintenance: None,
    who_is_on_call: WHO_IS_ON_CALL,
    refresh: Some(REFRESH),
};

/// The most a button or a list shows of a project's name.
const MAX_NAME_LENGTH: usize = 75;

/// Whether somebody asks for their Home: the word alone, in any case.
pub(super) fn is_home(typed: &str) -> bool {
    let word = typed.trim().trim_end_matches(['!', '?', '.']);
    word.trim_end().eq_ignore_ascii_case(HOME)
}

/// What somebody connects their account for, to see it.
pub(super) fn connect_press() -> ConnectPress {
    ConnectPress::to("see your on-call shifts and the open incidents here")
        .again(WorkspaceConnectRequestAgainKind::Command, HOME)
}

/// Shows whoever sent `message` their Home, for which nobody is asked a project. Refreshed or
/// switched, it takes the place of the card it was pressed on.
pub(super) async fn answer(
    state: &NotificationRouterState,
    pool: &PgPool,
    message: &TeamsMessage,
    place: &mut TeamsPlace<'_>,
    asked: Asked<'_>,
) -> Result<(), NoMember> {
    let is_switch = matches!(asked, Asked::SwitchHome(_));
    let chosen: Option<Uuid> = match asked {
        Asked::SwitchHome(project_id) => project_id.trim().parse().ok(),
        // Of the project the card shows, or not at all.
        Asked::RefreshHome if message.project_id.is_some() => {
            Some(member_of(state, pool, message).await?.project_id)
        }
        _ => None,
    };
    let home = home_of(state, pool, message, chosen).await;
    let is_shared = message.projects.as_ref().is_ok_and(|all| all.len() > 1);
    let home = home.map_err(|refusal| match refusal {
        ChatRefusal::NotConnected if is_shared => NoMember::ConnectedInNone,
        refusal => refusal.into(),
    })?;
    let project_id = home.member.project_id;
    let is_switched = is_switch && chosen == Some(project_id);
    if is_switched && home.is_in_several_projects {
        let teams = WorkspaceType::MicrosoftTeams.as_str();
        remember_chosen_project(pool, teams, message.sender_id(), project_id).await;
    }
    let is_new = matches!(asked, Asked::Home);
    show(state, place, &home, is_new, is_switch && !is_switched).await;
    Ok(())
}

async fn home_of(
    state: &NotificationRouterState,
    pool: &PgPool,
    message: &TeamsMessage,
    chosen: Option<Uuid>,
) -> Result<ResolvedHome, ChatRefusal> {
    let auth = state.auth_resolver.as_deref();
    let (workspace, person) = (message.workspace(), message.sender_id());
    resolve_home_member(pool, auth, workspace, person, chosen).await
}

/// Draws a Home, a new card or in the place of the one that was pressed.
async fn show(
    state: &NotificationRouterState,
    place: &mut TeamsPlace<'_>,
    home: &ResolvedHome,
    is_new: bool,
    is_switch_refused: bool,
) {
    let Some(reader) = chat_reader_of(state, &home.member) else {
        return;
    };
    place.project_id = Some(home.member.project_id);
    let read = reader.home().await;
    let (card, text) = (home_card(&read, home, is_switch_refused), read.text());
    if is_new || !place.replace_pressed_card(&card, &text).await {
        place.show(&card, Some(&text)).await;
    }
}

/// The card of a Home, with what switches it under the line that names its project.
fn home_card(read: &Home<'_>, home: &ResolvedHome, is_switch_refused: bool) -> Value {
    let mut blocks = vec![read.greeting()];
    if is_switch_refused {
        let notice = switch_refused(WorkspaceType::MicrosoftTeams);
        blocks.push(PostBlock::Markdown(notice));
    }
    blocks.extend(read.project_line());
    // The card has an element for each of these.
    let next = blocks.len();
    blocks.extend(read.body(CommandStyle::MicrosoftTeams, BUTTONS));
    let mut card = full_width_card(&blocks);
    let others: Vec<&NamedProject> = home
        .choices
        .iter()
        .filter(|project| project.project_id != home.member.project_id)
        .collect();
    if let (Some(switch), Some(body)) = (switch_of(&others), card["body"].as_array_mut()) {
        body.insert(next.min(body.len()), switch);
    }
    // The other buttons need nothing chosen in the list, and send nothing of it.
    if others.len() > 1 {
        for button in card["actions"].as_array_mut().into_iter().flatten() {
            if button["type"] == "Action.Submit" {
                button["associatedInputs"] = json!("none");
            }
        }
    }
    card
}

/// What switches a Home to one of `others`: a button for the only one, or else a list with a
/// button beside it, as a list in a card does nothing by itself.
fn switch_of(others: &[&NamedProject]) -> Option<Value> {
    let name_of = |project: &NamedProject| fit_text_to_length(&project.name, MAX_NAME_LENGTH, "…");
    match others {
        [] => None,
        [other] => Some(json!({
            "type": "ActionSet",
            "spacing": "Small",
            "actions": [{
                "type": "Action.Submit",
                "title": format!("Switch to {}", name_of(other)),
                "data": { "action": SWITCH_PROJECT, "actionValue": other.project_id },
            }],
        })),
        _ => {
            let choices: Vec<Value> = others
                .iter()
                .map(|project| json!({ "title": name_of(project), "value": project.project_id }))
                .collect();
            let column = |width: &str, item: Value| {
                json!({
                    "type": "Column",
                    "width": width,
                    "verticalContentAlignment": "Center",
                    "items": [item],
                })
            };
            let list = json!({
                "type": "Input.ChoiceSet",
                // What a button of the card would send under this name.
                "id": "actionValue",
                "style": "compact",
                "placeholder": "Switch project",
                "isRequired": true,
                "errorMessage": "Choose a project to switch to.",
                "choices": choices,
            });
            let button = json!({
                "type": "ActionSet",
                "actions": [{
                    "type": "Action.Submit",
                    "title": "Switch",
                    "data": { "action": SWITCH_PROJECT },
                }],
            });
            Some(json!({
                "type": "ColumnSet",
                "spacing": "Small",
                "columns": [column("stretch", list), column("auto", button)],
            }))
        }
    }
}

/// A card as wide as the chat: a narrow one cuts its buttons short.
fn full_width_card(blocks: &[PostBlock]) -> Value {
    let mut card = teams_card_of(blocks);
    card["msteams"]["width"] = json!("Full");
    card
}

/// Says hello where somebody added the app: with their Home in their own chat with the bot, or
/// how to connect their account; and else with what it does there.
pub(super) async fn welcome(state: &NotificationRouterState, message: &TeamsMessage) {
    let Ok(projects) = message.projects.as_deref() else {
        return;
    };
    let Some(mut place) = TeamsPlace::of(state, message).await else {
        return;
    };
    let is_personal = message.conversation_type() == "personal";
    if is_personal && !projects.is_empty() {
        let Some((pool, _)) = database_of(state) else {
            return;
        };
        match (home_of(state, pool, message, None).await, projects) {
            (Ok(home), _) => {
                show(state, &mut place, &home, true, false).await;
                return;
            }
            (Err(ChatRefusal::NotConnected), [project_id]) => {
                let press = connect_press();
                let link = place.link_to_connect(&press, *project_id).await;
                let product_name = product_name_of(state);
                let teams = WorkspaceType::MicrosoftTeams;
                let blocks = not_connected_blocks(teams, product_name, link.url());
                let text = format!("Welcome to {product_name}. Connect your Microsoft Teams account to see your Home.");
                place.show(&full_width_card(&blocks), Some(&text)).await;
                return;
            }
            // Connected to several projects, and in none of them: a hello that names no project.
            (Err(ChatRefusal::NotConnected), _) => {}
            (Err(refusal), _) => {
                place.refuse(&refusal, &connect_press(), None).await;
                return;
            }
        }
    }
    let dashboard_url = state.broken_notice.dashboard_url.as_deref();
    let (card, text) = hello(product_name_of(state), is_personal, projects, dashboard_url);
    place.show(&card, Some(&text)).await;
}

/// The hello, and what a notification says of it: what the bot does there, and where its
/// notifications are set up, or who connects an organization that is not connected yet.
fn hello(
    product_name: &str,
    is_personal: bool,
    projects: &[Uuid],
    dashboard_url: Option<&str>,
) -> (Value, String) {
    let product = MarkdownArg::Text(product_name);
    let hello = if is_personal {
        ".** Ask me a question about your incidents, monitors, logs and traces, or type **help** to see what I can do: declare an incident, page someone, see who is on call."
    } else {
        ".** @mention me with a question about your incidents, monitors, logs and traces, or with **help** to see what I can do: declare an incident, page someone, see who is on call."
    };
    let next = if projects.is_empty() {
        FeedMarkdown::template(
            &[
                "To get started, a Project Admin connects your organization in ",
                ", under **Project Settings → Workspace → Microsoft Teams**.",
            ],
            &[product],
        )
    } else {
        FeedMarkdown::template(
            &["To post incidents, alerts or scheduled maintenance to a team's channels, add a notification rule in ", " under **Incidents → Workspace → Microsoft Teams**."],
            &[product],
        )
    };
    let hello = FeedMarkdown::template(&["👋 **Hi, I'm ", hello], &[product]);
    let link = dashboard_url.map(|dashboard_url| match projects {
        [project_id] => CardLink::new(
            "Set up notifications",
            &format!("{dashboard_url}/{project_id}/incidents/workspace-connection-microsoft-teams"),
        ),
        _ => CardLink::new(&format!("Open {product_name}"), dashboard_url),
    });
    let body = vec![
        json!({ "type": "TextBlock", "text": hello.as_str(), "wrap": true }),
        json!({ "type": "TextBlock", "text": next.as_str(), "wrap": true, "spacing": "Medium" }),
    ];
    let ask = if is_personal {
        "Ask me a question, or type help."
    } else {
        "@mention me with a question, or with help."
    };
    (
        card_of(body, link.iter().map(CardLink::action).collect()),
        format!("Hi, I'm {product_name}. {ask}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_is_asked_for_with_the_word_alone() {
        for typed in ["home", " Home! ", "HOME?", "home ..."] {
            assert!(is_home(typed), "{typed}");
        }
        for typed in ["", "home page is down", "homes", "go home"] {
            assert!(!is_home(typed), "{typed}");
        }
    }

    #[test]
    fn a_home_is_switched_with_a_button_or_a_list() {
        let project = |number, name: &str| NamedProject {
            project_id: Uuid::from_u128(number),
            name: name.to_owned(),
        };
        let (staging, long) = (project(1, "Staging"), project(2, &"x".repeat(80)));
        assert_eq!(switch_of(&[]), None);
        assert_eq!(
            switch_of(&[&staging]),
            Some(json!({
                "type": "ActionSet",
                "spacing": "Small",
                "actions": [{
                    "type": "Action.Submit",
                    "title": "Switch to Staging",
                    "data": { "action": "home-switch-project", "actionValue": staging.project_id },
                }],
            }))
        );
        let several = switch_of(&[&staging, &long]).unwrap_or_default();
        let list = &several["columns"][0]["items"][0];
        assert_eq!(list["id"], "actionValue");
        let cut = format!("{}…", "x".repeat(MAX_NAME_LENGTH - 1));
        assert_eq!(
            list["choices"],
            json!([
                { "title": "Staging", "value": staging.project_id },
                { "title": cut, "value": long.project_id },
            ])
        );
        let button = &several["columns"][1]["items"][0]["actions"][0];
        assert_eq!(button["data"], json!({ "action": "home-switch-project" }));
    }

    #[test]
    fn a_hello_says_what_comes_next() {
        let dashboard = Some("https://ou.test/dashboard");
        let project = Uuid::from_u128(7);
        let said = |is_personal, projects: &[Uuid], dashboard_url| {
            let (card, text) = hello("Acme Ops", is_personal, projects, dashboard_url);
            let at = |pointer| card.pointer(pointer).cloned().unwrap_or_default();
            (text, at("/body/0/text"), at("/body/1/text"), at("/actions"))
        };
        let (text, hello, next, buttons) = said(false, &[project], dashboard);
        assert_eq!(
            text,
            "Hi, I'm Acme Ops. @mention me with a question, or with help."
        );
        assert_eq!(hello, "👋 **Hi, I'm Acme Ops.** @mention me with a question about your incidents, monitors, logs and traces, or with **help** to see what I can do: declare an incident, page someone, see who is on call.");
        assert_eq!(next, "To post incidents, alerts or scheduled maintenance to a team's channels, add a notification rule in Acme Ops under **Incidents → Workspace → Microsoft Teams**.");
        assert_eq!(
            buttons,
            json!([{
                "type": "Action.OpenUrl",
                "title": "Set up notifications",
                "url": format!("https://ou.test/dashboard/{project}/incidents/workspace-connection-microsoft-teams"),
            }])
        );

        let (text, _, next, buttons) = said(true, &[], dashboard);
        assert_eq!(text, "Hi, I'm Acme Ops. Ask me a question, or type help.");
        assert_eq!(next, "To get started, a Project Admin connects your organization in Acme Ops, under **Project Settings → Workspace → Microsoft Teams**.");
        assert_eq!(buttons[0]["title"], "Open Acme Ops");
        let (.., buttons) = said(false, &[project, Uuid::from_u128(8)], dashboard);
        assert_eq!(buttons[0]["url"], "https://ou.test/dashboard");
        let (.., buttons) = said(false, &[project], None);
        assert_eq!(buttons.as_array().map_or(0, Vec::len), 0);
    }
}
