//! Holding back what is too long for a Markdown parser, as Node's
//! `holdBackOverLongText` (Utils/Markdown/OverLongText.ts) does for marked.
//! Where the expected text is exact, it is what the Node function returns.
//! Around a link that crosses a cut, Node holds back more pieces than this
//! crate does; there the tests check what both keep in view.

use ou_markdown::{floor_char_boundary, hold_back_over_long_text};

fn hold_back(text: &str) -> (String, Vec<String>) {
    let mut held = Vec::new();
    let text = hold_back_over_long_text(text, |middle: &str| {
        held.push(middle.to_owned());
        format!("<H{}>", held.len() - 1)
    });
    (text, held)
}

#[test]
fn index_past_the_end_floors_to_the_length() {
    assert_eq!(floor_char_boundary("abc", 10), 3);
}

#[test]
fn index_inside_a_character_floors_to_its_start() {
    assert_eq!(floor_char_boundary("héllo", 2), 1);
}

#[test]
fn carriage_return_counts_toward_an_over_long_line() {
    // 65,536 characters and a "\r": Node's line runs up to the "\n".
    let text = format!("#{}\r", "a".repeat(65_535));
    let (out, held) = hold_back(&text);
    assert_eq!(
        out,
        format!("#{}<H0>{}\r", "a".repeat(1023), "a".repeat(1023))
    );
    assert_eq!(held, vec!["a".repeat(63_489)]);
}

#[test]
fn carriage_return_is_part_of_the_kept_end() {
    let text = format!("[x]({}){}\r", "u".repeat(64_600), "w".repeat(1024));
    let (out, held) = hold_back(&text);
    assert_eq!(
        out,
        format!("[x]({}<H0>)<H1>{}\r", "u".repeat(1020), "w".repeat(1023))
    );
    assert_eq!(held, vec!["u".repeat(63_580), "w".to_owned()]);
}

#[test]
fn link_address_ending_right_at_the_end_cut_holds_nothing_after_it() {
    let text = format!("[x]({}){}", "u".repeat(64_600), "w".repeat(1024));
    let (out, held) = hold_back(&text);
    assert_eq!(
        out,
        format!("[x]({}<H0>){}", "u".repeat(1020), "w".repeat(1024))
    );
    assert_eq!(held, vec!["u".repeat(63_580)]);
}

#[test]
fn middle_is_cut_after_a_space() {
    let text = "word ".repeat(14_000);
    let (out, held) = hold_back(&text);
    assert_eq!(out, format!("{}<H0>{}", &text[..1020], &text[68_975..]));
    assert_eq!(held, vec![text[1020..68_975].to_owned()]);
}

#[test]
fn reference_label_across_the_start_cut_stays_whole() {
    let kept = format!("[ref] {} [{}]", "z".repeat(94), "a".repeat(990));
    let text = format!("{kept} {}", "b".repeat(70_000));
    let (out, held) = hold_back(&text);
    assert_eq!(out, format!("{kept}<H0>{}", "b".repeat(1024)));
    assert_eq!(held, vec![format!(" {}", "b".repeat(68_976))]);
}

#[test]
fn link_text_with_no_start_in_reach_is_cut_where_it_falls() {
    let text = format!(
        "{}chart]({}){}",
        "a".repeat(70_000),
        "p".repeat(900),
        "z".repeat(200)
    );
    let (out, held) = hold_back(&text);
    assert_eq!(
        out,
        format!(
            "{}<H0>{}){}",
            "a".repeat(1024),
            "p".repeat(823),
            "z".repeat(200)
        )
    );
    assert_eq!(
        held,
        vec![format!("{}chart]({}", "a".repeat(68_976), "p".repeat(77))]
    );
}

#[test]
fn each_over_long_line_is_held_back_on_its_own() {
    let text = format!(
        "{}\nshort\n{}\ntail",
        "a".repeat(70_000),
        "b".repeat(70_000)
    );
    let (out, held) = hold_back(&text);
    assert_eq!(
        out,
        format!(
            "{a}<H0>{a}\nshort\n{b}<H1>{b}\ntail",
            a = "a".repeat(1024),
            b = "b".repeat(1024)
        )
    );
    assert_eq!(held, vec!["a".repeat(67_952), "b".repeat(67_952)]);
}

