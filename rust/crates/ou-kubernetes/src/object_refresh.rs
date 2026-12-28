//! How often the agent sends an object that does not change (Node's
//! `KubernetesObjectRefresh`): a watched kind's resync interval, stamped on its records,
//! which the stale sweep keeps its row for.

use crate::policy_objects::POLICY_KIND_BY_RESOURCE_TYPE;
use std::collections::BTreeMap;

/// The attribute the agent stamps on a watched kind's records.
pub const KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE: &str =
    "oneuptime.k8s.object.refresh_interval";

/// The longest interval kept, in minutes (a day).
pub const KUBERNETES_OBJECT_REFRESH_INTERVAL_MAX_MINUTES: i64 = 24 * 60;

const MAX_DURATION_TEXT_LENGTH: usize = 32;

/// `KUBERNETES_WATCHABLE_KINDS`: the policy kinds and PersistentVolume.
pub fn is_watchable_kind(kind: &str) -> bool {
    kind == "PersistentVolume" || POLICY_KIND_BY_RESOURCE_TYPE.iter().any(|(_, k)| *k == kind)
}

fn digits(text: &str, max: usize) -> Option<u64> {
    (!text.is_empty() && text.len() <= max && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse::<u64>().ok())
        .flatten()
}

/// Seconds of a Go-style duration (`1h`, `30m`, `1h30m`, `90s`) or plain seconds.
fn to_seconds(value: &str) -> Option<f64> {
    let text = value.trim().to_lowercase();
    if text.is_empty() || text.len() > MAX_DURATION_TEXT_LENGTH {
        return None;
    }
    if let Some(seconds) = digits(&text, 7) {
        return Some(seconds as f64);
    }
    // ^(?:(\d{1,6})h)?(?:(\d{1,6})m)?(?:(\d{1,7})s)?$
    let mut rest = text.as_str();
    let mut take = |unit: char, max: usize| -> Option<Option<u64>> {
        match rest.find(unit) {
            Some(index) => {
                let number = digits(&rest[..index], max)?;
                rest = &rest[index + 1..];
                Some(Some(number))
            }
            None => Some(None),
        }
    };
    let hours = take('h', 6)?;
    let minutes = take('m', 6)?;
    let seconds = take('s', 7)?;
    if !rest.is_empty() || (hours.is_none() && minutes.is_none() && seconds.is_none()) {
        return None;
    }
    Some((hours.unwrap_or(0) * 3600 + minutes.unwrap_or(0) * 60 + seconds.unwrap_or(0)) as f64)
}

/// `getKubernetesObjectRefreshIntervalAttribute`: the record's own attribute, else the
/// resource's (prefixed `resource.`).
pub fn refresh_interval_attribute(attributes: &BTreeMap<String, String>) -> Option<&str> {
    attributes
        .get(KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            attributes.get(&format!(
                "resource.{KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE}"
            ))
        })
        .map(String::as_str)
}

/// `getKubernetesObjectRefreshIntervalMinutes`: the interval in whole minutes (at most a
/// day), for a watched kind whose record says one.
pub fn refresh_interval_minutes(kind: &str, value: Option<&str>) -> Option<i64> {
    if !is_watchable_kind(kind) {
        return None;
    }
    let seconds = to_seconds(value?)?;
    if seconds <= 0.0 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let minutes = (seconds / 60.0).ceil() as i64;
    Some(minutes.min(KUBERNETES_OBJECT_REFRESH_INTERVAL_MAX_MINUTES))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_interval_of_watched_kinds_only() {
        assert_eq!(refresh_interval_minutes("Role", Some("1h")), Some(60));
        assert_eq!(
            refresh_interval_minutes("PersistentVolume", Some("90s")),
            Some(2)
        );
        assert_eq!(
            refresh_interval_minutes("ClusterRole", Some("1h30m")),
            Some(90)
        );
        assert_eq!(refresh_interval_minutes("Role", Some("3600")), Some(60));
        assert_eq!(refresh_interval_minutes("Role", Some("72h")), Some(1440));
        assert_eq!(refresh_interval_minutes("Pod", Some("1h")), None);
        assert_eq!(refresh_interval_minutes("Role", Some("soon")), None);
        assert_eq!(refresh_interval_minutes("Role", Some("0")), None);
        assert_eq!(refresh_interval_minutes("Role", None), None);
        let mut attributes = BTreeMap::new();
        attributes.insert(
            format!("resource.{KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE}"),
            "1h".to_string(),
        );
        assert_eq!(refresh_interval_attribute(&attributes), Some("1h"));
    }
}
