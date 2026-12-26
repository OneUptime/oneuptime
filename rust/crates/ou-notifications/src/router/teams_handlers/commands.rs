//! What people type to the bot in Microsoft Teams, its commands and questions for OneUptime AI
//! (Node's `MicrosoftTeams.answerTypedMessage` and `MicrosoftTeamsCommands`), and what they press
//! on the cards it answers with. The commands are Slack's words after `/oneuptime`
//! ([`crate::chat_commands`]), and four lists and the Home besides.

use std::sync::Arc;
use std::time::Duration;

use ou_crypto::sha256_hex;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::DbError;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};

use super::messages::TeamsMessage;
use super::place::TeamsPlace;
use super::which_project::{ask, asked_elsewhere, member_asking, member_of};
use super::{create, home, page, questions, value_of_press};
use crate::chat_ai::remove_teams_mentions;
use crate::chat_answers::ChatAnswer;
use crate::chat_commands::{
    one_line_title, parse, ChatCommand, CommandInput, CommandStyle, ExtraCommands, Misspelling,
};
use crate::chat_incident::{names_an_incident, AskedIncident};
use crate::chat_members::ChatRefusal;
use crate::chat_open_records::OpenKind;
use crate::chat_project::{ask_in_its_channel, connect_in_one_first, NoMember};
use crate::chat_reader::ChatReader;
use crate::connect_requests::{ConnectPress, WorkspaceConnectRequestAgainKind};
use crate::router::workspace_common::{base_url_of, chat_reader_of, database_of, product_name_of};
use crate::router::NotificationRouterState;
use crate::teams::answer_card::{shown_name, CardLink};
use crate::workspace_bot_posts::teams_card_of;

/// How long a Connect button works. Who was given one for a question is not asked again before,
/// by each question they ask in the same conversation.
const ASKED_TO_CONNECT_FOR: Duration = Duration::from_secs(30 * 60);

const NO_ORGANIZATION: &str =
    "Sorry, I couldn't identify your organization. Please try again later.";
const NO_PROJECT: &str = "Sorry, I couldn't find your project configuration. This usually means the Microsoft 365 organization you're messaging me from isn't the one connected to OneUptime. Please ask your OneUptime admin to check the Microsoft Teams integration in Project Settings. Type help to see what I can do and how to get started.";

/// The Microsoft Teams guide in the server's own docs.
const GUIDE: &str = "docs/workspace-connections/microsoft-teams";

/// The lists as the help names them: two lines, each two commands that do alike.
const LISTS_IN_HELP: [ExtraCommands; 2] = [
    (
        &["show active incidents", "show active alerts"],
        "list what is open right now",
    ),
    (
        &["show scheduled maintenance", "show ongoing maintenance"],
        "list upcoming and ongoing maintenance",
    ),
];

/// A form of the bot's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    Page,
    Incident,
    Maintenance,
}

