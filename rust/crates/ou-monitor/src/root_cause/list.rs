//! The lines and numbered lists a reason is written with.

use super::entry::Entry;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText, NumberedListItem};

/// How many resources a list names before it only counts the rest.
const MAX_RESOURCES_LISTED: usize = 10;

/// `- Cluster: ` and what it is, as text.
pub(super) fn text_line(label: &str, value: &str) -> MarkdownText {
    FeedMarkdown::template(&[label, ""], &[MarkdownArg::Text(value)])
}

/// `- Cluster: ` and what it is, which is Markdown already.
pub(super) fn line(label: &str, value: &MarkdownText) -> MarkdownText {
    FeedMarkdown::template(&[label, ""], &[MarkdownArg::Markdown(value)])
}

/// `- Metric: ` and a name that telemetry gave, in a code span.
pub(super) fn code_line(label: &str, value: &str) -> MarkdownText {
    line(label, &FeedMarkdown::code(value))
}

pub(super) fn joined(parts: &[MarkdownText], separator: &str) -> MarkdownText {
    let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&parts, separator)
}

/// Names of telemetry, each in a code span.
pub(super) fn codes<'a>(names: impl IntoIterator<Item = &'a str>) -> MarkdownText {
    let names: Vec<MarkdownText> = names.into_iter().map(FeedMarkdown::code).collect();
    joined(&names, ", ")
}

/// A section under its heading, a blank line above it.
pub(super) fn section(heading: &str, body: &MarkdownText) -> MarkdownText {
    let parts = [MarkdownArg::Text(heading), MarkdownArg::Markdown(body)];
    FeedMarkdown::template(&["\n\n**", "**\n", ""], &parts)
}

/// `**8.2 GB**`
pub(super) fn bold(value: &str) -> MarkdownText {
    FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(value)])
}

/// One item of a numbered list: what it is, its value, and more of it line by line.
pub(super) struct Item {
    pub(super) title: MarkdownText,
    pub(super) value: MarkdownText,
    pub(super) details: Vec<MarkdownText>,
}

pub(super) fn numbered(items: &[Item]) -> MarkdownText {
    let lines: Vec<MarkdownText> = items
        .iter()
        .map(|item| {
            let parts = [&item.title, &item.value].map(MarkdownArg::Markdown);
            FeedMarkdown::join(&parts, " — ")
        })
        .collect();
    let listed: Vec<NumberedListItem<'_>> = lines
        .iter()
        .zip(items)
        .map(|(line, item)| NumberedListItem {
            line: MarkdownArg::Markdown(line),
            bullets: item.details.iter().map(MarkdownArg::Markdown).collect(),
        })
        .collect();
    FeedMarkdown::numbered_list(&listed)
}

/// The resources a criteria is about, the worst first (`AffectedResourceList.render`). `resources`
/// are the first of `count`; `heading` is what they are together, `noun` the same in a sentence.
pub(super) fn affected(
    (heading, noun): (&str, &str),
    resources: Vec<(Entry, MarkdownText)>,
    count: usize,
) -> MarkdownText {
    let hidden = count.saturating_sub(resources.len());
    let items: Vec<Item> = resources
        .into_iter()
        .map(|(entry, value)| {
            let title = [
                MarkdownArg::Text(&entry.kind),
                MarkdownArg::Markdown(&entry.name),
            ];
            let details = entry.details.iter();
            Item {
                title: FeedMarkdown::template(&["**", "** ", ""], &title),
                value,
                details: details
                    .map(|(label, value)| {
                        let parts = [MarkdownArg::Text(label), MarkdownArg::Markdown(value)];
                        FeedMarkdown::template(&["", ": ", ""], &parts)
                    })
                    .collect(),
            }
        })
        .collect();
    let mut list = numbered(&items);
    if hidden > 0 {
        let hidden = hidden.to_string();
        let parts = [
            MarkdownArg::Markdown(&list),
            MarkdownArg::Text(&hidden),
            MarkdownArg::Text(noun),
        ];
        list = FeedMarkdown::template(&["", "\n\n*... and ", " more ", "*"], &parts);
    }
    let count = count.to_string();
    let parts = [
        MarkdownArg::Text(heading),
        MarkdownArg::Text(&count),
        MarkdownArg::Markdown(&list),
    ];
    FeedMarkdown::template(&["\n\n**", "** (", " total)\n\n", ""], &parts)
}

/// The first of the rows, as many as a list names.
pub(super) fn listed<T>(rows: &[T]) -> &[T] {
    &rows[..rows.len().min(MAX_RESOURCES_LISTED)]
}
