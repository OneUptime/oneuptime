//! The sign-ins from an address, as Security Events stores them: who signed in, and which sign-in
//! only ended a run of failed ones, as a guessed password does.

use super::requests::MAX_USERS_OF_ADDRESS;
use super::{
    push_address_condition, push_window, read_clickhouse_time, SignedInMatch, SignedInSource,
    SignedInUser, Window, AUTHENTICATION_CLASS_UID, MAX_ROWS, SUCCESS_STATUS_NAME,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, Statement};
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

const FAILURE_STATUS_NAME: &str = "Failure";

/// The failed sign-ins from an address just before one that works that make its password a guessed
/// one: as many as the rule "Failed sign-ins, then a success from the same address" asks for.
const GUESSED_AFTER_FAILURES: u64 = 5;

/// Sign-ins are counted by ten minutes, as that rule counts them.
const SLOT_IN_SECONDS: i64 = 600;

/// How long before a moment the failed sign-ins count that a sign-in then ended.
pub(super) fn failures_from(moment: DateTime<Utc>) -> DateTime<Utc> {
    moment - Duration::seconds(2 * SLOT_IN_SECONDS)
}

/// A user who signed in from an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SignIn {
    /// The address, as it was asked about.
    pub(super) address: String,
    pub(super) user: SignedInUser,
    pub(super) first_seen_at: Option<DateTime<Utc>>,
    /// Whether it ended a run of failed sign-ins from the address.
    pub(super) is_guessed: bool,
}

/// The users who signed in to the identity provider from the addresses over the window, the
/// latest first (`buildSignedInSignInsStatement`); none of `left_out`, which
/// [`counted_statement`] reads.
pub(super) fn users_statement(
    database: &str,
    project_id: Uuid,
    matching: &SignedInMatch,
    (since, until): Window,
    left_out: &[Window],
) -> Statement {
    let mut stmt = Statement::from_sql(
        "SELECT principalIp AS named, principalUser AS user, min(time) AS firstSeen, max(time) AS lastSeen, 1 AS isOwn FROM ",
    );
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
    for window in left_out {
        stmt.push_sql(" AND NOT ");
        push_between(&mut stmt, *window);
    }
    stmt.push_sql(&format!(
        " GROUP BY named, user ORDER BY lastSeen DESC LIMIT {MAX_USERS_OF_ADDRESS} BY named LIMIT {MAX_ROWS}"
    ));
    stmt
}

