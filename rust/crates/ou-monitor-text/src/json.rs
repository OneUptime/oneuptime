//! Reading the JSON Node keeps a monitor's configuration in: values wrapped as
//! `{"_type": ..., "value": ...}` (`JSONFunctions.serialize`), ids written
//! either bare or wrapped as `ObjectID`, and JavaScript's idea of truth.

use serde_json::Value;

/// Whether JavaScript reads `value` as true (`Boolean(value)`): missing,
/// `null`, `false`, `0`, `NaN` and `""` are false; everything else is true.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// An id as Node writes it: a bare string, or wrapped as an `ObjectID`.
pub fn object_id(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(id) => Some(id.clone()),
        Value::Object(wrapper) => wrapper.get("value")?.as_str().map(ToString::to_string),
        _ => None,
    }
}

/// Whether `text` is an id as `ObjectID.isValidUUID` reads one: five groups
/// of 8, 4, 4, 4 and 12 hex digits, in either case.
pub fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(group, length)| {
            group.len() == length && group.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

/// The longest id `canonical_id` reads (`MAX_ID_LENGTH`), in UTF-16 units
/// as JavaScript counts them.
const MAX_ID_LENGTH: usize = 64;

/// One spelling of an id, whichever a request used
/// (`WrongComponentKeyLimit.canonicalId`): trimmed, in lower case, without
/// braces, and with its hyphens where they belong; `None` for anything that
/// is not an id.
pub fn canonical_id(id: &str) -> Option<String> {
    if id.encode_utf16().count() > MAX_ID_LENGTH {
        return None;
    }
    let lower = ou_config::js::trim(id).to_lowercase();
    let unbraced = lower
        .strip_prefix('{')
        .and_then(|inner| inner.strip_suffix('}'))
        .unwrap_or(&lower);
    let compact: String = unbraced.split('-').collect();
    let is_id = compact.len() == 32
        && compact
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    is_id.then(|| {
        [
            &compact[..8],
            &compact[8..12],
            &compact[12..16],
            &compact[16..20],
            &compact[20..],
        ]
        .join("-")
    })
}

/// `String(value).trim().toLowerCase()` of an id, or `None` when that is empty
/// (`MonitorStepRetryHints.idOf`) or longer than any id: a text of any length may stand there.
pub fn id_of(value: Option<&Value>) -> Option<String> {
    let id = match value? {
        Value::Object(wrapper) => wrapper.get("value")?,
        id => id,
    };
    let id = id.as_str()?.trim();
    (1..=MAX_ID_LENGTH)
        .contains(&id.len())
        .then(|| id.to_ascii_lowercase())
}

/// An array's items, or none when `value` is not an array.
pub fn items(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// JavaScript's `parseInt(text)` via [`ou_config::js::parse_int`]: skips leading
/// JavaScript white space, parses an optional sign and `0x`/`0X` hex prefix, and
/// returns `None` for `NaN` or values outside `i64`.
pub fn parse_int(text: &str) -> Option<i64> {
    let parsed = ou_config::js::parse_int(text, None);
    if !parsed.is_finite() || parsed < (i64::MIN as f64) || parsed >= 9_223_372_036_854_775_808.0 {
        return None;
    }
    Some(parsed as i64)
}

/// JavaScript's `String(n)` (ECMA-262 `Number::toString`): the shortest
/// digits that read back as `n`, written out in full from 1e-7 up to 1e21
/// and with an exponent beyond (`1e+21`, `1.5e-7`).
pub fn js_number_text(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n == 0.0 {
        // -0 too.
        return "0".to_string();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let sign = if n < 0.0 { "-" } else { "" };
    // Rust writes the same shortest digits: "1.2345e-7", "1e21".
    let scientific = format!("{:e}", n.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = digits.len() as i64;
    // Where the decimal point goes: the digits times 10^(point - k).
    let point = exponent.parse::<i64>().unwrap_or(0) + 1;
    let body = if k <= point && point <= 21 {
        format!("{digits}{}", "0".repeat((point - k) as usize))
    } else if 0 < point && point <= 21 {
        let (whole, fraction) = digits.split_at(point as usize);
        format!("{whole}.{fraction}")
    } else if -6 < point && point <= 0 {
        format!("0.{}{digits}", "0".repeat((-point) as usize))
    } else {
        let power = point - 1;
        let sign = if power < 0 { '-' } else { '+' };
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        format!("{first}{rest}e{sign}{}", power.abs())
    };
    format!("{sign}{body}")
}

/// A whole number as JavaScript's `Number.isInteger` sees one.
pub fn integer(value: &Value) -> Option<i64> {
    if let Some(whole) = value.as_i64() {
        return Some(whole);
    }
    let float = value.as_f64()?;
    // Whole floats within i64 only: a status code never comes near the edge.
    (float.fract() == 0.0 && float.abs() < 9.0e15).then_some(float as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use serde_json::Map;

    /// The object a wrapped value holds (`{"_type": ..., "value": {...}}`).
    fn wrapped(value: Option<&Value>) -> Option<&Map<String, Value>> {
        value?.get("value")?.as_object()
    }

    #[test]
    fn reads_truth_as_javascript_does() {
        assert!(!truthy(None));
        assert!(!truthy(Some(&json!(null))));
        assert!(!truthy(Some(&json!(false))));
        assert!(truthy(Some(&json!(true))));
        assert!(!truthy(Some(&json!(0))));
        assert!(truthy(Some(&json!(2.5))));
        assert!(!truthy(Some(&json!(""))));
        assert!(truthy(Some(&json!("x"))));
        assert!(truthy(Some(&json!([]))));
        assert!(truthy(Some(&json!({}))));
    }

    #[test]
    fn reads_ids_bare_or_wrapped() {
        assert_eq!(object_id(Some(&json!("abc"))).as_deref(), Some("abc"));
        assert_eq!(
            object_id(Some(&json!({"_type": "ObjectID", "value": "def"}))).as_deref(),
            Some("def")
        );
        assert_eq!(object_id(Some(&json!(5))), None);
        assert_eq!(object_id(Some(&json!({"_type": "ObjectID"}))), None);
        assert_eq!(object_id(None), None);
        assert_eq!(id_of(Some(&json!(" AbC "))).as_deref(), Some("abc"));
        assert_eq!(id_of(Some(&json!("  "))), None);
    }

    #[test]
    fn a_text_too_long_for_an_id_is_none() {
        let id = "a".repeat(MAX_ID_LENGTH);
        let with_blanks = json!(format!("  {id}\n"));
        assert_eq!(id_of(Some(&with_blanks)).as_deref(), Some(id.as_str()));
        assert_eq!(id_of(Some(&json!(format!("{id}a")))), None);
        assert_eq!(id_of(Some(&json!(" ".repeat(1024 * 1024)))), None);
    }

    #[test]
    fn reads_wrapped_values_and_items() {
        let wrapper = json!({"_type": "X", "value": {"a": 1}});
        assert_eq!(
            wrapped(Some(&wrapper)).and_then(|m| m.get("a")),
            Some(&json!(1))
        );
        assert!(wrapped(Some(&json!({"value": 3}))).is_none());
        assert_eq!(items(Some(&json!([1, 2]))).len(), 2);
        assert!(items(Some(&json!({}))).is_empty());
        assert!(items(None).is_empty());
    }

    #[test]
    fn writes_numbers_as_javascript_does() {
        // String(n) for each, from node.
        for (n, text) in [
            (1e21, "1e+21"),
            (1e-7, "1e-7"),
            (0.000001, "0.000001"),
            (123.456, "123.456"),
            (-0.0, "0"),
            (1.5e300, "1.5e+300"),
            (9007199254740992.0, "9007199254740992"),
            (0.1 + 0.2, "0.30000000000000004"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
            (-12.5, "-12.5"),
            (1e20, "100000000000000000000"),
            (123456789012345680000.0, "123456789012345680000"),
            (5e-324, "5e-324"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (0.00001234, "0.00001234"),
            (1234.5e-10, "1.2345e-7"),
            (100.0, "100"),
            (1e6, "1000000"),
        ] {
            assert_eq!(js_number_text(n), text, "{n:e}");
        }
    }

    #[test]
    fn parses_integers_as_javascript_does() {
        assert_eq!(parse_int("404"), Some(404));
        assert_eq!(parse_int("  404abc"), Some(404));
        assert_eq!(parse_int("-12"), Some(-12));
        assert_eq!(parse_int("+7"), Some(7));
        assert_eq!(parse_int("0x10"), Some(16));
        assert_eq!(parse_int("\u{00A0}42"), Some(42));
        assert_eq!(parse_int("99999999999999999999999"), None);
        assert_eq!(parse_int("abc"), None);
        assert_eq!(parse_int(""), None);
        assert_eq!(integer(&json!(404)), Some(404));
        assert_eq!(integer(&json!(404.0)), Some(404));
        assert_eq!(integer(&json!(404.5)), None);
        assert_eq!(integer(&json!("404")), None);
    }
}
