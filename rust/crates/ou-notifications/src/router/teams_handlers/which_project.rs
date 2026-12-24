//! Asks somebody in Microsoft Teams which of their projects something is for, with a button for
//! each, and goes on in the one they choose (Node's `MicrosoftTeamsProjectChoice`).
//!
//! The project chosen for a question for OneUptime AI holds for what they ask next in the
//! conversation, until an hour goes by without a question. A chat has no threads, so the answers
//! say which project they are from, and "Ask in another project" asks the last question again in
//! another.

use std::sync::Arc;
use std::time::Duration;

use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{fit_text_to_length, FeedMarkdown, MarkdownArg, MarkdownText};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::commands::{answer, answer_typed_message, Asked};
use super::messages::TeamsMessage;
use super::place::TeamsPlace;
use super::{teams_action_of, teams_press_of, value_of_press};
use crate::chat_ai::remove_teams_mentions;
use crate::chat_answers::ChatAnswer;
use crate::chat_commands::one_line_title;
use crate::chat_members::{member_in_project, memberships, unreadable, ChatMember, ChatRefusal};
use crate::chat_project::{
    connected_to_several, member_of_request, named_projects, NamedProject, NoMember, ProjectClues,
};
use crate::email_settings::environment::either_of;
use crate::router::project_choice::{keep, remember, remembered, take, Asker, Choice, NotTaken};
use crate::router::workspace_common::{database_of, product_name_of};
use crate::router::NotificationRouterState;
use crate::teams::answer_card::{answer_card, CardMention};

/// What the buttons of the question send. Node's cards send the same.
pub(super) const CHOOSE_PROJECT: &str = "choose-project";

/// What is typed, or picked by the compose box, to ask a question again.
const ASK_IN_ANOTHER_PROJECT: &str = "Ask in another project";

/// How long a conversation keeps its project and its last question.
const REMEMBERED_FOR: Duration = Duration::from_secs(60 * 60);

/// The most of a question that is quoted.
const MAX_QUOTE_LENGTH: usize = 80;

const GONE: &str = "This choice has expired or was already made. Ask again to choose a project.";
const SOMEBODY_ELSES: &str = "Only the person who asked can choose which project this is for.";
const NO_QUESTION: &str = "There's no recent question of yours here to ask in another project. Ask it again, and I'll ask which project it's for.";
const NO_OTHER_PROJECT: &str = "You're not a member of another project of this Microsoft 365 organization, so there's nowhere else to ask it.";

/// What a conversation is about, for one of the people in it.
#[derive(Serialize, Deserialize)]
struct AboutProject {
    project_id: Uuid,
    /// The last question they asked there, as Microsoft Teams delivered it.
    question: Value,
}

/// The member who sent `message`, in the project that what they asked for is for.
pub(super) async fn member_of(
    state: &NotificationRouterState,
    pool: &PgPool,
    message: &TeamsMessage,
) -> Result<ChatMember, NoMember> {
    let auth = state.auth_resolver.as_deref();
    let clues = ProjectClues {
        drawn_for: message.project_id,
        channel_id: message.text_at("/channelData/channel/id"),
    };
    member_of_request(pool, auth, message.workspace(), message.sender_id(), clues).await
}

