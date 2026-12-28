//! `--help`, laid out as the Node CLI laid it out: commander 12.1's `Help` (its terms, its
//! descriptions with their defaults and choices, its `wrap`) with `HelpLayout.ts`'s
//! `formatHelpToFit` in place of `formatHelp`: the column of flags is as wide as most flags
//! need (at most 36 characters), and a longer one has a line of its own, its description on
//! the next. The root program's help lists its commands in groups, and counts the rest.

use crate::commander::{ArgSpec, CommandSpec, OptionSpec};
use crate::resources::is_js_whitespace;

/// The widest term that keeps its description beside it (`HELP_TERM_COLUMN_LIMIT`).
pub const HELP_TERM_COLUMN_LIMIT: usize = 36;

/// How far an item is indented, and the gap between it and its description.
const ITEM_INDENT: usize = 2;
const ITEM_SEPARATOR: usize = 2;

/// commander's width when the output is not a terminal.
pub const DEFAULT_HELP_WIDTH: usize = 80;

/// The help option every command has (`-h, --help`).
const HELP_OPTION: (&str, &str) = ("-h, --help", "display help for command");

/// The groups of the root program's help (`ROOT_COMMAND_GROUPS`).
const ROOT_COMMAND_GROUPS: &[(&str, &[&str])] = &[
    (
        "Core & Auth:",
        &[
            "login",
            "whoami",
            "context",
            "doctor",
            "resources",
            "completion",
            "version",
            "help",
        ],
    ),
    (
        "Incidents & On-Call:",
        &[
            "incident",
            "alert",
            "on-call-policy",
            "on-call-policy-schedule",
            "scheduled-maintenance-event",
            "status-page",
        ],
    ),
    (
        "Observability:",
        &[
            "logs",
            "log",
            "metric",
            "span",
            "monitor",
            "service",
            "exception-instance",
        ],
    ),
    (
        "Infrastructure & Integrations:",
        &[
            "deploy",
            "dbt",
            "dsym",
            "data-checks",
            "kubernetes-cluster",
            "probe",
            "workflow",
        ],
    ),
    (
        "Admin & Organization:",
        &[
            "project",
            "team",
            "team-member",
            "user",
            "api-key",
            "label",
            "custom-role",
        ],
    ),
];

/// A command as its help shows it.
#[derive(Debug, Clone, Default)]
pub struct HelpCommand {
    /// Its name: `list`.
    pub name: String,
    /// What it does.
    pub description: String,
    /// What it runs with, when it runs (a command of subcommands has none of its own).
    pub spec: CommandSpec,
    /// Its subcommands, in the order they were made.
    pub subcommands: Vec<HelpCommand>,
    /// What its help says after the options (`addHelpText("after", ...)`), written as it is.
    pub after: Option<String>,
}

impl HelpCommand {
    /// A command that runs: what it does is its spec's description.
    pub fn runs(name: &str, spec: CommandSpec) -> Self {
        Self {
            name: name.to_string(),
            description: spec.description.clone(),
            spec,
            subcommands: Vec::new(),
            after: None,
        }
    }

    /// A command of subcommands.
    pub fn of(name: &str, description: impl Into<String>, subcommands: Vec<HelpCommand>) -> Self {
        Self {
            name: name.to_string(),
            description: description.into(),
            spec: CommandSpec::default(),
            subcommands,
            after: None,
        }
    }

    /// commander's implicit `help [command]`, which a command of subcommands has.
    fn has_help_command(&self) -> bool {
        !self.subcommands.is_empty()
    }
}

/// How many columns wide the terminal `stream` is, if it is one (`process.stdout.columns`).
#[cfg(unix)]
pub fn terminal_columns(stream: impl std::os::fd::AsFd) -> Option<usize> {
    rustix::termios::tcgetwinsize(stream)
        .ok()
        .map(|size| usize::from(size.ws_col))
        .filter(|columns| *columns > 0)
}

/// How many columns wide the terminal `stream` is: unknown here, so help is 80 wide.
#[cfg(not(unix))]
pub fn terminal_columns<T>(_stream: T) -> Option<usize> {
    None
}

/// The length JavaScript gives a string: its UTF-16 code units.
fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `String.prototype.padEnd` with spaces.
fn pad_end(text: &str, width: usize) -> String {
    let len = js_len(text);
    if len >= width {
        return text.to_string();
    }
    format!("{text}{}", " ".repeat(width - len))
}

