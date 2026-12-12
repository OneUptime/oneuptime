//! `EmailSize`: an email held to its size, and the note a cut text ends with, as Node's
//! EmailSize.ts holds and writes them.

use std::collections::HashMap;

use ou_markdown::{EmailSize, EMAIL_TRUNCATED_TEXT_NOTE_HTML};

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

// ---------------------------------------------------------------------------
// The note a cut text ends with.
// ---------------------------------------------------------------------------

#[test]
fn a_record_link_goes_into_the_note_escaped_as_an_attribute_value() {
    assert_eq!(
        EmailSize::link_truncated_text_notes(
            &format!("<p>a</p>{EMAIL_TRUNCATED_TEXT_NOTE_HTML}"),
            Some(r#"https://x/it's?a=1&b="2""#)
        ),
        concat!(
            r#"<p>a</p><p style="color:#64748b;font-style:italic;">… (truncated — "#,
            r#"<a href="https://x/it's?a=1&amp;b=&quot;2&quot;" style="color:#64748b;">"#,
            "see OneUptime for the full text</a>)</p>"
        )
    );
}

#[test]
fn html_without_the_note_is_left_as_it_is() {
    assert_eq!(
        EmailSize::link_truncated_text_notes("<p>a</p>", Some("https://x/i")),
        "<p>a</p>"
    );
}
