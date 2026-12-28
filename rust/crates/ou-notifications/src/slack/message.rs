//! What a Slack message says, read into the parts a note keeps of it (Node's
//! `SlackMessageReader`; [`crate::chat_message_markdown`] writes them as Markdown).
//!
//! Somebody's message comes as rich text, an app's as blocks or attachments, and both with a
//! text in Slack's own markup, mrkdwn. People and channels stand in them by their ids:
//! [`mentioned`] tells which names are needed, and [`read`] puts them in.

use std::collections::HashMap;

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::Value;

use super::typed_text::{next_token, target_and_label, unescaped};
use crate::chat_message_markdown::{Block, Inline, Style, ATTACHMENT_MARK};

/// At most this many names are looked up for a message (`SLACK_MESSAGE_MAX_LOOKUPS`).
const MAX_PEOPLE: usize = 25;
const MAX_CHANNELS: usize = 10;

/// Stands for a mention, a link or a code span between a line's characters: one that is in the
/// text already is taken out.
const PIECE_MARK: char = '\u{e000}';

/// The names Slack gives the people and channels a message mentions, by their ids.
#[derive(Debug, Default)]
pub(crate) struct Names {
    pub(crate) people: HashMap<String, String>,
    pub(crate) channels: HashMap<String, String>,
}

/// The ids of the people and channels a message mentions, each once.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Mentioned {
    pub(crate) people: Vec<String>,
    pub(crate) channels: Vec<String>,
}

/// Who wrote a message: a person or an app's bot by their id, and an app by its name.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Author {
    pub(crate) user_id: Option<String>,
    pub(crate) app_name: Option<String>,
}

fn text_of<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn list_of<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    value
        .get(name)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The first of some texts that is not blank.
fn first_of<'a>(texts: &[&'a str]) -> &'a str {
    let mut texts = texts.iter().map(|text| text.trim());
    texts.find(|text| !text.is_empty()).unwrap_or_default()
}

/// Whether Slack writes such an id: letters and digits.
fn is_id(id: &str) -> bool {
    (2..=40).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// Who wrote a message (`getAuthor`).
pub(crate) fn author(message: &Value) -> Author {
    let user = text_of(message, "/user");
    let is_apps =
        !text_of(message, "/bot_id").is_empty() || text_of(message, "/subtype") == "bot_message";
    let app = [
        text_of(message, "/bot_profile/name"),
        text_of(message, "/username"),
    ];
    let app = if is_apps { first_of(&app) } else { "" };
    Author {
        user_id: is_id(user).then(|| user.to_string()),
        app_name: (!app.is_empty()).then(|| app.to_string()),
    }
}

/// When a message was posted (`getPostedAt`): Slack names it by that time.
pub(crate) fn posted_at(message: &Value) -> Option<DateTime<Utc>> {
    let seconds: f64 = text_of(message, "/ts").parse().ok()?;
    let at = DateTime::from_timestamp_millis((seconds * 1000.0).round() as i64);
    at.filter(|_| seconds > 0.0)
}

/// The first message of the thread a message is in, when it is not that one itself.
pub(crate) fn thread_ts(message: &Value) -> Option<&str> {
    let thread_ts = text_of(message, "/thread_ts");
    (!thread_ts.is_empty() && thread_ts != text_of(message, "/ts")).then_some(thread_ts)
}

/// Whose names a message needs (`getReferences`).
pub(crate) fn mentioned(message: &Value) -> Mentioned {
    let mut reader = Reader::new(message, None);
    if let Some(user_id) = author(message).user_id {
        keep_id(&mut reader.mentioned.people, &user_id, MAX_PEOPLE);
    }
    reader.content(message);
    reader.mentioned
}

/// The parts of a message (`read`): its blocks, else its text; what an app attached to it; and
/// the files shared with it.
pub(crate) fn read(message: &Value, names: &Names) -> Vec<Block> {
    Reader::new(message, Some(names)).content(message)
}

struct Reader<'a> {
    names: Option<&'a Names>,
    /// What the message's text calls the people, channels and groups in it: rich text has
    /// nothing but their ids.
    labels: HashMap<&'a str, &'a str>,
    mentioned: Mentioned,
}

impl<'a> Reader<'a> {
    fn new(message: &'a Value, names: Option<&'a Names>) -> Self {
        let text = text_of(message, "/text");
        let mut labels = HashMap::new();
        let mut from = 0;
        while let Some((_, inside, end)) = next_token(text, from) {
            let (target, label) = target_and_label(inside);
            if !label.is_empty() {
                labels.entry(target).or_insert(label);
            }
            from = end;
        }
        Self {
            names,
            labels,
            mentioned: Mentioned::default(),
        }
    }

