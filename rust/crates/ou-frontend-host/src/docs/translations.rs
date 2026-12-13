//! Which languages a docs page is written in (Utils/Translations.ts): English,
//! then each language whose copy is a translation, not the English page left
//! in its folder. A page's translated addresses name only these.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex_automata::meta::Regex;

/// The comment a copy left to be translated later may carry.
pub const UNTRANSLATED_PAGE_MARKER: &str = "TODO(i18n)";

/// Where the settings reference's generated part starts (SettingFiles.ts
/// `REFERENCE_MARKER`): what follows it is no one's writing.
pub const REFERENCE_MARKER: &str = "<!-- Everything below is made by npm run generate-settings from packages/Common/Server/Config/Settings.ts: change it there. -->";

/// A line reads as a sentence when it has at least this many letters, in any script.
const SENTENCE_LETTERS: usize = 20;

/// Lines that are not prose: table rows, components, tabs and comments.
const NOT_PROSE_PREFIXES: &[&str] = &["|", ":::", "@tab", "<!--"];

/// What JavaScript's `\s` matches, as a class's contents.
const JS_SPACE: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// Whether `c` is white space to JavaScript (its `\s`, and what `trim()` takes).
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `text` as JavaScript's `trim()` leaves it.
fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// The part of a page someone wrote (getWrittenPart): all of it but the
/// settings reference's generated list.
pub fn written_part(markdown: &str) -> &str {
    markdown
        .find(REFERENCE_MARKER)
        .map_or(markdown, |at| markdown.get(..at).unwrap_or(markdown))
}

/// The patterns a line is read with.
struct Patterns {
    /// `NON_ASCII_LETTER`: one letter, in any script.
    letter: Regex,
    /// `BLOCKQUOTE_MARKERS`.
    blockquote: Regex,
    /// `NOT_WORDS`: what a line holds that is not words, each with the text it cannot be
    /// without.
    not_words: Vec<(&'static str, Regex)>,
}

/// The patterns, built once: none if one did not build, and then no line is a sentence.
static PATTERNS: LazyLock<Option<Patterns>> = LazyLock::new(Patterns::build);

impl Patterns {
    fn build() -> Option<Self> {
        Some(Self {
            letter: Regex::new(r"^\p{L}$").ok()?,
            blockquote: Regex::new(&format!("^(?:>[{JS_SPACE}]*)+")).ok()?,
            not_words: vec![
                ("`", Regex::new(r"`[^`\n]*`").ok()?),
                ("](", Regex::new(&format!(r"\]\([^){JS_SPACE}]*\)")).ok()?),
                ("://", Regex::new(&format!("https?://[^{JS_SPACE}]+")).ok()?),
                ("{{", Regex::new(r"\{\{[^}\n]*\}\}").ok()?),
            ],
        })
    }

    /// Whether a UTF-16 unit is a letter, as `hasSentenceLetters` reads one: half of a
    /// character beyond the BMP is none.
    fn is_letter(&self, unit: u16) -> bool {
        let Some(c) = char::from_u32(u32::from(unit)) else {
            return false;
        };
        let mut text = [0; 4];
        let text: &str = c.encode_utf8(&mut text);
        c.is_ascii_alphabetic() || (!c.is_ascii() && self.letter.is_match(text))
    }

    /// Whether `text` holds enough letters to be a sentence, counting no further.
    fn has_sentence_letters(&self, text: &str) -> bool {
        text.encode_utf16()
            .filter(|unit| self.is_letter(*unit))
            .nth(SENTENCE_LETTERS - 1)
            .is_some()
    }

    /// Whether a line is a sentence: long enough, prose, and with enough letters once
    /// its code, links, addresses and placeholders are taken out.
    fn is_sentence(&self, line: &str) -> bool {
        let is_prose = !NOT_PROSE_PREFIXES
            .iter()
            .any(|prefix| line.starts_with(prefix));
        if line.encode_utf16().count() < SENTENCE_LETTERS || !is_prose {
            return false;
        }
        let mut words = line.to_string();
        for (holds, pattern) in &self.not_words {
            if words.contains(holds) {
                words = replace_all(pattern, &words, " ");
            }
        }
        self.has_sentence_letters(&words)
    }

    /// The lines of `markdown` that are sentences, as they are written (getSentences):
    /// outside code samples, each without its quote markers.
    fn sentences(&self, markdown: &str) -> Vec<String> {
        let mut sentences = Vec::new();
        // The fence of the code sample the line is in.
        let mut open_fence: Option<String> = None;
        for raw_line in markdown.split('\n') {
            let mut line = js_trim(raw_line).to_string();
            if line.starts_with('>') {
                line = replace_all(&self.blockquote, &line, "");
            }
            let fence = fence_of(&line);
            if let Some(open) = &open_fence {
                // Closed by a fence of the same character, as long or longer, alone.
                let closes = fence.as_ref().is_some_and(|(run, rest)| {
                    let same_mark = run.chars().next() == open.chars().next();
                    same_mark && run.len() >= open.len() && js_trim(rest).is_empty()
                });
                if closes {
                    open_fence = None;
                }
                continue;
            }
            if let Some((run, _)) = fence {
                open_fence = Some(run);
                continue;
            }
            if self.is_sentence(&line) {
                sentences.push(line);
            }
        }
        sentences
    }
}

/// A code fence's run and what follows it on its line (`FENCE`): three or more of one
/// of `` ` `` and `~`, taken whole, then the rest of the line.
fn fence_of(line: &str) -> Option<(String, String)> {
    let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let length = line.chars().take_while(|c| *c == mark).count();
    let (run, rest) = line.split_at_checked(length).filter(|_| length >= 3)?;
    // JavaScript's `.` stops at these, so a line holding one is no fence.
    let is_one_line = !rest.contains(['\r', '\u{2028}', '\u{2029}']);
    is_one_line.then(|| (run.to_string(), rest.to_string()))
}

/// `text` with each match of `pattern` replaced by `with`, as a global `replace` does.
fn replace_all(pattern: &Regex, text: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for found in pattern.find_iter(text) {
        out.push_str(text.get(last..found.start()).unwrap_or_default());
        out.push_str(with);
        last = found.end();
    }
    out.push_str(text.get(last..).unwrap_or_default());
    out
}

/// The lines of `markdown` that are sentences (getSentences).
pub fn sentences(markdown: &str) -> Vec<String> {
    PATTERNS
        .as_ref()
        .map_or_else(Vec::new, |patterns| patterns.sentences(markdown))
}

/// The English page, read once for every language's copy to be held to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnglishPage {
    markdown: String,
    sentences: HashSet<String>,
}

impl EnglishPage {
    /// The English page written as `markdown`.
    pub fn read(markdown: &str) -> Self {
        Self {
            markdown: markdown.to_string(),
            sentences: sentences(markdown).into_iter().collect(),
        }
    }

    /// Whether a language's copy is this page rather than a translation of it
    /// (isCopyOf): it is the page itself, it says it is still to be translated, or
    /// more than half of its sentences are this page's.
    pub fn is_copied_by(&self, copy: &str) -> bool {
        if copy == self.markdown || copy.contains(UNTRANSLATED_PAGE_MARKER) {
            return true;
        }
        let copied = sentences(written_part(copy));
        if copied.is_empty() {
            // Nothing to compare but the page itself.
            return js_trim(copy) == js_trim(&self.markdown);
        }
        let shared = copied
            .iter()
            .filter(|sentence| self.sentences.contains(*sentence))
            .count();
        shared * 2 > copied.len()
    }
}
