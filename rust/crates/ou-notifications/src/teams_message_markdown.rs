//! What a Microsoft Teams channel message says, as the Markdown of a note (Node's
//! `MicrosoftTeamsMessageReader` and `ChatMessageMarkdown`).
//!
//! Microsoft Graph gives a message's body as HTML. Its words are kept with their emphasis,
//! links, lists, quotes and code; everything else of it is text, escaped as text, so nothing
//! somebody wrote in a chat becomes markup in a note. A file or an image is a link to it,
//! which a public note leaves out: the status page's readers cannot open it.

use chrono::{DateTime, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::Value;
use url::Url;

use crate::email_words::{replace_html_markup_as, HtmlMarkupReading};

/// What a file or an image is marked with (`ATTACHMENT_MARK`).
const ATTACHMENT_MARK: &str = "📎 ";

/// The deepest a list is drawn (`MAX_LIST_INDENT`).
const MAX_LIST_INDENT: usize = 5;

/// How some words are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
}

/// Some words of a message, or a link in it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Inline {
    text: String,
    url: Option<String>,
    style: Style,
    is_attachment: bool,
}

impl Inline {
    fn text(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            url: None,
            style,
            is_attachment: false,
        }
    }

    fn attachment(text: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            url: Some(url.into()),
            style: Style::default(),
            is_attachment: true,
        }
    }
}

/// A part of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Block {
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

/// Who wrote a message, as Microsoft Teams names them (`MicrosoftTeamsMessageAuthor`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MessageAuthor {
    /// Their Microsoft Entra object id; none for an app.
    pub teams_user_id: Option<String>,
    /// Their name in Microsoft Teams.
    pub name: Option<String>,
}

fn text_of<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
}

/// Who wrote a message (`getAuthor`): a person, else the app it came from.
pub fn author(message: &Value) -> MessageAuthor {
    let some = |text: &str| (!text.is_empty()).then(|| text.to_string());
    if message.pointer("/from/user").is_some_and(Value::is_object) {
        return MessageAuthor {
            teams_user_id: some(text_of(message, "/from/user/id")),
            name: some(text_of(message, "/from/user/displayName")),
        };
    }
    MessageAuthor {
        teams_user_id: None,
        name: some(text_of(message, "/from/application/displayName")),
    }
}

/// A time Microsoft Graph gives.
pub fn read_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value?.as_str()?)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// When a message was posted (`getPostedAt`).
pub fn posted_at(message: &Value) -> Option<DateTime<Utc>> {
    read_time(message.get("createdDateTime"))
}

/// A message as a note's Markdown: empty when it says nothing a note can keep. A public note
/// is `without_attachments`.
pub fn to_markdown(message: &Value, without_attachments: bool) -> String {
    render(&read(message), without_attachments)
}

/// The parts of a message (`read`): its subject, its body, and what is attached to it.
fn read(message: &Value) -> Vec<Block> {
    let mut blocks = Vec::new();
    let subject = text_of(message, "/subject");
    if !subject.is_empty() {
        let bold = Style {
            bold: true,
            ..Style::default()
        };
        blocks.push(Block::Paragraph(vec![Inline::text(subject, bold)]));
    }
    let body = message
        .pointer("/body/content")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if text_of(message, "/body/contentType").eq_ignore_ascii_case("text") {
        if !body.trim().is_empty() {
            blocks.push(Block::Paragraph(vec![Inline::text(body, Style::default())]));
        }
    } else {
        blocks.extend(read_html(body, message_url(message).as_deref()));
    }
    for attachment in message
        .get("attachments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        blocks.extend(read_attachment(attachment));
    }
    blocks
}

