//! What an email says of the thread it is in (`EmailThreadHeaders`, `EmailReplyText`): which email
//! it is, which earlier emails it answers, whether a program sent it as an automatic reply, and
//! what its sender wrote above the emails it quotes.

use crate::grouping::compute_series_fingerprint;
use ou_config::js::{trim, trim_end, utf16_len, utf16_prefix};
use ou_markdown::escape::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Map, Value};

/// The longest line RFC 5322 allows; no Message-ID is longer.
const MAX_MESSAGE_ID_LENGTH: usize = 998;

/// The most earlier emails one email is read as answering.
const MAX_ANSWERED_MESSAGE_IDS: usize = 100;

/// The longest text of a reply that a note holds, in UTF-16 units as JavaScript counts them.
const MAX_REPLY_NOTE_TEXT_LENGTH: usize = 10_000;

/// Outlook's line of underscores above a quoted email is this long or longer.
const MIN_RULE_LENGTH: usize = 10;

/// How far into the line under such a rule the colon of its first header is ("From:", "De :").
const MAX_HEADER_LABEL_LENGTH: usize = 40;

/// The longest line read as the one that names who wrote what is quoted.
const MAX_ATTRIBUTION_LENGTH: usize = 500;

/// The value of an email's header, whose `name` has no case; of two that differ only in case, the
/// first.
fn header<'a>(headers: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    let mut named = headers
        .iter()
        .filter(|(key, _)| trim(key).eq_ignore_ascii_case(name));
    named.next()?.1.as_str()
}

/// Whether `id` is one word of printable text no longer than a header line.
fn is_message_id(id: &str) -> bool {
    let is_foreign = |character: char| character <= ' ' || "\u{7f}<>".contains(character);
    !id.is_empty() && !id.contains(is_foreign) && utf16_len(id) <= MAX_MESSAGE_ID_LENGTH
}

/// The Message-IDs in angle brackets in `value`, in their order. A later opening bracket starts an
/// id again: `<a<b>` holds `b`.
fn bracketed_ids(value: &str) -> impl DoubleEndedIterator<Item = &str> {
    let (closed, _) = value.rsplit_once('>').unwrap_or_default();
    closed
        .split('>')
        .filter_map(|text| text.rsplit_once('<'))
        .map(|(_, id)| trim(id))
        .filter(|id| is_message_id(id))
}

/// The email's own Message-ID, without its angle brackets; one written without them is read when
/// it is one word.
pub(crate) fn message_id(headers: &Map<String, Value>) -> Option<&str> {
    let value = header(headers, "Message-ID")?;
    let bare = || Some(trim(value)).filter(|id| is_message_id(id));
    bracketed_ids(value).next().or_else(bare)
}

/// The Message-IDs of the emails this one answers, each once: of the one it replies to, of the
/// first of its thread, and of the newest of its thread, the newest first.
pub(crate) fn answered_message_ids(headers: &Map<String, Value>) -> Vec<&str> {
    let own = message_id(headers);
    let ids = |name: &str| bracketed_ids(header(headers, name).unwrap_or_default());
    let replied_to = ids("In-Reply-To").take(MAX_ANSWERED_MESSAGE_IDS);
    let newest = ids("References").rev().take(MAX_ANSWERED_MESSAGE_IDS);
    let mut answered = Vec::new();
    for id in replied_to.chain(ids("References").next()).chain(newest) {
        if Some(id) != own && !answered.contains(&id) {
            answered.push(id);
        }
    }
    answered.truncate(MAX_ANSWERED_MESSAGE_IDS);
    answered
}

/// Whether a program sent the email as an automatic reply: an out-of-office message, a bounce, a
/// read receipt. `Auto-Submitted: auto-generated` is no reply: monitoring systems send their
/// reports with it.
pub(crate) fn is_automatic_reply(headers: &Map<String, Value>) -> bool {
    let value = |name: &str| header(headers, name).map(|value| trim(value).to_lowercase());
    let is_reply = |submitted: String| {
        submitted.starts_with("auto-replied") || submitted.starts_with("auto-notified")
    };
    value("Auto-Submitted").is_some_and(is_reply)
        || value("X-Autoreply").is_some_and(|value| value != "no")
        || value("X-Autorespond").is_some()
        || value("Precedence").is_some_and(|value| value == "auto_reply")
}

/// The fingerprint of the email with this Message-ID, which the incidents and alerts it opens
/// carry.
pub(crate) fn email_fingerprint(message_id: &str) -> String {
    let labels = Map::from_iter([("email.messageId".to_string(), json!(message_id))]);
    format!("email:{}", compute_series_fingerprint(&labels))
}

/// The private note a reply leaves on what its thread opened: who sent it, then what they wrote,
/// line by line, all of it text and none of it read as Markdown.
pub(crate) fn reply_note(from: &str, body: &str) -> String {
    let from = Some(trim(from)).filter(|from| !from.is_empty());
    let heading = FeedMarkdown::template(
        &["**", "** replied by email:"],
        &[MarkdownArg::Text(from.unwrap_or("Someone"))],
    );
    let text = own_text(body);
    let shown = utf16_prefix(&text, MAX_REPLY_NOTE_TEXT_LENGTH);
    let mut paragraphs = vec![heading.into_string()];
    let lines: Vec<&str> = shown.split('\n').map(trim).collect();
    for lines in lines
        .split(|line| line.is_empty())
        .filter(|lines| !lines.is_empty())
    {
        let lines: Vec<MarkdownArg<'_>> =
            lines.iter().map(|line| MarkdownArg::Text(line)).collect();
        paragraphs.push(FeedMarkdown::join(&lines, "  \n").into_string());
    }
    if text.is_empty() {
        paragraphs.push("_The reply has no text to show._".to_string());
    } else if shown.len() < text.len() {
        paragraphs.push("_The rest of this reply is not shown._".to_string());
    }
    paragraphs.join("\n\n")
}

