//! What a chat message says, and the Markdown a note keeps of it (Node's `ChatMessageMarkdown`).
//!
//! The reader of each chat turns a message into [`Block`]s, which are written as Markdown here.
//! What somebody typed is text, escaped as text: only what is written around it is Markdown, so
//! nothing in a message acts on its own where the note is shown. A file or an image is a link to
//! it, never a picture, and a public note leaves it out: the status page's readers cannot open it.

use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use url::Url;

/// What a file or an image is marked with (`ATTACHMENT_MARK`).
pub(crate) const ATTACHMENT_MARK: &str = "📎 ";

/// The deepest a list is drawn (`MAX_LIST_INDENT`).
pub(crate) const MAX_LIST_INDENT: usize = 5;

/// A line that another one follows ends with this.
const HARD_BREAK: &str = "  \n";

/// An invisible character that keeps two marks from being read as one.
const WORD_JOINER: char = '\u{2060}';

/// How some words are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Style {
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    pub(crate) strike: bool,
    pub(crate) code: bool,
}

impl Style {
    pub(crate) const BOLD: Self = Self {
        bold: true,
        italic: false,
        strike: false,
        code: false,
    };
}

/// Some words of a message, or a link in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Inline {
    pub(crate) text: String,
    pub(crate) url: Option<String>,
    pub(crate) style: Style,
    pub(crate) is_attachment: bool,
}

impl Inline {
    pub(crate) fn text(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            url: None,
            style,
            is_attachment: false,
        }
    }

    pub(crate) fn link(text: impl Into<String>, url: impl Into<String>, style: Style) -> Self {
        Self {
            url: Some(url.into()),
            ..Self::text(text, style)
        }
    }

    pub(crate) fn attachment(text: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            is_attachment: true,
            ..Self::link(text, url, Style::default())
        }
    }

    fn is_blank(&self) -> bool {
        self.url.is_none() && self.text.trim().is_empty()
    }
}

/// A part of a message. A line break is a "\n" in its words, and a blank line ends a paragraph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Block {
    Paragraph(Vec<Inline>),
    Quote(Vec<Inline>),
    Code(String),
    /// An item of a list: its number in an ordered one, and how deep it is.
    Item {
        number: Option<usize>,
        indent: usize,
        inlines: Vec<Inline>,
    },
}

impl Block {
    /// Whether it shows nothing.
    pub(crate) fn is_blank(&self) -> bool {
        match self {
            Self::Paragraph(inlines) | Self::Quote(inlines) | Self::Item { inlines, .. } => {
                inlines.iter().all(Inline::is_blank)
            }
            Self::Code(code) => code.trim().is_empty(),
        }
    }
}

/// The address a note may link to (`getLinkableAddress`): a web page or an email address.
fn linkable(url: &str) -> Option<&str> {
    let url = url.trim();
    let parsed = Url::parse(url).ok()?;
    matches!(parsed.scheme(), "http" | "https" | "mailto").then_some(url)
}

/// The words of a link (`getLinkWords`): the ones written - unless they read as the address
/// of another site than the one it opens, when the address itself is shown.
fn link_words(url: &str, text: &str) -> String {
    let words = text.trim();
    if words.is_empty() {
        return url.to_string();
    }
    let lower = words.to_lowercase();
    let address = if lower.starts_with("www.") {
        format!("https://{words}")
    } else if lower.starts_with("http://") || lower.starts_with("https://") {
        words.to_string()
    } else {
        return words.to_string();
    };
    let host = |address: &str| {
        Url::parse(address)
            .ok()
            .and_then(|url| url.host_str().map(str::to_lowercase))
    };
    match (host(&address), host(url)) {
        (Some(shown), Some(opened)) if shown == opened => words.to_string(),
        _ => url.to_string(),
    }
}

/// Whether every reader of Markdown takes `c` for punctuation, beside which a mark next to
/// other punctuation still opens and closes emphasis.
fn is_punctuation(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(c, '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205e}' | '\u{3001}'..='\u{3003}'
            | '\u{3008}'..='\u{3011}' | '¡' | '§' | '«' | '¶' | '·' | '»' | '¿')
}

