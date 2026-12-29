//! What a destination's SIEM did not take, kept with the destination's last result and said on it.
//!
//! An event the SIEM refused waits here and is sent again: after five minutes, then less and less
//! often, up to once an hour, for a week, as somebody may put the SIEM's mapping right meanwhile.
//! A SIEM that refused several in a row, and has taken none after them, refuses every event: the
//! destination is failing, and once many were refused in a row the rest keep their place. An event
//! refused for a week is left out, and so is one that as many wait beside as are kept. What arrived
//! more than a day before it could be sent is skipped, and so is what arrived more than a day after
//! it happened. All of it is said on the destination for a week, whatever the runs after it do.

use super::send::describe_text;
use chrono::{DateTime, TimeDelta, Utc};
use ou_security::siem_events::SecurityEventRecord;
use ou_wire::storable_text;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// How many events in a row a SIEM refuses before those after them keep their place.
pub(super) const MOST_IN_A_ROW: usize = 50;
/// How many it refuses in a row before it is said to refuse every event: fewer may be refused for
/// what they are, where hardly any arrive.
const FEWEST_IN_A_ROW: usize = 5;
/// The most events that wait of a destination whose SIEM takes others.
const MOST_WAITING: usize = 200;
/// How many of them are kept with their name and the SIEM's reason.
const NAMED: usize = 10;
/// How long an event is sent again, and how long it is said that events were not sent.
const A_WEEK: TimeDelta = TimeDelta::days(7);
const SHORTEST_WAIT: TimeDelta = TimeDelta::minutes(5);
const LONGEST_WAIT: TimeDelta = TimeDelta::hours(1);
const MAX_NAME_LENGTH: usize = 120;
const MAX_REASON_LENGTH: usize = 500;

/// An event a SIEM refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Refused {
    /// Its row.
    pub(super) id: String,
    /// When it happened, by which its row is found.
    pub(super) happened_at: DateTime<Utc>,
    /// When it arrived.
    arrived_at: DateTime<Utc>,
    /// When it was refused first.
    refused_at: DateTime<Utc>,
    /// When it is sent again.
    again_at: DateTime<Utc>,
    /// Whether the SIEM took another event after it.
    #[serde(default)]
    took_others: bool,
    /// What it says of itself.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
    /// Why it was refused, the last time.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    reason: String,
}

impl Refused {
    fn new(record: &SecurityEventRecord, reason: &str, now: DateTime<Utc>) -> Self {
        Self {
            id: record.id.clone(),
            happened_at: record.time,
            arrived_at: record.created_at.unwrap_or(now),
            refused_at: now,
            again_at: now + SHORTEST_WAIT,
            took_others: false,
            name: name_of(record),
            reason: cut(&storable_text(reason), MAX_REASON_LENGTH),
        }
    }

    /// Waits as long as it has been refused for already, within the limits.
    fn wait(&mut self, now: DateTime<Utc>) {
        self.again_at = now + (now - self.refused_at).clamp(SHORTEST_WAIT, LONGEST_WAIT);
    }

    /// Which event it is, and why it was refused.
    fn words(&self) -> String {
        let name = if self.name.is_empty() {
            "an event".to_string()
        } else {
            format!("\"{}\"", self.name)
        };
        let arrived = moment(self.arrived_at);
        if self.reason.is_empty() {
            format!("{name}, which arrived at {arrived}.")
        } else {
            format!("{name}, which arrived at {arrived}: {}", self.reason)
        }
    }
}

/// Events that were never taken.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NeverTaken {
    count: u64,
    /// When the first of them arrived, and the last.
    arrived_from: DateTime<Utc>,
    arrived_to: DateTime<Utc>,
    /// When the last of them was given up.
    last_at: DateTime<Utc>,
    /// The first of them, where the SIEM refused it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first: Option<Refused>,
}

impl NeverTaken {
    /// One more time in which `count` events arrived that were never taken.
    fn add(
        kept: &mut Option<Self>,
        count: u64,
        arrived: (DateTime<Utc>, DateTime<Utc>),
        now: DateTime<Utc>,
    ) -> &mut Self {
        let all = kept.get_or_insert(Self {
            count: 0,
            arrived_from: arrived.0,
            arrived_to: arrived.1,
            last_at: now,
            first: None,
        });
        all.count += count;
        all.arrived_from = all.arrived_from.min(arrived.0);
        all.arrived_to = all.arrived_to.max(arrived.1);
        all.last_at = now;
        all
    }
}

