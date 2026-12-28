//! A secret's value is hidden however a text writes it: in each form Node's own tests write one
//! (`fixtures/node_secret_values.json` holds them, and what Node made of each), and with any of
//! its characters escaped in any way.

use data_encoding::{BASE64, BASE64URL_NOPAD};
use ou_log_redaction::HiddenSecretValues;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// `text` with each of `values` hidden.
fn hide(text: &str, values: &[&str]) -> String {
    let hidden = HiddenSecretValues::compile(values.iter().copied());
    hidden.redact_text(text).unwrap_or_else(|| text.to_string())
}

fn fixture() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!("../fixtures/node_secret_values.json"))
}

fn cases<'a>(of: &'a Value, name: &str) -> &'a [Value] {
    of[name].as_array().map_or(&[], Vec::as_slice)
}

fn text<'a>(of: &'a Value, name: &str) -> &'a str {
    of[name].as_str().unwrap_or_default()
}

#[test]
fn a_value_is_found_in_each_form_a_browser_a_client_or_a_server_writes_it_in() -> TestResult {
    let fixture = fixture()?;
    let forms = cases(&fixture, "forms");
    assert_eq!(forms.len(), 13);
    for form in forms {
        let said = format!("echo: {{before}}{}{{after}}", text(form, "written"));
        let hidden = hide(&said, &[text(&fixture, "secret")]);
        assert_eq!(hidden, text(form, "hidden"), "{}", text(form, "name"));
    }
    Ok(())
}

#[test]
fn four_hundred_random_values_are_hidden_as_node_hid_them() -> TestResult {
    let fixture = fixture()?;
    let drawn = cases(&fixture, "drawn");
    assert_eq!(drawn.len(), 400);
    for case in drawn {
        let (secret, said) = (text(case, "secret"), text(case, "text"));
        let hidden = hide(said, &[secret]);
        assert_eq!(hidden, text(case, "hidden"), "{secret:?} in {said:?}");
    }
    Ok(())
}

#[test]
fn nothing_is_left_of_a_value_in_any_form_nodes_tests_know() -> TestResult {
    let fixture = fixture()?;
    let values = cases(&fixture, "written");
    assert_eq!(values.len(), 5);
    for value in values {
        let secret = text(value, "secret");
        let forms = cases(value, "forms").iter().filter_map(Value::as_str);
        for form in forms {
            let hidden = hide(&format!("a {form} b"), &[secret]);
            assert!(hidden.contains("[REDACTED]"), "{form}: {hidden}");
            let lower = hidden.to_lowercase();
            for left in cases(value, "textForms").iter().filter_map(Value::as_str) {
                assert!(!lower.contains(&left.to_lowercase()), "{form}: {hidden}");
            }
            for left in cases(value, "base64Forms").iter().filter_map(Value::as_str) {
                assert!(!hidden.contains(left), "{form}: {hidden}");
            }
        }
    }
    Ok(())
}

/// mulberry32: the same numbers for the same seed.
struct Random(u32);

impl Random {
    /// A number below `limit`.
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let state = self.0;
        let mut mixed = (state ^ (state >> 15)).wrapping_mul(state | 1);
        mixed ^= mixed.wrapping_add((mixed ^ (mixed >> 7)).wrapping_mul(mixed | 61));
        (mixed ^ (mixed >> 14)) as usize % limit
    }
}

/// `character` as an escape of an address, a script or a page (`place` 0, 1 or 2), in one of the
/// ways each has.
fn escape(place: usize, way: usize, character: char) -> String {
    let code = u32::from(character);
    let mut bytes = [0; 4];
    let bytes = character.encode_utf8(&mut bytes).bytes();
    let mut units = [0; 2];
    let units = character.encode_utf16(&mut units).iter();
    match (place, way) {
        (0, 0 | 1) => bytes.map(|byte| format!("%{byte:02X}")).collect(),
        (0, _) => bytes.map(|byte| format!("%{byte:02x}")).collect(),
        // Nothing writes `\%`. A browser that repeats it would leave its `%`, and `\%b0` could then
        // be read in two ways.
        (1, 0) if character.is_ascii_punctuation() && character != '%' => format!("\\{character}"),
        (1, 1) if code <= 0xff => format!("\\x{code:02x}"),
        (1, 2) => format!("\\u{{{code:x}}}"),
        (1, _) => units.map(|unit| format!("\\u{unit:04X}")).collect(),
        (_, 0) => format!("&#{code};"),
        (_, 1) => format!("&#x{code:X};"),
        _ => match character {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '"' => "&quot;".to_string(),
            '/' => "&sol;".to_string(),
            'é' => "&eacute;".to_string(),
            _ => format!("&#0{code};"),
        },
    }
}

