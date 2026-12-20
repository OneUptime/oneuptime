use super::*;

// ============================================================================
// 5. EmailPlainText (Linear HTML-to-Text Converter)
// ============================================================================

/// The character a named reference stands for (Node's `NAMED_REFERENCES`), in any letter case.
pub(super) fn decode_named_entity(name: &str) -> Option<char> {
    Some(match name.to_ascii_lowercase().as_str() {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "middot" => '\u{00B7}',
        "copy" => '\u{00A9}',
        "reg" => '\u{00AE}',
        "trade" => '\u{2122}',
        "hellip" => '\u{2026}',
        "mdash" => '\u{2014}',
        "ndash" => '\u{2013}',
        "bull" => '\u{2022}',
        "rarr" => '\u{2192}',
        "larr" => '\u{2190}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201C}',
        "rdquo" => '\u{201D}',
        "laquo" => '\u{00AB}',
        "raquo" => '\u{00BB}',
        "times" => '\u{00D7}',
        "deg" => '\u{00B0}',
        "zwnj" => '\u{200C}',
        "zwj" => '\u{200D}',
        _ => return None,
    })
}

/// The longest reference read, `&` to `;`: "&#x10FFFF;" and the longest name known.
pub(super) const MAX_REFERENCE_LENGTH: usize = 12;

/// The code point the reference `text` starts with names, and its length (to just past its
/// `;`). A number names any code point Unicode has - half of a surrogate pair too - as Node's
/// `characterOf` reads one.
pub(super) fn reference_at(text: &str) -> Option<(u32, usize)> {
    let rest = text.strip_prefix('&')?;
    let semi = rest
        .bytes()
        .take(MAX_REFERENCE_LENGTH)
        .position(|b| b == b';')?;
    let name = &rest[..semi];
    let end = 1 + semi + 1;
    let Some(number) = name.strip_prefix('#') else {
        return decode_named_entity(name).map(|c| (u32::from(c), end));
    };
    let (digits, radix) = match number.strip_prefix(['x', 'X']) {
        Some(hex) => (hex, 16),
        None => (number, 10),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    u32::from_str_radix(digits, radix)
        .ok()
        .filter(|code_point| (1..=0x10_FFFF).contains(code_point))
        .map(|code_point| (code_point, end))
}

/// Decodes HTML named and numeric character references once, as Node's
/// `decodeCharacterReferences` (packages/Common/Server/Utils/Mail/EmailPlainText.ts) does:
/// `&amp;lt;` is `&lt;`, never `<`, and names it does not know and numbers that are no
/// character stay as they are written. A reference to half of a surrogate pair is joined to
/// the other half when that is the next reference, as JavaScript joins the two, and is U+FFFD -
/// what a lone half goes out as - on its own. (Node looks names up in a plain object, so
/// `&constructor;` and `&__proto__;` come out there as what `Object.prototype` holds; they
/// stay as written here.)
pub fn decode_character_references(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(found) = text[search..].find('&') {
        let at = search + found;
        let Some((code_point, length)) = reference_at(&text[at..]) else {
            search = at + 1;
            continue;
        };
        let mut end = at + length;
        let mut decoded = char::from_u32(code_point);
        if (0xD800..0xDC00).contains(&code_point) {
            if let Some((low @ 0xDC00..=0xDFFF, low_length)) = reference_at(&text[end..]) {
                decoded = char::from_u32(0x1_0000 + ((code_point - 0xD800) << 10) + (low - 0xDC00));
                end += low_length;
            }
        }
        out.push_str(&text[copied..at]);
        out.push(decoded.unwrap_or(char::REPLACEMENT_CHARACTER));
        copied = end;
        search = end;
    }
    out.push_str(&text[copied..]);
    out
}

/// Whitespace as JavaScript reads it (`ou_config::js::is_whitespace`).
pub(super) const fn is_js_whitespace(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// `text.trim()` as JavaScript trims (`ou_config::js::trim`).
pub(super) fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// `parseInt(value, 10)` as JavaScript reads it (`ou_config::js::parse_int`).
pub(super) fn parse_js_int(value: &str) -> Option<f64> {
    let parsed = ou_config::js::parse_int(value, Some(10));
    (!parsed.is_nan()).then_some(parsed)
}

/// A whole number as JavaScript writes it (`String(n)`): its digits below 10^21, exponent
/// notation from there (`1e+21`), and `Infinity`.
pub(super) fn js_number_text(number: f64) -> String {
    if number.is_infinite() {
        return if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_owned();
    }
    if number.abs() < 1e21 {
        // Every whole double below 10^21 fits an i128 exactly; -0 is written "0".
        return (number as i128).to_string();
    }
    format!("{number:e}").replacen('e', "e+", 1)
}

pub(super) fn is_never_shown_tag(name: &str) -> bool {
    matches!(
        name,
        "head" | "title" | "style" | "script" | "template" | "noscript"
    )
}

pub(super) fn is_raw_text_tag(name: &str) -> bool {
    matches!(name, "style" | "script" | "iframe" | "noembed" | "noframes")
}

pub(super) fn is_void_tag(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "source"
            | "track"
            | "wbr"
    )
}

pub(super) fn is_paragraph_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "ul"
            | "ol"
            | "blockquote"
            | "pre"
            | "table"
    )
}

pub(super) fn is_line_tag(name: &str) -> bool {
    matches!(
        name,
        "div"
            | "tr"
            | "li"
            | "dt"
            | "dd"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "center"
            | "tbody"
            | "thead"
            | "tfoot"
    )
}

