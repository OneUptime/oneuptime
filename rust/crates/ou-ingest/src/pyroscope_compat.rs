//! Pyroscope legacy application name parsing, `from`/`until` timestamp normalization,
//! and JFR magic-header detection (matching Node `PyroscopeProfiles.ts` & `PyroscopeTime.ts`).

/// Error message returned with HTTP 400 when a Pyroscope upload is in JFR format.
pub const JFR_UNSUPPORTED_MESSAGE: &str = "JFR format is not supported. Send profiles in pprof format instead, or collect via Grafana Alloy's eBPF profiler (pyroscope.ebpf) which pushes pprof to /pyroscope/push.v1.PusherService/Push.";

const LEGACY_PROFILE_TYPE_SUFFIXES: &[&str] = &[
    ".cpu",
    ".wall",
    ".alloc_objects",
    ".alloc_space",
    ".inuse_objects",
    ".inuse_space",
    ".goroutine",
    ".mutex_count",
    ".mutex_duration",
    ".block_count",
    ".block_duration",
    ".contention",
    ".itimer",
];

// 2000-01-01T00:00:00Z in unix nanoseconds.
const MIN_PROFILE_UNIX_NANO: u64 = 946_684_800_000_000_000;
const MAX_PROFILE_FUTURE_SKEW_NANO: u64 = 24 * 60 * 60 * 1_000_000_000;

/// Returns `true` when `raw` starts with the Java Flight Recorder (`FLR\0`) magic header.
pub fn is_jfr_payload(raw: &[u8]) -> bool {
    raw.starts_with(b"FLR\0")
}

/// Returns `true` when `name` uses Pyroscope's legacy `appName.profileType{k=v}` spelling.
pub fn is_legacy_pyroscope_app_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.contains('{')
        || LEGACY_PROFILE_TYPE_SUFFIXES
            .iter()
            .any(|suffix| trimmed.ends_with(suffix))
}

/// Parses a Pyroscope application selector (`appName.profileType{k=v,...}`), stripping any
/// `{...}` label block and legacy profile-type suffix, and returning `(clean_name, labels)`.
pub fn parse_pyroscope_app_name(raw: &str) -> (String, Vec<(String, String)>) {
    let trimmed = raw.trim();
    let (base_raw, labels) = if let Some(brace_idx) = trimmed.find('{') {
        let base = &trimmed[..brace_idx];
        let rest = &trimmed[brace_idx + 1..];
        let inner = rest.strip_suffix('}').unwrap_or(rest);
        let parsed = inner
            .split(',')
            .filter_map(|part| {
                let (k, v) = part.split_once('=')?;
                let key = k.trim();
                let val = v.trim().trim_matches(|c| c == '"' || c == '\'').trim();
                (!key.is_empty() && !val.is_empty()).then(|| (key.to_string(), val.to_string()))
            })
            .collect();
        (base.trim(), parsed)
    } else {
        (trimmed, Vec::new())
    };
    let clean = LEGACY_PROFILE_TYPE_SUFFIXES
        .iter()
        .find_map(|suffix| base_raw.strip_suffix(suffix))
        .unwrap_or(base_raw)
        .trim()
        .to_string();
    (clean, labels)
}

fn is_plausible_profile_unix_nano(value: u64, now_ns: u64) -> bool {
    value >= MIN_PROFILE_UNIX_NANO && value <= now_ns.saturating_add(MAX_PROFILE_FUTURE_SKEW_NANO)
}

/// Parses a Pyroscope `from`/`until` query parameter (10-digit s, 13-digit ms, 16-digit us,
/// or 19-digit ns) into unix nanoseconds, returning `None` for missing/relative/implausible inputs.
pub fn parse_pyroscope_time_param(raw: Option<&str>, now_ns: u64) -> Option<u64> {
    let digits: String = raw?
        .trim()
        .chars()
        .filter(|c| !matches!(c, '_' | ',' | ' '))
        .collect();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val = digits.parse::<u128>().ok()?;
    if val == 0 {
        return None;
    }
    let scaled: u128 = match digits.len() {
        13 => val.checked_mul(1_000_000)?,
        16 => val.checked_mul(1_000)?,
        19 => val,
        _ => val.checked_mul(1_000_000_000)?,
    };
    let unix_ns = u64::try_from(scaled).ok()?;
    is_plausible_profile_unix_nano(unix_ns, now_ns).then_some(unix_ns)
}