#[test]
fn continuation_lines_of_an_over_long_run_are_held_back_in_groups() {
    let first = "line of text\n".repeat(3000);
    let second = "more text here\n".repeat(2500);
    let text = format!("intro paragraph\n\n{first}- item\n{second}");
    let (out, held) = hold_back(&text);
    assert_eq!(out, "intro paragraph\n\n<H0>\n- item\n<H1>\n");
    assert_eq!(held, vec![first.trim_end(), second.trim_end()]);
}

#[test]
fn escaped_bracket_opens_no_label() {
    // The start keeps its 1,024 characters: no label holds the cut back.
    let kept = format!("[ref] {}\\[{}", "z".repeat(94), "a".repeat(922));
    let text = format!("{kept}{}] {}", "a".repeat(68), "b".repeat(70_000));
    let (out, held) = hold_back(&text);
    assert!(out.starts_with(&format!("{kept}<H0>")));
    assert!(out.ends_with(&"b".repeat(1024)));
    assert!(held[0].starts_with(&format!("{}]", "a".repeat(68))));
}

#[test]
fn label_with_no_end_in_reach_is_cut_where_it_falls() {
    let kept = format!("{}[{}", "z".repeat(100), "a".repeat(923));
    let text = format!("{kept}{} {}", "a".repeat(1077), "b".repeat(70_000));
    let (out, held) = hold_back(&text);
    assert!(out.starts_with(&format!("{kept}<H0>")));
    assert!(held[0].starts_with(&"a".repeat(1077)));
}

#[test]
fn label_longer_than_a_label_can_be_is_cut_where_it_falls() {
    let text = format!("[{}] {}", "a".repeat(1100), "b".repeat(70_000));
    let (out, held) = hold_back(&text);
    assert!(out.starts_with(&format!("[{}<H0>", "a".repeat(1023))));
    assert!(held[0].starts_with(&"a".repeat(77)));
}

#[test]
fn link_address_across_the_start_cut_keeps_its_closing_parenthesis() {
    let text = format!("[x]({}) {}", "u".repeat(2000), "w".repeat(70_000));
    let (out, held) = hold_back(&text);
    assert!(out.starts_with(&format!("[x]({}<H0>)", "u".repeat(1020))));
    assert!(out.ends_with(&"w".repeat(1024)));
    assert_eq!(held[0], "u".repeat(980));
}

#[test]
fn link_address_across_the_start_cut_keeps_the_space_before_its_title() {
    let text = format!("[x]({} \"title\") {}", "u".repeat(2000), "w".repeat(70_000));
    let (out, held) = hold_back(&text);
    assert!(out.starts_with(&format!("[x]({}<H0> ", "u".repeat(1020))));
    assert_eq!(held[0], "u".repeat(980));
}

#[test]
fn image_across_the_end_cut_keeps_its_brackets() {
    for opening in ["![chart](", "x[chart]("] {
        let text = format!(
            "{}{opening}{}){}",
            "a".repeat(70_000),
            "p".repeat(900),
            "z".repeat(200)
        );
        let (out, held) = hold_back(&text);
        let link = opening.trim_start_matches('x');
        let middle = if opening.starts_with('x') { "x" } else { "" };
        assert!(
            out.starts_with(&format!("{}<H0>{link}", "a".repeat(1024))),
            "{opening}"
        );
        assert!(
            out.ends_with(&format!("{}){}", "p".repeat(823), "z".repeat(200))),
            "{opening}"
        );
        assert_eq!(
            held[0],
            format!("{}{middle}", "a".repeat(68_976)),
            "{opening}"
        );
    }
}

// ---------------------------------------------------------------------------
// Lengths are UTF-16 code units, as JavaScript counts a string's length.
// ---------------------------------------------------------------------------

#[test]
fn a_line_of_wide_characters_is_as_long_as_javascript_counts_it() {
    // 90,031 bytes, but 30,031 code units: no longer than a line can be.
    let text = format!("{}[{}", "a".repeat(30), "中".repeat(30_000));
    let (out, held) = hold_back(&text);
    assert_eq!(out, text);
    assert!(held.is_empty());
}