    fn content(&mut self, message: &Value) -> Vec<Block> {
        let mut blocks = Vec::new();
        for block in list_of(message, "blocks") {
            self.block(block, &mut blocks);
        }
        if blocks.iter().all(Block::is_blank) {
            blocks.clear();
            self.mrkdwn(text_of(message, "/text"), &mut blocks);
        }
        for attachment in list_of(message, "attachments") {
            self.attachment(attachment, &mut blocks);
        }
        blocks.extend(list_of(message, "files").iter().filter_map(file));
        blocks
    }

    /// A block of Slack's Block Kit (`readBlocks`). Buttons, inputs and dividers say nothing.
    fn block(&mut self, block: &Value, blocks: &mut Vec<Block>) {
        match text_of(block, "/type") {
            "rich_text" => self.rich_text(block, blocks),
            "header" => blocks.push(paragraph(text_of(block, "/text/text"), Style::BOLD)),
            "section" => {
                let fields = list_of(block, "fields");
                for text in block.get("text").into_iter().chain(fields) {
                    self.text_object(text, blocks);
                }
            }
            "context" => {
                for element in list_of(block, "elements") {
                    self.text_object(element, blocks);
                }
            }
            // Markdown an app wrote, shown as the text it is.
            "markdown" => blocks.push(paragraph(text_of(block, "/text"), Style::default())),
            "image" => {
                let title = text_of(block, "/title/text");
                let names = [title, text_of(block, "/alt_text"), "image"];
                blocks.extend(link_to(&[text_of(block, "/image_url")], &names));
            }
            "video" => {
                let urls = [text_of(block, "/title_url"), text_of(block, "/video_url")];
                blocks.extend(link_to(&urls, &[text_of(block, "/title/text"), "video"]));
            }
            _ => {}
        }
    }

    /// A text, or an image, in an app's block (`readTextObject`).
    fn text_object(&mut self, object: &Value, blocks: &mut Vec<Block>) {
        match text_of(object, "/type") {
            "mrkdwn" => self.mrkdwn(text_of(object, "/text"), blocks),
            "image" => blocks.extend(link_to(
                &[text_of(object, "/image_url")],
                &[text_of(object, "/alt_text"), "image"],
            )),
            _ => blocks.push(paragraph(text_of(object, "/text"), Style::default())),
        }
    }

    /// What an app attached to its message (`readAttachment`). The preview of a link is none of
    /// it: the link is in the message.
    fn attachment(&mut self, attachment: &Value, blocks: &mut Vec<Block>) {
        const PREVIEW: [&str; 5] = [
            "from_url",
            "original_url",
            "is_msg_unfurl",
            "is_app_unfurl",
            "is_share",
        ];
        let is_set = |name: &&str| match attachment.get(*name) {
            Some(Value::String(text)) => !text.is_empty(),
            Some(Value::Bool(is_set)) => *is_set,
            _ => false,
        };
        if PREVIEW.iter().any(is_set) {
            return;
        }
        let before = blocks.len();
        self.mrkdwn(text_of(attachment, "/pretext"), blocks);
        let title = text_of(attachment, "/title").trim();
        blocks.push(match text_of(attachment, "/title_link").trim() {
            link if !link.is_empty() && !title.is_empty() => {
                Block::Paragraph(vec![Inline::link(title, link, Style::BOLD)])
            }
            _ => paragraph(title, Style::BOLD),
        });
        self.mrkdwn(text_of(attachment, "/text"), blocks);
        for field in list_of(attachment, "fields") {
            blocks.push(paragraph(text_of(field, "/title"), Style::BOLD));
            self.mrkdwn(text_of(field, "/value"), blocks);
        }
        blocks.extend(link_to(&[text_of(attachment, "/image_url")], &["image"]));
        if blocks[before..].iter().all(Block::is_blank) {
            blocks.push(paragraph(
                text_of(attachment, "/fallback"),
                Style::default(),
            ));
        }
    }

    // ---- Rich text: what people type in Slack ----

