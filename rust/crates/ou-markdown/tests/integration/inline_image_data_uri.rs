//! Reading an inline image's type from the start of its base64 data, as
//! Node's `getInlineImageTypeOfBase64` (Utils/Markdown/InlineImageDataUri.ts)
//! does. The expected types are what the Node function returns.

use ou_markdown::{get_inline_image_type_of_base64, InlineImageMimeType};

#[test]
fn plus_and_slash_are_in_the_alphabet() {
    // "/9j/" decodes to ff d8 ff, a JPEG's signature; "+AAQ" goes on after it.
    assert_eq!(
        get_inline_image_type_of_base64("/9j/+AAQSkZJRgAB"),
        Some(InlineImageMimeType::Jpeg)
    );
}

#[test]
fn reading_stops_at_padding() {
    // Only ff d8 comes before the "=": too little for a JPEG's signature.
    assert_eq!(get_inline_image_type_of_base64("/9j=AAAAAAAAAAAA"), None);
}

#[test]
fn sixteen_bytes_may_end_inside_a_character() {
    // The sixteenth byte is inside the "é". Reading up to it used to panic;
    // Node reads sixteen characters and stops at the "=".
    assert_eq!(get_inline_image_type_of_base64("AAAAAAAAAAAAAA=é"), None);
}