/// `text` as something writes it that escapes some characters and leaves the others: it draws
/// which, and how each is escaped.
///
/// The sign that starts an escape is always one, but in an address that a browser writes, which
/// leaves every `%`, letter and digit. What was `written_before` holds escapes: whatever writes
/// that again escapes all of it, or no letter and no digit.
fn write_somehow(random: &mut Random, text: &str, written_before: bool) -> String {
    let place = random.below(3);
    let is_browser = place == 0 && random.below(2) == 0;
    let is_all_escaped = written_before && !is_browser && random.below(4) == 0;
    let mut ways: HashMap<char, Option<usize>> = HashMap::new();
    let mut written = String::new();
    for character in text.chars() {
        let way = *ways.entry(character).or_insert_with(|| {
            let is_drawn = random.below(2) == 0;
            let is_escaped = match character {
                _ if is_all_escaped => true,
                '%' if place == 0 => !is_browser,
                '\\' if place == 1 => true,
                '&' if place == 2 => true,
                _ if !character.is_ascii_alphanumeric() => is_drawn,
                _ => is_drawn && !is_browser && !written_before,
            };
            is_escaped.then(|| random.below(4))
        });
        match way {
            Some(way) => written += &escape(place, way, character),
            None => written.push(character),
        }
    }
    written
}

#[test]
fn a_value_is_found_with_any_of_its_characters_escaped_in_any_way() {
    let mut random = Random(17991);
    let letters = "abcXYZ019-_.~!$&'()*+,;=:@/?#[]%\\\" <>`{}|^ é日😀\t";
    let letters: Vec<char> = letters.chars().collect();
    for round in 0..3000 {
        let mut secret = "Zq".to_string();
        for _ in 0..4 + random.below(16) {
            secret.push(letters[random.below(letters.len())]);
        }
        secret.push('9');
        let mut written = secret.clone();
        // Once, or twice: a JSON text in a JSON string, an address in a page.
        for level in 0..=random.below(2) {
            written = write_somehow(&mut random, &written, level > 0);
        }
        let hidden = hide(&format!("<{written}>"), &[&secret]);
        assert_eq!(hidden, "<[REDACTED]>", "{round}: {secret:?} in {written:?}");
    }
}

#[test]
fn a_value_is_hidden_wherever_it_stands_and_the_text_around_it_kept() {
    // What a browser says of an address it cannot open, once a script filled a secret into it.
    let error = "page.goto: net::ERR_NAME_NOT_RESOLVED at https://app.example.com/login?token=Abc%20def%22ghi&x=1#frag\n\
        Call log:\n  - navigating to \"https://app.example.com/login?token=Abc%20def%22ghi&x=1#frag\"\n";
    assert_eq!(
        hide(error, &["Abc def\"ghi"]),
        "page.goto: net::ERR_NAME_NOT_RESOLVED at https://app.example.com/login?token=[REDACTED]&x=1#frag\n\
        Call log:\n  - navigating to \"https://app.example.com/login?token=[REDACTED]&x=1#frag\"\n"
    );
    for (text, value, expected) in [
        (
            "at https://app.example.com/caf%C3%A9/%C3%BCber-Secret?x=1",
            "über-Secret",
            "at https://app.example.com/caf%C3%A9/[REDACTED]?x=1",
        ),
        // A parser writes a host in lower case.
        (
            "at https://db-7q.internal.example.com/",
            "DB-7Q.Internal.Example.com",
            "at https://[REDACTED]/",
        ),
        ("TOKEN: ABCDEF123", "abcdef123", "TOKEN: [REDACTED]"),
        ("Σίσυφος-1", "ΣΊΣΥΦΟΣ-1", "[REDACTED]"),
        // An older system writes a letter as its one byte.
        ("q=caf%E9-Secret!", "café-Secret!", "q=[REDACTED]"),
        // An address keeps the value's own `%19` and escapes its spaces.
        (
            "/?k=Zq%20/%20+0&b}\\%19.",
            "Zq / +0&b}\\%19",
            "/?k=[REDACTED].",
        ),
        // The path of an address has a slash for each `\`, its query keeps them.
        (
            "GET /Zq/path/Secret?x=\\y failed",
            "Zq\\path\\Secret?x=\\y",
            "GET /[REDACTED] failed",
        ),
        // It drops tabs and line breaks, and the spaces around the value.
        ("t=TokenValue1;", "TokenValue1\n", "t=[REDACTED];"),
        ("t=Token\tValue2;", "Token\tValue2", "t=[REDACTED];"),
        ("t=TokenValue3;", "Token\tValue3", "t=[REDACTED];"),
        ("t=TokenValue4;", "  TokenValue4  ", "t=[REDACTED];"),
        // A page keeps the spaces of a text apart.
        (
            "<b>correct&nbsp;horse battery</b>",
            "correct horse battery",
            "<b>[REDACTED]</b>",
        ),
        // A server says what a value stands for that was typed in as an address has it.
        ("user ops, p@ssw0rd", "p%40ssw0rd", "user ops, [REDACTED]"),
    ] {
        assert_eq!(hide(text, &[value]), expected, "{value:?}");
    }
    let line = "key=sk_live_51HxQ2aBc; ";
    assert_eq!(
        hide(&line.repeat(500), &["sk_live_51HxQ2aBc"]),
        "key=[REDACTED]; ".repeat(500)
    );
    // Nothing to hide.
    let values = HiddenSecretValues::compile(["hunter2-key"]);
    assert_eq!(values.redact_text("Timeout 30000ms exceeded."), None);
    assert_eq!(values.redact_text(""), None);
    assert!(HiddenSecretValues::default().is_empty());
    assert_eq!(HiddenSecretValues::default().redact_text("a%20b"), None);
    assert!(!format!("{values:?}").contains("hunter2"), "{values:?}");
}

