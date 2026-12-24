//! The bot's Home in Microsoft Teams, and its hello where somebody adds the app (Node's
//! `MicrosoftTeamsHome`). What a Home shows, every chat shares: [`crate::chat_home`].

use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Value};
use uuid::Uuid;

use super::messages::TeamsMessage;
use super::place::TeamsPlace;
use crate::chat_commands::CommandStyle;
use crate::chat_home::{not_connected_blocks, HomeButtons};
use crate::chat_members::{member_in_workspace, ChatRefusal};
use crate::chat_reader::ChatReader;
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

const BUTTONS: HomeButtons = HomeButtons {
    declare_incident: DECLARE_INCIDENT,
    page_someone: PAGE_SOMEONE,
    schedule_maintenance: None,
    who_is_on_call: WHO_IS_ON_CALL,
    refresh: Some(REFRESH),
};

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

/// Shows the member's Home. Refreshed, it takes the place of the card it was pressed on.
pub(super) async fn show(reader: &ChatReader<'_>, place: &TeamsPlace<'_>, is_refreshed: bool) {
    let home = reader.home().await;
    let card = full_width_card(&home.blocks(CommandStyle::MicrosoftTeams, BUTTONS));
    let text = home.text();
    if !is_refreshed || !place.replace_pressed_card(&card, &text).await {
        place.show(&card, Some(&text)).await;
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
    let Some(place) = TeamsPlace::of(state, message).await else {
        return;
    };
    let is_personal = message.conversation_type() == "personal";
    if is_personal && !projects.is_empty() {
        let Some((pool, _)) = database_of(state) else {
            return;
        };
        let member = member_in_workspace(
            pool,
            state.auth_resolver.as_deref(),
            message.workspace(),
            message.sender_id(),
        );
        match (member.await, projects) {
            (Ok(member), _) => {
                if let Some(reader) = chat_reader_of(state, &member) {
                    show(&reader, &place, false).await;
                }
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
