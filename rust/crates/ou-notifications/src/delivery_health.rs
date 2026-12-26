//! What carriers and push services say of the server's messages after they took them (Node's
//! `ServerDeliveryHealth`, #12936). A message that was taken has not arrived yet: Twilio takes
//! every SMS of a number the carriers then refuse, and Expo every push of an app whose credentials
//! Apple refuses. So this is kept apart from how the sends go:
//!
//! - Only a message that was delivered ends the failures before it, and only those of its way:
//!   from the same number, to the same kind of phone, and to the country whose carriers refused.
//! - What is one recipient's, a phone that is off, is kept with that recipient and says nothing
//!   of the channel.
//! - The others are kept as a streak, and only a pattern of them says that the channel fails
//!   ([`pattern_since`]).
//!
//! The streak names its recipients by a keyed hash: these failures are not theirs, and every admin
//! of the server reads them.

use std::collections::BTreeSet;

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::sending_entry::{
    digits_of_number, is_due_again, is_kept_as_refused, is_refusal_news, iso, keep_refusal,
    kept_reason, read_date, take_off_refusals, Entry,
};
use crate::sending_health::ServerSendingChannel;

/// How long a failure counts before a pattern has formed.
const COUNTS_FOR: TimeDelta = TimeDelta::hours(1);

/// How many failures of the sender's, or unclear ones, make a pattern.
const FAILURES_TO_FAIL: usize = 5;

/// To how many recipients unclear ones have to be.
const RECIPIENTS_TO_FAIL: usize = 3;

/// The most failures kept, the newest first.
const MOST_FAILURES: usize = 10;

/// The longest name of a way, and the longest key of a recipient.
const LONGEST_NAME: usize = 64;

const FAILURES: &str = "deliveryFailures";
const FAILING_SINCE: &str = "deliveryFailingSince";
const LAST_FAILURE: &str = "lastDeliveryFailure";
const LAST_FAILED_AT: &str = "lastDeliveryFailedAt";

/// Whose fault it is that a message a provider took did not arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeliveryFailureKind {
    /// One recipient's. Kept with that recipient, and never the channel's.
    Recipient,
    /// The account or its credentials are refused: one is enough.
    Account,
    /// The sending number's or the account's: five within the hour.
    Sender,
    /// The server's or the recipients': five within the hour, to three recipients.
    Unclear,
}

/// What was said of one message of the server's own after its provider took it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerDeliveryReport {
    pub(crate) channel: ServerSendingChannel,
    /// Why it did not arrive. None for one that was delivered.
    pub(crate) failure: Option<(DeliveryFailureKind, String)>,
    /// The way it went: the number it was sent from, or the kind of phone a push went to.
    pub(crate) path: Option<String>,
    /// The calling code of the number it was for. With a failure only when it is one of the
    /// carriers there.
    pub(crate) destination: Option<String>,
    pub(crate) recipient: Option<String>,
    pub(crate) at: DateTime<Utc>,
}

impl ServerDeliveryReport {
    /// A message of `channel` arrived.
    pub(crate) fn delivered(channel: ServerSendingChannel) -> Self {
        Self {
            channel,
            failure: None,
            path: None,
            destination: None,
            recipient: None,
            at: Utc::now(),
        }
    }

    /// A message of `channel` did not arrive, for `reason`.
    pub(crate) fn not_delivered(
        channel: ServerSendingChannel,
        kind: DeliveryFailureKind,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            failure: Some((kind, reason.into())),
            ..Self::delivered(channel)
        }
    }
}

/// One message that did not arrive, as the streak keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Failure {
    at: DateTime<Utc>,
    kind: DeliveryFailureKind,
    path: Option<String>,
    destination: Option<String>,
    recipient_key: Option<String>,
}

impl Failure {
    /// The stored `row`: none when it is not one. A field that is not one is left out.
    fn read(row: &Value) -> Option<Self> {
        let text = |key: &str| row.get(key).and_then(Value::as_str);
        let kind = DeliveryFailureKind::deserialize(row.get("kind")?).ok()?;
        Some(Self {
            at: read_date(row.get("at"))?,
            kind: Some(kind).filter(|kind| *kind != DeliveryFailureKind::Recipient)?,
            path: kept_name(text("path")),
            destination: kept_calling_code(text("destination")),
            recipient_key: kept_name(text("recipientKey")),
        })
    }

