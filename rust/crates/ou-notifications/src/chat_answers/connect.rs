//! What asks somebody to connect their chat account, and what they are told where they pressed
//! once it is connected.

use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};

use super::ChatAnswer;
use crate::connect_requests::{
    ConnectLink, ConnectPress, WorkspaceConnectRequestAgain, WorkspaceConnectRequestAgainKind,
    WorkspacePendingActionKind,
};
use crate::workspace_ask_to_connect::CONNECT_ACTION_ID;
use crate::workspace_bot_posts::PostBlock;
use crate::workspace_refusal::workspace_display_name;

/// What to press or type again: "press **Add Note** again".
#[derive(Debug, Clone, Copy)]
struct AgainWords<'a> {
    before: &'static str,
    label: Option<&'a str>,
    after: &'static str,
}

impl<'a> AgainWords<'a> {
    fn of(again: Option<&'a WorkspaceConnectRequestAgain>, workspace: WorkspaceType) -> Self {
        use WorkspaceConnectRequestAgainKind as Kind;
        let is_typed = workspace == WorkspaceType::MicrosoftTeams;
        let label = again.and_then(|again| again.label.as_deref());
        let (before, after, without_label) = match again.map(|again| again.kind) {
            Some(Kind::Question) => {
                return Self {
                    before: "ask your question again",
                    label: None,
                    after: "",
                }
            }
            Some(Kind::Command) if is_typed => ("type ", " again", "type the command again"),
            Some(Kind::Command) => ("run ", " again", "run the command again"),
            Some(Kind::MenuItem) => (
                "choose ",
                " from the menu again",
                "choose it from the menu again",
            ),
            Some(Kind::Button) | None => ("press ", " again", "press the button again"),
        };
        match label {
            Some(_) => Self {
                before,
                label,
                after,
            },
            None => Self {
                before: without_label,
                label: None,
                after: "",
            },
        }
    }

    fn markdown(self) -> MarkdownText {
        match self.label {
            Some(label) => FeedMarkdown::template(
                &[&format!("{}**", self.before), &format!("**{}", self.after)],
                &[MarkdownArg::Text(label)],
            ),
            None => FeedMarkdown::template(&[self.before], &[]),
        }
    }

    fn text(self) -> String {
        format!(
            "{}{}{}",
            self.before,
            self.label.unwrap_or_default(),
            self.after
        )
    }
}

/// What OneUptime does for them, as the prompt promises it.
const fn promise(kind: WorkspacePendingActionKind) -> &'static str {
    use WorkspacePendingActionKind as Kind;
    match kind {
        Kind::Acknowledge => "acknowledges it",
        Kind::Resolve => "resolves it",
        Kind::MarkAsOngoing => "marks it as ongoing",
        Kind::MarkAsComplete => "marks it as complete",
        Kind::SavePrivateNote | Kind::SavePublicNote => "saves it",
        Kind::ApprovePublicNote => "approves it",
    }
}

/// What the button that connects an account says.
pub(crate) fn connect_button_title(workspace: WorkspaceType) -> String {
    format!("Connect {} account", workspace_display_name(workspace))
}

/// The button that connects somebody's account: a link to their settings.
pub(crate) fn connect_button(workspace: WorkspaceType, url: &str) -> PostBlock {
    PostBlock::LinkButton {
        title: connect_button_title(workspace),
        action_id: CONNECT_ACTION_ID.to_owned(),
        url: url.to_owned(),
    }
}

