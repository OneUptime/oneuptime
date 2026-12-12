//! `EmailPlainText::from_html`: the text part of an email, as Node's
//! `EmailPlainText.fromHtml` (packages/Common/Server/Utils/Mail/EmailPlainText.ts) writes
//! it. Every expected text here is what Node returns for the same HTML.

use ou_markdown::EmailPlainText;

fn plain(html: &str) -> String {
    EmailPlainText::from_html(html, None)
}

// ---------------------------------------------------------------------------
// Numbered lists: `parseInt(start || "1", 10)`, counted as a JavaScript number.
// ---------------------------------------------------------------------------

#[test]
fn ordered_list_numbers_past_u32_max() {
    // Counted in a u32, the second item overflowed: a panic in debug builds, "0." in release.
    assert_eq!(
        plain(r#"<ol start="4294967295"><li>a</li><li>b</li></ol>"#),
        "4294967295. a\n4294967296. b"
    );
}

#[test]
fn ordered_list_start_reads_its_leading_digits() {
    assert_eq!(
        plain(r#"<ol start="3abc"><li>a</li><li>b</li></ol>"#),
        "3. a\n4. b"
    );
}

#[test]
fn ordered_list_start_allows_whitespace_and_a_plus_sign() {
    assert_eq!(plain(r#"<ol start=" +7"><li>a</li></ol>"#), "7. a");
}

#[test]
fn ordered_list_counts_up_from_a_negative_start() {
    assert_eq!(
        plain(r#"<ol start="-2"><li>a</li><li>b</li><li>c</li></ol>"#),
        "-2. a\n-1. b\n0. c"
    );
}

#[test]
fn ordered_list_start_of_minus_zero_is_written_as_zero() {
    assert_eq!(
        plain(r#"<ol start="-0"><li>a</li><li>b</li></ol>"#),
        "0. a\n1. b"
    );
}

#[test]
fn ordered_list_without_a_numeric_start_counts_from_one() {
    assert_eq!(plain(r#"<ol start=""><li>a</li></ol>"#), "1. a");
    assert_eq!(
        plain(r#"<ol start="none"><li>a</li><li>b</li></ol>"#),
        "1. a\n2. b"
    );
}

#[test]
fn ordered_list_numbers_from_1e21_are_written_in_exponent_notation() {
    // A double this large no longer changes when one is added, as in Node.
    let html = format!(
        r#"<ol start="{}"><li>a</li><li>b</li></ol>"#,
        "9".repeat(25)
    );
    assert_eq!(plain(&html), "1e+25. a\n1e+25. b");
}

#[test]
fn ordered_list_start_past_a_double_reads_as_infinity() {
    let digits = "9".repeat(400);
    assert_eq!(
        plain(&format!(r#"<ol start="{digits}"><li>a</li></ol>"#)),
        "Infinity. a"
    );
    assert_eq!(
        plain(&format!(r#"<ol start="-{digits}"><li>a</li></ol>"#)),
        "-Infinity. a"
    );
}
