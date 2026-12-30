//! A docs page's Markdown as the docs reader reads it ([`super::ai_reader`]), each piece as
//! Node read it: inline syntax off a line of text (`SearchIndex.ts` stripInlineMarkdown, with
//! `Common/Types/HtmlMarkup.ts` removeHtmlMarkup), a page's first paragraph and its h2 and h3
//! headings (`SearchIndex.ts` summarizeDocsPage), its body split at those headings
//! (`AIDocsReader.ts` splitDocsBody), and the Glossary's other names (`Glossary.ts`
//! parseGlossary).
//!
//! Node read these with regular expressions; each is read here by hand, to the same effect,
//! where JavaScript's own reading - `\s` and `trim` taking its white space, `.` stopping at a
//! line's end, a lazy or a greedy run giving back what it must - decides what is matched.

use super::{fence_of, is_js_space, read_markdown_headings, slugify_markdown_heading};

/// Marks where a code span was set aside: a private-use character no page uses.
const CODE_MARK: char = '\u{E000}';
/// Marks a `<` that is text while markup is taken out: private use, as [`CODE_MARK`].
const TEXT_LESS_THAN_MARK: char = '\u{E001}';
/// How long a page's description may be, in UTF-16 code units, `…` included.
const DESCRIPTION_LENGTH: usize = 180;

/// What JavaScript's `.` does not match: a line's end.
fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// JavaScript's `\w`, as a regular expression without the `u` flag reads it.
fn is_ascii_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `text.trim()`, as JavaScript trims.
pub(crate) fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// Whether `line` opens or closes fenced code as the reader reads it (`/^\s*(```|~~~)/`).
pub(crate) fn is_fence_line(line: &str) -> bool {
    let rest = line.trim_start_matches(is_js_space);
    rest.starts_with("```") || rest.starts_with("~~~")
}

/// A heading line as `/^(#{min,max})\s+(.+?)\s*#*\s*$/` reads it: its level and its text,
/// without the closing run of `#` and the white space around it.
pub(crate) fn read_heading(line: &str, min: usize, max: usize) -> Option<(usize, &str)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if hashes < min || hashes > max {
        return None;
    }
    let rest = &line[hashes..];
    // Where each run of white space after the hashes may end, longest first (`\s+`).
    let mut space_ends: Vec<usize> = Vec::new();
    for (at, c) in rest.char_indices() {
        if !is_js_space(c) {
            break;
        }
        space_ends.push(at + c.len_utf8());
    }
    // The first place from which the rest is `\s*#*\s*`: a title ends there at the earliest.
    let closing_from = {
        let trailing = rest.trim_end_matches(is_js_space);
        let hashes_off = trailing.trim_end_matches('#');
        hashes_off.trim_end_matches(is_js_space).len()
    };
    for &start in space_ends.iter().rev() {
        let Some(first) = rest[start..].chars().next() else {
            continue;
        };
        let end = (start + first.len_utf8()).max(closing_from);
        let title = &rest[start..end];
        if !title.contains(is_line_terminator) {
            return Some((hashes, title));
        }
    }
    None
}

// ============================================================================
// removeHtmlMarkup (Common/Types/HtmlMarkup.ts)
// ============================================================================

/// Where a tag whose body starts at `body` ends, just past its `>` (`scanTagEnd`): a `>` in a
/// quoted attribute value does not end it.
fn scan_tag_end(html: &[char], body: usize) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut value_next = false;
    for (index, &c) in html.iter().enumerate().skip(body) {
        if let Some(open) = quote {
            if c == open {
                quote = None;
            }
            continue;
        }
        if c == '>' {
            return Some(index + 1);
        }
        if value_next && (c == '"' || c == '\'') {
            quote = Some(c);
            value_next = false;
            continue;
        }
        if c == '=' {
            value_next = true;
        } else if !is_js_space(c) {
            value_next = false;
        }
    }
    None
}

