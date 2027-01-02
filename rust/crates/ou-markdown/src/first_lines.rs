//! The first lines of a text that may be long, for a message that links to the rest of it.
//!
//! They are the start of the Markdown as it was written, so its lists, its bold words and its links
//! are what they are in the whole. They end where a line ends or, in a long line, where a word does,
//! and never within a link or a row of a table. Bold words and a code block they end in are closed.

use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::named_links::with_addresses_in_place;
use crate::nesting::with_few_levels;
use crate::plain::without_tags;

/// How many characters the first lines of a text have at most, its marks not counted.
pub const FIRST_LINES_MAX_LENGTH: usize = 300;
/// How many lines they are at most, blank ones not counted.
pub const FIRST_LINES_MAX_COUNT: usize = 5;

/// How much of a line that does not fit is worth showing below others.
const MIN_START_OF_LINE: usize = 40;
/// A word longer than this is a sentence without spaces, as in Japanese, and can end anywhere.
const MAX_WORD_LENGTH: usize = 30;

/// The first lines of `markdown`, where there is more of it; `None` when they are all of it.
pub fn first_lines(markdown: &str) -> Option<String> {
    let markdown = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let markdown = with_few_levels(&markdown);
    let markdown = with_addresses_in_place(&markdown);
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut lines = Lines::of(&markdown);
    for (event, at) in Parser::new_ext(&markdown, options).into_offset_iter() {
        if !lines.take(event, at) {
            return Some(lines.taken());
        }
    }
    None
}

/// A place where the text can end.
struct End {
    at: usize,
    /// What closes the marks that are open there.
    closing: String,
    /// How much of the line it is in stands before it; none where a line ends.
    of_line: usize,
    /// It is right after a heading, which says nothing without what is below it.
    is_after_heading: bool,
}

/// The lines taken so far.
struct Lines<'a> {
    text: &'a str,
    length: usize,
    count: usize,
    /// How much was taken of the line being read; `None` between lines.
    of_line: Option<usize>,
    /// What closes the bold, slanted and struck words being read, the innermost last.
    open_marks: Vec<&'a str>,
    /// What closes the code block being read: nothing where white space alone makes it one.
    open_code: Option<String>,
    /// How many of the parts being read are shown whole or not at all: a link, a row of a table.
    whole_parts: usize,
    after_line: Option<End>,
    in_line: Option<End>,
}

impl<'a> Lines<'a> {
    fn of(text: &'a str) -> Self {
        Self {
            text,
            length: 0,
            count: 0,
            of_line: None,
            open_marks: Vec::new(),
            open_code: None,
            whole_parts: 0,
            after_line: None,
            in_line: None,
        }
    }

    /// Takes what the text goes on with; `false` when there is no room for all of it.
    fn take(&mut self, event: Event<'_>, at: Range<usize>) -> bool {
        match event {
            Event::Start(tag) => return self.start(&tag, at),
            Event::End(tag) => self.end(tag, at),
            Event::SoftBreak | Event::HardBreak => self.end_line(at.start, false),
            Event::Text(code) if self.open_code.is_some() => {
                return self.take_code(&code, at.start)
            }
            Event::Text(words) => return self.take_words(&words, at),
            Event::Code(words) => {
                self.whole_parts += 1;
                if !self.take_words(&words, at.clone()) {
                    return false;
                }
                self.end_whole_part(at.end);
            }
            Event::Html(html) => {
                let has_room = self.take_words(&without_tags(&html), at);
                self.of_line = None;
                return has_room;
            }
            _ => {}
        }
        true
    }

    fn start(&mut self, tag: &Tag<'_>, at: Range<usize>) -> bool {
        match tag {
            Tag::Strong => self.open_marks.push(&self.text[at.end - 2..at.end]),
            Tag::Emphasis => self.open_marks.push(&self.text[at.end - 1..at.end]),
            Tag::Strikethrough => {
                let is_double = self.text[at].ends_with("~~");
                self.open_marks.push(if is_double { "~~" } else { "~" });
            }
            Tag::Link { .. } => self.whole_parts += 1,
            Tag::Image { .. } => {
                self.whole_parts += 1;
                return self.start_line();
            }
            Tag::TableCell => {}
            _ => {
                // An item's own line has no end of its own where a list below it starts.
                self.end_line(at.start, false);
                match tag {
                    Tag::CodeBlock(kind) => self.open_code = Some(self.end_of_code(kind, at.start)),
                    Tag::TableHead | Tag::TableRow | Tag::HtmlBlock => self.whole_parts += 1,
                    _ => {}
                }
            }
        }
        true
    }

