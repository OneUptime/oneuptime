//! How full a store is (Node's `Common/Utils/Storage/StorageUsage`): what is used,
//! what is free, how big it is, and whether it is about to fill up, read from
//! the capacity a store reports and either what is still available (a
//! filesystem, the kubelet's volume stats) or what is used. Given what is
//! available, used is everything else (`df`'s reading), so "full" means nothing
//! more can be written.
//!
//! The figures are written as the server writes them, in English digits (Node's
//! `formatReaderFigure` with `"en"`); the Dashboard writes them in the reader's.

use crate::js_builtins::{
    math_round, number_to_string, serialize_number, string_to_number, to_fixed,
};
use serde::Serialize;

/// `StorageUsageLevel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StorageUsageLevel {
    /// Plenty of room.
    Normal,
    /// Nearly full: worth a look soon.
    Warning,
    /// Almost out of space: writes will start to fail.
    Critical,
}

impl StorageUsageLevel {
    /// As Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }

    /// `LEVEL_RANK`: how bad it is, Normal 0 to Critical 2.
    pub fn rank(self) -> u8 {
        match self {
            Self::Normal => 0,
            Self::Warning => 1,
            Self::Critical => 2,
        }
    }
}

/// `StorageUsageThresholds`: the used percents a store turns nearly full and
/// almost out of space at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StorageUsageThresholds {
    /// `warningPercent`: at and above it a store reads as nearly full.
    pub warning_percent: f64,
    /// `criticalPercent`: at and above it a store reads as almost out of space.
    pub critical_percent: f64,
    /// `isPastLineOnly`: only past a line, never at it (Ceph's ratios).
    pub is_past_line_only: bool,
}

/// `DEFAULT_STORAGE_USAGE_THRESHOLDS`: nearly full at 80% used, almost out of
/// space at 90%.
pub const DEFAULT_STORAGE_USAGE_THRESHOLDS: StorageUsageThresholds = StorageUsageThresholds {
    warning_percent: 80.0,
    critical_percent: 90.0,
    is_past_line_only: false,
};

/// `StorageUsageInput`: what a store reports, as the row holds it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StorageUsageInput {
    /// `capacity`.
    pub capacity: Option<f64>,
    /// `available`: what can still be written. Wins over `used` when both are given.
    pub available: Option<f64>,
    /// `used`.
    pub used: Option<f64>,
}

/// `StorageUsage`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageUsage {
    /// `capacity`.
    #[serde(serialize_with = "serialize_number")]
    pub capacity: f64,
    /// `used`.
    #[serde(serialize_with = "serialize_number")]
    pub used: f64,
    /// `free`.
    #[serde(serialize_with = "serialize_number")]
    pub free: f64,
    /// `usedPercent`: how much of the capacity is used, 0 to 100.
    #[serde(serialize_with = "serialize_number")]
    pub used_percent: f64,
    /// `level`.
    pub level: StorageUsageLevel,
}

/// `readStorageNumber` of a reading the row holds as a number: itself, or `None`
/// when missing or not finite.
pub fn read_storage_number(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite())
}

/// `readStorageNumber` of a reading that arrives as text (a bigint column):
/// `Number(text)`, `None` when blank-free empty or not a finite number.
pub fn read_storage_text(text: &str) -> Option<f64> {
    if text.is_empty() {
        return None;
    }
    Some(string_to_number(text)).filter(|value| value.is_finite())
}

/// `getStorageUsageLevel`.
pub fn storage_usage_level(
    used_percent: f64,
    thresholds: &StorageUsageThresholds,
) -> StorageUsageLevel {
    let has_crossed = |line: f64| {
        if thresholds.is_past_line_only {
            used_percent > line
        } else {
            used_percent >= line
        }
    };
    if has_crossed(thresholds.critical_percent) {
        StorageUsageLevel::Critical
    } else if has_crossed(thresholds.warning_percent) {
        StorageUsageLevel::Warning
    } else {
        StorageUsageLevel::Normal
    }
}

/// `getStorageUsage`: the reading, or `None` when the store reported no capacity
/// (or none above zero), or neither what is available nor what is used.
pub fn storage_usage(
    input: StorageUsageInput,
    thresholds: &StorageUsageThresholds,
) -> Option<StorageUsage> {
    let capacity = read_storage_number(input.capacity).filter(|capacity| *capacity > 0.0)?;
    let available = read_storage_number(input.available);
    let reported_used = read_storage_number(input.used);
    let free = match available {
        Some(available) => js_min(js_max(available, 0.0), capacity),
        // Thin-provisioned stores can report more used than they hold.
        None => capacity - js_min(js_max(reported_used?, 0.0), capacity),
    };
    let used = capacity - free;
    let used_percent = (used / capacity) * 100.0;
    Some(StorageUsage {
        capacity,
        used,
        free,
        used_percent,
        level: storage_usage_level(used_percent, thresholds),
    })
}

