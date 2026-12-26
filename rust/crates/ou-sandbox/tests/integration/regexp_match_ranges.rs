//! `JsRegExp::match_ranges` and `first_match`: every match of a pattern in a text, as V8's
//! `replace` finds them with the `g` flag, and what the groups of the first one captured, in time
//! that grows with the text alone - with look-aheads and look-behinds too, which the backtracking
//! engine reads in steps it runs out of.

use ou_sandbox::js::regexp::{expand_replacement, JsRegExp};
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Random patterns and texts, most with a look-around, and where V8 (Node.js 26) finds each match, in
/// bytes: `[pattern, flags, text, [[start, end], ...]]`.
const NODE: &str = include_str!("../fixtures/node_regexp_match_ranges.json");

type Case = (String, String, String, Vec<(usize, usize)>);

/// Random patterns with groups, look-arounds and references back to a group, and what V8
/// (Node.js 26) captures: `[pattern, flags, text, index, groups, text with "<$1>" for each match]`.
const NODE_CAPTURES: &str = include_str!("../fixtures/node_regexp_captures.json");

type CaptureCase = (
    String,
    String,
    String,
    Option<usize>,
    Option<Vec<Option<String>>>,
    String,
);

/// The matches of `pattern` in `text`, as the text of each.
fn found<'t>(pattern: &str, flags: &str, text: &'t str) -> Result<Vec<&'t str>, String> {
    JsRegExp::compile(pattern, flags)
        .and_then(|regex| regex.match_ranges(text))
        .map(|ranges| {
            ranges
                .iter()
                .map(|&(start, end)| &text[start..end])
                .collect()
        })
        .map_err(|error| error.to_string())
}

/// Found by automata, by the reader of patterns that look around, and by going back.
#[test]
fn no_more_matches_are_looked_for_than_are_asked_for() -> TestResult {
    for pattern in [r"\w", r"\w(?=\W|$)", r"(\w)\1"] {
        let regex = JsRegExp::compile(pattern, "g")?;
        let text = "aa bb cc dd ee";
        let every = regex.match_ranges(text)?;
        assert!(every.len() >= 5, "/{pattern}/: {every:?}");
        for most in [1, 2, 5] {
            let found = regex.match_ranges_up_to(text, most)?;
            assert_eq!(found, every[..most], "/{pattern}/ up to {most}");
        }
        assert_eq!(regex.match_ranges_up_to(text, 100)?, every, "/{pattern}/");
    }
    Ok(())
}

#[test]
fn every_match_is_where_v8_finds_it() -> TestResult {
    let cases: Vec<Case> = serde_json::from_str(NODE)?;
    assert!(cases.len() > 500);
    let mut differences = Vec::new();
    for (pattern, flags, text, expected) in &cases {
        let ranges = JsRegExp::compile(pattern, flags)?.match_ranges(text)?;
        if ranges != *expected {
            differences.push(format!(
                "/{pattern}/{flags} in {text:?}: {ranges:?}, and in V8 {expected:?}"
            ));
        }
    }
    assert_eq!(differences, Vec::<String>::new());
    Ok(())
}

