//! OpenMetrics 1.0 text exposition parser
//! (`packages/Probe/Utils/XcpNg/OpenMetricsText.ts` at `9d77202ce4e`).

use std::collections::HashMap;

/// Metric type declared by `# TYPE <family> <type>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMetricsType {
    Gauge,
    Counter,
    Histogram,
    Summary,
    Stateset,
    Info,
    GaugeHistogram,
    Unknown,
}

impl OpenMetricsType {
    /// Parses a lowercase OpenMetrics type token.
    pub fn from_token(token: &str) -> Self {
        match token.trim().to_ascii_lowercase().as_str() {
            "gauge" => Self::Gauge,
            "counter" => Self::Counter,
            "histogram" => Self::Histogram,
            "summary" => Self::Summary,
            "stateset" => Self::Stateset,
            "info" => Self::Info,
            "gaugehistogram" => Self::GaugeHistogram,
            _ => Self::Unknown,
        }
    }

    /// Returns the canonical OpenMetrics / Prometheus type string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gauge => "gauge",
            Self::Counter => "counter",
            Self::Histogram => "histogram",
            Self::Summary => "summary",
            Self::Stateset => "stateset",
            Self::Info => "info",
            Self::GaugeHistogram => "gaugehistogram",
            Self::Unknown => "unknown",
        }
    }
}

/// One parsed OpenMetrics sample line (`OpenMetricsSample`).
#[derive(Debug, Clone, PartialEq)]
pub struct OpenMetricsSample {
    /// Series name as written.
    pub name: String,
    /// Metric family name from `# TYPE` (or `name` itself).
    pub family: String,
    /// Metric type from `# TYPE` (or `Unknown`).
    pub metric_type: OpenMetricsType,
    /// Unescaped `# HELP` description (empty if absent).
    pub help: String,
    /// Labels in written order.
    pub labels: Vec<(String, String)>,
    /// Parsed sample value (may be `NaN`/`Inf` before OTLP filtering).
    pub value: f64,
    /// Timestamp in seconds since Unix epoch, if present.
    pub timestamp_seconds: Option<f64>,
}

/// Complete OpenMetrics text parse output (`OpenMetricsParseResult`).
#[derive(Debug, Clone)]
pub struct OpenMetricsParseResult {
    /// Parsed samples in document order.
    pub samples: Vec<OpenMetricsSample>,
    /// True when `# EOF` terminated the document.
    pub has_eof: bool,
    /// Count of non-blank lines that were neither valid comments nor valid samples.
    pub invalid_line_count: usize,
    /// First invalid line (truncated to 120 chars), for diagnostics.
    pub first_invalid_line: Option<String>,
}

const FAMILY_SUFFIXES: &[&str] = &[
    "_total", "_created", "_count", "_sum", "_bucket", "_gcount", "_gsum", "_info",
];

/// Unescapes OpenMetrics `\\`, `\"`, and `\n` sequences (`unescapeOpenMetrics`).
pub fn unescape_openmetrics(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('n') => {
                let _ = chars.next();
                out.push('\n');
            }
            Some('\\') => {
                let _ = chars.next();
                out.push('\\');
            }
            Some('"') => {
                let _ = chars.next();
                out.push('"');
            }
            Some(other) => {
                let _ = chars.next();
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Parses an OpenMetrics numeric token: decimal float, `NaN`, `+Inf`/`Inf`, `-Inf`
/// (`parseOpenMetricsNumber`).
pub fn parse_openmetrics_number(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed {
        "NaN" => return Some(f64::NAN),
        "+Inf" | "Inf" => return Some(f64::INFINITY),
        "-Inf" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    if !is_decimal_number(trimmed) {
        return None;
    }
    let val = trimmed.parse::<f64>().ok()?;
    if val.is_nan() {
        None
    } else {
        Some(val)
    }
}

fn is_decimal_number(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    let mut digits_before = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        digits_before += 1;
        i += 1;
    }
    let mut digits_after = 0usize;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            digits_after += 1;
            i += 1;
        }
    }
    if digits_before == 0 && digits_after == 0 {
        return false;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    i == bytes.len()
}

fn is_metric_name_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b':'
}

fn is_metric_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b':'
}