    fn row(&self) -> Value {
        let mut row = Entry::new();
        row.insert("at".to_owned(), Value::String(iso(self.at)));
        row.insert("kind".to_owned(), json!(self.kind));
        for (key, value) in [
            ("path", &self.path),
            ("destination", &self.destination),
            ("recipientKey", &self.recipient_key),
        ] {
            if let Some(value) = value {
                row.insert(key.to_owned(), Value::String(value.clone()));
            }
        }
        Value::Object(row)
    }
}

/// A short name as it is kept; none for one that is empty or too long.
fn kept_name(name: Option<&str>) -> Option<String> {
    let name = name?.trim();
    let is_one = !name.is_empty() && name.chars().count() <= LONGEST_NAME;
    is_one.then(|| name.to_owned())
}

/// A calling code (`+1`, `+44`, `+353`); none for anything else, so that no number is ever kept.
fn kept_calling_code(code: Option<&str>) -> Option<String> {
    let code = code?.trim();
    let digits = code.strip_prefix('+')?;
    let is_one = (1..=3).contains(&digits.len())
        && !digits.starts_with('0')
        && digits.bytes().all(|digit| digit.is_ascii_digit());
    is_one.then(|| code.to_owned())
}

/// The calling codes of two digits. North America's and Russia's have one, all others three.
const TWO_DIGIT_CALLING_CODES: &str = "20 27 30 31 32 33 34 36 39 40 41 43 44 45 46 47 48 49 51 \
     52 53 54 55 56 57 58 60 61 62 63 64 65 66 81 82 84 86 90 91 92 93 94 95 98";

/// The calling code of an international number (`Phone.getCallingCode`): `+1` for the US and
/// Canada alike, as a number does not say which of them it is in.
pub(crate) fn calling_code(number: &str) -> Option<String> {
    let digits = digits_of_number(number.trim().strip_prefix('+')?)?;
    if !(7..=15).contains(&digits.len()) || digits.starts_with('0') {
        return None;
    }
    let mut of_two_digits = TWO_DIGIT_CALLING_CODES.split_whitespace();
    let length = if digits.starts_with(['1', '7']) {
        1
    } else if of_two_digits.any(|code| digits.starts_with(code)) {
        2
    } else {
        3
    };
    digits.get(..length).map(|code| format!("+{code}"))
}

/// The failures the entry keeps, the newest first.
fn failures(entry: &Entry) -> Vec<Failure> {
    let rows = entry.get(FAILURES).and_then(Value::as_array);
    rows.into_iter()
        .flatten()
        .filter_map(Failure::read)
        .take(MOST_FAILURES)
        .collect()
}

fn keep_failures(entry: &mut Entry, failures: &[Failure]) {
    if failures.is_empty() {
        entry.remove(FAILURES);
    } else {
        let rows = failures.iter().map(Failure::row).collect();
        entry.insert(FAILURES.to_owned(), Value::Array(rows));
    }
}

/// Whether the messages of the channel fail to arrive.
fn is_failing(entry: &Entry) -> bool {
    read_date(entry.get(FAILING_SINCE)).is_some()
}

/// Since when `failures` say that the channel fails, which is since the oldest of them: one of the
/// account's, five of the sender's, or five unclear ones, the sender's counted with them, to three
/// recipients at least. None while they do not say so.
fn pattern_since(failures: &[Failure]) -> Option<DateTime<Utc>> {
    let of = |kinds: &[DeliveryFailureKind]| -> Vec<&Failure> {
        let is_one = |failure: &&Failure| kinds.contains(&failure.kind);
        failures.iter().filter(is_one).collect()
    };
    let oldest = |of_them: &[&Failure]| of_them.iter().map(|failure| failure.at).min();
    let accounts = of(&[DeliveryFailureKind::Account]);
    if !accounts.is_empty() {
        return oldest(&accounts);
    }
    let senders = of(&[DeliveryFailureKind::Sender]);
    if senders.len() >= FAILURES_TO_FAIL {
        return oldest(&senders);
    }
    let counted = of(&[DeliveryFailureKind::Sender, DeliveryFailureKind::Unclear]);
    let recipients = counted.iter().filter_map(|of| of.recipient_key.as_deref());
    let recipients = recipients.collect::<BTreeSet<&str>>().len();
    let is_pattern = counted.len() >= FAILURES_TO_FAIL && recipients >= RECIPIENTS_TO_FAIL;
    is_pattern.then(|| oldest(&counted)).flatten()
}

