//! Web addresses that stand in a text by themselves, as links: the Dashboard shows them so, and
//! the parser knows only those in angle brackets.

use super::{is_js_whitespace, Event, Tag, TagEnd, HELD_OPEN_MARK};
use pulldown_cmark::{CowStr, LinkType};
use std::collections::VecDeque;
use std::iter::Peekable;
use std::ops::Range;

/// What the parser read in `markdown`, and where, with each such address as a link.
pub(crate) fn as_links<'a, I>(markdown: &'a str, read: I) -> AsLinks<'a, I>
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    AsLinks {
        markdown,
        read: read.peekable(),
        ready: VecDeque::new(),
        kept_as_text: 0,
    }
}

pub(crate) struct AsLinks<'a, I: Iterator<Item = (Event<'a>, Range<usize>)>> {
    markdown: &'a str,
    read: Peekable<I>,
    /// What comes before the next that was read.
    ready: VecDeque<Event<'a>>,
    /// How many links, pictures and code blocks are open: an address in one stays text.
    kept_as_text: usize,
}

impl<'a, I: Iterator<Item = (Event<'a>, Range<usize>)>> Iterator for AsLinks<'a, I> {
    type Item = Event<'a>;

    fn next(&mut self) -> Option<Event<'a>> {
        if let Some(event) = self.ready.pop_front() {
            return Some(event);
        }
        let (event, range) = self.read.next()?;
        match &event {
            Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::CodeBlock(_)) => {
                self.kept_as_text += 1;
            }
            Event::End(TagEnd::Link | TagEnd::Image | TagEnd::CodeBlock) => {
                self.kept_as_text = self.kept_as_text.saturating_sub(1);
            }
            Event::Text(text)
                if self.kept_as_text == 0 && self.markdown.get(range.clone()) == Some(&**text) =>
            {
                self.read_text(range);
                return self.ready.pop_front();
            }
            _ => {}
        }
        Some(event)
    }
}

impl<'a, I: Iterator<Item = (Event<'a>, Range<usize>)>> AsLinks<'a, I> {
    /// Reads the text that begins with `first`. The parser gives it in pieces, each up to a
    /// character that could have been Markdown.
    fn read_text(&mut self, first: Range<usize>) {
        let (markdown, start, mut end) = (self.markdown, first.start, first.end);
        while let Some((Event::Text(piece), range)) = self.read.peek() {
            if range.start != end || markdown.get(range.clone()) != Some(&**piece) {
                break;
            }
            end = range.end;
            self.read.next();
        }
        let text = markdown.get(start..end).unwrap_or_default();

        // A character that is escaped, or emphasis, ends the text but not the address before it.
        // A link to its beginning would lead to somewhere else.
        let next = markdown.get(end..).and_then(|rest| rest.chars().next());
        let is_cut = next.is_some_and(|next| !is_js_whitespace(next) && next != '<')
            && matches!(
                self.read.peek(),
                Some((Event::Start(_) | Event::Text(_) | Event::Code(_), _))
            );
        let (mut written, mut looked_at) = (0, 0);
        while let Some(found) = address_after(text, looked_at) {
            looked_at = found.word_end;
            let address = &text[found.at.clone()];
            // What was held back from the parser inside it can be the rest of its line.
            if (is_cut && looked_at == text.len()) || address.contains(HELD_OPEN_MARK) {
                continue;
            }
            let dest_url = if starts_with(address, "www.") {
                CowStr::from(format!("http://{address}"))
            } else {
                CowStr::from(address)
            };
            if written < found.at.start {
                self.ready
                    .push_back(Event::Text(text[written..found.at.start].into()));
            }
            self.ready.push_back(Event::Start(Tag::Link {
                link_type: LinkType::Autolink,
                dest_url,
                title: CowStr::from(""),
                id: CowStr::from(""),
            }));
            self.ready.push_back(Event::Text(address.into()));
            self.ready.push_back(Event::End(TagEnd::Link));
            written = found.at.end;
        }
        if written < text.len() || text.is_empty() {
            self.ready.push_back(Event::Text(text[written..].into()));
        }
    }
}

struct Address {
    at: Range<usize>,
    /// Where the word ends that begins with it: what closes a sentence or a bracket after an
    /// address is not part of it.
    word_end: usize,
}

/// The first web address in `text` that begins at `from` or later.
fn address_after(text: &str, from: usize) -> Option<Address> {
    let mut before = text[..from].chars().next_back();
    let mut start = from;
    while let Some(first) = text[start..].chars().next() {
        let word = &text[start..];
        let is_inside_a_word = before.is_some_and(char::is_alphanumeric);
        let beginning = ["https://", "http://", "www."]
            .into_iter()
            .find(|beginning| !is_inside_a_word && starts_with(word, beginning));
        let names_a_host = |beginning: &str| {
            let host = word[beginning.len()..].chars().next();
            host.is_some_and(char::is_alphanumeric)
        };
        if beginning.is_some_and(names_a_host) {
            let length = word
                .find(|ch: char| is_js_whitespace(ch) || ch == '<')
                .unwrap_or(word.len());
            let address = without_what_closes(&word[..length]);
            return Some(Address {
                at: start..start + address.len(),
                word_end: start + length,
            });
        }
        before = Some(first);
        start += first.len_utf8();
    }
    None
}

/// Whether `text` starts with `beginning`, in capitals or not.
pub(crate) fn starts_with(text: &str, beginning: &str) -> bool {
    let start = text.as_bytes().get(..beginning.len());
    start.is_some_and(|start| start.eq_ignore_ascii_case(beginning.as_bytes()))
}

/// `word` without the punctuation at its end, and without a bracket that closes what was opened
/// before it.
fn without_what_closes(word: &str) -> &str {
    let (opened, closed) = (word.matches('(').count(), word.matches(')').count());
    let mut unopened = closed.saturating_sub(opened);
    word.trim_end_matches(|ch: char| match ch {
        ')' if unopened > 0 => {
            unopened -= 1;
            true
        }
        _ => matches!(
            ch,
            '?' | '!' | '.' | ',' | ':' | ';' | '*' | '_' | '~' | '\'' | '"'
        ),
    })
}
