//! The commands of the chats: `/oneuptime incident Checkout is down` in Slack, and the same words
//! typed to the bot in Microsoft Teams (Node's `WorkspaceCommands`). Both read them here and list
//! them from here, so the two cannot drift apart.
//!
//! - A command is the first word, or words ("create incident"), in any case. What follows it is
//!   kept as typed: a form's title, a question.
//! - A command that takes nothing after it is one only alone: "help me find slow queries" is a
//!   question.
//! - Text that starts with no command is a question for OneUptime AI.
//! - A first word that looks like a command misspelt ("incidnet") is answered with the command,
//!   and not sent to AI.

use std::iter;

use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{cut_to_length, FeedMarkdown, MarkdownArg, MarkdownText};

use crate::chat_answers::ChatAnswer;

/// The command OneUptime runs with in Slack, unless a workspace gave it another name.
pub(crate) const SLACK_COMMAND: &str = "/oneuptime";

/// Marks a command may be typed with: "help?", "incident:".
const MARKS: [char; 5] = [':', ',', '.', '!', '?'];

/// How much of what followed a misspelt command its answer repeats.
const MAX_REPEATED_LENGTH: usize = 100;

/// A command every chat has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChatCommand {
    Incident,
    Maintenance,
    OnCall,
    Page,
    Ask,
    Help,
}

/// What a chat sent, read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommandInput<'a> {
    /// A command, and what follows it.
    Command(ChatCommand, &'a str),
    Question(&'a str),
    Misspelt(Misspelling<'a>),
}

/// A first word that looks like a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Misspelling<'a> {
    word: &'a str,
    command: ChatCommand,
    /// What follows the word.
    rest: &'a str,
}

impl ChatCommand {
    /// In the order the help lists them.
    const ALL: [Self; 6] = [
        Self::Incident,
        Self::Maintenance,
        Self::OnCall,
        Self::Page,
        Self::Ask,
        Self::Help,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Maintenance => "maintenance",
            Self::OnCall => "oncall",
            Self::Page => "page",
            Self::Ask => "ask",
            Self::Help => "help",
        }
    }

    /// Other ways to type it.
    fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::Incident => &["create incident"],
            Self::Maintenance => &["create maintenance"],
            Self::OnCall => &["on-call", "on call"],
            Self::Page | Self::Ask => &[],
            Self::Help => &["?"],
        }
    }

    /// What may follow it, as the help names it.
    fn arguments(self) -> &'static [&'static str] {
        match self {
            Self::Incident => &["title or number"],
            Self::Maintenance => &["title"],
            Self::Page => &["who", "message"],
            Self::Ask => &["question"],
            Self::OnCall | Self::Help => &[],
        }
    }

    /// What it does.
    fn summary(self, product_name: &str) -> String {
        match self {
            Self::Incident => "declare an incident, or act on one by its number".to_owned(),
            Self::Maintenance => "schedule maintenance".to_owned(),
            Self::OnCall => "see who is on call right now".to_owned(),
            Self::Page => "page a person, a team or whoever is on call".to_owned(),
            Self::Ask => format!(
                "ask {product_name} AI about your logs, traces, metrics, incidents and monitors"
            ),
            Self::Help => "list every command".to_owned(),
        }
    }

    /// Every command's name, for a notification of the help.
    pub(crate) fn names() -> String {
        Self::ALL.map(Self::name).join(", ")
    }
}

/// Reads what a chat sent: the text after `/oneuptime`, or a message to the bot.
pub(crate) fn parse(input: &str) -> CommandInput<'_> {
    let text = input.trim();
    if text.is_empty() {
        return CommandInput::Command(ChatCommand::Help, "");
    }
    for command in ChatCommand::ALL {
        for spelling in iter::once(command.name()).chain(command.aliases().iter().copied()) {
            let Some(rest) = rest_after(text, spelling) else {
                continue;
            };
            return match command {
                // Nothing is asked.
                ChatCommand::Ask if rest.is_empty() => CommandInput::Command(ChatCommand::Help, ""),
                _ if command.arguments().is_empty() && !rest.is_empty() => continue,
                _ => CommandInput::Command(command, rest),
            };
        }
    }
    misspelling(text).map_or(CommandInput::Question(text), CommandInput::Misspelt)
}

