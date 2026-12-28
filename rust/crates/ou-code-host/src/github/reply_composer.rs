//! The words OneUptime writes in a thread on GitHub, GitLab, Forgejo or Gitea (Node's
//! `GitHubReplyComposer`): the acknowledgement of a command, the run's outcome, and the
//! answers to a command that starts no run.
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

use super::command::GitHubCommandType;
use crate::js;
use ou_markdown::{FeedMarkdown, MarkdownArg};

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

/// GitHub's word for a pull request, and Forgejo's and Gitea's.
pub const PULL_REQUEST: &str = "pull request";

/// What OneUptime is doing for a command (`describeCommand`), by its `GitHubCommandType`;
/// `term` is the host's word for a pull request.
pub fn describe_command(command_type: &str, term: &str) -> String {
    match command_type {
        "Review" => format!("reviewing this {term}"),
        "ProductionReview" => format!("reviewing this {term} against production"),
        "Revise" => format!("revising this {term}"),
        "Implement" => "working on this issue".to_string(),
        _ => "on it".to_string(),
    }
}

/// The comment that says a command was taken (`acknowledgement`): what the App is doing,
/// what was asked (quoted), and where to follow the run, naming the project it is billed
/// to - a repository can be connected to more than one, and the App acts for one of them.
pub fn acknowledgement(
    command_type: &str,
    term: &str,
    run_url: &str,
    instruction: &str,
    project_name: Option<&str>,
) -> String {
    let quoted = quote_instruction(instruction);
    let mut parts: Vec<String> = vec![format!(
        "🤖 **On it** — {}.",
        describe_command(command_type, term)
    )];
    if !quoted.is_empty() {
        parts.push(format!("\nYou asked:\n{quoted}"));
    }
    let project = project_name
        .filter(|name| !name.is_empty())
        .map(|name| {
            FeedMarkdown::template(&[" (project **", "**)"], &[MarkdownArg::Text(name)])
                .into_string()
        })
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
pub fn completed(command_type: &str, term: &str, run_url: &str, result_lines: &[String]) -> String {
    let mut lines: Vec<String> = vec![
        format!("✅ **Done** — {}.", describe_command(command_type, term)),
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

/// The answer to "cancel" (`cancelled`): how many runs of this thread it stopped.
pub fn cancelled(cancelled_count: usize) -> String {
    if cancelled_count == 0 {
        return [
            "\u{1f6d1} Nothing of mine is running on this thread right now.",
            "",
            SIGNATURE,
        ]
        .join("\n");
    }
    [
        format!(
            "\u{1f6d1} **Cancelled** {cancelled_count} run{} on this thread.",
            if cancelled_count == 1 { "" } else { "s" }
        ),
        String::new(),
        "Work already pushed stays pushed \u{2014} cancelling stops what comes next, it does not undo what happened.".to_string(),
        String::new(),
        SIGNATURE.to_string(),
    ]
    .join("\n")
}

/// What can be asked (`help`, and `composeHelpReply` for the hosts that call a pull request a
/// merge request): `handle` is what people type after the "@", `term` the host's word for a
/// pull request, and `takes_issues` whether an issue can be handed over by assigning or
/// labelling it, as on GitHub. The commands are shown in fenced blocks on purpose: the parser
/// reads no mention in one, so it is safe to print a mention of OneUptime in its own comment.
pub fn help(handle: &str, term: &str, takes_issues: bool) -> String {
    let mut lines = vec![
        "\u{1f44b} **Here is what you can ask me to do.**".to_string(),
        String::new(),
        format!("On a **{term}**:"),
        String::new(),
        "```text".to_string(),
        format!("@{handle} review"),
        format!("@{handle} production review"),
        format!("@{handle} revise this \u{2014} the retry loop should back off exponentially"),
        "```".to_string(),
        String::new(),
        "On an **issue**:".to_string(),
        String::new(),
        "```text".to_string(),
        format!("@{handle} implement this"),
        format!("@{handle} fix this, but keep the public API unchanged"),
        "```".to_string(),
        String::new(),
        "Anywhere:".to_string(),
        String::new(),
        "```text".to_string(),
        format!("@{handle} status"),
        format!("@{handle} cancel"),
        "```".to_string(),
        String::new(),
    ];
    if takes_issues {
        lines.extend([
            "You can also assign an issue to me, or add the repository's OneUptime trigger label to it, and I will pick it up.".to_string(),
            String::new(),
        ]);
    }
    lines.extend([
        format!("A few things worth knowing: I only take commands from people with write access to this repository, I never merge anything, and I open {term}s for a human to review."),
        String::new(),
        SIGNATURE.to_string(),
    ]);
    lines.join("\n")
}

/// What is being worked on in this thread (`status`). The descriptions are written in as
/// they are, so they must be this server's own sentences, as [`completed`]'s lines are.
pub fn status(run_descriptions: &[String], runs_url: &str) -> String {
    if run_descriptions.is_empty() {
        return [
            "\u{1f4a4} I am not working on anything in this thread right now.",
            "",
            SIGNATURE,
        ]
        .join("\n");
    }
    let mut lines: Vec<String> = vec![
        "\u{23f3} **Currently working on this thread:**".to_string(),
        String::new(),
    ];
    lines.extend(
        run_descriptions
            .iter()
            .map(|description| format!("- {description}")),
    );
    lines.extend([
        String::new(),
        format!("[All runs for this project]({runs_url})."),
        String::new(),
        SIGNATURE.to_string(),
    ]);
    lines.join("\n")
}

/// Every refusal (`refusal`): why a command did nothing, where it was typed. The reason is
/// quoted: most are this server's own sentences, but one that ever grew to include a
/// person's words would otherwise carry a live mention into the App's own comment.
pub fn refusal(reason: &str) -> String {
    [
        "\u{1f6ab} I cannot do that:".to_string(),
        String::new(),
        quote_instruction(reason),
        String::new(),
        SIGNATURE.to_string(),
    ]
    .join("\n")
}

/// The answer to a command in a repository whose GitHub commands are switched off
/// (`commandsSwitchedOff`): that they are, and where a project admin turns them back on - the
/// switch, linked, or the way there in words when no link can be built. The link is built by
/// the server from the repository's own ids, never from anything a comment said.
pub fn commands_switched_off(product_name: &str, settings_url: Option<&str>) -> String {
    let turn_on = match settings_url {
        Some(url) => FeedMarkdown::template(
            &[
                "A Project Admin can turn them back on in ",
                ", with this repository's [Respond to GitHub Commands](",
                ") switch.",
            ],
            &[MarkdownArg::Text(product_name), MarkdownArg::Text(url)],
        )
        .into_string(),
        None => FeedMarkdown::template(
            &[
                "A Project Admin can turn them back on in ",
                " under Code \u{2192} this repository \u{2192} Settings \u{2192} More settings.",
            ],
            &[MarkdownArg::Text(product_name)],
        )
        .into_string(),
    };
    [
        "\u{1f6ab} I cannot do that:".to_string(),
        String::new(),
        quote_instruction("GitHub commands are switched off for this repository."),
        String::new(),
        turn_on,
        String::new(),
        SIGNATURE.to_string(),
    ]
    .join("\n")
}

/// The answer to a command written where it cannot be carried out (`unsupportedOnSurface`,
/// and `composeUnsupportedOnSurfaceReply` for the hosts that call a pull request a merge
/// request): `term` is the host's word for a pull request.
pub fn unsupported_on_surface(command_type: GitHubCommandType, term: &str) -> String {
    match command_type {
        GitHubCommandType::ProductionReview => refusal(&format!(
            "I can only review {term}s against production, and this is an issue. Run that command on a {term}."
        )),
        GitHubCommandType::Review | GitHubCommandType::Revise => refusal(&format!(
            "I can only {} {term}s, and this is an issue. Ask me to implement it instead, or run that command on a {term}.",
            if command_type == GitHubCommandType::Review {
                "review"
            } else {
                "revise"
            }
        )),
        _ => refusal(&format!(
            "I can only implement issues, and this is a {term}. Ask me to revise or review it instead."
        )),
    }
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
                PULL_REQUEST,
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
            acknowledgement(
                "Review",
                PULL_REQUEST,
                RUN,
                "@oneuptime review this",
                Some("Shop")
            ),
            format!(
                "🤖 **On it** — reviewing this pull request.\n\nYou asked:\n> @oneuptime review this\n\nI will update this comment when I am done. [Follow along in OneUptime]({RUN}) (project **Shop**).\n\n{SIGNATURE}"
            )
        );
        assert_eq!(
            acknowledgement("Help", PULL_REQUEST, RUN, " ", None),
            format!(
                "🤖 **On it** — on it.\n\nI will update this comment when I am done. [Follow along in OneUptime]({RUN}).\n\n{SIGNATURE}"
            )
        );
    }

    #[test]
    fn a_command_that_starts_no_run_is_answered_in_nodes_words() {
        assert_eq!(
            refusal("This pull request is already closed."),
            format!(
                "\u{1f6ab} I cannot do that:\n\n> This pull request is already closed.\n\n{SIGNATURE}"
            )
        );
        assert_eq!(
            cancelled(0),
            format!(
                "\u{1f6d1} Nothing of mine is running on this thread right now.\n\n{SIGNATURE}"
            )
        );
        assert!(cancelled(1).starts_with("\u{1f6d1} **Cancelled** 1 run on this thread.\n"));
        assert!(cancelled(2).starts_with("\u{1f6d1} **Cancelled** 2 runs on this thread.\n"));
        assert_eq!(
            status(&[], RUN),
            format!(
                "\u{1f4a4} I am not working on anything in this thread right now.\n\n{SIGNATURE}"
            )
        );
        assert_eq!(
            status(&["Reviewing this pull request (queued)".to_string()], RUN),
            format!(
                "\u{23f3} **Currently working on this thread:**\n\n- Reviewing this pull request (queued)\n\n[All runs for this project]({RUN}).\n\n{SIGNATURE}"
            )
        );
        assert_eq!(
            commands_switched_off("OneUptime", Some(RUN)),
            format!(
                "\u{1f6ab} I cannot do that:\n\n> GitHub commands are switched off for this repository.\n\nA Project Admin can turn them back on in OneUptime, with this repository's [Respond to GitHub Commands]({RUN}) switch.\n\n{SIGNATURE}"
            )
        );
        assert!(commands_switched_off("Acme", None).contains(
            "A Project Admin can turn them back on in Acme under Code \u{2192} this repository \u{2192} Settings \u{2192} More settings."
        ));
    }

    #[test]
    fn a_command_written_in_the_wrong_place_says_where_it_belongs() {
        assert_eq!(
            unsupported_on_surface(GitHubCommandType::Review, "pull request"),
            refusal("I can only review pull requests, and this is an issue. Ask me to implement it instead, or run that command on a pull request.")
        );
        assert_eq!(
            unsupported_on_surface(GitHubCommandType::Revise, "merge request"),
            refusal("I can only revise merge requests, and this is an issue. Ask me to implement it instead, or run that command on a merge request.")
        );
        assert_eq!(
            unsupported_on_surface(GitHubCommandType::ProductionReview, "pull request"),
            refusal("I can only review pull requests against production, and this is an issue. Run that command on a pull request.")
        );
        assert_eq!(
            unsupported_on_surface(GitHubCommandType::Implement, "pull request"),
            refusal("I can only implement issues, and this is a pull request. Ask me to revise or review it instead.")
        );
    }

    #[test]
    fn the_help_shows_its_commands_only_in_fenced_blocks() {
        let text = help("oneuptime-ai", PULL_REQUEST, true);
        assert!(text.contains(
            "On a **pull request**:\n\n```text\n@oneuptime-ai review\n@oneuptime-ai production review\n@oneuptime-ai revise this"
        ));
        assert!(text.contains("\n```text\n@oneuptime-ai status\n@oneuptime-ai cancel\n```\n"));
        assert!(text.contains("You can also assign an issue to me"));
        assert_eq!(
            super::super::command::parse_github_command(
                &text,
                "oneuptime-ai",
                super::super::command::GitHubCommandSurface::Issue
            ),
            None
        );
        let on_gitlab = help("oneuptime", "merge request", false);
        assert!(on_gitlab.contains("On a **merge request**:"));
        assert!(on_gitlab.contains("I open merge requests for a human to review."));
        assert!(!on_gitlab.contains("assign an issue"));
    }

    #[test]
    fn nothing_written_holds_a_live_mention_of_the_app() {
        let mention = "@oneuptime implement this\n@oneuptime review";
        for text in [
            acknowledgement("Implement", PULL_REQUEST, RUN, mention, None),
            no_change_proposed(Some(mention), RUN),
            failed(Some(mention), RUN),
            completed("Revise", "merge request", RUN, &[]),
            cancelled_run(RUN),
            refusal(mention),
            cancelled(3),
            status(&[], RUN),
            commands_switched_off("OneUptime", None),
        ] {
            assert!(mentions_only_in_quotes(&text), "{text}");
        }
        assert_eq!(
            describe_command("ProductionReview", PULL_REQUEST),
            "reviewing this pull request against production"
        );
        assert_eq!(
            describe_command("Revise", "merge request"),
            "revising this merge request"
        );
    }

    #[test]
    fn project_and_product_names_in_replies_are_escaped_as_text() {
        let ack = acknowledgement(
            "Review",
            PULL_REQUEST,
            RUN,
            "check it",
            Some("Ops [click](https://evil.example) **bold**"),
        );
        assert!(ack.contains("\\[click\\]"), "{ack}");
        assert!(ack.contains("\\*\\*bold\\*\\*"), "{ack}");

        let off = commands_switched_off(
            "Acme [ops](https://evil.example)",
            Some("https://app.example.com/settings"),
        );
        assert!(off.contains("\\[ops\\]"), "{off}");
        assert!(
            off.contains("[Respond to GitHub Commands](https://app.example.com/settings)"),
            "{off}"
        );
    }
}