#[test]
fn an_over_long_line_keeps_its_first_and_last_code_units() {
    let (out, held) = hold_back(&"中".repeat(70_000));
    assert_eq!(out, format!("{c}<H0>{c}", c = "中".repeat(1024)));
    assert_eq!(held, vec!["中".repeat(67_952)]);

    // Each emoji is two code units.
    let (out, held) = hold_back(&"😀".repeat(40_000));
    assert_eq!(out, format!("{e}<H0>{e}", e = "😀".repeat(512)));
    assert_eq!(held, vec!["😀".repeat(38_976)]);
}

#[test]
fn a_cut_that_would_part_a_surrogate_pair_comes_before_it() {
    // The 1,024th code unit is the first half of an emoji.
    let (out, held) = hold_back(&format!("a{}", "😀".repeat(40_000)));
    assert_eq!(
        out,
        format!("a{}<H0>{}", "😀".repeat(511), "😀".repeat(512))
    );
    assert_eq!(held, vec!["😀".repeat(38_977)]);
}

#[test]
fn the_space_a_cut_moves_back_to_is_looked_for_in_code_units() {
    // 23 code units before the cut, but 69 bytes.
    let (out, held) = hold_back(&format!("{} {}", "中".repeat(1000), "中".repeat(70_000)));
    assert_eq!(
        out,
        format!("{} <H0>{}", "中".repeat(1000), "中".repeat(1024))
    );
    assert_eq!(held, vec!["中".repeat(68_976)]);
}

#[test]
fn a_label_of_wide_characters_across_the_start_cut_stays_whole() {
    // Its "]" is 1,000 code units after its "[": it is as long as a label can be.
    let kept = format!("{}[{}]", "a".repeat(30), "中".repeat(999));
    let (out, held) = hold_back(&format!("{kept} {}", "中".repeat(70_000)));
    assert_eq!(out, format!("{kept}<H0>{}", "中".repeat(1024)));
    assert_eq!(held, vec![format!(" {}", "中".repeat(68_976))]);
}

#[test]
fn a_label_of_wide_characters_with_no_end_in_reach_is_cut_where_it_falls() {
    let text = format!("{}[{}", "a".repeat(30), "中".repeat(70_000));
    let (out, held) = hold_back(&text);
    assert_eq!(
        out,
        format!(
            "{}[{}<H0>{}",
            "a".repeat(30),
            "中".repeat(993),
            "中".repeat(1024)
        )
    );
    assert_eq!(held, vec!["中".repeat(67_983)]);
}

#[test]
fn a_link_of_wide_characters_across_the_end_cut_keeps_its_brackets() {
    for opening in ["[chart](", "![chart]("] {
        let text = format!(
            "{}{opening}{}){}",
            "é".repeat(70_000),
            "é".repeat(900),
            "z".repeat(200)
        );
        let (out, held) = hold_back(&text);
        assert!(
            out.starts_with(&format!("{}<H0>{opening}", "é".repeat(1024))),
            "{opening}"
        );
        assert!(
            out.ends_with(&format!("{}){}", "é".repeat(823), "z".repeat(200))),
            "{opening}"
        );
        assert_eq!(held[0], "é".repeat(68_976), "{opening}");
    }
}

#[test]
fn a_parenthesis_after_two_byte_characters_at_the_end_holds_back_the_middle() {
    let (out, held) = hold_back(&format!("{})", "é".repeat(70_000)));
    assert_eq!(
        out,
        format!("{}<H0>{})", "é".repeat(1024), "é".repeat(1023))
    );
    assert_eq!(held, vec!["é".repeat(67_953)]);
}

#[test]
fn a_run_of_wide_characters_is_as_long_as_javascript_counts_it() {
    // 159,999 bytes, but 63,999 code units: no longer than a run can be.
    let text = "中文字\n".repeat(16_000);
    let (out, held) = hold_back(&text);
    assert_eq!(out, text);
    assert!(held.is_empty());
}

#[test]
fn a_group_of_wide_characters_shorter_than_a_group_held_back_stays() {
    // 799 code units, but 1,999 bytes.
    let short = "中文字\n".repeat(200);
    let long = "long line of text here\n".repeat(3000);
    let text = format!("intro paragraph\n\n{short}- item\n{long}");
    let (out, held) = hold_back(&text);
    assert_eq!(out, format!("intro paragraph\n\n{short}- item\n<H0>\n"));
    assert_eq!(held, vec![long.trim_end()]);
}
