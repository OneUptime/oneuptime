//! What an engine's answer for an hour holds: up to when it reaches, and whose costs it gives.

use super::EngineAllocation;
use chrono::DateTime;
use serde_json::Value;
use std::collections::BTreeSet;

/// How long after its end an hour is sent, however much of it the engine has: one that has stopped
/// collecting does not hold back every later hour.
const LONGEST_WAIT_MS: i64 = 3 * 60 * 60 * 1000;

/// How long before the end of an hour its figures may stop, and it still counts as whole.
const TOLERANCE_MS: i64 = 60 * 1000;

/// The clusters that rows name. `__idle__` and its like are none.
pub(super) fn clusters_of(rows: &[EngineAllocation]) -> BTreeSet<&str> {
    rows.iter()
        .filter_map(|row| row.properties.as_ref()?.cluster.as_deref())
        .map(str::trim)
        .filter(|name| !name.is_empty() && !(name.starts_with("__") && name.ends_with("__")))
        .collect()
}

/// Up to when rows have figures: the latest `end` of one. Its `window` is only what was asked for.
pub(super) fn reach_of(rows: &[EngineAllocation]) -> Option<i64> {
    rows.iter()
        .filter_map(|row| time_of(row.end.as_deref()?))
        .max()
}

/// Whether the hour that ended at `end` can be sent at `now`, when its figures go to `reach`.
/// Without one, nobody says that something is missing.
pub(super) fn is_whole(end: i64, now: i64, reach: Option<i64>) -> bool {
    now - end >= LONGEST_WAIT_MS || reach.is_none_or(|reach| reach >= end - TOLERANCE_MS)
}

/// What a Kubecost lists of `cluster`: the entry with that name, or its only one.
pub(super) fn entry_of<'a>(clusters: &'a Value, cluster: &str) -> Option<&'a Value> {
    let entries = clusters
        .as_array()?
        .iter()
        .filter(|entry| entry.is_object());
    let entries: Vec<&Value> = entries.collect();
    let is_named = |entry: &&&Value| !cluster.is_empty() && entry["id"] == cluster;
    match (entries.iter().find(is_named), entries.as_slice()) {
        (Some(entry), _) | (None, [entry]) => Some(entry),
        _ => None,
    }
}

/// Up to when a Kubecost has collected `cluster`, as its list of clusters says.
pub(super) fn collected_through(clusters: &Value, cluster: &str) -> Option<i64> {
    let time = entry_of(clusters, cluster)?.get("lastCollectedTime")?;
    // What was never collected has the first moment of the year 1.
    time_of(time.as_str()?).filter(|time| *time > 0)
}

fn time_of(text: &str) -> Option<i64> {
    let time = DateTime::parse_from_rfc3339(text.trim()).ok()?;
    Some(time.timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const HOUR: &str = "2026-06-01T11:00:00Z";
    const END: &str = "2026-06-01T12:00:00Z";

    fn at(time: &str) -> Result<i64, String> {
        time_of(time).ok_or_else(|| format!("not a time: {time}"))
    }

    /// A row of the whole hour, as asked for, with figures up to `end`.
    fn row(cluster: &str, end: &str) -> Result<EngineAllocation, serde_json::Error> {
        serde_json::from_value(json!({
            "name": "shop/cart",
            "properties": { "cluster": cluster },
            "window": { "start": HOUR, "end": END },
            "start": HOUR,
            "end": end
        }))
    }

    #[test]
    fn an_hour_waits_until_a_row_reaches_its_end_or_three_hours_have_passed() -> TestResult {
        let end = at(END)?;
        for (rows, now, is_sent) in [
            (
                vec![row("prod", "2026-06-01T11:20:00Z")?],
                "2026-06-01T12:02:00Z",
                false,
            ),
            (
                vec![row("prod", "2026-06-01T11:20:00Z")?],
                "2026-06-01T14:59:59Z",
                false,
            ),
            (
                vec![row("prod", "2026-06-01T11:20:00Z")?],
                "2026-06-01T15:00:00Z",
                true,
            ),
            (
                vec![row("prod", "2026-06-01T11:58:59Z")?],
                "2026-06-01T12:02:00Z",
                false,
            ),
            (
                vec![row("prod", "2026-06-01T11:59:00Z")?],
                "2026-06-01T12:02:00Z",
                true,
            ),
            // One pod ended early, another ran on.
            (
                vec![row("prod", "2026-06-01T11:20:00Z")?, row("prod", END)?],
                "2026-06-01T12:02:00Z",
                true,
            ),
            // An engine that does not say.
            (vec![row("prod", "")?], "2026-06-01T12:02:00Z", true),
        ] {
            let sent = is_whole(end, at(now)?, reach_of(&rows));
            assert_eq!(sent, is_sent, "{rows:?} {now}");
        }
        Ok(())
    }

    #[test]
    fn only_what_kubecost_says_of_this_cluster_counts() -> TestResult {
        let entry =
            |id: &str, time: &str| json!({ "id": id, "lastCollectedTime": time, "end": END });
        let early = "2026-06-01T11:20:00Z";
        for (clusters, cluster, through) in [
            (
                json!([entry("prod", early), entry("staging", END)]),
                "prod",
                Some(early),
            ),
            (
                json!([entry("prod", early), entry("staging", END)]),
                "shop",
                None,
            ),
            (
                json!([entry("prod", early), entry("staging", END)]),
                "",
                None,
            ),
            (json!([entry("prod", early), null]), "", Some(early)),
            (json!([entry("prod", "0001-01-01T00:00:00Z")]), "prod", None),
            (json!([entry("prod", " ")]), "prod", None),
            (json!([{ "id": "prod" }]), "prod", None),
            (json!([]), "prod", None),
            (json!({ "prod": entry("prod", END) }), "prod", None),
            (Value::Null, "prod", None),
        ] {
            let through = through.map(at).transpose()?;
            assert_eq!(
                collected_through(&clusters, cluster),
                through,
                "{clusters} {cluster}"
            );
        }
        Ok(())
    }
}