// ---------------------------------------------------------------------------
// Reading an email's HTML as Node's `replaceHtmlMarkup` (packages/Common/Types/HtmlMarkup.ts)
// reads it with `rawTextElements`, as `EmailPlainText.fromHtml` does:
//
// - every `<` opens markup; a comment ends at the first `-->` after its `<!-` (`<!-->` and
//   `<!--->` end at once), a tag at its first `>` outside a quoted attribute value;
// - a `<` whose markup never ends is dropped on its own, and the text after it stays;
// - `script`, `style`, `iframe`, `noembed` and `noframes` are markup whole, start tag to the
//   `>` of their end tag; what `title`, `textarea` and `xmp` hold is read on its own, so
//   nothing in it runs past their end tag; a start tag no end tag follows is an ordinary tag.
//
// It reads in time that grows with the length of the HTML alone, as Node's does.
// ---------------------------------------------------------------------------

/// What the reading leaves where each tag or comment was (Node's `TAG_MARK`). The text is
/// parted at it afterwards, as Node parts it.
pub(super) const TAG_MARK: char = '\0';

pub(super) const COMMENT_OPEN: &str = "<!--";
pub(super) const COMMENT_CLOSE: &str = "-->";

/// The elements read by name, and whether what one holds is never shown - markup whole, start
/// tag to end tag - rather than text, read on its own.
pub(super) const NAMED_ELEMENTS: [(&str, bool); 8] = [
    ("script", true),
    ("style", true),
    ("iframe", true),
    ("noembed", true),
    ("noframes", true),
    ("title", false),
    ("textarea", false),
    ("xmp", false),
];

/// Whether a tag's name ends at this byte, as a browser's tokenizer reads one: at ASCII
/// whitespace, a `/` or the `>`.
pub(super) const fn ends_tag_name(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\x0C' | b'\r' | b' ' | b'/' | b'>')
}

/// Whether `html` holds `name` at `at`, in any letter case, and then the end of a name.
pub(super) fn names_at(html: &str, at: usize, name: &str) -> bool {
    let written = &html.as_bytes()[at..];
    written
        .get(..name.len())
        .is_some_and(|written_name| written_name.eq_ignore_ascii_case(name.as_bytes()))
        && written.get(name.len()).copied().is_some_and(ends_tag_name)
}

/// Where the first end tag of `name` at or after `from` starts: `</`, the name in any letter
/// case, then the end of a name.
pub(super) fn find_end_tag(html: &str, from: usize, name: &str) -> Option<usize> {
    let mut search = from;
    while let Some(found) = html[search..].find("</") {
        let at = search + found;
        if names_at(html, at + 2, name) {
            return Some(at);
        }
        search = at + 2;
    }
    None
}

/// Where the tag whose body starts at `body` (just after its `<`) ends: just past its first
/// `>` outside a quoted attribute value, or `None` when it never ends. A quote opens a value
/// only where one can start - after `=` and any whitespace - and the value runs to the next
/// quote of its kind; anywhere else a quote is text in the tag.
pub(super) fn scan_tag_end(html: &str, body: usize) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut value_next = false;
    for (offset, c) in html[body..].char_indices() {
        if let Some(open_quote) = quote {
            if c == open_quote {
                quote = None;
            }
            continue;
        }
        match c {
            '>' => return Some(body + offset + 1),
            '"' | '\'' if value_next => {
                quote = Some(c);
                value_next = false;
            }
            '=' => value_next = true,
            c if is_js_whitespace(c) => {}
            _ => value_next = false,
        }
    }
    None
}

/// [`scan_tag_end`] for every body position from `from` on, worked out once from the end of
/// the text (Node's `findTagEnds`): once one tag is found never to end, every later one is
/// looked up here, so a text of `<` that never end is still read in linear time.
#[derive(Debug)]
pub(super) struct TagEnds {
    /// The body position entry 0 is.
    pub(super) from: usize,
    /// For each byte from `from` on (read at character starts), where a tag whose body
    /// starts there ends.
    pub(super) ends: Vec<Option<NonZeroUsize>>,
}

impl TagEnds {
    pub(super) fn new(html: &str, from: usize) -> Self {
        // The end, read from a position outside any attribute value.
        let mut ends: Vec<Option<NonZeroUsize>> = vec![None; html.len() - from + 1];
        // The end, read from the next position after an "=", where a quote opens a value.
        let mut next_value_end: Option<NonZeroUsize> = None;
        // The nearest quote of each kind after the position being read.
        let mut next_double_quote: Option<usize> = None;
        let mut next_single_quote: Option<usize> = None;

        for (entry, c) in html[from..].char_indices().rev() {
            let next_end = ends[entry + c.len_utf8()];
            let (end, value_end) = match c {
                '>' => {
                    let end = NonZeroUsize::new(from + entry + 1);
                    (end, end)
                }
                '=' => (next_value_end, next_value_end),
                '"' | '\'' => {
                    let next_quote = if c == '"' {
                        &mut next_double_quote
                    } else {
                        &mut next_single_quote
                    };
                    // The value runs to the next quote of its kind; the tag goes on after it.
                    let value_end = next_quote.and_then(|close| ends[close + 1]);
                    *next_quote = Some(entry);
                    (next_end, value_end)
                }
                c if is_js_whitespace(c) => (next_end, next_value_end),
                // Anything else after an "=" is an unquoted value, which no quote opens.
                _ => (next_end, next_end),
            };
            ends[entry] = end;
            next_value_end = value_end;
        }

        Self { from, ends }
    }

