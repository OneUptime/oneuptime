//! BullMQ, a queue of jobs that is kept in Redis (Node's `ObiBullMqSpan.ts`). OBI sees the Redis
//! commands of a program, so a job that is added reaches the server as an `evalsha` of one of
//! BullMQ's scripts:
//!
//! ```text
//! evalsha d898c9a1b24ab7ed9510995fa28eb5874d0cf10e 9 bull:Telemetry:wait bull:Telemetry:paused …
//! ```
//!
//! A script's hash changes with every change of the script, but its keys tell the scripts apart:
//! how many they are and in which order their last words come. OBI reads only the start of a long
//! command, so the text can stop in the middle of a key.
//!
//! What is read are the scripts that add a job (`publish`), ask for the next one (`receive`) and
//! store a result (`settle`), and the wait of a worker with nothing to do, `bzpopmin` on the
//! queue's marker. Every other script stays a call to Redis.
//!
//! The kind decides where a queue's page counts a call. A publish and a receive stay CLIENT: a
//! service that records its publishes itself is not counted twice, and a worker asks only when it
//! has run dry. A result is stored once for each job, so a `settle` is CONSUMER: one job consumed.

use super::{said, CONSUMER};
use crate::otlp_codec::SpanItemV3;
use std::collections::BTreeMap;

/// A script of BullMQ's 5.0 to 6.x: what it does, how many of its keys a call has to show whole to
/// be told from every other script with as many, and the last words of its keys. `|` stands
/// between two that a key can have, and `*` for the key of a job, which ends in the job's id.
struct Script {
    operation: &'static str,
    keys_to_show: usize,
    keys: &'static [&'static str],
}

const fn script(
    operation: &'static str,
    keys_to_show: usize,
    keys: &'static [&'static str],
) -> Script {
    Script {
        operation,
        keys_to_show,
        keys,
    }
}

const PUBLISH: &str = "publish";
const RECEIVE: &str = "receive";
const SETTLE: &str = "settle";

#[rustfmt::skip]
const SCRIPTS: &[Script] = &[
    // addStandardJob
    script(PUBLISH, 4, &["wait", "paused", "meta", "id", "completed", "events", "marker"]),
    script(PUBLISH, 4, &["wait", "paused", "meta", "id", "completed", "active", "events", "marker"]),
    script(PUBLISH, 4, &["wait", "paused", "meta", "id", "completed", "delayed", "active", "events", "marker"]),
    // addPrioritizedJob
    script(PUBLISH, 3, &["marker", "meta", "id", "prioritized", "completed", "events", "pc"]),
    script(PUBLISH, 3, &["marker", "meta", "id", "prioritized", "completed", "active", "events", "pc"]),
    script(PUBLISH, 3, &["marker", "meta", "id", "prioritized", "delayed", "completed", "active", "events", "pc"]),
    // addDelayedJob
    script(PUBLISH, 3, &["marker", "meta", "id", "delayed", "completed", "events"]),
    // addParentJob
    script(PUBLISH, 2, &["meta", "id", "completed", "events"]),
    script(PUBLISH, 2, &["meta", "id", "delayed", "completed", "events"]),
    script(PUBLISH, 2, &["meta", "id", "delayed", "waiting-children", "completed", "events"]),
    // moveToActive
    script(RECEIVE, 2, &["wait", "active", "prioritized", "events", "stalled", "limiter", "delayed", "paused", "meta", "pc", "marker"]),
    // moveToFinished
    script(SETTLE, 2, &["wait", "active", "prioritized", "events", "stalled", "limiter", "delayed", "paused", "meta", "pc", "completed|failed", "*", "metrics:completed|metrics:failed", "marker"]),
];

/// No script takes more keys than this.
const MAX_KEYS: usize = 14;

/// A call to BullMQ: what it does, and with which queue.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Call<'a> {
    operation: &'static str,
    prefix: &'a str,
    queue: &'a str,
}

/// Names a client's span of OBI's by the queue it is about, when it is a call to BullMQ, and
/// writes what the Queues pages read. It is still a call to Redis, and keeps what says so.
pub(super) fn read_span(row: &mut SpanItemV3) {
    let Some(call) = read_call(&row.attributes) else {
        return;
    };
    row.name = Some(format!("{} {}", call.operation, call.queue));
    if call.operation == SETTLE {
        row.kind = Some(CONSUMER.to_string());
    }
    let operation_type = match call.operation {
        // OpenTelemetry's word for one.
        PUBLISH => "send",
        other => other,
    };
    let written = [
        ("messaging.system", "bullmq"),
        ("messaging.destination.name", call.queue),
        ("messaging.operation.type", operation_type),
        ("messaging.operation.name", call.operation),
    ]
    .map(|(key, value)| (key.to_string(), value.to_string()));
    row.attributes.extend(written);
}