/// [`scan_tag_end`] for every place from `from`, worked out in one pass from the end
/// (`findTagEnds`), for when one tag never ends and every `<` after it would scan to the end.
fn find_tag_ends(html: &[char], from: usize) -> Vec<Option<usize>> {
    let size = html.len().saturating_sub(from);
    let mut tag_ends: Vec<Option<usize>> = vec![None; size + 1];
    let mut value_ends: Vec<Option<usize>> = vec![None; size + 1];
    let mut next_double_quote: Option<usize> = None;
    let mut next_single_quote: Option<usize> = None;
    for entry in (0..size).rev() {
        let position = from + entry;
        let c = html[position];
        let next = entry + 1;
        match c {
            '>' => {
                tag_ends[entry] = Some(position + 1);
                value_ends[entry] = Some(position + 1);
            }
            '=' => {
                tag_ends[entry] = value_ends[next];
                value_ends[entry] = value_ends[next];
            }
            '"' | '\'' => {
                let close = if c == '"' {
                    next_double_quote
                } else {
                    next_single_quote
                };
                tag_ends[entry] = tag_ends[next];
                value_ends[entry] = close.and_then(|close| tag_ends[close - from + 1]);
            }
            _ if is_js_space(c) => {
                tag_ends[entry] = tag_ends[next];
                value_ends[entry] = value_ends[next];
            }
            _ => {
                tag_ends[entry] = tag_ends[next];
                value_ends[entry] = tag_ends[next];
            }
        }
        if c == '"' {
            next_double_quote = Some(position);
        } else if c == '\'' {
            next_single_quote = Some(position);
        }
    }
    tag_ends
}

fn find_from(html: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || html.len() < needle.len() {
        return None;
    }
    (from..=html.len() - needle.len()).find(|&at| html[at..at + needle.len()] == *needle)
}

/// `html` with every tag and comment taken out, the text between them kept as it is
/// (`removeHtmlMarkup`): a `<` whose markup never ends is dropped on its own.
pub(crate) fn remove_html_markup(html: &str) -> String {
    let Some(first_open) = html.find('<') else {
        return html.to_string();
    };
    let last_greater_than = html.rfind('>');
    if last_greater_than.is_none_or(|last| last < first_open) {
        return html.replace('<', "");
    }
    let chars: Vec<char> = html.chars().collect();
    let first_open = chars.iter().position(|&c| c == '<').unwrap_or(chars.len());
    let last_greater_than = chars.iter().rposition(|&c| c == '>');
    let comment_open: Vec<char> = "<!--".chars().collect();
    let comment_close_text: Vec<char> = "-->".chars().collect();
    let mut tag_ends: Option<(Vec<Option<usize>>, usize)> = None;
    // Where the comment found last closes: not looked for yet, or never.
    let mut comment_close: Option<Option<usize>> = None;
    let mut text: String = chars[..first_open].iter().collect();
    let mut index = first_open;
    while index < chars.len() {
        let Some(open) = (index..chars.len()).find(|&at| chars[at] == '<') else {
            text.extend(&chars[index..]);
            return text;
        };
        text.extend(&chars[index..open]);
        let end: Option<usize> = if last_greater_than.is_none_or(|last| open > last) {
            None
        } else if chars[open..].starts_with(&comment_open) {
            let search_from = open + 2;
            let stale = match comment_close {
                None => true,
                Some(Some(close)) => close < search_from,
                Some(None) => false,
            };
            if stale {
                comment_close = Some(find_from(&chars, &comment_close_text, search_from));
            }
            comment_close
                .flatten()
                .map(|close| close + comment_close_text.len())
        } else if let Some((ends, from)) = &tag_ends {
            ends.get(open + 1 - from).copied().flatten()
        } else {
            let end = scan_tag_end(&chars, open + 1);
            if end.is_none() {
                tag_ends = Some((find_tag_ends(&chars, open + 1), open + 1));
            }
            end
        };
        match end {
            Some(end) => index = end,
            None => index = open + 1,
        }
    }
    text
}

// ============================================================================
// stripInlineMarkdown (SearchIndex.ts)
// ============================================================================