/// What commander's wrap breaks a line at: `\s` and the zero-width space.
fn is_break(c: char) -> bool {
    is_js_whitespace(c) || c == '\u{200B}'
}

/// What JavaScript's `.` leaves out: the line terminators.
fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `String.prototype.trimEnd`.
fn js_trim_end(text: &str) -> &str {
    ou_config::js::trim_end(text)
}

/// commander's `Help.wrap`: wraps `text` to `width` characters a line, the lines after the
/// first indented by `indent`, unless it is written with its own indents or the column left
/// is narrower than 40.
pub fn wrap(text: &str, width: usize, indent: usize) -> String {
    const MIN_COLUMN_WIDTH: usize = 40;
    // A line break followed by indent characters: written by hand, so left as it is.
    let chars: Vec<char> = text.chars().collect();
    let manual = chars.windows(2).any(|pair| {
        pair[0] == '\n'
            && (matches!(
                pair[1],
                ' ' | '\u{0C}' | '\t' | '\u{0B}' | '\u{A0}' | '\u{1680}'
            ) || ('\u{2000}'..='\u{200A}').contains(&pair[1])
                || matches!(pair[1], '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'))
    });
    if manual || width < indent || width - indent < MIN_COLUMN_WIDTH {
        return text.to_string();
    }
    let column_width = width - indent;
    // `str.slice(indent)`, in UTF-16 code units.
    let mut split = 0;
    let mut units = 0;
    for (index, c) in text.char_indices() {
        if units >= indent {
            split = index;
            break;
        }
        units += c.len_utf16();
        split = index + c.len_utf8();
    }
    let (leading, rest) = text.split_at(split);
    let column_text = rest.replacen("\r\n", "\n", 1);
    let chars: Vec<char> = column_text.chars().collect();
    let lines = match_wrap_lines(&chars, column_width - 1);
    let indent_string = " ".repeat(indent);
    let body: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            if line == "\n" {
                return String::new();
            }
            let prefix = if i > 0 { indent_string.as_str() } else { "" };
            format!("{prefix}{}", js_trim_end(line))
        })
        .collect();
    format!("{leading}{}", body.join("\n"))
}

/// `columnText.match(/\n|.{1,N}([\s​]|$)|[^\s​]+?([\s​]|$)/g)`.
fn match_wrap_lines(chars: &[char], max: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        // `\n`
        if chars[at] == '\n' {
            lines.push("\n".to_string());
            at += 1;
            continue;
        }
        // `.{1,N}([\s​]|$)`: as many as fit, then a break or the end.
        let mut run = 0;
        let mut units = 0;
        while at + run < chars.len() && !is_line_terminator(chars[at + run]) {
            let next = units + chars[at + run].len_utf16();
            if next > max {
                break;
            }
            units = next;
            run += 1;
        }
        let mut matched = None;
        for take in (1..=run).rev() {
            let end = at + take;
            if end == chars.len() {
                matched = Some(end);
                break;
            }
            if is_break(chars[end]) {
                matched = Some(end + 1);
                break;
            }
        }
        // `[^\s​]+?([\s​]|$)`: a word longer than the line, then a break or the end.
        if matched.is_none() && !is_break(chars[at]) {
            let mut end = at;
            while end < chars.len() && !is_break(chars[end]) {
                end += 1;
            }
            matched = Some(if end < chars.len() { end + 1 } else { end });
        }
        match matched {
            Some(end) => {
                lines.push(chars[at..end].iter().collect());
                at = end;
            }
            // No match here: the search goes on from the next character.
            None => at += 1,
        }
    }
    lines
}

/// `humanReadableArgName`: `<id>`, `[name]`, `<paths...>`.
fn arg_term(arg: &ArgSpec) -> String {
    let name = format!("{}{}", arg.name(), if arg.variadic() { "..." } else { "" });
    if arg.required() {
        format!("<{name}>")
    } else {
        format!("[{name}]")
    }
}

/// `Help.optionDescription`: the description, then its choices and default.
fn option_description(option: &OptionSpec) -> String {
    let mut extra = Vec::new();
    if !option.choice_list().is_empty() {
        let choices: Vec<String> = option
            .choice_list()
            .iter()
            .map(|choice| format!("\"{choice}\""))
            .collect();
        extra.push(format!("choices: {}", choices.join(", ")));
    }
    if let Some(default) = option.shown_default() {
        extra.push(format!("default: {default}"));
    }
    if extra.is_empty() {
        option.description().to_string()
    } else {
        format!("{} ({})", option.description(), extra.join(", "))
    }
}

