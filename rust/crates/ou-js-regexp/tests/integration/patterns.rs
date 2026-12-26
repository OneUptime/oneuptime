//! What a pattern finds is what V8 (Node.js 26) finds, in long texts too.

use ou_js_regexp::{JsRegExp, PatternError, RegExpMatch};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Random patterns and texts, and what V8 finds: `[pattern, flags, [[text, place, the match that
/// starts there with the y flag, every match with the g flag], ...]]`, each match as `[index,
/// groups]`. A test of `ou-sandbox` runs the same ones in a script.
const NODE_PATTERNS: &str =
    include_str!("../../../ou-sandbox/tests/fixtures/node_script_patterns.json");

#[test]
fn a_pattern_finds_what_node_finds() -> TestResult {
    type Case = (String, String, Vec<(String, usize, Value, Value)>);
    let told = |found: &RegExpMatch| json!([found.utf16_index, found.groups]);
    for (pattern, flags, texts) in serde_json::from_str::<Vec<Case>>(NODE_PATTERNS)? {
        let expression = JsRegExp::compile(&pattern, &flags)?;
        for (text, place, there, every) in texts {
            let before: usize = text
                .chars()
                .scan(0, |units, c| {
                    *units += c.len_utf16();
                    (*units <= place).then_some(c.len_utf8())
                })
                .sum();
            let found = expression.match_at(&text, before, true);
            let found = found.as_ref().map_or(Value::Null, told);
            assert_eq!(found, there, "/{pattern}/{flags} at {place} of {text:?}");
            let found: Value = expression.find_all(&text).iter().map(told).collect();
            assert_eq!(found, every, "/{pattern}/{flags} in {text:?}");
        }
    }
    Ok(())
}

/// The matches of a pattern somebody wrote have so many steps for a text.
#[test]
fn a_pattern_whose_matches_take_very_long_is_given_up() -> TestResult {
    let heavy = JsRegExp::compile("(?:a{1,90}){1,90}b", "g")?;
    let text = "a".repeat(20_000);
    assert_eq!(heavy.match_ranges(&text), Err(PatternError::TooMuchWork));
    assert_eq!(heavy.first_match(&text), Err(PatternError::TooMuchWork));
    // The same pattern is read to the end of a short text.
    let found = heavy.match_ranges("aaaab, aab and ab")?;
    assert_eq!(found, [(0, 5), (7, 10), (15, 17)]);
    Ok(())
}

/// With names that may be 240 characters long, and with a look-ahead: neither may run out of steps
/// on the way to the statements at the end.
#[test]
fn a_pattern_finds_the_last_matches_of_a_long_text() -> TestResult {
    let ident = r#"(?:"[^"]{1,240}"|`[^`]{1,240}`|\[[^\]]{1,240}\]|[A-Za-z_][A-Za-z0-9_$]*)"#;
    let qualified = format!(r"{ident}(?:\s*\.\s*{ident}){{0,2}}");
    let of_long_names =
        format!(r"\bALTER\s+TABLE\s+(?:IF\s+EXISTS\s+)?(?:ONLY\s+)?({qualified})\s+([^;]*)");
    let captured = |pattern: &str, flags: &str, text: &str| {
        let matches = JsRegExp::compile(pattern, flags)?.find_all(text);
        Ok::<_, PatternError>(json!(matches
            .iter()
            .map(|found| &found.groups[1..])
            .collect::<Vec<_>>()))
    };

    let unclosed = "ALTER TABLE [".repeat(31_000);
    let text = format!("{unclosed}\nALTER TABLE orders DROP COLUMN total;");
    let found = captured(&of_long_names, "i", &text)?;
    assert_eq!(found, json!([["orders", "DROP COLUMN total"]]));

    let padding = "SELECT 1; -- padding line\n".repeat(20_000);
    let text = format!(
        "{padding}\nALTER TABLE orders DROP COLUMN total;\nALTER TABLE invoices DROP COLUMN legacy;"
    );
    let looks_ahead = r"(?=\b)ALTER\s+TABLE\s+(\w+)\s+DROP\s+COLUMN\s+(\w+)";
    let found = captured(looks_ahead, "gi", &text)?;
    assert_eq!(found, json!([["orders", "total"], ["invoices", "legacy"]]));
    Ok(())
}
