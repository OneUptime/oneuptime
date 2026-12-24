//! Grok patterns find what they do on the page of a Grok processor, which tries them out with
//! `packages/Common/Utils/Grok/Grok.ts`: each expected result here is what that code answers.

use ou_telemetry::pipelines::compile_grok_pattern_checked;
use ou_telemetry::validate_log_pipeline_processor;
use serde_json::json;

type Fields = Vec<(String, String)>;

fn fields(expected: &[(&str, &str)]) -> Fields {
    expected
        .iter()
        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
        .collect()
}

/// What `pattern` keeps of `line`; none when it does not match it.
fn read(pattern: &str, line: &str) -> Result<Option<Fields>, String> {
    compile_grok_pattern_checked(pattern).map(|grok| grok.extract(line))
}

#[test]
fn a_pattern_keeps_the_fields_it_keeps_on_its_page() {
    for (pattern, line, expected) in [
        (
            "%{IPV4:client} %{WORD:method} %{NOTSPACE:path} %{NUMBER:status:int} %{NUMBER:took:double}",
            "10.0.1.5 GET /health 200 0.153",
            &[
                ("client", "10.0.1.5"),
                ("method", "GET"),
                ("path", "/health"),
                ("status", "200"),
                ("took", "0.153"),
            ][..],
        ),
        ("bytes=%{NUMBER:bytes:long}", "upload done bytes=1048576", &[("bytes", "1048576")]),
        // Look-arounds and JavaScript's classes and boundaries.
        ("(?<=user=)%{WORD:user}", "login user=alice ok", &[("user", "alice")]),
        ("%{WORD:a}(?= login)", "alice login", &[("a", "alice")]),
        (r"%{NUMBER:n:int}(?!\d)", "n=42 done", &[("n", "42")]),
        (r"[[(]%{WORD:w}[\])]", "at [main] now", &[("w", "main")]),
        (r"\b%{WORD:w}", "éa1", &[("w", "a1")]),
        ("[^]%{WORD:w}", "\nabc", &[("w", "abc")]),
        (r"\/%{WORD:w}\-%{INT:n}", "/a-5", &[("w", "a"), ("n", "5")]),
        ("%{GREEDYDATA:rest}", "a\nb", &[("rest", "a")]),
        // A digit alone ends an address.
        ("%{IP:ip}", "from ip10.0.0.1:80", &[("ip", "10.0.0.1")]),
        ("%{IP:ip}", "::1", &[("ip", "::1")]),
        // The first capture of a name that is not empty is kept, and an empty one is not.
        ("%{WORD:pair} %{WORD:pair}", "upload done", &[("pair", "upload")]),
        ("^%{DATA:who}%{INT:who}", "5", &[("who", "5")]),
        ("(?:a%{INT:n}|b%{INT:n})", "b7", &[("n", "7")]),
        ("%{WORD:a}(?: %{WORD:b})?$", "one", &[("a", "one")]),
        // A match that keeps nothing.
        ("%{WORD}", "one", &[]),
        ("[%{SPACE:s}]%{INT:n}", "u5", &[("n", "5")]),
        // What only looks like a reference is as it is written.
        ("%{WORD", "a %{WORD b", &[]),
        ("%{WORD:a:int:x}", "%{WORD:a:int:x}", &[]),
        ("%{%{WORD:a}", "%{abc", &[("a", "abc")]),
        ("100%", "at 100%", &[]),
        ("%{WORD:_a.B-c@d9}", "x", &[("_a.B-c@d9", "x")]),
        ("%{WORD: a }", "x", &[("a", "x")]),
        (
            "%{COMBINEDAPACHELOG}",
            r#"203.0.113.7 - ada [10/Oct/2026:13:55:36 +0000] "GET /a?b=1 HTTP/1.1" 200 2326 "https://example.com/" "Mozilla/5.0 (X11)""#,
            &[
                ("clientip", "203.0.113.7"),
                ("ident", "-"),
                ("auth", "ada"),
                ("timestamp", "10/Oct/2026:13:55:36 +0000"),
                ("verb", "GET"),
                ("request", "/a?b=1"),
                ("httpversion", "1.1"),
                ("response", "200"),
                ("bytes", "2326"),
                ("referrer", "\"https://example.com/\""),
                ("agent", "\"Mozilla/5.0 (X11)\""),
            ],
        ),
        (
            "%{SYSLOGBASE} %{GREEDYDATA:message}",
            "Oct  9 22:33:20 web-1 sshd[4711]: Accepted publickey",
            &[
                ("timestamp", "Oct  9 22:33:20"),
                ("logsource", "web-1"),
                ("program", "sshd"),
                ("pid", "4711"),
                ("message", "Accepted publickey"),
            ],
        ),
    ] {
        assert_eq!(read(pattern, line), Ok(Some(fields(expected))), "{pattern}");
    }
    for (pattern, line) in [
        ("^%{WORD:w}$", "a\nb"),
        ("%{IPV4:ip}", "1110.0.0.1"),
        ("%{WORD:a{b}}", "x"),
        ("%{WORD-A}", "x"),
        ("%{WORD:w}", ""),
    ] {
        assert_eq!(read(pattern, line), Ok(None), "{pattern}");
    }
    // A line of 32,768 characters is read, a longer one is not.
    let line = format!("a {}", "é".repeat(32_766));
    assert_eq!(read("^%{WORD:w}", &line), Ok(Some(fields(&[("w", "a")]))));
    assert_eq!(read("^%{WORD:w}", &format!("{line}é")), Ok(None));
}

