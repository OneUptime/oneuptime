//! `EmailSize`: an email held to its size, and the note a cut text ends with, as Node's
//! EmailSize.ts holds and writes them.

use std::collections::HashMap;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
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

// ---------------------------------------------------------------------------
// HTML cut to fit.
// ---------------------------------------------------------------------------

/// `html` cut to leave `kept` bytes of it before the note.
fn cut_keeping(html: &str, kept: usize) -> String {
    EmailSize::cut_html(html, EMAIL_TRUNCATED_TEXT_NOTE_HTML.len() + kept)
}

#[test]
fn a_character_reference_cut_is_measured_in_utf16_code_units() {
    // 21 code units from the "&", in 41 bytes: a reference being cut, as Node reads it.
    let html = format!("a&{}{}", "é".repeat(20), "x".repeat(500));
    assert_eq!(
        cut_keeping(&html, 42),
        format!("a{EMAIL_TRUNCATED_TEXT_NOTE_HTML}")
    );
}

#[test]
fn an_ampersand_32_code_units_back_starts_a_reference_being_cut() {
    let html = format!("a&{}{}", "x".repeat(31), "y".repeat(500));
    assert_eq!(
        cut_keeping(&html, 33),
        format!("a{EMAIL_TRUNCATED_TEXT_NOTE_HTML}")
    );
}

#[test]
fn an_ampersand_33_code_units_back_is_text() {
    let html = format!("a&{}{}", "x".repeat(32), "y".repeat(500));
    assert_eq!(
        cut_keeping(&html, 34),
        format!("a&{}{EMAIL_TRUNCATED_TEXT_NOTE_HTML}", "x".repeat(32))
    );
}

// ---------------------------------------------------------------------------
// An email held to its size.
// ---------------------------------------------------------------------------

/// A 100-byte PNG, as the data: URL an inline image is written as: 136 bytes of base64.
fn png_data_url() -> String {
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    png.resize(100, 0);
    format!("data:image/png;base64,{}", STANDARD.encode(png))
}

#[test]
fn an_image_whose_base64_is_two_bytes_too_many_is_left_out() {
    // The HTML takes 70 bytes with the image attached, leaving 134 for it: room for 100
    // bytes of image, as base64 is a third more than its bytes - but 100 bytes are 136 of
    // base64, so the image goes after all.
    let fitted = EmailSize::attach_within_limit(
        &format!(r#"<img src="{}" alt="s">"#, png_data_url()),
        204,
        &[],
    );
    assert_eq!(
        fitted.html,
        r#"<span style="color:#64748b;font-style:italic;">[s: image too large to include in this email]</span>"#
    );
    assert!(fitted.inline_images.is_empty());
    assert!(fitted.was_fitted);
}

#[test]
fn an_image_with_room_for_its_base64_is_attached() {
    let fitted = EmailSize::attach_within_limit(
        &format!(r#"<img src="{}" alt="s">"#, png_data_url()),
        206,
        &[],
    );
    assert_eq!(fitted.inline_images.len(), 1);
    assert!(!fitted.was_fitted);
}

#[test]
fn link_truncated_text_notes_rejects_non_web_schemes_and_links_https() {
    let html = format!("<p>Body</p>{EMAIL_TRUNCATED_TEXT_NOTE_HTML}");
    for bad in [
        "javascript:alert(1)",
        "JAVASCRIPT:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "vbscript:msgbox(1)",
        "/relative/path",
        "   ",
    ] {
        assert_eq!(
            EmailSize::link_truncated_text_notes(&html, Some(bad)),
            html,
            "unsafe link must not be embedded: {bad}"
        );
    }

    let linked = EmailSize::link_truncated_text_notes(
        &html,
        Some("  https://oneuptime.com/dashboard/p1/incidents/i1  "),
    );
    assert!(
        linked.contains(
            r#"<a href="https://oneuptime.com/dashboard/p1/incidents/i1" style="color:#64748b;">"#
        ),
        "valid https link should be embedded: {linked}"
    );
}