/// The options its help lists: its own, then `-h, --help`.
fn visible_options(spec: &CommandSpec) -> Vec<(String, String)> {
    spec.options
        .iter()
        .map(|option| (option.flags.clone(), option_description(option)))
        .chain([(HELP_OPTION.0.to_string(), HELP_OPTION.1.to_string())])
        .collect()
}

/// `Help.subcommandTerm`: its name, `[options]` when it has any, and its arguments.
fn subcommand_term(command: &HelpCommand) -> String {
    let args: Vec<String> = command.spec.args.iter().map(arg_term).collect();
    let mut term = command.name.clone();
    if !command.spec.options.is_empty() {
        term.push_str(" [options]");
    }
    if !args.is_empty() {
        term.push(' ');
        term.push_str(&args.join(" "));
    }
    term
}

/// The subcommands its help lists, commander's `help [command]` last.
fn visible_commands(command: &HelpCommand) -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = command
        .subcommands
        .iter()
        .map(|sub| (subcommand_term(sub), sub.description.clone()))
        .collect();
    if command.has_help_command() {
        list.push((
            "help [command]".to_string(),
            "display help for command".to_string(),
        ));
    }
    list
}

/// The arguments its help lists: every one, when any has a description.
fn visible_arguments(spec: &CommandSpec) -> Vec<(String, String)> {
    if spec.args.iter().all(|arg| arg.description().is_empty()) {
        return Vec::new();
    }
    spec.args
        .iter()
        .map(|arg| (arg.name().to_string(), arg.description().to_string()))
        .collect()
}

/// `Help.commandUsage`: its ancestors' names, its own, then `cmd.usage()`.
fn command_usage(path: &[&str], command: &HelpCommand) -> String {
    let mut usage = vec!["[options]".to_string()];
    if !command.subcommands.is_empty() {
        usage.push("[command]".to_string());
    }
    usage.extend(command.spec.args.iter().map(arg_term));
    format!("{} {}", path.join(" "), usage.join(" "))
}

