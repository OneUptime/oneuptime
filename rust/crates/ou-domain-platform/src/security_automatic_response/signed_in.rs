//! Has a signed-in user used this address, or an address of this range, lately - and who?
//! (Node's `Server/Utils/SecurityAutomaticResponse/SecuritySignedInAddresses.ts`.)
//!
//! An automatic response never blocks an address a signed-in user has used in the last 30 days:
//! an office's NAT, a customer's proxy and a person's home address are all shared with someone
//! signed in. Two places say a signed-in user was there:
//!
//! - the user ids the project's app records on its requests: a server span's, or a log line's,
//!   `enduser.id` (or `user.id`), with every address it came from (see [`requests`]);
//! - its identity provider's sign-ins, as Security Events stores them: a successful
//!   authentication (OCSF class 3002) naming a user, from the address (see [`sign_ins`]).
//!
//! A sign-in that ends a run of failed ones is not one of a user who works from there. So a
//! detection of failed sign-ins asks who used the address before they began, and of what came
//! after says only what it can tell ([`SignedInReader::check_attacked`]).
//!
//! A Hash scrub rule writes an address as its project's keyed token, which this check works out
//! for the address itself and looks for beside it - so hashing hides nobody. Nothing else can be
//! matched: a Redact or Mask rule leaves no address, a Hash rule made before tokens were keyed
//! wrote tokens nobody can work out again, an identity provider's sign-in read from logs whose
//! address a rule hid has no address left, and a range too wide to list cannot be hashed. In each
//! case - and whenever a read fails - the answer is `CannotTell`, with why: the caller leaves the
//! address for a person.

mod requests;
mod sign_ins;

pub(crate) use self::requests::{addresses_in, addresses_of, has_any_of, values_of};
use self::requests::{by_address, read_seen, HeaderLook, LookUntil, Seen};
use self::sign_ins::{counted_statement, failures_from, read_counted, users_statement, SignIn};
use super::markdown::join_names;
use super::repeat_offenders::list_addresses;
use crate::security_data_hooks::network_address_block::{is_single_address, AddressFamily};
use crate::security_data_hooks::security_block_rules::read_value;
use crate::security_value_match::ip_in_any_range;
use chrono::{DateTime, Duration, NaiveDateTime, TimeZone, Utc};
use ou_analytics_api::hashed_address::scrub_hash_token_of_ip;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
    TimeoutOverflowMode,
};
use ou_db_pg::list_order::in_list_order;
use ou_security::log_parsers::client_address_trust::{
    span_address_attributes, AddressAttributes, TrustedProxies,
};
use ou_security::log_parsers::web_attack::log_address_attributes;
use ou_telemetry::pipelines::ScrubRuleKeyMatcher;
use ou_telemetry::scrub_hash_token;
use ou_telemetry::scrub_rules::read_scrub_rule_keys;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// When scrub tokens became keyed: a Hash rule older than this wrote tokens nothing can match
/// again (`KEYED_SCRUB_TOKENS_SINCE`, 2026-11-20).
pub const KEYED_SCRUB_TOKENS_SINCE_SECS: i64 = 1_795_132_800;

/// The most users a check names, of each source (`SECURITY_SIGNED_IN_MAX_USERS`).
pub const MAX_USERS: usize = 5;

/// The most rows one read of many addresses takes (`SECURITY_SIGNED_IN_MAX_ROWS`).
pub const MAX_ROWS: usize = 5_000;

/// The most addresses one [`check_many`] takes (`SECURITY_SIGNED_IN_MAX_ADDRESSES`).
pub const MAX_ADDRESSES: usize = 1_000;

/// OCSF Authentication, as a successful sign-in is stored.
const AUTHENTICATION_CLASS_UID: i64 = 3002;
const SUCCESS_STATUS_NAME: &str = "Success";

/// Where a signed-in user's id is recorded on a request (`SIGNED_IN_USER_ATTRIBUTES`).
pub const SIGNED_IN_USER_ATTRIBUTES: [&str; 2] = ["enduser.id", "user.id"];

/// The most rows of a project one read of its scrub rules takes (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// A kind of record a scrub rule runs over (`ScrubbedAddressSignal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// Log lines, by log rules.
    Log,
    /// Spans, by trace rules.
    Trace,
}

impl Signal {
    fn rules_table(self) -> &'static str {
        match self {
            Self::Log => "LogScrubRule",
            Self::Trace => "TraceScrubRule",
        }
    }

    /// The names it holds the addresses of a request under: those an event's address is read from.
    fn address_attributes(self) -> AddressAttributes {
        match self {
            Self::Log => log_address_attributes(),
            Self::Trace => span_address_attributes(),
        }
    }

    /// The table that keeps it, and the column of its time.
    fn table(self) -> (&'static str, &'static str) {
        match self {
            Self::Log => ("LogItemV3", "time"),
            Self::Trace => ("SpanItemV3", "startTime"),
        }
    }
}

/// Where a signed-in user was seen (`SecuritySignedInSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SignedInSource {
    /// A user id the app recorded on a request from the address.
    Requests,
    /// A successful sign-in to the identity provider from the address.
    IdentityProvider,
}

/// A signed-in user seen from an address (`SecuritySignedInUser`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedInUser {
    /// Their name or id, as the record held it.
    pub name: String,
    /// Where they were seen.
    pub source: SignedInSource,
    /// When they were seen last.
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// What a check found (`SecuritySignedInAddressCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignedInCheck {
    /// Nobody signed in used it in the window.
    None,
    /// Somebody did: the latest first, at most five of each source.
    SignedIn(Vec<SignedInUser>),
    /// OneUptime could not tell, and says why: leave the address for a person.
    CannotTell(String),
}

/// What [`SignedInReader::check_many`] found (`SecuritySignedInManyCheck`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignedInManyCheck {
    /// The addresses a signed-in user used since their moments, with who.
    pub users: BTreeMap<String, Vec<SignedInUser>>,
    /// Those of which OneUptime cannot tell, with why.
    pub unsure: BTreeMap<String, String>,
    /// Why OneUptime cannot tell of the others; when it can, no signed-in user used them.
    pub unknown_reason: Option<String>,
}

impl SignedInManyCheck {
    /// OneUptime cannot tell of any address.
    pub fn unknown(reason: String) -> Self {
        Self {
            unknown_reason: Some(reason),
            ..Self::default()
        }
    }
}

/// From when, and to when.
pub(super) type Window = (DateTime<Utc>, DateTime<Utc>);

