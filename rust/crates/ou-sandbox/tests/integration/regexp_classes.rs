//! What a class of a pattern matches - `[a-z\d]`, `\w`, `\p{L}` - is what V8 (Node.js 26) matches
//! by it, whichever engine runs the pattern.

use ou_sandbox::js::regexp::JsRegExp;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Random classes, and the characters of a text that V8 matches by each: `[text, [[class, flags,
/// characters], ...]]`. Without the `u` and the `v` flag a character of two UTF-16 units is two
/// for V8: the text such a class was asked about has none.
const CLASSES: &str = include_str!("../fixtures/node_regexp_classes.json");

/// Every property V8 knows by its names, with characters that have it and characters that have it
/// not, and names V8 refuses: `[[[names, has, has not], ...], [name, ...]]`. They are characters
/// that a later Unicode leaves as they are.
const PROPERTIES: &str = include_str!("../fixtures/node_unicode_properties.json");

/// What `pattern` finds in `text`, one match after the other: as an automaton, and behind a
/// look-ahead, for which there are the backtracking engine and the one of `match_ranges`.
fn found(pattern: &str, flags: &str, text: &str) -> Result<[String; 3], String> {
    let compile = |pattern: &str| {
        JsRegExp::compile(pattern, &format!("{flags}g")).map_err(|error| error.to_string())
    };
    let behind_a_look_ahead = compile(&format!("(?=)(?:{pattern})"))?;
    let all = |regex: &JsRegExp| {
        let matches = regex.find_all(text);
        matches
            .iter()
            .map(|found| &text[found.byte_start..found.byte_end])
            .collect()
    };
    let ranges = behind_a_look_ahead
        .match_ranges(text)
        .map_err(|error| error.to_string())?;
    Ok([
        all(&*compile(pattern)?),
        all(&behind_a_look_ahead),
        ranges
            .iter()
            .map(|&(start, end)| &text[start..end])
            .collect(),
    ])
}

/// Every engine finds `expected`.
fn assert_found(pattern: &str, flags: &str, text: &str, expected: &str) {
    let expected = [expected; 3].map(str::to_string);
    assert_eq!(
        found(pattern, flags, text),
        Ok(expected),
        "/{pattern}/{flags} in {text:?}"
    );
}

