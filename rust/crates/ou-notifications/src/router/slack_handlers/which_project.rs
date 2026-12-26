//! Asks somebody in Slack which of their projects something is for, with a button for each, and
//! goes on in the one they choose (Node's `SlackProjectChoice`).
//!
//! They are asked where they are answered: at the command's own address, in the channel or in
//! direct messages, only for them, or in a window where there is no message. The question then
//! says where OneUptime goes on, and a form takes the place of a window.

use std::sync::Arc;

use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::answer::{SlackPlace, SlackSender};
use super::commands::{act, Asked, Means};
use super::conversations::MessageQuestion;
use super::form::plain;
use super::questions::{answer_chosen, answer_message, CommandQuestion};
use crate::chat_answers::ChatAnswer;
use crate::chat_members::ChatWorkspace;
use crate::chat_project::{
    ask_in_its_channel, connect_in_one_first, connected_to_several, NamedProject, NoMember,
};
use crate::connect_requests::{ConnectPress, WorkspaceConnectRequestAgainKind};
use crate::email_settings::environment::either_of;
use crate::router::project_choice::{keep, take, Asker, Choice};
use crate::router::workspace_common::product_name_of;
use crate::router::NotificationRouterState;
use crate::workspace_bot_posts::{slack_blocks_of, PostBlock};

/// What a button of the question sends, before its number: Slack takes an id once in a row.
const CHOOSE_PROJECT: &str = "ChooseProject";

/// What somebody is told who chooses again, or too late.
const GONE: &str = "This choice has expired, or was already made. Please try again.";

/// What waits for its project.
#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Waiting {
    /// A command, a shortcut or a button of the Home tab.
    Asked(Asked, Means),
    /// A question typed after the command.
    Question(CommandQuestion),
    /// A question in a message.
    Message(MessageQuestion),
}

impl Waiting {
    /// What somebody connects their account for, and what they do again once they have.
    fn press(&self, product_name: &str) -> ConnectPress {
        match self {
            Self::Asked(asked, means) => asked.press(means),
            Self::Question(_) | Self::Message(_) => {
                ConnectPress::to(&format!("ask {product_name} AI"))
                    .again(WorkspaceConnectRequestAgainKind::Question, "")
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
struct KeptRequest {
    sender: SlackSender,
    waiting: Waiting,
}

fn asker_of(sender: &SlackSender) -> Asker<'_> {
    Asker {
        workspace: ChatWorkspace::SlackRequest(&sender.workspace),
        chat_user_id: &sender.slack_user_id,
    }
}

/// Tells `sender` why nobody does what they asked, or asks them which project it is for; whether
/// Slack took it.
pub(super) async fn refuse_or_ask(
    state: &NotificationRouterState,
    sender: SlackSender,
    nobody: NoMember,
    waiting: Waiting,
) -> bool {
    let (slack, product_name) = (WorkspaceType::Slack, product_name_of(state));
    match nobody {
        NoMember::Refused(refusal, project_id) => {
            let press = waiting.press(product_name);
            let place = SlackPlace::of(state, sender, project_id).await;
            place.refuse(state, &refusal, &press, project_id).await.0
        }
        NoMember::ConnectedInNone => {
            let place = SlackPlace::of(state, sender, None).await;
            place
                .answer(&connect_in_one_first(slack, product_name))
                .await
        }
        NoMember::InSeveral(projects) => {
            let place = SlackPlace::of(state, sender, None).await;
            let sender = place.sender.clone();
            let kept = KeptRequest { sender, waiting };
            let (cache, asker) = (state.cache.as_deref(), asker_of(&place.sender));
            match keep(cache, asker, &projects, &kept).await {
                Some(choices) => {
                    let (blocks, text) = question(product_name, &projects, &choices);
                    place.show(&blocks, &text).await
                }
                None => place.answer(&ask_in_its_channel(slack, product_name)).await,
            }
        }
    }
}

/// The question with a button for each project, and the same as a notification shows it.
fn question(
    product_name: &str,
    projects: &[NamedProject],
    choices: &[Choice],
) -> (Vec<Value>, String) {
    let lead = connected_to_several(WorkspaceType::Slack, product_name);
    let asked = FeedMarkdown::template(
        &[
            "**Which project is this for?** ",
            ", and ",
            " can't tell which one you mean here.",
        ],
        &[MarkdownArg::Text(&lead), MarkdownArg::Text(product_name)],
    );
    let buttons = choices.iter().enumerate().map(|(number, choice)| {
        json!({
            "type": "button",
            "action_id": format!("{CHOOSE_PROJECT}:{number}"),
            "text": plain(&choice.title),
            "value": choice.value,
        })
    });
    let buttons: Vec<Value> = buttons.collect();
    let mut blocks = slack_blocks_of(&[PostBlock::Markdown(asked.into_string())]);
    blocks.push(json!({ "type": "actions", "elements": buttons }));
    let names: Vec<&str> = projects.iter().map(|p| p.name.as_str()).collect();
    let text = format!("Which project is this for: {}? {lead}.", either_of(&names));
    (blocks, text)
}

/// Goes on in the project somebody chose; whether `action_id` is a button of the question.
pub(super) fn chosen(
    state: &Arc<NotificationRouterState>,
    pressed: &SlackSender,
    action_id: &str,
    value: &str,
) -> bool {
    let kind = action_id
        .split_once(':')
        .map_or(action_id, |(kind, _)| kind);
    if kind != CHOOSE_PROJECT {
        return false;
    }
    let (state, pressed) = (Arc::clone(state), pressed.clone());
    let value = value.to_owned();
    ou_runtime::requests::spawn(async move { go_on(&state, pressed, &value).await });
    true
}

async fn go_on(state: &NotificationRouterState, pressed: SlackSender, value: &str) {
    let (cache, seen) = (state.cache.as_deref(), &state.seen_slack_events);
    let taken = take::<KeptRequest>(cache, seen, asker_of(&pressed), value).await;
    let Ok((project, KeptRequest { sender, waiting })) = taken else {
        let place = SlackPlace::of(state, pressed, None).await;
        return place.put_in_its_place(&ChatAnswer::plain(GONE)).await;
    };
    let project_id = Some(project.project_id);
    let place = SlackPlace::of(state, pressed, project_id).await;
    let pressed = &place.sender;
    let mut sender = SlackSender {
        project_id,
        // What Slack lets OneUptime do for a request, it does for three seconds.
        trigger_id: pressed.trigger_id.clone(),
        window_id: pressed.window_id.clone(),
        ..sender
    };
    let ahead = ChatAnswer::of(FeedMarkdown::template(
        &["Going ahead in **", "**."],
        &[MarkdownArg::Text(&project.name)],
    ));
    let said = async {
        // What was asked takes the place of a window itself.
        if pressed.window_id.is_none() {
            place.put_in_its_place(&ahead).await;
        }
    };
    let done = async {
        match waiting {
            Waiting::Asked(asked, means) => act(state, sender, asked, means).await,
            Waiting::Question(asked) => {
                sender.response_url = sender.response_url.or_else(|| pressed.response_url.clone());
                answer_chosen(state, sender, asked).await;
            }
            Waiting::Message(asked) => answer_message(state, asked, project_id).await,
        }
    };
    tokio::join!(said, done);
}