    fn end(&mut self, tag: TagEnd, at: Range<usize>) {
        match tag {
            TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => {
                self.open_marks.pop();
                self.can_end_in_line(at.end);
            }
            TagEnd::Link | TagEnd::Image => self.end_whole_part(at.end),
            TagEnd::TableCell => {}
            // It is no table yet: a row has to follow.
            TagEnd::TableHead => {
                self.whole_parts -= 1;
                self.of_line = None;
            }
            TagEnd::TableRow | TagEnd::HtmlBlock => {
                self.whole_parts -= 1;
                self.of_line = None;
                self.can_end_after_line(at.end, false);
            }
            TagEnd::CodeBlock => {
                self.open_code = None;
                self.can_end_after_line(at.end, false);
            }
            TagEnd::Heading(_) => self.end_line(at.end, true),
            TagEnd::Paragraph => {
                let is_heading = is_all_bold(&self.text[at.clone()]);
                self.end_line(at.end, is_heading);
            }
            _ => self.end_line(at.end, false),
        }
    }

    /// Starts a line, unless it was started; `false` when there are enough of them.
    fn start_line(&mut self) -> bool {
        if self.of_line.is_none() {
            if self.count == FIRST_LINES_MAX_COUNT {
                return false;
            }
            self.count += 1;
            self.of_line = Some(0);
        }
        true
    }

    fn end_line(&mut self, at: usize, is_heading: bool) {
        if self.of_line.take().is_some() {
            self.can_end_after_line(at, is_heading);
        }
    }

    fn end_whole_part(&mut self, at: usize) {
        self.whole_parts -= 1;
        self.can_end_in_line(at);
    }

    /// Takes `words`, or their start where there is no room for all of them.
    fn take_words(&mut self, words: &str, at: Range<usize>) -> bool {
        if self.of_line.is_none() && words.trim().is_empty() {
            return true;
        }
        if !self.start_line() {
            return false;
        }
        let start = start_of(words, FIRST_LINES_MAX_LENGTH - self.length);
        let has_room = start.len() == words.len();
        let length = start.chars().count();
        self.length += length;
        self.of_line = self.of_line.map(|taken| taken + length);
        // An entity reads otherwise than it is written, and is there whole or not at all.
        if has_room {
            self.can_end_in_line(at.end);
        } else if !start.is_empty() && self.text[at.clone()] == *words {
            self.can_end_in_line(at.start + start.len());
        }
        has_room
    }

    /// Takes lines of a code block, each of which can be the last one.
    fn take_code(&mut self, code: &str, mut at: usize) -> bool {
        for line in code.split_inclusive('\n') {
            let words = line.trim_end_matches('\n');
            if !self.take_words(words, at..at + words.len()) {
                return false;
            }
            at += line.len();
            self.end_line(at, false);
        }
        true
    }

    fn can_end_in_line(&mut self, at: usize) {
        if self.whole_parts == 0 && self.of_line.is_some_and(|taken| taken > 0) {
            self.in_line = Some(self.end_at(at, false));
        }
    }

    fn can_end_after_line(&mut self, at: usize, is_heading: bool) {
        self.in_line = None;
        if self.whole_parts == 0 && (!is_heading || self.after_line.is_none()) {
            self.after_line = Some(self.end_at(at, is_heading));
        }
    }

    fn end_at(&self, at: usize, is_after_heading: bool) -> End {
        let marks = || self.open_marks.iter().rev().copied().collect();
        End {
            at,
            closing: self.open_code.clone().unwrap_or_else(marks),
            of_line: self.of_line.unwrap_or_default(),
            is_after_heading,
        }
    }