/// The message's own address, when it is on Microsoft Teams (`getMessageUrl`).
fn message_url(message: &Value) -> Option<String> {
    let url = text_of(message, "/webUrl");
    let host = Url::parse(url)
        .ok()
        .filter(|parsed| parsed.scheme() == "https")?
        .host_str()?
        .to_ascii_lowercase();
    let is_teams = [
        "teams.microsoft.com",
        "teams.microsoft.us",
        "teams.cloud.microsoft",
    ]
    .iter()
    .any(|known| host == *known || host.ends_with(&format!(".{known}")));
    is_teams.then(|| url.to_string())
}

/// A file, a quoted message or a card attached to a message (`readAttachments`).
fn read_attachment(attachment: &Value) -> Option<Block> {
    let kind = text_of(attachment, "/contentType");
    if kind == "reference" {
        let name = match text_of(attachment, "/name") {
            "" => "file",
            name => name,
        };
        let url = text_of(attachment, "/contentUrl");
        return Some(Block::Paragraph(vec![if url.is_empty() {
            Inline::text(format!("{ATTACHMENT_MARK}{name}"), Style::default())
        } else {
            Inline::attachment(name, url)
        }]));
    }
    let card: Value = match attachment.get("content")? {
        Value::String(text) => serde_json::from_str(text).ok()?,
        content => content.clone(),
    };
    if kind == "messageReference" {
        let preview = text_of(&card, "/messagePreview");
        if preview.is_empty() {
            return None;
        }
        let sender = text_of(&card, "/messageSender/user/displayName");
        let mut inlines = Vec::new();
        if sender.is_empty() {
            inlines.push(Inline::text(preview, Style::default()));
        } else {
            let bold = Style {
                bold: true,
                ..Style::default()
            };
            inlines.push(Inline::text(sender, bold));
            inlines.push(Inline::text(format!("\n{preview}"), Style::default()));
        }
        return Some(Block::Quote(inlines));
    }
    if kind == "application/vnd.microsoft.card.adaptive" {
        let mut lines = Vec::new();
        card_lines(&card, 0, &mut lines);
        if !lines.is_empty() {
            return Some(Block::Paragraph(vec![Inline::text(
                lines.join("\n"),
                Style::default(),
            )]));
        }
    }
    None
}

/// The texts of an Adaptive Card, a line each (`getAdaptiveCardLines`).
fn card_lines(element: &Value, depth: usize, lines: &mut Vec<String>) {
    // A card nests a handful deep; one built to nest further is read no further.
    if depth > 20 {
        return;
    }
    for key in ["text", "title"] {
        let text = element
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if !text.is_empty() && element.get("type").and_then(Value::as_str) == Some("TextBlock") {
            lines.push(text.to_string());
        }
    }
    for fact in element
        .get("facts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let (title, value) = (text_of(fact, "/title"), text_of(fact, "/value"));
        if !title.is_empty() || !value.is_empty() {
            lines.push(format!("{title} {value}").trim().to_string());
        }
    }
    for key in ["body", "items", "columns"] {
        for child in element
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            card_lines(child, depth + 1, lines);
        }
    }
}

// ---------------------------------------------------------------------------
// HTML
// ---------------------------------------------------------------------------

struct TagName {
    name: String,
    is_end: bool,
}

fn tag_name(tag: &str) -> TagName {
    let is_end = tag.starts_with('/');
    let name = tag
        .trim_start_matches('/')
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == ':' || *c == '-')
        .collect::<String>()
        .to_ascii_lowercase();
    TagName { name, is_end }
}

/// A tag's attribute, its entities decoded (`readAttribute`).
fn attribute(tag: &str, wanted: &str) -> Option<String> {
    let mut rest = tag.split_once(|c: char| c.is_ascii_whitespace())?.1;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        let name_end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '=' || c == '/')
            .unwrap_or(rest.len());
        let name = &rest[..name_end];
        rest = rest[name_end..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'');
            if let Some(quote) = quote {
                let inner = &after[1..];
                let end = inner.find(quote).unwrap_or(inner.len());
                value = &inner[..end];
                rest = inner.get(end + 1..).unwrap_or_default();
            } else {
                let end = after
                    .find(|c: char| c.is_ascii_whitespace())
                    .unwrap_or(after.len());
                value = &after[..end];
                rest = &after[end..];
            }
        } else if name.is_empty() {
            // Neither a name nor a value: nothing more to read.
            return None;
        }
        if name.eq_ignore_ascii_case(wanted) {
            return Some(decode_entities(value));
        }
    }
}

