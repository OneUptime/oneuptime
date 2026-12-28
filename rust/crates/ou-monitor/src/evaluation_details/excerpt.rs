//! A short part of a response around what a filter matched, without its secrets
//! (`ResponseExcerpt.ts`). A page of megabytes may have opened an incident for one word in it:
//! that word and a few lines around it are kept, never the page.

use crate::evidence_redaction::{redact_text, sensitive_json_values, EVIDENCE_REDACTED};
use ou_monitor_text::json_text::json_path_at;
use serde::Serialize;
use std::ops::Range;

/// How many characters are kept on each side of the match, and of the match itself.
const CONTEXT_CHARS: usize = 160;
const MATCH_CHARS: usize = 200;
/// How many are kept of the start of a response in which there is nothing to point at.
const START_CHARS: usize = 320;
/// The rules that mask secrets read more than is kept: they see each word near the cut whole.
const MASKED_CONTEXT_CHARS: usize = 4 * CONTEXT_CHARS;
/// How far what they read grows to end between two words.
const MAX_WORD_CHARS: usize = 4_096;
/// They know a secret by what is before it, "Bearer" or "password:": so many words, each of at
/// most so many characters, and what is before the first of them.
const LEADING_WORDS: usize = 2;
const MAX_LEADING_WORD_CHARS: usize = 128;
const MAX_LEADING_SEPARATORS: usize = 8;

/// The match with what is before and after it. Without a match, `after` is how the response
/// begins.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Excerpt {
    before: String,
    r#match: String,
    after: String,
    is_cut_at_start: bool,
    is_cut_at_end: bool,
}

/// What a filter matched in a response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Match {
    /// The field of a JSON response that it is in.
    pub(super) path: Option<String>,
    /// None when it is part of a secret.
    pub(super) excerpt: Option<Excerpt>,
}

/// The first place of a response that has `wanted`; `None` when it does not have it.
pub(super) fn excerpt_around(text: &str, wanted: &str) -> Option<Match> {
    let found = text.find(wanted).filter(|_| !wanted.is_empty())?;
    let wanted = &wanted[..chars_end(wanted, MATCH_CHARS)];
    let found_end = found + wanted.len();
    let secrets = sensitive_json_values(text);
    let path = secrets.as_ref().and_then(|_| json_path_at(text, found));

    let start = chars_start(&text[..found], MASKED_CONTEXT_CHARS);
    let start = before_leading_words(text, word_start(text, start));
    let end = found_end + chars_end(&text[found_end..], MASKED_CONTEXT_CHARS);
    let end = word_end(text, end);
    let masked = masked_part(text, &secrets.unwrap_or_default(), start..end);

    // A secret is only ever masked as a whole: a match that is a part of one is gone.
    let places = masked.char_indices().map(|(at, _)| at);
    let located = places
        .filter(|at| masked[*at..].starts_with(wanted))
        .min_by_key(|at| at.abs_diff(found - start));
    let Some(located) = located else {
        return Some(Match {
            path,
            excerpt: None,
        });
    };
    let located_end = located + wanted.len();
    let from = chars_start(&masked[..located], CONTEXT_CHARS);
    let from = outside_a_mask(&masked, from).end.min(located);
    let to = located_end + chars_end(&masked[located_end..], CONTEXT_CHARS);
    let to = outside_a_mask(&masked, to).start.max(located_end);
    let before = with_single_blanks(&masked[from..located]);
    let after = with_single_blanks(&masked[located_end..to]);
    Some(Match {
        path,
        excerpt: Some(Excerpt {
            before: before.trim_start().to_string(),
            r#match: with_single_blanks(wanted),
            after: after.trim_end().to_string(),
            is_cut_at_start: start + from > 0,
            is_cut_at_end: to < masked.len() || end < text.len(),
        }),
    })
}