#[test]
fn a_class_matches_what_v8_matches_by_it() -> TestResult {
    let (text, classes): (String, Vec<(String, String, String)>) = serde_json::from_str(CLASSES)?;
    assert!(classes.len() > 250);
    let of_one_unit: String = text.chars().filter(|c| c.len_utf16() == 1).collect();
    let mut differences = Vec::new();
    for (class, flags, expected) in &classes {
        let text = match flags.contains(['u', 'v']) {
            true => &text,
            false => &of_one_unit,
        };
        let found = found(class, flags, text)?;
        if found.iter().any(|found| found != expected) {
            differences.push(format!("/{class}/{flags}: {found:?}, V8 {expected:?}"));
        }
    }
    assert_eq!(differences, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_unicode_property_is_read_by_every_name_v8_knows() -> TestResult {
    type Property = (Vec<String>, String, String);
    let (properties, refused): (Vec<Property>, Vec<String>) = serde_json::from_str(PROPERTIES)?;
    let mut differences = Vec::new();
    for (names, has, has_not) in &properties {
        for name in names {
            for (letter, text) in [('p', has), ('P', has_not)] {
                let pattern = format!("^(?=)\\{letter}{{{name}}}*$");
                match JsRegExp::compile(&pattern, "u") {
                    Ok(regex) if regex.test(text) => {}
                    Ok(_) => differences.push(format!("{pattern} is not {text:?}")),
                    Err(error) => differences.push(error.to_string()),
                }
            }
        }
    }
    assert_eq!(differences, Vec::<String>::new());

    for name in &refused {
        for flags in ["u", "v"] {
            for (pattern, words) in [
                (format!("\\p{{{name}}}"), "Invalid property name"),
                (
                    format!("(?=a)[a\\P{{{name}}}]"),
                    "Invalid property name in character class",
                ),
            ] {
                assert_eq!(
                    JsRegExp::compile(&pattern, flags)
                        .map_err(|error| error.to_string())
                        .err(),
                    Some(format!(
                        "SyntaxError: Invalid regular expression: /{pattern}/{flags}: {words}"
                    ))
                );
            }
        }
    }
    Ok(())
}

#[test]
fn a_property_without_braces_or_a_name_is_refused() {
    for pattern in [r"\p", r"\P", r"\pL", r"\p{", r"\p{L", r"\p{}", r"a\p }"] {
        let error = JsRegExp::compile(pattern, "u").map_err(|error| error.to_string());
        let error = error.err().unwrap_or_default();
        assert!(
            error.ends_with(": Invalid property name"),
            "{pattern}: {error}"
        );
    }
}

#[test]
fn without_the_u_flag_the_letter_p_is_meant() {
    assert_found(r"\p{L}", "", "ap{L}é", "p{L}");
    assert_found(r"\p{2}", "", "pppé", "pp");
    assert_found(r"\P{L}", "i", "p{l}P{L}", "p{l}P{L}");
    assert_found(r"[\p{L}]+", "", "Lp{}aé", "Lp{}");
    assert_found(r"[^\P]+", "", "aPé", "aé");
}

#[test]
fn a_property_with_the_i_flag_matches_as_in_v8() {
    let text = "aA1\u{1D400}";
    for (pattern, flags, expected) in [
        (r"\p{Lu}", "u", "A\u{1D400}"),
        (r"\p{Lu}", "iu", "aA\u{1D400}"),
        (r"\p{Lu}", "iv", "aA\u{1D400}"),
        // With `u` what the property leaves out is folded, with `v` the property.
        (r"\P{Lu}", "iu", "aA1"),
        (r"\P{Lu}", "iv", "1"),
        (r"[^\p{Lu}]", "iu", "1"),
        (r"[^\P{Lu}]", "iu", "\u{1D400}"),
        (r"[^\P{Lu}]", "iv", "aA\u{1D400}"),
        // A group's own flags.
        (r"(?i:\p{Lu})", "u", "aA\u{1D400}"),
        (r"(?-i:\p{Lu})", "iu", "A\u{1D400}"),
    ] {
        let found = found(pattern, flags, text);
        let expected = [expected; 3].map(str::to_string);
        assert_eq!(found, Ok(expected), "/{pattern}/{flags}");
    }
}

#[test]
fn a_letter_with_the_i_and_the_u_flag_matches_every_case_unicode_has_of_it() {
    // Behind a look-ahead a letter was compared in lower case alone.
    for (letter, cases) in [
        ("k", "kK\u{212A}"),
        ("s", "sS\u{17F}"),
        ("\u{B5}", "\u{B5}\u{3BC}\u{39C}"),
        ("\u{3C3}", "\u{3C3}\u{3C2}\u{3A3}"),
        ("\u{1E9E}", "\u{DF}\u{1E9E}"),
        ("\u{10400}", "\u{10400}\u{10428}"),
    ] {
        assert_found(letter, "iu", &format!("x{cases}y"), cases);
        assert_found(
            &format!("({letter})\\1"),
            "iu",
            cases,
            &cases[..two_characters(cases)],
        );
    }
}

/// How many bytes the first two characters take.
fn two_characters(text: &str) -> usize {
    text.chars().take(2).map(char::len_utf8).sum()
}

/// A hyphen beside `\d`, `\w`, `\s` or a property is a hyphen, and one between two characters
/// their range, one that starts or ends with a hyphen among them.
#[test]
fn a_hyphen_in_a_class_is_read_as_v8_reads_it() {
    let text = "+-7.A[]!#,abxz &~";
    for (class, expected) in [
        (r"[+-\d.]", "+-7."),
        (r"[\w.-\s]", "-7.Aabxz "),
        (r"[a-\d]", "-7a"),
        (r"[\d-x]", "-7x"),
        (r"[\d--x]", "-7x"),
        (r"[!--]", "+-!#,&"),
        (r"[+--]", "+-,"),
        (r"[--.]", "-."),
        (r"[-a]", "-a"),
        (r"[a-]", "-a"),
        (r"[^\s-]", "+7.A[]!#,abxz&~"),
        (r"[a-b-z]", "-abz"),
        (r"[[-\]]", "[]"),
        (r"[&&~~a]", "a&~"),
    ] {
        assert_found(class, "", text, expected);
    }
    assert_found(r"[\p{Lu}\-\d]", "u", text, "-7A");
}

#[test]
fn an_address_is_checked_as_the_jira_templates_check_it() {
    let setting = r"^(?![\s\S]{301})[Hh][Tt][Tt][Pp][Ss]?:\/\/(?=\[|[^\/:]*[\p{L}\p{Nd}])(?:[\p{L}\p{M}\p{Nd}._~-]+|\[[0-9A-Fa-f:.]+\])(?::[0-9]{1,5})?(?:\/[A-Za-z0-9._~-]+)?\/?$";
    let site = r"^https?:\/\/(?:[\p{L}\p{M}\p{Nd}._~-]+|\[[0-9A-Fa-f:.]+\])(?::[0-9]{1,5})?$";
    for (address, is_setting, is_site) in [
        ("https://acme.atlassian.net", true, true),
        ("HTTP://Jira.Example.com:8443/jira/", true, false),
        ("https://b\u{FC}cher.example", true, true),
        ("http://[::1]:80", true, true),
        ("https://jira.example.com/jira", true, false),
        ("https://a b", false, false),
        ("ftp://x", false, false),
        ("https://...", false, true),
        ("https://user@example.com", false, false),
        ("https://p{L}", false, false),
    ] {
        assert_found(setting, "u", address, if is_setting { address } else { "" });
        assert_found(site, "u", address, if is_site { address } else { "" });
    }
}

/// `\s` is what `String.prototype.trim` takes off, over all of the Basic Multilingual Plane.
#[test]
fn white_space_is_what_trim_takes_off() -> TestResult {
    let space = JsRegExp::compile(r"(?=)\s", "")?;
    let differs = |c: &char| {
        let is_space = space.test(c.encode_utf8(&mut [0; 4]));
        is_space != ou_config::js::is_whitespace(*c)
    };
    let differences: Vec<char> = ('\0'..='\u{FFFF}').filter(differs).collect();
    assert_eq!(differences, Vec::<char>::new());
    Ok(())
}
