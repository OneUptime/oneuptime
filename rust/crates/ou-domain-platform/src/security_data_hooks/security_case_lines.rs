//! The lines a case's timeline says of its tasks, its evidence and its linked pull requests
//! (`Utils/SecurityCase/SecurityCaseMarkdown.ts`), with whatever people wrote - a title, a name, an
//! address - as plain text in them.

use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};

fn line(literals: &[&str], values: &[&str]) -> String {
    let values: Vec<MarkdownArg<'_>> = values
        .iter()
        .map(|value| MarkdownArg::Text(value))
        .collect();
    FeedMarkdown::template(literals, &values).into_string()
}

fn by_playbook(playbook_name: Option<&str>) -> MarkdownText {
    match playbook_name.filter(|s| !s.is_empty()) {
        Some(name) => FeedMarkdown::template(&[" (playbook **", "**)"], &[MarkdownArg::Text(name)]),
        None => MarkdownText::default(),
    }
}

fn by_actor(playbook_name: Option<&str>, ai_name: Option<&str>) -> MarkdownText {
    match ai_name.filter(|s| !s.is_empty()) {
        Some(name) => FeedMarkdown::template(&[" (by **", "**)"], &[MarkdownArg::Text(name)]),
        None => by_playbook(playbook_name),
    }
}

/// `caseOpenedByPersonMarkdown`.
pub fn case_opened_by_person() -> String {
    "🗂️ Opened this case.".to_string()
}

/// `statusChangedMarkdown`.
pub fn status_changed(
    from: &str,
    to: &str,
    verdict: Option<&str>,
    reopens: Option<bool>,
    playbook_name: Option<&str>,
    ai_name: Option<&str>,
    by_step_checks: bool,
) -> String {
    let actor = by_actor(playbook_name, ai_name);
    if let Some(verdict) = verdict.filter(|s| !s.is_empty()) {
        return FeedMarkdown::template(
            &["✅ Closed as **", "**", "."],
            &[MarkdownArg::Text(verdict), MarkdownArg::Markdown(&actor)],
        )
        .into_string();
    }
    if reopens.unwrap_or(from == "Closed") {
        return FeedMarkdown::template(
            &["↩️ Reopened as **", "**", "."],
            &[MarkdownArg::Text(to), MarkdownArg::Markdown(&actor)],
        )
        .into_string();
    }
    if by_step_checks {
        return line(
            &[
                "🛡️ Status changed from **",
                "** to **",
                "**: OneUptime verified every step of the Response Plan that contains the threat.",
            ],
            &[from, to],
        );
    }
    FeedMarkdown::template(
        &["🔁 Status changed from **", "** to **", "**", "."],
        &[
            MarkdownArg::Text(from),
            MarkdownArg::Text(to),
            MarkdownArg::Markdown(&actor),
        ],
    )
    .into_string()
}

/// `priorityChangedMarkdown`.
pub fn priority_changed(
    from: &str,
    to: &str,
    playbook_name: Option<&str>,
    ai_name: Option<&str>,
) -> String {
    let actor = by_actor(playbook_name, ai_name);
    FeedMarkdown::template(
        &["🚩 Priority changed from **", "** to **", "**", "."],
        &[
            MarkdownArg::Text(from),
            MarkdownArg::Text(to),
            MarkdownArg::Markdown(&actor),
        ],
    )
    .into_string()
}

/// `assigneeChangedMarkdown`.
pub fn assignee_changed(
    user_name: Option<&str>,
    team_name: Option<&str>,
    playbook_name: Option<&str>,
) -> String {
    let by = by_playbook(playbook_name);
    let user_name = user_name.filter(|s| !s.is_empty());
    let team_name = team_name.filter(|s| !s.is_empty());
    match (user_name, team_name) {
        (Some(user), Some(team)) => FeedMarkdown::template(
            &["👤 Assigned to **", "** in **", "**", "."],
            &[
                MarkdownArg::Text(user),
                MarkdownArg::Text(team),
                MarkdownArg::Markdown(&by),
            ],
        )
        .into_string(),
        (Some(user), None) => FeedMarkdown::template(
            &["👤 Assigned to **", "**", "."],
            &[MarkdownArg::Text(user), MarkdownArg::Markdown(&by)],
        )
        .into_string(),
        (None, Some(team)) => FeedMarkdown::template(
            &["👥 Moved to the **", "** queue", "."],
            &[MarkdownArg::Text(team), MarkdownArg::Markdown(&by)],
        )
        .into_string(),
        (None, None) => {
            FeedMarkdown::template(&["👤 Unassigned", "."], &[MarkdownArg::Markdown(&by)])
                .into_string()
        }
    }
}