/// The member a question is answered as. Where nothing else tells its project, it is the one
/// they chose, for this question or earlier in the conversation: then with its name.
pub(super) async fn member_asking(
    state: &NotificationRouterState,
    pool: &PgPool,
    message: &TeamsMessage,
) -> Result<(ChatMember, Option<String>), NoMember> {
    let (cache, conversation) = (state.cache.as_deref(), conversation_of(message));
    let found = member_of(state, pool, message).await;
    let (member, chosen) = match (found, message.project_id) {
        (Ok(member), Some(project_id)) => {
            let named = named_projects(pool, &[project_id]).await;
            let named = named.map_err(|error| unreadable(&error))?;
            (member, named.into_iter().next())
        }
        (Err(NoMember::InSeveral(projects)), None) => {
            let about: Option<AboutProject> = remembered(cache, &conversation).await;
            let chosen = about.and_then(|about| {
                let mut projects = projects.iter();
                projects.find(|project| project.project_id == about.project_id)
            });
            let Some(chosen) = chosen.cloned() else {
                return Err(NoMember::InSeveral(projects));
            };
            let auth = state.auth_resolver.as_deref();
            let (workspace, person) = (message.workspace(), message.sender_id());
            let member = member_in_project(pool, auth, workspace, chosen.project_id, person);
            (member.await?, Some(chosen))
        }
        (found, _) => return found.map(|member| (member, None)),
    };
    let about = AboutProject {
        project_id: member.project_id,
        question: without_files(&message.activity),
    };
    remember(cache, &conversation, &about, REMEMBERED_FOR).await;
    Ok((member, chosen.map(|project| project.name)))
}

fn asker_of(message: &TeamsMessage) -> Asker<'_> {
    Asker {
        workspace: message.workspace(),
        chat_user_id: message.sender_id(),
    }
}

/// The conversation a message is part of, for whoever sent it.
fn conversation_of(message: &TeamsMessage) -> [&str; 4] {
    [
        "MicrosoftTeams",
        message.tenant_id(),
        message.conversation_id(),
        message.sender_id(),
    ]
}

/// A message as it is kept. Its files are of no use later, and can be large.
fn without_files(activity: &Value) -> Value {
    let mut kept = activity.clone();
    if let Some(kept) = kept.as_object_mut() {
        kept.remove("attachments");
    }
    kept
}

/// A question that a button for each project answers.
struct Question<'a> {
    /// Without its question mark.
    asked: &'a str,
    why: MarkdownText,
    projects: &'a [NamedProject],
}

impl Question<'_> {
    /// Asks whoever sent `message`. What they choose is the project `activity`, a message of
    /// theirs, is answered in. False where they cannot be asked.
    async fn ask(
        &self,
        state: &NotificationRouterState,
        message: &TeamsMessage,
        place: &TeamsPlace<'_>,
        activity: &Value,
    ) -> bool {
        let (cache, activity) = (state.cache.as_deref(), without_files(activity));
        let kept = keep(cache, asker_of(message), self.projects, &activity);
        let Some(choices) = kept.await else {
            return false;
        };
        let names: Vec<&str> = self.projects.iter().map(|p| p.name.as_str()).collect();
        let summary = format!("{}: {}?", self.asked, either_of(&names));
        let card = self.card(message.sender().as_ref(), &choices);
        place.show(&card, Some(&summary)).await
    }

    /// The buttons stand one below another: in a row, Teams would cut their names short.
    fn card(&self, mention: Option<&CardMention>, choices: &[Choice]) -> Value {
        let mut card = answer_card(&format!("**{}?**", self.asked), mention, &[]);
        let rows = choices.iter().enumerate().map(|(number, choice)| {
            let mut row = json!({
                "type": "ActionSet",
                "actions": [{
                    "type": "Action.Submit",
                    "title": choice.title,
                    "data": { "action": CHOOSE_PROJECT, "actionValue": choice.value },
                }],
            });
            if number > 0 {
                row["spacing"] = json!("Small");
            }
            row
        });
        if let Some(body) = card["body"].as_array_mut() {
            body.push(json!({
                "type": "TextBlock",
                "text": self.why.as_str(),
                "wrap": true,
                "isSubtle": true,
                "spacing": "Small",
            }));
            body.extend(rows);
        }
        card
    }
}

/// Asks whoever sent `message` which of `projects` it is for. False where they cannot be asked.
pub(super) async fn ask(
    state: &NotificationRouterState,
    message: &TeamsMessage,
    place: &TeamsPlace<'_>,
    projects: &[NamedProject],
) -> bool {
    let several = connected_to_several(WorkspaceType::MicrosoftTeams, product_name_of(state));
    let question = Question {
        asked: "Which project is this for",
        why: FeedMarkdown::template(&["", "."], &[MarkdownArg::Text(&several)]),
        projects,
    };
    question.ask(state, message, place, &message.activity).await
}

