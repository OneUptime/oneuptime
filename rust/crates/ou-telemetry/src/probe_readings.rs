//! How long a resource may send nothing before it is called silent.
//!
//! What has a collector or an agent sends every minute. A host, a vCenter, an XCP-ng pool or an
//! OpenStack cloud that a probe reads sends as often as it is read: every 1 to 60 minutes. Between
//! two readings nothing is wrong with it.

/// After how many minutes without data what sends every minute is silent.
pub const SILENT_AFTER_MINUTES: i64 = 15;

/// After how many minutes without data a resource is silent that a probe reads every `read_every`
/// minutes, or that no probe reads: once two readings in a row are missing, the second one for
/// five minutes, and no sooner than any other.
pub fn silent_after_minutes(read_every: Option<i64>) -> i64 {
    let missed = read_every.map_or(0, |minutes| minutes.saturating_mul(2).saturating_add(5));
    missed.max(SILENT_AFTER_MINUTES)
}

/// How often a probe reads the row `record` of `table`, in minutes, as SQL: null for one that no
/// probe reads. `None` for a table of which none is read less often than every ten minutes.
pub fn read_every_sql(table: &str) -> Option<&'static str> {
    match table {
        "Host" | "VMwareVCenter" | "OpenStackCloud" => Some(
            r#"CASE WHEN record."collectionMethod" = 'Probe'
                    THEN COALESCE(record."collectionIntervalInMinutes", 5) END"#,
        ),
        "XcpNgPool" => Some(
            r#"(SELECT COALESCE(connection."collectionIntervalInMinutes", 5)
                FROM "XcpNgConnection" AS connection
                WHERE record."collectionMethod" = 'Probe'
                  AND connection."_id" = record."xcpNgConnectionId"
                  AND connection."deletedAt" IS NULL)"#,
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_is_missed_in_line_with_its_interval() {
        for (read_every, silent_after) in [
            (None, 15),
            (Some(1), 15),
            (Some(5), 15),
            (Some(10), 25),
            (Some(30), 65),
            (Some(60), 125),
        ] {
            assert_eq!(
                silent_after_minutes(read_every),
                silent_after,
                "{read_every:?}"
            );
        }
    }
}
