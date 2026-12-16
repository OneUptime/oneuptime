//! The words the OneUptime GitHub App writes in a GitHub thread about a run (Node's
//! `GitHubReplyComposer`): the acknowledgement of a command, and the run's outcome.
//!
//! Pure string building, so a test can pin the words without GitHub, a database or a
//! network: these are the only words most people ever read from the integration.
//!
//! One rule holds throughout, and it is a safety rule: nothing here may hold a live `@`
//! mention of the App. Its own comments come back as webhooks, and a self-mention in a
//! status update is a comment loop that bills the project until somebody notices. So every
//! string that did not start here - an agent's failure message, a person's instruction -
//! is quoted ([`quote_instruction`]) before it is written in: the command parser ignores a
//! blockquote, and a blockquote has no closing token an input can break (a code fence has:
//! a reason holding ``` would close it early and spill live markdown into the comment).

use crate::js;

/// Ends every comment, so a reader can always tell what wrote it and why.
pub const SIGNATURE: &str =
    "<sub>Posted by OneUptime. Reply in this thread to ask for changes.</sub>";

/// The most characters (code points) of a quoted text: untrusted, so short and plainly
/// quoted.
pub const MAX_QUOTED_INSTRUCTION_LENGTH: usize = 500;

/// Untrusted comment text as a markdown blockquote (`quoteInstruction`): trimmed, cut to
/// [`MAX_QUOTED_INSTRUCTION_LENGTH`] code points (an ellipsis ending what was cut, never
/// half an emoji), and each line behind `> `. Nothing for text that is only white space.
pub fn quote_instruction(instruction: &str) -> String {
    let trimmed = js::trim(instruction);
    if trimmed.is_empty() {
        return String::new();
    }
    let clipped: String = if trimmed.chars().count() > MAX_QUOTED_INSTRUCTION_LENGTH {
        let kept: String = trimmed
            .chars()
            .take(MAX_QUOTED_INSTRUCTION_LENGTH - 1)
            .collect();
        format!("{kept}…")
    } else {
        trimmed.to_string()
    };
    clipped
        .split('\n')
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What the App is doing for a command (`describeCommand`), by its `GitHubCommandType`.
pub fn describe_command(command_type: &str) -> &'static str {
    match command_type {
        "Review" => "reviewing this pull request",
        "ProductionReview" => "reviewing this pull request against production",
        "Revise" => "revising this pull request",
        "Implement" => "working on this issue",
        _ => "on it",
    }
}

/// The comment that says a command was taken (`acknowledgement`): what the App is doing,
/// what was asked (quoted), and where to follow the run, naming the project it is billed
/// to - a repository can be connected to more than one, and the App acts for one of them.
pub fn acknowledgement(
    command_type: &str,
    run_url: &str,
    instruction: &str,
    project_name: Option<&str>,
) -> String {
    let quoted = quote_instruction(instruction);
    let mut parts: Vec<String> = vec![format!(
        "🤖 **On it** — {}.",
        describe_command(command_type)
    )];
    if !quoted.is_empty() {
        parts.push(format!("\nYou asked:\n{quoted}"));
    }
    let project = project_name
        .filter(|name| !name.is_empty())
        .map(|name| format!(" (project **{name}**)"))
        .unwrap_or_default();
    parts.push(format!(
        "\nI will update this comment when I am done. [Follow along in OneUptime]({run_url}){project}."
    ));
    // The blank line before the signature is added after the optional part, so leaving
    // that part out never takes the separator with it.
    parts.push(String::new());
    parts.push(SIGNATURE.to_string());
    parts.join("\n")
}

/// The run finished and made something (`completed`). `result_lines` are written in as
/// they are, so they must be this crate's own sentences, pull request numbers and
/// addresses - never a person's or a model's words, which belong in [`quote_instruction`].
pub fn completed(command_type: &str, run_url: &str, result_lines: &[String]) -> String {
    let mut lines: Vec<String> = vec![
        format!("✅ **Done** — {}.", describe_command(command_type)),
        String::new(),
    ];
    lines.extend(result_lines.iter().cloned());
    lines.extend([
        String::new(),
        format!("[View the full run in OneUptime]({run_url})."),
        String::new(),
        SIGNATURE.to_string(),
    ]);
    lines.join("\n")
}

/// The run concluded there was nothing to change (`noChangeProposed`): a finding, not a
/// failure. The reason is the agent's own words, so it is quoted.
pub fn no_change_proposed(reason: Option<&str>, run_url: &str) -> String {
    let reason = reason
        .filter(|reason| !reason.is_empty())
        .unwrap_or("The agent finished without editing a file.");
    [
        "🔍 **I looked, and I do not have a change worth proposing here.**".to_string(),
        String::new(),
        quote_instruction(reason),
        String::new(),
        format!(
            "Tell me more about what you want and I will try again. [View the run]({run_url})."
        ),
        String::new(),
        SIGNATURE.to_string(),
    ]
    .join("\n")
}