/// What a destination's SIEM did not take.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct NotSent {
    /// The events that are sent again, in the order they were refused.
    waiting: Vec<Refused>,
    /// Those that no longer are.
    left_out: Option<NeverTaken>,
    /// What arrived more than a day before it could be sent.
    skipped: Option<NeverTaken>,
    /// What arrived more than a day after it happened.
    #[serde(skip_serializing_if = "Option::is_none")]
    came_late: Option<NeverTaken>,
    /// What was stored after the destination had to go on without it: nobody counts it.
    #[serde(skip_serializing_if = "Option::is_none")]
    stored_too_late: Option<NeverTaken>,
}

impl NotSent {
    /// What the result of the run before kept.
    pub(super) fn read(previous: &Map<String, Value>) -> Self {
        serde_json::from_value(Value::Object(previous.clone())).unwrap_or_default()
    }

    /// Keeps it in the result of a run, with how many events it is about.
    pub(super) fn write(&self, result: &mut Map<String, Value>) {
        let mut kept = self.clone();
        for event in kept.waiting.iter_mut().skip(NAMED) {
            event.name.clear();
            event.reason.clear();
        }
        if let Ok(Value::Object(kept)) = serde_json::to_value(&kept) {
            result.extend(kept);
        }
        result.insert("notSent".to_string(), json!(self.count()));
    }

    fn count(&self) -> u64 {
        let never = |events: &Option<NeverTaken>| events.as_ref().map_or(0, |all| all.count);
        let left_out = never(&self.left_out);
        self.waiting.len() as u64 + left_out + never(&self.skipped) + never(&self.came_late)
    }

    /// The events whose time to be sent again has come, the one it came for first at the front.
    pub(super) fn due(&self, now: DateTime<Utc>) -> Vec<Refused> {
        let due = self.waiting.iter().filter(|event| event.again_at <= now);
        let mut due: Vec<Refused> = due.cloned().collect();
        due.sort_by_key(|event| event.again_at);
        due
    }

    /// The events refused since the SIEM took one.
    fn row(&self) -> impl Iterator<Item = &Refused> {
        self.waiting.iter().filter(|event| !event.took_others)
    }

    /// How many events the SIEM refused since it took one.
    pub(super) fn in_a_row(&self) -> usize {
        self.row().count()
    }

    /// The SIEM refused an event, and has taken none since: it waits. False when the SIEM refuses
    /// every event, and this one keeps its place among those that were not sent yet.
    pub(super) fn refused(
        &mut self,
        record: &SecurityEventRecord,
        reason: &str,
        now: DateTime<Utc>,
    ) -> bool {
        let waits = self.in_a_row() < MOST_IN_A_ROW;
        if waits {
            self.waiting.push(Refused::new(record, reason, now));
        }
        waits
    }

    /// The SIEM refused an event and took one after it: the event waits.
    pub(super) fn refused_alone(
        &mut self,
        record: &SecurityEventRecord,
        reason: &str,
        now: DateTime<Utc>,
    ) {
        let mut event = Refused::new(record, reason, now);
        event.took_others = true;
        self.waiting.push(event);
        self.leave_out_the_rest(now);
    }

    /// The SIEM took an event: each that it refused before, it refused for itself. They are sent
    /// again at once when it had refused every event until now.
    pub(super) fn took_one(&mut self, now: DateTime<Utc>) {
        let refused_every_event = self.in_a_row() >= MOST_IN_A_ROW;
        for event in &mut self.waiting {
            event.took_others = true;
            if refused_every_event {
                event.again_at = now;
            }
        }
        self.leave_out_the_rest(now);
    }

    /// Where more wait than are kept, the last ones refused are left out, but for those whose time
    /// to be sent again has come.
    fn leave_out_the_rest(&mut self, now: DateTime<Utc>) {
        let mut rest = Vec::new();
        for at in (0..self.waiting.len()).rev() {
            if self.waiting.len() <= MOST_WAITING {
                break;
            }
            if self.waiting[at].again_at > now {
                rest.push(self.waiting.remove(at));
            }
        }
        for event in rest.into_iter().rev() {
            self.leave_out(event, now);
        }
    }

