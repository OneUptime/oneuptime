//! `glob_match`, the file-name glob of the code agent's file search.

use ou_runbook::glob_match;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn a_glob_matches_the_whole_name() -> TestResult {
    // A literal that differs, with no `*` to absorb it, is no match.
    assert!(!glob_match("main.rs", "main.ts"));
    assert!(!glob_match("main.rs", "main.rsx"));
    assert!(!glob_match("main.rs", "main"));
    // Trailing stars match nothing at all.
    assert!(glob_match("main**", "main"));
    assert!(glob_match("*.rs", "lib.rs"));
    assert!(!glob_match("*.rs", "lib.rs.bak"));
    assert!(glob_match("?ain.rs", "main.rs"));
    assert!(!glob_match("?main.rs", "main.rs"));
    Ok(())
}