    /// What closes the code block that starts at `at`: the fence it starts with, as far in.
    fn end_of_code(&self, kind: &CodeBlockKind<'_>, at: usize) -> String {
        if matches!(kind, CodeBlockKind::Indented) {
            return String::new();
        }
        let line_start = self.text[..at].rfind('\n').map_or(0, |end| end + 1);
        // A quote's mark stands before each of its lines, an item's before its first one only.
        let before = self.text[line_start..at]
            .chars()
            .map(|mark| if mark == '>' { mark } else { ' ' });
        let block = &self.text[at..];
        let fence = block.chars().take_while(|mark| block.starts_with(*mark));
        "\n".chars().chain(before).chain(fence).collect()
    }

    /// The lines taken, up to the last place where they can end.
    fn taken(self) -> String {
        let has_lines = self
            .after_line
            .as_ref()
            .is_some_and(|end| !end.is_after_heading);
        let in_line = self
            .in_line
            .filter(|end| !has_lines || end.of_line >= MIN_START_OF_LINE);
        let more = if in_line.is_some() { "…" } else { "" };
        in_line.or(self.after_line).map_or_else(String::new, |end| {
            format!("{}{more}{}", self.text[..end.at].trim_end(), end.closing)
        })
    }
}

/// Whether a paragraph is bold words alone, as the headings in a description of the server's are.
fn is_all_bold(paragraph: &str) -> bool {
    paragraph
        .trim()
        .strip_prefix("**")
        .and_then(|words| words.strip_suffix("**"))
        .is_some_and(|words| !words.contains("**"))
}

