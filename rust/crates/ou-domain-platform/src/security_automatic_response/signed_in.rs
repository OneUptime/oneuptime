//! Has a signed-in user used this address, or an address of this range, lately - and who?
//! (Node's `Server/Utils/SecurityAutomaticResponse/SecuritySignedInAddresses.ts`.)
//!
//! An automatic response never blocks an address a signed-in user has used in the last 30 days:
//! an office's NAT, a customer's proxy and a person's home address are all shared with someone
//! signed in. Two places say a signed-in user was there:
//!
//! - the user ids the project's app records on its requests: a server span's, or a log line's,
//!   `enduser.id` (or `user.id`), with the client address it came from;
//! - its identity provider's sign-ins, as Security Events stores them: a successful
//!   authentication (OCSF class 3002) naming a user, from the address.
//!
//! A Hash scrub rule writes an address as its project's keyed token, which this check works out
//! for the address itself and looks for beside it - so hashing hides nobody. Nothing else can be
//! matched: a Redact or Mask rule leaves no address, a Hash rule made before tokens were keyed
//! wrote tokens nobody can work out again, an identity provider's sign-in read from logs whose
//! address a rule hid has no address left, and a range too wide to list cannot be hashed. In each
//! case - and whenever a read fails - the answer is `CannotTell`, with why: the caller leaves the
//! address for a person.

use super::repeat_offenders::list_addresses;
use crate::security_data_hooks::network_address_block::{is_single_address, AddressFamily};
use crate::security_data_hooks::security_block_rules::read_value;
use crate::security_value_match::ip_in_any_range;
use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use ou_analytics_api::hashed_address::scrub_hash_token_of_ip;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
    TimeoutOverflowMode,
};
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

/// The span attributes a visitor's address is read from (`SPAN_CLIENT_ADDRESS_ATTRIBUTES`).
pub const SPAN_CLIENT_ADDRESS_ATTRIBUTES: [&str; 2] = ["client.address", "http.client_ip"];