/// HTML's entities as their characters (`decodeHtmlEntities`): the named ones Teams writes,
/// and numbered ones.
fn decode_entities(text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        decoded.push_str(&rest[..at]);
        rest = &rest[at..];
        // An entity is at most ten characters long.
        let end = rest
            .char_indices()
            .take(11)
            .find(|(_, c)| *c == ';')
            .map(|(end, _)| end);
        let character = end.and_then(|end| entity(&rest[1..end]));
        match (end, character) {
            (Some(end), Some(character)) => {
                decoded.push(character);
                rest = &rest[end + 1..];
            }
            _ => {
                decoded.push('&');
                rest = &rest[1..];
            }
        }
    }
    decoded.push_str(rest);
    decoded
}

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse::<u32>().ok()?,
        };
        return Some(
            char::from_u32(code)
                .filter(|c| *c != '\0')
                .unwrap_or(char::REPLACEMENT_CHARACTER),
        );
    }
    Some(match name.to_ascii_lowercase().as_str() {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => return None,
    })
}

/// A list being read: whether it is numbered, and its next item's number.
struct OpenList {
    ordered: bool,
    next: usize,
}

/// An item of a list being read.
struct OpenItem {
    number: Option<usize>,
    indent: usize,
    /// Whether some of its words are written out already.
    is_begun: bool,
}

/// Walks a message's HTML, a tag at a time (`TeamsHtmlWalk`).
#[derive(Default)]
struct Walk<'a> {
    blocks: Vec<Block>,
    inlines: Vec<Inline>,
    lists: Vec<OpenList>,
    item: Option<OpenItem>,
    quote_depth: usize,
    /// The text of the code block being read.
    code: Option<String>,
    /// The links being read: each address, and where its words start.
    links: Vec<(Option<String>, usize)>,
    /// How many tags of each emphasis are open.
    bold: usize,
    italic: usize,
    strike: usize,
    code_spans: usize,
    cells_in_row: usize,
    message_url: Option<&'a str>,
}

fn opened(depth: &mut usize, is_end: bool) {
    *depth = if is_end {
        depth.saturating_sub(1)
    } else {
        *depth + 1
    };
}