/// Each code span (`` /`+([^`]*)`+/g ``) as [`CODE_MARK`], its place in `code` and
/// [`CODE_MARK`] again.
fn set_code_aside(text: &[char], code: &mut Vec<String>) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] != '`' {
            out.push(text[i]);
            i += 1;
            continue;
        }
        let run = text[i..].iter().take_while(|&&c| c == '`').count();
        let mut close = i + run;
        while close < text.len() && text[close] != '`' {
            close += 1;
        }
        let (inner, end) = if close < text.len() {
            let closing = text[close..].iter().take_while(|&&c| c == '`').count();
            (
                text[i + run..close].iter().collect::<String>(),
                close + closing,
            )
        } else if run >= 2 {
            // No closing run: the opening one gives its last backtick to close an empty span.
            (String::new(), i + run)
        } else {
            out.push('`');
            i += 1;
            continue;
        };
        out.push(CODE_MARK);
        out.extend(code.len().to_string().chars());
        out.push(CODE_MARK);
        code.push(inner);
        i = end;
    }
    out
}

/// Each `[text](address)` as its text, and `![text](address)` too when `image`
/// (`/!?\[([^\]]*)\]\([^)]*\)/g`, one pass for each).
fn links_as_text(text: &[char], image: bool) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut i = 0;
    let opener = usize::from(image);
    while i < text.len() {
        let opens = if image {
            text[i] == '!' && text.get(i + 1) == Some(&'[')
        } else {
            text[i] == '['
        };
        if opens {
            let start = i + opener + 1;
            let close = (start..text.len()).find(|&at| text[at] == ']');
            if let Some(close) = close {
                if text.get(close + 1) == Some(&'(') {
                    if let Some(end) = (close + 2..text.len()).find(|&at| text[at] == ')') {
                        out.extend(&text[start..close]);
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        out.push(text[i]);
        i += 1;
    }
    out
}

/// Each `[text][reference]` as its text (`/\[([^\]]*)\]\[[^\]]*\]/g`).
fn reference_links_as_text(text: &[char]) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == '[' {
            if let Some(close) = (i + 1..text.len()).find(|&at| text[at] == ']') {
                if text.get(close + 1) == Some(&'[') {
                    if let Some(end) = (close + 2..text.len()).find(|&at| text[at] == ']') {
                        out.extend(&text[i + 1..close]);
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        out.push(text[i]);
        i += 1;
    }
    out
}

/// Each `**strong**` and `__strong__` as its words (`/(\*\*|__)(.*?)\1/g`): the nearest
/// closing pair on the same line.
fn strong_as_text(text: &[char]) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let mark = text[i];
        if (mark == '*' || mark == '_') && text.get(i + 1) == Some(&mark) {
            let mut close = None;
            for at in i + 2..text.len() {
                if text[at] == mark && text.get(at + 1) == Some(&mark) {
                    close = Some(at);
                    break;
                }
                if is_line_terminator(text[at]) {
                    break;
                }
            }
            if let Some(close) = close {
                out.extend(&text[i + 2..close]);
                i = close + 2;
                continue;
            }
        }
        out.push(text[i]);
        i += 1;
    }
    out
}

/// Each `*emphasis*` and `_emphasis_` between words' edges as its words
/// (`/(^|[^\w*])[*_]([^*_\n]+)[*_](?=[^\w*]|$)/g`).
fn emphasis_as_text(text: &[char]) -> Vec<char> {
    // The emphasis whose opening mark is at `at`: where its words end, and where it does.
    let emphasis_at = |at: usize| -> Option<(usize, usize)> {
        if !matches!(text.get(at), Some('*' | '_')) {
            return None;
        }
        let mut end = at + 1;
        while end < text.len() && !matches!(text[end], '*' | '_' | '\n') {
            end += 1;
        }
        if end == at + 1 || !matches!(text.get(end), Some('*' | '_')) {
            return None;
        }
        let after = text.get(end + 1);
        after
            .is_none_or(|&c| !is_ascii_word(c) && c != '*')
            .then_some((end, end + 1))
    };
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if i == 0 {
            if let Some((words_end, end)) = emphasis_at(0) {
                out.extend(&text[1..words_end]);
                i = end;
                continue;
            }
        }
        let before = text[i];
        if !is_ascii_word(before) && before != '*' {
            if let Some((words_end, end)) = emphasis_at(i + 1) {
                out.push(before);
                out.extend(&text[i + 2..words_end]);
                i = end;
                continue;
            }
        }
        out.push(before);
        i += 1;
    }
    out
}

/// Every `<` Markdown reads as text, not as the start of a tag, a comment or a declaration,
/// as [`TEXT_LESS_THAN_MARK`] (`markTextLessThans`): one before white space, a digit or
/// anything else none of those starts with, or at the end. A run goes with the character
/// after its last one.
fn mark_text_less_thans(text: &[char]) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] != '<' {
            out.push(text[i]);
            i += 1;
            continue;
        }
        let run = text[i..].iter().take_while(|&&c| c == '<').count();
        let next = text.get(i + run).copied();
        let starts_markup = next.is_some_and(|c| {
            c == CODE_MARK || c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')
        });
        let mark = if starts_markup {
            '<'
        } else {
            TEXT_LESS_THAN_MARK
        };
        out.extend(std::iter::repeat_n(mark, run));
        i += run;
    }
    out
}