/// `Math.max(a, b)` of two finite numbers.
fn js_max(a: f64, b: f64) -> f64 {
    if a >= b {
        a
    } else {
        b
    }
}

/// `Math.min(a, b)` of two finite numbers.
fn js_min(a: f64, b: f64) -> f64 {
    if a <= b {
        a
    } else {
        b
    }
}

/// `getStorageUsedPercentFigure`: whole and rounded down, so 100% means nothing
/// at all is left and 89.9% never reads as a full 90%.
pub fn storage_used_percent_figure(usage: &StorageUsage) -> f64 {
    usage.used_percent.floor()
}

/// `formatStorageUsedPercent(usage, "en")`: `"72%"`.
pub fn format_storage_used_percent(usage: &StorageUsage) -> String {
    english_figure(storage_used_percent_figure(usage), 0, false, true)
}

/// `formatReaderFigure` in English: `toFixed`, trailing zeros dropped when asked
/// (`Number(fixed).toString()`), a percent sign when it is one.
fn english_figure(
    value: f64,
    decimals: u32,
    drop_trailing_zeros: bool,
    is_percent: bool,
) -> String {
    let fixed = to_fixed(value, decimals);
    let figure = if drop_trailing_zeros {
        number_to_string(string_to_number(&fixed))
    } else {
        fixed
    };
    if is_percent {
        format!("{figure}%")
    } else {
        figure
    }
}

const BINARY_UNITS: [&str; 6] = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];

/// `formatStorageBytes(bytes, "en")`: binary units, as Kubernetes sizes a volume
/// and `df -h` writes them (`"36.2 GiB"`, `"512 GiB"`, `"1.5 TiB"`), one decimal
/// below 100 and none from there, held to the unit by a no-break space.
pub fn format_storage_bytes(bytes: f64) -> String {
    if !bytes.is_finite() || bytes < 1024.0 {
        let whole = if bytes.is_finite() {
            js_max(0.0, math_round(bytes))
        } else {
            0.0
        };
        return format!("{}\u{a0}B", english_figure(whole, 0, false, false));
    }
    let mut value = bytes / 1024.0;
    let mut unit_index = 0;
    while value >= 1024.0 && unit_index < BINARY_UNITS.len() - 1 {
        value /= 1024.0;
        unit_index += 1;
    }
    // 1023.96 KiB written with one decimal reads 1024.0: it is the next unit.
    if string_to_number(&to_fixed(value, 1)) >= 1024.0 && unit_index < BINARY_UNITS.len() - 1 {
        value /= 1024.0;
        unit_index += 1;
    }
    let unit = BINARY_UNITS.get(unit_index).copied().unwrap_or("EiB");
    let decimals = if value >= 100.0 { 0 } else { 1 };
    format!(
        "{}\u{a0}{unit}",
        english_figure(value, decimals, true, false)
    )
}