/// The failed sign-ins a detection is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedSignIns {
    /// When they began.
    pub began_at: DateTime<Utc>,
    /// When a policy acted on the address for others before them: from the first of those until
    /// its block ended.
    pub earlier: Vec<Window>,
}

/// What [`SignedInReader::check_attacked`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttackedCheck {
    /// Whether a signed-in user used the address before its failed sign-ins began.
    pub check: SignedInCheck,
    /// Whose sign-in from it ended them, as a guessed password does.
    pub guessed: Vec<SignedInUser>,
}

/// `SECURITY_SIGNED_IN_MESSAGES.notAnAddress`.
pub fn not_an_address_message(value: &str) -> String {
    format!("{value} is not an IP address or range, so OneUptime cannot tell who used it.")
}

/// `SECURITY_SIGNED_IN_MESSAGES.readFailed`.
pub fn read_failed_message(value: &str) -> String {
    format!("OneUptime could not read the requests and sign-ins from {value} just now, so it cannot tell whether a signed-in user used it. It is left for a person.")
}

/// `SECURITY_SIGNED_IN_MESSAGES.hiddenByRule`.
pub fn hidden_by_rule_message(value: &str, rule_name: &str, signal: Signal) -> String {
    let records = match signal {
        Signal::Log => "logs",
        Signal::Trace => "traces",
    };
    format!("Your scrub rule {rule_name} hides client addresses in your {records}, so OneUptime cannot tell whether a signed-in user used {value}. It is left for a person: hash addresses instead to let OneUptime check.")
}

/// `SECURITY_SIGNED_IN_MESSAGES.unkeyedTokens`.
pub fn unkeyed_tokens_message(value: &str) -> String {
    format!("A scrub rule hashed client addresses before November 20, 2026, in a way OneUptime cannot match again, so it cannot tell whether a signed-in user used {value} in the last 30 days. It is left for a person.")
}

/// `SECURITY_SIGNED_IN_MESSAGES.rangeTooWideToHash`.
pub fn range_too_wide_to_hash_message(value: &str) -> String {
    format!("{value} is too wide a range for OneUptime to work out the hashed form of every address in it, and a scrub rule hashes client addresses, so it cannot tell whether a signed-in user used it. It is left for a person.")
}

/// `SECURITY_SIGNED_IN_MESSAGES.signInsHidden`.
pub fn sign_ins_hidden_message(value: &str) -> String {
    format!("Some sign-ins in your logs have their address hidden by a scrub rule, so OneUptime cannot tell whether a signed-in user used {value}. It is left for a person.")
}

/// The newest requests of signed-in users hold no address.
pub fn no_addresses_message(value: &str) -> String {
    format!("The requests of your app's signed-in users hold no client address, so OneUptime cannot tell whether one of them used {value}. It is left for a person. Record the connection's own address, network.peer.address, on your app's server spans, and behind a proxy the X-Forwarded-For header too.")
}

/// Requests that name several addresses in a header could not all be read.
pub fn headers_unread_message(value: &str) -> String {
    format!("OneUptime could not read every request of the last 30 days whose X-Forwarded-For names several addresses, so it cannot tell whether a signed-in user used {value}. It is left for a person. It can tell once your app's server spans record the visitor's address as client.address.")
}

/// Requests of signed-in users name an address in a header, and came from another.
pub fn only_named_message(value: &str, users: &[SignedInUser]) -> String {
    format!("Requests of a signed-in user name {value} in a forwarding header, but not as the address they came from ({}), so OneUptime cannot tell whether that user is there. It is left for a person.", names_of(users))
}

/// Signed-in users were seen from an address only once its failed sign-ins had begun.
pub fn only_since_message(value: &str, users: &[SignedInUser]) -> String {
    format!("A signed-in user was seen from {value} only after the failed sign-ins from it began ({}), so OneUptime cannot tell whether they work from there. It is left for a person.", names_of(users))
}

fn names_of(users: &[SignedInUser]) -> String {
    let mut names: Vec<String> = Vec::new();
    for user in users {
        if names.len() < MAX_USERS && !names.contains(&user.name) {
            names.push(user.name.clone());
        }
    }
    join_names(&names)
}

/// An address's spellings as sources write it: as blocks write it, an IPv4 one also as IPv6
/// maps it, an IPv6 one also in full, with and without the zeros its groups begin with (Java
/// leaves them out), and in capitals (`getSecurityAddressSpellings`).
pub fn address_spellings(address: &str) -> Vec<String> {
    let Some(read) = read_value(address) else {
        return Vec::new();
    };
    let Some(block) = read.block.as_ref().filter(|block| is_single_address(block)) else {
        return Vec::new();
    };
    let mut spellings = vec![read.value.clone()];
    let mut add = |spelling: String| {
        if !spellings.contains(&spelling) {
            spellings.push(spelling);
        }
    };
    if block.family == AddressFamily::V4 {
        add(format!("::ffff:{}", read.value));
    } else {
        let groups = block.groups.iter();
        let padded: Vec<String> = groups.clone().map(|group| format!("{group:04x}")).collect();
        let plain: Vec<String> = groups.map(|group| format!("{group:x}")).collect();
        let written = [read.value.clone(), padded.join(":"), plain.join(":")];
        let capitals = written.each_ref().map(|spelling| spelling.to_uppercase());
        written.into_iter().chain(capitals).for_each(&mut add);
    }
    spellings
}

/// How the addresses appear in a record: the spellings sources write and, when the project
/// hashes addresses, the tokens a Hash rule writes, each pointing back at its address; or a
/// range too wide to list, matched as a range (`SecuritySignedInMatch`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignedInMatch {
    /// What a record holding one of the addresses holds, and the address each stands for.
    pub address_of: BTreeMap<String, String>,
    /// A range too wide to list.
    pub range: Option<String>,
}

/// What a record holding one of `addresses` holds (`getSecuritySignedInMatchOfAddresses`).
pub fn match_of_addresses(
    encryption_secret: &str,
    project_id: Uuid,
    addresses: &[String],
    is_hashing: bool,
) -> SignedInMatch {
    let project = project_id.to_string();
    let mut address_of: BTreeMap<String, String> = BTreeMap::new();
    for given in addresses {
        let Some(read) = read_value(given) else {
            continue;
        };
        if !read.block.as_ref().is_some_and(is_single_address) {
            continue;
        }
        let spellings = address_spellings(&read.value);
        for spelling in &spellings {
            address_of.insert(spelling.clone(), read.value.clone());
        }
        if is_hashing {
            address_of.insert(
                scrub_hash_token_of_ip(encryption_secret, &project, &read.value),
                read.value.clone(),
            );
            // A Named Attributes rule hashes an attribute's value as it was written, not as one
            // spelling of an address: the token of every spelling.
            for spelling in &spellings {
                address_of.insert(
                    scrub_hash_token(encryption_secret, &project, spelling),
                    read.value.clone(),
                );
            }
        }
    }
    SignedInMatch {
        address_of,
        range: None,
    }
}

