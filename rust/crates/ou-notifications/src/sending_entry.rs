//! What the server's sends, and what is said of its messages later, share on a channel's entry in
//! `GlobalConfig.serverSendingHealth`: how dates and reasons are written, and the recipients who
//! were refused or could not be reached (Node's `ServerSendingRecipientRefusal`). One mistyped
//! address, or a phone that is off, says nothing of the channel. It is kept with its recipient
//! until a message goes out to them or reaches them.

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::email_log::clip_text;

/// One channel's entry.
pub(crate) type Entry = Map<String, Value>;

/// How long the same news is not written again (`SERVER_SENDING_HEALTH_REWRITE_INTERVAL_MS`).
const SAME_NEWS_AGAIN_AFTER: TimeDelta = TimeDelta::hours(1);

/// The longest reason kept (`MAX_SERVER_SENDING_FAILURE_LENGTH`).
const LONGEST_REASON: usize = 500;

/// The longest recipient kept.
const LONGEST_RECIPIENT: usize = 320;

/// The most refused recipients kept (`MAX_SERVER_SENDING_RECIPIENT_REFUSALS`).
const MOST_REFUSALS: usize = 5;

const RECIPIENT_REFUSALS: &str = "recipientRefusals";

/// A date as Node writes one (`toISOString`).
pub(crate) fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A stored date: anything that is not one is no date.
pub(crate) fn read_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?.trim();
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// Why something failed, as an entry keeps it.
pub(crate) fn kept_reason(reason: &str) -> String {
    let reason = clip_text(reason.trim(), LONGEST_REASON);
    if reason.is_empty() {
        "Unknown error.".to_owned()
    } else {
        reason
    }
}

/// Whether what the entry says under `key` was written so long ago, or never, that the same is to
/// be written again.
pub(crate) fn is_due_again(entry: &Entry, key: &str, now: DateTime<Utc>) -> bool {
    read_date(entry.get(key)).is_none_or(|at| now - at >= SAME_NEWS_AGAIN_AFTER)
}

/// A recipient a provider refused, or did not reach.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipientRefusal {
    pub recipient: String,
    /// The provider's words, or what they mean.
    pub reason: String,
    /// When it was, as an ISO date.
    pub at: String,
}

/// The recipients an entry keeps as refused, the newest first. A row that is not one is left out.
pub fn recipient_refusals(entry: &Map<String, Value>) -> Vec<RecipientRefusal> {
    let rows = entry.get(RECIPIENT_REFUSALS).and_then(Value::as_array);
    rows.into_iter()
        .flatten()
        .filter_map(|row| {
            let mut refusal = RecipientRefusal::deserialize(row).ok()?;
            refusal.recipient = kept_recipient(&refusal.recipient)?.to_owned();
            let is_one = !refusal.reason.trim().is_empty() && read_date(row.get("at")).is_some();
            is_one.then_some(refusal)
        })
        .take(MOST_REFUSALS)
        .collect()
}

/// The recipient as it is kept; none for one that is empty, or too long to be one.
pub(crate) fn kept_recipient(recipient: &str) -> Option<&str> {
    let recipient = recipient.trim();
    let is_one = !recipient.is_empty() && recipient.chars().count() <= LONGEST_RECIPIENT;
    is_one.then_some(recipient)
}

/// The digits of a number, however it is spaced and with or without its `+`; none for what is no
/// number.
pub(crate) fn digits_of_number(written: &str) -> Option<String> {
    let written = written.trim();
    let number = written.strip_prefix('+').unwrap_or(written);
    let is_between = |c: char| c.is_whitespace() || matches!(c, '(' | ')' | '.' | '-');
    let digits: String = number.chars().filter(|c| !is_between(*c)).collect();
    let is_number = !digits.is_empty() && digits.bytes().all(|digit| digit.is_ascii_digit());
    is_number.then_some(digits)
}

/// Whether two recipients are one: an address in whatever case, a number however it is written.
/// Meta and some carriers name a number without its `+`.
fn is_same_recipient(one: &str, other: &str) -> bool {
    let (one, other) = (one.trim(), other.trim());
    match (digits_of_number(one), digits_of_number(other)) {
        (Some(one), Some(other)) => one == other,
        _ => one.to_lowercase() == other.to_lowercase(),
    }
}

/// Whether the entry keeps `recipient` as refused.
pub(crate) fn is_kept_as_refused(entry: &Entry, recipient: Option<&str>) -> bool {
    recipient.and_then(kept_recipient).is_some_and(|recipient| {
        recipient_refusals(entry)
            .iter()
            .any(|kept| is_same_recipient(&kept.recipient, recipient))
    })
}

/// Takes `recipient` off the refused ones: a message went out to them, or reached them.
pub(crate) fn take_off_refusals(entry: &mut Entry, recipient: Option<&str>) {
    let mut kept = recipient_refusals(entry);
    if let Some(recipient) = recipient {
        kept.retain(|refusal| !is_same_recipient(&refusal.recipient, recipient));
    }
    keep_refusals(entry, &kept);
}

/// Keeps that `recipient` was refused, in front of the others (`withRecipientRefused`). Whether
/// the channel fails stays as it was: every other message still goes out.
pub(crate) fn keep_refusal(entry: &mut Entry, recipient: &str, reason: &str, now: DateTime<Utc>) {
    let Some(recipient) = kept_recipient(recipient) else {
        return;
    };
    let mut kept = recipient_refusals(entry);
    kept.retain(|refusal| !is_same_recipient(&refusal.recipient, recipient));
    let refusal = RecipientRefusal {
        recipient: recipient.to_owned(),
        reason: kept_reason(reason),
        at: iso(now),
    };
    kept.insert(0, refusal);
    kept.truncate(MOST_REFUSALS);
    keep_refusals(entry, &kept);
}