#[test]
fn the_match_is_the_one_a_backtracking_engine_takes() {
    for (pattern, flags, text, expected) in [
        // The first branch that leads to a match, not the longest.
        (r"(?=a)(?:a|ab)", "", "ab", vec!["a"]),
        (r"(?=a)(?:a|ab)(?=c|$)", "", "abc ab", vec!["ab", "ab"]),
        // As much as it can, and as little.
        (r"(?<=<)[^]*>", "", "<a> <b>", vec!["a> <b>"]),
        (r"(?<=<)[^]*?>", "", "<a> <b>", vec!["a>", "b>"]),
        // One look-around in another, and one that must not hold.
        (r"\w+(?=:(?! ))", "", "a:1 bc: 2 d:3", vec!["a", "d"]),
        (r"(?<!\d(?=\d))\d", "", "12 3", vec!["1", "3"]),
        // A look-behind of any length.
        (
            r"(?<=password\s*[:=]\s*)\S+",
            "i",
            "Password =  a1; password:b2",
            vec!["a1;", "b2"],
        ),
        // A repeated part that can match nothing: on to its next choice where it has read nothing.
        (
            r"token=(?:[a-z]*|\d)+",
            "",
            "token=1ab2 token=c",
            vec!["token=1ab2", "token=c"],
        ),
        (r"card (?:|\d)*", "", "card 4111;", vec!["card 4111"]),
        (r"x(?:-||\d)?", "", "x1 x-", vec!["x1", "x-"]),
        // The word and the lines JavaScript knows.
        (r"\b\d+\b(?!-)", "", "電話03123です 5-6", vec!["03123", "6"]),
        (r"^(?=.*!)\w+", "m", "ab!\ncd\r\nef !", vec!["ab", "ef"]),
        (r"(?i:k)(?=1)", "", "K1 k1 \u{212A}1", vec!["K", "k"]),
        (r"(?i:k)(?=1)", "u", "K1 \u{212A}1", vec!["K", "\u{212A}"]),
    ] {
        assert_eq!(
            found(pattern, flags, text),
            Ok(expected),
            "/{pattern}/{flags}"
        );
    }
}

/// What each group of the first match captured, the whole match first.
fn captured<'t>(pattern: &str, text: &'t str) -> Result<Option<Vec<Option<&'t str>>>, String> {
    JsRegExp::compile(pattern, "")
        .and_then(|regex| regex.first_match(text))
        .map(|groups| {
            groups.map(|groups| {
                groups
                    .iter()
                    .map(|group| group.map(|(start, end)| &text[start..end]))
                    .collect()
            })
        })
        .map_err(|error| error.to_string())
}