/// Whether some reader takes `c` for punctuation: no letter, digit or white space.
fn may_be_punctuation(c: char) -> bool {
    !c.is_alphanumeric() && !c.is_whitespace()
}

/// What is written: words, escaped for where they stand, or Markdown.
#[derive(Debug)]
enum Piece {
    Text(String),
    Markdown(MarkdownText),
}

/// Some words of a line, and the emphasis they keep where they stand.
#[derive(Debug)]
struct Run {
    /// Whether white space is before and after them. It stands outside their marks.
    space_before: bool,
    space_after: bool,
    /// None for white space alone.
    piece: Option<Piece>,
    is_attachment: bool,
    /// What the words start and end with.
    first: char,
    last: char,
    strike: bool,
    /// How many `*` stand on each side: two for bold and one for italic.
    stars: usize,
    /// Whether an invisible character keeps its marks from the marks before it.
    is_apart: bool,
}

impl Run {
    fn of(inline: &Inline) -> Self {
        let link = inline.url.as_deref().and_then(linkable);
        let words = match (&inline.url, link) {
            (_, Some(address)) => link_words(address, &inline.text),
            (Some(url), None) if inline.text.trim().is_empty() => url.trim().to_string(),
            _ => inline.text.trim().to_string(),
        };
        let edge = |c: Option<char>| c.unwrap_or(' ');
        let (piece, first, last) = match link {
            Some(address) => {
                let link = FeedMarkdown::link(MarkdownArg::Text(&words), address);
                (Some(Piece::Markdown(link)), '[', ')')
            }
            None if words.is_empty() => (None, ' ', ' '),
            None if inline.style.code => {
                (Some(Piece::Markdown(FeedMarkdown::code(&words))), '`', '`')
            }
            None => {
                let edges = (edge(words.chars().next()), edge(words.chars().next_back()));
                (Some(Piece::Text(words)), edges.0, edges.1)
            }
        };
        let is_text = inline.url.is_none();
        let marked = piece.is_some() && !inline.is_attachment;
        Self {
            space_before: is_text && inline.text.starts_with(char::is_whitespace),
            space_after: is_text && piece.is_some() && inline.text.ends_with(char::is_whitespace),
            piece,
            is_attachment: inline.is_attachment,
            first,
            last,
            strike: marked && inline.style.strike,
            stars: usize::from(marked && inline.style.bold) * 2
                + usize::from(marked && inline.style.italic),
            is_apart: false,
        }
    }

    const fn is_marked(&self) -> bool {
        self.strike || self.stars > 0
    }

    /// What it starts or ends with as it is written: `edge` where it has no marks.
    const fn written(&self, edge: char) -> char {
        match (self.strike, self.stars) {
            (true, _) => '~',
            (false, 0) => edge,
            (false, _) => '*',
        }
    }

    /// Whether its marks open and close between what is `before` and `after` it.
    fn is_readable(&self, before: char, after: char) -> bool {
        // Words that start with the mark next to them are no emphasis to every reader.
        let innermost = if self.stars > 0 { '*' } else { '~' };
        if [self.first, self.last].contains(&innermost) {
            return false;
        }
        let (first, last) = if self.strike && self.stars > 0 {
            ('*', '*')
        } else {
            (self.first, self.last)
        };
        let beside = |words: char, other: char| {
            !may_be_punctuation(words) || other.is_whitespace() || is_punctuation(other)
        };
        beside(first, before) && beside(last, after)
    }
}

/// What stands before the run at `at`: white space at the start of the line.
fn before_run(runs: &[Run], at: usize) -> char {
    match at.checked_sub(1).and_then(|at| runs.get(at)) {
        _ if runs[at].space_before => ' ',
        Some(run) if run.piece.is_some() && !run.space_after => run.written(run.last),
        _ => ' ',
    }
}

/// What stands after the run at `at`: white space at the end of the line.
fn after_run(runs: &[Run], at: usize) -> char {
    match runs.get(at + 1) {
        _ if runs[at].space_after => ' ',
        Some(run) if run.piece.is_some() && !run.space_before => {
            if run.is_apart {
                WORD_JOINER
            } else {
                run.written(run.first)
            }
        }
        _ => ' ',
    }
}