fn is_label_name_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_label_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Parsed parts of one OpenMetrics sample line (`ParsedSampleLine`).
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSampleLine {
    /// Metric name.
    pub name: String,
    /// Labels in written order.
    pub labels: Vec<(String, String)>,
    /// Numeric sample value.
    pub value: f64,
    /// Optional timestamp in seconds.
    pub timestamp_seconds: Option<f64>,
}

/// Parses one OpenMetrics sample line (`parseOpenMetricsSampleLine`).
pub fn parse_openmetrics_sample_line(line: &str) -> Option<ParsedSampleLine> {
    let bytes = line.as_bytes();
    if bytes.is_empty() || !is_metric_name_start(bytes[0]) {
        return None;
    }
    let mut pos = 1usize;
    while pos < bytes.len() && is_metric_name_char(bytes[pos]) {
        pos += 1;
    }
    let name = line[..pos].to_string();
    let mut labels = Vec::new();

    if pos < bytes.len() && bytes[pos] == b'{' {
        pos += 1;
        while pos < bytes.len() && bytes[pos] != b'}' {
            if !is_label_name_start(bytes[pos]) {
                return None;
            }
            let lbl_start = pos;
            pos += 1;
            while pos < bytes.len() && is_label_name_char(bytes[pos]) {
                pos += 1;
            }
            let label_name = line[lbl_start..pos].to_string();
            if pos + 1 >= bytes.len() || bytes[pos] != b'=' || bytes[pos + 1] != b'"' {
                return None;
            }
            pos += 2;
            let val_start = pos;
            let mut closed = false;
            while pos < bytes.len() {
                if bytes[pos] == b'\\' && pos + 1 < bytes.len() {
                    pos += 2;
                    continue;
                }
                if bytes[pos] == b'"' {
                    closed = true;
                    break;
                }
                pos += 1;
            }
            if !closed {
                return None;
            }
            let raw_val = &line[val_start..pos];
            pos += 1; // skip closing quote
            labels.push((label_name, unescape_openmetrics(raw_val)));
            if pos < bytes.len() && bytes[pos] == b',' {
                pos += 1;
            }
        }
        if pos >= bytes.len() || bytes[pos] != b'}' {
            return None;
        }
        pos += 1;
    }

    if pos >= bytes.len() || bytes[pos] != b' ' {
        return None;
    }

    let rest = &line[pos..];
    let value_part = match rest.find(" # ") {
        Some(idx) => rest[..idx].trim(),
        None => rest.trim(),
    };
    let fields: Vec<&str> = value_part.split_whitespace().collect();
    if fields.is_empty() || fields.len() > 2 {
        return None;
    }

    let value = parse_openmetrics_number(fields[0])?;
    let timestamp_seconds = if fields.len() == 2 {
        let ts = parse_openmetrics_number(fields[1])?;
        if !ts.is_finite() {
            return None;
        }
        Some(ts)
    } else {
        None
    };

    Some(ParsedSampleLine {
        name,
        labels,
        value,
        timestamp_seconds,
    })
}

fn find_family(name: &str, types: &HashMap<String, OpenMetricsType>) -> String {
    if types.contains_key(name) {
        return name.to_string();
    }
    for suffix in FAMILY_SUFFIXES {
        if let Some(family) = name.strip_suffix(suffix) {
            if types.contains_key(family) {
                return family.to_string();
            }
        }
    }
    name.to_string()
}

fn parse_metadata_comment(line: &str) -> Option<(&str, &str, &str)> {
    let rest = line.strip_prefix('#')?.trim_start();
    let (keyword, after_kw) = rest.split_once(char::is_whitespace)?;
    if !matches!(keyword, "HELP" | "TYPE" | "UNIT") {
        return None;
    }
    let after_kw = after_kw.trim_start();
    if after_kw.is_empty() {
        return None;
    }
    let (family, tail) = after_kw
        .split_once(char::is_whitespace)
        .map_or((after_kw, ""), |(family, tail)| (family, tail.trim_start()));
    let fbytes = family.as_bytes();
    if !is_metric_name_start(fbytes[0]) || !fbytes[1..].iter().all(|&b| is_metric_name_char(b)) {
        return None;
    }
    Some((keyword, family, tail))
}

