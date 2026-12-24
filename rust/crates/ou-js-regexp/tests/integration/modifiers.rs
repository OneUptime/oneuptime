//! ECMAScript 2025 modifier groups, `(?ims-ims: ... )`, read as V8 reads them (Node's own
//! `RegExp`): the `i`, `m` and `s` flags turned on or off inside the group alone.

use ou_js_regexp::JsRegExp;

/// What `new RegExp(pattern, flags).exec(text)` finds, as `[match, ...captures]`; none when
/// nothing is found.
fn exec(pattern: &str, flags: &str, text: &str) -> Option<Vec<Option<String>>> {
    JsRegExp::compile(pattern, flags)
        .ok()?
        .match_at(text, 0, false)
        .map(|found| found.groups)
}

fn found(pattern: &str, flags: &str, text: &str) -> Option<String> {
    exec(pattern, flags, text).and_then(|groups| groups.into_iter().next().flatten())
}

#[test]
fn a_flag_turned_on_holds_inside_the_group_alone() {
    assert_eq!(found("(?i:abc)", "", "xABCx").as_deref(), Some("ABC"));
    assert_eq!(found("a(?i:b)c", "", "aBc").as_deref(), Some("aBc"));
    assert_eq!(found("a(?i:b)c", "", "ABc"), None);
    assert_eq!(found("a(?i:b)c", "", "abC"), None);
    // What follows the group is read with the expression's own flags again.
    assert_eq!(found("(?i:a)b", "", "Ab").as_deref(), Some("Ab"));
    assert_eq!(found("(?i:a)b", "", "AB"), None);
    // A class, a range and a back-reference fold case inside it too.
    assert_eq!(found("(?i:[a-c]+)", "", "xCaBx").as_deref(), Some("CaB"));
    assert_eq!(found("(a)(?i:\\1)", "", "aA").as_deref(), Some("aA"));
}

#[test]
fn a_flag_turned_off_holds_inside_the_group_alone() {
    assert_eq!(found("(?-i:a)b", "i", "aB").as_deref(), Some("aB"));
    assert_eq!(found("(?-i:a)b", "i", "AB"), None);
    // dotAll: a line terminator is matched by "." only where it is on.
    assert_eq!(found("(?s:.)", "", "\n").as_deref(), Some("\n"));
    assert_eq!(found(".", "", "\n"), None);
    assert_eq!(found("(?-s:.)", "s", "\n"), None);
    assert_eq!(found("a(?-s:.)", "s", "a\nab").as_deref(), Some("ab"));
    // multiline: "^" and "$" at a line's start and end only where it is on.
    assert_eq!(found("(?m:^b)", "", "a\nb").as_deref(), Some("b"));
    assert_eq!(found("^b", "", "a\nb"), None);
    assert_eq!(found("(?-m:^b)", "m", "a\nb"), None);
    // Several at once, and nested groups.
    assert_eq!(found("(?is:a.b)", "", "A\nB").as_deref(), Some("A\nB"));
    assert_eq!(found("(?i-s:a.b)", "s", "A\nB"), None);
    assert_eq!(found("(?i:a(?-i:b)c)", "", "AbC").as_deref(), Some("AbC"));
    assert_eq!(found("(?i:a(?-i:b)c)", "", "ABC"), None);
}

#[test]
fn a_modifier_group_captures_nothing_and_backtracks_as_any_group() {
    assert_eq!(
        exec("(?i:(a)b)+c", "", "AbaBc"),
        Some(vec![Some("AbaBc".to_string()), Some("a".to_string())])
    );
    assert_eq!(
        found("(?i:ab|cd)+e", "", "xABcDe").as_deref(),
        Some("ABcDe")
    );
    // Behind a look-behind, as Data Security's detectors write their words.
    assert_eq!(
        found("(?<=(?i:id=))[0-9]+", "", "ID=42").as_deref(),
        Some("42")
    );
    assert_eq!(found("(?<=(?i:id=))[0-9]+", "", "IX=42"), None);
}

#[test]
fn a_malformed_modifier_group_is_no_regular_expression() {
    for (pattern, says) in [
        ("(?ii:a)", "Repeated flag in flag group"),
        ("(?i-i:a)", "Repeated flag in flag group"),
        ("(?-:a)", "Invalid flag group"),
        ("(?i--m:a)", "Multiple dashes in flag group"),
        // Rust's regex has these; JavaScript has not.
        ("(?x:a)", "Invalid group"),
        ("(?P<name>a)", "Invalid group"),
        ("(?i)a", "Invalid group"),
        ("(?i:a", "Unterminated group"),
    ] {
        let refused = JsRegExp::compile(pattern, "")
            .err()
            .map(|error| error.to_string());
        assert!(
            refused
                .as_deref()
                .is_some_and(|message| message.contains(says)),
            "{pattern}: {refused:?}"
        );
    }
}

#[test]
fn a_modifier_groups_i_folds_case_as_the_expressions_u_flag_says() {
    // Without `u`, JavaScript folds no other letter onto an ASCII one: the Kelvin sign is no `k`
    // (#15696); with it, Unicode's folding makes it one.
    assert_eq!(found("(?i:k)", "", "\u{212A}"), None);
    assert_eq!(
        found("(?i:k)", "u", "\u{212A}").as_deref(),
        Some("\u{212A}")
    );
    assert_eq!(found("(?-i:k)", "iu", "\u{212A}"), None);
}