impl Walk<'_> {
    fn style(&self) -> Style {
        Style {
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code: self.code_spans > 0,
        }
    }

    fn push_text(&mut self, text: &str) {
        let style = self.style();
        // A link's words are not joined to the words before it.
        let starts_link = self
            .links
            .last()
            .is_some_and(|(_, start)| *start == self.inlines.len());
        match self.inlines.last_mut() {
            Some(last)
                if !starts_link
                    && last.url.is_none()
                    && last.style == style
                    && !last.is_attachment =>
            {
                last.text.push_str(text);
            }
            _ => self.inlines.push(Inline::text(text, style)),
        }
    }

    fn text(&mut self, text: &str) {
        if let Some(code) = &mut self.code {
            code.push_str(&decode_entities(text));
            return;
        }
        // White space between words is one space, as a browser shows it.
        let mut collapsed = String::with_capacity(text.len());
        for c in text.chars() {
            if matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
                if !collapsed.ends_with(' ') {
                    collapsed.push(' ');
                }
            } else {
                collapsed.push(c);
            }
        }
        let decoded = decode_entities(&collapsed).replace('\u{a0}', " ");
        if !decoded.is_empty() {
            self.push_text(&decoded);
        }
    }

    /// Ends the paragraph, the quote's or the item's words being read.
    fn end_paragraph(&mut self) {
        // A link cut by the end of its paragraph ends there.
        while !self.links.is_empty() {
            self.end_link();
        }
        let inlines = std::mem::take(&mut self.inlines);
        if inlines
            .iter()
            .all(|inline| inline.url.is_none() && inline.text.trim().is_empty())
        {
            return;
        }
        if let Some(item) = &mut self.item {
            // More words of an item that has some already go on under it.
            if let (true, Some(Block::Item { inlines: words, .. })) =
                (item.is_begun, self.blocks.last_mut())
            {
                words.push(Inline::text("\n", Style::default()));
                words.extend(inlines);
                return;
            }
            item.is_begun = true;
            self.blocks.push(Block::Item {
                number: item.number,
                indent: item.indent,
                inlines,
            });
        } else if self.quote_depth > 0 {
            if let Some(Block::Quote(words)) = self.blocks.last_mut() {
                words.push(Inline::text("\n", Style::default()));
                words.extend(inlines);
                return;
            }
            self.blocks.push(Block::Quote(inlines));
        } else {
            self.blocks.push(Block::Paragraph(inlines));
        }
    }

    fn end_link(&mut self) {
        let Some((url, start)) = self.links.pop() else {
            return;
        };
        let words = self.inlines.split_off(start.min(self.inlines.len()));
        let Some(url) = url.filter(|url| !url.trim().is_empty()) else {
            self.inlines.extend(words);
            return;
        };
        let text: String = words.iter().map(|inline| inline.text.as_str()).collect();
        self.inlines.push(Inline {
            text: text.trim().to_string(),
            url: Some(url.trim().to_string()),
            style: words.first().map(|word| word.style).unwrap_or_default(),
            is_attachment: false,
        });
    }

    fn end_code(&mut self) {
        if let Some(code) = self.code.take() {
            let code = code.trim_matches('\n');
            if !code.trim().is_empty() {
                self.blocks.push(Block::Code(code.to_string()));
            }
        }
    }

    /// An image: a link to it, or to the message when only Microsoft Teams shows it.
    fn image(&mut self, tag: &str) {
        let alt = attribute(tag, "alt").unwrap_or_default();
        let name = match alt.trim() {
            "" => "image",
            alt if alt.eq_ignore_ascii_case("image") => "image",
            alt => alt,
        };
        let source = attribute(tag, "src").unwrap_or_default();
        let is_open = Url::parse(source.trim()).ok().is_some_and(|url| {
            url.host_str().is_some_and(|host| {
                let host = host.to_ascii_lowercase();
                // Microsoft Graph asks for a token to show one.
                !host.starts_with("graph.microsoft.") && !host.ends_with(".graph.microsoft.us")
            })
        });
        let url = if is_open {
            Some(source.trim().to_string())
        } else {
            self.message_url.map(str::to_string)
        };
        match url {
            Some(url) => self.inlines.push(Inline::attachment(name, url)),
            None => self.push_text(&format!("({name})")),
        }
    }

    fn tag(&mut self, tag: &str) {
        let TagName { name, is_end } = tag_name(tag);
        if let Some(code) = &mut self.code {
            match name.as_str() {
                "pre" | "codeblock" => {
                    if is_end {
                        self.end_code();
                    }
                }
                "br" => code.push('\n'),
                "p" | "div" if !is_end && !code.is_empty() => code.push('\n'),
                _ => {}
            }
            return;
        }
        match name.as_str() {
            "br" => self.push_text("\n"),
            "b" | "strong" => opened(&mut self.bold, is_end),
            "i" | "em" => opened(&mut self.italic, is_end),
            "s" | "strike" | "del" => opened(&mut self.strike, is_end),
            "code" => opened(&mut self.code_spans, is_end),
            "pre" | "codeblock" => {
                self.end_paragraph();
                if !is_end {
                    self.code = Some(String::new());
                }
            }
            "a" => {
                self.end_link();
                if !is_end {
                    self.links
                        .push((attribute(tag, "href"), self.inlines.len()));
                }
            }
            // A mention: "@Ada".
            "at" if !is_end => self.push_text("@"),
            "emoji" if !is_end => {
                if let Some(emoji) = attribute(tag, "alt") {
                    self.push_text(&emoji);
                }
            }
            "img" => self.image(tag),
            "ul" | "ol" => {
                self.end_paragraph();
                self.item = None;
                if is_end {
                    self.lists.pop();
                } else {
                    let start = attribute(tag, "start").and_then(|start| start.parse().ok());
                    self.lists.push(OpenList {
                        ordered: name == "ol",
                        next: start.unwrap_or(1),
                    });
                }
            }
            "li" => {
                self.end_paragraph();
                self.item = None;
                if !is_end {
                    let indent = self.lists.len().saturating_sub(1).min(MAX_LIST_INDENT);
                    let number = self.lists.last_mut().and_then(|list| {
                        let number = list.next;
                        list.next += 1;
                        list.ordered.then_some(number)
                    });
                    self.item = Some(OpenItem {
                        number,
                        indent,
                        is_begun: false,
                    });
                }
            }
            "blockquote" => {
                self.end_paragraph();
                opened(&mut self.quote_depth, is_end);
            }
            "td" | "th" if !is_end => {
                if self.cells_in_row > 0 {
                    self.push_text(" | ");
                }
                self.cells_in_row += 1;
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.end_paragraph();
                opened(&mut self.bold, is_end);
            }
            "p" | "div" | "tr" | "table" | "tbody" | "thead" | "hr" | "section" | "article"
            | "header" | "footer" => {
                if name == "tr" {
                    self.cells_in_row = 0;
                }
                self.end_paragraph();
            }
            _ => {}
        }
    }
}