    fn rich_text(&mut self, block: &Value, blocks: &mut Vec<Block>) {
        for element in list_of(block, "elements") {
            match text_of(element, "/type") {
                "rich_text_section" => blocks.push(Block::Paragraph(self.rich_words(element))),
                "rich_text_quote" => blocks.push(Block::Quote(self.rich_words(element))),
                "rich_text_preformatted" => {
                    let words = |inline: Inline| match inline.url {
                        Some(url) if inline.text.is_empty() => url,
                        _ => inline.text,
                    };
                    let code = self.rich_words(element).into_iter().map(words);
                    blocks.push(Block::Code(code.collect()));
                }
                "rich_text_list" => {
                    let number = |name: &str| {
                        let number = element.get(name).and_then(Value::as_u64);
                        number
                            .and_then(|number| usize::try_from(number).ok())
                            .unwrap_or_default()
                    };
                    let first = number("offset").saturating_add(1);
                    let is_ordered = text_of(element, "/style") == "ordered";
                    for (at, item) in list_of(element, "elements").iter().enumerate() {
                        blocks.push(Block::Item {
                            number: is_ordered.then(|| first.saturating_add(at)),
                            indent: number("indent"),
                            inlines: self.rich_words(item),
                        });
                    }
                }
                _ => {}
            }
        }
    }

    fn rich_words(&mut self, element: &Value) -> Vec<Inline> {
        let elements = list_of(element, "elements").iter();
        elements.map(|element| self.rich_word(element)).collect()
    }

    fn rich_word(&mut self, element: &Value) -> Inline {
        let is_set = |name: &str| {
            let style = element.get("style").and_then(|style| style.get(name));
            style.and_then(Value::as_bool).unwrap_or_default()
        };
        let style = Style {
            bold: is_set("bold"),
            italic: is_set("italic"),
            strike: is_set("strike"),
            code: is_set("code"),
        };
        let text = text_of(element, "/text");
        let words = match text_of(element, "/type") {
            "text" => text.to_string(),
            "link" => return Inline::link(text, text_of(element, "/url"), style),
            "user" => self.mention("@", text_of(element, "/user_id"), ""),
            "channel" => self.mention("#", text_of(element, "/channel_id"), ""),
            "usergroup" => self.mention("!subteam^", text_of(element, "/usergroup_id"), ""),
            "broadcast" => format!("@{}", first_of(&[text_of(element, "/range"), "here"])),
            "emoji" => emoji(text_of(element, "/unicode"))
                .unwrap_or_else(|| format!(":{}:", text_of(element, "/name"))),
            "date" => match text_of(element, "/fallback") {
                "" => element
                    .get("timestamp")
                    .and_then(Value::as_i64)
                    .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
                    .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
                    .unwrap_or_default(),
                fallback => fallback.to_string(),
            },
            "color" => text_of(element, "/value").to_string(),
            _ => String::new(),
        };
        Inline::text(words, style)
    }

    // ---- mrkdwn: Slack's own markup ----

    /// Code between three backticks, quoted lines, and the others as paragraphs (`readMrkdwn`).
    fn mrkdwn(&mut self, text: &str, blocks: &mut Vec<Block>) {
        let mut rest = text;
        while let Some((before, from)) = rest.split_once("```") {
            let Some((code, after)) = from.split_once("```") else {
                break;
            };
            self.lines(before, blocks);
            blocks.push(Block::Code(self.code(code)));
            rest = after;
        }
        self.lines(rest, blocks);
    }

    fn lines(&mut self, text: &str, blocks: &mut Vec<Block>) {
        fn quoted(line: &str) -> Option<&str> {
            let line = line.strip_prefix("&gt;").or(line.strip_prefix('>'))?;
            Some(line.strip_prefix(' ').unwrap_or(line))
        }
        let lines: Vec<&str> = text.split('\n').collect();
        for lines in lines.chunk_by(|a, b| quoted(a).is_some() == quoted(b).is_some()) {
            let words: Vec<&str> = lines
                .iter()
                .map(|line| quoted(line).unwrap_or(line))
                .collect();
            let inlines = self.inlines(&words.join("\n"));
            blocks.push(match lines.first().and_then(|line| quoted(line)) {
                Some(_) => Block::Quote(inlines),
                None => Block::Paragraph(inlines),
            });
        }
    }