/// The help of `command`, found at `path` (`["oneuptime", "incident", "list"]`), for a
/// terminal `width` characters wide: `formatHelpToFit`, then the text its command adds after
/// it. Without the line break commander ends it with.
pub fn format_help(path: &[&str], command: &HelpCommand, width: usize) -> String {
    let options = visible_options(&command.spec);
    let commands = visible_commands(command);
    let arguments = visible_arguments(&command.spec);
    let pad_width = options
        .iter()
        .chain(&commands)
        .chain(&arguments)
        .map(|(term, _)| js_len(term))
        .max()
        .unwrap_or(0);
    let term_width = pad_width.min(HELP_TERM_COLUMN_LIMIT);
    let description_column = term_width + ITEM_SEPARATOR;
    let item_width = width.saturating_sub(ITEM_INDENT);

    let format_item = |term: &str, description: &str| -> String {
        if description.is_empty() {
            return term.to_string();
        }
        if js_len(term) <= term_width {
            return wrap(
                &format!("{}{description}", pad_end(term, description_column)),
                item_width,
                description_column,
            );
        }
        format!(
            "{term}\n{}",
            wrap(
                &format!("{}{description}", " ".repeat(description_column)),
                item_width,
                description_column,
            )
        )
    };
    let format_list = |items: Vec<String>| -> String {
        items
            .join("\n")
            .split('\n')
            .map(|line| format!("{}{line}", " ".repeat(ITEM_INDENT)))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let mut output: Vec<String> = vec![
        format!("Usage: {}", command_usage(path, command)),
        String::new(),
    ];
    if !command.description.is_empty() {
        output.push(wrap(&command.description, width, 0));
        output.push(String::new());
    }
    if !arguments.is_empty() {
        output.push("Arguments:".to_string());
        output.push(format_list(
            arguments
                .iter()
                .map(|(term, description)| format_item(term, description))
                .collect(),
        ));
        output.push(String::new());
    }
    if !options.is_empty() {
        output.push("Options:".to_string());
        output.push(format_list(
            options
                .iter()
                .map(|(term, description)| format_item(term, description))
                .collect(),
        ));
        output.push(String::new());
    }
    if !commands.is_empty() {
        if path.len() == 1 && commands.len() > 50 {
            let mut shown = 0;
            for (heading, names) in ROOT_COMMAND_GROUPS {
                let items: Vec<String> = names
                    .iter()
                    .filter_map(|name| {
                        commands
                            .iter()
                            .find(|(term, _)| term.split(' ').next() == Some(*name))
                    })
                    .map(|(term, description)| format_item(term, description))
                    .collect();
                shown += items.len();
                if !items.is_empty() {
                    output.push((*heading).to_string());
                    output.push(format_list(items));
                    output.push(String::new());
                }
            }
            let remaining = commands.len() - shown;
            if remaining > 0 {
                output.push("All Resources:".to_string());
                output.push(format_list(vec![
                    wrap(
                        &format!("Plus {remaining} additional API resource commands (run `oneuptime <resource> --help` for any resource)."),
                        item_width,
                        0,
                    ),
                    wrap(
                        "Run `oneuptime resources --search <term>` to find a resource, or `oneuptime resources` to list them all.",
                        item_width,
                        0,
                    ),
                ]));
                output.push(String::new());
            }
        } else {
            output.push("Commands:".to_string());
            output.push(format_list(
                commands
                    .iter()
                    .map(|(term, description)| format_item(term, description))
                    .collect(),
            ));
            output.push(String::new());
        }
    }
    let mut text = output.join("\n");
    if let Some(after) = &command.after {
        text.push_str(after);
        text.push('\n');
    }
    text.trim_end_matches('\n').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    // The expectations are what commander 12.1's `Help` and `HelpLayout.ts` of the Node CLI
    // (`@oneuptime/cli` 18.7.0) printed for the same text and commands.

    const PAD: &str = "          ";

    #[test]
    fn wrap_breaks_lines_as_commander_does() {
        assert_eq!(
            wrap(&format!("{PAD}The quick brown fox jumps over the lazy dog and keeps on running far away from here"), 60, 10),
            [
                "          The quick brown fox jumps over the lazy dog and",
                "          keeps on running far away from here",
            ]
            .join("\n")
        );
        assert_eq!(
            wrap(&format!("{PAD}{} tail", "x".repeat(70)), 60, 10),
            [
                "          xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
                "          tail",
            ]
            .join("\n")
        );
        assert_eq!(
            wrap("line one\n  indented by hand", 80, 0),
            ["line one", "  indented by hand",].join("\n")
        );
        assert_eq!(
            wrap(
                &format!("{PAD}short text that would wrap if the column were wider"),
                45,
                10
            ),
            ["          short text that would wrap if the column were wider",].join("\n")
        );
        assert_eq!(
            wrap(&format!("{PAD}first part\nsecond part that is long enough to wrap around the column here"), 60, 10),
            [
                "          first part",
                "          second part that is long enough to wrap around",
                "          the column here",
            ]
            .join("\n")
        );
        assert_eq!(
            wrap(&format!("{PAD}zero\u{200B}width\u{200B}spaces\u{200B}break\u{200B}this\u{200B}long\u{200B}text\u{200B}into\u{200B}lines\u{200B}here\u{200B}too"), 50, 10),
            [
                "          zero\u{200B}width\u{200B}spaces\u{200B}break\u{200B}this\u{200B}long\u{200B}text\u{200B}",
                "          into\u{200B}lines\u{200B}here\u{200B}too",
            ]
            .join("\n")
        );
    }

    fn demo() -> HelpCommand {
        HelpCommand::runs(
            "demo",
            CommandSpec::described(
                "Shows how a command's help is laid out: its usage, what it does, its arguments and its options, each wrapped to the width of the terminal.",
                vec![
                    ArgSpec::new("<id>").describe("The record's ID"),
                    ArgSpec::new("[names...]"),
                ],
                vec![
                    OptionSpec::new("-o, --output <format>")
                        .describe("Output format; defaults to table on a terminal, json when piped")
                        .choices(&["json", "table", "wide", "yaml"]),
                    OptionSpec::new("--limit <n>")
                        .describe("Max results to return")
                        .default_shown("\"10\""),
                    OptionSpec::new("--a-very-long-option-name-that-is-wide <value>").describe(
                        "An option whose flags are wider than the column, so its description starts on the next line",
                    ),
                    OptionSpec::new("--quiet"),
                ],
            ),
        )
    }

    #[test]
    fn a_commands_help_is_laid_out_to_the_terminals_width() {
        assert_eq!(
            format_help(&["demo"], &demo(), 80),
            [
                "Usage: demo [options] <id> [names...]",
                "",
                "Shows how a command's help is laid out: its usage, what it does, its arguments",
                "and its options, each wrapped to the width of the terminal.",
                "",
                "Arguments:",
                "  id                                    The record's ID",
                "  names",
                "",
                "Options:",
                "  -o, --output <format>                 Output format; defaults to table on a",
                "                                        terminal, json when piped (choices:",
                "                                        \"json\", \"table\", \"wide\", \"yaml\")",
                "  --limit <n>                           Max results to return (default: \"10\")",
                "  --a-very-long-option-name-that-is-wide <value>",
                "                                        An option whose flags are wider than",
                "                                        the column, so its description starts",
                "                                        on the next line",
                "  --quiet",
                "  -h, --help                            display help for command",
            ]
            .join("\n")
        );
        assert_eq!(
            format_help(&["demo"], &demo(), 50),
            [
                "Usage: demo [options] <id> [names...]",
                "",
                "Shows how a command's help is laid out: its",
                "usage, what it does, its arguments and its",
                "options, each wrapped to the width of the",
                "terminal.",
                "",
                "Arguments:",
                "  id                                    The record's ID",
                "  names",
                "",
                "Options:",
                "  -o, --output <format>                 Output format; defaults to table on a terminal, json when piped (choices: \"json\", \"table\", \"wide\", \"yaml\")",
                "  --limit <n>                           Max results to return (default: \"10\")",
                "  --a-very-long-option-name-that-is-wide <value>",
                "                                        An option whose flags are wider than the column, so its description starts on the next line",
                "  --quiet",
                "  -h, --help                            display help for command",
            ]
            .join("\n")
        );
        assert_eq!(
            format_help(&["demo"], &demo(), 120),
            [
                "Usage: demo [options] <id> [names...]",
                "",
                "Shows how a command's help is laid out: its usage, what it does, its arguments and its options, each wrapped to the",
                "width of the terminal.",
                "",
                "Arguments:",
                "  id                                    The record's ID",
                "  names",
                "",
                "Options:",
                "  -o, --output <format>                 Output format; defaults to table on a terminal, json when piped (choices:",
                "                                        \"json\", \"table\", \"wide\", \"yaml\")",
                "  --limit <n>                           Max results to return (default: \"10\")",
                "  --a-very-long-option-name-that-is-wide <value>",
                "                                        An option whose flags are wider than the column, so its description starts on",
                "                                        the next line",
                "  --quiet",
                "  -h, --help                            display help for command",
            ]
            .join("\n")
        );
    }

    #[test]
    fn a_command_of_subcommands_lists_them_and_help() {
        let group = HelpCommand::of(
            "group",
            "A command of subcommands",
            vec![
                HelpCommand::runs(
                    "first",
                    CommandSpec::described(
                        "The first one",
                        vec![ArgSpec::new("<id>")],
                        vec![OptionSpec::new("--flag").describe("A flag")],
                    ),
                ),
                HelpCommand::runs(
                    "second",
                    CommandSpec::described(
                        "The second one, with a description long enough to wrap onto a second line here",
                        vec![],
                        vec![],
                    ),
                ),
            ],
        );
        assert_eq!(
            format_help(&["group"], &group, 80),
            [
                "Usage: group [options] [command]",
                "",
                "A command of subcommands",
                "",
                "Options:",
                "  -h, --help            display help for command",
                "",
                "Commands:",
                "  first [options] <id>  The first one",
                "  second                The second one, with a description long enough to wrap",
                "                        onto a second line here",
                "  help [command]        display help for command",
            ]
            .join("\n")
        );
    }

    #[test]
    fn text_after_the_options_follows_them() {
        let mut command = HelpCommand::runs("x", CommandSpec::described("X", vec![], vec![]));
        command.after = Some("\nMore to read.".to_string());
        assert_eq!(
            format_help(&["x"], &command, 80),
            "Usage: x [options]\n\nX\n\nOptions:\n  -h, --help  display help for command\n\nMore to read."
        );
    }

    #[test]
    fn wrap_and_terminal_columns_edge_cases() {
        let _ = terminal_columns(std::io::stdout());
        assert_eq!(pad_end("already-wide", 4), "already-wide");
        // Embedded blank line + overlong unbreakable word
        let wrapped = wrap("para one\n\npara two", 60, 2);
        assert_eq!(wrapped, "para one\n\n  para two");
        let long_word = "x".repeat(55);
        assert_eq!(wrap(&long_word, 50, 0), long_word);
        // Leading whitespace character inside wrap
        let leading_space = wrap(" hello world", 60, 0);
        assert_eq!(leading_space, " hello world");
    }
}