/// What a message, or the press of a card's button, asks the bot for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Asked<'a> {
    /// A command, with the title or the number typed after it.
    Command(ChatCommand, &'a str),
    /// The form that declares an incident, also in the channel of another.
    DeclareIncident,
    Home,
    /// Their Home, drawn again.
    RefreshHome,
    /// Their Home, of another project: by its id.
    SwitchHome(&'a str),
    List(OpenKind),
    Misspelt(Misspelling<'a>),
    Question(&'a str),
    /// A form with what its fields held.
    Sent(Form, &'a Map<String, Value>),
}

impl<'a> Asked<'a> {
    /// A list is only what is typed exactly: "show active incidents in eu-west-1" is a question.
    pub(super) fn read(typed: &'a str) -> Self {
        let typed = typed.trim();
        if home::is_home(typed) {
            return Self::Home;
        }
        let lower = typed.to_lowercase();
        let list = match lower.strip_prefix("show ").unwrap_or(&lower) {
            "active incidents" => Some(OpenKind::Incidents),
            "active alerts" => Some(OpenKind::Alerts),
            "scheduled maintenance" => Some(OpenKind::UpcomingMaintenance),
            "ongoing maintenance" => Some(OpenKind::OngoingMaintenance),
            _ => None,
        };
        if let Some(list) = list {
            return Self::List(list);
        }
        match parse(typed) {
            CommandInput::Command(ChatCommand::Ask, question) => Self::Question(question),
            CommandInput::Command(command, rest) => Self::Command(command, rest),
            CommandInput::Question(question) => Self::Question(question),
            CommandInput::Misspelt(misspelt) => Self::Misspelt(misspelt),
        }
    }

    /// What a button of the bot's own cards asks for; none for a button of a record's.
    pub(super) fn pressed(action_id: &str, sent: &'a Map<String, Value>) -> Option<Self> {
        Some(match action_id {
            create::SUBMIT_INCIDENT => Self::Sent(Form::Incident, sent),
            create::SUBMIT_MAINTENANCE => Self::Sent(Form::Maintenance, sent),
            page::SUBMIT_PAGE_SOMEONE => Self::Sent(Form::Page, sent),
            // "Create…" are the buttons of older cards.
            home::DECLARE_INCIDENT | "CreateIncident" => Self::DeclareIncident,
            "CreateMaintenance" => Self::Command(ChatCommand::Maintenance, ""),
            home::PAGE_SOMEONE => Self::Command(ChatCommand::Page, ""),
            home::WHO_IS_ON_CALL => Self::Command(ChatCommand::OnCall, ""),
            home::REFRESH => Self::RefreshHome,
            home::SWITCH_PROJECT => Self::SwitchHome(value_of_press(sent)),
            _ => return None,
        })
    }

    fn product(self) -> Option<ProductKey> {
        match self {
            Self::Command(ChatCommand::OnCall | ChatCommand::Page, _)
            | Self::Sent(Form::Page, _) => Some(ProductKey::OnCall),
            Self::Command(ChatCommand::Incident, _)
            | Self::DeclareIncident
            | Self::Sent(Form::Incident, _)
            | Self::List(OpenKind::Incidents) => Some(ProductKey::Incidents),
            Self::List(OpenKind::Alerts) => Some(ProductKey::Alerts),
            Self::Command(ChatCommand::Maintenance, _)
            | Self::Sent(Form::Maintenance, _)
            | Self::List(OpenKind::UpcomingMaintenance | OpenKind::OngoingMaintenance) => {
                Some(ProductKey::ScheduledMaintenance)
            }
            Self::Command(ChatCommand::Ask | ChatCommand::Help, _)
            | Self::Home
            | Self::RefreshHome
            | Self::SwitchHome(_)
            | Self::Misspelt(_)
            | Self::Question(_) => None,
        }
    }

    /// What a command does, completing "so I can't …".
    fn does(self) -> Option<&'static str> {
        Some(match self {
            Self::Command(ChatCommand::Incident, typed) if names_an_incident(typed) => {
                "show this incident"
            }
            Self::Command(ChatCommand::Incident, _) => "open the form to create an incident",
            Self::Command(ChatCommand::Maintenance, _) => {
                "open the form to create a maintenance event"
            }
            Self::Command(ChatCommand::OnCall, _) => "show who is on call",
            Self::Command(ChatCommand::Page, _) => "page anybody",
            Self::Home => "show your Home",
            Self::List(OpenKind::Incidents) => "list the incidents that are open right now",
            Self::List(OpenKind::Alerts) => "list the alerts that are open right now",
            Self::List(OpenKind::UpcomingMaintenance) => {
                "list the maintenance events still to come"
            }
            Self::List(OpenKind::OngoingMaintenance) => "list the maintenance events in progress",
            Self::Command(ChatCommand::Ask | ChatCommand::Help, _)
            | Self::DeclareIncident
            | Self::RefreshHome
            | Self::SwitchHome(_)
            | Self::Misspelt(_)
            | Self::Question(_)
            | Self::Sent(..) => return None,
        })
    }

    /// What somebody connects their account for, and what they type again once they have.
    fn press(self, product_name: &str) -> ConnectPress {
        use WorkspaceConnectRequestAgainKind::{Command, Question};
        let (purpose, command) = match self {
            Self::Command(ChatCommand::Incident, typed) if names_an_incident(typed) => {
                let command = format!("{} {}", ChatCommand::Incident.name(), typed.trim());
                return ConnectPress::to("see this incident").again(Command, &command);
            }
            Self::Command(ChatCommand::Incident, _)
            | Self::DeclareIncident
            | Self::Sent(Form::Incident, _) => {
                ("declare an incident", ChatCommand::Incident.name())
            }
            Self::Command(ChatCommand::Maintenance, _) | Self::Sent(Form::Maintenance, _) => (
                "create a maintenance event",
                ChatCommand::Maintenance.name(),
            ),
            Self::Command(ChatCommand::OnCall, _) => {
                ("see who is on call", ChatCommand::OnCall.name())
            }
            Self::Command(ChatCommand::Page, _) | Self::Sent(Form::Page, _) => {
                ("page someone", ChatCommand::Page.name())
            }
            Self::Home | Self::RefreshHome | Self::SwitchHome(_) => {
                return home::connect_press();
            }
            Self::List(OpenKind::Incidents) => ("see the open incidents", "show active incidents"),
            Self::List(OpenKind::Alerts) => ("see the open alerts", "show active alerts"),
            Self::List(OpenKind::UpcomingMaintenance) => (
                "see the scheduled maintenance coming up",
                "show scheduled maintenance",
            ),
            Self::List(OpenKind::OngoingMaintenance) => (
                "see the maintenance in progress",
                "show ongoing maintenance",
            ),
            Self::Command(ChatCommand::Ask | ChatCommand::Help, _)
            | Self::Misspelt(_)
            | Self::Question(_) => {
                return ConnectPress::to(&format!("ask {product_name} AI")).again(Question, "")
            }
        };
        ConnectPress::to(purpose).again(Command, command)
    }
}

/// Answers a message that is for the bot.
pub(super) async fn answer_typed_message(
    state: &Arc<NotificationRouterState>,
    message: &TeamsMessage,
) {
    let typed = remove_teams_mentions(message.text_at("/text").unwrap_or_default());
    let asked = Asked::read(&typed);
    if !matches!(asked, Asked::Question(_)) {
        answer(state, message, asked).await;
        return;
    }
    // The model takes longer than Teams waits before it delivers a message again.
    let (state, message, typed) = (Arc::clone(state), message.clone(), typed.clone());
    ou_runtime::requests::spawn(async move {
        if !asked_elsewhere(&state, &message, &typed).await {
            answer(&state, &message, Asked::read(&typed)).await;
        }
    });
}

pub(super) async fn answer(
    state: &NotificationRouterState,
    message: &TeamsMessage,
    asked: Asked<'_>,
) {
    let Some(mut place) = TeamsPlace::of(state, message).await else {
        return;
    };
    let product_name = product_name_of(state);
    match asked {
        // Both read nothing of a project, so an organization connected to none has them too.
        Asked::Command(ChatCommand::Help, _) => {
            let is_connected = message
                .projects
                .as_ref()
                .map_or(true, |all| !all.is_empty());
            let bot_name = message.text_at("/recipient/name").unwrap_or_default();
            let links = help_links(state, is_connected).await;
            let help = help(product_name, &shown_name(bot_name), is_connected);
            place.answer(&help, &links).await;
        }
        Asked::Misspelt(misspelt) => {
            let teams = CommandStyle::MicrosoftTeams;
            let answer = teams.misspelling_answer(&misspelt, product_name);
            place.answer(&answer, &[]).await;
        }
        _ => {
            if let Err(nobody) = act(state, message, &mut place, asked).await {
                refuse(state, message, &place, asked, nobody).await;
            }
        }
    }
}

/// Does what was asked, as the member who asked it, in the project it is for.
async fn act(
    state: &NotificationRouterState,
    message: &TeamsMessage,
    place: &mut TeamsPlace<'_>,
    asked: Asked<'_>,
) -> Result<(), NoMember> {
    let refuse = |why: &str| Err(NoMember::from(ChatRefusal::Said(why.to_owned())));
    if message.tenant_id().is_empty() {
        return refuse(NO_ORGANIZATION);
    }
    if message.projects.clone()?.is_empty() {
        return refuse(NO_PROJECT);
    }
    if let (Some(product), Some(products)) = (asked.product(), &state.server_products) {
        if let Err(off) = products.assert_product_is_on(product).await {
            return refuse(&off.to_string());
        }
    }
    if message.text_at("/from/aadObjectId").is_none() {
        return refuse(&match asked.does() {
            Some(does) => format!(
                "Sorry, I couldn't tell who sent this message, so I can't {does}. Please try again."
            ),
            None => "Sorry, I couldn't identify you. Please try again later.".to_owned(),
        });
    }
    let Some((pool, _)) = database_of(state) else {
        return Ok(());
    };
    let (member, chosen_project) = match asked {
        Asked::Home | Asked::RefreshHome | Asked::SwitchHome(_) => {
            return home::answer(state, pool, message, place, asked).await;
        }
        Asked::Question(_) => member_asking(state, pool, message).await?,
        _ => (member_of(state, pool, message).await?, None),
    };
    place.project_id = Some(member.project_id);
    let Some(reader) = chat_reader_of(state, &member) else {
        return Ok(());
    };
    match asked {
        Asked::Command(ChatCommand::Incident, typed) => {
            show_or_declare_incident(&reader, message, place, typed).await?;
        }
        Asked::DeclareIncident => create::open_incident(&reader, message, place, "").await?,
        Asked::Command(ChatCommand::Maintenance, title) => {
            let title = one_line_title(title);
            create::open_maintenance(&reader, message, place, &title).await?;
        }
        Asked::Command(ChatCommand::Page, _) => {
            page::run_command(state, message, &member, place).await?;
        }
        Asked::Sent(Form::Incident, sent) => create::submit_incident(&reader, place, sent).await?,
        Asked::Sent(Form::Maintenance, sent) => {
            create::submit_maintenance(&reader, message, place, sent).await?;
        }
        Asked::Sent(Form::Page, sent) => {
            page::submit_form(state, message, &member, place, sent).await?;
        }
        Asked::Command(ChatCommand::OnCall, _) => {
            let answer = reader.on_call_now().await;
            let answer = answer.map_err(|error| unread("who is on call", &error))?;
            place.answer(&answer, &[]).await;
        }
        Asked::List(kind) => {
            let what = match kind {
                OpenKind::Incidents => "the open incidents",
                OpenKind::Alerts => "the open alerts",
                OpenKind::UpcomingMaintenance => "the scheduled maintenance coming up",
                OpenKind::OngoingMaintenance => "the maintenance in progress",
            };
            let answer = reader.open_records_answer(kind).await;
            let answer = answer.map_err(|error| unread(what, &error))?;
            place.answer(&answer, &[]).await;
        }
        Asked::Question(question) => {
            let asked = questions::Question {
                member: member.clone(),
                typed: question.to_owned(),
                chosen_project,
            };
            questions::answer_question(state, message, place, asked).await;
        }
        Asked::Command(ChatCommand::Ask | ChatCommand::Help, _)
        | Asked::Home
        | Asked::RefreshHome
        | Asked::SwitchHome(_)
        | Asked::Misspelt(_) => {}
    }
    Ok(())
}

/// `incident`: the one its number names or whose channel it is typed in, or the form that
/// declares one.
async fn show_or_declare_incident(
    reader: &ChatReader<'_>,
    message: &TeamsMessage,
    place: &TeamsPlace<'_>,
    typed: &str,
) -> Result<(), ChatRefusal> {
    let channel_id = message.text_at("/channelData/channel/id");
    let asked = reader.asked_incident(
        typed,
        channel_id.unwrap_or_default(),
        CommandStyle::MicrosoftTeams,
    );
    match asked
        .await
        .map_err(|error| unread("this incident", &error))?
    {
        AskedIncident::Card(incident) => {
            let card = teams_card_of(&incident.blocks);
            place.show(&card, Some(&incident.text)).await;
        }
        AskedIncident::NotFound(answer) => {
            place.answer(&answer, &[]).await;
        }
        AskedIncident::Form(title) => {
            create::open_incident(reader, message, place, &title).await?;
        }
    }
    Ok(())
}

fn unread(what: &str, error: &DbError) -> ChatRefusal {
    tracing::error!(%error, "Could not read {what} for a command in Microsoft Teams.");
    ChatRefusal::Unavailable(format!(
        "Sorry, I couldn't read {what} just now. Please try again in a minute."
    ))
}

/// Tells why not, or asks which project it is for. Somebody not connected who asks one question
/// after another is asked to connect once in a conversation, as long as that button works; a
/// command is answered every time.
async fn refuse(
    state: &NotificationRouterState,
    message: &TeamsMessage,
    place: &TeamsPlace<'_>,
    asked: Asked<'_>,
    nobody: NoMember,
) {
    let is_told_once = matches!(asked, Asked::Question(_))
        && matches!(
            nobody,
            NoMember::ConnectedInNone | NoMember::Refused(ChatRefusal::NotConnected, _)
        );
    if !is_told_once {
        tell(state, message, place, asked, nobody).await;
        return;
    }
    // Node's key of the same (`WorkspaceConnectPromptOnce`).
    let person = json!([
        "MicrosoftTeams",
        message.tenant_id(),
        message.conversation_id(),
        message.sender_id()
    ]);
    let person = sha256_hex(person.to_string().as_bytes());
    let key = format!("workspace-connect-prompt-{person}");
    let (seen, cache) = (&state.seen_teams_messages, state.cache.as_deref());
    if seen.is_first(cache, &key, ASKED_TO_CONNECT_FOR).await
        && !tell(state, message, place, asked, nobody).await
    {
        seen.forget(cache, &key).await;
    }
}

/// Tells whoever sent `message` why nothing was done, or what comes first; whether they were.
async fn tell(
    state: &NotificationRouterState,
    message: &TeamsMessage,
    place: &TeamsPlace<'_>,
    asked: Asked<'_>,
    nobody: NoMember,
) -> bool {
    let (teams, product_name) = (WorkspaceType::MicrosoftTeams, product_name_of(state));
    let answer = match nobody {
        NoMember::Refused(refusal, project_id) => {
            let press = asked.press(product_name);
            return place.refuse(&refusal, &press, project_id).await;
        }
        NoMember::ConnectedInNone => connect_in_one_first(teams, product_name),
        NoMember::InSeveral(projects) => {
            // What an older card's form holds is of one project, which the card does not name.
            let is_form = matches!(asked, Asked::Sent(..));
            if !is_form && ask(state, message, place, &projects).await {
                return true;
            }
            ask_in_its_channel(teams, product_name)
        }
    };
    place.answer(&answer, &[]).await
}

/// The help: what the app is for, the commands, and the way forward. Microsoft's store wants all
/// three, also in an organization that is not connected yet.
fn help(product_name: &str, bot_name: &str, is_connected: bool) -> ChatAnswer {
    let product = MarkdownArg::Text(product_name);
    let bot_name = if bot_name.is_empty() {
        product_name
    } else {
        bot_name
    };
    let mut lines = vec![
        FeedMarkdown::template(
            &["**", "** is an observability and incident management platform. In Microsoft Teams, I post your project's incidents, alerts and scheduled maintenance to the channels and chats you pick, and your team acts on them right here."],
            &[product],
        ),
        MarkdownText::default(),
        FeedMarkdown::template(
            &["👋 **Here's what I can do.** In a channel or a group chat, mention @", " first."],
            &[MarkdownArg::Text(bot_name)],
        ),
    ];
    lines.extend(CommandStyle::MicrosoftTeams.command_lines(&LISTS_IN_HELP, product_name));
    lines.extend([
        MarkdownText::default(),
        FeedMarkdown::template(
            &["For example: \"incident Checkout is down\". Anything else you type is a question for ", " AI too, such as \"which monitors are down right now?\""],
            &[product],
        ),
        MarkdownText::default(),
        if is_connected {
            FeedMarkdown::template(
                &["The first time you use a command, I ask you to connect your Microsoft Teams account to ", ", so that I act as you, with your permissions."],
                &[product],
            )
        } else {
            FeedMarkdown::template(
                &["**To get started,** a Project Admin connects your organization in ", ", under **Project Settings → Workspace → Microsoft Teams**. Then everyone connects their own Microsoft Teams account the first time they use a command."],
                &[product],
            )
        },
    ]);
    let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    ChatAnswer {
        markdown: FeedMarkdown::join(&lines, "\n").into_string(),
        text: format!("Here's what I can do: {}", ChatCommand::names()),
    }
}

/// Where to go next, on this server: how to connect and where to sign up, or else what the
/// commands do, and the product.
async fn help_links(state: &NotificationRouterState, is_connected: bool) -> Vec<CardLink> {
    let Some(base) = base_url_of(state) else {
        return Vec::new();
    };
    if is_connected {
        let commands = format!("{base}/{GUIDE}#talking-to-the-oneuptime-bot");
        return vec![
            CardLink::new("Learn more", &commands),
            CardLink::new(
                &format!("Open {}", product_name_of(state)),
                &format!("{base}/dashboard"),
            ),
        ];
    }
    let connect = format!("{base}/{GUIDE}#connect-microsoft-teams");
    let mut links = vec![CardLink::new("Get started", &connect)];
    if let Some((pool, _)) = database_of(state) {
        let takes_nobody: Result<Option<bool>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT COALESCE("disableSignup", FALSE) FROM "GlobalConfig"
               WHERE "deletedAt" IS NULL LIMIT 1"#,
        )
        .fetch_optional(pool)
        .await;
        if takes_nobody.is_ok_and(|takes_nobody| takes_nobody != Some(true)) {
            links.push(CardLink::new(
                "Sign up",
                &format!("{base}/accounts/register"),
            ));
        }
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_what_is_typed_exactly() {
        for (typed, kind) in [
            ("show active incidents", OpenKind::Incidents),
            (" Active Alerts ", OpenKind::Alerts),
            ("SHOW scheduled maintenance", OpenKind::UpcomingMaintenance),
            ("ongoing maintenance", OpenKind::OngoingMaintenance),
        ] {
            assert_eq!(Asked::read(typed), Asked::List(kind), "{typed}");
        }
        for typed in [
            "show active incidents in eu-west-1",
            "active incidents?",
            "show",
        ] {
            assert_eq!(Asked::read(typed), Asked::Question(typed));
        }
        assert_eq!(Asked::read(" Home?"), Asked::Home);
    }

    /// The titles of the app's manifest: Microsoft Teams types the one somebody picks.
    #[test]
    fn every_command_microsoft_teams_offers_is_understood() {
        for (title, asked) in [
            ("incident", Asked::Command(ChatCommand::Incident, "")),
            ("maintenance", Asked::Command(ChatCommand::Maintenance, "")),
            ("oncall", Asked::Command(ChatCommand::OnCall, "")),
            ("page", Asked::Command(ChatCommand::Page, "")),
            // Without a question it says how to ask one.
            ("ask", Asked::Command(ChatCommand::Help, "")),
            ("show active incidents", Asked::List(OpenKind::Incidents)),
            ("show active alerts", Asked::List(OpenKind::Alerts)),
            (
                "show scheduled maintenance",
                Asked::List(OpenKind::UpcomingMaintenance),
            ),
            (
                "show ongoing maintenance",
                Asked::List(OpenKind::OngoingMaintenance),
            ),
            ("help", Asked::Command(ChatCommand::Help, "")),
        ] {
            assert_eq!(Asked::read(title), asked, "{title}");
        }
    }

    #[test]
    fn what_starts_with_ask_is_a_question() {
        assert_eq!(
            Asked::read("ask  Is checkout down?"),
            Asked::Question("Is checkout down?")
        );
        for (typed, command, rest) in [
            ("", ChatCommand::Help, ""),
            ("ask", ChatCommand::Help, ""),
            (
                "page @Ada checkout is down",
                ChatCommand::Page,
                "@Ada checkout is down",
            ),
            ("on call?", ChatCommand::OnCall, ""),
            ("Incident INC-42", ChatCommand::Incident, "INC-42"),
        ] {
            assert_eq!(Asked::read(typed), Asked::Command(command, rest), "{typed}");
        }
        assert!(matches!(Asked::read("onclal"), Asked::Misspelt(_)));
    }

    #[test]
    fn the_help_says_how_to_start_or_whose_permissions_count() {
        let lines = |help: ChatAnswer| -> Vec<String> {
            help.markdown.lines().map(str::to_owned).collect()
        };
        let connected = lines(help("Acme Ops", "OneUptime", true));
        assert_eq!(
            connected.first().map(String::as_str),
            Some("**Acme Ops** is an observability and incident management platform. In Microsoft Teams, I post your project's incidents, alerts and scheduled maintenance to the channels and chats you pick, and your team acts on them right here.")
        );
        for line in [
            "👋 **Here's what I can do.** In a channel or a group chat, mention @OneUptime first.",
            "- **page [who] [message]**: page a person, a team or whoever is on call",
            "- **show active incidents**, **show active alerts**: list what is open right now",
            "For example: \"incident Checkout is down\". Anything else you type is a question for Acme Ops AI too, such as \"which monitors are down right now?\"",
            "The first time you use a command, I ask you to connect your Microsoft Teams account to Acme Ops, so that I act as you, with your permissions.",
        ] {
            assert!(connected.iter().any(|said| said == line), "{line} {connected:#?}");
        }
        let help = help("Acme Ops", "", false);
        assert_eq!(
            help.text,
            "Here's what I can do: incident, maintenance, oncall, page, ask, help"
        );
        let started = lines(help);
        assert_eq!(
            started.last().map(String::as_str),
            Some("**To get started,** a Project Admin connects your organization in Acme Ops, under **Project Settings → Workspace → Microsoft Teams**. Then everyone connects their own Microsoft Teams account the first time they use a command.")
        );
        assert!(started
            .iter()
            .any(|said| said.ends_with("mention @Acme Ops first.")));
    }
}