/// `text` with each run of white space one space (`replace(/\s+/g, " ")`).
pub(crate) fn collapse_white_space(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if is_js_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

/// Each code span set aside put back (`/\u{E000}(\d+)\u{E000}/g`): one never set aside is
/// nothing.
fn put_code_back(text: &str, code: &[String]) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == CODE_MARK {
            let digits = chars[i + 1..]
                .iter()
                .take_while(|c| c.is_ascii_digit())
                .count();
            if digits > 0 && chars.get(i + 1 + digits) == Some(&CODE_MARK) {
                let position: String = chars[i + 1..i + 1 + digits].iter().collect();
                if let Some(span) = position.parse::<usize>().ok().and_then(|at| code.get(at)) {
                    out.push_str(span);
                }
                i += digits + 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// A line of Markdown as plain text (`stripInlineMarkdown`): links and images as their text,
/// emphasis as its words, tags and comments taken out, a `<` that is text kept, and inline code
/// kept as written.
pub fn strip_inline_markdown(text: &str) -> String {
    let mut code: Vec<String> = Vec::new();
    let cleaned: Vec<char> = text
        .chars()
        .filter(|&c| c != CODE_MARK && c != TEXT_LESS_THAN_MARK)
        .collect();
    let without_code = set_code_aside(&cleaned, &mut code);
    let read = links_as_text(&without_code, true);
    let read = links_as_text(&read, false);
    let read = reference_links_as_text(&read);
    let read = strong_as_text(&read);
    let read = emphasis_as_text(&read);
    let read: String = mark_text_less_thans(&read).into_iter().collect();
    let without_markup = remove_html_markup(&read).replace(TEXT_LESS_THAN_MARK, "<");
    let collapsed = collapse_white_space(&without_markup);
    js_trim(&put_code_back(&collapsed, &code)).to_string()
}

// ============================================================================
// summarizeDocsPage (SearchIndex.ts)
// ============================================================================

/// An h2 or h3 heading of a page, as its summary lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsSummaryHeading {
    /// 2 or 3.
    pub level: u8,
    /// Its words, as plain text.
    pub text: String,
    /// Its anchor on the page.
    pub anchor: String,
}

/// A page's search material (`DocsPageSummary`): its first paragraph of prose and its h2
/// and h3 headings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocsPageSummary {
    /// The first paragraph of prose, as plain text, cut at a word to 180 characters with `…`.
    pub description: String,
    /// The h2 and h3 headings, in order.
    pub headings: Vec<DocsSummaryHeading>,
}

/// Whether a line starts something other than prose: a component, a tab, a quote, a table, a
/// list's item, an image or markup (`NOT_PROSE`); `images_and_markup` false reads it as the
/// Glossary does, without the last two.
fn is_not_prose(line: &str, images_and_markup: bool) -> bool {
    let rest = line.trim_start_matches(is_js_space);
    let mut chars = rest.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if rest.starts_with(":::")
        || first == '>'
        || first == '|'
        || (images_and_markup && (rest.starts_with("![") || first == '<'))
    {
        return true;
    }
    if let Some(after) = rest.strip_prefix("@tab") {
        if after.chars().next().is_none_or(|c| !is_ascii_word(c)) {
            return true;
        }
    }
    if matches!(first, '-' | '*' | '+') {
        return chars.next().is_some_and(is_js_space);
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        let mut after = rest[digits..].chars();
        return matches!(after.next(), Some('.' | ')')) && after.next().is_some_and(is_js_space);
    }
    false
}

/// The first `units` UTF-16 code units of `text`, without half of a character.
fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut counted = 0;
    for (at, c) in text.char_indices() {
        counted += c.len_utf16();
        if counted > units {
            return &text[..at];
        }
    }
    text
}