/// A title as a form takes it: on one line.
pub(crate) fn one_line_title(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The first word, and what follows it.
fn first_word(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    match text.split_once(char::is_whitespace) {
        Some((word, rest)) => (word, rest.trim()),
        None => (text, ""),
    }
}

/// What follows `spelling` at the start of the text. Its last word may carry marks.
fn rest_after<'a>(text: &'a str, spelling: &str) -> Option<&'a str> {
    let (before, last) = match spelling.split_once(' ') {
        Some((before, last)) => (Some(before), last),
        None => (None, spelling),
    };
    let mut rest = text;
    if let Some(before) = before {
        let (word, after) = first_word(rest);
        if word.to_lowercase() != before {
            return None;
        }
        rest = after;
    }
    let (word, after) = first_word(rest);
    let word = word.to_lowercase();
    (word == last || word.trim_end_matches(MARKS) == last).then_some(after)
}

/// A first word that looks like a command misspelt. Only long names are looked for: short ones
/// (help, ask) are too close to the words a question starts with ("helm", "ack").
fn misspelling(text: &str) -> Option<Misspelling<'_>> {
    const SHORTEST: usize = 4;
    const LIMITS: [(ChatCommand, usize); 3] = [
        (ChatCommand::Incident, 2),
        (ChatCommand::Maintenance, 2),
        (ChatCommand::OnCall, 1),
    ];
    let (word, rest) = first_word(text);
    // A word of a sentence: "incident's root cause?"
    if word.contains(['\'', '\u{2019}']) {
        return None;
    }
    let word = word.trim_end_matches(MARKS);
    let lower = word.to_lowercase();
    let typed: Vec<char> = lower.chars().collect();
    if typed.len() < SHORTEST {
        return None;
    }
    let (command, _) = LIMITS.into_iter().find(|(command, limit)| {
        let name: Vec<char> = command.name().chars().collect();
        // "oncall", "on-call" and "incidents" are words of a question.
        let is_word = iter::once(command.name())
            .chain(command.aliases().iter().copied())
            .filter_map(|spelling| lower.strip_prefix(spelling))
            .any(|after| after.is_empty() || after == "s");
        // A word is as long as somebody makes it, so its length is looked at first.
        !is_word
            && typed.len().abs_diff(name.len()) <= *limit
            && edit_distance(&typed, &name) <= *limit
    })?;
    Some(Misspelling {
        word,
        command,
        rest,
    })
}

