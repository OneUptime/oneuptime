//! The requests of signed-in users that name an address, under every name an app's spans and logs
//! hold one, and which of them came from it.
//!
//! Two reads find them. The first asks for the address as the whole value of an attribute, which
//! an index answers over 30 days at once. The second looks through what names several addresses,
//! as a forwarding header does, which no index answers: the newest days first, and for ten seconds
//! at most.

use super::{
    dedupe_users, headers_unread_message, match_of_addresses, no_addresses_message, push_window,
    read_clickhouse_time, read_users, Signal, SignedInMatch, SignedInReader, SignedInSource,
    SignedInUser, Window, MAX_ADDRESSES, MAX_ROWS, SIGNED_IN_USER_ATTRIBUTES,
};
use crate::security_data_hooks::security_block_rules::read_value;
use crate::security_value_match::ip_in_any_range;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{ChParamType, Statement};
use ou_security::log_parsers::client_address_trust::{
    get_address_slot_text, read_address_slot, resolve_client_address, ClientAddressEvidence,
    NetworkAddressBlock, TrustedProxies,
};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// The most users one read names of an address.
pub(super) const MAX_USERS_OF_ADDRESS: usize = 50;

/// The most different ways a user's requests named an address that are looked at.
const MAX_EVIDENCE: usize = 20;

/// How far back each step of the look through the headers goes, in days: the newest first.
const HEADER_LOOK_DAYS: [i64; 3] = [1, 7, 30];

/// How long a look through the headers may take in all.
const HEADER_LOOK_LIMIT: StdDuration = StdDuration::from_secs(10);

/// How long what a look found answers for the project's other decisions, which wait for each other.
const HEADER_LOOK_KEPT_FOR: StdDuration = StdDuration::from_secs(5 * 60);

/// The most projects whose look is kept.
const MAX_KEPT_LOOKS: usize = 200;

/// The newest requests of signed-in users that show how an app records where they come from.
const SAMPLE_SIZE: usize = 1_000;

/// An address in a text that names several, without its port, brackets and quotes, or the token a
/// Hash rule left of one, as a pattern in a ClickHouse literal.
const HOP: &str = r"\\[HASHED:[0-9a-f]+\\]|[0-9A-Fa-f:]*:[0-9A-Fa-f:.]+|[0-9]+(?:[.][0-9]+){3}";

/// How a read looks for an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Look {
    /// As the whole value of an attribute.
    Values,
    /// As one of the addresses a value names.
    Hops,
}

/// How far back a look through the headers goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LookUntil {
    /// Until each address was used by somebody.
    Used,
    /// To its window's start, as somebody's first use of an address counts too.
    Start,
}

/// A signed-in user, and an address they were seen with.
#[derive(Debug, Clone)]
pub(super) struct Seen {
    /// The address, as it was asked about.
    pub(super) address: String,
    pub(super) user: SignedInUser,
    pub(super) first_seen_at: Option<DateTime<Utc>>,
    /// Whether they came from it, as an event's address is read; otherwise a request only names it.
    pub(super) is_own: bool,
}

/// What a look through the headers found.
#[derive(Debug, Clone, Default)]
pub(super) struct HeaderLook {
    asked: BTreeSet<String>,
    pub(super) seen: Vec<Seen>,
    /// Whether it read the whole time it was asked about.
    pub(super) is_complete: bool,
}

/// How the newest requests of a project's signed-in users hold the address they came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Sample {
    pub(super) requests: usize,
    pub(super) with_address: usize,
    /// Those that hold it only beside others, where the first read does not find it.
    pub(super) beside_others: usize,
}

impl HeaderLook {
    /// Of what it found, what is about the addresses `matching` names.
    pub(super) fn seen_of(&self, matching: &SignedInMatch) -> Vec<Seen> {
        let addresses = matching.range.iter().chain(matching.address_of.values());
        let addresses: BTreeSet<&String> = addresses.collect();
        let seen = self.seen.iter();
        seen.filter(|seen| addresses.contains(&seen.address))
            .cloned()
            .collect()
    }
}

impl Sample {
    /// Why the requests nobody was found on do not mean that nobody used an address, when they do
    /// not: they hold no address, or a tenth of them hold it where the time was up before all were
    /// read.
    pub(super) fn why_unsure(&self, look: &HeaderLook) -> Option<fn(&str) -> String> {
        if self.requests > 0 && self.with_address == 0 {
            return Some(no_addresses_message);
        }
        let is_read = look.is_complete || self.beside_others * 10 < self.with_address;
        (!is_read && self.beside_others > 0).then_some(headers_unread_message as fn(&str) -> String)
    }
}