/// Whether it is news that `recipient` was refused (`shouldWriteRecipientRefused`): they are not
/// kept yet, the reason is a new one, or an hour has passed.
pub(crate) fn is_refusal_news(
    entry: &Entry,
    recipient: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> bool {
    let Some(recipient) = kept_recipient(recipient) else {
        return false;
    };
    let kept = recipient_refusals(entry)
        .into_iter()
        .find(|refusal| is_same_recipient(&refusal.recipient, recipient));
    kept.is_none_or(|kept| {
        let at = read_date(Some(&Value::String(kept.at)));
        kept.reason != kept_reason(reason) || at.is_none_or(|at| now - at >= SAME_NEWS_AGAIN_AFTER)
    })
}

fn keep_refusals(entry: &mut Entry, refusals: &[RecipientRefusal]) {
    if refusals.is_empty() {
        entry.remove(RECIPIENT_REFUSALS);
    } else {
        entry.insert(RECIPIENT_REFUSALS.to_owned(), json!(refusals));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REASON: &str = "550 5.1.1 No such user here";

    fn at(minutes: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_796_374_800 + minutes * 60, 0).unwrap_or_default()
    }

    fn refused(recipients: &[&str]) -> Entry {
        let mut entry = Entry::new();
        for (minutes, recipient) in (0..).zip(recipients) {
            keep_refusal(&mut entry, recipient, REASON, at(minutes));
        }
        entry
    }

    fn kept(entry: &Entry) -> Vec<String> {
        let kept = recipient_refusals(entry).into_iter();
        kept.map(|refusal| refusal.recipient).collect()
    }

    #[test]
    fn the_last_five_refused_recipients_are_kept_each_once_and_the_newest_first() {
        let mut entry = refused(&["a@x.test", "b@x.test", "c@x.test", "A@X.test "]);
        assert_eq!(kept(&entry), ["A@X.test", "c@x.test", "b@x.test"]);
        for more in ["d@x.test", "e@x.test", "f@x.test"] {
            keep_refusal(&mut entry, more, REASON, at(9));
        }
        assert_eq!(
            kept(&entry),
            ["f@x.test", "e@x.test", "d@x.test", "A@X.test", "c@x.test"]
        );
        // Nobody named, and what is too long to be an address: nothing to keep.
        let before = entry.clone();
        for nobody in ["", "  ", &"x".repeat(321)] {
            keep_refusal(&mut entry, nobody, REASON, at(10));
            assert!(!is_refusal_news(&entry, nobody, REASON, at(10)));
        }
        assert_eq!(entry, before);
    }

    #[test]
    fn a_refusal_is_news_once_an_hour_for_each_recipient_and_reason() {
        let entry = refused(&["gone@x.test"]);
        assert!(is_refusal_news(&Entry::new(), "gone@x.test", REASON, at(0)));
        assert!(is_refusal_news(&entry, "other@x.test", REASON, at(1)));
        assert!(!is_refusal_news(&entry, "GONE@x.test", REASON, at(59)));
        assert!(is_refusal_news(&entry, "gone@x.test", REASON, at(60)));
        assert!(is_refusal_news(
            &entry,
            "gone@x.test",
            "Mailbox full",
            at(1)
        ));
    }

    #[test]
    fn a_recipient_is_taken_off_by_what_reaches_them_and_by_nothing_else() {
        let mut entry = refused(&["gone@x.test", "+14155550123"]);
        take_off_refusals(&mut entry, None);
        take_off_refusals(&mut entry, Some("other@x.test"));
        assert_eq!(kept(&entry), ["+14155550123", "gone@x.test"]);
        assert!(is_kept_as_refused(&entry, Some("Gone@X.test")));
        take_off_refusals(&mut entry, Some("Gone@X.test"));
        // Meta names a number by its digits.
        for same in ["14155550123", "+1 (415) 555-0123"] {
            assert!(is_kept_as_refused(&entry, Some(same)), "{same}");
        }
        assert!(!is_kept_as_refused(&entry, Some("+14155550124")));
        assert!(!is_kept_as_refused(&entry, None));
        take_off_refusals(&mut entry, Some("14155550123"));
        assert_eq!(entry, Entry::new());
    }

    #[test]
    fn what_is_stored_and_is_no_refusal_is_left_out() {
        let stored = json!({ "recipientRefusals": [
            { "recipient": " kept@x.test ", "reason": REASON, "at": "2026-12-04T09:00:00.000Z" },
            { "recipient": "undated@x.test", "reason": REASON, "at": "yesterday" },
            { "recipient": "silent@x.test", "reason": " ", "at": "2026-12-04T09:00:00.000Z" },
            { "recipient": "", "reason": REASON, "at": "2026-12-04T09:00:00.000Z" },
            "not one",
        ]});
        let entry = stored.as_object().cloned().unwrap_or_default();
        assert_eq!(kept(&entry), ["kept@x.test"]);
        let no_list = json!({ "recipientRefusals": "none" });
        assert!(recipient_refusals(&no_list.as_object().cloned().unwrap_or_default()).is_empty());
    }

    #[test]
    fn a_reason_is_trimmed_cut_and_never_empty() {
        assert_eq!(kept_reason("  Mailbox full \n"), "Mailbox full");
        assert_eq!(kept_reason(" "), "Unknown error.");
        assert_eq!(kept_reason(&"x".repeat(900)).chars().count(), 500);
    }
}