/// `taskAddedMarkdown`.
pub fn task_added(title: &str, assignee_name: Option<&str>) -> String {
    match assignee_name {
        Some(name) => line(
            &["📋 Added the task **", "** and assigned it to **", "**."],
            &[title, name],
        ),
        None => line(&["📋 Added the task **", "**."], &[title]),
    }
}

/// `taskDoneMarkdown`.
pub fn task_done(title: &str) -> String {
    line(&["☑️ Completed the task **", "**."], &[title])
}

/// `taskReopenedMarkdown`.
pub fn task_reopened(title: &str) -> String {
    line(&["↩️ Reopened the task **", "**."], &[title])
}

/// `taskAssignedMarkdown`.
pub fn task_assigned(title: &str, assignee_name: Option<&str>) -> String {
    match assignee_name {
        Some(name) => line(
            &["👤 Assigned the task **", "** to **", "**."],
            &[title, name],
        ),
        None => line(&["👤 Unassigned the task **", "**."], &[title]),
    }
}

/// `taskDeletedMarkdown`.
pub fn task_deleted(title: &str) -> String {
    line(&["🗑️ Deleted the task **", "**."], &[title])
}

/// `evidenceAddedMarkdown`: a file by its SHA-256, a link by its address.
pub fn evidence_added(name: &str, sha256: Option<&str>, url: Option<&str>) -> String {
    let (literals, kept_by) = if let Some(sha256) = sha256 {
        (
            ["🗄️ Added the file **", "** as evidence. SHA-256 ", "."],
            sha256,
        )
    } else if let Some(url) = url {
        (["🔗 Added the link **", "** as evidence: ", "."], url)
    } else {
        return line(&["🗄️ Added **", "** as evidence."], &[name]);
    };
    let kept_by = FeedMarkdown::code(kept_by);
    FeedMarkdown::template(
        &literals,
        &[MarkdownArg::Text(name), MarkdownArg::Markdown(&kept_by)],
    )
    .into_string()
}

/// `evidenceRemovedMarkdown`.
pub fn evidence_removed(name: &str) -> String {
    line(&["🗑️ Removed **", "** from the evidence."], &[name])
}

/// `pullRequestLinkedMarkdown`: the pull request one click away, named as a person names it, and
/// that OneUptime follows it to its deploy. Node's line went on to say OneUptime then checks the
/// attack is turned away; this server does not check a case's steps yet
/// (`SecurityCases:CheckResponseSteps`, #14511), so the line does not say so.
pub fn pull_request_linked(name: &str, url: &str) -> String {
    let link = FeedMarkdown::link(MarkdownArg::Text(name), url);
    FeedMarkdown::template(
        &[
            "🔗 Linked the pull request ",
            " as this case's fix. OneUptime follows it to its deploy.",
        ],
        &[MarkdownArg::Markdown(&link)],
    )
    .into_string()
}

/// `pullRequestShippedMarkdown`: the pull request one click away, and the deploy that shipped it
/// as the deploy names itself ("version 2.4.1", "commit 1a2b3c4").
pub fn pull_request_shipped(name: &str, url: &str, deploy: &str) -> String {
    let link = FeedMarkdown::link(MarkdownArg::Text(name), url);
    FeedMarkdown::template(
        &["🚀 The pull request ", " shipped in ", "."],
        &[MarkdownArg::Markdown(&link), MarkdownArg::Text(deploy)],
    )
    .into_string()
}

/// `pullRequestUnlinkedMarkdown`.
pub fn pull_request_unlinked(name: &str) -> String {
    line(
        &["🔗 Took the pull request **", "** off this case."],
        &[name],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_says_what_was_done_and_keeps_what_people_wrote_as_text() {
        assert_eq!(
            task_added("Call the bank", None),
            "📋 Added the task **Call the bank**."
        );
        assert_eq!(
            task_added("Call the bank", Some("Ada")),
            "📋 Added the task **Call the bank** and assigned it to **Ada**."
        );
        assert_eq!(
            task_assigned("Call the bank", None),
            "👤 Unassigned the task **Call the bank**."
        );
        assert_eq!(
            evidence_added("dump.pcap", Some("ab12"), None),
            "🗄️ Added the file **dump.pcap** as evidence. SHA-256 `ab12`."
        );
        assert_eq!(
            evidence_added("Ticket", None, Some("https://tickets.example/7")),
            "🔗 Added the link **Ticket** as evidence: `https://tickets.example/7`."
        );
        assert_eq!(
            evidence_added("It", None, None),
            "🗄️ Added **It** as evidence."
        );
        // A title that reads as a link is kept as the text it is: its brackets are escaped.
        let done = task_done("[x](https://evil.example)");
        assert!(
            done.starts_with("☑️ Completed the task **\\[x\\]("),
            "{done}"
        );
    }
}