    /// A waiting event was refused again.
    pub(super) fn refused_again(
        &mut self,
        record: &SecurityEventRecord,
        reason: &str,
        now: DateTime<Utc>,
    ) {
        let waiting = &mut self.waiting;
        let Some(at) = waiting.iter().position(|event| event.id == record.id) else {
            return;
        };
        waiting[at].name = name_of(record);
        waiting[at].reason = cut(&storable_text(reason), MAX_REASON_LENGTH);
        if now - waiting[at].refused_at >= A_WEEK {
            let event = waiting.remove(at);
            self.leave_out(event, now);
        } else {
            waiting[at].wait(now);
        }
    }

    /// A waiting event is not sent again: it was taken, or the destination is no longer sent
    /// events of its kind.
    pub(super) fn settled(&mut self, id: &str) {
        self.waiting.retain(|event| event.id != id);
    }

    /// OneUptime no longer holds a waiting event.
    pub(super) fn gone(&mut self, id: &str, now: DateTime<Utc>) {
        if let Some(at) = self.waiting.iter().position(|event| event.id == id) {
            let event = self.waiting.remove(at);
            self.leave_out(event, now);
        }
    }

    fn leave_out(&mut self, event: Refused, now: DateTime<Utc>) {
        let arrived = (event.arrived_at, event.arrived_at);
        let all = NeverTaken::add(&mut self.left_out, 1, arrived, now);
        all.first.get_or_insert(event);
    }

    /// `count` events that arrived between two times were not sent within a day.
    pub(super) fn skipped(
        &mut self,
        count: u64,
        arrived: (DateTime<Utc>, DateTime<Utc>),
        now: DateTime<Utc>,
    ) {
        if count > 0 {
            NeverTaken::add(&mut self.skipped, count, arrived, now);
        }
    }

    /// `count` events that arrived between two times had happened more than a day before.
    pub(super) fn came_late(
        &mut self,
        count: u64,
        arrived: (DateTime<Utc>, DateTime<Utc>),
        now: DateTime<Utc>,
    ) {
        NeverTaken::add(&mut self.came_late, count, arrived, now);
    }

    /// Events that arrived between two times were not stored when the destination went on.
    pub(super) fn stored_too_late(
        &mut self,
        arrived: (DateTime<Utc>, DateTime<Utc>),
        now: DateTime<Utc>,
    ) {
        NeverTaken::add(&mut self.stored_too_late, 0, arrived, now);
    }

    /// A run is over: no more wait than are kept, and what was given up a week ago has been said
    /// for long enough.
    pub(super) fn tidy(&mut self, now: DateTime<Utc>) {
        self.leave_out_the_rest(now);
        for never in [
            &mut self.left_out,
            &mut self.skipped,
            &mut self.came_late,
            &mut self.stored_too_late,
        ] {
            if never.as_ref().is_some_and(|all| now - all.last_at > A_WEEK) {
                *never = None;
            }
        }
    }

    /// That the SIEM refuses every event, when it does: why the destination is failing.
    pub(super) fn refuses_every_event(&self, siem: &str) -> Option<String> {
        if self.in_a_row() < FEWEST_IN_A_ROW {
            return None;
        }
        let first = self.row().next()?;
        let since = moment(first.refused_at);
        let first = first.words();
        Some(format!("{siem} has refused every event since {since}. OneUptime keeps its place and sends them again. The first is {first}"))
    }