/// Computes `(start_unix_nano, duration_nano)` for a Pyroscope profile from pprof metadata,
/// optional `from`/`until` query timestamps, and ingestion `now_ns`.
pub(crate) fn resolve_profile_window(
    pprof_time_nanos: Option<i64>,
    pprof_duration_nanos: Option<i64>,
    from_unix_nano: Option<u64>,
    until_unix_nano: Option<u64>,
    now_ns: u64,
) -> (u64, u64) {
    let pprof_start = pprof_time_nanos
        .and_then(|t| u64::try_from(t).ok())
        .filter(|&t| t > 0 && is_plausible_profile_unix_nano(t, now_ns));
    let start_ns = pprof_start.or(from_unix_nano).unwrap_or(now_ns);
    let pprof_dur = pprof_duration_nanos
        .and_then(|d| u64::try_from(d).ok())
        .filter(|&d| d > 0);
    let duration_ns = if let Some(d) = pprof_dur {
        d
    } else if let Some(until) = until_unix_nano.filter(|&u| u >= start_ns) {
        until - start_ns
    } else {
        0
    };
    (start_ns, duration_ns)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_legacy_suffixes_labels_time_params_and_jfr_magic() {
        for suffix in LEGACY_PROFILE_TYPE_SUFFIXES {
            let raw = format!("orders-api{suffix}{{env=\"prod\",region=us-east}}");
            assert!(is_legacy_pyroscope_app_name(&raw));
            let (name, labels) = parse_pyroscope_app_name(&raw);
            assert_eq!(name, "orders-api", "suffix={suffix}");
            assert_eq!(
                labels,
                vec![
                    ("env".to_string(), "prod".to_string()),
                    ("region".to_string(), "us-east".to_string()),
                ]
            );
        }

        assert!(is_jfr_payload(b"FLR\0chunk"));
        assert!(!is_jfr_payload(b"FLR1"));

        let now_ns: u64 = 1_750_000_000_000_000_000;
        // 10-digit seconds, 13-digit ms, 16-digit us, 19-digit ns
        assert_eq!(
            parse_pyroscope_time_param(Some("1750000000"), now_ns),
            Some(1_750_000_000_000_000_000)
        );
        assert_eq!(
            parse_pyroscope_time_param(Some("1750000000123"), now_ns),
            Some(1_750_000_000_123_000_000)
        );
        assert_eq!(
            parse_pyroscope_time_param(Some("1750000000123456"), now_ns),
            Some(1_750_000_000_123_456_000)
        );
        assert_eq!(
            parse_pyroscope_time_param(Some("1750000000123456789"), now_ns),
            Some(1_750_000_000_123_456_789)
        );
        assert_eq!(parse_pyroscope_time_param(Some("now-10s"), now_ns), None);
        assert_eq!(parse_pyroscope_time_param(Some("0"), now_ns), None);

        // Window resolution: pprof time > from > now; pprof duration > (until - start) > 0
        let from_ns = 1_749_999_900_000_000_000;
        let until_ns = 1_749_999_960_000_000_000;
        assert_eq!(
            resolve_profile_window(None, None, Some(from_ns), Some(until_ns), now_ns),
            (from_ns, 60_000_000_000)
        );
        // Implausible pprof timestamp (e.g. 1970 microsecond mix-up) falls back to `from`
        assert_eq!(
            resolve_profile_window(Some(1_750_000_000_000), Some(0), Some(from_ns), Some(until_ns), now_ns),
            (from_ns, 60_000_000_000)
        );
    }
}