/// The log attributes a visitor's address is read from (`LOG_CLIENT_ADDRESS_ATTRIBUTES`).
pub const LOG_CLIENT_ADDRESS_ATTRIBUTES: [&str; 4] = [
    "client.address",
    "http.client_ip",
    "remote_addr",
    "client_ip",
];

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

    fn address_attributes(self) -> &'static [&'static str] {
        match self {
            Self::Log => &LOG_CLIENT_ADDRESS_ATTRIBUTES,
            Self::Trace => &SPAN_CLIENT_ADDRESS_ATTRIBUTES,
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

/// What [`check_many`] found (`SecuritySignedInManyCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignedInManyCheck {
    /// The addresses a signed-in user used since their moments, with who; others are left out.
    SignedIn(BTreeMap<String, Vec<SignedInUser>>),
    /// OneUptime could not tell for any of them, and why.
    CannotTell(String),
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

/// An address's spellings as sources write it: as blocks write it, an IPv4 one also as IPv6
/// maps it, an IPv6 one also expanded and in capitals (`getSecurityAddressSpellings`).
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
        let expanded = block
            .groups
            .iter()
            .map(|group| format!("{group:04x}"))
            .collect::<Vec<_>>()
            .join(":");
        add(expanded.clone());
        add(read.value.to_uppercase());
        add(expanded.to_uppercase());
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

/// A record's attribute.
fn attribute(name: &str) -> Statement {
    let mut stmt = Statement::from_sql("attributes[");
    stmt.push_param(ChParamType::String, name);
    stmt.push_sql("]");
    stmt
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

/// The users an app's requests from the addresses named over the window, the latest first:
/// server spans or log lines, by the attributes each records its client address under. By
/// address, each row also names the address columns it was read from
/// (`buildSignedInRequestsStatement`).
pub fn requests_statement(
    database: &str,
    project_id: Uuid,
    matching: &SignedInMatch,
    (since, until): (DateTime<Utc>, DateTime<Utc>),
    signal: Signal,
    by_address: bool,
) -> Statement {
    let is_trace = signal == Signal::Trace;
    let time_column = if is_trace { "startTime" } else { "time" };
    let address_attributes = signal.address_attributes();
    let mut stmt = Statement::from_sql("SELECT if(");
    stmt.append(&attribute(SIGNED_IN_USER_ATTRIBUTES[0]));
    stmt.push_sql(" != '', ");
    stmt.append(&attribute(SIGNED_IN_USER_ATTRIBUTES[0]));
    stmt.push_sql(", ");
    stmt.append(&attribute(SIGNED_IN_USER_ATTRIBUTES[1]));
    stmt.push_sql(&format!(") AS user, max({time_column}) AS lastSeen"));
    if by_address {
        for (index, name) in address_attributes.iter().enumerate() {
            stmt.push_sql(", ");
            stmt.append(&attribute(name));
            stmt.push_sql(&format!(" AS address{index}"));
        }
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(if is_trace {
        ".SpanItemV3"
    } else {
        ".LogItemV3"
    });
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    push_window(&mut stmt, time_column, since, until);
    if is_trace {
        stmt.push_sql(" AND kind = ");
        stmt.push_param(ChParamType::String, "SPAN_KIND_SERVER");
    }
    stmt.push_sql(" AND (");
    for (index, name) in SIGNED_IN_USER_ATTRIBUTES.iter().enumerate() {
        if index > 0 {
            stmt.push_sql(" OR ");
        }
        stmt.append(&attribute(name));
        stmt.push_sql(" != ''");
    }
    stmt.push_sql(") AND (");
    for (index, name) in address_attributes.iter().enumerate() {
        if index > 0 {
            stmt.push_sql(" OR ");
        }
        push_address_condition(&mut stmt, &attribute(name), matching);
    }
    stmt.push_sql(") GROUP BY user");
    if by_address {
        for index in 0..address_attributes.len() {
            stmt.push_sql(&format!(", address{index}"));
        }
    }
    stmt.push_sql(&format!(
        " ORDER BY lastSeen DESC LIMIT {}",
        if by_address { MAX_ROWS } else { MAX_USERS }
    ));
    stmt
}

/// The users who signed in to the identity provider from the addresses over the window, the
/// latest first (`buildSignedInSignInsStatement`).
pub fn sign_ins_statement(
    database: &str,
    project_id: Uuid,
    matching: &SignedInMatch,
    (since, until): (DateTime<Utc>, DateTime<Utc>),
    by_address: bool,
) -> Statement {
    let mut stmt = Statement::from_sql("SELECT principalUser AS user, max(time) AS lastSeen");
    if by_address {
        stmt.push_sql(", principalIp AS address0");
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    push_window(&mut stmt, "time", since, until);
    stmt.push_sql(" AND classUid = ");
    stmt.push_param(ChParamType::Int64, AUTHENTICATION_CLASS_UID.to_string());
    stmt.push_sql(" AND statusName = ");
    stmt.push_param(ChParamType::String, SUCCESS_STATUS_NAME);
    stmt.push_sql(" AND principalUser != '' AND ");
    push_address_condition(&mut stmt, &Statement::from_sql("principalIp"), matching);
    stmt.push_sql(&if by_address {
        format!(" GROUP BY user, address0 ORDER BY lastSeen DESC LIMIT {MAX_ROWS}")
    } else {
        format!(" GROUP BY user ORDER BY lastSeen DESC LIMIT {MAX_USERS}")
    });
    stmt
}

/// How many sign-ins of the window kept no address: what a scrub rule hid in logs
/// (`buildHiddenSignInsStatement`).
pub fn hidden_sign_ins_statement(
    database: &str,
    project_id: Uuid,
    (since, until): (DateTime<Utc>, DateTime<Utc>),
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

/// The users rows name, by the address each row's address columns point back at: a row read
/// from several columns counts for each address it names (`readSignedInUsersByAddress`).
pub fn read_users_by_address(
    rows: &[Value],
    source: SignedInSource,
    matching: &SignedInMatch,
) -> BTreeMap<String, Vec<SignedInUser>> {
    let mut by_address: BTreeMap<String, Vec<SignedInUser>> = BTreeMap::new();
    for row in rows {
        let Some(user) = read_users(std::slice::from_ref(row), source)
            .into_iter()
            .next()
        else {
            continue;
        };
        let Some(record) = row.as_object() else {
            continue;
        };
        let addresses: BTreeSet<&String> = record
            .iter()
            .filter(|(key, _)| key.starts_with("address"))
            .filter_map(|(_, value)| value.as_str())
            .filter_map(|value| matching.address_of.get(value.trim()))
            .collect();
        for address in addresses {
            by_address
                .entry(address.clone())
                .or_default()
                .push(user.clone());
        }
    }
    by_address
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
    for (rule, attribute_keys) in rules {
        if rule.pattern_type != "namedKeys" {
            continue;
        }
        let matcher = ScrubRuleKeyMatcher::new(&read_scrub_rule_keys(attribute_keys.as_ref()));
        if !signal
            .address_attributes()
            .iter()
            .any(|attribute| matcher.matches(attribute))
        {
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
}

/// How long one read may take (`ADDRESS_REQUESTS_READ_LIMIT`): 30 seconds, then it fails.
fn read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(30),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}

impl SignedInReader<'_> {
    async fn rows(&self, statement: &Statement) -> Result<Vec<Value>, String> {
        self.clickhouse
            .query_readonly_statement_json_values(statement, &read_settings())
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
               ORDER BY "sortOrder" ASC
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

    /// [`Self::check`] of an address as [`read_value`] reads it.
    ///
    /// # Errors
    ///
    /// When the requests and sign-ins could not be read.
    pub(super) async fn read_check(
        &self,
        project_id: Uuid,
        value: &str,
        (since, now): (DateTime<Utc>, DateTime<Utc>),
    ) -> Result<SignedInCheck, String> {
        let scrub = self.scrub_state(project_id, since).await?;
        if let Some(reason) = scrub.cannot_tell.as_ref() {
            return Ok(SignedInCheck::CannotTell(reason.message(value)));
        }
        let matching = match_of(self.encryption_secret, project_id, value, scrub.is_hashing);
        if matching.range.is_some() && scrub.is_hashing {
            return Ok(SignedInCheck::CannotTell(range_too_wide_to_hash_message(
                value,
            )));
        }
        let database = self.clickhouse.database();
        let window = (since, now);
        let spans = self
            .rows(&requests_statement(
                database,
                project_id,
                &matching,
                window,
                Signal::Trace,
                false,
            ))
            .await?;
        let logs = self
            .rows(&requests_statement(
                database,
                project_id,
                &matching,
                window,
                Signal::Log,
                false,
            ))
            .await?;
        let sign_ins = self
            .rows(&sign_ins_statement(
                database, project_id, &matching, window, false,
            ))
            .await?;
        let hidden = if scrub.hides_in_logs {
            self.rows(&hidden_sign_ins_statement(database, project_id, window))
                .await?
                .first()
                .and_then(|row| row.get("hidden"))
                .and_then(|hidden| {
                    hidden
                        .as_u64()
                        .or_else(|| hidden.as_str().and_then(|text| text.parse().ok()))
                })
                .unwrap_or(0)
        } else {
            0
        };
        let mut users = read_users(&spans, SignedInSource::Requests);
        users.extend(read_users(&logs, SignedInSource::Requests));
        users.extend(read_users(&sign_ins, SignedInSource::IdentityProvider));
        let users = dedupe_users(users);
        if !users.is_empty() {
            return Ok(SignedInCheck::SignedIn(users));
        }
        if hidden > 0 {
            return Ok(SignedInCheck::CannotTell(sign_ins_hidden_message(value)));
        }
        Ok(SignedInCheck::None)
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
        match self.read_check(project_id, &read.value, (since, now)).await {
            Ok(check) => check,
            Err(error) => {
                tracing::warn!(%project_id, value = %read.value, %error, "SecuritySignedInAddresses: could not tell who used the address");
                SignedInCheck::CannotTell(read_failed_message(&read.value))
            }
        }
    }

    async fn read_many(
        &self,
        project_id: Uuid,
        since_of: &BTreeMap<String, DateTime<Utc>>,
        (since, now): (DateTime<Utc>, DateTime<Utc>),
        named: &str,
    ) -> Result<SignedInManyCheck, String> {
        let scrub = self.scrub_state(project_id, since).await?;
        if let Some(reason) = scrub.cannot_tell.as_ref() {
            return Ok(SignedInManyCheck::CannotTell(reason.message(named)));
        }
        let addresses: Vec<String> = since_of.keys().cloned().collect();
        let matching = match_of_addresses(
            self.encryption_secret,
            project_id,
            &addresses,
            scrub.is_hashing,
        );
        let database = self.clickhouse.database();
        let window = (since, now);
        let spans = self
            .rows(&requests_statement(
                database,
                project_id,
                &matching,
                window,
                Signal::Trace,
                true,
            ))
            .await?;
        let logs = self
            .rows(&requests_statement(
                database,
                project_id,
                &matching,
                window,
                Signal::Log,
                true,
            ))
            .await?;
        let sign_ins = self
            .rows(&sign_ins_statement(
                database, project_id, &matching, window, true,
            ))
            .await?;
        let mut users_by_address: BTreeMap<String, Vec<SignedInUser>> = BTreeMap::new();
        for (rows, source) in [
            (&spans, SignedInSource::Requests),
            (&logs, SignedInSource::Requests),
            (&sign_ins, SignedInSource::IdentityProvider),
        ] {
            for (address, users) in read_users_by_address(rows, source, &matching) {
                let address_since = since_of.get(&address);
                let recent: Vec<SignedInUser> = users
                    .into_iter()
                    .filter(|user| {
                        address_since
                            .zip(user.last_seen_at)
                            .is_some_and(|(since, seen)| seen >= *since)
                    })
                    .collect();
                if !recent.is_empty() {
                    let mut known = users_by_address.remove(&address).unwrap_or_default();
                    known.extend(recent);
                    users_by_address.insert(address, dedupe_users(known));
                }
            }
        }
        Ok(SignedInManyCheck::SignedIn(users_by_address))
    }

    /// Who used each of many addresses since its own moment, with one read per source: the
    /// addresses no signed-in user used are left out of the answer. `CannotTell` for all of them
    /// when a rule or a read keeps OneUptime from telling. At most 1000 addresses; ranges are
    /// asked of [`Self::check`] (`SecuritySignedInAddresses.checkMany`). Never fails.
    pub async fn check_many(
        &self,
        project_id: Uuid,
        addresses: &[(String, DateTime<Utc>)],
        now: DateTime<Utc>,
    ) -> SignedInManyCheck {
        let mut since_of: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();
        for (value, since) in addresses.iter().take(MAX_ADDRESSES) {
            let Some(read) = read_value(value) else {
                continue;
            };
            if !read.block.as_ref().is_some_and(is_single_address) {
                continue;
            }
            let known = since_of.entry(read.value).or_insert(*since);
            if *since < *known {
                *known = *since;
            }
        }
        let Some(since) = since_of.values().min().copied() else {
            return SignedInManyCheck::SignedIn(BTreeMap::new());
        };
        let named = since_of.keys().cloned().collect::<Vec<_>>().join(", ");
        match self
            .read_many(project_id, &since_of, (since, now), &named)
            .await
        {
            Ok(check) => check,
            Err(error) => {
                tracing::warn!(%project_id, %error, "SecuritySignedInAddresses: could not tell who used the addresses");
                SignedInManyCheck::CannotTell(read_failed_message(&named))
            }
        }
    }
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
                "2001:DB8::1",
                "2001:0DB8:0000:0000:0000:0000:0000:0001",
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
    fn users_are_named_once_each_the_latest_first_and_by_the_address_they_came_from() {
        let rows = vec![
            json!({ "user": "jane@example.com", "lastSeen": "2026-12-18 10:00:00.000000000", "address0": "35.205.11.131", "address1": "" }),
            json!({ "user": "JANE@example.com", "lastSeen": "2026-12-19 10:00:00.000000000", "address0": "::ffff:35.205.11.131" }),
            json!({ "user": "bob", "lastSeen": "2026-12-17T10:00:00Z", "address0": "198.51.100.1" }),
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
        let matching =
            match_of_addresses("secret", Uuid::nil(), &["35.205.11.131".to_string()], false);
        let by_address = read_users_by_address(&rows, SignedInSource::Requests, &matching);
        assert_eq!(by_address.len(), 1);
        assert_eq!(by_address.get("35.205.11.131").map(Vec::len), Some(2));
    }
}