    /// What was not sent, but for the events of a SIEM that refuses every one, as **View Error**
    /// says it: empty when nothing was.
    pub(super) fn words(&self, siem: &str) -> String {
        let mut said = Vec::new();
        let is_short_row = self.in_a_row() < FEWEST_IN_A_ROW;
        let refused = || {
            let waiting = self.waiting.iter();
            waiting.filter(move |event| event.took_others || is_short_row)
        };
        if let Some(first) = refused().next() {
            let (refused_at, first) = (moment(first.refused_at), first.words());
            let took_others = refused().any(|event| event.took_others);
            said.push(match (refused().count(), took_others) {
                (1, true) => format!("{siem} refused 1 event at {refused_at} and took others. OneUptime sends it again, for up to 7 days. It is {first}"),
                (1, false) => format!("{siem} refused 1 event at {refused_at}. OneUptime sends it again, for up to 7 days. It is {first}"),
                (count, true) => format!("{siem} refused {count} events, the first at {refused_at}, and took others. OneUptime sends them again, for up to 7 days. The first is {first}"),
                (count, false) => format!("{siem} refused {count} events, the first at {refused_at}. OneUptime sends them again, for up to 7 days. The first is {first}"),
            });
        }
        if let Some(all) = &self.left_out {
            let last_at = moment(all.last_at);
            let first = all.first.as_ref().map(Refused::words).unwrap_or_default();
            said.push(match all.count {
                1 => format!("1 event that {siem} refused was left out at {last_at}. It is {first}"),
                count => format!("{count} events that {siem} refused were left out, the last at {last_at}. The first is {first}"),
            });
        }
        if let Some(all) = &self.skipped {
            let (from, to) = (moment(all.arrived_from), moment(all.arrived_to));
            let events = if all.count == 1 { "event" } else { "events" };
            let count = all.count;
            said.push(format!("Not sent: {count} {events} that arrived from {from} to {to}. OneUptime sends what arrived within the last day."));
        }
        if let Some(all) = &self.came_late {
            let (from, to) = (moment(all.arrived_from), moment(all.arrived_to));
            said.push(match all.count {
                1 => format!("Not sent: 1 event that arrived at {to}, more than a day after it happened."),
                count => format!("Not sent: {count} events that arrived from {from} to {to}, more than a day after they happened."),
            });
        }
        if let Some(all) = &self.stored_too_late {
            let (from, to) = (moment(all.arrived_from), moment(all.arrived_to));
            said.push(format!("Not sent: events that arrived from {from} to {to} and were stored too late. OneUptime waits for a server that is behind with storing for up to an hour while another one stores, and for up to a day while none does."));
        }
        said.join("\n\n")
    }
}

