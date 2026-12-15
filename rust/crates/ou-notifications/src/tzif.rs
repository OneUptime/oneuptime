//! Pure-Rust, zero-unsafe RFC 8536 TZif (v1/v2/v3) + POSIX TZ rule resolver
//! reading the host's IANA time-zone database (`/usr/share/zoneinfo` or `$TZDIR`).
//!
//! Used by [`crate::rules::RestrictionTimes`] to evaluate daily and weekly
//! working/restriction hours in any IANA time zone (including DST spring-forward,
//! fall-back, half-hour offsets, and Southern Hemisphere rules) with zero
//! additional crate dependencies (`#14111`).

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Utc, Weekday};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

/// Default Unix IANA time-zone database root.
const DEFAULT_ZONEINFO_DIR: &str = "/usr/share/zoneinfo";

#[derive(Debug, Clone, Copy)]
struct LocalTimeType {
    utoff: i32,
    is_dst: bool,
}

#[derive(Debug, Clone, Copy)]
enum PosixDateRule {
    /// `Mm.w.d`: month `1..=12`, week `1..=5` (`5` = last), weekday `0=Sun..=6=Sat`.
    MonthWeekDay { month: u32, week: u8, day: u8 },
    /// `Jn`: 1-based Julian day (`1..=365`), never counting Feb 29.
    JulianNoLeap(u16),
    /// `n`: 0-based Julian day (`0..=365`), counting Feb 29 in leap years.
    JulianZeroBased(u16),
}

#[derive(Debug, Clone, Copy)]
struct PosixTransition {
    date: PosixDateRule,
    /// Transition time of day in local seconds (may be negative or >= 86400 per POSIX).
    secs_of_day: i64,
}

#[derive(Debug, Clone)]
struct PosixTz {
    std_utoff: i32,
    dst: Option<(i32, PosixTransition, PosixTransition)>,
}

#[derive(Debug, Clone)]
struct IanaZone {
    transitions: Vec<(i64, usize)>,
    types: Vec<LocalTimeType>,
    posix_footer: Option<PosixTz>,
}

static ZONE_CACHE: OnceLock<RwLock<HashMap<String, Option<Arc<IanaZone>>>>> = OnceLock::new();

fn zone_cache() -> &'static RwLock<HashMap<String, Option<Arc<IanaZone>>>> {
    ZONE_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn is_valid_iana_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 {
        return false;
    }
    if name.starts_with('/') || name.ends_with('/') || name.contains('\\') {
        return false;
    }
    for segment in name.split('/') {
        if segment.is_empty() || segment.starts_with('.') {
            return false;
        }
        if !segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+' | b'.'))
        {
            return false;
        }
    }
    true
}

fn builtin_fixed_zone(name: &str) -> Option<IanaZone> {
    let utoff = match name {
        "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "Etc/GMT+0" | "Etc/GMT-0" | "Etc/GMT0" | "Z" => {
            Some(0)
        }
        _ => None,
    }?;
    Some(IanaZone {
        transitions: Vec::new(),
        types: vec![LocalTimeType {
            utoff,
            is_dst: false,
        }],
        posix_footer: None,
    })
}

fn load_iana_zone(raw_name: &str) -> Option<Arc<IanaZone>> {
    let name = raw_name.trim();
    if !is_valid_iana_name(name) {
        return None;
    }
    if let Ok(guard) = zone_cache().read() {
        if let Some(cached) = guard.get(name) {
            return cached.clone();
        }
    }
    let loaded = load_zone_uncached(name).map(Arc::new);
    if let Ok(mut guard) = zone_cache().write() {
        guard.insert(name.to_owned(), loaded.clone());
    }
    loaded
}

