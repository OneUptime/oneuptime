//! What a time server says of itself, in the words of a root cause (`NtpMonitorUtil`), which
//! the Dashboard reads back in the reader's language.

use super::{detail, js_number, number_at, text_at};
use ou_markdown::escape::MarkdownText;
use serde_json::Value;

/// The facts of a server that answered (`getNtpResponseDetails`).
pub(super) fn facts(ntp: &Value) -> Vec<MarkdownText> {
    let synchronized = ntp.get("isSynchronized") == Some(&Value::Bool(true));
    let leap = number_at(ntp, "/leapIndicator").map(|leap| {
        let meaning = match js_number(leap).as_str() {
            "0" => "No leap second pending",
            "1" => "A leap second will be added at the end of the day",
            "2" => "A leap second will be removed at the end of the day",
            "3" => "Alarm: the server's clock is not synchronized",
            _ => "Unknown",
        };
        format!("{} ({meaning})", js_number(leap))
    });
    [
        (
            "- Synchronized: ",
            Some(if synchronized { "Yes" } else { "No" }.to_string()),
        ),
        ("- Stratum: ", stratum(ntp)),
        (
            "- Clock Offset: ",
            number_at(ntp, "/clockOffsetInMs").map(clock_offset),
        ),
        ("- Leap Indicator: ", leap),
        (
            "- Reference: ",
            text_at(ntp, "referenceId").map(str::to_string),
        ),
        (
            "- Root Dispersion: ",
            number_at(ntp, "/rootDispersionInMs").map(milliseconds),
        ),
        (
            "- Server Address: ",
            text_at(ntp, "serverAddress").map(str::to_string),
        ),
    ]
    .into_iter()
    .filter_map(|(label, value)| Some(detail(label, &value?)))
    .collect()
}

/// The server's stratum and what it means (`describeStratum`).
pub(super) fn stratum(ntp: &Value) -> Option<String> {
    let stratum = number_at(ntp, "/stratum")?;
    Some(if stratum == 0.0 {
        match text_at(ntp, "kissCode") {
            Some(code) => format!("0 (kiss-o'-death {code})"),
            None => "0 (unspecified, not synchronized)".to_string(),
        }
    } else {
        let meaning = if stratum == 1.0 {
            "primary server"
        } else if stratum <= 15.0 {
            "secondary server"
        } else {
            "not synchronized"
        };
        format!("{} ({meaning})", js_number(stratum))
    })
}

/// How far the server's clock is from the probe's (`describeClockOffset`).
pub(super) fn clock_offset(offset: f64) -> String {
    if offset == 0.0 {
        return "in step with the probe".to_string();
    }
    let way = if offset > 0.0 { "ahead of" } else { "behind" };
    format!("{} {way} the probe", milliseconds(offset.abs()))
}

/// At most three digits below a second and none after it: 0.042, 12.3, 1,532.
pub(super) fn milliseconds(value: f64) -> String {
    let places = match value.abs() {
        size if size >= 100.0 => 0,
        size if size >= 10.0 => 1,
        size if size >= 1.0 => 2,
        _ => 3,
    };
    let scale = 10_f64.powi(places);
    let number = js_number((value * scale).round() / scale);
    let (whole, fraction) = match number.split_once('.') {
        Some((whole, fraction)) => (whole, format!(".{fraction}")),
        None => (number.as_str(), String::new()),
    };
    let mut grouped = String::new();
    for (place, digit) in whole.chars().enumerate() {
        if place > 0 && (whole.len() - place) % 3 == 0 && digit.is_ascii_digit() {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{grouped}{fraction} ms")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// What `NtpMonitorUtil` of release 18.8.0 writes for the same readings.
    #[test]
    fn a_time_server_is_described_as_the_dashboard_reads_it_back() {
        for (offset, words) in [
            (0.0, "in step with the probe"),
            (0.0421, "0.042 ms ahead of the probe"),
            (12.34, "12.3 ms ahead of the probe"),
            (-1.234, "1.23 ms behind the probe"),
            (-1532.4, "1,532 ms behind the probe"),
            (3_600_000.0, "3,600,000 ms ahead of the probe"),
        ] {
            assert_eq!(clock_offset(offset), words);
        }
        for (server, words) in [
            (
                json!({ "stratum": 0, "kissCode": "RATE" }),
                Some("0 (kiss-o'-death RATE)"),
            ),
            (
                json!({ "stratum": 0 }),
                Some("0 (unspecified, not synchronized)"),
            ),
            (json!({ "stratum": 1 }), Some("1 (primary server)")),
            (json!({ "stratum": 3 }), Some("3 (secondary server)")),
            (json!({ "stratum": 16 }), Some("16 (not synchronized)")),
            (json!({}), None),
        ] {
            assert_eq!(stratum(&server).as_deref(), words, "{server}");
        }
        let said: Vec<String> = facts(&json!({
            "isOnline": true, "isSynchronized": false, "stratum": 16, "clockOffsetInMs": -120.5,
            "leapIndicator": 3, "referenceId": "INIT", "rootDispersionInMs": 3.25,
            "serverAddress": "192.0.2.53",
        }))
        .into_iter()
        .map(MarkdownText::into_string)
        .collect();
        assert_eq!(
            said,
            [
                "- Synchronized: No",
                "- Stratum: 16 (not synchronized)",
                "- Clock Offset: 121 ms behind the probe",
                "- Leap Indicator: 3 (Alarm: the server's clock is not synchronized)",
                "- Reference: INIT",
                "- Root Dispersion: 3.25 ms",
                "- Server Address: 192.0.2.53",
            ]
        );
    }
}