/// A page's search material (`summarizeDocsPage`): its h2 and h3 headings with their anchors,
/// and its first paragraph of prose as a description. Fenced code and the components' own
/// lines are skipped, and the first line - the page's title - is not read.
pub fn summarize_docs_page(markdown: &str) -> DocsPageSummary {
    let mut headings: Vec<DocsSummaryHeading> = Vec::new();
    let mut description = String::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut in_fence = false;

    let flush = |paragraph: &mut Vec<&str>, description: &mut String| {
        if description.is_empty() && !paragraph.is_empty() {
            let text = strip_inline_markdown(&paragraph.join(" "));
            if !text.is_empty() {
                *description = if super::search_words::utf16_len(&text) > DESCRIPTION_LENGTH {
                    let cut = utf16_prefix(&text, DESCRIPTION_LENGTH - 1);
                    // `.replace(/\s+\S*$/, "")`: the last word, cut or not, goes with the
                    // white space before it.
                    let kept = match cut.rfind(is_js_space) {
                        Some(last_space) => {
                            let space_end = last_space
                                + cut[last_space..].chars().next().map_or(1, char::len_utf8);
                            cut[..space_end].trim_end_matches(is_js_space)
                        }
                        None => cut,
                    };
                    format!("{kept}…")
                } else {
                    text
                };
            }
        }
        paragraph.clear();
    };

    for line in markdown.split('\n').skip(1) {
        if is_fence_line(line) {
            flush(&mut paragraph, &mut description);
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some((level, text)) = read_heading(line, 1, 6) {
            flush(&mut paragraph, &mut description);
            if (2..=3).contains(&level) {
                headings.push(DocsSummaryHeading {
                    level: level as u8,
                    text: strip_inline_markdown(text),
                    anchor: slugify_markdown_heading(js_trim(text)),
                });
            }
            continue;
        }
        let trimmed = js_trim(line);
        if !trimmed.is_empty() && !is_not_prose(line, true) {
            paragraph.push(trimmed);
        } else {
            flush(&mut paragraph, &mut description);
        }
    }
    flush(&mut paragraph, &mut description);

    DocsPageSummary {
        description,
        headings,
    }
}

// ============================================================================
// A page's body, split at its headings (AIDocsReader.ts splitDocsBody)
// ============================================================================

/// An h2 or h3 section of a page's body (`DocsBodySection`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsBodySection {
    /// Its heading, without backticks, asterisks and underscores.
    pub title: String,
    /// Its heading's anchor.
    pub anchor: String,
    /// The heading's own line, as written.
    pub heading: String,
    /// The lines under it, up to the next heading.
    pub body: String,
}