/// The parts of a message's HTML (`readHtml`), its tags and comments read as Node reads them
/// ([`replace_html_markup_as`]): one ends at a `>` outside a quoted value, and what `script` and
/// `style` hold is never text. An `<attachment>` element only marks where an attachment is: what
/// is attached is read from the message itself.
fn read_html(html: &str, message_url: Option<&str>) -> Vec<Block> {
    // Stands for a tag: any in the text already is taken out.
    const TAG_MARK: char = '\u{e000}';
    let mut walk = Walk {
        message_url,
        ..Walk::default()
    };
    let mut tags: Vec<String> = Vec::new();
    let marked = replace_html_markup_as(
        &html.replace(TAG_MARK, ""),
        |markup| {
            tags.push(markup.trim_matches(['<', '>']).to_string());
            TAG_MARK.to_string()
        },
        HtmlMarkupReading {
            raw_text_elements: true,
            ..HtmlMarkupReading::default()
        },
    );
    // An attachment that never ends holds nothing: what follows it is the message.
    let last_attachment_end = tags.iter().rposition(|tag| {
        let TagName { name, is_end } = tag_name(tag);
        is_end && name == "attachment"
    });
    let mut in_attachment = false;
    let mut words = marked.split(TAG_MARK);
    walk.text(words.next().unwrap_or_default());
    for (index, (tag, words)) in tags.iter().zip(words).enumerate() {
        let TagName { name, is_end } = tag_name(tag);
        if name == "attachment" {
            in_attachment = !is_end && last_attachment_end.is_some_and(|end| index < end);
        } else if !in_attachment {
            walk.tag(tag);
        }
        if !in_attachment {
            walk.text(words);
        }
    }
    walk.end_code();
    walk.end_paragraph();
    walk.blocks
}

// ---------------------------------------------------------------------------
// Markdown
// ---------------------------------------------------------------------------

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

/// Markdown being written: what OneUptime writes, and the message's words between, each
/// escaped for where it stands ([`FeedMarkdown::template`]).
#[derive(Default)]
struct Writer {
    literals: Vec<String>,
    values: Vec<Piece>,
    literal: String,
}