/// Goes on in the project somebody chose with a button of the question, which then says so.
pub(super) async fn chosen(
    state: &Arc<NotificationRouterState>,
    message: &TeamsMessage,
    press: &Map<String, Value>,
) {
    let Some(place) = TeamsPlace::of(state, message).await else {
        return;
    };
    let (cache, seen) = (state.cache.as_deref(), &state.seen_teams_messages);
    let taken = take::<Value>(cache, seen, asker_of(message), value_of_press(press)).await;
    let (project, activity) = match taken {
        Ok(taken) => taken,
        Err(why) => {
            let why = match why {
                NotTaken::Gone => GONE,
                NotTaken::SomebodyElses => SOMEBODY_ELSES,
            };
            place.say(why).await;
            return;
        }
    };
    let ahead = ChatAnswer::of(FeedMarkdown::template(
        &["Going ahead in **", "**."],
        &[MarkdownArg::Text(&project.name)],
    ));
    let card = message.answer_card(&ahead);
    place.replace_pressed_card(&card, &ahead.text).await;
    let asked = in_project(message, activity, project.project_id);
    let Some(pressed) = teams_press_of(&asked.activity) else {
        answer_typed_message(state, &asked).await;
        return;
    };
    let action_id = teams_action_of(pressed).unwrap_or_default();
    if let Some(wanted) = Asked::pressed(action_id, pressed) {
        answer(state, &asked, wanted).await;
    }
}

/// `activity`, an earlier message of whoever sent `message`, for a project they chose.
fn in_project(message: &TeamsMessage, activity: Value, project_id: Uuid) -> TeamsMessage {
    TeamsMessage {
        activity: Arc::new(activity),
        project_id: Some(project_id),
        ..message.clone()
    }
}

/// Whether somebody asks for their last question to be asked again: with these words alone.
fn is_ask_in_another_project(typed: &str) -> bool {
    let words = typed.trim().trim_end_matches(['!', '?', '.', ' ']);
    words.eq_ignore_ascii_case(ASK_IN_ANOTHER_PROJECT)
}

/// What an answer offers whoever asked, by the compose box of their chat with the bot.
pub(super) fn ask_elsewhere(message: &TeamsMessage) -> Value {
    json!({
        "actions": [{
            "type": "imBack",
            "title": ASK_IN_ANOTHER_PROJECT,
            "value": ASK_IN_ANOTHER_PROJECT,
        }],
        "to": message.text_at("/from/id").into_iter().collect::<Vec<_>>(),
    })
}

/// Asks somebody's last question again in another project of theirs, where that is what they
/// typed. False where it is not, and to somebody who is in none of the projects: they are
/// answered as to any question.
pub(super) async fn asked_elsewhere(
    state: &NotificationRouterState,
    message: &TeamsMessage,
    typed: &str,
) -> bool {
    let projects = message.projects.as_deref().unwrap_or_default();
    if projects.len() < 2 || !is_ask_in_another_project(typed) {
        return false;
    }
    let (Some((pool, _)), Some(place)) = (database_of(state), TeamsPlace::of(state, message).await)
    else {
        return false;
    };
    let (about, others) = match last_question(state, pool, message, projects).await {
        Ok(Some(last)) => last,
        Ok(None) => return false,
        Err(refusal) => {
            place.say(&refusal.text(message.workspace())).await;
            return true;
        }
    };
    if let [other] = others.as_slice() {
        let asked = in_project(message, about.question, other.project_id);
        let question = remove_teams_mentions(asked.text_at("/text").unwrap_or_default());
        answer(state, &asked, Asked::read(&question)).await;
        return true;
    }
    let question = Question {
        asked: "Which project should I ask it in",
        why: asked_before(pool, &about).await,
        projects: &others,
    };
    if !question.ask(state, message, &place, &about.question).await {
        place.say(NO_QUESTION).await;
    }
    true
}

