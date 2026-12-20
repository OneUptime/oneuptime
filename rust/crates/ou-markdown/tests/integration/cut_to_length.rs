//! `cut_to_length`, as Node's `cutToLength` (Utils/Markdown/OverLongText.ts)
//! cuts a text for a channel that takes no more.

use ou_markdown::cut_to_length;

#[test]
fn text_that_fits_is_returned_as_it_is() {
    assert_eq!(cut_to_length("short", 5), "short");
}

#[test]
fn line_break_right_at_the_cut_keeps_everything_before_it() {
    // Node: "aaaaaa\nbbb\nccc".lastIndexOf("\n", 10) is 10, so the cut keeps
    // the ten characters before it - not just the first line.
    assert_eq!(cut_to_length("aaaaaa\nbbb\nccc", 10), "aaaaaa\nbbb");
}

#[test]
fn line_break_in_the_second_half_is_where_the_text_is_cut() {
    assert_eq!(cut_to_length("aaaaaa\nbbbbbbbbb", 10), "aaaaaa");
}

#[test]
fn line_break_in_the_first_half_is_passed_over() {
    assert_eq!(cut_to_length("aa\nbbbbbbbbbbbb", 10), "aa\nbbbbbbb");
}

#[test]
fn line_break_at_the_start_of_a_zero_length_cut_keeps_nothing() {
    assert_eq!(cut_to_length("\nabc", 0), "");
}

#[test]
fn surrogate_pair_is_never_split() {
    // "😀" is two UTF-16 units: four units end inside it.
    assert_eq!(cut_to_length("abc😀d", 4), "abc");
}