/// A page's body, line by line (`splitDocsBody`): the lines before its first heading, and each
/// h2 and h3 section with its heading's line and the lines under it up to the next one. Every
/// line of the body is in exactly one of them.
pub fn split_docs_body(markdown: &str) -> (String, Vec<DocsBodySection>) {
    let mut before: Vec<&str> = Vec::new();
    let mut sections: Vec<DocsBodySection> = Vec::new();
    let mut current: Option<(DocsBodySection, Vec<&str>)> = None;
    let mut in_fence = false;
    for line in markdown.split('\n') {
        if is_fence_line(line) {
            in_fence = !in_fence;
        }
        let heading = if in_fence {
            None
        } else {
            read_heading(line, 2, 3)
        };
        if let Some((_, text)) = heading {
            if let Some((mut section, lines)) = current.take() {
                section.body = lines.join("\n");
                sections.push(section);
            }
            current = Some((
                DocsBodySection {
                    title: text
                        .chars()
                        .filter(|c| !matches!(c, '`' | '*' | '_'))
                        .collect(),
                    anchor: slugify_markdown_heading(js_trim(text)),
                    heading: line.to_string(),
                    body: String::new(),
                },
                Vec::new(),
            ));
            continue;
        }
        match current.as_mut() {
            Some((_, lines)) => lines.push(line),
            None => before.push(line),
        }
    }
    if let Some((mut section, lines)) = current.take() {
        section.body = lines.join("\n");
        sections.push(section);
    }
    (before.join("\n"), sections)
}

// ============================================================================
// What a section says, as plain text (AIDocsReader.ts plainTextOfDocs)
// ============================================================================

/// Whether a trimmed line is a table's rule: `| --- | :---: |`.
fn is_table_rule(line: &str) -> bool {
    line.contains('-')
        && line
            .chars()
            .all(|c| is_js_space(c) || matches!(c, ':' | '|' | '-'))
}

/// `line` without a component's own syntax: `:::details More` is `More`.
fn without_component(line: &str) -> &str {
    let rest = line.trim_start_matches(':');
    if line.len() - rest.len() < 3 {
        return line;
    }
    rest.trim_start_matches(is_js_space)
        .trim_start_matches(|c: char| c.is_ascii_lowercase() || c == '-')
        .trim_start_matches(is_js_space)
}

/// `line` without what opens it and is not its words: a heading's marks, a quote's and its
/// callout's, a list's bullet or number, a tab's.
fn without_line_marker(line: &str) -> &str {
    let after_space = |marker_length: usize| {
        let after = &line[marker_length..];
        let words = after.trim_start_matches(is_js_space);
        if words.len() < after.len() {
            words
        } else {
            line
        }
    };
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        return after_space(hashes);
    }
    if let Some(quoted) = line.strip_prefix('>') {
        let quoted = quoted.trim_start_matches(is_js_space);
        let callout = quoted.strip_prefix("[!").and_then(|rest| {
            let name = rest.bytes().take_while(u8::is_ascii_uppercase).count();
            (name > 0).then(|| rest[name..].strip_prefix(']')).flatten()
        });
        return callout.map_or(quoted, |words| words.trim_start_matches(is_js_space));
    }
    if line.starts_with(['-', '*', '+']) {
        return after_space(1);
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && line[digits..].starts_with(['.', ')']) {
        return after_space(digits + 1);
    }
    if line.starts_with("@tab") {
        return after_space("@tab".len());
    }
    line
}

/// What a page or a section says, as plain text (`plainTextOfDocs`): fenced code, tables' rules
/// and components' own syntax left out, a collapsible's title kept, links and emphasis read as
/// their words.
pub fn plain_text_of_docs(markdown: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut in_fence = false;
    for line in markdown.split('\n') {
        if is_fence_line(line) {
            in_fence = !in_fence;
            continue;
        }
        let trimmed = js_trim(line);
        if in_fence || trimmed.is_empty() || is_table_rule(trimmed) {
            continue;
        }
        let text = without_line_marker(without_component(trimmed)).replace('|', " ");
        if !js_trim(&text).is_empty() {
            lines.push(strip_inline_markdown(&text));
        }
    }
    js_trim(&collapse_white_space(&lines.join(" "))).to_string()
}