/// What the sender of `body` wrote above the emails it quotes, each line ended with `\n`. Only what
/// is quoted for sure is left out - the quoted lines at the end, when a line names who wrote them,
/// and everything from Outlook's rule on - and nothing when that would leave no text.
fn own_text(body: &str) -> String {
    let text = body.replace("\r\n", "\n").replace('\r', "\n");
    let own = trim(&text[..quote_start(&text)]);
    let own = if own.is_empty() { trim(&text) } else { own };
    own.to_string()
}

/// Where in `text` the emails it quotes begin; its end when it quotes none.
fn quote_start(text: &str) -> usize {
    let mut end = text.len();
    let mut start = 0;
    for line in text.split('\n') {
        if is_quoted_email_rule(line, &text[start + line.len()..]) {
            end = start;
            break;
        }
        start += line.len() + 1;
    }

    // A quote at the end: the lines that begin with ">", and the blank ones among them.
    let mut above_quote = end;
    let mut first_quoted = None;
    let mut last_own = None;
    for line in text[..end].rsplit('\n') {
        let words = trim(line);
        if words.starts_with('>') {
            first_quoted = Some(words.trim_start_matches(['>', ' ']));
        } else if !words.is_empty() {
            last_own = Some(line);
            break;
        }
        above_quote = above_quote.saturating_sub(line.len() + 1);
    }
    let Some(first_quoted) = first_quoted else {
        return end;
    };
    match last_own {
        // The line above the quote names its writer, as Gmail, Apple Mail and Thunderbird have it.
        Some(line) if is_attribution(line) => {
            let start = above_quote - line.len();
            let above = text[..start].strip_suffix('\n').unwrap_or_default();
            let before = above.rsplit('\n').next().unwrap_or_default();
            // Gmail breaks a long one inside the writer's "<address>".
            if trim_end(before).ends_with('<') {
                above.len() - before.len()
            } else {
                start
            }
        }
        // The quote's own first line does, as the iPhone's Mail has it.
        _ if is_attribution(first_quoted) => above_quote,
        _ => end,
    }
}

/// Whether `line` begins an email that Outlook quotes: its `-----Original Message-----`, or its
/// rule of underscores with the first header of the quoted email under it. `after` is the text
/// after the line.
fn is_quoted_email_rule(line: &str, after: &str) -> bool {
    let line = trim(line);
    if line.starts_with("--") && line.ends_with("--") {
        return line.to_lowercase().contains("original message");
    }
    if line.len() < MIN_RULE_LENGTH || line.contains(|character| character != '_') {
        return false;
    }
    let mut below = after.split('\n').skip(1).take(2).map(trim);
    let label = below
        .find(|line| !line.is_empty())
        .and_then(|line| line.split_once(':'));
    label.is_some_and(|(label, _)| (1..=MAX_HEADER_LABEL_LENGTH).contains(&utf16_len(label)))
}

/// Whether `line` reads as the one a mail program writes above a quote: it ends with a colon and
/// names a time or an address, as "On 15 Oct 2026, Tom wrote:" does.
fn is_attribution(line: &str) -> bool {
    let line = trim(line);
    line.ends_with(':')
        && !line.starts_with('>')
        && line.contains(|character: char| character == '@' || character.is_ascii_digit())
        && utf16_len(line) <= MAX_ATTRIBUTION_LENGTH
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email_addresses::parse_addresses;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What the last Node server's own code read in the headers, the replies and the lists of
    /// addresses of emails.
    const NODE: &str = include_str!("../tests/fixtures/node_email_threads.json");

    #[test]
    fn emails_are_read_as_node_reads_them() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        let cases = |of: &str| node[of].as_array().cloned().unwrap_or_default();
        assert_eq!(
            ["threads", "notes", "addresses"].map(|of| cases(of).len()),
            [115, 101, 88]
        );
        for case in cases("threads") {
            let headers = case["headers"].as_object().ok_or("the headers")?;
            let id = message_id(headers);
            assert_eq!(json!(id), case["messageId"], "{headers:?}");
            assert_eq!(json!(id.map(email_fingerprint)), case["fingerprint"]);
            let answered = answered_message_ids(headers);
            assert_eq!(json!(answered), case["answered"], "{headers:?}");
            let is_automatic = is_automatic_reply(headers);
            assert_eq!(json!(is_automatic), case["isAutomaticReply"], "{headers:?}");
        }
        for case in cases("notes") {
            let text = |field: &str| case[field].as_str().unwrap_or_default();
            assert_eq!(reply_note(text("from"), text("body")), text("note"));
        }
        for case in cases("addresses") {
            let header = case["header"].as_str().unwrap_or_default();
            assert_eq!(
                json!(parse_addresses(header)),
                case["addresses"],
                "{header}"
            );
        }
        Ok(())
    }
}