/// The failures that a delivered message leaves: those of other ways, and those of the carriers of
/// another country. One without a way speaks for all of them.
fn left_after(entry: &Entry, report: &ServerDeliveryReport) -> Vec<Failure> {
    let Some(path) = kept_name(report.path.as_deref()) else {
        return Vec::new();
    };
    let destination = kept_calling_code(report.destination.as_deref());
    let mut left = failures(entry);
    left.retain(|failure| {
        let is_of_another_way = failure.path.as_ref().is_some_and(|kept| *kept != path);
        is_of_another_way || (failure.destination.is_some() && failure.destination != destination)
    });
    left
}

/// Whether a report changes what the entry says. One of a delivered message does only when it ends
/// something, so a server whose messages arrive writes nothing for them. Every failure counts until
/// the channel fails, and after that the first of a way or of a country, a new reason, and the same
/// again an hour later.
pub(crate) fn is_news(entry: &Entry, report: &ServerDeliveryReport) -> bool {
    let recipient = report.recipient.as_deref();
    let Some((kind, reason)) = &report.failure else {
        let left = left_after(entry, report);
        return left.len() != failures(entry).len()
            || (is_failing(entry) && pattern_since(&left).is_none())
            || is_kept_as_refused(entry, recipient);
    };
    if *kind == DeliveryFailureKind::Recipient {
        return recipient.is_some_and(|who| is_refusal_news(entry, who, reason, report.at));
    }
    if !is_failing(entry) || is_due_again(entry, LAST_FAILED_AT, report.at) {
        return true;
    }
    let path = kept_name(report.path.as_deref());
    let destination = kept_calling_code(report.destination.as_deref());
    let is_known_way = (path.is_none() && destination.is_none())
        || failures(entry).iter().any(|kept| {
            (path.is_none() || kept.path == path)
                && (destination.is_none() || kept.destination == destination)
        });
    !is_known_way
        || entry.get(LAST_FAILURE).and_then(Value::as_str) != Some(kept_reason(reason).as_str())
}