    pub(super) fn end_of(&self, body: usize) -> Option<usize> {
        self.ends[body - self.from].map(NonZeroUsize::get)
    }
}

/// Where a named element whose start tag was read ends.
#[derive(Debug, Clone, Copy)]
pub(super) enum ElementEnd {
    /// A hidden element: just past the `>` of its end tag.
    Whole(usize),
    /// A text element: where its end tag starts.
    Text(usize),
}

/// What one reading of a text keeps track of (the locals of Node's `replaceHtmlMarkup`).
#[derive(Debug)]
pub(super) struct Reading<'h> {
    pub(super) html: &'h str,
    /// Where every tag ends, from the body of the first tag found never to end on.
    pub(super) tag_ends: Option<TagEnds>,
    /// Whether a comment was found never to close: no `-->` is left for a later one either,
    /// and the text after it is not searched again.
    pub(super) no_comment_close: bool,
    /// For each named element, whether a start tag was found that no end tag follows: then
    /// none follows a later one either.
    pub(super) no_end_tag: [bool; NAMED_ELEMENTS.len()],
}

impl<'h> Reading<'h> {
    pub(super) const fn new(html: &'h str) -> Self {
        Self {
            html,
            tag_ends: None,
            no_comment_close: false,
            no_end_tag: [false; NAMED_ELEMENTS.len()],
        }
    }

    /// Where the comment at `open` ends: just past the first `-->` after its `<!-`.
    pub(super) fn comment_end(&mut self, open: usize) -> Option<usize> {
        if self.no_comment_close {
            return None;
        }
        let search_from = open + 2;
        let close = self.html[search_from..].find(COMMENT_CLOSE);
        self.no_comment_close = close.is_none();
        close.map(|at| search_from + at + COMMENT_CLOSE.len())
    }

    /// Where the tag at `open` ends ([`scan_tag_end`]), looked up in [`TagEnds`] once a tag
    /// was found never to end.
    pub(super) fn tag_end(&mut self, open: usize) -> Option<usize> {
        if let Some(ends) = &self.tag_ends {
            return ends.end_of(open + 1);
        }
        let end = scan_tag_end(self.html, open + 1);
        if end.is_none() {
            self.tag_ends = Some(TagEnds::new(self.html, open + 1));
        }
        end
    }

    /// Where the named element whose start tag ends at `tag_end` ends, or `None` when no end
    /// tag follows - the start tag is then an ordinary tag.
    pub(super) fn element_end(&mut self, element: usize, tag_end: usize) -> Option<ElementEnd> {
        if self.no_end_tag[element] {
            return None;
        }
        let (name, hidden) = NAMED_ELEMENTS[element];
        let end = find_end_tag(self.html, tag_end, name).and_then(|end_tag_at| {
            if !hidden {
                return Some(ElementEnd::Text(end_tag_at));
            }
            let after_name = end_tag_at + 2 + name.len();
            self.html[after_name..]
                .find('>')
                .map(|at| ElementEnd::Whole(after_name + at + 1))
        });
        if end.is_none() {
            self.no_end_tag[element] = true;
        }
        end
    }
}

/// An email's HTML read as text with a [`TAG_MARK`] where each tag or comment was, and those
/// tags and comments as they are written.
#[derive(Debug, Default)]
pub(super) struct MarkupReader<'a> {
    pub(super) marked: String,
    pub(super) tags: Vec<&'a str>,
}

impl<'a> MarkupReader<'a> {
    pub(super) fn markup(&mut self, markup: &'a str) {
        self.marked.push(TAG_MARK);
        self.tags.push(markup);
    }

    pub(super) fn read(&mut self, html: &'a str, raw_text_elements: bool) {
        let Some(first_open) = html.find('<') else {
            self.marked.push_str(html);
            return;
        };
        // No markup that starts after the last ">" can end; with no ">" after the first "<",
        // none ends at all and every "<" goes on its own.
        let last_greater_than = match html.rfind('>') {
            Some(at) if at > first_open => at,
            _ => {
                html.split('<').for_each(|text| self.marked.push_str(text));
                return;
            }
        };

        let mut reading = Reading::new(html);
        let mut index = 0;
        while let Some(found) = html[index..].find('<') {
            let open = index + found;
            self.marked.push_str(&html[index..open]);
            // A "<" whose markup never ends goes on its own, and the text after it stays.
            index = open + 1;
            if open > last_greater_than {
                continue;
            }
            if html[open..].starts_with(COMMENT_OPEN) {
                if let Some(end) = reading.comment_end(open) {
                    self.markup(&html[open..end]);
                    index = end;
                }
                continue;
            }
            let Some(tag_end) = reading.tag_end(open) else {
                continue;
            };
            let element = NAMED_ELEMENTS
                .iter()
                .position(|&(name, _)| raw_text_elements && names_at(html, open + 1, name));
            match element.and_then(|element| reading.element_end(element, tag_end)) {
                Some(ElementEnd::Whole(end)) => {
                    self.markup(&html[open..end]);
                    index = end;
                }
                Some(ElementEnd::Text(end_tag_at)) => {
                    // Its content is read on its own, its end tag next. A run of "<" that ends
                    // the content goes, as Node's reading drops it.
                    let content = html[tag_end..end_tag_at].trim_end_matches('<');
                    self.markup(&html[open..tag_end]);
                    self.read(content, false);
                    index = end_tag_at;
                }
                None => {
                    self.markup(&html[open..tag_end]);
                    index = tag_end;
                }
            }
        }
        self.marked.push_str(&html[index..]);
    }
}