static LOOKS: LazyLock<Mutex<HashMap<Uuid, (Instant, HeaderLook)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The values a record holds under `names`, as a ClickHouse array.
pub(crate) fn values_of(names: &[&'static str]) -> String {
    let values: Vec<String> = names
        .iter()
        .map(|name| format!("attributes['{name}']"))
        .collect();
    format!("[{}]", values.join(", "))
}

/// Every address in a ClickHouse text, as an array.
pub(crate) fn addresses_in(text: &str) -> String {
    format!("extractAll({text}, '{HOP}')")
}

/// Every address the values under `names` hold, alone or beside others, as a ClickHouse array.
pub(crate) fn addresses_of(names: &[&'static str]) -> String {
    addresses_in(&format!("arrayStringConcat({}, ' ')", values_of(names)))
}

/// Whether a record has one of `names`, which an index answers.
pub(crate) fn has_any_of(names: &[&'static str]) -> String {
    let names: Vec<String> = names.iter().map(|name| format!("'{name}'")).collect();
    format!("hasAny(attributeKeys, [{}])", names.join(", "))
}

/// What a request records of where it came from, as its reader takes it: the first name of each
/// kind that holds something.
fn evidence_of(signal: Signal) -> String {
    let names = signal.address_attributes();
    let first =
        |names: &[&'static str]| format!("arrayFirst(value -> value != '', {})", values_of(names));
    format!(
        "[{}, {}, {}, {}]",
        first(&names.peer),
        first(&names.forwarded_client),
        first(&names.forwarded_for),
        first(&names.forwarded)
    )
}

fn read_evidence(value: &Value) -> ClientAddressEvidence {
    let text = |index: usize| {
        let text = value.get(index).and_then(Value::as_str);
        text.unwrap_or_default().to_string()
    };
    ClientAddressEvidence {
        peer: text(0),
        forwarded_client: text(1),
        forwarded_client_from: String::new(),
        forwarded_for: text(2),
        forwarded: text(3),
    }
}

/// The values that hold one of the addresses and nothing else: an address, as a header records it
/// too, alone or in the list OpenTelemetry writes.
fn whole_values(matching: &SignedInMatch) -> Vec<String> {
    matching
        .address_of
        .keys()
        .flat_map(|value| {
            [
                value.clone(),
                format!("[\"{value}\"]"),
                format!("for={value}"),
                format!("[\"for={value}\"]"),
            ]
        })
        .collect()
}

/// What [`whole_values`] wrote around an address.
fn without_header(value: &str) -> &str {
    let inner = value
        .strip_prefix("[\"")
        .and_then(|rest| rest.strip_suffix("\"]"))
        .unwrap_or(value);
    inner.strip_prefix("for=").unwrap_or(inner)
}

fn push_is_wanted(stmt: &mut Statement, value: &str, matching: &SignedInMatch) {
    match matching.range.as_ref() {
        Some(range) => {
            let value = Statement::from_sql(value);
            stmt.append(&ip_in_any_range(&value, std::slice::from_ref(range)));
        }
        None => {
            stmt.push_sql(&format!("{value} IN wanted"));
        }
    }
}

/// The requests of a project's signed-in users over a window: server spans, or log lines.
fn push_signed_in_requests(
    stmt: &mut Statement,
    database: &str,
    project_id: Uuid,
    (since, until): Window,
    signal: Signal,
) {
    let [enduser, user] = SIGNED_IN_USER_ATTRIBUTES;
    let (table, time) = signal.table();
    stmt.push_sql(" FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(&format!(".{table} WHERE projectId = "));
    stmt.push_param(ChParamType::String, project_id.to_string());
    push_window(stmt, time, since, until);
    if signal == Signal::Trace {
        stmt.push_sql(" AND kind = ");
        stmt.push_param(ChParamType::String, "SPAN_KIND_SERVER");
    }
    stmt.push_sql(&format!(
        " AND {} AND (attributes['{enduser}'] != '' OR attributes['{user}'] != '')",
        has_any_of(&SIGNED_IN_USER_ATTRIBUTES)
    ));
}

/// The users whose requests name one of the addresses over the window, with each address: when
/// they were seen first and last, whether an attribute that holds one address holds it, and if
/// not, what the requests record of where they came from (`buildSignedInRequestsStatement`).
pub(super) fn requests_statement(
    database: &str,
    project_id: Uuid,
    matching: &SignedInMatch,
    window: Window,
    signal: Signal,
    look: Look,
) -> Statement {
    let names = signal.address_attributes();
    let single = names.single();
    // A span holds one address where one belongs. A log line's field may add its port.
    let names = match (look, signal) {
        (Look::Values, _) if matching.range.is_some() => single.clone(),
        (Look::Hops, Signal::Trace) => names.headers(),
        _ => names.all(),
    };
    let searched = match look {
        Look::Values => values_of(&names),
        Look::Hops => addresses_of(&names),
    };
    let [enduser, user] = SIGNED_IN_USER_ATTRIBUTES;
    let (_, time) = signal.table();
    let mut stmt = Statement::new();
    if matching.range.is_none() {
        stmt.push_sql("WITH wanted AS ");
        stmt.push_hex_set_param(&match look {
            Look::Values => whole_values(matching),
            Look::Hops => matching.address_of.keys().cloned().collect(),
        });
        stmt.push_sql(" ");
    }
    stmt.push_sql(&format!(
        "SELECT named, user, min(seenAt) AS firstSeen, max(seenAt) AS lastSeen, \
         max(has(single, named)) AS isOwn, \
         groupUniqArrayIf({MAX_EVIDENCE})(recorded, NOT has(single, named)) AS evidence \
         FROM (SELECT if(attributes['{enduser}'] != '', attributes['{enduser}'], attributes['{user}']) AS user, \
         {time} AS seenAt, {} AS single, {} AS recorded, \
         arrayJoin(arrayDistinct(arrayFilter(name -> ",
        values_of(&single),
        evidence_of(signal)
    ));
    push_is_wanted(&mut stmt, "name", matching);
    stmt.push_sql(&format!(", {searched}))) AS named"));
    push_signed_in_requests(&mut stmt, database, project_id, window, signal);
    match look {
        Look::Values => {
            stmt.push_sql(" AND (");
            for (index, name) in names.iter().enumerate() {
                if index > 0 {
                    stmt.push_sql(" OR ");
                }
                push_is_wanted(&mut stmt, &format!("attributes['{name}']"), matching);
            }
            stmt.push_sql(")");
        }
        Look::Hops => {
            stmt.push_sql(&format!(
                " AND {} AND arrayExists(hop -> ",
                has_any_of(&names)
            ));
            push_is_wanted(&mut stmt, "hop", matching);
            stmt.push_sql(&format!(", {searched})"));
        }
    }
    stmt.push_sql(&format!(
        ") GROUP BY named, user ORDER BY lastSeen DESC LIMIT {MAX_USERS_OF_ADDRESS} BY named LIMIT {MAX_ROWS}"
    ));
    stmt
}

/// How the newest requests of signed-in users record where they came from.
fn sample_statement(database: &str, project_id: Uuid, window: Window, signal: Signal) -> Statement {
    let mut stmt = Statement::from_sql(format!("SELECT {} AS evidence", evidence_of(signal)));
    push_signed_in_requests(&mut stmt, database, project_id, window, signal);
    let (_, time) = signal.table();
    stmt.push_sql(&format!(" ORDER BY {time} DESC LIMIT {SAMPLE_SIZE}"));
    stmt
}

/// The address a request came from, as an event's is read: the verified one, or, when none is,
/// the one it claims; or the token a scrub rule left of it.
fn own_address(evidence: &ClientAddressEvidence, proxies: &TrustedProxies) -> Option<String> {
    let reading = resolve_client_address(evidence, Some(proxies));
    if !reading.address.is_empty() {
        return Some(reading.address);
    }
    let left = reading.scrubbed.map(|scrubbed| scrubbed.value);
    left.or_else(|| reading.claimed.as_ref().map(get_address_slot_text))
}

/// Whether a request came from `address`: it is the connection's own, the one the app reported, or
/// the one an event of the request would name.
fn came_from(
    evidence: &ClientAddressEvidence,
    proxies: &TrustedProxies,
    matching: &SignedInMatch,
    address: &str,
) -> bool {
    [&evidence.peer, &evidence.forwarded_client]
        .into_iter()
        .filter_map(|value| read_address_slot(value))
        .map(|slot| get_address_slot_text(&slot))
        .chain(own_address(evidence, proxies))
        .any(|text| matching.names(&text, address))
}

impl SignedInMatch {
    /// The address a record's value stands for.
    pub(super) fn address_of_value(&self, value: &str) -> Option<String> {
        if let Some(range) = &self.range {
            return Some(range.clone());
        }
        self.address_of.get(without_header(value)).cloned()
    }

    /// Whether an address, or a token, as it was read from a record is `address`, or in the range.
    fn names(&self, text: &str, address: &str) -> bool {
        if let Some(range) = &self.range {
            return NetworkAddressBlock::parse(range).is_some_and(|block| block.contains(text));
        }
        let found = self.address_of.get(text).map(String::as_str);
        found == Some(address) || read_value(text).is_some_and(|read| read.value == address)
    }
}

/// The users a read's rows name, each with the address and whether they came from it.
pub(super) fn read_seen(
    rows: &[Value],
    source: SignedInSource,
    matching: &SignedInMatch,
    proxies: &TrustedProxies,
) -> Vec<Seen> {
    rows.iter()
        .filter_map(|row| {
            let user = read_users(std::slice::from_ref(row), source).pop()?;
            let address = matching.address_of_value(row.get("named")?.as_str()?.trim())?;
            let is_whole = row.get("isOwn").and_then(Value::as_i64) == Some(1);
            let is_own = is_whole
                || row
                    .get("evidence")
                    .and_then(Value::as_array)
                    .is_some_and(|recorded| {
                        recorded.iter().any(|value| {
                            came_from(&read_evidence(value), proxies, matching, &address)
                        })
                    });
            Some(Seen {
                address,
                user,
                first_seen_at: read_clickhouse_time(row.get("firstSeen")),
                is_own,
            })
        })
        .collect()
}

fn read_sample(rows: &[Value], proxies: &TrustedProxies) -> Sample {
    let mut sample = Sample::default();
    for row in rows {
        sample.requests += 1;
        let evidence = row.get("evidence").map(read_evidence).unwrap_or_default();
        let Some(own) = own_address(&evidence, proxies) else {
            continue;
        };
        sample.with_address += 1;
        let is_whole = [
            &evidence.peer,
            &evidence.forwarded_client,
            &evidence.forwarded_for,
            &evidence.forwarded,
        ]
        .into_iter()
        .any(|value| without_header(value) == own);
        if !is_whole {
            sample.beside_others += 1;
        }
    }
    sample
}

impl SignedInReader<'_> {
    /// The users whose requests hold one of the addresses as a value of its own.
    pub(super) async fn requests_by_value(
        &self,
        project_id: Uuid,
        matching: &SignedInMatch,
        window: Window,
    ) -> Result<Vec<Seen>, String> {
        let mut seen = Vec::new();
        for signal in [Signal::Trace, Signal::Log] {
            let database = self.clickhouse.database();
            let statement =
                requests_statement(database, project_id, matching, window, signal, Look::Values);
            let rows = self.rows(&statement).await?;
            seen.extend(read_seen(
                &rows,
                SignedInSource::Requests,
                matching,
                self.proxies,
            ));
        }
        Ok(seen)
    }

    /// The users whose requests name one of the addresses beside others, the newest days first,
    /// as far as `look_until` says or until the time is up.
    pub(super) async fn look_through_headers(
        &self,
        project_id: Uuid,
        matching: &SignedInMatch,
        (since, now): Window,
        look_until: LookUntil,
    ) -> HeaderLook {
        let started = Instant::now();
        let mut look = HeaderLook {
            asked: matching.address_of.values().cloned().collect(),
            ..HeaderLook::default()
        };
        let asked = look.asked.len().max(1);
        let mut until = now;
        for days in HEADER_LOOK_DAYS {
            let from = (now - Duration::days(days)).max(since);
            if from >= until {
                break;
            }
            for signal in [Signal::Trace, Signal::Log] {
                let database = self.clickhouse.database();
                let window = (from, until);
                let statement =
                    requests_statement(database, project_id, matching, window, signal, Look::Hops);
                let left = HEADER_LOOK_LIMIT
                    .saturating_sub(started.elapsed())
                    .as_secs();
                let left = u32::try_from(left).unwrap_or(u32::MAX);
                if left == 0 {
                    return look;
                }
                match self.rows_within(&statement, left).await {
                    Ok(rows) => look.seen.extend(read_seen(
                        &rows,
                        SignedInSource::Requests,
                        matching,
                        self.proxies,
                    )),
                    Err(error) => {
                        tracing::debug!(%project_id, %error, "SecuritySignedInAddresses: the look through the forwarding headers ended early");
                        return look;
                    }
                }
            }
            let used: BTreeSet<&String> = look
                .seen
                .iter()
                .filter(|seen| seen.is_own)
                .map(|seen| &seen.address)
                .collect();
            if look_until == LookUntil::Used && used.len() >= asked {
                break;
            }
            until = from;
        }
        look.is_complete = true;
        look
    }

    /// [`Self::look_through_headers`] for one decision about `address`, asked at once for every
    /// address the project's detections of the last hour are about: their decisions wait for each
    /// other, and are answered by it for some minutes.
    pub(super) async fn kept_look_through_headers(
        &self,
        project_id: Uuid,
        address: &str,
        is_hashing: bool,
        window: Window,
    ) -> HeaderLook {
        if let Some((looked_at, look)) = LOOKS.lock().get(&project_id) {
            if looked_at.elapsed() < HEADER_LOOK_KEPT_FOR && look.asked.contains(address) {
                return look.clone();
            }
        }
        let mut addresses = self
            .addresses_of_recent_detections(project_id, window.1)
            .await;
        addresses.insert(0, address.to_string());
        let secret = self.encryption_secret;
        let matching = match_of_addresses(secret, project_id, &addresses, is_hashing);
        let look = self
            .look_through_headers(project_id, &matching, window, LookUntil::Start)
            .await;
        let mut looks = LOOKS.lock();
        if looks.len() >= MAX_KEPT_LOOKS {
            looks.retain(|_, (looked_at, _)| looked_at.elapsed() < HEADER_LOOK_KEPT_FOR);
        }
        looks.insert(project_id, (Instant::now(), look.clone()));
        look
    }

    async fn addresses_of_recent_detections(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Vec<String> {
        let values: Result<Vec<String>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT DISTINCT "groupValue" FROM "SecurityDetection"
               WHERE "projectId" = $1 AND "lastSeenAt" >= $2 AND "groupValue" IS NOT NULL
                 AND "deletedAt" IS NULL
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(now - Duration::hours(1))
        .bind(i64::try_from(MAX_ADDRESSES).unwrap_or(i64::MAX))
        .fetch_all(self.pool)
        .await;
        values.unwrap_or_else(|error| {
            tracing::debug!(%project_id, %error, "SecuritySignedInAddresses: could not read what the project's detections are about");
            Vec::new()
        })
    }

    /// How the newest requests of the project's signed-in users hold the address they came from.
    pub(super) async fn sample_requests(
        &self,
        project_id: Uuid,
        window: Window,
    ) -> Result<Sample, String> {
        let mut sample = Sample::default();
        for signal in [Signal::Trace, Signal::Log] {
            let database = self.clickhouse.database();
            let rows = self
                .rows(&sample_statement(database, project_id, window, signal))
                .await?;
            let read = read_sample(&rows, self.proxies);
            sample.requests += read.requests;
            sample.with_address += read.with_address;
            sample.beside_others += read.beside_others;
        }
        Ok(sample)
    }
}

/// The addresses of `seen`, with who was seen with each, the latest first.
pub(super) fn by_address(seen: Vec<Seen>) -> BTreeMap<String, Vec<SignedInUser>> {
    let mut users: BTreeMap<String, Vec<SignedInUser>> = BTreeMap::new();
    for seen in seen {
        users.entry(seen.address).or_default().push(seen.user);
    }
    users
        .into_iter()
        .map(|(address, users)| (address, dedupe_users(users)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether nobody found means that nobody used an address: not when the newest requests hold
    /// none, nor when a tenth of them hold theirs in a header that could not be read to the end.
    #[test]
    fn nobody_found_means_nobody_there_when_the_requests_could_be_read() {
        let look = |is_complete: bool| HeaderLook {
            is_complete,
            ..HeaderLook::default()
        };
        let why = |requests, with_address, beside_others, is_complete| {
            let sample = Sample {
                requests,
                with_address,
                beside_others,
            };
            let message = sample.why_unsure(&look(is_complete));
            message.map(|message| message("198.51.100.7"))
        };
        assert_eq!(why(0, 0, 0, false), None);
        let no_addresses = Some(no_addresses_message("198.51.100.7"));
        assert_eq!(why(1_000, 0, 0, true), no_addresses);
        assert_eq!(why(1_000, 900, 90, true), None);
        assert_eq!(why(1_000, 900, 89, false), None);
        let unread = Some(headers_unread_message("198.51.100.7"));
        assert_eq!(why(1_000, 900, 90, false), unread);
    }

    /// The newest requests show how an app records an address: alone, beside others, or not.
    #[test]
    fn a_sample_tells_how_requests_hold_their_address() {
        let rows = [
            serde_json::json!({ "evidence": ["198.51.100.7", "", "", ""] }),
            serde_json::json!({ "evidence": ["10.0.0.9", "", "198.51.100.8, 10.0.0.10", ""] }),
            serde_json::json!({ "evidence": ["", "", "[\"198.51.100.9\"]", ""] }),
            serde_json::json!({ "evidence": ["", "", "", ""] }),
        ];
        let sample = read_sample(&rows, &TrustedProxies::default());
        let expected = Sample {
            requests: 4,
            with_address: 3,
            beside_others: 1,
        };
        assert_eq!(sample, expected);
    }
}