/// The run did not finish (`failed`). Its reason is machine-made text that can hold
/// anything, so it is quoted, never fenced.
pub fn failed(reason: Option<&str>, run_url: &str) -> String {
    let mut parts: Vec<String> = vec![
        "❌ **I could not finish this one.**".to_string(),
        String::new(),
    ];
    if let Some(reason) = reason.filter(|reason| !reason.is_empty()) {
        parts.push(quote_instruction(reason));
        parts.push(String::new());
    }
    parts.extend([
        format!("[View the run in OneUptime]({run_url}) for the full log."),
        String::new(),
        SIGNATURE.to_string(),
    ]);
    parts.join("\n")
}

/// One run's own acknowledgement, closed out because the run was cancelled
/// (`cancelledRun`): each cancelled run edits its own comment, so this counts nothing
/// across the thread.
pub fn cancelled_run(run_url: &str) -> String {
    [
        "🛑 **Cancelled** before this finished.".to_string(),
        String::new(),
        "Anything already pushed stays pushed — cancelling stops what comes next, it does not undo what happened.".to_string(),
        String::new(),
        format!("[See how far it got]({run_url})."),
        String::new(),
        SIGNATURE.to_string(),
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "https://oneuptime.example.com/dashboard/p1/code/tasks/r1";

    /// Every line that could address the App starts a blockquote, which the command
    /// parser never reads.
    fn mentions_only_in_quotes(text: &str) -> bool {
        text.lines()
            .filter(|line| line.contains('@'))
            .all(|line| line.starts_with("> "))
    }

    #[test]
    fn a_quote_is_trimmed_cut_by_code_point_and_behind_a_marker_on_every_line() {
        assert_eq!(quote_instruction("  \n "), "");
        assert_eq!(quote_instruction(" fix it\nplease "), "> fix it\n> please");
        let long: String = "😀".repeat(600);
        let quoted = quote_instruction(&long);
        assert_eq!(
            quoted,
            format!("> {}…", "😀".repeat(MAX_QUOTED_INSTRUCTION_LENGTH - 1))
        );
        assert_eq!(
            quote_instruction(&"a".repeat(500)),
            format!("> {}", "a".repeat(500))
        );
    }

    #[test]
    fn a_finished_run_is_told_in_nodes_words() {
        assert_eq!(
            completed(
                "Implement",
                RUN,
                &["Opened #41 — https://github.com/acme/web/pull/41".to_string()]
            ),
            format!(
                "✅ **Done** — working on this issue.\n\nOpened #41 — https://github.com/acme/web/pull/41\n\n[View the full run in OneUptime]({RUN}).\n\n{SIGNATURE}"
            )
        );
        assert_eq!(
            no_change_proposed(None, RUN),
            format!(
                "🔍 **I looked, and I do not have a change worth proposing here.**\n\n> The agent finished without editing a file.\n\nTell me more about what you want and I will try again. [View the run]({RUN}).\n\n{SIGNATURE}"
            )
        );
        assert_eq!(
            failed(Some("Build failed\n```"), RUN),
            format!(
                "❌ **I could not finish this one.**\n\n> Build failed\n> ```\n\n[View the run in OneUptime]({RUN}) for the full log.\n\n{SIGNATURE}"
            )
        );
        assert_eq!(
            failed(None, RUN),
            format!(
                "❌ **I could not finish this one.**\n\n[View the run in OneUptime]({RUN}) for the full log.\n\n{SIGNATURE}"
            )
        );
        assert_eq!(
            cancelled_run(RUN),
            format!(
                "🛑 **Cancelled** before this finished.\n\nAnything already pushed stays pushed — cancelling stops what comes next, it does not undo what happened.\n\n[See how far it got]({RUN}).\n\n{SIGNATURE}"
            )
        );
    }

    #[test]
    fn an_acknowledgement_quotes_the_ask_and_names_the_project() {
        assert_eq!(
            acknowledgement("Review", RUN, "@oneuptime review this", Some("Shop")),
            format!(
                "🤖 **On it** — reviewing this pull request.\n\nYou asked:\n> @oneuptime review this\n\nI will update this comment when I am done. [Follow along in OneUptime]({RUN}) (project **Shop**).\n\n{SIGNATURE}"
            )
        );
        assert_eq!(
            acknowledgement("Help", RUN, " ", None),
            format!(
                "🤖 **On it** — on it.\n\nI will update this comment when I am done. [Follow along in OneUptime]({RUN}).\n\n{SIGNATURE}"
            )
        );
    }

    #[test]
    fn nothing_written_holds_a_live_mention_of_the_app() {
        let mention = "@oneuptime implement this\n@oneuptime review";
        for text in [
            acknowledgement("Implement", RUN, mention, None),
            no_change_proposed(Some(mention), RUN),
            failed(Some(mention), RUN),
            completed("Revise", RUN, &[]),
            cancelled_run(RUN),
        ] {
            assert!(mentions_only_in_quotes(&text), "{text}");
        }
        assert_eq!(
            describe_command("ProductionReview"),
            "reviewing this pull request against production"
        );
        assert_eq!(describe_command("Revise"), "revising this pull request");
    }
}