    /// Lines in Slack's emphasis: "*bold*", "_italic_" and "~strike~". A mark opens before
    /// something that is no white space and after anything but a letter or a digit, and closes
    /// the other way round, on the same line. A mention, a link and a code span count as a letter.
    fn inlines(&mut self, text: &str) -> Vec<Inline> {
        let (text, pieces) = self.pieces(text);
        let characters: Vec<char> = text.chars().collect();
        let kind_of = |c: char| "*_~".find(c);
        let is_word = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric() || *c == PIECE_MARK);
        let is_shown = |c: Option<&char>| c.is_some_and(|c| !c.is_whitespace());
        // Where an emphasis begins (1) and ends (-1), and the marks of each kind still open.
        let mut changes = vec![0_i32; characters.len()];
        let mut open: [Vec<usize>; 3] = Default::default();
        for (at, c) in characters.iter().enumerate() {
            let Some(kind) = kind_of(*c) else {
                if *c == '\n' {
                    open.iter_mut().for_each(Vec::clear);
                }
                continue;
            };
            let before = at.checked_sub(1).and_then(|at| characters.get(at));
            let after = characters.get(at + 1);
            // Two marks side by side hold nothing.
            let opener = open[kind].last().copied().filter(|open| open + 1 < at);
            match opener {
                Some(opener) if is_shown(before) && !is_word(after) => {
                    open[kind].pop();
                    changes[opener] = 1;
                    changes[at] = -1;
                }
                _ if !is_word(before) && is_shown(after) => open[kind].push(at),
                _ => {}
            }
        }
        let mut depths = [0_i32; 3];
        let mut pieces = pieces.into_iter();
        let mut inlines: Vec<Inline> = Vec::new();
        for (c, change) in characters.into_iter().zip(changes) {
            if let Some(kind) = kind_of(c).filter(|_| change != 0) {
                depths[kind] += change;
                continue;
            }
            let [bold, italic, strike] = depths.map(|depth| depth > 0);
            let style = Style {
                bold,
                italic,
                strike,
                code: false,
            };
            if c == PIECE_MARK {
                inlines.extend(pieces.next().map(|piece| Inline {
                    style: Style {
                        code: piece.style.code,
                        ..style
                    },
                    ..piece
                }));
                continue;
            }
            match inlines.last_mut() {
                Some(last) if last.url.is_none() && last.style == style => last.text.push(c),
                _ => inlines.push(Inline::text(c, style)),
            }
        }
        inlines
    }

    /// The text of some lines, with a mark in the place of each mention, link and code span in
    /// it, and these.
    fn pieces(&mut self, text: &str) -> (String, Vec<Inline>) {
        let mut shown = String::with_capacity(text.len());
        let mut pieces = Vec::new();
        let (mut token, mut span) = (next_token(text, 0), next_code_span(text, 0));
        let mut from = 0;
        loop {
            // Whichever comes first: the other one may be inside it.
            let is_token = match (token, span) {
                (Some((token, ..)), Some((span, ..))) => token < span,
                (token, _) => token.is_some(),
            };
            let first = if is_token { token } else { span };
            let Some((start, inside, end)) = first else {
                break;
            };
            let piece = if is_token {
                self.token(inside)
            } else {
                let code = Style {
                    code: true,
                    ..Style::default()
                };
                Some(Inline::text(self.code(inside), code))
            };
            let before = unescaped(&text[from..start]);
            shown.extend(before.chars().filter(|c| *c != PIECE_MARK));
            match piece {
                Some(piece) => {
                    shown.push(PIECE_MARK);
                    pieces.push(piece);
                }
                None => shown.push_str(&unescaped(&text[start..end])),
            }
            from = end;
            if token.is_some_and(|(start, ..)| start < from) {
                token = next_token(text, from);
            }
            if span.is_some_and(|(start, ..)| start < from) {
                span = next_code_span(text, from);
            }
        }
        let rest = unescaped(&text[from..]);
        shown.extend(rest.chars().filter(|c| *c != PIECE_MARK));
        (shown, pieces)
    }

    /// Code as it reads: mentions and links in it as their words.
    fn code(&mut self, text: &str) -> String {
        let mut code = String::with_capacity(text.len());
        let mut from = 0;
        while let Some((start, inside, end)) = next_token(text, from) {
            code.push_str(&unescaped(&text[from..start]));
            match self.token(inside) {
                Some(Inline { text, url, .. }) => {
                    code.push_str(url.as_ref().filter(|_| text.is_empty()).unwrap_or(&text));
                }
                None => code.push_str(&unescaped(&text[start..end])),
            }
            from = end;
        }
        code.push_str(&unescaped(&text[from..]));
        code
    }

    /// What stands between "<" and ">" (`readToken`); none when Slack writes no such thing.
    fn token(&mut self, inside: &str) -> Option<Inline> {
        let (target, label) = target_and_label(inside);
        let label = unescaped(label);
        let label = label.trim();
        let mention = ["@", "#", "!subteam^"]
            .into_iter()
            .find_map(|kind| Some((kind, target.strip_prefix(kind)?)));
        let words = if let Some((kind, id)) = mention {
            self.mention(kind, id, label)
        } else if target.starts_with("!date^") {
            label.to_string()
        } else if let Some(special) = target.strip_prefix('!') {
            let name = special.split('^').next().unwrap_or(special);
            if label.is_empty() || matches!(name, "here" | "channel" | "everyone") {
                format!("@{name}")
            } else {
                label.to_string()
            }
        } else {
            let url = unescaped(target);
            let is_address = url.find(':').is_some_and(|at| at > 0);
            return is_address.then(|| Inline::link(label, url, Style::default()));
        };
        Some(Inline::text(words, Style::default()))
    }

    /// A person, a channel or a group as Slack shows them: by the name it gives them, else as
    /// the message labels them.
    fn mention(&mut self, kind: &str, id: &str, label: &str) -> String {
        let (sign, nobody) = match kind {
            "@" => ("@", "someone"),
            "#" => ("#", "channel"),
            _ => ("@", "group"),
        };
        let names = match kind {
            "@" => {
                keep_id(&mut self.mentioned.people, id, MAX_PEOPLE);
                self.names.map(|names| &names.people)
            }
            "#" => {
                keep_id(&mut self.mentioned.channels, id, MAX_CHANNELS);
                self.names.map(|names| &names.channels)
            }
            _ => None,
        };
        let name = names.and_then(|names| names.get(id)).map(String::as_str);
        let labelled = unescaped(
            self.labels
                .get(format!("{kind}{id}").as_str())
                .unwrap_or(&""),
        );
        let without_sign = |label: &'_ str| -> String {
            let label = label.trim();
            label.strip_prefix(sign).unwrap_or(label).trim().to_string()
        };
        let (label, labelled) = (without_sign(label), without_sign(&labelled));
        let name = first_of(&[name.unwrap_or_default(), &label, &labelled, nobody]);
        format!("{sign}{name}")
    }
}