/// What a record holding the address, or an address of the range, holds; or the range itself
/// when it is too wide to list (`getSecuritySignedInMatch`).
pub fn match_of(
    encryption_secret: &str,
    project_id: Uuid,
    value: &str,
    is_hashing: bool,
) -> SignedInMatch {
    let listed = read_value(value)
        .and_then(|read| read.block.map(|block| (read.value, block)))
        .and_then(|(value, block)| list_addresses(&value, &block));
    match listed {
        Some(addresses) => {
            match_of_addresses(encryption_secret, project_id, &addresses, is_hashing)
        }
        None => SignedInMatch {
            address_of: BTreeMap::new(),
            range: Some(value.to_string()),
        },
    }
}

/// A column, or one attribute, holding an address the match names; the list kept out of the
/// query's plan (`appendAddressCondition`).
fn push_address_condition(stmt: &mut Statement, expression: &Statement, matching: &SignedInMatch) {
    if let Some(range) = matching.range.as_ref() {
        stmt.append(&ip_in_any_range(expression, std::slice::from_ref(range)));
        return;
    }
    let values: Vec<String> = matching.address_of.keys().cloned().collect();
    stmt.append(expression);
    stmt.push_sql(" IN ");
    stmt.push_hex_set_param(&values);
}

/// The window's bounds on `column`.
fn push_window(stmt: &mut Statement, column: &str, since: DateTime<Utc>, until: DateTime<Utc>) {
    stmt.push_sql(&format!(" AND {column} >= "));
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    stmt.push_sql(&format!(" AND {column} <= "));
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(until));
}

/// How many sign-ins of the window kept no address: what a scrub rule hid in logs
/// (`buildHiddenSignInsStatement`).
pub fn hidden_sign_ins_statement(
    database: &str,
    project_id: Uuid,
    (since, until): Window,
) -> Statement {
    let mut stmt = Statement::from_sql("SELECT count() AS hidden FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    push_window(&mut stmt, "time", since, until);
    stmt.push_sql(" AND classUid = ");
    stmt.push_param(ChParamType::Int64, AUTHENTICATION_CLASS_UID.to_string());
    stmt.push_sql(" AND statusName = ");
    stmt.push_param(ChParamType::String, SUCCESS_STATUS_NAME);
    stmt.push_sql(" AND principalUser != '' AND principalIp = ''");
    stmt
}

/// A time ClickHouse wrote (`readClickhouseTime`): its own text, as UTC, or RFC 3339.
pub fn read_clickhouse_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some(time.with_timezone(&Utc));
    }
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f")
        .ok()
        .map(|naive| Utc.from_utc_datetime(&naive))
}

/// The users rows name, of a source (`readSignedInUsers`).
pub fn read_users(rows: &[Value], source: SignedInSource) -> Vec<SignedInUser> {
    rows.iter()
        .filter_map(|row| {
            let name = row.get("user")?.as_str()?.trim();
            (!name.is_empty()).then(|| SignedInUser {
                name: name.to_string(),
                source,
                last_seen_at: read_clickhouse_time(row.get("lastSeen")),
            })
        })
        .collect()
}

/// Each user once, of each source, the latest first (`dedupeSignedInUsers`).
pub fn dedupe_users(users: Vec<SignedInUser>) -> Vec<SignedInUser> {
    let mut kept: Vec<(String, SignedInUser)> = Vec::new();
    for user in users {
        let key = format!("{:?}|{}", user.source, user.name.to_lowercase());
        match kept.iter_mut().find(|(known, _)| *known == key) {
            Some((_, known)) => {
                let is_later = user.last_seen_at.is_some_and(|seen| {
                    known
                        .last_seen_at
                        .is_none_or(|known_seen| seen > known_seen)
                });
                if is_later {
                    *known = user;
                }
            }
            None => kept.push((key, user)),
        }
    }
    let mut users: Vec<SignedInUser> = kept.into_iter().map(|(_, user)| user).collect();
    users.sort_by_key(|user| {
        std::cmp::Reverse(user.last_seen_at.map_or(0, |seen| seen.timestamp_millis()))
    });
    users
}

/// A scrub rule as the check reads it (`AddressScrubRule`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressScrubRule {
    /// Its name.
    pub name: String,
    /// `ipAddress`, or `namedKeys`.
    pub pattern_type: String,
    /// `redact`, `mask` or `hash`.
    pub scrub_action: String,
    /// The parts of the record it runs over.
    pub fields_to_scrub: String,
}

/// Whether a rule's action leaves a token (`getScrubbedKindOfAction` is `Hashed`): an action
/// left empty, or one no engine knows, is Redact.
pub fn is_hashing_action(action: &str) -> bool {
    action.trim() == "hash"
}

/// Whether ingest runs a rule over a part of the record Security Events reads the client's address
/// from (`doesScrubRuleReach` over `SECURITY_EVENTS_ADDRESS_PLACES`): fields left empty are the
/// rule's default, and fields no engine knows reach nothing.
fn reaches_address_places(fields_to_scrub: &str, signal: Signal) -> bool {
    let saved = fields_to_scrub.trim();
    match signal {
        Signal::Trace => {
            let fields = if saved.is_empty() { "all" } else { saved };
            fields == "all" || fields == "attributes"
        }
        Signal::Log => {
            let fields = if saved.is_empty() { "both" } else { saved };
            matches!(fields, "both" | "body" | "attributes")
        }
    }
}

/// The first IP Address rule that redacts or masks a part of the record Security Events reads the
/// address from (`findScrubRuleHidingAddresses`). A Hash rule never does.
pub fn find_rule_hiding_addresses(
    rules: &[AddressScrubRule],
    signal: Signal,
) -> Option<&AddressScrubRule> {
    rules.iter().find(|rule| {
        rule.pattern_type.trim() == "ipAddress"
            && !is_hashing_action(&rule.scrub_action)
            && reaches_address_places(&rule.fields_to_scrub, signal)
    })
}

/// What the project's Named Attributes rules do to the attributes a client's address is read
/// from (`NamedAddressRules`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamedAddressRules {
    /// One that redacts or masks such an attribute.
    pub hiding: Option<AddressScrubRule>,
    /// Whether one hashes such an attribute.
    pub is_hashing: bool,
}