#[test]
fn all_of_an_escape_is_hidden_or_nothing_of_it() {
    for (text, value, expected) in [
        // The value starts, or ends, in the middle of what stands for another character.
        ("a\\nSecret-1", "nSecret-1", "a[REDACTED]"),
        ("a%2FSecret-1", "FSecret-1", "a[REDACTED]"),
        ("Secret&amp;b", "Secret&", "[REDACTED]b"),
        ("Secret-1\\\\q", "Secret-1\\", "[REDACTED]q"),
        // An escape of a script, in what a page writes.
        ("a\\nSecret&amp;b", "nSecret&", "a[REDACTED]b"),
        // The same two levels deep.
        (r#""a\\nSecret-1""#, "nSecret-1", r#""a[REDACTED]""#),
        ("a%5CnSecret-1", "nSecret-1", "a[REDACTED]"),
    ] {
        assert_eq!(hide(text, &[value]), expected, "{text}");
    }
}

#[test]
fn a_value_is_found_in_base64_wherever_it_starts() -> TestResult {
    let value = "Sup3rS3cret!x";
    for pair in [
        "Sup3rS3cret!x",
        "a:Sup3rS3cret!x",
        "ab:Sup3rS3cret!x",
        "abc:Sup3rS3cret!x",
        "admin:Sup3rS3cret!x:more",
    ] {
        let encoded = BASE64.encode(pair.as_bytes());
        let hidden = hide(&format!("Authorization: Basic {encoded}"), &[value]);
        let left = hidden
            .strip_prefix("Authorization: Basic ")
            .ok_or("no header")?;
        assert!(left.contains("[REDACTED]"), "{pair}: {hidden}");
        // At most one letter beside it holds bits of the value.
        let of_others = encoded.len() - (value.len() * 8).div_ceil(6);
        assert!(left.len() - 10 <= of_others + 1, "{pair}: {hidden}");
    }
    // To the end of what was encoded, with and without what fills it up.
    let encoded = BASE64.encode(b"hunter2-secret");
    assert!(encoded.ends_with('='));
    assert_eq!(
        hide(&format!("\"auth\":\"{encoded}\""), &["hunter2-secret"]),
        "\"auth\":\"[REDACTED]\""
    );
    let value = "k>>?~~Secret-Key";
    let encoded = BASE64URL_NOPAD.encode(value.as_bytes());
    assert_eq!(
        hide(&format!("token={encoded}&x=1"), &[value]),
        "token=[REDACTED]&x=1"
    );
    Ok(())
}

#[test]
fn what_values_cover_together_is_hidden_as_one() {
    for (text, values, expected) in [
        (
            "t=abc123xyz789!",
            &["abc123xyz", "123xyz789"][..],
            "t=[REDACTED]!",
        ),
        (
            "k=xxSecretValueyy;",
            &["SecretValue", "xxSecretValueyy"],
            "k=[REDACTED];",
        ),
        (
            "k=FirstSecretSecondSecret;",
            &["FirstSecret", "SecondSecret"],
            "k=[REDACTED];",
        ),
        // One that overlaps itself, and what is left past its last repeat.
        ("x=abababababab;", &["ababab"], "x=[REDACTED];"),
        ("x=abcabcabcab;", &["abcabc"], "x=[REDACTED]ab;"),
        ("x=日日日日日日日;", &["日日日日日"], "x=[REDACTED];"),
        ("x=aabaaabaaabaab;", &["aabaaabaa"], "x=[REDACTED]b;"),
    ] {
        assert_eq!(hide(text, values), expected, "{text}");
    }
    let run = format!("x={};", "a".repeat(5000));
    assert_eq!(hide(&run, &["a".repeat(40).as_str()]), "x=[REDACTED];");
}

#[test]
fn a_value_shorter_than_four_characters_is_no_value() {
    for value in ["", "a", "12", "abc", " ab ", "\tx\n", "     ", "😀😀"] {
        let values = HiddenSecretValues::compile([value]);
        assert!(values.is_empty(), "{value:?}");
    }
    assert_eq!(hide("pin=4821", &["4821"]), "pin=[REDACTED]");
    assert_eq!(hide("pin=日本語字", &["日本語字"]), "pin=[REDACTED]");
    assert_eq!(
        hide("took 1234 ms, status abc", &["123", "abc"]),
        "took 1234 ms, status abc"
    );
}

#[test]
fn a_json_text_stays_json() -> TestResult {
    let secret = "k\"9\\Secret";
    let inner = json!({ "password": secret }).to_string();
    for (json, values, expected) in [
        (
            json!({ "args": { "key": secret }, "origin": "203.0.113.7" }),
            &[secret][..],
            json!({ "args": { "key": "[REDACTED]" }, "origin": "203.0.113.7" }),
        ),
        // The body it was sent, as the text it came as and as what that says.
        (
            json!({ "data": inner, "json": { "password": secret } }),
            &[secret],
            json!({ "data": "{\"password\":\"[REDACTED]\"}", "json": { "password": "[REDACTED]" } }),
        ),
        // A number, one that holds the value, and a name.
        (
            json!({ "pin": 48213925, "ok": true, "account": 9948213925001_u64, "48213925": null }),
            &["48213925"],
            json!({ "pin": "[REDACTED]", "ok": true, "account": "[REDACTED]", "[REDACTED]": null }),
        ),
        (
            json!([1.5, -4821.25, [4821, "4821"], 4]),
            &["4821", "-4821.25"],
            json!([1.5, "[REDACTED]", ["[REDACTED]", "[REDACTED]"], 4]),
        ),
        (
            json!({ "on": true, "off": false }),
            &["true"],
            json!({ "on": "[REDACTED]", "off": false }),
        ),
        // A value that is JSON itself, as the key of a service account is.
        (
            json!({ "sent": { "id": 7, "key": "x" }, "ok": true }),
            &["{\"id\":7,\"key\":\"x\"}"],
            json!({ "sent": "[REDACTED]", "ok": true }),
        ),
    ] {
        let hidden = hide(&json.to_string(), values);
        assert_eq!(serde_json::from_str::<Value>(&hidden)?, expected);
    }
    // All else is as it was written, spaces and all.
    assert_eq!(
        hide("[ 1.50 ,  4821,\"a\\u00e9\" ]\n", &["4821"]),
        "[ 1.50 ,  \"[REDACTED]\",\"a\\u00e9\" ]\n"
    );
    // A value that runs out of a string is hidden, whatever that leaves.
    assert_eq!(
        hide("{\"a\":\"x\",\"b\":\"y\"}", &["x\",\"b"]),
        "{\"a\":\"[REDACTED]\":\"y\"}"
    );
    // A text that only starts like one is no JSON.
    assert_eq!(
        hide("[INFO] sent token 48213925 to {server}", &["48213925"]),
        "[INFO] sent token [REDACTED] to {server}"
    );
    Ok(())
}

/// A text is written by whatever a monitor looks at. Were any part of the reading to take the
/// square of its length, one of these would take hours.
#[test]
fn a_long_text_is_read_in_time_in_line_with_its_length() {
    let long = "a".repeat(64);
    let values = HiddenSecretValues::compile([
        "sk_live_51HxQ2a&b<c>",
        "p@ss \"w0rd\" \\ é",
        "%41%42%43%44",
        "48213925",
        long.as_str(),
    ]);
    let page = "<p>Hello &amp; welcome &lt;b&gt;user&lt;/b&gt; sk_live 41%20 \\n \\u0041</p>\n";
    let started = Instant::now();
    assert_eq!(values.redact_text(&page.repeat(4000)), None);
    let many = "k=sk_live_51HxQ2a%26b%3Cc%3E; ".repeat(10_000);
    let hidden = "k=[REDACTED]; ".repeat(10_000);
    assert_eq!(values.redact_text(&many), Some(hidden));
    let run = "a".repeat(300_000);
    assert_eq!(values.redact_text(&run), Some("[REDACTED]".to_string()));
    let numbers = format!("[{}0]", "48213925,".repeat(20_000));
    let hidden = numbers.replace("48213925", "\"[REDACTED]\"");
    assert_eq!(values.redact_text(&numbers), Some(hidden));
    for start in ["%", "\\", "&", "\\u{", "&#", "&amp", "%c3", "[", "[\""] {
        assert_eq!(values.redact_text(&start.repeat(100_000)), None, "{start}");
    }
    let taken = started.elapsed();
    assert!(taken < Duration::from_secs(60), "{taken:?}");
}