fn push_between(stmt: &mut Statement, (from, to): Window) {
    stmt.push_sql("(time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(from));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(to));
    stmt.push_sql(")");
}

/// The sign-ins from the addresses in the windows by ten minutes: the failed ones counted
/// together, those that worked by who signed in. `None` when there is no window.
pub(super) fn counted_statement(
    database: &str,
    project_id: Uuid,
    matching: &SignedInMatch,
    windows: &[Window],
) -> Option<Statement> {
    let since = windows.iter().map(|(from, _)| *from).min()?;
    let until = windows.iter().map(|(_, to)| *to).max()?;
    let mut stmt = Statement::from_sql(format!(
        "SELECT principalIp AS named, intDiv(toUnixTimestamp(time), {SLOT_IN_SECONDS}) AS slot, if(statusName = "
    ));
    stmt.push_param(ChParamType::String, SUCCESS_STATUS_NAME);
    stmt.push_sql(
        ", principalUser, '') AS user, count() AS signIns, min(time) AS firstSeen, max(time) AS lastSeen FROM ",
    );
    stmt.push_identifier(database);
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    push_window(&mut stmt, "time", since, until);
    stmt.push_sql(" AND (");
    for (index, window) in windows.iter().enumerate() {
        if index > 0 {
            stmt.push_sql(" OR ");
        }
        push_between(&mut stmt, *window);
    }
    stmt.push_sql(") AND classUid = ");
    stmt.push_param(ChParamType::Int64, AUTHENTICATION_CLASS_UID.to_string());
    stmt.push_sql(" AND (statusName = ");
    stmt.push_param(ChParamType::String, FAILURE_STATUS_NAME);
    stmt.push_sql(" OR (statusName = ");
    stmt.push_param(ChParamType::String, SUCCESS_STATUS_NAME);
    stmt.push_sql(" AND principalUser != '')) AND ");
    push_address_condition(&mut stmt, &Statement::from_sql("principalIp"), matching);
    stmt.push_sql(&format!(
        " GROUP BY named, slot, user ORDER BY slot DESC LIMIT {MAX_ROWS}"
    ));
    Some(stmt)
}

fn read_count(value: Option<&Value>) -> i64 {
    let count = value.and_then(|value| {
        value
            .as_i64()
            .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
    });
    count.unwrap_or(0)
}

/// The sign-ins that worked among [`counted_statement`]'s rows.
pub(super) fn read_counted(rows: &[Value], matching: &SignedInMatch) -> Vec<SignIn> {
    let mut failed: HashMap<(String, i64), u64> = HashMap::new();
    let mut worked: Vec<(i64, SignIn)> = Vec::new();
    for row in rows {
        let address = row
            .get("named")
            .and_then(Value::as_str)
            .and_then(|named| matching.address_of_value(named.trim()));
        let Some(address) = address else {
            continue;
        };
        let slot = read_count(row.get("slot"));
        let name = row.get("user").and_then(Value::as_str).unwrap_or_default();
        if name.trim().is_empty() {
            let count = u64::try_from(read_count(row.get("signIns"))).unwrap_or(0);
            *failed.entry((address, slot)).or_default() += count;
            continue;
        }
        let user = SignedInUser {
            name: name.trim().to_string(),
            source: SignedInSource::IdentityProvider,
            last_seen_at: read_clickhouse_time(row.get("lastSeen")),
        };
        worked.push((
            slot,
            SignIn {
                address,
                user,
                first_seen_at: read_clickhouse_time(row.get("firstSeen")),
                is_guessed: false,
            },
        ));
    }
    worked
        .into_iter()
        .map(|(slot, sign_in)| {
            let before: u64 = [slot - 1, slot]
                .into_iter()
                .filter_map(|slot| failed.get(&(sign_in.address.clone(), slot)))
                .sum();
            SignIn {
                is_guessed: before >= GUESSED_AFTER_FAILURES,
                ..sign_in
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    /// A sign-in that works is a guessed one when five failed from its address in its ten minutes
    /// and the ten before, whoever they were of; those from another address do not count.
    #[test]
    fn a_sign_in_after_five_failed_ones_from_its_address_is_a_guessed_one() {
        let addresses = ["198.51.100.7", "198.51.100.8"].map(str::to_string);
        let matching = SignedInMatch {
            address_of: addresses
                .iter()
                .map(|address| (address.clone(), address.clone()))
                .collect::<BTreeMap<_, _>>(),
            range: None,
        };
        let row = |address: &str, slot: i64, user: &str, count: u64| {
            json!({
                "named": address,
                "slot": slot,
                "user": user,
                "signIns": count.to_string(),
                "firstSeen": "2026-12-20 10:00:00.000000000",
                "lastSeen": "2026-12-20 10:00:05.000000000",
            })
        };
        let rows = [
            row("198.51.100.7", 103, "later", 1),
            row("198.51.100.7", 102, "guessed-next", 1),
            row("198.51.100.7", 101, "guessed", 1),
            row("198.51.100.7", 101, "", 2),
            row("198.51.100.7", 100, "", 3),
            row("198.51.100.7", 102, "", 3),
            row("198.51.100.7", 99, "before", 2),
            row("198.51.100.8", 101, "elsewhere", 1),
            row("198.51.100.8", 101, "", 4),
            row("203.0.113.9", 101, "not-asked", 1),
        ];
        let mut read: Vec<(String, bool)> = read_counted(&rows, &matching)
            .into_iter()
            .map(|sign_in| (sign_in.user.name, sign_in.is_guessed))
            .collect();
        read.sort();
        let expected = [
            ("before", false),
            ("elsewhere", false),
            ("guessed", true),
            ("guessed-next", true),
            ("later", false),
        ];
        assert_eq!(read, expected.map(|(name, is)| (name.to_string(), is)));
    }
}