/// The start of `words`, at most `room` characters of them, up to the end of a word. An address is
/// there whole or not at all.
fn start_of(words: &str, room: usize) -> &str {
    let Some((end, next)) = words.char_indices().nth(room) else {
        return words;
    };
    let start = &words[..end];
    if next.is_whitespace() {
        return start.trim_end();
    }
    let last_word = start
        .rfind(char::is_whitespace)
        .map_or(start, |space| start[space..].trim_start());
    let is_sentence = last_word.chars().count() > MAX_WORD_LENGTH && !last_word.contains("://");
    if is_sentence {
        return start;
    }
    start[..start.len() - last_word.len()].trim_end()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert_to_plain_text;

    /// `count` words of nine characters and a space.
    fn words(count: usize) -> String {
        vec!["checkouts"; count].join(" ")
    }

    /// `markdown` as plain text without its blank lines: a list has none between its items until a
    /// blank line further down puts them there.
    fn read(markdown: &str) -> String {
        let plain = convert_to_plain_text(markdown);
        let lines = plain.lines().filter(|line| !line.trim().is_empty());
        lines.collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn a_text_that_is_short_is_all_there() {
        for text in [
            "",
            "  \n\n",
            "Checkout is down since **10:00**.",
            "One\nTwo\n\n- three\n- four\n\n> five",
            "```\none\n\ntwo\nthree\nfour\nfive\n```",
            "See [the runbook][1].\n\n[1]: https://example.com/runbook",
            // A rule and a comment show no words.
            "One\n\n---\n\nTwo\n\n<!-- three -->",
        ] {
            assert_eq!(first_lines(text), None, "{text}");
        }
        assert_eq!(first_lines(&words(30)), None);
        assert_eq!(first_lines(&"é".repeat(FIRST_LINES_MAX_LENGTH)), None);
    }

    #[test]
    fn a_long_text_ends_after_five_lines_as_they_are_written() {
        for (text, first) in [
            ("1\n2\n3\n4\n5\n6", "1\n2\n3\n4\n5"),
            ("1\r\n2\r\n3\r\n4\r\n5\r\n6", "1\n2\n3\n4\n5"),
            ("1  \n2\\\n3\n4\n5  \n6", "1  \n2\\\n3\n4\n5"),
            (
                "Checkout is down.\n\n1. **API**\n   - `eu`\n   - `us`\n2. [Web](https://e.com)\n3. Jobs",
                "Checkout is down.\n\n1. **API**\n   - `eu`\n   - `us`\n2. [Web](https://e.com)",
            ),
            (
                "> 1\n> 2\n>\n> - [x] 3\n> - [ ] 4\n> - [ ] 5\n> - [ ] 6",
                "> 1\n> 2\n>\n> - [x] 3\n> - [ ] 4\n> - [ ] 5",
            ),
            ("**1\n2\n3\n4\n5\n6**", "**1\n2\n3\n4\n5**"),
            ("***1\n2\n3\n4\n5\n6***", "***1\n2\n3\n4\n5***"),
            ("~~1\n2\n3\n4\n5\n6~~ ~7~", "~~1\n2\n3\n4\n5~~"),
            // The start of a word that is no mark stays as it was typed.
            ("1 * 2\n\\*2\n3\n4\n&amp; 5\n6", "1 * 2\n\\*2\n3\n4\n&amp; 5"),
            // Each image has its own line.
            (
                "1\n2\n3\n4\n![](https://e.com/a.png)\n![b](https://e.com/b.png)",
                "1\n2\n3\n4\n![](https://e.com/a.png)",
            ),
        ] {
            assert_eq!(first_lines(text).as_deref(), Some(first), "{text}");
        }
    }

    #[test]
    fn a_long_line_ends_with_a_word() {
        let more = words(40);
        assert_eq!(first_lines(&more), Some(format!("{}…", words(30))));
        // Bold words, and bold words in a list, are closed.
        assert_eq!(
            first_lines(&format!("- **{more}**")),
            Some(format!("- **{}…**", words(30)))
        );
        assert_eq!(
            first_lines(&format!("*{} **{more}***", words(10))),
            Some(format!("*{} **{}…***", words(10), words(20)))
        );
        // The start of a second line is there when it says something.
        assert_eq!(
            first_lines(&format!("{}\n{more}", words(20))),
            Some(format!("{}\n{}…", words(20), words(10)))
        );
        assert_eq!(
            first_lines(&format!("{}\n{more}", words(27))),
            Some(words(27))
        );
        // A sentence without spaces can end anywhere, an address and a link nowhere.
        assert_eq!(
            first_lines(&"障害".repeat(200)),
            Some(format!("{}…", "障害".repeat(150)))
        );
        let address = format!("https://example.com/{}", "a".repeat(200));
        for link in [
            address.clone(),
            format!("<{address}>"),
            format!("[{}](https://example.com)", words(20)),
            format!("`{}`", words(20)),
        ] {
            let text = format!("{} {link}", words(20));
            assert_eq!(
                first_lines(&text),
                Some(format!("{}…", words(20))),
                "{text}"
            );
        }
        // With nothing before it, there are no first lines to show.
        assert_eq!(
            first_lines(&format!("[{more}](https://example.com)")).as_deref(),
            Some("")
        );
    }

    #[test]
    fn a_code_block_ends_with_a_line_and_is_closed() {
        for (text, first) in [
            ("```\n1\n2\n3\n4\n5\n6\n```", "```\n1\n2\n3\n4\n5\n```"),
            (
                "~~~~log\n1\n\n2\n3\n4\n5\n6\n~~~~\n",
                "~~~~log\n1\n\n2\n3\n4\n5\n~~~~",
            ),
            (
                "Run:\n\n1. ```sh\n   a\n   b\n   ```\n2. ```sh\n   c\n   d\n   e\n   ```",
                "Run:\n\n1. ```sh\n   a\n   b\n   ```\n2. ```sh\n   c\n   d\n   ```",
            ),
            (
                "> - ```\n>   1\n>   2\n>   3\n>   4\n>   5\n>   6\n>   ```",
                "> - ```\n>   1\n>   2\n>   3\n>   4\n>   5\n>   ```",
            ),
            (
                "Log:\n\n    1\n    2\n    3\n    4\n    5",
                "Log:\n\n    1\n    2\n    3\n    4",
            ),
        ] {
            assert_eq!(first_lines(text).as_deref(), Some(first), "{text}");
        }
        let one_line = "{\"a\":1}".repeat(60);
        let first = first_lines(&format!("```json\n{one_line}\n```")).unwrap_or_default();
        assert_eq!(
            first,
            format!("```json\n{}…\n```", &one_line[..FIRST_LINES_MAX_LENGTH])
        );
    }

    #[test]
    fn a_table_and_a_block_of_html_end_with_a_part_that_is_whole() {
        let table = |rows: &str| format!("Hosts:\n\n| Host | CPU |\n| --- | --- |\n{rows}");
        let three = "| a | 1 |\n| b | 2 |\n| c | 3 |";
        assert_eq!(first_lines(&table(three)), None);
        assert_eq!(
            first_lines(&table(&format!("{three}\n| d | 4 |"))),
            Some(table(three))
        );
        // Without a row, what stands above it is all there is.
        let row = format!("| {} | 1 |", words(40));
        assert_eq!(first_lines(&table(&row)).as_deref(), Some("Hosts:"));
        assert_eq!(
            first_lines(&format!(
                "Down.\n\n<div>\n{}\n</div>",
                "<p>one</p>\n".repeat(5)
            ))
            .as_deref(),
            Some("Down.")
        );
    }

    #[test]
    fn a_heading_is_not_the_last_line() {
        let labels = "- **Cluster:** `prod`\n- **Pod:** `web-1`";
        let start_here =
            "**Start here**\n\n- What it logged last:\n  ```\n  kubectl logs web-1\n  ```";
        for heading in ["**Start here**", "## Start here", "Start here\n==="] {
            let rest = start_here.replace("**Start here**", heading);
            assert_eq!(
                first_lines(&format!(
                    "Down.\n\n**Affected resource**\n\n{labels}\n\n{rest}"
                )),
                Some(format!("Down.\n\n**Affected resource**\n\n{labels}")),
                "{heading}"
            );
        }
        // It is better than nothing.
        assert_eq!(
            first_lines(&format!("# Outage\n\n[{}](https://e.com)", words(40))).as_deref(),
            Some("# Outage")
        );
        // What it is about is, however little of it there is room for.
        let heading = format!("# {}", words(28));
        assert_eq!(
            first_lines(&format!("{heading}\n\n{}", words(9))),
            Some(format!("{heading}\n\ncheckouts checkouts…"))
        );
    }

    #[test]
    fn a_link_keeps_the_address_that_stands_further_down() {
        let text = "See [the runbook][1].\n2\n3\n4\n5\n6\n\n[1]: https://example.com/runbook";
        assert_eq!(
            first_lines(text).as_deref(),
            Some("See [the runbook](https://example.com/runbook).\n2\n3\n4\n5")
        );
    }

    #[test]
    fn the_first_lines_read_as_the_start_of_the_whole() {
        let parts = [
            "Checkout is **down** since _10:00_, see [the runbook](https://e.com/a_b).",
            "- one\n- **two** words\n  - `three`\n    and more of it\n- four",
            "1. first\n\n   Its own paragraph.\n2. second",
            "> Quoted **words\n> that go on** here",
            "| a | b |\n| - | - |\n| 1 | **2** |\n| 3 | [4](https://e.com) |",
            "## A heading\n\nWith ~~struck~~ words &amp; signs: 2 \\* 3 < 7, a_b_c, [x], *",
            "障害が発生しました。決済サービスが応答していません。担当者が調査しています。次の更新は三十分後です。",
        ];
        for seed in 0..400_usize {
            // Four of the parts in an order of its own, one of them long.
            let picked = (0..4).map(|at| {
                let part = parts[(seed / parts.len().pow(at)) % parts.len()];
                if usize::try_from(at).is_ok_and(|at| at == seed % 4) {
                    format!(
                        "{part}\n\n{} **{}**",
                        words(seed % 23 + 1),
                        words(seed % 17 + 1)
                    )
                } else {
                    part.to_string()
                }
            });
            let text = picked.collect::<Vec<_>>().join("\n\n");
            let whole = read(&text);
            let Some(first) = first_lines(&text) else {
                assert!(
                    whole.chars().count() <= FIRST_LINES_MAX_LENGTH + 20,
                    "{text}"
                );
                continue;
            };
            let start = read(&first);
            let start = start.strip_suffix('…').unwrap_or(&start);
            assert!(whole.starts_with(start), "{first}\n---\n{text}");
            assert!(!start.is_empty(), "{text}");
            assert!(start.lines().count() <= FIRST_LINES_MAX_COUNT, "{text}");
        }
    }

    #[test]
    fn a_text_of_any_shape_is_read_in_one_pass() {
        for piece in [
            "*", "[", "> ", "- a\n", "```\n", "| a ", "<b>", "`", "\\", "&#",
        ] {
            let text = piece.repeat(1 << 18);
            let first = first_lines(&text).unwrap_or_default();
            assert!(first.len() <= text.len());
        }
    }
}