/// Takes the marks off the words where Markdown would not read them (`decideEmphasis`): "a", "(b)"
/// in bold and "c" side by side would show the asterisks. The strikethrough goes first, which may
/// save the rest. Words only ever lose marks, so each run is looked at a few times at most.
fn settle_marks(runs: &mut [Run]) {
    let mut pending: Vec<usize> = (0..runs.len()).collect();
    while let Some(at) = pending.pop() {
        loop {
            let (before, after) = (before_run(runs, at), after_run(runs, at));
            let run = &mut runs[at];
            let touches = run.is_marked() && !before.is_whitespace() && before == run.written(' ');
            if touches != run.is_apart {
                run.is_apart = touches;
                pending.extend(at.checked_sub(1));
            }
            let before = if touches { WORD_JOINER } else { before };
            if !run.is_marked() || run.is_readable(before, after) {
                break;
            }
            if !(run.strike && run.stars > 0) {
                run.stars = 0;
            }
            run.strike = false;
            pending.extend(at.checked_sub(1));
            pending.extend((at + 1 < runs.len()).then_some(at + 1));
        }
    }
}

/// The words of a part by lines, each without the white space at its ends, and by paragraphs,
/// which a blank line ends (`splitParagraphs`).
fn paragraphs(inlines: &[Inline]) -> Vec<Vec<Vec<Run>>> {
    let mut paragraphs: Vec<Vec<Vec<Run>>> = Vec::new();
    let mut lines: Vec<Vec<Run>> = Vec::new();
    let mut line: Vec<Inline> = Vec::new();
    let mut end_line = |line: &mut Vec<Inline>, is_last: bool| {
        match runs_of(line) {
            runs if runs.is_empty() => {
                if !lines.is_empty() {
                    paragraphs.push(std::mem::take(&mut lines));
                }
            }
            runs => lines.push(runs),
        }
        line.clear();
        if is_last && !lines.is_empty() {
            paragraphs.push(std::mem::take(&mut lines));
        }
    };
    for inline in inlines {
        if inline.url.is_some() {
            line.push(inline.clone());
            continue;
        }
        for (at, words) in inline.text.split('\n').enumerate() {
            if at > 0 {
                end_line(&mut line, false);
            }
            if words.is_empty() {
                continue;
            }
            // Words written alike are one run: marks between them would touch.
            match line.last_mut() {
                Some(last) if last.url.is_none() && last.style == inline.style => {
                    last.text.push_str(words);
                }
                _ => line.push(Inline::text(words, inline.style)),
            }
        }
    }
    end_line(&mut line, true);
    paragraphs
}

/// The runs of a line; none for a blank one.
fn runs_of(line: &[Inline]) -> Vec<Run> {
    let shown = |inline: &Inline| !inline.is_blank();
    let (Some(first), Some(last)) = (line.iter().position(shown), line.iter().rposition(shown))
    else {
        return Vec::new();
    };
    let mut runs: Vec<Run> = line[first..=last].iter().map(Run::of).collect();
    if let Some(first) = runs.first_mut() {
        first.space_before = false;
    }
    if let Some(last) = runs.last_mut() {
        last.space_after = false;
    }
    settle_marks(&mut runs);
    runs
}

/// Markdown being written: what OneUptime writes, and the message's words between, each
/// escaped for where it stands ([`FeedMarkdown::template`]).
#[derive(Default)]
struct Writer {
    literals: Vec<String>,
    values: Vec<Piece>,
    literal: String,
}

impl Writer {
    fn literal(&mut self, text: &str) {
        self.literal.push_str(text);
    }

    fn value(&mut self, piece: Piece) {
        self.literals.push(std::mem::take(&mut self.literal));
        self.values.push(piece);
    }

    fn finish(mut self) -> MarkdownText {
        self.literals.push(std::mem::take(&mut self.literal));
        let literals: Vec<&str> = self.literals.iter().map(String::as_str).collect();
        let values: Vec<MarkdownArg<'_>> = self
            .values
            .iter()
            .map(|piece| match piece {
                Piece::Text(text) => MarkdownArg::Text(text),
                Piece::Markdown(markdown) => MarkdownArg::Markdown(markdown),
            })
            .collect();
        FeedMarkdown::template(&literals, &values)
    }