/// Of a project's Named Attributes rules, those that name an attribute a client's address is
/// read from in this kind of record (`findNamedAddressRules`).
pub fn find_named_address_rules(
    rules: &[(AddressScrubRule, Option<Value>)],
    signal: Signal,
) -> NamedAddressRules {
    let mut found = NamedAddressRules::default();
    let read = signal.address_attributes().all();
    for (rule, attribute_keys) in rules {
        if rule.pattern_type != "namedKeys" {
            continue;
        }
        let matcher = ScrubRuleKeyMatcher::new(&read_scrub_rule_keys(attribute_keys.as_ref()));
        if !read.iter().any(|attribute| matcher.matches(attribute)) {
            continue;
        }
        if is_hashing_action(&rule.scrub_action) {
            found.is_hashing = true;
        } else if found.hiding.is_none() {
            found.hiding = Some(rule.clone());
        }
    }
    found
}

/// What the project's IP Address scrub rules of a kind do, as the check needs them.
#[derive(Debug, Clone, Default)]
struct ScrubRulesRead {
    hiding: Option<AddressScrubRule>,
    is_hashing: bool,
    has_unkeyed_tokens: bool,
}

/// What the project's scrub rules let a check read since `since`, or why it cannot tell.
#[derive(Debug, Clone, Default)]
struct ScrubState {
    is_hashing: bool,
    hides_in_logs: bool,
    /// Why it cannot tell, given the value asked about.
    cannot_tell: Option<CannotTellReason>,
}

#[derive(Debug, Clone)]
enum CannotTellReason {
    HiddenByRule { rule_name: String, signal: Signal },
    UnkeyedTokens,
}

impl CannotTellReason {
    fn message(&self, value: &str) -> String {
        match self {
            Self::HiddenByRule { rule_name, signal } => {
                hidden_by_rule_message(value, rule_name, *signal)
            }
            Self::UnkeyedTokens => unkeyed_tokens_message(value),
        }
    }
}

/// What reads the records a check asks of: the project's scrub rules in PostgreSQL and its
/// requests and sign-ins in ClickHouse.
#[derive(Debug, Clone, Copy)]
pub struct SignedInReader<'a> {
    /// Where the scrub rules are.
    pub pool: &'a PgPool,
    /// Where the requests and sign-ins are.
    pub clickhouse: &'a ClickHouseClient,
    /// What keys a project's scrub tokens.
    pub encryption_secret: &'a str,
    /// The proxies the project trusts, as its events are read with.
    pub proxies: &'a TrustedProxies,
}

/// How long one read may take (`ADDRESS_REQUESTS_READ_LIMIT`), in seconds; then it fails.
const READ_LIMIT_IN_SECONDS: u32 = 30;

/// How long before failed sign-ins others from the address are of the same guessing: a detection
/// keeps the events of its rule's window, which may follow others.
const SAME_GUESSING_HOURS: i64 = 24;

/// How much of the last minutes Undo on doubt looks through for headers that name several
/// addresses: it asks every minute.
const DOUBT_HEADERS_MINUTES: i64 = 60;

