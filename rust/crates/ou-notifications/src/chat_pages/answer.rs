//! What the person who paged is told, only them.

use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};

use super::about::PageSubject;
use super::join_names;
use crate::chat_answers::{bold_link, ChatAnswer};
use crate::on_call_pages::{PageResult, PagedPerson};

/// What they see at once, before the page makes anything: "📟 Paging **Ada** about a new alert…".
/// A page can take a few seconds, and a command that seems to do nothing is run again.
pub(crate) fn paging(names: &[String], subject: &PageSubject) -> ChatAnswer {
    let them = ["them".to_owned()];
    let names = if names.is_empty() { &them } else { names };
    let words = subject.words();
    ChatAnswer {
        markdown: FeedMarkdown::template(
            &["📟 Paging ", " ", "…"],
            &[
                MarkdownArg::Markdown(&bold_names(names)),
                MarkdownArg::Text(&words),
            ],
        )
        .into_string(),
        text: format!("Paging {} {words}…", join_names(names)),
    }
}

/// Where the page was asked for, and what is shown there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shown {
    /// In no conversation the page could be shown in.
    Nowhere,
    /// OneUptime could not post its progress in the conversation.
    NotHere,
    /// The run of the people paged is shown there.
    Here,
}

/// What the place they paged from does not show: who was paged, the policies the page started -
/// their runs follow there once they start - and who was not paged and why.
pub(super) fn paged(
    result: &PageResult,
    record_link: Option<&str>,
    message: &str,
    shown: Shown,
    product_name: &str,
) -> ChatAnswer {
    let label = result.record.label.as_str();
    let record = bold_link(label, record_link);
    let message = message.trim();
    let quoted = if message.is_empty() {
        FeedMarkdown::template(&[""], &[])
    } else {
        FeedMarkdown::template(&[": “", "”"], &[MarkdownArg::Text(message)])
    };
    let (icon, as_observers) = if result.is_observer_page {
        ("👀", " as observers")
    } else {
        ("📟", "")
    };
    let mut lines: Vec<MarkdownText> = Vec::new();
    let mut text: Vec<String> = Vec::new();

    // Shown there, their run says who was paged.
    let says_who = !result.paged.is_empty() && shown != Shown::Here;
    if says_who {
        let (who, plain_who) = paged_who(&result.paged);
        lines.push(FeedMarkdown::template(
            &[
                &format!("{icon} Paged "),
                &format!("{as_observers} about "),
                "",
                "",
            ],
            &[&who, &record, &quoted].map(MarkdownArg::Markdown),
        ));
        text.push(format!("Paged {plain_who}{as_observers} about {label}"));
    }
    let policies: Vec<String> = result
        .started_policies
        .iter()
        .map(|policy| policy.name.clone())
        .collect();
    let is_one = policies.len() == 1;
    if !policies.is_empty() {
        let noun = if is_one {
            "on-call policy"
        } else {
            "on-call policies"
        };
        let names = bold_names(&policies);
        lines.push(if says_who {
            FeedMarkdown::template(
                &[&format!("Started {noun} "), &format!("{as_observers} too.")],
                &[MarkdownArg::Markdown(&names)],
            )
        } else {
            FeedMarkdown::template(
                &[
                    &format!("{icon} Started {noun} "),
                    &format!("{as_observers} for "),
                    "",
                    "",
                ],
                &[&names, &record, &quoted].map(MarkdownArg::Markdown),
            )
        });
        text.push(format!(
            "Started {noun} {}{as_observers} for {label}",
            join_names(&policies)
        ));
    }
    let is_nobody_paged = result.paged.is_empty() && policies.is_empty();
    if lines.is_empty() {
        let who = if is_nobody_paged {
            "Nobody"
        } else {
            "Not everyone you picked"
        };
        lines.push(FeedMarkdown::template(
            &[&format!("⚠️ {who} was paged about "), "", ""],
            &[&record, &quoted].map(MarkdownArg::Markdown),
        ));
        text.push(format!("{who} was paged about {label}"));
    }
    let sentences: Vec<MarkdownArg<'_>> = result
        .left_out
        .iter()
        .chain(&result.not_paged)
        .map(|why| MarkdownArg::Text(why))
        .collect();
    if !sentences.is_empty() {
        lines.push(FeedMarkdown::bullet_list(&sentences, None));
    }
    if let Some(next) = what_follows(result, shown, is_nobody_paged, product_name) {
        lines.push(FeedMarkdown::template(
            &["", ""],
            &[MarkdownArg::Text(&next)],
        ));
    }
    let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    ChatAnswer {
        markdown: FeedMarkdown::join(&lines, "\n\n").into_string(),
        text: text.join(". "),
    }
}

/// Where the page's progress is to be followed, or what to do when it reached nobody.
fn what_follows(
    result: &PageResult,
    shown: Shown,
    is_nobody_paged: bool,
    product_name: &str,
) -> Option<String> {
    if is_nobody_paged {
        return Some("Check who is on call, or page someone yourself.".to_owned());
    }
    if shown == Shown::NotHere && result.run_id.is_some() {
        let noun = result.record.kind.noun();
        return Some(format!(
            "{product_name} can't post in this conversation, so the page's progress isn't shown here. Follow it on the {noun}."
        ));
    }
    match (shown, result.started_policies.len()) {
        (Shown::Nowhere, _) | (_, 0) => None,
        (_, 1) => Some("The policy's progress follows here as it pages.".to_owned()),
        _ => Some("Each policy's progress follows here as it pages.".to_owned()),
    }
}

/// Whom a page paged, as Markdown and as text: the people of one team together, after it, in the
/// order they were paged - "**Platform** (Ada and Grace) and **Alan**".
fn paged_who(paged: &[PagedPerson]) -> (MarkdownText, String) {
    let mut entries: Vec<(Option<&str>, Vec<&str>)> = Vec::new();
    for person in paged {
        let team = person
            .team
            .as_deref()
            .map(str::trim)
            .filter(|team| !team.is_empty());
        match entries
            .iter_mut()
            .find(|(own, _)| team.is_some() && *own == team)
        {
            Some((_, names)) => names.push(&person.name),
            None => entries.push((team, vec![&person.name])),
        }
    }
    let mut markdown = Vec::new();
    let mut text = Vec::new();
    for (team, names) in entries {
        let names = join_names(&names);
        match team {
            Some(team) => {
                markdown.push(FeedMarkdown::template(
                    &["**", "** (", ")"],
                    &[MarkdownArg::Text(team), MarkdownArg::Text(&names)],
                ));
                text.push(format!("{team} ({names})"));
            }
            None => {
                markdown.push(bold(&names));
                text.push(names);
            }
        }
    }
    (join_markdown(&markdown), join_names(&text))
}

fn bold(name: &str) -> MarkdownText {
    FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(name)])
}

/// "**A**, **B** and **C**".
fn bold_names(names: &[String]) -> MarkdownText {
    let names: Vec<MarkdownText> = names.iter().map(|name| bold(name)).collect();
    join_markdown(&names)
}

/// "A, B and C".
fn join_markdown(items: &[MarkdownText]) -> MarkdownText {
    let args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
    match args.split_last() {
        Some((last, before)) if !before.is_empty() => {
            let before = FeedMarkdown::join(before, ", ");
            FeedMarkdown::template(&["", " and ", ""], &[MarkdownArg::Markdown(&before), *last])
        }
        _ => FeedMarkdown::join(&args, ""),
    }
}