#[test]
fn the_groups_of_the_first_match_captured_what_they_do_in_v8() {
    let some = |texts: &[&'static str]| texts.iter().map(|text| Some(*text)).collect::<Vec<_>>();
    for (pattern, text, expected) in [
        (r"(a+?)(a*)", "aaa", some(&["aaa", "a", "aa"])),
        (r"(é)(\w)", "caféx", some(&["éx", "é", "x"])),
        // With a look-around, and with one that refers back, which no linear machine runs.
        (
            r"(?<=user=)(\w+)",
            "login user=alice ok",
            some(&["alice", "alice"]),
        ),
        (
            r"(?=a)(a|ab)(c|bcd)(d*)",
            "xabcd",
            some(&["abcd", "a", "bcd", ""]),
        ),
        (r"(\w)(?!\1)x?", "aab", some(&["a", "a"])),
        // A group that took no part.
        (r"(a)|b", "b", vec![Some("b"), None]),
        (
            r"(?:(\d+)-)?(\d+)",
            "a 34",
            vec![Some("34"), None, Some("34")],
        ),
        // A repetition forgets what the group captured in the one before.
        (r"(?:(a)|b)*", "ab", vec![Some("ab"), None]),
        (r"(?:(a)|(b))+", "ab", vec![Some("ab"), None, Some("b")]),
        (r"(?:(a){2}|b){2,3}?c", "aabc", vec![Some("aabc"), None]),
        (
            r"(?:([a-z]*)|(\d))+",
            "ab1",
            vec![Some("ab1"), None, Some("1")],
        ),
        (
            r"(z)((a+)?(b+)?(c))*",
            "zaacbbbcac",
            vec![
                Some("zaacbbbcac"),
                Some("z"),
                Some("ac"),
                Some("a"),
                None,
                Some("c"),
            ],
        ),
    ] {
        assert_eq!(captured(pattern, text), Ok(Some(expected)), "/{pattern}/");
    }
    assert_eq!(captured(r"x(y)?", "ab"), Ok(None));
    assert_eq!(captured(r"(?=b)(x)?", "ab"), Ok(Some(vec![Some(""), None])));
}

#[test]
fn a_group_is_found_by_its_name() -> TestResult {
    for pattern in [r"(\w)(?<second>\w)", r"(?=a)(\w)(?<second>\w)"] {
        let regex = JsRegExp::compile(pattern, "")?;
        assert_eq!(regex.group_named("second"), Some(2), "/{pattern}/");
        assert_eq!(regex.group_named("first"), None, "/{pattern}/");
    }
    Ok(())
}

#[test]
fn a_long_text_is_read_to_its_end() {
    let started = Instant::now();
    // Every word might be the password, and the backtracking engine reads the rest of the line
    // from each.
    let line = format!("{}Password1 {}", "word ".repeat(12_000), "x".repeat(4_000));
    assert_eq!(
        found(r"\b(?=\w*\d)(?=\w*[A-Z])\w{8,}\b", "", &line),
        Ok(vec!["Password1"])
    );
    assert_eq!(
        found(r"(?=.*\d)(?=.*[A-Z])[A-Za-z\d]{9}(?= )", "", &line),
        Ok(vec!["Password1"])
    );
    // Two ways for every character: a time that doubles with each, to the backtracking engine.
    let line = "a".repeat(64_000);
    assert_eq!(found(r"(?:a|(?=a)a)*b", "", &line), Ok(Vec::new()));
    assert_eq!(
        found(r"(?:a+)+(?!a|b)$", "", &line),
        Ok(vec![line.as_str()])
    );
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn a_pattern_built_to_take_long_is_given_up() {
    let started = Instant::now();
    let line = format!("b{}", "a".repeat(64_000));
    let refused = found(r"b(?=a)(?:a?){900}", "", &line);
    assert!(
        refused
            .as_ref()
            .is_err_and(|error| error.contains("step limit exceeded")),
        "{refused:?}"
    );
    assert_eq!(found(r"b(?=a)(?:a?){900}", "", "baa"), Ok(vec!["baa"]));
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn a_pattern_of_many_thousand_parts_is_ready_in_a_moment() {
    let started = Instant::now();
    assert_eq!(found(&r"\d".repeat(20_000), "", "7 digits"), Ok(vec![]));

    let words: Vec<String> = (0..12_000).map(|word| format!("word{word:05}")).collect();
    let text = format!("{}word00042, word11999.", "other words ".repeat(2_000));
    let found_words = found(&words.join("|"), "", &text);
    assert_eq!(found_words, Ok(vec!["word00042", "word11999"]));
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn a_pattern_that_refers_back_is_read_as_before() {
    // No linear machine runs it: the backtracking engine does.
    assert_eq!(
        found(r"(\w)\1(?!\w)", "", "aa bcc dde"),
        Ok(vec!["aa", "cc"])
    );
}

#[test]
fn an_expression_captures_and_replaces_what_it_does_in_v8() -> TestResult {
    let cases: Vec<CaptureCase> = serde_json::from_str(NODE_CAPTURES)?;
    assert!(cases.len() > 400);
    let mut differences = Vec::new();
    for (pattern, flags, text, index, groups, replaced) in cases {
        let expression = JsRegExp::compile(&pattern, &flags)?;
        let found = expression.exec(&text);
        let found = found.map(|found| (found.utf16_index, found.groups));
        let expected = index.zip(groups);
        if found != expected {
            differences.push(format!(
                "/{pattern}/{flags} in {text:?}: {found:?}, and in V8 {expected:?}"
            ));
        }
        let (mut made, mut end) = (String::new(), 0);
        for found in expression.find_all(&text) {
            made.push_str(&text[end..found.byte_start]);
            made.push_str(&expand_replacement("<$1>", &text, &found));
            end = found.byte_end;
        }
        made.push_str(&text[end..]);
        if made != replaced {
            differences.push(format!(
                "/{pattern}/{flags} replaced in {text:?}: {made:?}, and in V8 {replaced:?}"
            ));
        }
    }
    assert_eq!(differences, Vec::<String>::new());
    Ok(())
}