impl SignedInReader<'_> {
    async fn rows(&self, statement: &Statement) -> Result<Vec<Value>, String> {
        self.rows_within(statement, READ_LIMIT_IN_SECONDS).await
    }

    async fn rows_within(&self, statement: &Statement, seconds: u32) -> Result<Vec<Value>, String> {
        let settings = QuerySettings {
            max_execution_time_secs: Some(seconds),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            ..QuerySettings::default()
        };
        self.clickhouse
            .query_readonly_statement_json_values(statement, &settings)
            .await
            .map_err(|error| error.to_string())
    }

    /// The project's enabled IP Address rules of a kind, in the order ingest runs them
    /// (`ScrubbedClientAddresses.getAddressScrubRules`), read as OneUptime.
    async fn address_rules(
        &self,
        project_id: Uuid,
        signal: Signal,
    ) -> Result<Vec<AddressScrubRule>, String> {
        let sql = format!(
            r#"SELECT "name", "patternType", "scrubAction", "fieldsToScrub"
               FROM "{}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE
                 AND "patternType" = 'ipAddress'
               ORDER BY {}
               LIMIT $2"#,
            signal.rules_table(),
            in_list_order(signal.rules_table())
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(LIMIT_PER_PROJECT)
            .fetch_all(self.pool)
            .await
            .map_err(|error| error.to_string())?;
        rows.iter()
            .map(|row| {
                Ok(AddressScrubRule {
                    name: row
                        .try_get::<Option<String>, _>("name")?
                        .unwrap_or_default(),
                    pattern_type: row
                        .try_get::<Option<String>, _>("patternType")?
                        .unwrap_or_default(),
                    scrub_action: row
                        .try_get::<Option<String>, _>("scrubAction")?
                        .unwrap_or_default(),
                    fields_to_scrub: row
                        .try_get::<Option<String>, _>("fieldsToScrub")?
                        .unwrap_or_default(),
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(|error| error.to_string())
    }

    /// Whether an IP Address rule of a kind that hashes addresses is older than keyed tokens.
    async fn has_unkeyed_tokens(&self, project_id: Uuid, signal: Signal) -> Result<bool, String> {
        let sql = format!(
            r#"SELECT "scrubAction", "createdAt"
               FROM "{}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "patternType" = 'ipAddress'
               LIMIT $2"#,
            signal.rules_table()
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(LIMIT_PER_PROJECT)
            .fetch_all(self.pool)
            .await
            .map_err(|error| error.to_string())?;
        let keyed_since = DateTime::from_timestamp(KEYED_SCRUB_TOKENS_SINCE_SECS, 0);
        Ok(rows.iter().any(|row| {
            let action: Option<String> = row.try_get("scrubAction").unwrap_or(None);
            let created: Option<DateTime<Utc>> = row.try_get("createdAt").unwrap_or(None);
            is_hashing_action(action.as_deref().unwrap_or_default())
                && created
                    .zip(keyed_since)
                    .is_some_and(|(at, since)| at < since)
        }))
    }

    /// The project's enabled Named Attributes rules of a kind.
    async fn named_rules(
        &self,
        project_id: Uuid,
        signal: Signal,
    ) -> Result<Vec<(AddressScrubRule, Option<Value>)>, String> {
        let sql = format!(
            r#"SELECT "name", "patternType", "scrubAction", "fieldsToScrub", "attributeKeys"
               FROM "{}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE
                 AND "patternType" = 'namedKeys'
               LIMIT $2"#,
            signal.rules_table()
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(LIMIT_PER_PROJECT)
            .fetch_all(self.pool)
            .await
            .map_err(|error| error.to_string())?;
        rows.iter()
            .map(|row| {
                Ok((
                    AddressScrubRule {
                        name: row
                            .try_get::<Option<String>, _>("name")?
                            .unwrap_or_default(),
                        pattern_type: row
                            .try_get::<Option<String>, _>("patternType")?
                            .unwrap_or_default(),
                        scrub_action: row
                            .try_get::<Option<String>, _>("scrubAction")?
                            .unwrap_or_default(),
                        fields_to_scrub: row
                            .try_get::<Option<String>, _>("fieldsToScrub")?
                            .unwrap_or_default(),
                    },
                    row.try_get::<Option<Value>, _>("attributeKeys")?,
                ))
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(|error| error.to_string())
    }

    /// What the project's IP Address scrub rules of a kind do (`readScrubRules`).
    async fn scrub_rules(
        &self,
        project_id: Uuid,
        signal: Signal,
    ) -> Result<ScrubRulesRead, String> {
        let rules = self.address_rules(project_id, signal).await?;
        let hashing = rules
            .iter()
            .any(|rule| is_hashing_action(&rule.scrub_action));
        let has_unkeyed_tokens = if hashing {
            self.has_unkeyed_tokens(project_id, signal).await?
        } else {
            false
        };
        let named = find_named_address_rules(&self.named_rules(project_id, signal).await?, signal);
        Ok(ScrubRulesRead {
            hiding: find_rule_hiding_addresses(&rules, signal)
                .cloned()
                .or(named.hiding),
            is_hashing: hashing || named.is_hashing,
            has_unkeyed_tokens,
        })
    }

    /// What the project's scrub rules let a check read since `since` (`readScrubState`).
    async fn scrub_state(
        &self,
        project_id: Uuid,
        since: DateTime<Utc>,
    ) -> Result<ScrubState, String> {
        let logs = self.scrub_rules(project_id, Signal::Log).await?;
        let traces = self.scrub_rules(project_id, Signal::Trace).await?;
        for (signal, rules) in [(Signal::Log, &logs), (Signal::Trace, &traces)] {
            if let Some(hiding) = rules.hiding.as_ref() {
                let rule_name = if hiding.name.is_empty() {
                    "without a name".to_string()
                } else {
                    hiding.name.clone()
                };
                return Ok(ScrubState {
                    is_hashing: false,
                    hides_in_logs: true,
                    cannot_tell: Some(CannotTellReason::HiddenByRule { rule_name, signal }),
                });
            }
        }
        let keyed_since = DateTime::from_timestamp(KEYED_SCRUB_TOKENS_SINCE_SECS, 0);
        if (logs.has_unkeyed_tokens || traces.has_unkeyed_tokens)
            && keyed_since.is_some_and(|keyed| since < keyed)
        {
            return Ok(ScrubState {
                is_hashing: true,
                hides_in_logs: true,
                cannot_tell: Some(CannotTellReason::UnkeyedTokens),
            });
        }
        Ok(ScrubState {
            is_hashing: logs.is_hashing || traces.is_hashing,
            hides_in_logs: logs.is_hashing,
            cannot_tell: None,
        })
    }

    /// The users an index finds with the addresses over the window: on requests that hold one as
    /// a value of its own, and signing in.
    async fn seen(
        &self,
        project_id: Uuid,
        matching: &SignedInMatch,
        window: Window,
    ) -> Result<Vec<Seen>, String> {
        let mut seen = self.requests_by_value(project_id, matching, window).await?;
        seen.extend(self.sign_ins(project_id, matching, window, &[]).await?);
        Ok(seen)
    }

    async fn sign_ins(
        &self,
        project_id: Uuid,
        matching: &SignedInMatch,
        window: Window,
        left_out: &[Window],
    ) -> Result<Vec<Seen>, String> {
        let database = self.clickhouse.database();
        let rows = self
            .rows(&users_statement(
                database, project_id, matching, window, left_out,
            ))
            .await?;
        let source = SignedInSource::IdentityProvider;
        Ok(read_seen(&rows, source, matching, self.proxies))
    }

    /// The sign-ins that worked in the windows, each with whether it ended a run of failed ones.
    async fn counted_sign_ins(
        &self,
        project_id: Uuid,
        matching: &SignedInMatch,
        windows: &[Window],
    ) -> Result<Vec<SignIn>, String> {
        let database = self.clickhouse.database();
        let Some(statement) = counted_statement(database, project_id, matching, windows) else {
            return Ok(Vec::new());
        };
        Ok(read_counted(&self.rows(&statement).await?, matching))
    }

    async fn has_hidden_sign_ins(&self, project_id: Uuid, window: Window) -> Result<bool, String> {
        let database = self.clickhouse.database();
        let rows = self
            .rows(&hidden_sign_ins_statement(database, project_id, window))
            .await?;
        let hidden = rows.first().and_then(|row| row.get("hidden"));
        Ok(hidden.is_some_and(|hidden| {
            let count = hidden.as_u64();
            count.or_else(|| hidden.as_str()?.parse().ok()) > Some(0)
        }))
    }

    /// Why nobody found does not mean that no signed-in user used `value`, when it does not.
    async fn why_unsure(
        &self,
        project_id: Uuid,
        value: &str,
        window: Window,
        (scrub, look): (&ScrubState, &HeaderLook),
        named: &[SignedInUser],
    ) -> Result<Option<String>, String> {
        if scrub.hides_in_logs && self.has_hidden_sign_ins(project_id, window).await? {
            return Ok(Some(sign_ins_hidden_message(value)));
        }
        if !named.is_empty() {
            return Ok(Some(only_named_message(value, named)));
        }
        let sample = self.sample_requests(project_id, window).await?;
        Ok(sample.why_unsure(look).map(|message| message(value)))
    }

    async fn read_check(
        &self,
        project_id: Uuid,
        value: &str,
        window: Window,
        is_decision: bool,
    ) -> Result<SignedInCheck, String> {
        let scrub = self.scrub_state(project_id, window.0).await?;
        let matching = match self.matching_of(project_id, value, &scrub) {
            Ok(matching) => matching,
            Err(reason) => return Ok(SignedInCheck::CannotTell(reason)),
        };
        let mut seen = self.seen(project_id, &matching, window).await?;
        let mut look = HeaderLook::default();
        if !seen.iter().any(|seen| seen.is_own) {
            look = if is_decision {
                self.kept_look_through_headers(project_id, value, scrub.is_hashing, window)
                    .await
            } else {
                self.look_through_headers(project_id, &matching, window, LookUntil::Used)
                    .await
            };
            seen.extend(look.seen_of(&matching));
        }
        let (used, named): (Vec<Seen>, Vec<Seen>) = seen.into_iter().partition(|seen| seen.is_own);
        if !used.is_empty() {
            return Ok(SignedInCheck::SignedIn(users_of(used)));
        }
        let named = users_of(named);
        let why = self
            .why_unsure(project_id, value, window, (&scrub, &look), &named)
            .await?;
        Ok(why.map_or(SignedInCheck::None, SignedInCheck::CannotTell))
    }

    /// What a record holding `value` holds, or why it cannot be told.
    fn matching_of(
        &self,
        project_id: Uuid,
        value: &str,
        scrub: &ScrubState,
    ) -> Result<SignedInMatch, String> {
        if let Some(reason) = scrub.cannot_tell.as_ref() {
            return Err(reason.message(value));
        }
        let matching = match_of(self.encryption_secret, project_id, value, scrub.is_hashing);
        if matching.range.is_some() && scrub.is_hashing {
            return Err(range_too_wide_to_hash_message(value));
        }
        Ok(matching)
    }

    /// Whether a signed-in user used the address, or an address of the range, since `since`, and
    /// who (`SecuritySignedInAddresses.check`). Never fails: a read that fails is `CannotTell`.
    pub async fn check(
        &self,
        project_id: Uuid,
        value: &str,
        now: DateTime<Utc>,
        since: DateTime<Utc>,
    ) -> SignedInCheck {
        let Some(read) = read_value(value) else {
            return SignedInCheck::CannotTell(not_an_address_message(value));
        };
        let check = self.read_check(project_id, &read.value, (since, now), false);
        check.await.unwrap_or_else(|error| {
            tracing::warn!(%project_id, value = %read.value, %error, "SecuritySignedInAddresses: could not tell who used the address");
            SignedInCheck::CannotTell(read_failed_message(&read.value))
        })
    }

    /// Whether a signed-in user used one address a policy decides about, as [`read_value`] reads
    /// it. A project's decisions share one look through the forwarding headers.
    ///
    /// # Errors
    ///
    /// When the requests and sign-ins could not be read.
    pub(super) async fn check_for_decision(
        &self,
        project_id: Uuid,
        value: &str,
        window: Window,
    ) -> Result<SignedInCheck, String> {
        self.read_check(project_id, value, window, true).await
    }

    /// Whether a signed-in user used an address before the failed sign-ins from it began, and
    /// whose sign-in ended them. Of what came since, a sign-in that ended a run of failed ones,
    /// and what followed it, says nothing of who works there; for anybody else OneUptime cannot
    /// tell.
    ///
    /// # Errors
    ///
    /// When the requests and sign-ins could not be read.
    pub(super) async fn check_attacked(
        &self,
        project_id: Uuid,
        value: &str,
        (since, now): Window,
        failed: &FailedSignIns,
    ) -> Result<AttackedCheck, String> {
        let scrub = self.scrub_state(project_id, since).await?;
        let secret = self.encryption_secret;
        let matching = match_of(secret, project_id, value, scrub.is_hashing);
        let before = failed.began_at - Duration::milliseconds(1);
        let mut earlier = failed.earlier.clone();
        earlier.push((
            failed.began_at - Duration::hours(SAME_GUESSING_HOURS),
            before,
        ));
        let mut windows: Vec<Window> = earlier
            .iter()
            .map(|(from, to)| (failures_from(*from), *to))
            .collect();
        windows.push((failures_from(failed.began_at), now));
        let counted = self.counted_sign_ins(project_id, &matching, &windows);
        let run = RunOfSignIns::of(counted.await?, failed.began_at, &earlier);
        let check = match self.matching_of(project_id, value, &scrub) {
            Ok(matching) => {
                let sign_ins = self
                    .sign_ins(project_id, &matching, (since, before), &earlier)
                    .await?;
                self.read_attacked(
                    project_id,
                    value,
                    (since, now),
                    (&matching, &scrub),
                    (&run, sign_ins),
                )
                .await?
            }
            Err(reason) => SignedInCheck::CannotTell(reason),
        };
        Ok(AttackedCheck {
            check,
            guessed: run.guessed,
        })
    }

    async fn read_attacked(
        &self,
        project_id: Uuid,
        value: &str,
        (since, now): Window,
        (matching, scrub): (&SignedInMatch, &ScrubState),
        (run, sign_ins): (&RunOfSignIns, Vec<Seen>),
    ) -> Result<SignedInCheck, String> {
        let is_guessed = !run.guessed.is_empty();
        let mut used: Vec<Seen> = Vec::new();
        let mut unsure: Vec<SignedInUser> = Vec::new();
        let mut named: Vec<SignedInUser> = Vec::new();
        for seen in sign_ins.into_iter().chain(run.clean_before(value)) {
            if !run.may_be_guesser(&seen) {
                used.push(seen);
            } else if !is_guessed {
                unsure.push(seen.user);
            }
        }
        for seen in run.clean_since(value) {
            if !is_guessed || !run.may_be_guesser(&seen) {
                unsure.push(seen.user);
            }
        }
        // Requests count until a password was guessed: from then on they may be its guesser's.
        let until = run.first_guess_at.unwrap_or(run.began_at);
        let until = until.min(run.began_at);
        let before = (since, until - Duration::milliseconds(1));
        let mut requests = self.requests_by_value(project_id, matching, before).await?;
        let mut look = HeaderLook::default();
        if used.is_empty() && !requests.iter().any(|seen| seen.is_own) {
            let after = self.requests_by_value(project_id, matching, (until, now));
            requests.extend(after.await?);
            look = self
                .kept_look_through_headers(project_id, value, scrub.is_hashing, (since, now))
                .await;
            requests.extend(look.seen_of(matching));
        }
        for seen in requests {
            let at = seen.first_seen_at.unwrap_or(now);
            if !seen.is_own {
                named.push(seen.user);
            } else if at < until {
                used.push(seen);
            } else if !is_guessed || run.first_guess_at.is_none_or(|guess| at < guess) {
                unsure.push(seen.user);
            }
        }
        if !used.is_empty() {
            return Ok(SignedInCheck::SignedIn(users_of(used)));
        }
        let named = dedupe_users(named);
        let why = self
            .why_unsure(project_id, value, (since, now), (scrub, &look), &named)
            .await?;
        if let Some(why) = why {
            return Ok(SignedInCheck::CannotTell(why));
        }
        if unsure.is_empty() {
            return Ok(SignedInCheck::None);
        }
        let why = only_since_message(value, &dedupe_users(unsure));
        Ok(SignedInCheck::CannotTell(why))
    }

    async fn read_many(
        &self,
        project_id: Uuid,
        since_of: &BTreeMap<String, DateTime<Utc>>,
        window: Window,
        named: &str,
    ) -> Result<SignedInManyCheck, String> {
        let scrub = self.scrub_state(project_id, window.0).await?;
        if let Some(reason) = scrub.cannot_tell.as_ref() {
            return Ok(SignedInManyCheck::unknown(reason.message(named)));
        }
        let matching_of = |addresses: &[String]| {
            let secret = self.encryption_secret;
            match_of_addresses(secret, project_id, addresses, scrub.is_hashing)
        };
        let asked: Vec<String> = since_of.keys().cloned().collect();
        let mut seen = self.seen(project_id, &matching_of(&asked), window).await?;
        seen.retain(|seen| is_since(seen, since_of));
        let mut found = SignedInManyCheck::default();
        let used: BTreeSet<&String> = own_addresses(&seen);
        let left: Vec<String> = asked
            .iter()
            .filter(|address| !used.contains(address))
            .cloned()
            .collect();
        if !left.is_empty() {
            let look = self
                .look_through_headers(project_id, &matching_of(&left), window, LookUntil::Used)
                .await;
            let since = look.seen.iter().filter(|seen| is_since(seen, since_of));
            seen.extend(since.cloned());
            found.unknown_reason = self
                .why_unsure(project_id, named, window, (&scrub, &look), &[])
                .await?;
        }
        let (used, only_named): (Vec<Seen>, Vec<Seen>) =
            seen.into_iter().partition(|seen| seen.is_own);
        found.users = by_address(used);
        for (address, users) in by_address(only_named) {
            if !found.users.contains_key(&address) {
                let why = only_named_message(&address, &users);
                found.unsure.insert(address, why);
            }
        }
        Ok(found)
    }

    /// Who used each of many addresses since its own moment, with one read per source: the
    /// addresses no signed-in user used are left out of the answer, those of which it cannot
    /// tell are named with why, and `unknown_reason` says when a rule or a read keeps OneUptime
    /// from telling at all. At most 1000 addresses; ranges are asked of [`Self::check`]
    /// (`SecuritySignedInAddresses.checkMany`). Never fails.
    pub async fn check_many(
        &self,
        project_id: Uuid,
        addresses: &[(String, DateTime<Utc>)],
        now: DateTime<Utc>,
    ) -> SignedInManyCheck {
        let since_of = moments_of(addresses);
        let Some(since) = since_of.values().min().copied() else {
            return SignedInManyCheck::default();
        };
        let named = since_of.keys().cloned().collect::<Vec<_>>().join(", ");
        let read = self.read_many(project_id, &since_of, (since, now), &named);
        read.await.unwrap_or_else(|error| {
            tracing::warn!(%project_id, %error, "SecuritySignedInAddresses: could not tell who used the addresses");
            SignedInManyCheck::unknown(read_failed_message(&named))
        })
    }

    /// Who was seen from each of many addresses since its own moment, of those it can tell of;
    /// asked every minute.
    ///
    /// # Errors
    ///
    /// What keeps OneUptime from telling: a scrub rule, or a read that failed.
    pub async fn seen_since(
        &self,
        project_id: Uuid,
        addresses: &[(String, DateTime<Utc>)],
        now: DateTime<Utc>,
    ) -> Result<BTreeMap<String, Vec<SignedInUser>>, String> {
        let since_of = moments_of(addresses);
        let Some(since) = since_of.values().min().copied() else {
            return Ok(BTreeMap::new());
        };
        let asked: Vec<String> = since_of.keys().cloned().collect();
        let scrub = self.scrub_state(project_id, since).await?;
        if let Some(reason) = scrub.cannot_tell.as_ref() {
            return Err(reason.message(&asked.join(", ")));
        }
        let secret = self.encryption_secret;
        let matching = match_of_addresses(secret, project_id, &asked, scrub.is_hashing);
        let mut seen = self.seen(project_id, &matching, (since, now)).await?;
        let lately = (now - Duration::minutes(DOUBT_HEADERS_MINUTES)).max(since);
        let look = self
            .look_through_headers(project_id, &matching, (lately, now), LookUntil::Used)
            .await;
        seen.extend(look.seen);
        seen.retain(|seen| seen.is_own && is_since(seen, &since_of));
        Ok(by_address(seen))
    }

    /// Of the users seen from an address since `since`, those who work from there for all
    /// OneUptime can tell. Once a sign-in ended a run of failed ones from it - those that began at
    /// `from`, or others of the day before - every request, and that user's own sign-ins, may be
    /// whoever guessed the password.
    ///
    /// # Errors
    ///
    /// The sign-ins could not be read.
    pub async fn without_guessed(
        &self,
        project_id: Uuid,
        address: &str,
        (from, since, now): (DateTime<Utc>, DateTime<Utc>, DateTime<Utc>),
        seen: Vec<SignedInUser>,
    ) -> Result<Vec<SignedInUser>, String> {
        let from = from - Duration::hours(SAME_GUESSING_HOURS);
        let scrub = self.scrub_state(project_id, from).await?;
        let secret = self.encryption_secret;
        let matching = match_of(secret, project_id, address, scrub.is_hashing);
        let counted = self
            .counted_sign_ins(project_id, &matching, &[(failures_from(from), now)])
            .await?;
        let run = RunOfSignIns::of(counted, from, &[]);
        if run.guessed.is_empty() {
            return Ok(seen);
        }
        let clean = run.clean_since(address).into_iter().filter(|seen| {
            seen.user.last_seen_at.is_some_and(|at| at >= since) && !run.may_be_guesser(seen)
        });
        Ok(users_of(clean.collect()))
    }
}

/// The sign-ins around the failed ones a detection is about.
struct RunOfSignIns {
    /// When the detection's failed ones began.
    began_at: DateTime<Utc>,
    /// Those that ended no run of failed ones, before the detection's began and since.
    clean: (Vec<SignIn>, Vec<SignIn>),
    /// Whose sign-in ended the detection's run.
    guessed: Vec<SignedInUser>,
    /// When a sign-in first ended this run, or an earlier one a policy acted on.
    first_guess_at: Option<DateTime<Utc>>,
    guessers: BTreeSet<String>,
}

impl RunOfSignIns {
    fn of(counted: Vec<SignIn>, began_at: DateTime<Utc>, earlier: &[Window]) -> Self {
        let mut run = Self {
            began_at,
            clean: (Vec::new(), Vec::new()),
            guessed: Vec::new(),
            first_guess_at: None,
            guessers: BTreeSet::new(),
        };
        for sign_in in counted {
            let Some(at) = sign_in.first_seen_at else {
                continue;
            };
            let is_since = at >= began_at;
            let is_earlier = earlier.iter().any(|(from, to)| *from <= at && at <= *to);
            if !is_since && !is_earlier {
                continue;
            }
            if sign_in.is_guessed {
                run.first_guess_at = Some(run.first_guess_at.map_or(at, |first| first.min(at)));
                run.guessers.insert(sign_in.user.name.to_lowercase());
                if is_since {
                    run.guessed.push(sign_in.user);
                }
            } else if is_since {
                run.clean.1.push(sign_in);
            } else {
                run.clean.0.push(sign_in);
            }
        }
        run.guessed = dedupe_users(run.guessed);
        run
    }

    fn clean_before(&self, address: &str) -> Vec<Seen> {
        seen_signing_in(&self.clean.0, address)
    }

    fn clean_since(&self, address: &str) -> Vec<Seen> {
        seen_signing_in(&self.clean.1, address)
    }

    /// Whether a sign-in may be of whoever guessed its password before.
    fn may_be_guesser(&self, seen: &Seen) -> bool {
        self.guessers.contains(&seen.user.name.to_lowercase())
            && self
                .first_guess_at
                .zip(seen.first_seen_at)
                .is_none_or(|(guess, at)| at >= guess)
    }
}

fn seen_signing_in(sign_ins: &[SignIn], address: &str) -> Vec<Seen> {
    let seen = sign_ins.iter().map(|sign_in| Seen {
        address: address.to_string(),
        user: sign_in.user.clone(),
        first_seen_at: sign_in.first_seen_at,
        is_own: true,
    });
    seen.collect()
}

/// Who was seen, the latest first, at most five of each source.
fn users_of(seen: Vec<Seen>) -> Vec<SignedInUser> {
    let mut named: BTreeMap<SignedInSource, usize> = BTreeMap::new();
    let mut users = dedupe_users(seen.into_iter().map(|seen| seen.user).collect());
    users.retain(|user| {
        let count = named.entry(user.source).or_default();
        *count += 1;
        *count <= MAX_USERS
    });
    users
}

/// Each address, as blocks are written, with the moment it is asked about.
fn moments_of(addresses: &[(String, DateTime<Utc>)]) -> BTreeMap<String, DateTime<Utc>> {
    let mut since_of: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();
    for (value, since) in addresses.iter().take(MAX_ADDRESSES) {
        let Some(read) = read_value(value) else {
            continue;
        };
        if !read.block.as_ref().is_some_and(is_single_address) {
            continue;
        }
        let known = since_of.entry(read.value).or_insert(*since);
        *known = (*known).min(*since);
    }
    since_of
}

fn is_since(seen: &Seen, since_of: &BTreeMap<String, DateTime<Utc>>) -> bool {
    since_of
        .get(&seen.address)
        .zip(seen.user.last_seen_at)
        .is_some_and(|(since, at)| at >= *since)
}

fn own_addresses(seen: &[Seen]) -> BTreeSet<&String> {
    let own = seen.iter().filter(|seen| seen.is_own);
    own.map(|seen| &seen.address).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_address_is_matched_as_every_source_writes_it_and_as_its_tokens() {
        assert_eq!(
            address_spellings("35.205.11.131"),
            ["35.205.11.131", "::ffff:35.205.11.131"]
        );
        assert_eq!(
            address_spellings("2001:DB8::1"),
            [
                "2001:db8::1",
                "2001:0db8:0000:0000:0000:0000:0000:0001",
                "2001:db8:0:0:0:0:0:1",
                "2001:DB8::1",
                "2001:0DB8:0000:0000:0000:0000:0000:0001",
                "2001:DB8:0:0:0:0:0:1",
            ]
        );
        assert!(address_spellings("35.205.11.0/24").is_empty());
        let project = Uuid::nil();
        let plain = match_of("secret", project, "35.205.11.131", false);
        assert_eq!(plain.address_of.len(), 2);
        let hashed = match_of("secret", project, "35.205.11.131", true);
        let token = scrub_hash_token_of_ip("secret", &project.to_string(), "35.205.11.131");
        assert_eq!(
            hashed.address_of.get(&token).map(String::as_str),
            Some("35.205.11.131")
        );
        // A /30 is listed address by address; a /16 is matched as a range.
        assert_eq!(
            match_of("secret", project, "203.0.113.8/30", false)
                .address_of
                .len(),
            8
        );
        assert_eq!(
            match_of("secret", project, "203.0.0.0/16", false)
                .range
                .as_deref(),
            Some("203.0.0.0/16")
        );
    }

    #[test]
    fn a_rule_that_redacts_addresses_where_security_events_reads_them_hides_them() {
        let rule = |action: &str, fields: &str| AddressScrubRule {
            name: "Rule".to_string(),
            pattern_type: "ipAddress".to_string(),
            scrub_action: action.to_string(),
            fields_to_scrub: fields.to_string(),
        };
        assert!(find_rule_hiding_addresses(&[rule("redact", "")], Signal::Log).is_some());
        assert!(find_rule_hiding_addresses(&[rule("", "body")], Signal::Log).is_some());
        assert!(find_rule_hiding_addresses(&[rule("mask", "name")], Signal::Trace).is_none());
        assert!(find_rule_hiding_addresses(&[rule("hash", "")], Signal::Trace).is_none());
        let named = AddressScrubRule {
            pattern_type: "namedKeys".to_string(),
            ..rule("mask", "")
        };
        let found =
            find_named_address_rules(&[(named.clone(), Some(json!(["client"])))], Signal::Trace);
        assert_eq!(found.hiding, Some(named.clone()));
        let found = find_named_address_rules(&[(named, Some(json!(["user.email"])))], Signal::Log);
        assert_eq!(found, NamedAddressRules::default());
    }

    #[test]
    fn users_are_named_once_each_the_latest_first() {
        let rows = vec![
            json!({ "user": "jane@example.com", "lastSeen": "2026-12-18 10:00:00.000000000" }),
            json!({ "user": "JANE@example.com", "lastSeen": "2026-12-19 10:00:00.000000000" }),
            json!({ "user": "bob", "lastSeen": "2026-12-17T10:00:00Z" }),
            json!({ "user": "  ", "lastSeen": "2026-12-19 10:00:00" }),
        ];
        let users = dedupe_users(read_users(&rows, SignedInSource::Requests));
        assert_eq!(
            users
                .iter()
                .map(|user| user.name.as_str())
                .collect::<Vec<_>>(),
            ["JANE@example.com", "bob"]
        );
    }
}