/// A time as a sentence names it.
pub(super) fn moment(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// What an event is called: what it says, else the rule that found it, else its class. Without
/// secrets.
fn name_of(record: &SecurityEventRecord) -> String {
    let words = [&record.message, &record.rule_name, &record.class_name]
        .into_iter()
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
        .find(|text| !text.is_empty())
        .unwrap_or_default();
    cut(&storable_text(&describe_text(&words)), MAX_NAME_LENGTH)
}

fn cut(text: &str, length: usize) -> String {
    if text.chars().count() <= length {
        return text.to_string();
    }
    let kept: String = text.chars().take(length).collect();
    format!("{kept}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minutes: i64) -> DateTime<Utc> {
        DateTime::<Utc>::UNIX_EPOCH + TimeDelta::days(20_000) + TimeDelta::minutes(minutes)
    }

    fn record(id: usize) -> SecurityEventRecord {
        SecurityEventRecord {
            id: format!("e-{id}"),
            created_at: Some(at(0)),
            message: format!("Sign-in  number\n{id}"),
            ..SecurityEventRecord::default()
        }
    }

    /// `count` events refused at `now`, each while the SIEM took others.
    fn refused_alone(count: usize, now: DateTime<Utc>) -> NotSent {
        let mut kept = NotSent::default();
        for id in 0..count {
            kept.refused_alone(&record(id), "It does not map.", now);
        }
        kept
    }

    /// The minutes after it was refused first at which an event is sent again, while it is
    /// refused every time.
    #[test]
    fn a_refused_event_is_sent_again_less_and_less_often_for_a_week() {
        let mut kept = refused_alone(1, at(0));
        let mut tried = Vec::new();
        for minute in 0..=8 * 24 * 60 {
            if !kept.due(at(minute)).is_empty() {
                tried.push(minute);
                kept.refused_again(&record(0), "Still not.", at(minute));
            }
        }
        assert_eq!(tried[..8], [5, 10, 20, 40, 80, 140, 200, 260]);
        assert_eq!(tried.last(), Some(&(7 * 24 * 60 + 20)));
        assert!(kept.waiting.is_empty());
        assert_eq!(
            kept.words("Splunk"),
            "1 event that Splunk refused was left out at 2024-10-11 00:20 UTC. It is \"Sign-in number 0\", which arrived at 2024-10-04 00:00 UTC: Still not."
        );
    }

    #[test]
    fn what_was_not_sent_is_kept_with_the_result_and_counted() {
        let mut kept = refused_alone(MOST_WAITING + 3, at(1));
        kept.skipped(40, (at(-90), at(-60)), at(2));
        kept.skipped(2, (at(-60), at(-59)), at(3));
        kept.skipped(0, (at(-59), at(-58)), at(4));
        let mut result = Map::from_iter([("sent".to_string(), json!(7))]);
        kept.write(&mut result);
        assert_eq!(result["notSent"], json!(MOST_WAITING + 3 + 42));
        assert_eq!(result["sent"], json!(7));
        assert_eq!(result["waiting"][0]["name"], json!("Sign-in number 0"));
        assert_eq!(result["waiting"][NAMED].get("name"), None);

        let read = NotSent::read(&result);
        assert_eq!(read.count(), kept.count());
        assert!(read.due(at(5)).is_empty());
        assert_eq!(read.due(at(6)).len(), MOST_WAITING);
        assert_eq!(read.refuses_every_event("Elastic Security"), None);
        let words = read.words("Elastic Security");
        assert_eq!(words, kept.words("Elastic Security"));
        assert_eq!(
            words.split("\n\n").collect::<Vec<_>>(),
            [
                "Elastic Security refused 200 events, the first at 2024-10-04 00:01 UTC, and took others. OneUptime sends them again, for up to 7 days. The first is \"Sign-in number 0\", which arrived at 2024-10-04 00:00 UTC: It does not map.",
                "3 events that Elastic Security refused were left out, the last at 2024-10-04 00:01 UTC. The first is \"Sign-in number 200\", which arrived at 2024-10-04 00:00 UTC: It does not map.",
                "Not sent: 42 events that arrived from 2024-10-03 22:30 UTC to 2024-10-03 23:01 UTC. OneUptime sends what arrived within the last day.",
            ]
        );
        assert_eq!(NotSent::read(&Map::new()), NotSent::default());
    }

    /// What a laptop sends that was offline over a weekend is not sent on: it is counted and said.
    #[test]
    fn what_arrived_a_day_after_it_happened_is_said_for_a_week() {
        let mut kept = NotSent::default();
        kept.came_late(1, (at(-3), at(-3)), at(0));
        assert_eq!(
            kept.words("Splunk"),
            "Not sent: 1 event that arrived at 2024-10-03 23:57 UTC, more than a day after it happened."
        );
        kept.came_late(4, (at(-2), at(-1)), at(1));
        let mut result = Map::new();
        kept.write(&mut result);
        assert_eq!(result["notSent"], json!(5));
        let mut read = NotSent::read(&result);
        assert_eq!(read, kept);
        read.tidy(at(1 + 7 * 24 * 60));
        assert_eq!(
            read.words("Splunk"),
            "Not sent: 5 events that arrived from 2024-10-03 23:57 UTC to 2024-10-03 23:59 UTC, more than a day after they happened."
        );
        read.tidy(at(2 + 7 * 24 * 60));
        assert_eq!((read.count(), read.words("Splunk")), (0, String::new()));
    }

    /// #18855: a destination that had to go on says for a week that events were stored too late.
    #[test]
    fn what_was_stored_too_late_is_said_and_not_counted() {
        let mut kept = NotSent::default();
        kept.stored_too_late((at(-90), at(-31)), at(0));
        kept.stored_too_late((at(-90), at(-30)), at(1));
        let mut result = Map::new();
        kept.write(&mut result);
        assert_eq!(result["notSent"], json!(0));
        let mut read = NotSent::read(&result);
        assert_eq!(read, kept);
        read.tidy(at(7 * 24 * 60));
        let words = read.words("Splunk");
        assert!(
            words.starts_with("Not sent: events that arrived from 2024-10-03 22:30 UTC to 2024-10-03 23:30 UTC and were stored too late."),
            "{words}"
        );
        read.tidy(at(7 * 24 * 60 + 2));
        assert_eq!(read.words("Splunk"), "");
    }

    /// The first of a row wait, the rest keep their place, and all are sent at once when the SIEM
    /// takes events again.
    #[test]
    fn a_siem_that_refuses_every_event_is_said_to_until_it_takes_one() {
        let mut kept = NotSent::default();
        for id in 0..MOST_IN_A_ROW {
            assert!(kept.refused(&record(id), "It is closed.", at(1)));
        }
        assert!(!kept.refused(&record(99), "It is closed.", at(2)));
        assert_eq!((kept.in_a_row(), kept.count()), (50, 50));
        assert_eq!(kept.words("Splunk"), "");
        assert_eq!(
            kept.refuses_every_event("Splunk").as_deref(),
            Some("Splunk has refused every event since 2024-10-04 00:01 UTC. OneUptime keeps its place and sends them again. The first is \"Sign-in number 0\", which arrived at 2024-10-04 00:00 UTC: It is closed.")
        );
        assert!(kept.due(at(3)).is_empty());
        kept.took_one(at(3));
        assert_eq!((kept.in_a_row(), kept.due(at(3)).len()), (0, 50));
        assert_eq!(kept.refuses_every_event("Splunk"), None);

        // Beside as many as are kept, those of a row are sent again before any is left out.
        let mut full = refused_alone(MOST_WAITING, at(0));
        for id in 0..MOST_IN_A_ROW {
            assert!(full.refused(&record(1000 + id), "It is closed.", at(1)));
        }
        full.took_one(at(2));
        full.tidy(at(2));
        assert_eq!((full.waiting.len(), full.left_out.as_ref()), (250, None));
        for id in 0..MOST_IN_A_ROW {
            full.refused_again(&record(1000 + id), "Still.", at(2));
        }
        full.tidy(at(2));
        // The others' time had come as well: they are tried before any of them is left out.
        assert_eq!(full.waiting.len(), MOST_WAITING);
        assert_eq!(full.left_out.map(|all| all.count), Some(50));
    }

    /// The only events of a quiet project may be refused for what they are: they are named, and
    /// nobody is told that the SIEM takes none.
    #[test]
    fn a_few_refused_events_do_not_say_that_the_siem_refuses_every_one() {
        let mut kept = NotSent::default();
        assert!(kept.refused(&record(0), "It does not map.", at(1)));
        assert_eq!(kept.refuses_every_event("Splunk"), None);
        assert_eq!(
            kept.words("Splunk"),
            "Splunk refused 1 event at 2024-10-04 00:01 UTC. OneUptime sends it again, for up to 7 days. It is \"Sign-in number 0\", which arrived at 2024-10-04 00:00 UTC: It does not map."
        );
        assert!(kept.refused(&record(1), "It does not map.", at(2)));
        assert_eq!(kept.refuses_every_event("Splunk"), None);
        let words = kept.words("Splunk");
        assert!(
            words.starts_with("Splunk refused 2 events, the first at 2024-10-04 00:01 UTC. OneUptime sends them again"),
            "{words}"
        );

        // One is taken, and the next few are refused.
        kept.took_one(at(3));
        for id in 2..1 + FEWEST_IN_A_ROW {
            assert!(kept.refused(&record(id), "It does not map.", at(4)));
        }
        assert_eq!(kept.refuses_every_event("Splunk"), None);
        let words = kept.words("Splunk");
        assert!(
            words.starts_with(
                "Splunk refused 6 events, the first at 2024-10-04 00:01 UTC, and took others. "
            ),
            "{words}"
        );

        // One more is every event since: those before it are said beside.
        assert!(kept.refused(&record(9), "It is closed.", at(5)));
        assert!(kept
            .refuses_every_event("Splunk")
            .is_some_and(|said| said
                .starts_with("Splunk has refused every event since 2024-10-04 00:04 UTC. ")));
        let words = kept.words("Splunk");
        assert!(words.starts_with("Splunk refused 2 events, "), "{words}");
        assert_eq!(kept.count(), 7);
    }

    #[test]
    fn what_was_given_up_is_said_for_a_week_and_what_waits_until_it_is_settled() {
        let mut kept = refused_alone(4, at(0));
        kept.settled("e-0");
        kept.gone("e-1", at(9));
        kept.refused_again(&record(2), "It is busy.", at(30));
        let due = kept.due(at(30));
        assert_eq!(
            due.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            ["e-3"]
        );
        let a_week = 7 * 24 * 60;
        kept.tidy(at(9 + a_week));
        let words = kept.words("Splunk");
        assert!(words.contains("1 event that Splunk refused was left out"));
        kept.tidy(at(10 + a_week));
        assert!(kept.left_out.is_none());
        assert_eq!(kept.waiting.len(), 2);
        kept.settled("e-2");
        kept.settled("e-3");
        assert_eq!((kept.count(), kept.words("Splunk")), (0, String::new()));
    }

    #[test]
    fn an_event_is_named_without_its_secrets_and_a_long_reason_is_cut() {
        let record = SecurityEventRecord {
            message: format!("password=hunter2hunter2 {}", "x".repeat(400)),
            ..record(1)
        };
        let event = Refused::new(&record, &"y".repeat(900), at(0));
        assert!(!event.name.contains("hunter2"), "{}", event.name);
        assert_eq!(event.name.chars().count(), MAX_NAME_LENGTH + 1);
        assert_eq!(event.reason.chars().count(), MAX_REASON_LENGTH + 1);
        let nameless = SecurityEventRecord {
            message: String::new(),
            class_name: "Authentication".to_string(),
            ..record
        };
        assert_eq!(name_of(&nameless), "Authentication");
    }
}