fn keep_id(ids: &mut Vec<String>, id: &str, at_most: usize) {
    if ids.len() < at_most && is_id(id) && !ids.iter().any(|kept| kept == id) {
        ids.push(id.to_string());
    }
}

/// The next code span at or after `from`, between two backticks on one line: where it starts,
/// what is in it, and where it ends.
fn next_code_span(text: &str, mut from: usize) -> Option<(usize, &str, usize)> {
    loop {
        let start = from + text[from..].find('`')?;
        let inside = start + 1;
        let end = inside + text[inside..].find(['`', '\n'])?;
        if end > inside && text[end..].starts_with('`') {
            return Some((start, &text[inside..end], end + 1));
        }
        from = inside;
    }
}

/// An emoji from the code points Slack gives: "1f468-200d-1f4bb".
fn emoji(code_points: &str) -> Option<String> {
    let character = |code: &str| char::from_u32(u32::from_str_radix(code, 16).ok()?);
    code_points.split('-').map(character).collect()
}

fn paragraph(text: &str, style: Style) -> Block {
    Block::Paragraph(vec![Inline::text(text, style)])
}

/// A file or an image as a link to it; none without an address.
fn link_to(urls: &[&str], names: &[&str]) -> Option<Block> {
    let url = first_of(urls);
    let link = Inline::attachment(first_of(names), url);
    (!url.is_empty()).then(|| Block::Paragraph(vec![link]))
}