// ---------------------------------------------------------------------------
// The walk over what was read: Node's `EmailPlainText.fromHtml`
// (packages/Common/Server/Utils/Mail/EmailPlainText.ts), element by element.
// ---------------------------------------------------------------------------

/// The classes of a label whose value follows on its line - "Severity: Critical": a detail
/// card's (`Partials/DetailBoxField`) and a stat tile's ("Downtime: 21m").
pub(super) const LABEL_CLASSES: [&str; 2] = ["st-DetailCard-label", "st-Stat-label"];

/// A start tag: its name and the attributes the text reads.
#[derive(Debug, Default)]
pub(super) struct ParsedStartTag {
    pub(super) name: String,
    pub(super) href: Option<String>,
    pub(super) alt: Option<String>,
    pub(super) style: Option<String>,
    pub(super) class: Option<String>,
    pub(super) aria_hidden: Option<String>,
    pub(super) hidden: bool,
    pub(super) start: Option<String>,
    pub(super) is_self_closing: bool,
}

impl ParsedStartTag {
    /// Whether it is a label whose value follows on its line: its class attribute, parted at
    /// spaces, names a label class (Node's `isLabelTag`).
    pub(super) fn is_label(&self) -> bool {
        self.class.as_deref().is_some_and(|class| {
            class
                .split(' ')
                .any(|name| LABEL_CLASSES.contains(&js_trim(name)))
        })
    }

    /// Whether its own attributes or style keep it from being shown (Node's
    /// `isHiddenByItself`).
    pub(super) fn is_hidden_by_itself(&self) -> bool {
        self.hidden
            || self
                .aria_hidden
                .as_deref()
                .is_some_and(|value| js_trim(value).to_lowercase() == "true")
            || self.style.as_deref().is_some_and(|style| {
                style
                    .to_lowercase()
                    .chars()
                    .filter(|&c| !is_js_whitespace(c))
                    .collect::<String>()
                    .contains("display:none")
            })
    }
}

/// A start tag read a character at a time to the first `>` outside a quoted value (Node's
/// `readStartTag`).
pub(super) fn parse_start_tag(markup: &str) -> ParsedStartTag {
    let bytes = markup.as_bytes();
    let is_name_end = |b: u8| b.is_ascii_whitespace() || matches!(b, b'/' | b'>' | b'=');
    let mut i = 1usize;
    while i < bytes.len() && !is_name_end(bytes[i]) {
        i += 1;
    }
    let mut tag = ParsedStartTag {
        name: markup[1..i].to_lowercase(),
        is_self_closing: markup.ends_with("/>"),
        ..ParsedStartTag::default()
    };
    // Node reads the tag in UTF-16 code units. Where it steps into the middle of a surrogate
    // pair (past a stray "=" and its value, below), the pair's second half starts a name: one
    // that names no attribute it reads.
    let mut in_pair = false;

    while i < bytes.len() && bytes[i] != b'>' {
        if !in_pair && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
            continue;
        }
        let name_start = i;
        while i < bytes.len() && !is_name_end(bytes[i]) {
            i += 1;
        }
        let attribute = markup[name_start..i].to_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = "";
        if bytes.get(i) == Some(&b'=') {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let value_start;
            match bytes.get(i).copied() {
                Some(quote @ (b'"' | b'\'')) => {
                    value_start = i + 1;
                    i = markup[value_start..]
                        .find(char::from(quote))
                        .map_or(markup.len(), |at| value_start + at);
                    value = &markup[value_start..i];
                    i += 1;
                }
                _ => {
                    value_start = i;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    value = &markup[value_start..i];
                }
            }
        }
        let value = || Some(value.to_owned());
        if std::mem::take(&mut in_pair) {
            continue;
        }
        match attribute.as_str() {
            // Nothing a name can start with (an "="): Node steps one code unit more, past what
            // follows its value - a whole character, or the first half of a surrogate pair.
            "" => {
                if let Some(c) = markup.get(i..).and_then(|rest| rest.chars().next()) {
                    i += c.len_utf8();
                    in_pair = c.len_utf16() == 2;
                }
            }
            "href" => tag.href = value(),
            "alt" => tag.alt = value(),
            "style" => tag.style = value(),
            "class" => tag.class = value(),
            "aria-hidden" => tag.aria_hidden = value(),
            "hidden" => tag.hidden = true,
            "start" => tag.start = value(),
            _ => {}
        }
    }

    tag
}

/// The name of an end tag (`"</td >"` is `td`).
pub(super) fn end_tag_name(markup: &str) -> String {
    markup[2..]
        .split(|c: char| c == '>' || c == '/' || c.is_ascii_whitespace())
        .next()
        .unwrap_or_default()
        .to_lowercase()
}

/// A link's address as a reader is told it: web and mail addresses only, and never empty.
pub(super) fn shown_link_address(href: &str) -> Option<String> {
    let address = decode_character_references(js_trim(href));
    let lower = address.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(address)
    } else if lower.starts_with("mailto:") {
        Some(address["mailto:".len()..].to_owned()).filter(|address| !address.is_empty())
    } else {
        None
    }
}

/// Every run of spaces, tabs, line breaks and form feeds as one space.
pub(super) fn collapse_whitespace(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len());
    let mut in_whitespace = false;
    for c in text.chars() {
        let is_whitespace = matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C');
        if !is_whitespace {
            collapsed.push(c);
        } else if !in_whitespace {
            collapsed.push(' ');
        }
        in_whitespace = is_whitespace;
    }
    collapsed
}

