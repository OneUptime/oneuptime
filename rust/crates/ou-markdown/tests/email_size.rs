//! `EmailSize`: an email held to its size, and the note a cut text ends with, as Node's
//! EmailSize.ts holds and writes them.

use std::collections::HashMap;

use ou_markdown::EmailSize;

fn record_link(vars: &[(&str, &str)]) -> Option<String> {
    let vars: HashMap<String, String> = vars
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    EmailSize::get_record_link(&vars)
}

// ---------------------------------------------------------------------------
// The record an email is about.
// ---------------------------------------------------------------------------

#[test]
fn a_byte_order_mark_around_a_record_link_is_trimmed_away() {
    assert_eq!(
        record_link(&[("detailsUrl", "\u{FEFF}https://x/a\u{FEFF}")]).as_deref(),
        Some("https://x/a")
    );
}

#[test]
fn a_next_line_character_is_part_of_a_record_link() {
    assert_eq!(
        record_link(&[("detailsUrl", "https://x/a\u{85}")]).as_deref(),
        Some("https://x/a\u{85}")
    );
    assert_eq!(record_link(&[("detailsUrl", "\u{85}https://x/a")]), None);
}

#[test]
fn a_details_url_not_on_the_web_gives_way_to_a_view_link() {
    assert_eq!(
        record_link(&[
            ("detailsUrl", "mailto:x@y.z"),
            ("incidentViewLink", "https://x/i"),
        ])
        .as_deref(),
        Some("https://x/i")
    );
}

#[test]
fn a_view_link_not_on_the_web_is_passed_over() {
    assert_eq!(
        record_link(&[
            ("alertViewLink", "/relative"),
            ("incidentViewLink", " https://x/i "),
        ])
        .as_deref(),
        Some("https://x/i")
    );
}