    fn run(&mut self, run: Run) {
        if run.space_before {
            self.literal(" ");
        }
        if let Some(piece) = run.piece {
            let strike = if run.strike { "~~" } else { "" };
            let stars = "*".repeat(run.stars);
            if run.is_apart {
                self.literal.push(WORD_JOINER);
            }
            if run.is_attachment {
                self.literal(ATTACHMENT_MARK);
            }
            self.literal(&format!("{strike}{stars}"));
            self.value(piece);
            self.literal(&format!("{stars}{strike}"));
        }
        if run.space_after {
            self.literal(" ");
        }
    }

    /// The words of a part, after `prefix`: `line_break` between its lines, and
    /// `paragraph_break` where one was left blank.
    fn words(&mut self, inlines: &[Inline], prefix: &str, line_break: &str, paragraph_break: &str) {
        for (at, lines) in paragraphs(inlines).into_iter().enumerate() {
            self.literal(if at == 0 { prefix } else { paragraph_break });
            for (at, line) in lines.into_iter().enumerate() {
                if at > 0 {
                    self.literal(line_break);
                }
                for run in line {
                    self.run(run);
                }
            }
        }
    }
}

/// A fence no line of `code` closes.
fn fence_of(code: &str) -> String {
    let longest = code
        .lines()
        .map(|line| line.trim_start().chars().take_while(|c| *c == '`').count())
        .max()
        .unwrap_or_default();
    "`".repeat(longest.max(2) + 1)
}