/// The text, built a piece at a time: spaces held until a word shows they part words, and the
/// line breaks between blocks held until there is a line to break.
#[derive(Debug)]
pub(super) struct TextWriter {
    pub(super) buf: String,
    /// How many UTF-16 units were written: the length Node measures.
    pub(super) length: usize,
    pub(super) pending_space: bool,
    /// Line breaks owed before the next words (1: a new line, 2: a blank line).
    pub(super) pending_breaks: usize,
    pub(super) at_line_start: bool,
    /// After a label: the block breaks before its value are a space.
    pub(super) is_joining: bool,
}

impl TextWriter {
    pub(super) const fn new() -> Self {
        Self {
            buf: String::new(),
            length: 0,
            pending_space: false,
            pending_breaks: 0,
            at_line_start: true,
            is_joining: false,
        }
    }

    pub(super) fn push(&mut self, piece: &str) {
        self.buf.push_str(piece);
        self.length += piece.encode_utf16().count();
    }

    /// A label's words end with a colon, unless they end in one already.
    pub(super) fn end_label(&mut self) {
        if self.buf.chars().next_back().is_some_and(is_word_ending) {
            self.push(":");
        }
    }

    pub(super) fn break_line(&mut self, breaks: usize) {
        if self.buf.is_empty() || self.is_joining {
            return;
        }
        self.pending_breaks = self.pending_breaks.max(breaks);
        self.pending_space = false;
    }

    /// A line break written where it is: a `<br>`.
    pub(super) fn hard_break(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        self.flush_breaks();
        self.push("\n");
        self.at_line_start = true;
        self.pending_space = false;
    }

    pub(super) fn space(&mut self) {
        if !self.at_line_start {
            self.pending_space = true;
        }
    }

    /// What is written next goes on this line, after a space: a label's value.
    pub(super) fn join_next_block(&mut self) {
        self.pending_breaks = 0;
        self.is_joining = true;
        self.space();
    }

    pub(super) fn write(&mut self, words: &str) {
        if words.is_empty() {
            return;
        }
        self.flush_breaks();
        if self.pending_space && !self.at_line_start {
            self.push(" ");
        }
        self.pending_space = false;
        self.push(words);
        self.is_joining = false;
        self.at_line_start = words.ends_with('\n');
    }

    /// Text as a reader sees it: a run of spaces, tabs and line breaks is one space, and the
    /// writer places the spaces at its ends.
    pub(super) fn write_collapsed(&mut self, text: &str) {
        let collapsed = collapse_whitespace(text);
        if collapsed.starts_with(' ') {
            self.space();
        }
        let words = js_trim(&collapsed);
        if !words.is_empty() {
            self.write(words);
            if collapsed.ends_with(' ') {
                self.space();
            }
        }
    }

    pub(super) fn flush_breaks(&mut self) {
        if self.pending_breaks > 0 && !self.buf.is_empty() {
            self.push(&"\n".repeat(self.pending_breaks));
            self.at_line_start = true;
            self.pending_space = false;
        }
        self.pending_breaks = 0;
    }
}