// ============================================================================
// The Glossary's terms and other names (Glossary.ts parseGlossary)
// ============================================================================

/// A Glossary term, as the docs reader indexes its other names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GlossaryTerm {
    /// The English heading's anchor: the same in every language.
    pub(crate) id: String,
    /// The term, as the heading says it.
    pub(crate) term: String,
    /// The definition, as plain text.
    pub(crate) definition: String,
    /// The other names the term goes by, as plain text.
    pub(crate) also_called: Vec<String>,
}

struct ReadTerm {
    term: String,
    paragraphs: Vec<String>,
}

/// The terms of a Glossary page, in order, each with its paragraphs (`readTerms`).
fn read_glossary_terms(markdown: &str) -> Vec<ReadTerm> {
    let mut terms: Vec<ReadTerm> = Vec::new();
    let mut in_term = false;
    let mut paragraph: Vec<&str> = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    let end_paragraph = |terms: &mut Vec<ReadTerm>, in_term: bool, paragraph: &mut Vec<&str>| {
        if in_term && !paragraph.is_empty() {
            if let Some(term) = terms.last_mut() {
                term.paragraphs.push(paragraph.join(" "));
            }
        }
        paragraph.clear();
    };
    for line in markdown.split('\n') {
        let fence_match = fence_of(line);
        if fence_match.is_some() || fence.is_some() {
            end_paragraph(&mut terms, in_term, &mut paragraph);
            if let Some((marker, run, _)) = fence_match {
                match fence {
                    None => fence = Some((marker, run)),
                    Some((open, length)) if open == marker && run >= length => fence = None,
                    Some(_) => {}
                }
            }
            continue;
        }
        // `/^(#{2,3})[ \t](.+)$/`
        let hashes = line.bytes().take_while(|&b| b == b'#').count();
        let heading = (2..=3)
            .contains(&hashes)
            .then(|| line[hashes..].strip_prefix([' ', '\t']))
            .flatten()
            .filter(|text| !text.is_empty() && !text.contains(is_line_terminator));
        if let Some(text) = heading {
            end_paragraph(&mut terms, in_term, &mut paragraph);
            if hashes == 2 {
                in_term = false;
            } else {
                terms.push(ReadTerm {
                    term: js_trim(text).to_string(),
                    paragraphs: Vec::new(),
                });
                in_term = true;
            }
            continue;
        }
        if js_trim(line).is_empty() || is_not_prose(line, false) {
            end_paragraph(&mut terms, in_term, &mut paragraph);
            continue;
        }
        paragraph.push(js_trim(line));
    }
    end_paragraph(&mut terms, in_term, &mut paragraph);
    terms
}

/// The spans `open` and `close` mark, with what is between them (none of `close`'s first
/// character, one at least): `/\*\*([^*]+)\*\*/g` and `` /`([^`]+)`/g ``.
fn spans(text: &str, mark: &str) -> Vec<(usize, String)> {
    let mut found: Vec<(usize, String)> = Vec::new();
    let Some(stop) = mark.chars().next() else {
        return found;
    };
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        if let Some(inner) = rest.strip_prefix(mark) {
            let words = inner.find(stop).unwrap_or(inner.len());
            if words > 0 && inner[words..].starts_with(mark) {
                found.push((at, inner[..words].to_string()));
                at += mark.len() * 2 + words;
                continue;
            }
        }
        at += rest.chars().next().map_or(1, char::len_utf8);
    }
    found
}

/// The headings of a page as their levels and code samples (`getMarkdownHeadingShape`).
fn heading_shape(markdown: &str) -> String {
    read_markdown_headings(markdown)
        .iter()
        .map(|heading| format!("{}[{}]", heading.level, heading.code.join(",")))
        .collect::<Vec<String>>()
        .join(" ")
}