#[test]
fn every_type_is_read_in_any_case() {
    for (names, line, expected) in [
        (&["int", "integer", "long"][..], "n=042.50 ok", "42"),
        (&["float", "double", "number"], "n=042.50 ok", "42.5"),
        (&["bool", "boolean"], "n=y ok", "true"),
        (&["string", "text"], "n=042.50 ok", "042.50"),
    ] {
        for name in names {
            for name in [(*name).to_string(), format!(" {} ", name.to_uppercase())] {
                assert_eq!(
                    read(&format!("n=%{{NOTSPACE:n:{name}}}"), line),
                    Ok(Some(fields(&[("n", expected)]))),
                    "{name}"
                );
            }
        }
    }
    for (name, text, expected) in [
        ("int", "12abc", "12"),
        ("int", "-0", "0"),
        ("int", "1e3", "1"),
        ("int", "99999999999999999999999", "1e+23"),
        ("float", "1e3x", "1000"),
        ("float", ".5", "0.5"),
        ("float", "0.10", "0.1"),
        ("boolean", "YES", "true"),
        ("boolean", "1", "true"),
        ("boolean", "N", "false"),
        ("boolean", "0", "false"),
        ("", "0.10", "0.10"),
        // What is none of its type stays as it is.
        ("int", "abc", "abc"),
        ("float", "Infinity", "Infinity"),
        ("boolean", "maybe", "maybe"),
    ] {
        assert_eq!(
            read(&format!("%{{NOTSPACE:n:{name}}}"), text),
            Ok(Some(fields(&[("n", expected)]))),
            "{name} {text}"
        );
    }
}

#[test]
fn a_pattern_that_cannot_run_is_refused_in_plain_words() {
    let name = |said: &str| {
        format!("\"{said}\" is not a valid grok field name. Use letters, digits, and . _ - @ (starting with a letter or underscore).")
    };
    let of_f = |count: usize, between: &str| {
        (0..count)
            .map(|n| format!("%{{INT:f{n}}}"))
            .collect::<Vec<_>>()
            .join(between)
    };
    for (pattern, refusal) in [
        ("  ".to_string(), "Grok pattern cannot be empty.".to_string()),
        ("%{WORD:@m}".to_string(), name("@m")),
        ("%{WORD:9m}".to_string(), name("9m")),
        ("%{WORD:a b}".to_string(), name("a b")),
        ("%{WORD:}".to_string(), name("")),
        (
            "%{WORD:n:decimal}".to_string(),
            "Unknown grok field type \"decimal\". Supported types are: int, long, float, double, boolean, string.".to_string(),
        ),
        (
            "%{NOPE:a}".to_string(),
            "Unknown grok pattern \"%{NOPE}\". Check the list of supported patterns.".to_string(),
        ),
        (
            "(?i)%{WORD:w}".to_string(),
            "This grok pattern is not valid: Invalid group".to_string(),
        ),
        (
            "%{WORD:w}(".to_string(),
            "This grok pattern is not valid: Unterminated group".to_string(),
        ),
        (
            r"(%{WORD:w}) \1".to_string(),
            r"This grok pattern refers back to what an earlier group matched (\1 or \k<name>). Patterns are run in time that grows only in line with the text they read, which a back-reference cannot do. Write the pattern without it.".to_string(),
        ),
        (
            "(?=%{WORD:w})a".to_string(),
            "This grok pattern captures a group inside a look-ahead or look-behind. Use a non-capturing group (?:...) there.".to_string(),
        ),
        (
            "%{WORD}{9000}".to_string(),
            "This grok pattern is too large to run. Shorten it, or repeat its parts fewer times.".to_string(),
        ),
        (
            "é".repeat(4_001),
            "Grok pattern cannot be longer than 4000 characters.".to_string(),
        ),
        (
            "%{INT}".repeat(501),
            "This grok pattern expands to more than 500 sub-patterns. Please simplify it.".to_string(),
        ),
        (
            of_f(101, " "),
            "This grok pattern captures more than 100 fields. Please capture fewer fields.".to_string(),
        ),
        (
            "%{IPV6}".repeat(30),
            "This grok pattern expands to more than 20000 characters of regex. Please simplify it.".to_string(),
        ),
    ] {
        assert_eq!(read(&pattern, "a"), Err(refusal.clone()), "{pattern:.60}");
        let saved = validate_log_pipeline_processor("GrokParser", Some(&json!({ "pattern": pattern })));
        // One of white space is asked for in other words where it is saved.
        if pattern.trim().is_empty() {
            assert!(saved.is_err());
        } else {
            assert_eq!(saved.map_err(|error| error.to_string()), Err(refusal), "{pattern:.60}");
        }
    }
    // As much as there may be.
    assert_eq!(read(&"é".repeat(4_000), "a"), Ok(None));
    assert_eq!(read(&of_f(100, "|"), "7"), Ok(Some(fields(&[("f0", "7")]))));
}
