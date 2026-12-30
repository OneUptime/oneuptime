//! When ClickHouse's disk fills, as OneUptime Health says it (#14998, #15614,
//! the `clickhouse-disk` row of table 2; the Node release's
//! `clickhouse-disk-forecast`, `diskForecastFinding`, #12799).
//!
//! Each disk is forecast as the Capacity page forecasts it
//! (`crate::clickhouse_growth` and `crate::instance_capacity`): from its
//! partitions first where they tell enough (knowing what a day of telemetry
//! takes and how long retention keeps it), and from its hourly samples
//! otherwise. The disk that fills soonest, within two weeks, is said: worth a
//! look, and to fix within three days or when it is as short of room as the
//! fullest disk's fix.

use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;

use crate::clickhouse_growth::{
    disk_outlooks, ClickhouseDiskForecastInput, ClickhouseDiskForecastReads,
};
use crate::health_catalogue::{catalogue, finding, format_bytes, HealthFinding};
use crate::health_findings::ClickHouseDiskStatus;
use crate::instance_capacity::{
    clickhouse_disk_scope, CapacityForecast, Growth, CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS,
    CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS,
};
use crate::status_health::InstallationHealthLevel;

/// The finding's `InstallationHealthFindingId`.
pub const CLICKHOUSE_DISK_FORECAST: &str = "clickhouse-disk-forecast";

/// The disk that fills soonest, and when.
#[derive(Debug, Clone, PartialEq)]
pub struct SoonestToFill {
    /// The disk, named by its node.
    pub disk: ClickHouseDiskStatus,
    /// In how many days.
    pub days: f64,
    /// When, as an ISO time.
    pub full_at: String,
    /// How much it grows a day, in bytes, where that is known.
    pub per_day: Option<f64>,
}

/// The disk that fills soonest, within
/// [`CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS`], each forecast from its
/// partitions first where they tell enough, else from its samples
/// (`readClickhouseDiskOutlooks`).
pub fn soonest_to_fill_from_reads(
    disks: &[(ClickHouseDiskStatus, ClickhouseDiskForecastInput)],
    reads: &ClickhouseDiskForecastReads,
    now: DateTime<Utc>,
) -> Option<SoonestToFill> {
    let inputs: Vec<ClickhouseDiskForecastInput> =
        disks.iter().map(|(_, input)| input.clone()).collect();
    let outlooks = disk_outlooks(&inputs, reads, now);
    let mut soonest: Option<SoonestToFill> = None;
    for (disk, input) in disks {
        if disk.total_bytes == 0 {
            continue;
        }
        let scope = clickhouse_disk_scope(&input.host, &input.disk_name);
        let Some(outlook) = outlooks.get(&scope) else {
            continue;
        };
        soonest = pick_sooner(soonest, disk, &outlook.forecast);
    }
    soonest
}

fn pick_sooner(
    current: Option<SoonestToFill>,
    disk: &ClickHouseDiskStatus,
    forecast: &CapacityForecast,
) -> Option<SoonestToFill> {
    let (Growth::Days(days), Some(full_at)) = (forecast.growth, forecast.full_at.clone()) else {
        return current;
    };
    if days.is_nan() || days >= CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS {
        return current;
    }
    if current.as_ref().is_none_or(|soonest| days < soonest.days) {
        Some(SoonestToFill {
            disk: disk.clone(),
            days,
            full_at,
            per_day: forecast.per_day,
        })
    } else {
        current
    }
}