/// The terms of a Glossary page, each with the id of the English term in its place
/// (`parseGlossary`); `None` when the two copies are not the same shape, so no term is given
/// another's id.
pub(crate) fn parse_glossary(english_markdown: &str, markdown: &str) -> Option<Vec<GlossaryTerm>> {
    if heading_shape(english_markdown) != heading_shape(markdown) {
        return None;
    }
    let english_terms = read_glossary_terms(english_markdown);
    read_glossary_terms(markdown)
        .into_iter()
        .enumerate()
        .map(|(index, read)| {
            let id = slugify_markdown_heading(&english_terms.get(index)?.term);
            // The names line is the last paragraph, when it links to a docs page.
            let last = read.paragraphs.last().map_or("", String::as_str);
            let named = read.paragraphs.len() > 1 && last.contains("](/docs/");
            let names = if named { last } else { "" };
            let definition = if named {
                &read.paragraphs[..read.paragraphs.len() - 1]
            } else {
                &read.paragraphs[..]
            };
            let mut also_called: Vec<(usize, String)> = spans(names, "**");
            also_called.extend(spans(names, "`"));
            also_called.sort_by_key(|(at, _)| *at);
            Some(GlossaryTerm {
                id,
                term: strip_inline_markdown(&read.term),
                definition: strip_inline_markdown(&definition.join(" ")),
                also_called: also_called
                    .into_iter()
                    .map(|(_, name)| js_trim(&name).to_string())
                    .collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_are_read_as_nodes_pattern_reads_them() {
        assert_eq!(read_heading("## Set up", 2, 3), Some((2, "Set up")));
        assert_eq!(read_heading("### Set up ###", 2, 3), Some((3, "Set up")));
        assert_eq!(read_heading("## Use C#", 2, 3), Some((2, "Use C")));
        assert_eq!(read_heading("## C# basics", 2, 3), Some((2, "C# basics")));
        assert_eq!(read_heading("#### Deep", 2, 3), None);
        assert_eq!(read_heading("##Tight", 2, 3), None);
        assert_eq!(read_heading("##   ", 2, 3), Some((2, " ")));
        assert_eq!(read_heading("## \r", 2, 3), None);
        assert_eq!(read_heading("# Title", 1, 6), Some((1, "Title")));
    }

    #[test]
    fn inline_markdown_is_read_as_its_words() {
        for (markdown, text) in [
            ("See [the docs](/docs/x) now", "See the docs now"),
            ("![A shot](/a.png) here", "A shot here"),
            ("**Bold** and __strong__", "Bold and strong"),
            ("an *emphasis* and _this_", "an emphasis and this"),
            ("snake_case_name stays", "snake_case_name stays"),
            (
                "`oneuptime <resource> list` runs",
                "oneuptime <resource> list runs",
            ),
            ("LCP < 2.5 s and <b>bold</b>", "LCP < 2.5 s and bold"),
            ("p99<threshold", "p99threshold"),
            ("a\u{E000}0\u{E000} mark", "a0 mark"),
            ("``unclosed", "unclosed"),
            ("<!-- note --> kept", "kept"),
            ("  spaced   out  ", "spaced out"),
        ] {
            assert_eq!(strip_inline_markdown(markdown), text, "{markdown}");
        }
    }

    #[test]
    fn markup_is_taken_out_whole() {
        assert_eq!(remove_html_markup("a <b title=\"x > y\">c</b> d"), "a c d");
        assert_eq!(remove_html_markup("a <script b"), "a script b");
        assert_eq!(remove_html_markup("x <!-- a > b --> y"), "x  y");
        assert_eq!(remove_html_markup("1 < 2 > 0"), "1  0");
        // Unclosed comments (exercising comment_close = Some(None)) and helper boundaries.
        assert_eq!(
            remove_html_markup("x <!-- unclosed <!-- second >"),
            "x !-- unclosed !-- second >"
        );
        assert_eq!(find_from(&['a'], &[], 0), None);
        assert_eq!(find_from(&['a'], &['a', 'b'], 0), None);
        assert!(!is_not_prose("   ", true));
        assert!(is_not_prose("@tab Rust", true));
        assert_eq!(utf16_prefix("short", 20), "short");
        assert!(spans("hello", "").is_empty());
    }
}