/// The last question of whoever sent `message` in the conversation, and their projects but the
/// one it was answered in: one at least. None for somebody who is in none of `projects`.
async fn last_question(
    state: &NotificationRouterState,
    pool: &PgPool,
    message: &TeamsMessage,
    projects: &[Uuid],
) -> Result<Option<(AboutProject, Vec<NamedProject>)>, ChatRefusal> {
    let refuse = |why: &str| Err(ChatRefusal::Said(why.to_owned()));
    let auth = state.auth_resolver.as_deref();
    let (workspace, person) = (message.workspace(), message.sender_id());
    let found = memberships(pool, auth, workspace, projects, person).await?;
    let mut ids: Vec<Uuid> = found.members.iter().map(|m| m.project_id).collect();
    if ids.is_empty() {
        return Ok(None);
    }
    let conversation = conversation_of(message);
    let about: Option<AboutProject> = remembered(state.cache.as_deref(), &conversation).await;
    if about.is_none() && ids.len() > 1 {
        return refuse(NO_QUESTION);
    }
    ids.retain(|id| about.as_ref().is_some_and(|about| about.project_id != *id));
    let Some(about) = about.filter(|_| !ids.is_empty()) else {
        return refuse(NO_OTHER_PROJECT);
    };
    let others = named_projects(pool, &ids).await;
    let others = others.map_err(|error| unreadable(&error))?;
    Ok(Some((about, others)))
}

/// `You asked "Which monitors are down?" in **Acme Production**.`
async fn asked_before(pool: &PgPool, about: &AboutProject) -> MarkdownText {
    let typed = about.question.pointer("/text").and_then(Value::as_str);
    let typed = one_line_title(&remove_teams_mentions(typed.unwrap_or_default()));
    let quoted = fit_text_to_length(&typed, MAX_QUOTE_LENGTH, "…");
    let named = named_projects(pool, &[about.project_id]).await;
    match named.unwrap_or_default().first() {
        Some(project) => FeedMarkdown::template(
            &["You asked \"", "\" in **", "**."],
            &[quoted.as_str(), project.name.as_str()].map(MarkdownArg::Text),
        ),
        None => FeedMarkdown::template(&["You asked \"", "\"."], &[MarkdownArg::Text(&quoted)]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_asked_elsewhere_with_the_words_alone() {
        for typed in [
            "Ask in another project",
            " ask in another PROJECT? ",
            "ask in another project !",
        ] {
            assert!(is_ask_in_another_project(typed), "{typed}");
        }
        for typed in ["", "ask in another project please", "ask in project"] {
            assert!(!is_ask_in_another_project(typed), "{typed}");
        }
    }

    #[test]
    fn the_question_has_a_button_for_each_project() {
        let choice = |title: &str| Choice {
            title: title.to_owned(),
            value: format!("{title}:token"),
        };
        let question = Question {
            asked: "Which project is this for",
            why: FeedMarkdown::template(&["This is why."], &[]),
            projects: &[],
        };
        let ada = CardMention::new("29:ada", "Ada");
        let card = question.card(ada.as_ref(), &[choice("Production"), choice("Staging")]);
        let button = |title: &str| {
            json!([{
                "type": "Action.Submit",
                "title": title,
                "data": { "action": "choose-project", "actionValue": format!("{title}:token") },
            }])
        };
        assert_eq!(
            card["body"],
            json!([
                {
                    "type": "TextBlock",
                    "text": "<at>Ada</at> **Which project is this for?**",
                    "wrap": true,
                },
                {
                    "type": "TextBlock",
                    "text": "This is why.",
                    "wrap": true,
                    "isSubtle": true,
                    "spacing": "Small",
                },
                { "type": "ActionSet", "actions": button("Production") },
                { "type": "ActionSet", "actions": button("Staging"), "spacing": "Small" },
            ])
        );
        assert_eq!(card["msteams"]["entities"][0]["mentioned"]["id"], "29:ada");
    }
}
