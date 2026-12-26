//! Patterns that are matched by going back and forth, as deep as one is followed, on a thread with
//! a server's stack: the server reads pull requests with them, and a probe the text of a
//! customer's databases, outside the sandbox's own thread.

use ou_sandbox::js::regexp::JsRegExp;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What Rust gives the threads Tokio answers requests on.
const SERVER_STACK_BYTES: usize = 2 * 1024 * 1024;

/// How many matches `pattern` has in `text`, looked for on a server's thread.
fn matches(pattern: String, text: String) -> Result<usize, Box<dyn std::error::Error>> {
    let work = move || {
        let regex = JsRegExp::compile(&pattern, "g").map_err(|error| error.to_string())?;
        Ok::<_, String>(regex.find_all(&text).len())
    };
    let thread = std::thread::Builder::new().stack_size(SERVER_STACK_BYTES);
    match thread.spawn(work)?.join() {
        Ok(found) => Ok(found?),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[test]
fn a_pattern_that_goes_on_and_on_in_a_long_text_ends_without_a_match() -> TestResult {
    let text = "ab".repeat(50_000);
    for pattern in [
        r"(?:(a)|(b))*\1c",
        r"(?:(?=(a))a|(?!(a))b)*?\1c",
        r"(?:(?:(?:(a)|(b))+?)+)*\1c",
        r"(?:(?i:(a)|b)|(?=b)b)+\1c",
        r"((a)|(b)\2?)*\1c",
    ] {
        let found = matches(pattern.to_owned(), text.clone())?;
        assert_eq!(found, 0, "{pattern}");
    }
    Ok(())
}

#[test]
fn a_pattern_with_several_parts_in_each_group_is_read_on_a_servers_thread() -> TestResult {
    for (open, close, before, after) in [
        ("(", ")+", "", ""),
        ("(b|", "c)+", "", "c"),
        ("(?:b(?:c|", ")+)+", "b", ""),
    ] {
        let nested = |levels| {
            let around = |open: &str, close: &str| {
                format!("{}a{}", open.repeat(levels), close.repeat(levels))
            };
            matches(around(open, close), around(before, after))
        };
        assert_eq!(nested(20)?, 1, "{open}...{close}");
        // As deep as groups may sit in one another.
        nested(60)?;
    }
    Ok(())
}

#[test]
fn a_pattern_of_groups_in_groups_as_deep_as_one_is_read_matches() -> TestResult {
    let nested = |open: &str, levels, close: &str| {
        format!("{}(a){}a?\\1?", open.repeat(levels), close.repeat(levels))
    };
    for (open, close) in [("(", ")"), ("(?:x|", ")"), ("(?=", ")")] {
        let pattern = nested(open, 120, close);
        let found = matches(pattern.clone(), "aa".to_owned())?;
        assert!(found > 0, "{pattern}");
    }
    // Each round of a group is a step more. This many are given up on, which has to end as well.
    matches(nested("(?:", 120, ")+"), "aa".to_owned())?;
    assert!(matches(nested("(?:", 30, ")+"), "aa".to_owned())? > 0);
    Ok(())
}
