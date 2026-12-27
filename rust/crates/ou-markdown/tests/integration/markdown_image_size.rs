//! An image's width in its Markdown URL's fragment, as Node's
//! Utils/Markdown/MarkdownImageSize.ts reads it. The expected values are what
//! the Node function returns.

use ou_markdown::parse_markdown_image_size;

#[test]
fn width_with_white_space_is_not_read() {
    // Node: /^width=(\d{1,5})$/ - the part stays in the URL as it is.
    let parsed = parse_markdown_image_size("a.png#width= 100");
    assert_eq!(parsed.url, "a.png#width= 100");
    assert_eq!(parsed.width, None);
}

#[test]
fn width_that_is_no_number_stays_in_the_url() {
    let parsed = parse_markdown_image_size("a.png#width=abc");
    assert_eq!(parsed.url, "a.png#width=abc");
    assert_eq!(parsed.width, None);
}