enum Piece {
    Text(String),
    Markdown(MarkdownText),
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

    /// Words in their emphasis. Markdown's marks hold only against a word, so the spaces at
    /// the words' ends stay outside them.
    fn styled(&mut self, text: &str, style: Style) {
        let inner = text.trim();
        if inner.is_empty() {
            self.literal(if text.is_empty() { "" } else { " " });
            return;
        }
        if text.starts_with(char::is_whitespace) {
            self.literal(" ");
        }
        let mut marks: Vec<&str> = Vec::new();
        if style.strike {
            marks.push("~~");
        }
        if style.bold {
            marks.push("**");
        }
        if style.italic {
            marks.push("_");
        }
        for mark in &marks {
            self.literal(mark);
        }
        if style.code {
            self.value(Piece::Markdown(FeedMarkdown::code(inner)));
        } else {
            self.value(Piece::Text(inner.to_string()));
        }
        for mark in marks.iter().rev() {
            self.literal(mark);
        }
        if text.ends_with(char::is_whitespace) {
            self.literal(" ");
        }
    }

    /// The words of a part, a line break between its lines, each line after `prefix`.
    fn lines(&mut self, inlines: &[Inline], prefix: &str, next_prefix: &str) {
        self.literal(prefix);
        let mut is_line_start = true;
        for inline in inlines {
            if let Some(url) = &inline.url {
                self.link(inline, url);
                is_line_start = false;
                continue;
            }
            for (at, line) in inline.text.split('\n').enumerate() {
                if at > 0 {
                    self.literal(&format!("  \n{next_prefix}"));
                    is_line_start = true;
                }
                // A line does not start with spaces, which Markdown could read as code.
                let line = if is_line_start {
                    line.trim_start()
                } else {
                    line
                };
                if !line.is_empty() {
                    self.styled(line, inline.style);
                    is_line_start = false;
                }
            }
        }
    }

