//! `EmailInlineImages`: the `<img>` tags of an email's HTML, and the attributes they hold,
//! read as Node's EmailInlineImages.ts reads them.

use std::cell::Cell;

use ou_markdown::{EmailInlineImageLimits, EmailInlineImages, EmailOwnImage};

/// Each src as `replace_image_sources` hands it over, in brackets where it was.
fn mark_sources(html: &str) -> String {
    EmailInlineImages::replace_image_sources(html, |source| Some(format!("[{source}]")))
}

// ---------------------------------------------------------------------------
// The attributes of a tag.
// ---------------------------------------------------------------------------

#[test]
fn a_quote_never_closed_starts_an_unquoted_value_and_the_tag_keeps_its_end() {
    // The value ran on to the end of the tag, its ">" included: a logo carried in its place
    // left the <img> open, swallowing the HTML after it.
    assert_eq!(
        mark_sources(r#"<p><img src="https://x.y/logo.png></p>"#),
        r#"<p><img src=["https://x.y/logo.png]></p>"#
    );
}

#[test]
fn an_attribute_name_starts_only_after_whitespace() {
    let asked = Cell::new(0);
    let html = EmailInlineImages::replace_image_sources(r#"<img/src="x">"#, |_| {
        asked.set(asked.get() + 1);
        Some("y".to_owned())
    });
    assert_eq!(html, r#"<img/src="x">"#);
    assert_eq!(asked.get(), 0);
}

#[test]
fn a_no_break_space_separates_attributes() {
    assert_eq!(mark_sources("<img\u{A0}src=c>"), "<img\u{A0}src=[c]>");
}

#[test]
fn a_vertical_tab_ends_an_unquoted_value() {
    assert_eq!(
        mark_sources("<img src=f\u{B}alt=g>"),
        "<img src=[f]\u{B}alt=g>"
    );
}

#[test]
fn whitespace_around_the_equals_sign_is_not_the_value() {
    assert_eq!(
        mark_sources(r#"<img alt = "x" src = 'y'>"#),
        r#"<img alt = "x" src = '[y]'>"#
    );
}

#[test]
fn an_attribute_written_without_a_value_is_passed_over() {
    assert_eq!(mark_sources("<img hidden src=x>"), "<img hidden src=[x]>");
}

#[test]
fn a_src_with_only_the_tag_end_after_its_equals_sign_is_empty_at_its_name() {
    assert_eq!(mark_sources("<img src= >"), "<img src[]= >");
}

// ---------------------------------------------------------------------------
// The tags of the HTML.
// ---------------------------------------------------------------------------

#[test]
fn a_tag_another_tag_starts_inside_is_not_an_image() {
    assert_eq!(mark_sources("<img src=x <b>y</b>"), "<img src=x <b>y</b>");
}

#[test]
fn html_with_no_tag_is_not_read() {
    let asked = Cell::new(0);
    let html = EmailInlineImages::replace_image_sources("a > b", |_| {
        asked.set(asked.get() + 1);
        Some("y".to_owned())
    });
    assert_eq!(html, "a > b");
    assert_eq!(asked.get(), 0);
}

// ---------------------------------------------------------------------------
// The note an image left out leaves.
// ---------------------------------------------------------------------------

/// A 1x1 PNG, as the data: URL an inline image is written as.
const PNG_DATA_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/// `html` attached with room for no image at all.
fn attach_with_no_room(html: &str) -> String {
    EmailInlineImages::attach(
        html,
        Some(EmailInlineImageLimits {
            max_total_bytes: Some(0),
            max_count: None,
        }),
    )
    .html
}

#[test]
fn an_image_with_no_alt_text_left_out_is_noted_as_an_image() {
    assert_eq!(
        attach_with_no_room(&format!(r#"<img src="{PNG_DATA_URL}">"#)),
        r#"<span style="color:#64748b;font-style:italic;">[Image too large to include in this email]</span>"#
    );
}

#[test]
fn a_byte_order_mark_around_alt_text_is_trimmed_away() {
    assert_eq!(
        attach_with_no_room(&format!(r#"<img src="{PNG_DATA_URL}" alt="{BOM}x {BOM}">"#)),
        r#"<span style="color:#64748b;font-style:italic;">[x: image too large to include in this email]</span>"#
    );
}

#[test]
fn a_next_line_character_is_part_of_alt_text() {
    assert_eq!(
        attach_with_no_room(&format!(r#"<img src="{PNG_DATA_URL}" alt="{NEL}x">"#)),
        format!(
            r#"<span style="color:#64748b;font-style:italic;">[{NEL}x: image too large to include in this email]</span>"#
        )
    );
}

/// U+FEFF, which JavaScript's `trim()` trims and Rust's does not.
const BOM: char = '\u{FEFF}';
/// U+0085, which Rust's `trim()` trims and JavaScript's does not.
const NEL: char = '\u{85}';

// ---------------------------------------------------------------------------
// Which images are moved, and which are left as they are.
// ---------------------------------------------------------------------------

/// An SVG's data: URL: an image, but not one every mail client draws from an attachment.
const SVG_DATA_URL: &str = "data:image/svg+xml;base64,PHN2Zz4=";

#[test]
fn a_data_url_that_is_no_raster_image_is_not_attached() {
    let html = format!(r#"<img src="{SVG_DATA_URL}">"#);
    let attached = EmailInlineImages::attach(&html, None);
    assert_eq!(attached.html, html);
    assert!(attached.inline_images.is_empty());
}

#[test]
fn a_data_url_that_is_no_raster_image_is_not_left_out() {
    let html = format!(r#"<img src="{SVG_DATA_URL}">"#);
    assert_eq!(EmailInlineImages::leave_out(&html), html);
}

#[test]
fn an_image_with_no_src_is_not_left_out() {
    assert_eq!(
        EmailInlineImages::leave_out(&format!(
            r#"<img alt="x"><img src="{PNG_DATA_URL}" alt="y">"#
        )),
        r#"<img alt="x"><span style="color:#64748b;font-style:italic;">[y: image could not be included in this email]</span>"#
    );
}

#[test]
fn an_image_with_no_src_does_not_take_the_emails_own_image() -> Result<(), String> {
    let attached = EmailInlineImages::attach_image(
        &format!(r#"<img alt="x"><img src="{PNG_DATA_URL}">"#),
        &EmailOwnImage {
            data_uri: PNG_DATA_URL.to_owned(),
            file_name: "own.png".to_owned(),
        },
    );
    assert_eq!(attached.inline_images.len(), 1);
    let image = attached.inline_images.first().ok_or("the own image")?;
    assert_eq!(
        attached.html,
        format!(r#"<img alt="x"><img src="cid:{}">"#, image.content_id)
    );
    assert_eq!(image.file_name, "own.png");
    Ok(())
}