/// How many letters must change to turn one word into the other: one added, removed or replaced,
/// or two neighbours swapped.
fn edit_distance(a: &[char], b: &[char]) -> usize {
    let mut rows = vec![(0..=b.len()).collect::<Vec<_>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let replaced = rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut distance = replaced.min(rows[i - 1][j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                distance = distance.min(rows[i - 2][j - 2] + 1);
            }
            row.push(distance);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

/// How a chat writes its commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommandStyle<'a> {
    /// As code, after the command the workspace runs OneUptime with: "/oneuptime".
    Slack(&'a str),
    /// As typed to the bot, in bold: a card shows no code.
    MicrosoftTeams,
}

/// Commands only one chat has: how each is typed, and what they do.
pub(crate) type ExtraCommands = (&'static [&'static str], &'static str);

impl CommandStyle<'_> {
    pub(crate) fn workspace_type(self) -> WorkspaceType {
        match self {
            Self::Slack(_) => WorkspaceType::Slack,
            Self::MicrosoftTeams => WorkspaceType::MicrosoftTeams,
        }
    }

    /// How a command is typed: "/oneuptime incident", "incident".
    pub(crate) fn usage(self, words: &str) -> String {
        match self {
            Self::Slack(command) => format!("{command} {words}"),
            Self::MicrosoftTeams => words.to_owned(),
        }
    }

    /// Something to type.
    pub(crate) fn typed(self, text: &str) -> MarkdownText {
        match self {
            Self::Slack(_) => FeedMarkdown::code(text),
            Self::MicrosoftTeams => FeedMarkdown::builder()
                .lit("**")
                .text(text)
                .lit("**")
                .build(),
        }
    }

    /// A command with what may follow it. The brackets are the help's own, so a card needs none
    /// of them escaped.
    fn typed_with_arguments(self, command: ChatCommand) -> MarkdownText {
        let usage = self.usage(command.name());
        let arguments = command.arguments();
        if arguments.is_empty() {
            return self.typed(&usage);
        }
        let arguments = arguments
            .iter()
            .map(|argument| format!("[{argument}]"))
            .collect::<Vec<_>>()
            .join(" ");
        match self {
            Self::Slack(_) => FeedMarkdown::code(&format!("{usage} {arguments}")),
            Self::MicrosoftTeams => FeedMarkdown::builder()
                .lit("**")
                .text(&usage)
                .lit(" ")
                .markdown(&FeedMarkdown::as_markdown(&arguments))
                .lit("**")
                .build(),
        }
    }

    /// The help's list: each command and what it does, the chat's own before "help".
    pub(crate) fn command_lines(
        self,
        extra: &[ExtraCommands],
        product_name: &str,
    ) -> Vec<MarkdownText> {
        let line = |typed: &MarkdownText, summary: &str| {
            FeedMarkdown::builder()
                .lit("- ")
                .markdown(typed)
                .lit(": ")
                .text(summary)
                .build()
        };
        let mut lines = Vec::new();
        for command in ChatCommand::ALL {
            if command == ChatCommand::Help {
                for (usages, summary) in extra {
                    let usages: Vec<MarkdownText> =
                        usages.iter().map(|usage| self.typed(usage)).collect();
                    let usages: Vec<MarkdownArg<'_>> =
                        usages.iter().map(MarkdownArg::Markdown).collect();
                    lines.push(line(&FeedMarkdown::join(&usages, ", "), summary));
                }
            }
            let typed = self.typed_with_arguments(command);
            lines.push(line(&typed, &command.summary(product_name)));
        }
        lines
    }

    /// What a misspelt command is answered with: the command it looks like, with what followed
    /// it, to type again, and how to ask AI, for a question that only starts like a command.
    pub(crate) fn misspelling_answer(
        self,
        misspelt: &Misspelling<'_>,
        product_name: &str,
    ) -> ChatAnswer {
        let mut meant = misspelt.command.name().to_owned();
        let rest = one_line_title(misspelt.rest);
        if !misspelt.command.arguments().is_empty() && !rest.is_empty() {
            let kept = cut_to_length(&rest, MAX_REPEATED_LENGTH);
            meant.push(' ');
            meant.push_str(kept.trim_end());
            if kept.len() < rest.len() {
                meant.push('…');
            }
        }
        let typed = self.usage(misspelt.word);
        let meant = self.usage(&meant);
        let markdown = FeedMarkdown::builder()
            .lit("🤔 ")
            .markdown(&self.typed(&typed))
            .lit(" is not a command. Did you mean ")
            .markdown(&self.typed(&meant))
            .lit("? To ask ")
            .text(product_name)
            .lit(" AI instead, start with ")
            .markdown(&self.typed(&self.usage(ChatCommand::Ask.name())))
            .lit(".")
            .build();
        ChatAnswer {
            markdown: markdown.into_string(),
            text: format!("{typed} is not a command. Did you mean {meant}?"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_the_first_word_in_any_case() {
        use ChatCommand::{Ask, Help, Incident, Maintenance, OnCall, Page};
        for (text, command, rest) in [
            ("incident Checkout is down", Incident, "Checkout is down"),
            ("INCIDENT", Incident, ""),
            (
                "  incident    Checkout   is down  ",
                Incident,
                "Checkout   is down",
            ),
            (
                "incident\u{a0}Checkout is down",
                Incident,
                "Checkout is down",
            ),
            (
                "incident:: Checkout is down!!!",
                Incident,
                "Checkout is down!!!",
            ),
            ("Create   incident  Disk full", Incident, "Disk full"),
            (
                "maintenance, Database upgrade",
                Maintenance,
                "Database upgrade",
            ),
            ("create maintenance", Maintenance, ""),
            ("oncall?", OnCall, ""),
            ("ON-CALL", OnCall, ""),
            ("on\t\ncall?!", OnCall, ""),
            (
                "Page: @nawaz, @simon - db down",
                Page,
                "@nawaz, @simon - db down",
            ),
            ("page views this week?", Page, "views this week?"),
            ("ask page views this week?", Ask, "page views this week?"),
            ("ask, is checkout down?!", Ask, "is checkout down?!"),
            ("ask", Help, ""),
            ("Ask?", Help, ""),
            ("help...", Help, ""),
            (" ? ", Help, ""),
            ("", Help, ""),
            (" \n\t", Help, ""),
        ] {
            assert_eq!(parse(text), CommandInput::Command(command, rest), "{text}");
        }
    }

    #[test]
    fn anything_else_is_a_question_as_typed() {
        for text in [
            "which monitors are down?",
            "help me find slow queries",
            "help?? me",
            "oncall for the database team?",
            "on call this weekend?",
            "on-call this weekend?",
            "incidents today?",
            "maintenances this week",
            "oncalls",
            "show active incidents in eu-west-1",
            "create incidents",
            "create: incident Disk full",
            "create incident-report for yesterday",
            "??",
            "help;",
            "?help",
            // Too short, too long, or a word of a sentence.
            "helm upgrade failed",
            "ack INC-42",
            "pages the database",
            "incid",
            "incidentxyz",
            "oncalllx",
            "incident's root cause?",
            "incident\u{2019}s root cause?",
        ] {
            assert_eq!(parse(text), CommandInput::Question(text), "{text}");
        }
        let long = "!".repeat(400_000) + "x!";
        assert_eq!(parse(&long), CommandInput::Question(&long));
    }

    #[test]
    fn a_command_misspelt_is_answered_with_the_command() {
        for (text, word, command, rest) in [
            (
                "incidnet Checkout is down",
                "incidnet",
                ChatCommand::Incident,
                "Checkout is down",
            ),
            (
                "Incidnet: Checkout",
                "Incidnet",
                ChatCommand::Incident,
                "Checkout",
            ),
            ("indicent", "indicent", ChatCommand::Incident, ""),
            (
                "incide Checkout",
                "incide",
                ChatCommand::Incident,
                "Checkout",
            ),
            ("maintainance", "maintainance", ChatCommand::Maintenance, ""),
            (
                "maintenence window",
                "maintenence",
                ChatCommand::Maintenance,
                "window",
            ),
            ("onclal", "onclal", ChatCommand::OnCall, ""),
            ("oncalll", "oncalll", ChatCommand::OnCall, ""),
        ] {
            let misspelt = Misspelling {
                word,
                command,
                rest,
            };
            assert_eq!(parse(text), CommandInput::Misspelt(misspelt), "{text}");
        }

        let misspelt = Misspelling {
            word: "incidnet",
            command: ChatCommand::Incident,
            rest: "Checkout\n is *down*",
        };
        let teams = CommandStyle::MicrosoftTeams.misspelling_answer(&misspelt, "Acme Ops");
        assert_eq!(
            teams.markdown,
            r"🤔 **incidnet** is not a command. Did you mean **incident Checkout is \*down\***? To ask Acme Ops AI instead, start with **ask**."
        );
        assert_eq!(
            teams.text,
            "incidnet is not a command. Did you mean incident Checkout is *down*?"
        );
        let slack = CommandStyle::Slack("/irm").misspelling_answer(
            &Misspelling {
                word: "oncal",
                command: ChatCommand::OnCall,
                rest: "now",
            },
            "OneUptime",
        );
        assert_eq!(
            slack.markdown,
            "🤔 `/irm oncal` is not a command. Did you mean `/irm oncall`? To ask OneUptime AI instead, start with `/irm ask`."
        );
        let long = "a word ".repeat(40);
        let answer = CommandStyle::MicrosoftTeams.misspelling_answer(
            &Misspelling {
                word: "incidnet",
                command: ChatCommand::Incident,
                rest: &long,
            },
            "OneUptime",
        );
        assert!(answer.text.ends_with(" a…?"), "{}", answer.text);
    }

    #[test]
    fn a_swap_of_two_letters_is_one_change() {
        let distance = |a: &str, b: &str| {
            let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
            edit_distance(&a, &b)
        };
        for (a, b, changes) in [
            ("incident", "incident", 0),
            ("incidnet", "incident", 1),
            ("incidet", "incident", 1),
            ("inncident", "incident", 1),
            ("indicent", "incident", 2),
            ("maintainance", "maintenance", 2),
            ("", "abc", 3),
            ("abc", "", 3),
            ("status", "oncall", 6),
        ] {
            assert_eq!(distance(a, b), changes, "{a} {b}");
        }
    }

    #[test]
    fn the_list_of_commands_is_written_as_each_chat_types_them() {
        const LISTS: ExtraCommands = (
            &["show active incidents", "show active alerts"],
            "list what is open right now",
        );
        let lines = |style: CommandStyle<'_>, extra: &[ExtraCommands]| -> Vec<String> {
            style
                .command_lines(extra, "OneUptime")
                .into_iter()
                .map(MarkdownText::into_string)
                .collect()
        };
        assert_eq!(
            lines(CommandStyle::MicrosoftTeams, &[LISTS]),
            [
                "- **incident [title or number]**: declare an incident, or act on one by its number",
                "- **maintenance [title]**: schedule maintenance",
                "- **oncall**: see who is on call right now",
                "- **page [who] [message]**: page a person, a team or whoever is on call",
                "- **ask [question]**: ask OneUptime AI about your logs, traces, metrics, incidents and monitors",
                "- **show active incidents**, **show active alerts**: list what is open right now",
                "- **help**: list every command",
            ]
        );
        let slack = lines(CommandStyle::Slack("/oneuptime"), &[]);
        assert_eq!(
            slack.first().map(String::as_str),
            Some("- `/oneuptime incident [title or number]`: declare an incident, or act on one by its number")
        );
        assert_eq!(
            slack.last().map(String::as_str),
            Some("- `/oneuptime help`: list every command")
        );
        assert_eq!(
            ChatCommand::names(),
            "incident, maintenance, oncall, page, ask, help"
        );
    }
}