/// The characters below U+10000 that `char::is_alphanumeric` counts and JavaScript's
/// `[\p{L}\p{N}]` does not - the marks and symbols Unicode counts as alphabetic: Devanagari's
/// vowel signs (Hindi "गंभीरता" ends in one), Arabic's harakat, circled letters - as inclusive
/// ranges. Worked out with Node 26 (Unicode 17) against Rust 1.100 (Unicode 18); a character
/// only a later Unicode assigns is left to `is_alphanumeric`.
#[rustfmt::skip]
pub(super) const ALPHABETIC_MARKS: [(u16, u16); 156] = [
    (0x0345, 0x0345), (0x0363, 0x036F), (0x05B0, 0x05BD), (0x05BF, 0x05BF), (0x05C1, 0x05C2),
    (0x05C4, 0x05C5), (0x05C7, 0x05C7), (0x0610, 0x061A), (0x064B, 0x0657), (0x0659, 0x065F),
    (0x0670, 0x0670), (0x06D6, 0x06DC), (0x06E1, 0x06E4), (0x06E7, 0x06E8), (0x06ED, 0x06ED),
    (0x0711, 0x0711), (0x0730, 0x073F), (0x07A6, 0x07B0), (0x0816, 0x0817), (0x081B, 0x0823),
    (0x0825, 0x0827), (0x0829, 0x082C), (0x0897, 0x0897), (0x08D4, 0x08DF), (0x08E3, 0x08E9),
    (0x08F0, 0x0903), (0x093A, 0x093B), (0x093E, 0x094C), (0x094E, 0x094F), (0x0955, 0x0957),
    (0x0962, 0x0963), (0x0981, 0x0983), (0x09BE, 0x09C4), (0x09C7, 0x09C8), (0x09CB, 0x09CC),
    (0x09D7, 0x09D7), (0x09E2, 0x09E3), (0x0A01, 0x0A03), (0x0A3E, 0x0A42), (0x0A47, 0x0A48),
    (0x0A4B, 0x0A4C), (0x0A51, 0x0A51), (0x0A70, 0x0A71), (0x0A75, 0x0A75), (0x0A81, 0x0A83),
    (0x0ABE, 0x0AC5), (0x0AC7, 0x0AC9), (0x0ACB, 0x0ACC), (0x0AE2, 0x0AE3), (0x0AFA, 0x0AFC),
    (0x0B01, 0x0B03), (0x0B3E, 0x0B44), (0x0B47, 0x0B48), (0x0B4B, 0x0B4C), (0x0B56, 0x0B57),
    (0x0B62, 0x0B63), (0x0B82, 0x0B82), (0x0BBE, 0x0BC2), (0x0BC6, 0x0BC8), (0x0BCA, 0x0BCC),
    (0x0BD7, 0x0BD7), (0x0C00, 0x0C04), (0x0C3E, 0x0C44), (0x0C46, 0x0C48), (0x0C4A, 0x0C4C),
    (0x0C55, 0x0C56), (0x0C62, 0x0C63), (0x0C81, 0x0C83), (0x0CBE, 0x0CC4), (0x0CC6, 0x0CC8),
    (0x0CCA, 0x0CCC), (0x0CD5, 0x0CD6), (0x0CE2, 0x0CE3), (0x0CF3, 0x0CF3), (0x0D00, 0x0D03),
    (0x0D3E, 0x0D44), (0x0D46, 0x0D48), (0x0D4A, 0x0D4C), (0x0D57, 0x0D57), (0x0D62, 0x0D63),
    (0x0D81, 0x0D83), (0x0DCF, 0x0DD4), (0x0DD6, 0x0DD6), (0x0DD8, 0x0DDF), (0x0DF2, 0x0DF3),
    (0x0E31, 0x0E31), (0x0E34, 0x0E3A), (0x0E4D, 0x0E4D), (0x0EB1, 0x0EB1), (0x0EB4, 0x0EB9),
    (0x0EBB, 0x0EBC), (0x0ECD, 0x0ECD), (0x0F71, 0x0F83), (0x0F8D, 0x0F97), (0x0F99, 0x0FBC),
    (0x102B, 0x1036), (0x1038, 0x1038), (0x103B, 0x103E), (0x1056, 0x1059), (0x105E, 0x1060),
    (0x1062, 0x1064), (0x1067, 0x106D), (0x1071, 0x1074), (0x1082, 0x108D), (0x108F, 0x108F),
    (0x109A, 0x109D), (0x1712, 0x1713), (0x1732, 0x1733), (0x1752, 0x1753), (0x1772, 0x1773),
    (0x17B6, 0x17C8), (0x1885, 0x1886), (0x18A9, 0x18A9), (0x1920, 0x192B), (0x1930, 0x1938),
    (0x1A17, 0x1A1B), (0x1A55, 0x1A5E), (0x1A61, 0x1A74), (0x1ABF, 0x1AC0), (0x1ACC, 0x1ACE),
    (0x1B00, 0x1B04), (0x1B35, 0x1B43), (0x1B80, 0x1B82), (0x1BA1, 0x1BA9), (0x1BAC, 0x1BAD),
    (0x1BE7, 0x1BF1), (0x1C24, 0x1C36), (0x1DD3, 0x1DF4), (0x24B6, 0x24E9), (0x2DE0, 0x2DFF),
    (0xA674, 0xA67B), (0xA69E, 0xA69F), (0xA802, 0xA802), (0xA80B, 0xA80B), (0xA823, 0xA827),
    (0xA880, 0xA881), (0xA8B4, 0xA8C3), (0xA8C5, 0xA8C5), (0xA8FF, 0xA8FF), (0xA926, 0xA92A),
    (0xA947, 0xA952), (0xA980, 0xA983), (0xA9B4, 0xA9BF), (0xA9E5, 0xA9E5), (0xAA29, 0xAA36),
    (0xAA43, 0xAA43), (0xAA4C, 0xAA4D), (0xAA7B, 0xAA7D), (0xAAB0, 0xAAB0), (0xAAB2, 0xAAB4),
    (0xAAB7, 0xAAB8), (0xAABE, 0xAABE), (0xAAEB, 0xAAEF), (0xAAF5, 0xAAF5), (0xABE3, 0xABEA),
    (0xFB1E, 0xFB1E),
];

/// Whether a label whose words end in `last` takes a colon: Node's `WORD_ENDING`,
/// `/[\p{L}\p{N})\]"'\u{2019}\u{201D}]/u`, tested on the last UTF-16 unit written - for a
/// character past U+FFFF, half of one, which never matches.
pub(super) fn is_word_ending(last: char) -> bool {
    let Ok(unit) = u16::try_from(u32::from(last)) else {
        return false;
    };
    let marks_from = ALPHABETIC_MARKS.partition_point(|&(_, end)| end < unit);
    let is_mark = ALPHABETIC_MARKS
        .get(marks_from)
        .is_some_and(|&(first, _)| first <= unit);
    (last.is_alphanumeric() && !is_mark)
        || matches!(last, ')' | ']' | '"' | '\'' | '\u{2019}' | '\u{201D}')
}

/// One open element, and what the text keeps of it.
#[derive(Debug)]
pub(super) struct OpenElement {
    pub(super) name: String,
    pub(super) is_hidden: bool,
    pub(super) is_pre: bool,
    /// A list: whether it numbers its items, and the next number.
    pub(super) is_ordered_list: bool,
    pub(super) next_item: f64,
    /// A link: its address, and where its words start in the text (byte, and UTF-16 unit).
    pub(super) address: Option<String>,
    pub(super) words_from: usize,
    pub(super) words_from_length: usize,
    /// A row: whether a cell of it was written.
    pub(super) has_cell: bool,
    /// A table: whether it holds data (has header cells), not only layout.
    pub(super) is_data_table: bool,
    /// A cell of a data table: what is in it stays on the row's line.
    pub(super) is_data_cell: bool,
    /// A label whose value follows on its line.
    pub(super) is_label: bool,
}