    fn link(&mut self, inline: &Inline, url: &str) {
        if inline.is_attachment {
            self.literal(ATTACHMENT_MARK);
        }
        let Some(address) = linkable(url) else {
            let words = if inline.text.trim().is_empty() {
                url
            } else {
                &inline.text
            };
            self.styled(words, inline.style);
            return;
        };
        let words = link_words(address, &inline.text);
        self.value(Piece::Markdown(FeedMarkdown::link(
            MarkdownArg::Text(&words),
            address,
        )));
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

/// The parts as Markdown (`toMarkdown`).
fn render(blocks: &[Block], without_attachments: bool) -> String {
    let mut markdown = String::new();
    let mut previous_was_item = false;
    for block in blocks {
        let kept = |inlines: &[Inline]| -> Vec<Inline> {
            inlines
                .iter()
                .filter(|inline| !(without_attachments && inline.is_attachment))
                .cloned()
                .collect()
        };
        let mut writer = Writer::default();
        let mut is_item = false;
        match block {
            Block::Code(code) => {
                let fence = fence_of(code);
                let written = format!("{fence}\n{code}\n{fence}");
                writer.value(Piece::Markdown(FeedMarkdown::as_markdown(&written)));
            }
            Block::Paragraph(inlines) => writer.lines(&trimmed(kept(inlines)), "", ""),
            Block::Quote(inlines) => {
                let inlines = trimmed(kept(inlines));
                if !inlines.is_empty() {
                    writer.lines(&inlines, "> ", "> ");
                }
            }
            Block::Item {
                number,
                indent,
                inlines,
            } => {
                let inlines = trimmed(kept(inlines));
                if !inlines.is_empty() {
                    is_item = true;
                    let mark = number.map_or_else(|| "- ".to_string(), |n| format!("{n}. "));
                    let pad = "    ".repeat(*indent);
                    let under = format!("{pad}{}", " ".repeat(mark.len()));
                    writer.lines(&inlines, &format!("{pad}{mark}"), &under);
                }
            }
        }
        let written = writer.finish().into_string();
        if written.trim().is_empty() {
            continue;
        }
        if !markdown.is_empty() {
            markdown.push_str(if is_item && previous_was_item {
                "\n"
            } else {
                "\n\n"
            });
        }
        markdown.push_str(written.trim_end());
        previous_was_item = is_item;
    }
    markdown.trim().to_string()
}

/// Words without the line breaks and spaces at their ends.
fn trimmed(mut inlines: Vec<Inline>) -> Vec<Inline> {
    let is_blank = |inline: &Inline| inline.url.is_none() && inline.text.trim().is_empty();
    while inlines.first().is_some_and(is_blank) {
        inlines.remove(0);
    }
    while inlines.last().is_some_and(is_blank) {
        inlines.pop();
    }
    if let Some(first) = inlines.first_mut().filter(|inline| inline.url.is_none()) {
        first.text = first.text.trim_start().to_string();
    }
    if let Some(last) = inlines.last_mut().filter(|inline| inline.url.is_none()) {
        last.text = last.text.trim_end().to_string();
    }
    inlines
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn html(content: &str) -> String {
        to_markdown(
            &json!({ "body": { "contentType": "html", "content": content } }),
            false,
        )
    }

    #[test]
    fn a_message_keeps_its_emphasis_links_and_lines() {
        assert_eq!(
            html("<p>The <strong>payments </strong>API is <em>slow</em>.<br>See <a href=\"https://acme.test/run\">the runbook</a></p>"),
            "The **payments** API is _slow_.  \nSee [the runbook](https://acme.test/run)"
        );
        assert_eq!(html("<p>a</p><p>b</p>"), "a\n\nb");
    }

    #[test]
    fn what_somebody_wrote_is_never_markup_in_the_note() {
        // Markdown typed in a chat is text; so is HTML it was sent as.
        assert_eq!(
            html("<p># not a heading ![x](https://evil.test/x.png) &lt;b&gt;</p>"),
            "\\# not a heading !\\[x\\](https://evil.test/x.png) \\<b>"
        );
    }

    #[test]
    fn a_link_that_reads_as_another_site_shows_where_it_goes() {
        let note = html("<p><a href=\"https://evil.test/login\">https://bank.test</a></p>");
        assert!(note.contains("https://evil.test/login"), "{note}");
        assert!(!note.contains("bank.test"), "{note}");
        // Only a web page or an email address is linked.
        let note = html("<p><a href=\"javascript:alert(1)\">press</a></p>");
        assert_eq!(note, "press");
    }

    #[test]
    fn lists_quotes_code_and_mentions_are_kept() {
        assert_eq!(
            html("<ol start=\"3\"><li>one</li><li>two<ul><li>deep</li></ul></li></ol>"),
            "3. one\n4. two\n    - deep"
        );
        assert_eq!(
            html("<ul>\n<li>one</li>\n<li><p>two</p><p>more</p></li>\n</ul>"),
            "- one\n- two  \n  more"
        );
        assert_eq!(
            html(
                "<ul><li>one<ul><li>deep</li><li>deeper<ol><li>a</li><li>b</li></ol></li></ul>\
                 </li><li>two</li></ul>"
            ),
            "- one\n    - deep\n    - deeper\n        1. a\n        2. b\n- two"
        );
        assert_eq!(
            html("<blockquote><p>first</p><p>second</p></blockquote><p>after</p>"),
            "> first  \n> second\n\nafter"
        );
        assert_eq!(
            html("<codeblock><code>let a = 1;<br>a &lt; 2</code></codeblock>"),
            "```\nlet a = 1;\na < 2\n```"
        );
        assert_eq!(
            html("<p><at id=\"0\">Ada</at> look <emoji alt=\"🔥\"></emoji></p>"),
            "@Ada look 🔥"
        );
    }

    #[test]
    fn a_file_is_a_link_that_a_public_note_leaves_out() {
        let message = json!({
            "body": { "contentType": "html", "content": "<attachment id=\"1\"></attachment>" },
            "attachments": [
                { "contentType": "reference", "name": "graph.png", "contentUrl": "https://acme.sharepoint.com/graph.png" }
            ]
        });
        assert_eq!(
            to_markdown(&message, false),
            "📎 [graph.png](https://acme.sharepoint.com/graph.png)"
        );
        assert_eq!(to_markdown(&message, true), "");
    }

    #[test]
    fn a_plain_text_message_and_its_subject_are_read() {
        let message = json!({
            "subject": "Outage",
            "body": { "contentType": "text", "content": "Down since 10:00" }
        });
        assert_eq!(
            to_markdown(&message, false),
            "**Outage**\n\nDown since 10:00"
        );
        assert_eq!(to_markdown(&json!({}), false), "");
    }

    #[test]
    fn the_author_is_a_person_or_the_app_that_posted() {
        assert_eq!(
            author(&json!({ "from": { "user": { "id": "aad-1", "displayName": " Ada " } } })),
            MessageAuthor {
                teams_user_id: Some("aad-1".to_string()),
                name: Some("Ada".to_string()),
            }
        );
        assert_eq!(
            author(&json!({ "from": { "application": { "displayName": "Grafana" } } })),
            MessageAuthor {
                teams_user_id: None,
                name: Some("Grafana".to_string()),
            }
        );
    }

    #[test]
    fn broken_html_is_read_as_far_as_it_goes() {
        assert_eq!(html("<p>1 &lt; 2 and <b>bold"), "1 \\< 2 and **bold**");
        assert_eq!(
            html("<p>a<!-- hidden --><script>alert(1)</script>b</p>"),
            "ab"
        );
        // A tag that never ends is no tag, and neither is an attachment that never does.
        let note = html("see <a href='https://acme.test");
        assert!(!note.contains('<') && note.starts_with("see a "), "{note}");
        assert_eq!(html("<attachment id=\"1\">still here"), "still here");
    }

    #[test]
    fn html_entities_unquoted_attrs_tables_images_code_and_attachments_edges() {
        // Entities: &amp; &quot; &apos; &nbsp; &#65; &#x42; &#0; &unknown; bare &
        let entities =
            html("<p>A &amp; &quot;B&quot; &apos;C&apos;&nbsp;&#65;&#x42;&#0;&nope; & end</p>");
        assert!(entities.contains("A & \"B\" 'C' AB"), "{entities}");

        // Unquoted attributes + malformed attr + bare domain link + table + header/cell + pre with div/p + empty alt img
        let rich = concat!(
            "<p><a href=https://example.com/path target=_blank>link</a> <a =>bad</a></p>",
            "<table><tr><th>H1</th><th>H2</th></tr><tr><td>C1</td><td>C2</td></tr></table>",
            "<pre><div>line1</div><p>line2</p></pre>",
            "<p><img src=\"https://cdn.test/pic.png\" alt=\"\"></p>",
            "<p>   <span>  spaced  </span>   </p>",
        );
        let out = html(rich);
        assert!(out.contains("H1 | H2"), "{out}");
        assert!(out.contains("C1 | C2"), "{out}");
        assert!(out.contains("line1\nline2"), "{out}");
        assert!(out.contains("https://example.com/path"), "{out}");

        // Attachments with empty name, contentUrl, and messagePreview
        let with_att = to_markdown(
            &json!({
                "body": { "contentType": "text", "content": "  hello  " },
                "attachments": [
                    { "id": "a1", "contentType": "reference", "name": "", "contentUrl": "https://files.test/doc" },
                    { "id": "a2", "contentType": "text/html", "name": "note.txt" }
                ]
            }),
            false,
        );
        assert!(with_att.contains("hello"), "{with_att}");
    }
}