/// How a response begins, which says what came back instead of what was wanted. `None` when it is
/// empty.
pub(super) fn excerpt_of_start(text: &str) -> Option<Excerpt> {
    if text.trim().is_empty() {
        return None;
    }
    let end = word_end(text, chars_end(text, START_CHARS + MASKED_CONTEXT_CHARS));
    let secrets = sensitive_json_values(text).unwrap_or_default();
    let masked = masked_part(text, &secrets, 0..end);
    let to = outside_a_mask(&masked, chars_end(&masked, START_CHARS)).start;
    Some(Excerpt {
        after: with_single_blanks(&masked[..to]).trim().to_string(),
        is_cut_at_end: to < masked.len() || end < text.len(),
        ..Excerpt::default()
    })
}

/// A part of a text with its secrets masked, also one that only begins or ends in it.
fn masked_part(text: &str, secrets: &[Range<usize>], part: Range<usize>) -> String {
    let mut masked = String::with_capacity(part.len());
    let mut copied = part.start;
    let is_in_it = |secret: &&Range<usize>| secret.end > part.start && secret.start < part.end;
    for secret in secrets.iter().filter(is_in_it) {
        masked.push_str(&text[copied..secret.start.max(copied)]);
        masked.push_str(EVIDENCE_REDACTED);
        copied = secret.end.min(part.end);
    }
    masked.push_str(&text[copied..part.end]);
    redact_text(&masked)
}

/// Where the last `count` characters of `text` begin.
fn chars_start(text: &str, count: usize) -> usize {
    let last = text.char_indices().rev().take(count).last();
    last.map_or(text.len(), |(at, _)| at)
}

/// Where the first `count` characters of `text` end.
fn chars_end(text: &str, count: usize) -> usize {
    text.char_indices()
        .nth(count)
        .map_or(text.len(), |(at, _)| at)
}

/// Whether a character is between words: no token, key or address has one of these in it.
fn is_between_words(letter: char) -> bool {
    " \t\n\r\"',{}[]<>;&()|".contains(letter)
}

/// The start of the word that `at` is in.
fn word_start(text: &str, at: usize) -> usize {
    before_run(text, at, MAX_WORD_CHARS, |letter| !is_between_words(letter))
}

/// The end of the word that `at` is in.
fn word_end(text: &str, at: usize) -> usize {
    let word = text[at..].chars().take(MAX_WORD_CHARS);
    let word = word.take_while(|letter| !is_between_words(*letter));
    at + word.map(char::len_utf8).sum::<usize>()
}

/// Moves a start back over the words before it, and over the quotation mark that may be before
/// the first of them.
fn before_leading_words(text: &str, start: usize) -> usize {
    let first = (0..LEADING_WORDS).fold(start, |at, _| {
        let at = before_run(text, at, usize::MAX, is_between_words);
        before_run(text, at, MAX_LEADING_WORD_CHARS, |letter| {
            !is_between_words(letter)
        })
    });
    before_run(text, first, MAX_LEADING_SEPARATORS, is_between_words)
}

/// Where the characters of a kind begin that end at `at`, at most so many of them.
fn before_run(text: &str, at: usize, most: usize, is_of_kind: impl Fn(char) -> bool) -> usize {
    let run = text[..at].chars().rev().take(most);
    let run = run.take_while(|letter| is_of_kind(*letter));
    at - run.map(char::len_utf8).sum::<usize>()
}

/// `at`, or the start and the end of the mask that it would cut in two.
fn outside_a_mask(text: &str, at: usize) -> Range<usize> {
    let mut masks = text.match_indices(EVIDENCE_REDACTED);
    let cut = masks.find(|(start, mask)| *start < at && at < start + mask.len());
    cut.map_or(at..at, |(start, mask)| start..start + mask.len())
}

/// Every run of white space as one blank, also at the start and the end: the match may follow it.
fn with_single_blanks(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for letter in text.chars() {
        if !letter.is_whitespace() {
            line.push(letter);
        } else if !line.ends_with(' ') {
            line.push(' ');
        }
    }
    line
}