/// Asks somebody to connect their account for what they pressed (`getConnectPrompt`):
///
/// > 🔗 **Connect your Slack account to acknowledge this incident.** It takes one click, and
/// > OneUptime acknowledges it for you as soon as you're connected.
///
/// `project_name` is given in a workspace connected to more than one project: an account is
/// connected in each of them on its own.
pub(crate) fn connect_prompt(
    workspace: WorkspaceType,
    press: &ConnectPress,
    link: &ConnectLink,
    product_name: &str,
    project_name: Option<&str>,
) -> ChatAnswer {
    let chat = workspace_display_name(workspace);
    let purpose = press.purpose.as_str();
    let project_name = project_name.map(str::trim).filter(|name| !name.is_empty());
    let (ask, text) = match project_name {
        Some(project) => (
            FeedMarkdown::template(
                &["🔗 **Connect your ", " account in ", " to ", ".**"],
                &[
                    MarkdownArg::Text(chat),
                    MarkdownArg::Text(project),
                    MarkdownArg::Text(purpose),
                ],
            ),
            format!("Connect your {chat} account in {project} to {purpose}"),
        ),
        None => (
            FeedMarkdown::template(
                &["🔗 **Connect your ", " account to ", ".**"],
                &[MarkdownArg::Text(chat), MarkdownArg::Text(purpose)],
            ),
            format!("Connect your {chat} account to {purpose}"),
        ),
    };
    let again = AgainWords::of(press.again.as_ref(), workspace).markdown();
    let once_connected = FeedMarkdown::template(
        &["Once you're connected, ", "."],
        &[MarkdownArg::Markdown(&again)],
    );
    let next = match link {
        ConnectLink::OneClick(_) => match (&press.pending_action, &press.again) {
            (Some(action), _) => FeedMarkdown::template(
                &[
                    "It takes one click, and ",
                    " ",
                    " for you as soon as you're connected.",
                ],
                &[
                    MarkdownArg::Text(product_name),
                    MarkdownArg::Text(promise(action.kind)),
                ],
            ),
            (None, Some(_)) => FeedMarkdown::template(
                &["It takes one click. Then ", "."],
                &[MarkdownArg::Markdown(&again)],
            ),
            (None, None) => FeedMarkdown::template(&["It takes one click."], &[]),
        },
        ConnectLink::SettingsPage(_) => once_connected,
        ConnectLink::None => FeedMarkdown::template(
            &[
                "In ",
                ", go to **User Settings → Workspace → ",
                "** and press **Connect my account with ",
                "**. ",
                "",
            ],
            &[
                MarkdownArg::Text(product_name),
                MarkdownArg::Text(chat),
                MarkdownArg::Text(chat),
                MarkdownArg::Markdown(&once_connected),
            ],
        ),
    };
    ChatAnswer {
        markdown: FeedMarkdown::template(
            &["", " ", ""],
            &[MarkdownArg::Markdown(&ask), MarkdownArg::Markdown(&next)],
        )
        .into_string(),
        text,
    }
}

