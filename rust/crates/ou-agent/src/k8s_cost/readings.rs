//! What an engine's answer for an hour holds: up to when it reaches, and whose costs it gives.

use super::EngineAllocation;
use chrono::{DateTime, SecondsFormat};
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

/// Whether `rows`, a later answer for the hour from `start` to `end`, are the costs of this
/// `cluster` in that hour, all of them and nothing else; or why not. A Kubecost that does not keep
/// its figures by the hour any more may answer with those of a day.
pub(super) fn check_hour(
    rows: &[EngineAllocation],
    start: i64,
    end: i64,
    cluster: &str,
) -> Result<(), String> {
    if rows.is_empty() {
        return Err(
            "the engine has nothing for it, and may not keep it by the hour any more".into(),
        );
    }
    let windows = || rows.iter().filter_map(|row| row.window.as_ref());
    let starts = windows().map(|window| &window.start);
    let starts = starts.chain(rows.iter().map(|row| &row.start)).flatten();
    let ends = windows().map(|window| &window.end);
    let ends = ends.chain(rows.iter().map(|row| &row.end)).flatten();
    let from = starts
        .filter_map(|text| time_of(text))
        .min()
        .unwrap_or(start);
    let to = ends.filter_map(|text| time_of(text)).max().unwrap_or(end);
    if from < start - TOLERANCE_MS || to > end + TOLERANCE_MS {
        let (from, to) = (time_named(from), time_named(to));
        return Err(format!(
            "the engine answered for more than it, from {from} to {to}"
        ));
    }
    if let Some(reach) = reach_of(rows).filter(|reach| *reach < end - TOLERANCE_MS) {
        let reach = time_named(reach);
        return Err(format!(
            "the engine's figures stop before its end, at {reach}"
        ));
    }
    let clusters = clusters_of(rows);
    match clusters.first() {
        Some(_) if clusters.len() > 1 => {
            let count = clusters.len();
            Err(format!("the engine answered for {count} clusters"))
        }
        Some(other) if !cluster.is_empty() && *other != cluster => Err(format!(
            "the engine answered for the cluster {other}, not for {cluster}"
        )),
        _ => Ok(()),
    }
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

fn time_named(time: i64) -> String {
    let time = DateTime::from_timestamp_millis(time).unwrap_or_default();
    time.to_rfc3339_opts(SecondsFormat::Secs, true)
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

    /// What `check_hour` says of rows of the hour, each with these changes.
    fn check(cluster: &str, changes: &[Value]) -> Result<(), String> {
        let rows = changes.iter().map(|change| {
            let mut row = json!({
                "properties": { "cluster": "prod" },
                "window": { "start": HOUR, "end": END },
                "start": HOUR,
                "end": END
            });
            if let (Some(row), Some(change)) = (row.as_object_mut(), change.as_object()) {
                row.extend(change.clone());
            }
            serde_json::from_value(row)
        });
        let rows: Result<Vec<EngineAllocation>, _> = rows.collect();
        let rows = rows.map_err(|error| error.to_string())?;
        check_hour(&rows, at(HOUR)?, at(END)?, cluster)
    }

    #[test]
    fn a_later_answer_counts_when_it_holds_the_hour_and_no_more() -> TestResult {
        let of = |cluster: &str| json!({ "properties": { "cluster": cluster } });
        // A pod that came late, a row without times and what nothing used belong to the hour.
        let late = json!({ "start": "2026-06-01T11:40:00Z" });
        let bare = json!({ "window": null, "start": null, "end": "" });
        check("prod", &[json!({}), late, bare, of("__idle__")])?;
        check("", &[json!({})])?;
        check("prod", &[json!({ "end": "2026-06-01T11:59:10Z" })])?;

        let midnight = "2026-06-01T00:00:00Z";
        let day = json!({ "window": { "start": midnight, "end": "2026-06-02T00:00:00Z" } });
        for (changes, cluster, why) in [
            (vec![], "prod", "the engine has nothing for it"),
            (
                vec![json!({}), day],
                "prod",
                "for more than it, from 2026-06-01T00:00:00Z",
            ),
            (
                vec![json!({ "start": midnight })],
                "prod",
                "for more than it",
            ),
            (
                vec![json!({ "end": "2026-06-01T12:01:01Z" })],
                "prod",
                "to 2026-06-01T12:01:01Z",
            ),
            (
                vec![json!({ "end": "2026-06-01T11:20:00Z" })],
                "prod",
                "at 2026-06-01T11:20:00Z",
            ),
            (vec![json!({}), of("staging")], "prod", "for 2 clusters"),
            (vec![json!({}), of("staging")], "", "for 2 clusters"),
            (
                vec![of("staging")],
                "prod",
                "for the cluster staging, not for prod",
            ),
        ] {
            let said = check(cluster, &changes).err().unwrap_or_default();
            assert!(said.contains(why), "{changes:?}: {said}");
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
