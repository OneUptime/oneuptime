//! Messages that hold a secret: the code that proves whose a phone number is, and the links that
//! answer a page.
//!
//! Every member of a project reads the logs of its messages, so of a message with a code they
//! say only that it is not logged (Node's `isSensitive`), and a page they hold without those
//! links. A provider that asks for the words of a call once it is answered cannot get them from
//! the log of a call with a code: they are kept in the cache for it (Node's `storePlivoAnswerXml`).

use ou_cache::{CacheBackend, CacheError};
use serde_json::Value;
use std::time::Duration;
use uuid::Uuid;

/// What a log holds in place of the text of such a message.
pub const MESSAGE_NOT_LOGGED: &str = "This message is sensitive and is not logged";
/// What the call log holds in place of the words of such a call.
pub const CALL_NOT_LOGGED: &str = "This call is sensitive and is not logged";

/// What a log holds in place of a link that answers a page.
const LINK_NOT_LOGGED: &str = "[link]";

/// `text`, the message of a page, as its log holds it: without the links that acknowledge or
/// escalate the page for the person it was sent to, which ask nobody to sign in. The link to
/// the record stays, unless it is a short one: those all look alike.
pub fn without_answering_links(text: &str) -> String {
    let ends_a_link =
        |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '|' | ')' | ']');
    let mut logged = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = ["https://", "http://"]
        .iter()
        .filter_map(|scheme| rest.find(scheme))
        .min()
    {
        let (before, link) = rest.split_at(start);
        logged.push_str(before);
        let (link, after) = link.split_at(link.find(ends_a_link).unwrap_or(link.len()));
        match after_answering_link(link) {
            Some(punctuation) => {
                logged.push_str(LINK_NOT_LOGGED);
                logged.push_str(punctuation);
            }
            None => logged.push_str(link),
        }
        rest = after;
    }
    logged.push_str(rest);
    logged
}

/// What of `link` is not part of it, such as the full stop of its sentence. None when it answers
/// no page: one that does holds the page's token, or is a short link to such a one.
fn after_answering_link(link: &str) -> Option<&str> {
    if link.contains("pageToken") {
        return Some("");
    }
    let (_, id) = link.split_once("/l/")?;
    let after = id.trim_start_matches(|c: char| c.is_ascii_alphanumeric());
    (after.len() < id.len()).then_some(after)
}

/// Longer than a phone rings.
const WORDS_KEPT_FOR: Duration = Duration::from_secs(10 * 60);

fn words_key(call_log_id: &str) -> String {
    format!("secret-call-words:{}", call_log_id.to_ascii_lowercase())
}

/// Keeps what the call of `call_log_id` says, as the log of another call would hold it.
pub async fn keep_call_words(
    cache: &dyn CacheBackend,
    call_log_id: Uuid,
    call_data: &Value,
) -> Result<(), CacheError> {
    let key = words_key(&call_log_id.to_string());
    cache.set(&key, call_data.to_string(), WORDS_KEPT_FOR).await
}

/// What [`keep_call_words`] kept of the call.
pub(crate) async fn kept_call_words(cache: &dyn CacheBackend, call_log_id: &str) -> Option<Value> {
    let kept = cache.get(&words_key(call_log_id)).await.ok().flatten()?;
    serde_json::from_str(&kept).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_logged_without_the_links_that_answer_it() {
        const RECORD: &str = "https://ou.example.com/dashboard/p1/incidents/i1";
        const TOKEN: &str = "http://ou.example.com/api/user-notification-log-timeline/acknowledge-page/t1?pageToken=eyJ.a_b-c.d";
        for (sent, logged) in [
            (
                "OneUptime (Acme): Checkout is down. Ack: https://ou.example.com/l/aB3dE5gH",
                "OneUptime (Acme): Checkout is down. Ack: [link]",
            ),
            (
                "Ack: https://ou.example.com/l/aB3dE5gH. Reply STOP to opt out.",
                "Ack: [link]. Reply STOP to opt out.",
            ),
            (
                "🔎 [View incident](https://ou.example.com/dashboard/p1/incidents/i1)\n\n✅ [Acknowledge](https://ou.example.com/l/aB3dE5gH)\n\n⬆️ [Escalate](https://ou.example.com/l/zZ9yY8xX)",
                "🔎 [View incident](https://ou.example.com/dashboard/p1/incidents/i1)\n\n✅ [Acknowledge]([link])\n\n⬆️ [Escalate]([link])",
            ),
            (
                "<https://ou.example.com/l/aB3dE5gH|Acknowledge> | <a href=\"https://ou.example.com/l/zZ9yY8xX\">Escalate</a>",
                "<[link]|Acknowledge> | <a href=\"[link]\">Escalate</a>",
            ),
            ("See https://example.com/l/ and http or https:// alone", "See https://example.com/l/ and http or https:// alone"),
            ("Prüfen: „Kasse“ ist langsam", "Prüfen: „Kasse“ ist langsam"),
        ] {
            assert_eq!(without_answering_links(sent), logged);
        }
        assert_eq!(without_answering_links(RECORD), RECORD);
        assert_eq!(
            without_answering_links(&format!(
                "{{\"viewUrl\":\"{RECORD}\",\"acknowledgeUrl\":\"{TOKEN}\"}}"
            )),
            format!("{{\"viewUrl\":\"{RECORD}\",\"acknowledgeUrl\":\"[link]\"}}")
        );
    }
}