/// The walk: what is open, and the text written so far.
#[derive(Debug)]
pub(super) struct PlainTextWalk {
    pub(super) writer: TextWriter,
    /// What is open, outermost first.
    pub(super) open: Vec<OpenElement>,
    /// How many elements of each name are open.
    pub(super) open_names: HashMap<String, usize>,
    /// The open tables, rows and lists - indices into `open` - innermost last: a cell's table
    /// and row, an item's list.
    pub(super) tables: Vec<usize>,
    pub(super) rows: Vec<usize>,
    pub(super) lists: Vec<usize>,
    /// How many data table cells are open: inside one, blocks part no lines.
    pub(super) data_cells_open: usize,
}

impl PlainTextWalk {
    pub(super) fn new() -> Self {
        Self {
            writer: TextWriter::new(),
            open: Vec::new(),
            open_names: HashMap::new(),
            tables: Vec::new(),
            rows: Vec::new(),
            lists: Vec::new(),
            data_cells_open: 0,
        }
    }

    pub(super) fn is_hidden(&self) -> bool {
        self.open.last().is_some_and(|element| element.is_hidden)
    }

    pub(super) fn is_pre(&self) -> bool {
        self.open.last().is_some_and(|element| element.is_pre)
    }

    /// A block starts or ends: a line of its own, or a space in a data cell.
    pub(super) fn break_line(&mut self, breaks: usize) {
        if self.data_cells_open > 0 {
            self.writer.space();
        } else {
            self.writer.break_line(breaks);
        }
    }

    /// The text between two tags.
    pub(super) fn text(&mut self, text: &str) {
        if text.is_empty() || self.is_hidden() {
            return;
        }
        let decoded = decode_character_references(text);
        if self.is_pre() {
            self.writer.write(&decoded);
        } else {
            self.writer.write_collapsed(&decoded);
        }
    }

    /// A tag or comment.
    pub(super) fn markup(&mut self, markup: &str) {
        // A comment, a conditional comment or a doctype says nothing.
        if markup.starts_with("<!") {
            return;
        }
        if markup.starts_with("</") {
            self.end_tag(&end_tag_name(markup));
        } else {
            self.start_tag(parse_start_tag(markup));
        }
    }

    /// An end tag ends every element left open inside the innermost one of its name, and that
    /// one; with nothing of its name open, it ends nothing.
    pub(super) fn end_tag(&mut self, name: &str) {
        if self.open_names.get(name).is_none_or(|&count| count == 0) {
            return;
        }
        while let Some(element) = self.open.pop() {
            let is_the_one = element.name == name;
            self.close(element);
            if is_the_one {
                break;
            }
        }
    }

    pub(super) fn start_tag(&mut self, tag: ParsedStartTag) {
        let name = tag.name.as_str();
        if name.is_empty() || is_raw_text_tag(name) {
            return;
        }
        let hidden = self.is_hidden() || is_never_shown_tag(name) || tag.is_hidden_by_itself();

        // Header cells: the table holds data, a row a line.
        if matches!(name, "th" | "thead") {
            if let Some(&table) = self.tables.last() {
                self.open[table].is_data_table = true;
            }
        }
        let is_data_cell = !hidden
            && matches!(name, "td" | "th")
            && self
                .tables
                .last()
                .is_some_and(|&table| self.open[table].is_data_table);

        if !hidden && self.show_start_tag(&tag, is_data_cell) {
            return;
        }
        if is_void_tag(name) || tag.is_self_closing {
            return;
        }

        let start = tag.start.as_deref().filter(|start| !start.is_empty());
        let element = OpenElement {
            is_hidden: hidden,
            is_pre: !hidden && (name == "pre" || self.is_pre()),
            is_ordered_list: name == "ol",
            next_item: parse_js_int(start.unwrap_or("1")).unwrap_or(1.0),
            address: tag
                .href
                .as_deref()
                .filter(|_| name == "a")
                .and_then(shown_link_address),
            words_from: self.writer.buf.len(),
            words_from_length: self.writer.length,
            has_cell: false,
            is_data_table: false,
            is_data_cell,
            is_label: !hidden && tag.is_label(),
            name: tag.name,
        };

        let index = self.open.len();
        match element.name.as_str() {
            "table" => self.tables.push(index),
            "tr" => self.rows.push(index),
            "ul" | "ol" => self.lists.push(index),
            _ => {}
        }
        if is_data_cell {
            self.data_cells_open += 1;
        }
        *self.open_names.entry(element.name.clone()).or_default() += 1;
        self.open.push(element);
    }

    /// What a shown start tag writes where it is; `true` for a line break, a rule or an
    /// image, which are written whole there.
    pub(super) fn show_start_tag(&mut self, tag: &ParsedStartTag, is_data_cell: bool) -> bool {
        match tag.name.as_str() {
            "br" => {
                if self.data_cells_open > 0 {
                    self.writer.space();
                } else {
                    self.writer.hard_break();
                }
                return true;
            }
            "hr" => {
                self.break_line(2);
                self.writer.write("---");
                self.break_line(2);
                return true;
            }
            "img" => {
                let alt = decode_character_references(tag.alt.as_deref().unwrap_or_default());
                self.writer.write(js_trim(&collapse_whitespace(&alt)));
                return true;
            }
            _ => {}
        }

        if tag.is_label() {
            // A detail card's rows are lines, label and value on each.
            self.break_line(1);
        } else if is_paragraph_tag(&tag.name) {
            self.break_line(2);
        } else if is_line_tag(&tag.name) {
            self.break_line(1);
        }

        match tag.name.as_str() {
            "td" | "th" => {
                if let Some(&row) = self.rows.last() {
                    if self.open[row].has_cell {
                        self.writer.space();
                        if is_data_cell {
                            self.writer.write("|");
                            self.writer.space();
                        }
                    }
                    self.open[row].has_cell = true;
                }
            }
            "li" => match self.lists.last() {
                Some(&list) if self.open[list].is_ordered_list => {
                    let number = self.open[list].next_item;
                    self.writer.write(&format!("{}. ", js_number_text(number)));
                    self.open[list].next_item = number + 1.0;
                }
                _ => self.writer.write("- "),
            },
            _ => {}
        }
        false
    }

