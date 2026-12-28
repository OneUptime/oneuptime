//! How a read of security events compares a column with values somebody wrote
//! (`SecurityValueMatch.ts`, `SecurityWatchlistMatch.ts`): whatever their case, `*` standing for
//! any text and nothing else special, an address with a range of addresses. The search on
//! events, monitors, hunts and detection rules all compare with a watchlist here, so that it
//! holds the same for each of them. The values stay out of ClickHouse's query plans and logs.

use crate::statement::{
    escape_ilike_pattern, format_clickhouse_datetime64, ChParamType, ParamOptions, Statement,
};
use chrono::Utc;

/// What stands for any text in a value.
pub const WILDCARD: &str = "*";

/// A watchlist as a read compares with it (`SigmaWatchlist`).
#[derive(Debug, Clone, Copy)]
pub struct Watchlist<'a> {
    /// Values compared whole, in lower case.
    pub exact_values: &'a [String],
    /// Values that hold [`WILDCARD`].
    pub patterns: &'a [String],
    /// Ranges of addresses.
    pub ranges: &'a [String],
    /// The feed whose active indicators are its values, when it follows one.
    pub feed: Option<WatchlistFeed<'a>>,
}

/// The threat intel feed a watchlist follows.
#[derive(Debug, Clone, Copy)]
pub struct WatchlistFeed<'a> {
    /// The project.
    pub project_id: &'a str,
    /// The feed.
    pub feed_id: &'a str,
    /// The kinds of its indicators the list reads.
    pub indicator_types: &'a [String],
}

/// Any of `parts`, each in parentheses (`orAllStatements`).
pub fn or_all(parts: &[Statement]) -> Statement {
    let mut stmt = Statement::from_sql("(");
    for (index, part) in parts.iter().enumerate() {
        stmt.push_sql(if index > 0 { " OR (" } else { "(" });
        stmt.append(part);
        stmt.push_sql(")");
    }
    stmt.push_sql(")");
    stmt
}

/// Whether `expression` is an address in one of `ranges` (`buildIpInAnyRangeExpression`); text
/// that is no address is in none.
pub fn ip_in_any_range(expression: &Statement, ranges: &[String]) -> Statement {
    let mut is_address = Statement::from_sql("(isIPv4String(");
    is_address.append(expression);
    is_address.push_sql(") OR isIPv6String(");
    is_address.append(expression);
    is_address.push_sql("))");
    let parts: Vec<Statement> = ranges
        .iter()
        .map(|range| {
            let mut part = Statement::from_sql("isIPAddressInRange(if(");
            part.append(&is_address);
            part.push_sql(", ");
            part.append(expression);
            part.push_sql(", '::'), ");
            part.push_text_param(range, ParamOptions::keep_out_of_plan());
            part.push_sql(")");
            part
        })
        .collect();
    let mut stmt = Statement::from_sql("(");
    stmt.append(&is_address);
    stmt.push_sql(" AND ");
    stmt.append(&or_all(&parts));
    stmt.push_sql(")");
    stmt
}

/// A value that holds [`WILDCARD`] as `LIKE` reads it, in lower case
/// (`wildcardValueToLikePattern`). What is special in a search pattern is not in a value:
/// `CORP\svc_*` is every user of the domain whose name begins with `svc_`.
pub fn wildcard_to_like(value: &str) -> String {
    value
        .to_lowercase()
        .split(WILDCARD)
        .map(escape_ilike_pattern)
        .collect::<Vec<_>>()
        .join("%")
}

/// The values a feed's indicators of some kinds have now (`buildActiveValuesSubquery`), as the
/// last version of each says: none once it is revoked or over, and none before it is valid.
fn active_values(feed: &WatchlistFeed<'_>) -> Statement {
    let now = format_clickhouse_datetime64(Utc::now());
    let mut stmt = Statement::from_sql("SELECT lowerUTF8(indicatorValue) FROM (SELECT indicatorValue, stixId AS identityStixId, argMax(indicatorType, version) AS indicatorTypeLatest, argMax(revoked, version) AS revokedLatest, argMax(validFrom, version) AS validFromLatest, argMax(validUntil, version) AS validUntilLatest FROM ThreatIntelIndicatorItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, feed.project_id);
    stmt.push_sql(" AND feedId = ");
    stmt.push_param(ChParamType::String, feed.feed_id);
    stmt.push_sql(
        " GROUP BY indicatorValue, stixId HAVING revokedLatest = false AND validFromLatest <= ",
    );
    stmt.push_param(ChParamType::DateTime64, now.as_str());
    stmt.push_sql(" AND validUntilLatest > ");
    stmt.push_param(ChParamType::DateTime64, now.as_str());
    stmt.push_sql(") WHERE indicatorTypeLatest IN ");
    stmt.push_text_array_param(feed.indicator_types, ParamOptions::plain());
    stmt
}

/// Whether `expression` is on a watchlist (`buildWatchlistTextMatch`); an empty list holds
/// nothing.
pub fn on_watchlist(expression: &Statement, watchlist: &Watchlist<'_>) -> Statement {
    let lowered = |comparison: &str| {
        let mut stmt = Statement::from_sql("lowerUTF8(");
        stmt.append(expression);
        stmt.push_sql(comparison);
        stmt
    };
    let mut parts = Vec::new();
    if !watchlist.exact_values.is_empty() {
        let mut part = lowered(") IN ");
        part.push_hex_set_param(watchlist.exact_values);
        parts.push(part);
    }
    for pattern in watchlist.patterns {
        let mut part = lowered(") LIKE ");
        part.push_text_param(&wildcard_to_like(pattern), ParamOptions::keep_out_of_plan());
        parts.push(part);
    }
    if !watchlist.ranges.is_empty() {
        parts.push(ip_in_any_range(expression, watchlist.ranges));
    }
    if let Some(feed) = &watchlist.feed {
        let mut part = lowered(") GLOBAL IN (");
        part.append(&active_values(feed));
        part.push_sql(")");
        parts.push(part);
    }
    match parts.as_slice() {
        [] => Statement::from_sql("0"),
        [part] => part.clone(),
        parts => or_all(parts),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_star_of_a_value_stands_for_something_else() {
        for (value, pattern) in [
            (r"CORP\svc_*", r"corp\\svc\_%"),
            (r"C:\Users\*\AppData\*.exe", r"c:\\users\\%\\appdata\\%.exe"),
            (r"*\evil.exe", r"%\\evil.exe"),
            ("login?id=*", "login?id=%"),
            ("100%*", r"100\%%"),
        ] {
            assert_eq!(wildcard_to_like(value), pattern);
        }
    }
}