/// Parses an OpenMetrics 1.0 text body (`parseOpenMetricsText`).
pub fn parse_openmetrics_text(text: &str) -> OpenMetricsParseResult {
    let mut result = OpenMetricsParseResult {
        samples: Vec::new(),
        has_eof: false,
        invalid_line_count: 0,
        first_invalid_line: None,
    };
    let mut types: HashMap<String, OpenMetricsType> = HashMap::new();
    let mut helps: HashMap<String, String> = HashMap::new();

    let note_invalid = |res: &mut OpenMetricsParseResult, line: &str| {
        res.invalid_line_count += 1;
        if res.first_invalid_line.is_none() {
            let clipped = if line.chars().count() > 120 {
                let prefix: String = line.chars().take(119).collect();
                format!("{prefix}…")
            } else {
                line.to_string()
            };
            res.first_invalid_line = Some(clipped);
        }
    };

    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if result.has_eof {
            if !line.trim().is_empty() {
                note_invalid(&mut result, line);
            }
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with('#') {
            if line.trim() == "# EOF" {
                result.has_eof = true;
                continue;
            }
            if let Some((keyword, family, tail)) = parse_metadata_comment(line) {
                if keyword == "TYPE" {
                    types.insert(family.to_string(), OpenMetricsType::from_token(tail));
                } else if keyword == "HELP" {
                    helps.insert(family.to_string(), unescape_openmetrics(tail));
                }
            }
            continue;
        }

        let Some(sample) = parse_openmetrics_sample_line(line) else {
            note_invalid(&mut result, line);
            continue;
        };

        let family = find_family(&sample.name, &types);
        let metric_type = types
            .get(&family)
            .copied()
            .unwrap_or(OpenMetricsType::Unknown);
        let help = helps.get(&family).cloned().unwrap_or_default();
        result.samples.push(OpenMetricsSample {
            name: sample.name,
            family,
            metric_type,
            help,
            labels: sample.labels,
            value: sample.value,
            timestamp_seconds: sample.timestamp_seconds,
        });
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openmetrics_with_escapes_timestamps_exemplars_and_eof() {
        let text = "\
# HELP xcp_host_cpu_average Host \\\"CPU\\\"\\nusage\r\n\
# TYPE xcp_host_cpu_average gauge\r\n\
xcp_host_cpu_average{pool_id=\"p1\",host_name=\"h\\\\1\"} 0.42 1700000000 # {trace_id=\"abc\"} 0.42\r\n\
# TYPE xcp_pool_connected gauge\r\n\
xcp_pool_connected{pool_id=\"p1\",pool_name=\"Prod\"} 1\r\n\
# EOF\r\n";

        let parsed = parse_openmetrics_text(text);
        assert!(parsed.has_eof);
        assert_eq!(parsed.invalid_line_count, 0);
        assert_eq!(parsed.samples.len(), 2);
        assert_eq!(parsed.samples[0].help, "Host \"CPU\"\nusage");
        assert_eq!(parsed.samples[0].metric_type, OpenMetricsType::Gauge);
        assert_eq!(
            parsed.samples[0].labels[1],
            ("host_name".to_string(), "h\\1".to_string())
        );
        assert_eq!(parsed.samples[0].value, 0.42);
        assert_eq!(parsed.samples[0].timestamp_seconds, Some(1_700_000_000.0));
        assert_eq!(parsed.samples[1].timestamp_seconds, None);
        // Whatever kind of space stands before its text.
        assert_eq!(
            parse_metadata_comment("# HELP xcp_host_cpu_average\u{3000}\u{a0}Usage"),
            Some(("HELP", "xcp_host_cpu_average", "Usage"))
        );
        assert_eq!(
            parse_metadata_comment("# UNIT xcp_host_cpu_average"),
            Some(("UNIT", "xcp_host_cpu_average", ""))
        );
    }

    #[test]
    fn records_invalid_lines_and_handles_special_floats() {
        assert!(parse_openmetrics_number("NaN").is_some_and(f64::is_nan));
        assert_eq!(parse_openmetrics_number("+Inf"), Some(f64::INFINITY));
        assert_eq!(parse_openmetrics_number("-Inf"), Some(f64::NEG_INFINITY));
        assert_eq!(parse_openmetrics_number("bad"), None);

        let parsed = parse_openmetrics_text("not a valid metric line\n# EOF\nextra after eof\n");
        assert!(parsed.has_eof);
        assert_eq!(parsed.invalid_line_count, 2);
        assert_eq!(
            parsed.first_invalid_line.as_deref(),
            Some("not a valid metric line")
        );
    }
}
