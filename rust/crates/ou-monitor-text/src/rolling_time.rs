//! How far back a monitor's step looks: its rolling time (`RollingTime`).

/// Parses all 20 `RollingTime` enum strings, human duration strings (`"15m"`, `"2 hours"`,
/// `"7d"`, `"30s"`), and ISO-8601 durations (`"PT15M"`, `"PT2H"`, `"P7D"`).
pub fn parse_rolling_time_seconds(raw: &str) -> Option<i64> {
    let norm = raw.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return None;
    }
    match norm.as_str() {
        "past 1 minute" => return Some(60),
        "past 5 minutes" => return Some(5 * 60),
        "past 10 minutes" => return Some(10 * 60),
        "past 15 minutes" => return Some(15 * 60),
        "past 30 minutes" => return Some(30 * 60),
        "past 1 hour" => return Some(3_600),
        "past 2 hours" => return Some(2 * 3_600),
        "past 3 hours" => return Some(3 * 3_600),
        "past 6 hours" => return Some(6 * 3_600),
        "past 12 hours" => return Some(12 * 3_600),
        "past 1 day" => return Some(86_400),
        "past 2 days" => return Some(2 * 86_400),
        "past 3 days" => return Some(3 * 86_400),
        "past 7 days" => return Some(7 * 86_400),
        "past 14 days" => return Some(14 * 86_400),
        "past 30 days" => return Some(30 * 86_400),
        "past 60 days" => return Some(60 * 86_400),
        "past 90 days" => return Some(90 * 86_400),
        "past 180 days" => return Some(180 * 86_400),
        "past 365 days" => return Some(365 * 86_400),
        _ => {}
    }

    // ISO-8601 duration: P<n>D, PT<n>H, PT<n>M, PT<n>S, P<n>W
    if let Some(rest) = norm.strip_prefix('p') {
        let mut total: i64 = 0;
        let mut in_time = false;
        let mut num_buf = String::new();
        let mut any = false;
        for ch in rest.chars() {
            if ch == 't' {
                in_time = true;
                continue;
            }
            if ch.is_ascii_digit() {
                num_buf.push(ch);
                continue;
            }
            let val: i64 = num_buf.parse().ok()?;
            num_buf.clear();
            let mult = match (in_time, ch) {
                (false, 'w') => 7 * 86_400,
                (false, 'd') => 86_400,
                (true, 'h') => 3_600,
                (true, 'm') => 60,
                (true, 's') => 1,
                _ => return None,
            };
            total = total.saturating_add(val.saturating_mul(mult));
            any = true;
        }
        if any && total > 0 {
            return Some(total);
        }
    }

    // Human duration: "15 minutes", "2h", "7d", "30s", "10 min"
    let stripped = norm.strip_prefix("past ").unwrap_or(&norm).trim();
    let digit_end = stripped
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(stripped.len());
    if digit_end > 0 && digit_end < stripped.len() {
        let n: i64 = stripped[..digit_end].parse().ok()?;
        let unit = stripped[digit_end..].trim();
        let mult = match unit {
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600,
            "d" | "day" | "days" => 86_400,
            "w" | "wk" | "wks" | "week" | "weeks" => 7 * 86_400,
            _ => return None,
        };
        let total = n.saturating_mul(mult);
        if total > 0 {
            return Some(total);
        }
    }
    None
}