/// The entry after a report. `recipient_key` stands in the streak for whom the message was for.
pub(crate) fn with_report(
    entry: &Entry,
    report: &ServerDeliveryReport,
    recipient_key: Option<&str>,
) -> Entry {
    let mut next = entry.clone();
    let recipient = report.recipient.as_deref();
    match &report.failure {
        None => {
            let left = left_after(entry, report);
            keep_failures(&mut next, &left);
            if is_failing(entry) && pattern_since(&left).is_none() {
                for key in [FAILING_SINCE, LAST_FAILURE, LAST_FAILED_AT] {
                    next.remove(key);
                }
            }
            if is_kept_as_refused(entry, recipient) {
                take_off_refusals(&mut next, recipient);
            }
        }
        Some((DeliveryFailureKind::Recipient, reason)) => {
            if let Some(recipient) = recipient {
                keep_refusal(&mut next, recipient, reason, report.at);
            }
        }
        Some((kind, reason)) => {
            let mut streak = failures(entry);
            if !is_failing(entry) {
                streak.retain(|failure| report.at - failure.at < COUNTS_FOR);
            }
            let failure = Failure {
                at: report.at,
                kind: *kind,
                path: kept_name(report.path.as_deref()),
                destination: kept_calling_code(report.destination.as_deref()),
                recipient_key: kept_name(recipient_key),
            };
            streak.insert(0, failure);
            streak.truncate(MOST_FAILURES);
            keep_failures(&mut next, &streak);
            let mut keep = |key: &str, text: String| {
                next.insert(key.to_owned(), Value::String(text));
            };
            keep(LAST_FAILED_AT, iso(report.at));
            keep(LAST_FAILURE, kept_reason(reason));
            if !is_failing(entry) {
                if let Some(since) = pattern_since(&streak) {
                    keep(FAILING_SINCE, iso(since));
                }
            }
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use super::DeliveryFailureKind::{Account, Recipient, Sender, Unclear};
    use super::*;
    use crate::sending_entry::recipient_refusals;

    const A2P: &str = "Twilio error 30034: The sending number is not registered for A2P 10DLC, which US carriers require.";
    const FILTERED: &str = "Twilio error 30007: Twilio or the carrier filtered the SMS as spam.";
    const US_NUMBER: &str = "+14155550100";
    const UK_NUMBER: &str = "+447700900100";
    const US: &str = "+1";
    const UK: &str = "+44";

    fn at(minutes: i64) -> DateTime<Utc> {
        // 4 December 2026, 9:00 UTC.
        DateTime::from_timestamp(1_796_374_800 + minutes * 60, 0).unwrap_or_default()
    }

    /// A channel whose sends go out: Twilio takes every SMS.
    fn working() -> Entry {
        let entry = json!({ "lastSucceededAt": iso(at(0)), "status": "working" });
        entry.as_object().cloned().unwrap_or_default()
    }

    fn refused(kind: DeliveryFailureKind, reason: &str, minutes: i64) -> ServerDeliveryReport {
        ServerDeliveryReport {
            path: Some(US_NUMBER.to_owned()),
            at: at(minutes),
            ..ServerDeliveryReport::not_delivered(ServerSendingChannel::Sms, kind, reason)
        }
    }

    fn refused_in(country: &str, minutes: i64) -> ServerDeliveryReport {
        ServerDeliveryReport {
            destination: Some(country.to_owned()),
            ..refused(Sender, A2P, minutes)
        }
    }

    fn delivered(path: Option<&str>, country: Option<&str>) -> ServerDeliveryReport {
        ServerDeliveryReport {
            path: path.map(str::to_owned),
            destination: country.map(str::to_owned),
            ..ServerDeliveryReport::delivered(ServerSendingChannel::Sms)
        }
    }

    /// Five of them a minute apart from the first minute on, each to another person.
    fn five(report: impl Fn(i64) -> ServerDeliveryReport) -> Entry {
        (0..5).fold(working(), |entry, i| {
            with_report(&entry, &report(1 + i), Some(&format!("key-{i}")))
        })
    }

    fn five_refused() -> Entry {
        five(|minutes| refused(Sender, A2P, minutes))
    }

    fn since(entry: &Entry) -> Option<&str> {
        entry.get(FAILING_SINCE).and_then(Value::as_str)
    }

    #[test]
    fn five_sms_refused_for_their_number_within_the_hour_fail_since_the_first() {
        let mut entry = working();
        for minutes in 1..5 {
            entry = with_report(&entry, &refused(Sender, A2P, minutes), Some("key-1"));
            assert_eq!(since(&entry), None);
        }
        entry = with_report(&entry, &refused(Sender, A2P, 5), Some("key-1"));
        assert_eq!(since(&entry), Some("2026-12-04T09:01:00.000Z"));
        assert_eq!(entry[LAST_FAILURE], A2P);
        assert_eq!(entry[LAST_FAILED_AT], "2026-12-04T09:05:00.000Z");
        assert_eq!(entry["lastSucceededAt"], "2026-12-04T09:00:00.000Z");

        let spread = (0..5).fold(working(), |entry, i| {
            with_report(&entry, &refused(Sender, A2P, i * 20), Some("key-1"))
        });
        assert_eq!(since(&spread), None);
    }

    #[test]
    fn unclear_failures_count_when_they_are_to_three_people() {
        let to = |people: i64| {
            (0..5).fold(working(), |entry, i| {
                let key = format!("key-{}", i % people);
                with_report(&entry, &refused(Unclear, FILTERED, i), Some(&key))
            })
        };
        assert_eq!(since(&to(1)), None);
        assert_eq!(since(&to(2)), None);
        assert_eq!(since(&to(3)), Some("2026-12-04T09:00:00.000Z"));
        // Four of the sender's do not make a pattern of their own, and count with an unclear one.
        let mixed = (0..5).fold(working(), |entry, i| {
            let kind = if i == 0 { Unclear } else { Sender };
            with_report(&entry, &refused(kind, A2P, i), Some(&format!("key-{i}")))
        });
        assert_eq!(since(&mixed), Some("2026-12-04T09:00:00.000Z"));
    }

    #[test]
    fn credentials_that_are_refused_once_are_enough() {
        let push = ServerDeliveryReport {
            path: Some("ios".to_owned()),
            ..refused(Account, "Push credentials refused (InvalidCredentials).", 3)
        };
        let entry = with_report(&working(), &push, None);
        assert_eq!(since(&entry), Some("2026-12-04T09:03:00.000Z"));
        // Neither a push that is delivered to the other kind of phone ends it.
        assert!(!is_news(&entry, &delivered(Some("android"), None)));
        let reached = delivered(Some("ios"), None);
        assert!(is_news(&entry, &reached));
        assert_eq!(with_report(&entry, &reached, None), working());
    }

    #[test]
    fn the_ten_newest_failures_are_kept() {
        let entry = (0..15).fold(working(), |entry, minutes| {
            with_report(&entry, &refused(Sender, A2P, minutes), None)
        });
        let kept = failures(&entry);
        assert_eq!(kept.len(), 10);
        assert_eq!(kept[0].at, at(14));
        assert_eq!(since(&entry), Some("2026-12-04T09:00:00.000Z"));
    }

    #[test]
    fn only_a_message_delivered_on_the_same_way_ends_the_failures() {
        let failing = five_refused();
        let from_the_other = delivered(Some(UK_NUMBER), None);
        assert!(!is_news(&failing, &from_the_other));
        assert_eq!(with_report(&failing, &from_the_other, None), failing);

        for ends in [delivered(Some(US_NUMBER), None), delivered(None, None)] {
            assert!(is_news(&failing, &ends));
            assert_eq!(with_report(&failing, &ends, None), working());
        }

        // One that arrives before there is a pattern takes the failures before it off.
        let four = (0..4).fold(working(), |entry, minutes| {
            with_report(&entry, &refused(Sender, A2P, minutes), None)
        });
        let arrived = with_report(&four, &delivered(Some(US_NUMBER), None), None);
        let one_more = with_report(&arrived, &refused(Sender, A2P, 10), None);
        assert_eq!(since(&one_more), None);
        assert_eq!(failures(&one_more).len(), 1);
    }

    #[test]
    fn a_server_whose_messages_arrive_writes_nothing() {
        let arrived = ServerDeliveryReport {
            recipient: Some("+15555550123".to_owned()),
            ..delivered(Some(US_NUMBER), Some(US))
        };
        assert!(!is_news(&working(), &arrived));
        assert!(!is_news(&Entry::new(), &arrived));
    }

    #[test]
    fn a_phone_that_is_off_is_kept_with_its_number_until_a_message_reaches_it() {
        const OFF: &str = "Twilio error 30003: The phone is off or out of reach.";
        let off = ServerDeliveryReport {
            recipient: Some("+15555550123".to_owned()),
            ..refused(Recipient, OFF, 1)
        };
        assert!(is_news(&working(), &off));
        let entry = with_report(&working(), &off, Some("key-1"));
        assert!(!is_news(&entry, &off));
        assert_eq!(since(&entry), None);
        assert!(entry.get(FAILURES).is_none());
        let kept = recipient_refusals(&entry);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].recipient, "+15555550123");
        assert_eq!(kept[0].reason, OFF);
        assert_eq!(kept[0].at, "2026-12-04T09:01:00.000Z");
        // Nobody named: nothing to keep.
        let nobody = refused(Recipient, OFF, 1);
        assert!(!is_news(&working(), &nobody));
        assert_eq!(with_report(&working(), &nobody, None), working());

        let arrived = ServerDeliveryReport {
            recipient: Some("+15555550123".to_owned()),
            ..delivered(None, None)
        };
        assert!(is_news(&entry, &arrived));
        assert_eq!(with_report(&entry, &arrived, None), working());
    }

    #[test]
    fn once_the_channel_fails_only_what_is_new_is_written_again() {
        let failing = five_refused();
        let same = |minutes| refused(Sender, A2P, minutes);
        assert!(is_news(&working(), &same(1)));
        assert!(!is_news(&failing, &same(10)));
        assert!(is_news(&failing, &same(66)));
        assert!(is_news(&failing, &refused(Sender, FILTERED, 10)));
        let from_the_other = ServerDeliveryReport {
            path: Some(UK_NUMBER.to_owned()),
            ..same(10)
        };
        assert!(is_news(&failing, &from_the_other));

        let failing = five(|minutes| refused_in(US, minutes));
        assert!(!is_news(&failing, &refused_in(US, 10)));
        assert!(is_news(&failing, &refused_in(UK, 10)));
        // It fails since the first, whatever comes after it.
        let later = with_report(&failing, &refused_in(UK, 40), None);
        assert_eq!(since(&later), since(&failing));
        assert_eq!(failures(&later).len(), 6);
    }

    #[test]
    fn what_the_carriers_of_a_country_refuse_ends_with_a_message_delivered_there() {
        let failing = five(|minutes| refused_in(US, minutes));
        assert_eq!(since(&failing), Some("2026-12-04T09:01:00.000Z"));
        let abroad = delivered(Some(US_NUMBER), Some(UK));
        assert!(!is_news(&failing, &abroad));
        assert_eq!(with_report(&failing, &abroad, None), failing);
        let there = delivered(Some(US_NUMBER), Some(US));
        assert!(is_news(&failing, &there));
        assert_eq!(with_report(&failing, &there, None), working());

        // Nor do messages that arrive abroad between them keep the fifth from making a pattern.
        let between = (0..5).fold(working(), |entry, i| {
            let entry = with_report(&entry, &refused_in(US, 1 + 2 * i), None);
            with_report(&entry, &abroad, None)
        });
        assert_eq!(since(&between), Some("2026-12-04T09:01:00.000Z"));
    }

    #[test]
    fn what_is_wrong_with_the_number_itself_ends_with_a_message_delivered_anywhere() {
        const OVERFLOW: &str = "Twilio error 30001: The SMS queue overflowed.";
        let failing = five(|minutes| refused(Sender, OVERFLOW, minutes));
        assert!(since(&failing).is_some());
        let abroad = delivered(Some(US_NUMBER), Some(UK));
        assert_eq!(with_report(&failing, &abroad, None), working());
    }

    #[test]
    fn a_channel_that_the_release_before_left_undelivered_works_again_with_a_delivered_message() {
        // As `GlobalConfig.serverSendingHealth.sms` was written by the Node server.
        let left = json!({
            "lastSucceededAt": "2026-12-04T09:00:00.000Z",
            "lastFailedAt": null,
            "failingSince": null,
            "lastFailure": null,
            "settingsFingerprint": "5f0c",
            "deliveryFailures": [
                { "at": "2026-12-04T09:05:00.000Z", "kind": "sender", "path": US_NUMBER, "destination": "+1", "recipientKey": "0011223344556677" },
                { "at": "2026-12-04T09:04:00.000Z", "kind": "sender", "path": US_NUMBER, "destination": "+1", "recipientKey": "8899aabbccddeeff" },
                { "at": "not a date", "kind": "sender" },
                { "at": "2026-12-04T09:03:30.000Z", "kind": "recipient" },
                { "at": "2026-12-04T09:03:00.000Z", "kind": "sender", "path": US_NUMBER, "destination": "+14155550123" },
                { "at": "2026-12-04T09:02:00.000Z", "kind": "sender", "path": US_NUMBER },
                { "at": "2026-12-04T09:01:00.000Z", "kind": "sender" },
            ],
            "deliveryFailingSince": "2026-12-04T09:01:00.000Z",
            "lastDeliveryFailure": A2P,
            "lastDeliveryFailedAt": "2026-12-04T09:05:00.000Z",
        });
        let entry = left.as_object().cloned().unwrap_or_default();
        let kept = failures(&entry);
        assert_eq!(kept.len(), 5);
        assert_eq!(kept[0].destination.as_deref(), Some("+1"));
        // Never anything but a calling code.
        assert_eq!(kept[2].destination, None);

        let arrived = delivered(Some(US_NUMBER), Some(US));
        assert!(is_news(&entry, &arrived));
        let next = with_report(&entry, &arrived, None);
        for key in [FAILURES, FAILING_SINCE, LAST_FAILURE, LAST_FAILED_AT] {
            assert!(next.get(key).is_none(), "{key}");
        }
        assert_eq!(next["settingsFingerprint"], "5f0c");
        assert_eq!(next["lastSucceededAt"], "2026-12-04T09:00:00.000Z");
    }

    #[test]
    fn the_calling_code_is_read_of_an_international_number() {
        for (number, code) in [
            ("+14155550123", Some("+1")),
            (" +1 (415) 555-0123 ", Some("+1")),
            ("+79161234567", Some("+7")),
            ("+447700900100", Some("+44")),
            ("+44 7700.900.100", Some("+44")),
            ("+989123456789", Some("+98")),
            ("+353861234567", Some("+353")),
            ("+8801712345678", Some("+880")),
            ("+1 415 abc 0100", None),
            ("14155550123", None),
            ("+0155550123", None),
            ("+123456", None),
            ("+1234567890123456", None),
            ("OneUptime", None),
            ("", None),
        ] {
            assert_eq!(calling_code(number).as_deref(), code, "{number}");
        }
    }
}