/// The finding of the disk that fills soonest (`diskForecastFinding`): to
/// fix within [`CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS`], or when its free
/// room is below `fix_free_percent`, worth a look otherwise. Its fix is the
/// install's way to give the disk room; where the install cannot be told,
/// this finding's own words, which name retention too.
pub fn forecast_finding(
    soonest: &SoonestToFill,
    fix_free_percent: f64,
    install_kind: InstallKind,
) -> HealthFinding {
    let catalogue = catalogue();
    let disk = &soonest.disk;
    let free_percent = disk.free_bytes as f64 / disk.total_bytes.max(1) as f64 * 100.0;
    // What it grows a day to fill: free, over the days it takes.
    let per_day = soonest
        .per_day
        .filter(|per_day| *per_day > 0.0)
        .unwrap_or_else(|| disk.free_bytes as f64 / soonest.days.max(1.0 / 24.0));
    let install_fix = catalogue.clickhouse_disk_fix_of(install_kind);
    let is_any_install = install_fix == catalogue.fix_of("clickhouse-disk", InstallKind::Unknown);
    let level = if soonest.days < CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS
        || free_percent < fix_free_percent
    {
        InstallationHealthLevel::Fix
    } else {
        InstallationHealthLevel::Warn
    };
    let mut built = finding(CLICKHOUSE_DISK_FORECAST, level, install_kind)
        .value("disk", disk.name.clone())
        .value("free", format_bytes(disk.free_bytes))
        .value("total", format_bytes(disk.total_bytes))
        .value(
            "rate",
            format_bytes(per_day.clamp(0.0, 9_007_199_254_740_991.0) as u64),
        )
        .plural(
            "days",
            catalogue.plural("days", (soonest.days.floor() as u64).max(1)),
        )
        .admin_path(catalogue.admin_path("clickhouse"))
        .guide_path(catalogue.guide("clickhouseDiskForecast"));
    if !is_any_install {
        built = built.fix(&install_fix);
    }
    if let Ok(at) = DateTime::parse_from_rfc3339(&soonest.full_at) {
        built = built.time("date", at.with_timezone(&Utc));
    }
    built.build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance_capacity::{sample_forecast, series_key, CapacityCheck, TrendPoint};
    use chrono::Duration;
    use std::collections::HashMap;

    /// The disk that fills soonest, within
    /// [`CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS`], each forecast from its
    /// trend in `trends` (`readClickhouseDiskOutlooks`, by sample).
    fn soonest_to_fill(
        disks: &[ClickHouseDiskStatus],
        trends: &HashMap<String, Vec<TrendPoint>>,
        now: DateTime<Utc>,
    ) -> Option<SoonestToFill> {
        let mut soonest: Option<SoonestToFill> = None;
        for disk in disks {
            if disk.total_bytes == 0 {
                continue;
            }
            let used = disk.total_bytes.saturating_sub(disk.free_bytes) as f64;
            let trend = trends
                .get(&series_key(
                    CapacityCheck::ClickhouseDisk.as_str(),
                    &disk.name,
                ))
                .map(Vec::as_slice)
                .unwrap_or_default();
            let forecast = sample_forecast(trend, used, Some(disk.total_bytes as f64), now);
            soonest = pick_sooner(soonest, disk, &forecast);
        }
        soonest
    }

    const GB: u64 = 1_000_000_000;

    fn disk(name: &str, free: u64, total: u64) -> ClickHouseDiskStatus {
        ClickHouseDiskStatus {
            name: name.to_string(),
            free_bytes: free,
            total_bytes: total,
            used_percent: (total - free) as f64 / total as f64 * 100.0,
        }
    }

    /// A disk's samples, a day apart over two weeks, growing `per_day` a day
    /// up to `used` now.
    fn trend(now: DateTime<Utc>, used: f64, per_day: f64) -> Vec<TrendPoint> {
        (0..15)
            .rev()
            .map(|days_ago| TrendPoint {
                time: (now - Duration::days(days_ago)).timestamp_millis(),
                value: used - per_day * days_ago as f64,
                limit: None,
            })
            .collect()
    }

    #[test]
    fn the_disk_that_fills_soonest_within_two_weeks_is_said() -> Result<(), String> {
        let now = Utc::now();
        let disks = [
            disk("clickhouse-0 default", 50 * GB, 100 * GB),
            disk("clickhouse-1 default", 40 * GB, 100 * GB),
        ];
        let trends = HashMap::from([
            // Ten days to fill.
            (
                series_key("clickhouse-disk", "clickhouse-0 default"),
                trend(now, 50.0 * GB as f64, 5.0 * GB as f64),
            ),
            // Forty days: no forecast worth saying.
            (
                series_key("clickhouse-disk", "clickhouse-1 default"),
                trend(now, 60.0 * GB as f64, 1.0 * GB as f64),
            ),
        ]);
        let soonest = soonest_to_fill(&disks, &trends, now).ok_or("a disk fills")?;
        assert_eq!(soonest.disk.name, "clickhouse-0 default");
        assert!((soonest.days - 10.0).abs() < 0.5, "{}", soonest.days);
        let found = forecast_finding(&soonest, 10.0, InstallKind::Kubernetes);
        assert_eq!(found.id, CLICKHOUSE_DISK_FORECAST);
        assert_eq!(found.level, InstallationHealthLevel::Warn);
        assert!(
            found.sentence.starts_with(
                "ClickHouse's disk clickhouse-0 default fills in about 10 days, around "
            ),
            "{}",
            found.sentence
        );
        assert!(
            found
                .sentence
                .contains("at 5\u{a0}GB a day: it has 50\u{a0}GB free of 100\u{a0}GB."),
            "{}",
            found.sentence
        );
        assert_eq!(
            found.admin_path.as_deref(),
            Some("/admin/health/clickhouse")
        );
        assert_eq!(
            found.guide_path.as_deref(),
            Some("/docs/self-hosted/clickhouse-disk#when-it-fills")
        );
        // On an install that cannot be told, its own words, which name retention too.
        let anywhere = forecast_finding(&soonest, 10.0, InstallKind::Unknown);
        assert_eq!(
            anywhere.fix_sentence.as_deref(),
            Some("Give the disk more space, or keep less telemetry: lower its retention, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page of OneUptime Health.")
        );
        // Within three days: to fix.
        let critical = SoonestToFill {
            days: 2.4,
            ..soonest
        };
        assert_eq!(
            forecast_finding(&critical, 10.0, InstallKind::Kubernetes).level,
            InstallationHealthLevel::Fix
        );
        Ok(())
    }

    #[test]
    fn a_disk_with_no_trend_or_not_filling_soon_is_not_forecast() {
        let now = Utc::now();
        let disks = [disk("clickhouse-0 default", 50 * GB, 100 * GB)];
        assert_eq!(soonest_to_fill(&disks, &HashMap::new(), now), None);
        let flat = HashMap::from([(
            series_key("clickhouse-disk", "clickhouse-0 default"),
            trend(now, 50.0 * GB as f64, 0.0),
        )]);
        assert_eq!(soonest_to_fill(&disks, &flat, now), None);
    }
}
