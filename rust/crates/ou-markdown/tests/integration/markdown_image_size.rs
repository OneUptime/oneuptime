//! An image's width in its Markdown URL's fragment, as Node's
//! Utils/Markdown/MarkdownImageSize.ts reads, clamps and writes it. The
//! expected values are what the Node functions return.

use ou_markdown::{
    clamp_markdown_image_width, parse_markdown_image_size, with_markdown_image_size,
};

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

#[test]
fn maximum_wins_over_a_minimum_above_it() {
    // Node: Math.min(MAX, Math.max(min, max)) bounds the width.
    assert_eq!(clamp_markdown_image_width(100.0, Some(5000), None), 4096);
    assert_eq!(clamp_markdown_image_width(100.0, Some(200), Some(150)), 200);
}

#[test]
fn width_is_set_on_a_url_with_no_fragment() {
    assert_eq!(
        with_markdown_image_size("a.png", Some(100)),
        "a.png#width=100"
    );
}

#[test]
fn width_is_set_after_a_fragment_part_that_is_not_one() {
    assert_eq!(
        with_markdown_image_size("a.png#width=abc", Some(100)),
        "a.png#width=abc&width=100"
    );
}
