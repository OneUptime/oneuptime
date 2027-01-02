//! Links that name their address, `[the runbook][1]` with `[1]: https://…` further down, made
//! links that hold it, `[the runbook](https://…)`. Slack, Microsoft Teams and Matrix know no other.

use std::borrow::Cow;
use std::ops::Range;

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag};

use crate::email::bare_addresses::starts_with;
use crate::escape::encode_link_address;
use crate::nesting::with_few_levels;

/// `markdown` with the address of each link and image in its place, and without the lines that
/// gave these addresses. What stands in code stays as it was typed, and so does a name whose
/// address is no page and no mailbox.
pub fn with_addresses_in_place(markdown: &str) -> Cow<'_, str> {
    if !markdown.contains("]:") {
        return Cow::Borrowed(markdown);
    }
    addresses_in_place(&with_few_levels(markdown)).map_or(Cow::Borrowed(markdown), Cow::Owned)
}

/// `None` where no link in `markdown` names its address.
fn addresses_in_place(markdown: &str) -> Option<String> {
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut events = Parser::new_ext(markdown, options).into_offset_iter();
    // What comes in the place of what: an address, or nothing for a line that goes.
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    while let Some((event, at)) = events.next() {
        let Event::Start(Tag::Link { link_type, id, .. } | Tag::Image { link_type, id, .. }) =
            event
        else {
            continue;
        };
        let Some(name) = name_of(markdown, &at, link_type) else {
            continue;
        };
        let Some(given) = events.reference_definitions().get(&id) else {
            continue;
        };
        if let Some(address) = address_to_follow(&given.dest) {
            edits.push((name, format!("({address})")));
            edits.push((lines_of(markdown, &given.span), String::new()));
        }
    }
    if edits.is_empty() {
        return None;
    }
    edits.sort_by_key(|(at, _)| (at.start, at.end));
    let mut text = String::with_capacity(markdown.len());
    let mut from = 0;
    for (at, instead) in edits {
        // A line that gives the address of several links goes once.
        let Some(kept) = markdown.get(from..at.start) else {
            continue;
        };
        text.push_str(kept);
        text.push_str(&instead);
        from = at.end;
        if instead.is_empty() {
            // Of the blank lines around it one stays, and none at the end.
            let rest = markdown[from..].trim_start_matches('\n');
            if rest.is_empty() {
                text.truncate(text.trim_end().len());
                from = markdown.len();
            } else if text.is_empty() || text.ends_with("\n\n") {
                from = markdown.len() - rest.len();
            }
        }
    }
    text.push_str(&markdown[from..]);
    Some(text)
}

/// Where the link at `at` names its address, behind its words: `[1]`, `[]`, or nothing where the
/// words are the name. `None` for a link that holds its address.
fn name_of(markdown: &str, at: &Range<usize>, link_type: LinkType) -> Option<Range<usize>> {
    let link = &markdown[at.clone()];
    match link_type {
        LinkType::Shortcut => Some(at.end..at.end),
        LinkType::Collapsed => {
            let words = at.start + link.strip_suffix("[]").unwrap_or(link).len();
            let has_brackets = markdown[words..].starts_with("[]");
            Some(words..words + 2 * usize::from(has_brackets))
        }
        LinkType::Reference => {
            // A bracket in a name is escaped.
            let (words, _) = link.rmatch_indices('[').find(|(bracket, _)| {
                let before = link[..*bracket].bytes().rev();
                let escapes = before.take_while(|byte| *byte == b'\\').count();
                escapes.is_multiple_of(2)
            })?;
            Some(at.start + words..at.end)
        }
        _ => None,
    }
}

/// `address` as a link holds it, if it is one to follow from a chat: a page's or a mailbox's.
fn address_to_follow(address: &str) -> Option<String> {
    let is_followed = ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| starts_with(address, scheme));
    // In a table, a `|` would end the cell.
    is_followed.then(|| encode_link_address(address).replace('|', "%7C"))
}

/// The lines that give an address, where nothing else stands on them.
fn lines_of(markdown: &str, given: &Range<usize>) -> Range<usize> {
    let before = markdown[..given.start].trim_end_matches([' ', '\t']);
    if !before.is_empty() && !before.ends_with('\n') {
        return given.clone();
    }
    let behind = &markdown[given.end..];
    let line_end = behind.find('\n').map_or(behind.len(), |at| at + 1);
    before.len()..given.end + line_end
}