/// What somebody is told where they pressed once their account is connected
/// (`getConnectedAnswer`): what came of the press, or what to press again.
pub fn connected(
    workspace: WorkspaceType,
    product_name: &str,
    outcome: Option<&ChatAnswer>,
    again: Option<&WorkspaceConnectRequestAgain>,
) -> ChatAnswer {
    let chat = workspace_display_name(workspace);
    let connected = FeedMarkdown::template(
        &["✅ **Your ", " account is connected to ", ".**"],
        &[MarkdownArg::Text(chat), MarkdownArg::Text(product_name)],
    );
    let connected_text = format!("Your {chat} account is connected to {product_name}");
    if let Some(outcome) = outcome {
        // One check mark is enough.
        let markdown = outcome.markdown.strip_prefix("✅ ");
        let markdown = FeedMarkdown::as_markdown(markdown.unwrap_or(&outcome.markdown));
        return ChatAnswer {
            markdown: FeedMarkdown::template(
                &["", " ", ""],
                &[
                    MarkdownArg::Markdown(&connected),
                    MarkdownArg::Markdown(&markdown),
                ],
            )
            .into_string(),
            text: format!("{connected_text}. {}", outcome.text),
        };
    }
    if again.is_some() {
        let words = AgainWords::of(again, workspace);
        return ChatAnswer {
            markdown: FeedMarkdown::template(
                &["", " Now ", "."],
                &[
                    MarkdownArg::Markdown(&connected),
                    MarkdownArg::Markdown(&words.markdown()),
                ],
            )
            .into_string(),
            text: format!("{connected_text}. Now {}.", words.text()),
        };
    }
    ChatAnswer {
        markdown: connected.into_string(),
        text: connected_text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect_requests::WorkspacePendingAction;

    const TEAMS: WorkspaceType = WorkspaceType::MicrosoftTeams;

    fn page() -> ConnectPress {
        ConnectPress::to("page someone").again(WorkspaceConnectRequestAgainKind::Command, "page")
    }

    fn acknowledge() -> ConnectPress {
        ConnectPress {
            pending_action: Some(WorkspacePendingAction {
                kind: WorkspacePendingActionKind::Acknowledge,
                event_type: "Incident".to_owned(),
                event_id: "0b2f4f0a-9d7e-4c57-8a5b-0a6a5f1a2c01".to_owned(),
                message: None,
                public_note_approval: None,
            }),
            ..ConnectPress::to("acknowledge this incident")
        }
    }

    fn one_click() -> ConnectLink {
        ConnectLink::OneClick("https://oneuptime.example.com".to_owned())
    }

    #[test]
    fn somebody_not_connected_is_told_what_happens_once_they_are() {
        for (workspace, press, link, project, expected) in [
            (
                WorkspaceType::Slack,
                acknowledge(),
                one_click(),
                None,
                "🔗 **Connect your Slack account to acknowledge this incident.** It takes one click, and OneUptime acknowledges it for you as soon as you're connected.",
            ),
            (
                TEAMS,
                page(),
                one_click(),
                None,
                "🔗 **Connect your Microsoft Teams account to page someone.** It takes one click. Then type **page** again.",
            ),
            (
                TEAMS,
                ConnectPress::to("see the open incidents"),
                one_click(),
                Some("Shop"),
                "🔗 **Connect your Microsoft Teams account in Shop to see the open incidents.** It takes one click.",
            ),
            (
                WorkspaceType::Slack,
                page(),
                ConnectLink::SettingsPage(String::new()),
                None,
                "🔗 **Connect your Slack account to page someone.** Once you're connected, run **page** again.",
            ),
            (
                TEAMS,
                acknowledge(),
                ConnectLink::None,
                None,
                "🔗 **Connect your Microsoft Teams account to acknowledge this incident.** In OneUptime, go to **User Settings → Workspace → Microsoft Teams** and press **Connect my account with Microsoft Teams**. Once you're connected, press the button again.",
            ),
        ] {
            let prompt = connect_prompt(workspace, &press, &link, "OneUptime", project);
            assert_eq!(prompt.markdown, expected);
        }
        let prompt = connect_prompt(TEAMS, &page(), &one_click(), "OneUptime", Some("Shop"));
        assert_eq!(
            prompt.text,
            "Connect your Microsoft Teams account in Shop to page someone"
        );
    }

    #[test]
    fn somebody_just_connected_is_told_what_came_of_their_press() {
        let done = ChatAnswer {
            markdown: "✅ You acknowledged **Incident INC-2**.".to_owned(),
            text: "You acknowledged Incident INC-2".to_owned(),
        };
        let told = connected(TEAMS, "OneUptime", Some(&done), None);
        assert_eq!(
            told.markdown,
            "✅ **Your Microsoft Teams account is connected to OneUptime.** You acknowledged **Incident INC-2**."
        );
        assert_eq!(
            told.text,
            "Your Microsoft Teams account is connected to OneUptime. You acknowledged Incident INC-2"
        );

        let again = |kind, label: Option<&str>| WorkspaceConnectRequestAgain {
            kind,
            label: label.map(str::to_owned),
        };
        use WorkspaceConnectRequestAgainKind as Kind;
        for (again, markdown, text) in [
            (
                again(Kind::Button, Some("Add Note")),
                "press **Add Note** again",
                "press Add Note again",
            ),
            (
                again(Kind::MenuItem, Some("Change Severity")),
                "choose **Change Severity** from the menu again",
                "choose Change Severity from the menu again",
            ),
            (
                again(Kind::Question, None),
                "ask your question again",
                "ask your question again",
            ),
            (
                again(Kind::Command, None),
                "type the command again",
                "type the command again",
            ),
        ] {
            let told = connected(TEAMS, "OneUptime", None, Some(&again));
            assert_eq!(
                told.markdown,
                format!("✅ **Your Microsoft Teams account is connected to OneUptime.** Now {markdown}.")
            );
            assert_eq!(
                told.text,
                format!("Your Microsoft Teams account is connected to OneUptime. Now {text}.")
            );
        }
        assert_eq!(
            connected(TEAMS, "OneUptime", None, None).markdown,
            "✅ **Your Microsoft Teams account is connected to OneUptime.**"
        );
    }
}