    /// An element ends.
    pub(super) fn close(&mut self, element: OpenElement) {
        let index = self.open.len();
        for stack in [&mut self.tables, &mut self.rows, &mut self.lists] {
            if stack.last() == Some(&index) {
                stack.pop();
            }
        }
        if element.is_data_cell {
            self.data_cells_open -= 1;
        }
        if !element.is_hidden {
            self.leave(&element);
        }
        // Every open element was counted under its name when it opened.
        self.open_names
            .entry(element.name)
            .and_modify(|count| *count -= 1);
    }

    /// What a shown element leaves after itself when it ends.
    pub(super) fn leave(&mut self, element: &OpenElement) {
        if let Some(address) = element.address.as_deref() {
            // Its words are read back only when they are about as long as the address, the
            // only words that can be it: a link around a whole table of links is never read
            // back again for each of them.
            let words_length = self.writer.length - element.words_from_length;
            let words = (words_length <= address.encode_utf16().count() + 2)
                .then(|| js_trim(&self.writer.buf[element.words_from..]));
            if words != Some(address) {
                let shown = if words == Some("") {
                    address.to_owned()
                } else {
                    format!("({address})")
                };
                self.writer.space();
                self.writer.write(&shown);
            }
        }

        // A label's value follows on its line. A label with nothing to read ends as the block
        // it is: joining, it would put the value on the line before it.
        if element.is_label && self.writer.length > element.words_from_length {
            self.writer.end_label();
            self.writer.join_next_block();
        } else if is_paragraph_tag(&element.name) {
            self.break_line(2);
        } else if is_line_tag(&element.name) {
            self.break_line(1);
        }
    }

    /// The text, once every element left open is closed.
    pub(super) fn finish(mut self) -> String {
        while let Some(element) = self.open.pop() {
            self.close(element);
        }
        self.writer.buf
    }
}

/// HTML-to-plain-text converter for `multipart/alternative` emails: the text part of an email,
/// as Node's `EmailPlainText.fromHtml` writes it.
#[derive(Debug)]
pub struct EmailPlainText;

impl EmailPlainText {
    /// The text a reader reads in an email's HTML, the way a screen reader says it, bounded to
    /// `max_length` (default [`MAX_EMAIL_TEXT_PART_LENGTH`] = 512 Ki).
    pub fn from_html(html: &str, max_length: Option<usize>) -> String {
        if html.is_empty() {
            return String::new();
        }
        let max_len = max_length.unwrap_or(MAX_EMAIL_TEXT_PART_LENGTH);

        let mut reader = MarkupReader::default();
        reader.read(html, true);
        let mut walk = PlainTextWalk::new();
        for (index, text) in reader.marked.split(TAG_MARK).enumerate() {
            walk.text(text);
            if let Some(markup) = reader.tags.get(index) {
                walk.markup(markup);
            }
        }

        cut_plain_text(&tidy_plain_text(&walk.finish()), max_len)
    }
}

/// The finished text: no spaces or tabs at the end of a line, at most one blank line in a
/// row, and none at either end (Node's `tidy`).
pub(super) fn tidy_plain_text(raw: &str) -> String {
    let mut kept = Vec::new();
    let mut blank_lines = 0usize;
    for line in raw.split('\n') {
        let trimmed = line.trim_end_matches([' ', '\t']);
        if trimmed.is_empty() {
            blank_lines += 1;
            if blank_lines > 1 {
                continue;
            }
        } else {
            blank_lines = 0;
        }
        kept.push(trimmed);
    }
    js_trim(&kept.join("\n")).to_owned()
}

/// A text longer than `max_length` UTF-16 units cut with the note a cut email ends with
/// (Node's `cutToLength`): at the last line break in the second half of the room the note
/// leaves, or else where that room ends - halfway through a character past U+FFFF, if one
/// is there, whose first half Node keeps and which goes out as U+FFFD.
pub(super) fn cut_plain_text(text: &str, max_length: usize) -> String {
    if text.encode_utf16().count() <= max_length {
        return text.to_owned();
    }
    let room = max_length.saturating_sub(EMAIL_TRUNCATED_TEXT_NOTE.encode_utf16().count() + 2);

    // Where the room ends (a byte, and whether it halves a character there), and the last line
    // break in its second half.
    let mut room_end = (text.len(), false);
    let mut line_break = None;
    let mut unit = 0;
    for (byte, c) in text.char_indices() {
        // A line break right where the room ends counts (`lastIndexOf("\n", room)`).
        if c == '\n' && 2 * unit > room {
            line_break = Some(byte);
        }
        if unit + c.len_utf16() > room {
            room_end = (byte, unit < room);
            break;
        }
        unit += c.len_utf16();
    }

    let kept = match (line_break, room_end) {
        (Some(byte), _) | (None, (byte, false)) => {
            text[..byte].trim_end_matches(is_js_whitespace).to_owned()
        }
        (None, (byte, true)) => format!("{}\u{FFFD}", &text[..byte]),
    };
    format!("{kept}\n\n{EMAIL_TRUNCATED_TEXT_NOTE}")
}