fn load_zone_uncached(name: &str) -> Option<IanaZone> {
    if let Some(fixed) = builtin_fixed_zone(name) {
        return Some(fixed);
    }
    let base_dir: PathBuf = std::env::var_os("TZDIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_ZONEINFO_DIR));
    let mut path = base_dir;
    for seg in name.split('/') {
        path.push(seg);
    }
    if !Path::new(&path).is_file() {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    parse_tzif(&bytes)
}

/// Returns `true` if `timezone` names a recognized IANA time zone (e.g. `"America/New_York"`,
/// `"Europe/London"`, `"UTC"`, `"Asia/Kolkata"`).
pub fn is_known_iana_timezone(timezone: &str) -> bool {
    load_iana_zone(timezone).is_some()
}

/// Returns the UTC offset in seconds east of UTC for `timezone` at `instant`,
/// accounting for historical and future DST transitions.
pub fn utc_offset_seconds(timezone: &str, instant: DateTime<Utc>) -> Option<i32> {
    let zone = load_iana_zone(timezone)?;
    Some(zone.offset_at(instant.timestamp()))
}

/// Converts a UTC `instant` into its local wall-clock [`NaiveDateTime`] in `timezone`
/// (with exact DST handling). Returns `None` if `timezone` is unknown.
pub fn to_local_wall_clock(timezone: &str, instant: DateTime<Utc>) -> Option<NaiveDateTime> {
    let offset_secs = utc_offset_seconds(timezone, instant)?;
    let shifted = instant.checked_add_signed(Duration::seconds(i64::from(offset_secs)))?;
    Some(shifted.naive_utc())
}

impl IanaZone {
    fn offset_at(&self, epoch_secs: i64) -> i32 {
        if self.transitions.is_empty() {
            if let Some(ref posix) = self.posix_footer {
                return posix.offset_at(epoch_secs);
            }
            return self.types.first().map_or(0, |t| t.utoff);
        }
        if let Some(&(first_ts, _)) = self.transitions.first() {
            if epoch_secs < first_ts {
                return self
                    .types
                    .iter()
                    .find(|t| !t.is_dst)
                    .or_else(|| self.types.first())
                    .map_or(0, |t| t.utoff);
            }
        }
        if let (Some(&(last_ts, _)), Some(ref posix)) =
            (self.transitions.last(), &self.posix_footer)
        {
            if epoch_secs >= last_ts {
                return posix.offset_at(epoch_secs);
            }
        }
        let idx = self
            .transitions
            .partition_point(|&(ts, _)| ts <= epoch_secs);
        let trans_idx = idx.saturating_sub(1);
        let type_idx = self.transitions.get(trans_idx).map_or(0, |&(_, ti)| ti);
        self.types
            .get(type_idx)
            .or_else(|| self.types.first())
            .map_or(0, |t| t.utoff)
    }
}

// ============================================================================
// RFC 8536 TZif Binary Parser
// ============================================================================

struct TzifHeader {
    version: u8,
    isutcnt: usize,
    isstdcnt: usize,
    leapcnt: usize,
    timecnt: usize,
    typecnt: usize,
    charcnt: usize,
}

fn read_u32_be(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32_be(bytes: &[u8], offset: usize) -> Option<i32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(i32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i64_be(bytes: &[u8], offset: usize) -> Option<i64> {
    let slice = bytes.get(offset..offset + 8)?;
    Some(i64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn parse_header(bytes: &[u8], offset: usize) -> Option<TzifHeader> {
    if bytes.get(offset..offset + 4)? != b"TZif" {
        return None;
    }
    let version = *bytes.get(offset + 4)?;
    let isutcnt = usize::try_from(read_u32_be(bytes, offset + 20)?).ok()?;
    let isstdcnt = usize::try_from(read_u32_be(bytes, offset + 24)?).ok()?;
    let leapcnt = usize::try_from(read_u32_be(bytes, offset + 28)?).ok()?;
    let timecnt = usize::try_from(read_u32_be(bytes, offset + 32)?).ok()?;
    let typecnt = usize::try_from(read_u32_be(bytes, offset + 36)?).ok()?;
    let charcnt = usize::try_from(read_u32_be(bytes, offset + 40)?).ok()?;
    if typecnt == 0 {
        return None;
    }
    Some(TzifHeader {
        version,
        isutcnt,
        isstdcnt,
        leapcnt,
        timecnt,
        typecnt,
        charcnt,
    })
}

fn block_size(hdr: &TzifHeader, is_64bit: bool) -> Option<usize> {
    let time_sz = if is_64bit { 8usize } else { 4usize };
    let leap_sz = if is_64bit { 12usize } else { 8usize };
    hdr.timecnt
        .checked_mul(time_sz)?
        .checked_add(hdr.timecnt)?
        .checked_add(hdr.typecnt.checked_mul(6)?)?
        .checked_add(hdr.charcnt)?
        .checked_add(hdr.leapcnt.checked_mul(leap_sz)?)?
        .checked_add(hdr.isstdcnt)?
        .checked_add(hdr.isutcnt)
}

struct ParsedTzifBlock {
    transitions: Vec<(i64, usize)>,
    types: Vec<LocalTimeType>,
    block_end: usize,
}

fn parse_data_block(
    bytes: &[u8],
    data_start: usize,
    hdr: &TzifHeader,
    is_64bit: bool,
) -> Option<ParsedTzifBlock> {
    let time_sz = if is_64bit { 8usize } else { 4usize };
    let times_len = hdr.timecnt.checked_mul(time_sz)?;
    let idx_start = data_start.checked_add(times_len)?;
    let types_start = idx_start.checked_add(hdr.timecnt)?;
    let types_len = hdr.typecnt.checked_mul(6)?;
    let total_block = block_size(hdr, is_64bit)?;
    let block_end = data_start.checked_add(total_block)?;
    if block_end > bytes.len() || types_start.checked_add(types_len)? > bytes.len() {
        return None;
    }

    let mut transitions = Vec::with_capacity(hdr.timecnt);
    for i in 0..hdr.timecnt {
        let ts = if is_64bit {
            read_i64_be(bytes, data_start + i * 8)?
        } else {
            i64::from(read_i32_be(bytes, data_start + i * 4)?)
        };
        let ti = usize::from(*bytes.get(idx_start + i)?);
        if ti >= hdr.typecnt {
            return None;
        }
        transitions.push((ts, ti));
    }

    let mut types = Vec::with_capacity(hdr.typecnt);
    for i in 0..hdr.typecnt {
        let pos = types_start + i * 6;
        let utoff = read_i32_be(bytes, pos)?;
        let is_dst = *bytes.get(pos + 4)? != 0;
        types.push(LocalTimeType { utoff, is_dst });
    }

    Some(ParsedTzifBlock {
        transitions,
        types,
        block_end,
    })
}

fn parse_tzif(bytes: &[u8]) -> Option<IanaZone> {
    let v1_hdr = parse_header(bytes, 0)?;
    if matches!(v1_hdr.version, b'2' | b'3' | b'4') {
        let v1_size = block_size(&v1_hdr, false)?;
        let v2_offset = 44usize.checked_add(v1_size)?;
        let v2_hdr = parse_header(bytes, v2_offset)?;
        let block = parse_data_block(bytes, v2_offset + 44, &v2_hdr, true)?;
        let posix_footer = bytes
            .get(block.block_end..)
            .and_then(|tail| std::str::from_utf8(tail).ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(parse_posix_tz);
        Some(IanaZone {
            transitions: block.transitions,
            types: block.types,
            posix_footer,
        })
    } else {
        let block = parse_data_block(bytes, 44, &v1_hdr, false)?;
        Some(IanaZone {
            transitions: block.transitions,
            types: block.types,
            posix_footer: None,
        })
    }
}

// ============================================================================
// POSIX TZ Footer Parser & Evaluator (for timestamps past table end)
// ============================================================================

fn consume_tz_name(s: &str) -> Option<&str> {
    if let Some(rest) = s.strip_prefix('<') {
        let end = rest.find('>')?;
        Some(&rest[end + 1..])
    } else {
        let len = s.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
        (len >= 1).then(|| &s[len..])
    }
}

fn parse_hms_seconds(s: &str) -> Option<(i64, &str)> {
    let mut rest = s;
    let sign: i64 = if let Some(r) = rest.strip_prefix('-') {
        rest = r;
        -1
    } else if let Some(r) = rest.strip_prefix('+') {
        rest = r;
        1
    } else {
        1
    };
    let h_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if h_len == 0 {
        return None;
    }
    let hours: i64 = rest[..h_len].parse().ok()?;
    rest = &rest[h_len..];
    let mut minutes: i64 = 0;
    let mut seconds: i64 = 0;
    if let Some(after_colon) = rest.strip_prefix(':') {
        let m_len = after_colon.bytes().take_while(u8::is_ascii_digit).count();
        if m_len == 0 {
            return None;
        }
        minutes = after_colon[..m_len].parse().ok()?;
        rest = &after_colon[m_len..];
        if let Some(after_colon2) = rest.strip_prefix(':') {
            let s_len = after_colon2.bytes().take_while(u8::is_ascii_digit).count();
            if s_len == 0 {
                return None;
            }
            seconds = after_colon2[..s_len].parse().ok()?;
            rest = &after_colon2[s_len..];
        }
    }
    Some((sign * (hours * 3600 + minutes * 60 + seconds), rest))
}

fn parse_posix_transition(spec: &str) -> Option<PosixTransition> {
    let (date_part, time_part) = match spec.split_once('/') {
        Some((d, t)) => (d, Some(t)),
        None => (spec, None),
    };
    let date = if let Some(rest) = date_part.strip_prefix('M') {
        let mut parts = rest.split('.');
        let month: u32 = parts.next()?.parse().ok()?;
        let week: u8 = parts.next()?.parse().ok()?;
        let day: u8 = parts.next()?.parse().ok()?;
        if parts.next().is_some()
            || !(1..=12).contains(&month)
            || !(1..=5).contains(&week)
            || day > 6
        {
            return None;
        }
        PosixDateRule::MonthWeekDay { month, week, day }
    } else if let Some(rest) = date_part.strip_prefix('J') {
        let n: u16 = rest.parse().ok()?;
        if !(1..=365).contains(&n) {
            return None;
        }
        PosixDateRule::JulianNoLeap(n)
    } else {
        let n: u16 = date_part.parse().ok()?;
        if n > 365 {
            return None;
        }
        PosixDateRule::JulianZeroBased(n)
    };
    let secs_of_day = match time_part {
        Some(t) => {
            let (secs, rem) = parse_hms_seconds(t)?;
            if !rem.is_empty() {
                return None;
            }
            secs
        }
        None => 2 * 3600,
    };
    Some(PosixTransition { date, secs_of_day })
}

fn parse_posix_tz(raw: &str) -> Option<PosixTz> {
    let rest = consume_tz_name(raw.trim())?;
    let (std_posix_offset, rest) = parse_hms_seconds(rest)?;
    // POSIX offsets are west-positive (`EST5` => UTC-5 => utoff = -18000).
    let std_utoff = i32::try_from(-std_posix_offset).ok()?;
    if rest.is_empty() {
        return Some(PosixTz {
            std_utoff,
            dst: None,
        });
    }
    let rest = consume_tz_name(rest)?;
    let (dst_utoff, rest) = if rest.starts_with(',') {
        (std_utoff.checked_add(3600)?, rest)
    } else {
        let (dst_posix_offset, after) = parse_hms_seconds(rest)?;
        (i32::try_from(-dst_posix_offset).ok()?, after)
    };
    let rule_part = rest.strip_prefix(',')?;
    let (start_s, end_s) = rule_part.split_once(',')?;
    let start = parse_posix_transition(start_s)?;
    let end = parse_posix_transition(end_s)?;
    Some(PosixTz {
        std_utoff,
        dst: Some((dst_utoff, start, end)),
    })
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn weekday_to_sun0(wd: Weekday) -> u8 {
    match wd {
        Weekday::Sun => 0,
        Weekday::Mon => 1,
        Weekday::Tue => 2,
        Weekday::Wed => 3,
        Weekday::Thu => 4,
        Weekday::Fri => 5,
        Weekday::Sat => 6,
    }
}

fn transition_utc_epoch(year: i32, tr: PosixTransition, active_utoff: i32) -> Option<i64> {
    let date = match tr.date {
        PosixDateRule::MonthWeekDay { month, week, day } => {
            let first = NaiveDate::from_ymd_opt(year, month, 1)?;
            let first_wd = weekday_to_sun0(first.weekday());
            let offset_days = u32::from((day + 7 - first_wd) % 7);
            let mut target_day = 1 + offset_days + u32::from(week.saturating_sub(1)) * 7;
            // For week == 5 ("last occurrence of weekday in month"), step back if past end of month.
            while NaiveDate::from_ymd_opt(year, month, target_day).is_none() {
                target_day = target_day.checked_sub(7)?;
            }
            NaiveDate::from_ymd_opt(year, month, target_day)?
        }
        PosixDateRule::JulianNoLeap(n) => {
            let mut ordinal = u32::from(n);
            if is_leap_year(year) && ordinal >= 60 {
                ordinal += 1;
            }
            NaiveDate::from_yo_opt(year, ordinal)?
        }
        PosixDateRule::JulianZeroBased(n) => NaiveDate::from_yo_opt(year, u32::from(n) + 1)?,
    };
    let midnight_utc = date.and_time(NaiveTime::MIN).and_utc().timestamp();
    Some(midnight_utc + tr.secs_of_day - i64::from(active_utoff))
}

impl PosixTz {
    fn offset_at(&self, epoch_secs: i64) -> i32 {
        let Some((dst_utoff, start, end)) = self.dst else {
            return self.std_utoff;
        };
        let Some(dt) = DateTime::<Utc>::from_timestamp(epoch_secs, 0) else {
            return self.std_utoff;
        };
        let year = dt.year();
        let (Some(start_utc), Some(end_utc)) = (
            transition_utc_epoch(year, start, self.std_utoff),
            transition_utc_epoch(year, end, dst_utoff),
        ) else {
            return self.std_utoff;
        };
        let in_dst = if start_utc < end_utc {
            epoch_secs >= start_utc && epoch_secs < end_utc
        } else {
            // Southern Hemisphere (e.g. Australia/Sydney): DST spans across New Year.
            epoch_secs >= start_utc || epoch_secs < end_utc
        };
        if in_dst {
            dst_utoff
        } else {
            self.std_utoff
        }
    }
}