/// `formatStorageCount(count, "en")`: a count of inodes, compact (`"1.2M"`,
/// `"830K"`, `"512"`).
pub fn format_storage_count(count: f64) -> String {
    let whole = if count.is_finite() {
        js_max(0.0, count)
    } else {
        0.0
    };
    for (divisor, letter) in [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")] {
        if whole >= divisor {
            let value = whole / divisor;
            let decimals = if value >= 100.0 { 0 } else { 1 };
            return format!("{}{letter}", english_figure(value, decimals, true, false));
        }
    }
    english_figure(math_round(whole), 0, false, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    fn usage(
        capacity: Option<f64>,
        available: Option<f64>,
        used: Option<f64>,
    ) -> Option<StorageUsage> {
        storage_usage(
            StorageUsageInput {
                capacity,
                available,
                used,
            },
            &DEFAULT_STORAGE_USAGE_THRESHOLDS,
        )
    }

    #[test]
    fn reads_used_as_everything_that_is_not_available_as_df_does() {
        assert_eq!(
            usage(Some(50.0 * GIB), Some(14.0 * GIB), None),
            Some(StorageUsage {
                capacity: 50.0 * GIB,
                used: 36.0 * GIB,
                free: 14.0 * GIB,
                used_percent: 72.0,
                level: StorageUsageLevel::Normal,
            })
        );
    }

    #[test]
    fn takes_what_is_used_when_the_store_reports_no_available() -> Result<(), String> {
        let reading = usage(Some(1000.0), None, Some(850.0)).ok_or("a reading")?;
        assert_eq!(reading.used, 850.0);
        assert_eq!(reading.free, 150.0);
        assert_eq!(reading.used_percent, 85.0);
        assert_eq!(reading.level, StorageUsageLevel::Warning);
        Ok(())
    }

    #[test]
    fn believes_available_over_used_when_a_store_reports_both() -> Result<(), String> {
        // Reserved blocks: used + available can be less than capacity.
        let reading = usage(Some(100.0), Some(5.0), Some(80.0)).ok_or("a reading")?;
        assert_eq!(reading.used, 95.0);
        assert_eq!(reading.free, 5.0);
        assert_eq!(reading.level, StorageUsageLevel::Critical);
        Ok(())
    }

    #[test]
    fn reads_the_text_a_bigint_column_arrives_as() -> Result<(), String> {
        let reading = usage(
            read_storage_text("53687091200"),
            read_storage_text("5368709120"),
            None,
        )
        .ok_or("a reading")?;
        assert_eq!(reading.capacity, 53_687_091_200.0);
        assert_eq!(reading.free, 5_368_709_120.0);
        assert!((reading.used_percent - 90.0).abs() < 1e-10);
        Ok(())
    }

    #[test]
    fn is_none_when_nothing_usable_was_reported_so_a_page_says_none_was() {
        // No capacity, an empty one, zero, a negative one, one that is no number.
        assert_eq!(usage(None, Some(10.0), None), None);
        assert_eq!(usage(read_storage_text(""), Some(10.0), None), None);
        assert_eq!(usage(Some(0.0), Some(0.0), None), None);
        assert_eq!(usage(Some(-5.0), Some(1.0), None), None);
        assert_eq!(usage(read_storage_text("lots"), Some(1.0), None), None);
        assert_eq!(usage(Some(f64::INFINITY), Some(1.0), None), None);
        // Neither available nor used, and an available that is no number.
        assert_eq!(usage(Some(100.0), None, None), None);
        assert_eq!(usage(Some(100.0), read_storage_text("x"), None), None);
    }

    #[test]
    fn never_reads_more_free_than_the_capacity_or_less_than_none() -> Result<(), String> {
        let over = usage(Some(100.0), Some(150.0), None).ok_or("a reading")?;
        assert_eq!((over.used, over.free, over.used_percent), (0.0, 100.0, 0.0));
        let under = usage(Some(100.0), Some(-3.0), None).ok_or("a reading")?;
        assert_eq!(
            (under.used, under.free, under.used_percent),
            (100.0, 0.0, 100.0)
        );
        assert_eq!(under.level, StorageUsageLevel::Critical);
        Ok(())
    }

    #[test]
    fn never_reads_more_used_than_the_capacity_holds() -> Result<(), String> {
        let thin = usage(Some(100.0), None, Some(140.0)).ok_or("a reading")?;
        assert_eq!(
            (thin.used, thin.free, thin.used_percent),
            (100.0, 0.0, 100.0)
        );
        let negative = usage(Some(100.0), None, Some(-1.0)).ok_or("a reading")?;
        assert_eq!((negative.used, negative.free), (0.0, 100.0));
        Ok(())
    }

    #[test]
    fn takes_a_pages_own_lines() {
        // Ceph's nearfull is 85%.
        let reading = storage_usage(
            StorageUsageInput {
                capacity: Some(100.0),
                available: None,
                used: Some(82.0),
            },
            &StorageUsageThresholds {
                warning_percent: 85.0,
                critical_percent: 95.0,
                is_past_line_only: false,
            },
        );
        assert_eq!(
            reading.map(|reading| reading.level),
            Some(StorageUsageLevel::Normal)
        );
    }

    #[test]
    fn turns_nearly_full_at_80_and_almost_out_of_space_at_90_by_default() {
        assert_eq!(DEFAULT_STORAGE_USAGE_THRESHOLDS.warning_percent, 80.0);
        assert_eq!(DEFAULT_STORAGE_USAGE_THRESHOLDS.critical_percent, 90.0);
        let level = |percent: f64| storage_usage_level(percent, &DEFAULT_STORAGE_USAGE_THRESHOLDS);
        assert_eq!(level(0.0), StorageUsageLevel::Normal);
        assert_eq!(level(79.99), StorageUsageLevel::Normal);
        assert_eq!(level(80.0), StorageUsageLevel::Warning);
        assert_eq!(level(89.99), StorageUsageLevel::Warning);
        assert_eq!(level(90.0), StorageUsageLevel::Critical);
        assert_eq!(level(100.0), StorageUsageLevel::Critical);
    }

    #[test]
    fn a_page_whose_lines_are_crossed_only_past_them_turns_past_the_line() {
        let ceph = StorageUsageThresholds {
            warning_percent: 85.0,
            critical_percent: 95.0,
            is_past_line_only: true,
        };
        assert_eq!(storage_usage_level(85.0, &ceph), StorageUsageLevel::Normal);
        assert_eq!(storage_usage_level(85.1, &ceph), StorageUsageLevel::Warning);
        assert_eq!(storage_usage_level(95.0, &ceph), StorageUsageLevel::Warning);
        assert_eq!(
            storage_usage_level(95.1, &ceph),
            StorageUsageLevel::Critical
        );
    }

    #[test]
    fn the_used_percent_a_page_writes_rounds_down() -> Result<(), String> {
        let nearly_critical = usage(Some(1000.0), None, Some(899.0)).ok_or("a reading")?;
        assert_eq!(storage_used_percent_figure(&nearly_critical), 89.0);
        assert_eq!(nearly_critical.level, StorageUsageLevel::Warning);
        let almost_full = usage(Some(1000.0), None, Some(999.0)).ok_or("a reading")?;
        // Not "100%" while anything at all is left.
        assert_eq!(storage_used_percent_figure(&almost_full), 99.0);
        assert_eq!(format_storage_used_percent(&almost_full), "99%");
        let some = usage(Some(100.0), None, Some(72.0)).ok_or("a reading")?;
        assert_eq!(format_storage_used_percent(&some), "72%");
        Ok(())
    }

    #[test]
    fn writes_binary_units_as_kubernetes_sizes_a_volume() {
        assert_eq!(format_storage_bytes(50.0 * GIB), "50\u{a0}GiB");
        assert_eq!(format_storage_bytes(36.2 * GIB), "36.2\u{a0}GiB");
        assert_eq!(format_storage_bytes(512.0 * GIB), "512\u{a0}GiB");
        assert_eq!(format_storage_bytes(1.5 * 1024.0 * GIB), "1.5\u{a0}TiB");
        assert_eq!(format_storage_bytes(5000.0 * GIB), "4.9\u{a0}TiB");
        assert_eq!(format_storage_bytes(1536.0), "1.5\u{a0}KiB");
        assert_eq!(
            format_storage_bytes(300.0 * 1024.0 * 1024.0),
            "300\u{a0}MiB"
        );
        // An exact half is rounded up, as toFixed rounds it.
        assert_eq!(format_storage_bytes(1.25 * GIB), "1.3\u{a0}GiB");
    }

    #[test]
    fn writes_a_few_bytes_as_bytes_and_nothing_as_zero_bytes() {
        assert_eq!(format_storage_bytes(0.0), "0\u{a0}B");
        assert_eq!(format_storage_bytes(999.0), "999\u{a0}B");
        assert_eq!(format_storage_bytes(-20.0), "0\u{a0}B");
        assert_eq!(format_storage_bytes(f64::NAN), "0\u{a0}B");
    }

    #[test]
    fn moves_up_a_unit_rather_than_writing_1024_of_the_one_below() {
        assert_eq!(format_storage_bytes(1024.0 * 1024.0 - 10.0), "1\u{a0}MiB");
    }

    #[test]
    fn keeps_its_number_and_its_unit_on_one_line() {
        assert!(!format_storage_bytes(36.2 * GIB).contains(' '));
    }

    #[test]
    fn writes_inodes_compactly_keeping_the_scale_letter() {
        assert_eq!(format_storage_count(512.0), "512");
        assert_eq!(format_storage_count(830_000.0), "830K");
        assert_eq!(format_storage_count(3_276_800.0), "3.3M");
        assert_eq!(format_storage_count(12_500_000_000.0), "12.5B");
        assert_eq!(format_storage_count(-1.0), "0");
    }

    #[test]
    fn reads_numbers_and_numeric_text_and_nothing_else() {
        assert_eq!(read_storage_number(Some(5.0)), Some(5.0));
        assert_eq!(read_storage_text("5"), Some(5.0));
        assert_eq!(read_storage_text(""), None);
        assert_eq!(read_storage_number(None), None);
        assert_eq!(read_storage_text("five"), None);
        assert_eq!(read_storage_number(Some(f64::INFINITY)), None);
        assert_eq!(read_storage_number(Some(f64::NAN)), None);
    }

    #[test]
    fn a_reading_serializes_as_nodes_object() -> Result<(), String> {
        let reading = usage(Some(1000.0), None, Some(850.0)).ok_or("a reading")?;
        assert_eq!(
            serde_json::to_value(reading).map_err(|error| error.to_string())?,
            json!({
                "capacity": 1000,
                "used": 850,
                "free": 150,
                "usedPercent": 85,
                "level": "warning",
            })
        );
        Ok(())
    }
}