/// A file shared with a message (`readFiles`): one that cannot be opened by a link is its name.
fn file(file: &Value) -> Option<Block> {
    let names = [text_of(file, "/title"), text_of(file, "/name"), "file"];
    let urls = [text_of(file, "/permalink"), text_of(file, "/url_private")];
    let name = first_of(&names);
    let is_named = text_of(file, "/mode") != "tombstone" && name != "file";
    link_to(&urls, &names).or_else(|| {
        is_named.then(|| paragraph(&format!("{ATTACHMENT_MARK}{name}"), Style::default()))
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::chat_message_markdown::render;

    fn names() -> Names {
        let named = |names: &[(&str, &str)]| {
            let names = names
                .iter()
                .map(|(id, name)| ((*id).into(), (*name).into()));
            names.collect()
        };
        Names {
            people: named(&[("U0ADA", "Ada Lovelace"), ("U0BOB", "Bob Kahn")]),
            channels: named(&[("C0INC8", "incident-8")]),
        }
    }

    fn note(message: &Value) -> String {
        render(&read(message, &names()), false)
    }

    /// A message as somebody types it in Slack.
    fn typed(elements: &Value) -> Value {
        let section = json!({ "type": "rich_text_section", "elements": elements });
        json!({ "blocks": [{ "type": "rich_text", "elements": [section] }] })
    }

    #[test]
    fn a_message_reads_as_slack_shows_it() {
        let elements = json!([
            { "type": "text", "text": "Discussion with ", "style": { "bold": true } },
            { "type": "user", "user_id": "U0ADA", "style": { "bold": true } },
            { "type": "text", "text": " + " },
            { "type": "usergroup", "usergroup_id": "S0ONCALL" },
            { "type": "text", "text": " in " },
            { "type": "channel", "channel_id": "C0OTHER" },
            { "type": "text", "text": " and " },
            { "type": "channel", "channel_id": "C0INC8" },
            { "type": "text", "text": ":\n" },
            { "type": "broadcast", "range": "here" },
            { "type": "text", "text": " see " },
            { "type": "link", "url": "https://grafana.example.com/d/abc", "text": "the dashboard" },
            { "type": "text", "text": " or " },
            { "type": "link", "url": "https://status.example.com" },
            { "type": "text", "text": " " },
            { "type": "emoji", "name": "wave", "unicode": "1f44b" },
            { "type": "emoji", "name": "technologist", "unicode": "1f9d1-200d-1f4bb" },
            { "type": "emoji", "name": "party-parrot" },
            { "type": "text", "text": " since " },
            { "type": "date", "timestamp": 1_791_454_620, "fallback": "10:17 AM" },
            { "type": "text", "text": " " },
            { "type": "text", "text": "gone", "style": { "strike": true } },
            { "type": "text", "text": " " },
            { "type": "text", "text": "kubectl", "style": { "code": true } },
            { "type": "text", "text": " " },
            { "type": "text", "text": "now", "style": { "italic": true } },
        ]);
        let mut message = typed(&elements);
        message["text"] = json!("<!subteam^S0ONCALL|@oncall-team> in <#C0OTHER|platform>");
        assert_eq!(
            note(&message),
            "**Discussion with @Ada Lovelace** + @oncall-team in #platform and #incident-8:  \n\
             @here see [the dashboard](https://grafana.example.com/d/abc) or \
             [https://status.example.com](https://status.example.com) \
             👋🧑\u{200d}💻:party-parrot: since 10:17 AM ~~gone~~ `kubectl` *now*"
        );
    }

    #[test]
    fn whoever_slack_does_not_name_reads_plainly() {
        let space = json!({ "type": "text", "text": " " });
        let message = typed(&json!([
            { "type": "user", "user_id": "U0GONE" },
            space,
            { "type": "channel", "channel_id": "C0GONE" },
            space,
            { "type": "usergroup", "usergroup_id": "S0GONE" },
            space,
            { "type": "date", "timestamp": 1_791_454_620 },
        ]));
        assert_eq!(
            note(&message),
            "@someone #channel @group 2026-10-08T10:17:00.000Z"
        );
    }

    #[test]
    fn lists_quotes_and_code_keep_their_lines() {
        let words = |text: &str| json!({ "type": "rich_text_section", "elements": [{ "type": "text", "text": text }] });
        let message = json!({ "blocks": [{ "type": "rich_text", "elements": [
            words("Steps:\n"),
            {
                "type": "rich_text_list", "style": "ordered", "indent": 0,
                "elements": [words("drain node-3"), words("roll back")],
            },
            {
                "type": "rich_text_list", "style": "bullet", "indent": 1,
                "elements": [words("check lag")],
            },
            {
                "type": "rich_text_list", "style": "ordered", "indent": 0, "offset": 2,
                "elements": [words("close it")],
            },
            {
                "type": "rich_text_quote",
                "elements": [{ "type": "text", "text": "Is the DB back?\nYes." }],
            },
            {
                "type": "rich_text_preformatted",
                "elements": [
                    { "type": "text", "text": "kubectl logs api --tail=50\n" },
                    { "type": "link", "url": "https://x.example/logs" },
                ],
            },
        ] }] });
        assert_eq!(
            note(&message),
            "Steps:\n\n1. drain node-3\n2. roll back\n    - check lag\n3. close it\n\n\
             > Is the DB back?  \n> Yes.\n\n\
             ```\nkubectl logs api --tail=50\nhttps://x.example/logs\n```"
        );
    }

    #[test]
    fn what_somebody_typed_is_never_markup() {
        let typed_text = "# not a heading\n![x](https://tracker.example/p.png) \
                          [a](https://evil.example) <b>bold</b> <!channel> 1. no";
        assert_eq!(
            note(&typed(&json!([{ "type": "text", "text": typed_text }]))),
            "\\# not a heading  \n!\\[x\\](https://tracker.example/p.png) \
             \\[a\\](https://evil.example) \\<b>bold\\</b> \\<\u{2060}!channel> 1. no"
        );
    }

    #[test]
    fn a_file_is_a_link_that_a_public_note_leaves_out() {
        let mut message = typed(&json!([{ "type": "text", "text": "Graph of the spike" }]));
        message["files"] = json!([
            { "title": "graph.png", "permalink": "https://acme.slack.com/files/F0GRAPH/graph.png" },
            { "name": "secret.pdf", "mode": "hidden_by_limit" },
            { "id": "F0GONE", "mode": "tombstone" },
        ]);
        assert_eq!(
            note(&message),
            "Graph of the spike\n\n\
             📎 [graph.png](https://acme.slack.com/files/F0GRAPH/graph.png)\n\n📎 secret.pdf"
        );
        assert_eq!(
            render(&read(&message, &names()), true),
            "Graph of the spike\n\n📎 secret.pdf"
        );
    }

    #[test]
    fn slacks_own_markup_is_read() {
        for (text, shown) in [
            ("Restarted the primary DB", "Restarted the primary DB"),
            ("a *bold* word", "a **bold** word"),
            ("an _italic_ word", "an *italic* word"),
            ("a ~gone~ word", "a ~~gone~~ word"),
            ("*_~all~_*", "~~***all***~~"),
            ("run `kubectl get pods` now", "run `kubectl get pods` now"),
            ("`a *b* c`", "`a *b* c`"),
            ("snake_case_name", "snake_case_name"),
            ("2*3*4 = 24", "2\\*3\\*4 = 24"),
            ("a * b", "a \\* b"),
            ("*not closed", "\\*not closed"),
            ("*one\ntwo*", "\\*one  \ntwo\\*"),
            ("**", "\\*\\*"),
            ("<@U0ADA> please ack", "@Ada Lovelace please ack"),
            ("<@U0NEW|newbie> hi", "@newbie hi"),
            ("see <#C0INC8>", "see #incident-8"),
            ("see <#C0X|ops>", "see #ops"),
            ("<!here> heads up", "@here heads up"),
            ("<!channel|channel> heads up", "@channel heads up"),
            ("<!subteam^S0ONCALL|@oncall-team> ack", "@oncall-team ack"),
            ("<!subteam^S0ONCALL> ack", "@group ack"),
            ("since <!date^1791454620^{time}|10:17 AM>", "since 10:17 AM"),
            (
                "<https://grafana.example.com/d/1|the dashboard>",
                "[the dashboard](https://grafana.example.com/d/1)",
            ),
            (
                "<https://status.example.com>",
                "[https://status.example.com](https://status.example.com)",
            ),
            (
                "<mailto:oncall@example.com|oncall@example.com>",
                "[oncall@example.com](mailto:oncall@example.com)",
            ),
            ("*<https://x.example|x>*", "**[x](https://x.example)**"),
            ("a <notatoken> b", "a \\<notatoken> b"),
            ("1 < 2 and 3 > 2", "1 \\< 2 and 3 > 2"),
            (
                "Tom &amp; Jerry: 1 &lt; 2 &gt; 0, literally &amp;lt;b&amp;gt;",
                "Tom & Jerry: 1 \\< 2 > 0, literally \\&lt;b\\&gt;",
            ),
            (
                "&gt; is the DB back?\n&gt;yes\nThen:\n```\nSELECT 1;\n<@U0ADA>\n```\ndone",
                "> is the DB back?  \n> yes\n\nThen:\n\n```\nSELECT 1;\n@Ada Lovelace\n```\n\ndone",
            ),
        ] {
            assert_eq!(note(&json!({ "text": text })), shown, "{text}");
        }
        // Rich text that shows nothing is no message: its text is.
        let mut message = typed(&json!([{ "type": "text", "text": "   " }]));
        message["text"] = json!("*Deploy* finished");
        assert_eq!(note(&message), "**Deploy** finished");
        assert_eq!(note(&json!({})), "");
    }

    #[test]
    fn an_apps_message_reads_as_its_texts_and_links() {
        let message = json!({
            "bot_id": "B0DD",
            "bot_profile": { "name": "Datadog" },
            "text": "fallback text",
            "blocks": [
                { "type": "header", "text": { "type": "plain_text", "text": "CPU high on db-1" } },
                {
                    "type": "section",
                    "text": { "type": "mrkdwn", "text": "*Monitor:* <https://dd.example/m/1|CPU>" },
                    "fields": [
                        { "type": "mrkdwn", "text": "*Host*\ndb-1" },
                        { "type": "plain_text", "text": "Value 97%" },
                    ],
                },
                {
                    "type": "context",
                    "elements": [
                        { "type": "mrkdwn", "text": "Triggered by <@U0BOB>" },
                        { "type": "image", "image_url": "https://dd.example/i.png", "alt_text": "logo" },
                    ],
                },
                { "type": "divider" },
                {
                    "type": "image", "image_url": "https://dd.example/graph.png", "alt_text": "graph",
                    "title": { "type": "plain_text", "text": "CPU graph" },
                },
                {
                    "type": "actions",
                    "elements": [{ "type": "button", "text": { "type": "plain_text", "text": "Mute" } }],
                },
                { "type": "markdown", "text": "**raw** markdown from an app" },
            ],
        });
        assert_eq!(
            note(&message),
            "**CPU high on db-1**\n\n**Monitor:** [CPU](https://dd.example/m/1)\n\n\
             **Host**  \ndb-1\n\nValue 97%\n\nTriggered by @Bob Kahn\n\n\
             📎 [logo](https://dd.example/i.png)\n\n📎 [CPU graph](https://dd.example/graph.png)\n\n\
             \\*\\*raw\\*\\* markdown from an app"
        );
        assert_eq!(author(&message).app_name.as_deref(), Some("Datadog"));
    }

    #[test]
    fn what_an_app_attached_is_read_and_the_preview_of_a_link_is_not() {
        let message = json!({
            "bot_id": "B0GH",
            "username": "GitHub",
            "subtype": "bot_message",
            "attachments": [
                {
                    "pretext": "New deploy",
                    "title": "acme/shop#4791",
                    "title_link": "https://code.example/acme/shop/pull/4791",
                    "text": "Merged by *valeria*",
                    "fields": [{ "title": "Branch", "value": "`master`" }],
                    "image_url": "https://code.example/og.png",
                },
                { "from_url": "https://news.example/story", "title": "A preview", "text": "of a link" },
                { "fallback": "Only a fallback" },
            ],
        });
        assert_eq!(
            note(&message),
            "New deploy\n\n**[acme/shop#4791](https://code.example/acme/shop/pull/4791)**\n\n\
             Merged by **valeria**\n\n**Branch**\n\n`master`\n\n\
             📎 [image](https://code.example/og.png)\n\nOnly a fallback"
        );
        assert_eq!(author(&message).app_name.as_deref(), Some("GitHub"));
    }

    #[test]
    fn a_message_tells_who_wrote_it_and_when() {
        let message = json!({
            "user": "U0ADA", "username": "ada", "ts": "1791454620.000200",
            "thread_ts": "1791454000.000100",
        });
        assert_eq!(
            author(&message),
            Author {
                user_id: Some("U0ADA".to_string()),
                app_name: None,
            }
        );
        let at = posted_at(&message).map(|at| at.to_rfc3339());
        assert_eq!(at.as_deref(), Some("2026-10-08T10:17:00+00:00"));
        assert_eq!(thread_ts(&message), Some("1791454000.000100"));
        assert_eq!(thread_ts(&json!({ "ts": "1.2", "thread_ts": "1.2" })), None);
        assert_eq!(author(&json!({ "user": "not an id!" })), Author::default());
        for ts in ["", "abc", "-1", "0", "inf"] {
            assert_eq!(posted_at(&json!({ "ts": ts })), None, "{ts}");
        }
    }

    #[test]
    fn the_names_a_message_needs_are_known_each_once() {
        let mut message = typed(&json!([
            { "type": "user", "user_id": "U0ADA" },
            { "type": "user", "user_id": "U0RICH" },
            { "type": "channel", "channel_id": "C0RICH" },
            { "type": "user", "user_id": "U0ADA" },
        ]));
        message["attachments"] = json!([
            { "text": "<@U0ATTACH> <#C0INC8|incident-8> <@not an id>" },
            { "from_url": "https://x.example", "text": "<@U0PREVIEW>" },
        ]);
        assert_eq!(
            mentioned(&message),
            Mentioned {
                people: ["U0ADA", "U0RICH", "U0ATTACH"].map(String::from).to_vec(),
                channels: ["C0RICH", "C0INC8"].map(String::from).to_vec(),
            }
        );
        let many: String = (0..100).map(|at| format!("<@U{at}A> ")).collect();
        assert_eq!(mentioned(&json!({ "text": many })).people.len(), MAX_PEOPLE);
    }

    /// Whatever is in a message is read in a time in line with its length.
    #[test]
    fn a_long_message_is_read_at_once() {
        for part in [
            "<",
            "`",
            "`\n",
            "*_~",
            "*a* ",
            "&amp;&lt;",
            "<@U0ADA> ",
            "<https://a.example|a> ",
            "```",
            "&gt; a\n",
            "a\n",
            "<`",
        ] {
            let message = json!({ "text": part.repeat(400_000 / part.len()) });
            assert!(!note(&message).is_empty(), "{part}");
        }
    }
}