fn read_call(attributes: &BTreeMap<String, String>) -> Option<Call<'_>> {
    let system = said(attributes, "db.system.name").or_else(|| said(attributes, "db.system"));
    if system != Some("redis") || said(attributes, "messaging.system").is_some() {
        return None;
    }
    let text = said(attributes, "db.query.text")?;
    let mut words = text
        .split([' ', '\t', '\n', '\r'])
        .filter(|word| !word.is_empty());
    let command = words.next()?;
    if command.eq_ignore_ascii_case("evalsha") {
        script_call(words)
    } else if command.eq_ignore_ascii_case("bzpopmin") {
        wait_call(words)
    } else {
        None
    }
}

fn script_call<'a>(mut words: impl Iterator<Item = &'a str>) -> Option<Call<'a>> {
    let hash = words.next()?;
    let count = words.next()?;
    if hash.len() != 40 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let is_number = count.len() <= 3 && count.bytes().all(|byte| byte.is_ascii_digit());
    let count: usize = count.parse().ok().filter(|count| {
        let is_known = (1..=MAX_KEYS).contains(count);
        is_known && is_number
    })?;
    let mut keys: Vec<&str> = words.by_ref().take(count).collect();
    // A script always has arguments after its keys. A text that shows none was cut at the last
    // key it shows, or in it.
    let may_be_cut = words.next().is_none();
    let last = keys.pop()?;

    let mut found: Option<Call<'a>> = None;
    for script in SCRIPTS.iter().filter(|script| script.keys.len() == count) {
        let Some(call) = script.call(&keys, last, may_be_cut) else {
            continue;
        };
        if found.is_some_and(|known| known != call) {
            // Two readings that disagree, and neither is certain.
            return None;
        }
        found = Some(call);
    }
    found
}

impl Script {
    fn call<'a>(&self, keys: &[&'a str], last: &'a str, may_be_cut: bool) -> Option<Call<'a>> {
        let first = keys.first().copied().unwrap_or(last);
        let base = first.strip_suffix(self.keys[0])?.strip_suffix(':')?;
        let (prefix, queue) = queue_of(base)?;
        let shown = keys.len();
        for (key, words) in keys.iter().zip(self.keys) {
            if !is_key(key, base, words) {
                return None;
            }
        }
        let is_last_whole = is_key(last, base, self.keys[shown]);
        if !is_last_whole && !may_be_cut {
            return None;
        }
        (shown + usize::from(is_last_whole) >= self.keys_to_show).then_some(Call {
            operation: self.operation,
            prefix,
            queue,
        })
    }
}

/// Whether `key` is the queue's own, `<base>:`, with one of `words` after it.
fn is_key(key: &str, base: &str, words: &str) -> bool {
    key.strip_prefix(base)
        .and_then(|rest| rest.strip_prefix(':'))
        .is_some_and(|rest| match words {
            "*" => !rest.is_empty(),
            _ => words.split('|').any(|word| word == rest),
        })
}

/// `<prefix>:<queue>`. A queue's name has no colon, and a prefix can have one.
fn queue_of(base: &str) -> Option<(&str, &str)> {
    base.rsplit_once(':')
        .filter(|(prefix, queue)| !prefix.is_empty() && !queue.is_empty())
}

/// `bzpopmin bull:<queue>:marker <seconds>`. One key cannot show that a prefix is BullMQ's, so only
/// the one it has by itself counts.
fn wait_call<'a>(mut words: impl Iterator<Item = &'a str>) -> Option<Call<'a>> {
    let (key, seconds) = (words.next()?, words.next()?);
    let (prefix, queue) = queue_of(key.strip_suffix(":marker")?)?;
    let is_time = seconds.bytes().any(|byte| byte.is_ascii_digit())
        && seconds.bytes().filter(|byte| *byte == b'.').count() <= 1
        && seconds
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.');
    (prefix == "bull" && is_time && words.next().is_none()).then_some(Call {
        operation: RECEIVE,
        prefix,
        queue,
    })
}