/// The parts as Markdown (`toMarkdown`): empty for a message with nothing to show.
pub(crate) fn render(blocks: &[Block], without_attachments: bool) -> String {
    let mut markdown = String::new();
    // How deep the item before is, right after one.
    let mut item_before: Option<usize> = None;
    for block in blocks {
        let kept = |inlines: &[Inline]| -> Vec<Inline> {
            inlines
                .iter()
                .filter(|inline| !(without_attachments && inline.is_attachment))
                .cloned()
                .collect()
        };
        let mut writer = Writer::default();
        let mut item = None;
        match block {
            Block::Code(code) => {
                let lines: Vec<&str> = code.split('\n').collect();
                let shown = |line: &&str| !line.trim().is_empty();
                let ends = (lines.iter().position(shown), lines.iter().rposition(shown));
                if let (Some(first), Some(last)) = ends {
                    let code = lines[first..=last].join("\n");
                    let fence = fence_of(&code);
                    let written = format!("{fence}\n{code}\n{fence}");
                    writer.value(Piece::Markdown(FeedMarkdown::as_markdown(&written)));
                }
            }
            Block::Paragraph(inlines) => writer.words(&kept(inlines), "", HARD_BREAK, "\n\n"),
            Block::Quote(inlines) => {
                writer.words(&kept(inlines), "> ", "  \n> ", "\n>\n> ");
            }
            Block::Item {
                number,
                indent,
                inlines,
            } => {
                // At most a level below the item before it: any deeper it would be code.
                let level = item_before.map_or(0, |level| level + 1);
                let level = level.min(*indent).min(MAX_LIST_INDENT);
                let mark = number.map_or_else(|| "- ".to_string(), |n| format!("{n}. "));
                let pad = "    ".repeat(level);
                let next = format!("{HARD_BREAK}{pad}{}", " ".repeat(mark.len()));
                writer.words(&kept(inlines), &format!("{pad}{mark}"), &next, &next);
                item = Some(level);
            }
        }
        let written = writer.finish().into_string();
        if written.trim().is_empty() {
            continue;
        }
        if !markdown.is_empty() {
            markdown.push_str(if item.is_some() && item_before.is_some() {
                "\n"
            } else {
                "\n\n"
            });
        }
        markdown.push_str(written.trim_end());
        item_before = item;
    }
    markdown.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Style = Style {
        bold: false,
        italic: false,
        strike: false,
        code: false,
    };

    fn italic() -> Style {
        Style {
            italic: true,
            ..PLAIN
        }
    }

    fn line(words: &[(&str, Style)]) -> String {
        let inlines = words
            .iter()
            .map(|(text, style)| Inline::text(*text, *style));
        render(&[Block::Paragraph(inlines.collect())], false)
    }

    #[test]
    fn words_written_alike_share_their_marks() {
        let bold = Style::BOLD;
        assert_eq!(
            line(&[("Hello ", bold), ("@Ada", bold), ("!", bold)]),
            "**Hello @Ada!**"
        );
        assert_eq!(line(&[("a ", bold), ("b", PLAIN)]), "**a** b");
        assert_eq!(
            line(&[("a", bold), (" ", PLAIN), ("b", italic())]),
            "**a** *b*"
        );
        // Marks that touch are kept apart.
        assert_eq!(line(&[("a", bold), ("b", italic())]), "**a**\u{2060}*b*");
        let all = Style {
            bold: true,
            italic: true,
            strike: true,
            code: false,
        };
        assert_eq!(line(&[("all", all)]), "~~***all***~~");
    }

    #[test]
    fn marks_nobody_would_read_are_left_out() {
        let bold = Style::BOLD;
        assert_eq!(line(&[("a", PLAIN), ("(b)", bold), ("c", PLAIN)]), "a(b)c");
        assert_eq!(line(&[("a", PLAIN), ("b", bold), ("c", PLAIN)]), "a**b**c");
        assert_eq!(line(&[("Note:", bold), (" done", PLAIN)]), "**Note:** done");
        assert_eq!(line(&[("*a", bold)]), "\\*a");
        // Without its strikethrough it can still be bold.
        let struck = Style {
            strike: true,
            ..bold
        };
        assert_eq!(
            line(&[("a", PLAIN), ("b", struck), ("c", PLAIN)]),
            "a**b**c"
        );
    }

    #[test]
    fn a_link_keeps_its_emphasis_and_a_file_its_mark() {
        let blocks = [Block::Paragraph(vec![
            Inline::link("#4791", "https://code.example/4791", Style::BOLD),
            Inline::text(" and ", PLAIN),
            Inline::attachment("graph.png", "https://files.example/graph.png"),
        ])];
        assert_eq!(
            render(&blocks, false),
            "**[#4791](https://code.example/4791)** and 📎 [graph.png](https://files.example/graph.png)"
        );
        assert_eq!(
            render(&blocks, true),
            "**[#4791](https://code.example/4791)** and"
        );
    }

    #[test]
    fn lines_paragraphs_quotes_and_code_stay_apart() {
        assert_eq!(line(&[(" a \n b\n\n\n\nc", PLAIN)]), "a  \nb\n\nc");
        let quote = Block::Quote(vec![Inline::text("a\nb\n\nc", PLAIN)]);
        assert_eq!(render(&[quote], false), "> a  \n> b\n>\n> c");
        let code = Block::Code("\n\n  a ```\n\nb\n\n".to_string());
        assert_eq!(render(&[code], false), "```\n  a ```\n\nb\n```");
        assert_eq!(render(&[Block::Code("\n \n".to_string())], false), "");
    }

    #[test]
    fn a_list_goes_down_one_level_at_a_time() {
        let item = |indent, number, text: &str| Block::Item {
            number,
            indent,
            inlines: vec![Inline::text(text, PLAIN)],
        };
        // Any deeper it would be code.
        let deep = [
            item(2, None, "a"),
            item(4, None, "b"),
            item(0, Some(3), "c\n\nd"),
        ];
        assert_eq!(render(&deep, false), "- a\n    - b\n3. c  \n   d");
    }

    #[test]
    fn a_long_message_is_written_in_a_time_in_line_with_its_length() {
        let bold = Style::BOLD;
        let words: Vec<Inline> = (0..60_000)
            .map(|at| Inline::text("(a)", if at % 2 == 0 { bold } else { italic() }))
            .collect();
        assert!(!render(&[Block::Paragraph(words)], false).is_empty());
        let blank = vec![Inline::text(" ", bold); 60_000];
        assert_eq!(render(&[Block::Paragraph(blank)], false), "");
    }
}
