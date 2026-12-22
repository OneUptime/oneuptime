//! `EmailPlainText::from_html`: the text part of an email, as Node's
//! `EmailPlainText.fromHtml` (packages/Common/Server/Utils/Mail/EmailPlainText.ts) writes
//! it. Every expected text here is what Node returns for the same HTML.

use ou_markdown::{decode_character_references, EmailPlainText, EMAIL_TRUNCATED_TEXT_NOTE};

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

// ---------------------------------------------------------------------------
// Reading markup as Node's `replaceHtmlMarkup` (packages/Common/Types/HtmlMarkup.ts) reads it
// with `rawTextElements`.
// ---------------------------------------------------------------------------

#[test]
fn a_less_than_whose_tag_never_ends_is_dropped_and_its_text_kept() {
    assert_eq!(plain("x <3 y"), "x 3 y");
    assert_eq!(plain("<p>a <broken"), "a broken");
}

#[test]
fn a_less_than_after_the_last_greater_than_is_dropped() {
    assert_eq!(plain("<p>a</p> b < c"), "a\n\nb c");
}

#[test]
fn a_tag_that_never_ends_leaves_the_tags_after_it_read() {
    // The quote opens a value no quote closes: the "<" goes, and the paragraphs stay.
    assert_eq!(
        plain(r#"<a b="x<p>one</p><p>two</p>"#),
        "a b=\"x\n\none\n\ntwo"
    );
}

#[test]
fn a_single_quoted_value_that_never_closes_ends_no_tag() {
    assert_eq!(plain("<a b='x<p>one</p><p>two</p>"), "a b='x\n\none\n\ntwo");
}

#[test]
fn after_a_tag_that_never_ends_a_quoted_value_still_runs_to_its_closing_quote() {
    // Read from the table worked out once the <b> never ended: the ">" between the quotes
    // does not end the <i>.
    assert_eq!(plain(r#"<b x='y> <i title="z>w">a</i> c"#), "b x='y> a c");
}

#[test]
fn a_quote_opens_a_value_only_after_an_equals_sign() {
    assert_eq!(plain("<p it's>quoted</p>after"), "quoted\n\nafter");
}

#[test]
fn a_stray_equals_sign_and_its_value_step_past_the_character_after_them() {
    // The step was a byte, into the middle of the "é": reading the next name panicked.
    assert_eq!(
        EmailPlainText::from_html("<p>hi<a =\"x\"é>t</a></p>", None),
        "hit"
    );
    // Past the "é", a name is read again.
    assert_eq!(
        plain(r#"<p>hi<a ="x"éhref="https://example.com/">t</a></p>"#),
        "hit (https://example.com/)"
    );
}

#[test]
fn the_step_past_a_stray_value_takes_half_of_a_character_beyond_u_ffff() {
    // Node steps one UTF-16 code unit: the emoji's second half starts a name it reads no
    // attribute by, up to what ends a name.
    assert_eq!(
        plain(r#"<p>hi<a ="x"😀href="https://example.com/">t</a></p>"#),
        "hit"
    );
    for after in [" ", "/", r#"="y""#] {
        assert_eq!(
            plain(&format!(
                r#"<p>hi<a ="x"😀{after}href="https://example.com/">t</a></p>"#
            )),
            "hit (https://example.com/)",
            "{after}"
        );
    }
    assert_eq!(plain(r#"<p>hi<a ="x"😀>t</a></p>"#), "hit");
}

#[test]
fn a_stray_value_whose_quote_runs_past_the_tag_ends_its_reading() {
    // A vertical tab is white space where the tag's end is looked for, but not where its
    // attributes are read: there the quote after the stray "=" opens a value no quote closes
    // before the tag's end, and nothing is left to step past.
    assert_eq!(
        plain("<p>hi<a href=\"https://example.com/\" b=\u{b}\"x =\" >t</a> after</p>"),
        "hit (https://example.com/) after"
    );
    assert_eq!(
        plain("<p>hi<a b=\u{b}\"x =\" href=https://example.com/ >t</a> after</p>"),
        "hit after"
    );
}

#[test]
fn a_greater_than_in_a_quoted_value_does_not_end_the_tag() {
    assert_eq!(plain(r#"<p title="a>b">x</p>"#), "x");
    assert_eq!(plain(r#"<p data-x = "1>2">x</p>"#), "x");
}

#[test]
fn a_comment_written_with_an_empty_close_ends_at_once() {
    assert_eq!(plain("<!-->shown<p>p</p>"), "shown\n\np");
    assert_eq!(plain("<!--->shown"), "shown");
}

#[test]
fn a_comment_that_never_closes_is_dropped_on_its_own() {
    assert_eq!(
        plain("<!-- never closed <p>hidden?</p>"),
        "!-- never closed\n\nhidden?"
    );
    // Nor does any comment after it close.
    assert_eq!(plain("<!-- x <!-- y <b>z</b>"), "!-- x !-- y z");
}

#[test]
fn comments_one_after_another_each_end_at_their_own_close() {
    assert_eq!(plain("<!-- a --><!-- b -->c"), "c");
}

#[test]
fn a_script_runs_to_its_end_tag_in_any_letter_case() {
    assert_eq!(plain("<SCRIPT>alert(1)</script >shown"), "shown");
    assert_eq!(plain("<style>a</STYLE foo>b"), "b");
}

#[test]
fn iframe_noembed_and_noframes_are_never_shown() {
    assert_eq!(plain("<iframe src=x>frame</iframe>after"), "after");
    assert_eq!(plain("<noembed>n</noembed>m"), "m");
    assert_eq!(plain("<noframes>n</noframes>m"), "m");
}

#[test]
fn a_style_no_end_tag_follows_is_an_ordinary_tag() {
    assert_eq!(plain("<style>p{}"), "p{}");
    // "</style" before a "<" is not its end tag.
    assert_eq!(plain("<style>p{}</style<p>y</p>"), "p{}y");
    // Nor is one found for a later start tag.
    assert_eq!(plain("<style>a<style>b"), "ab");
}

#[test]
fn a_script_end_tag_that_never_ends_is_text() {
    assert_eq!(plain("<script>a</script"), "a/script");
}

#[test]
fn what_a_textarea_holds_is_read_on_its_own() {
    // The script in it ends at the textarea's end tag, not at its own.
    assert_eq!(plain("<textarea><script>x</textarea>y</script>"), "xy");
    assert_eq!(plain("<textarea><p>in</textarea>after"), "in\n\nafter");
    assert_eq!(plain("<xmp><b>bold</b></xmp>after"), "boldafter");
}

#[test]
fn a_title_is_never_shown() {
    assert_eq!(plain("<title>x<</title>b"), "b");
}

#[test]
fn tag_names_are_read_in_any_letter_case() {
    assert_eq!(plain("<P>a</P>b"), "a\n\nb");
}

// ---------------------------------------------------------------------------
// The walk: Node's `EmailPlainText.fromHtml`, element by element.
// ---------------------------------------------------------------------------

#[test]
fn detail_card_fields_are_a_line_each() {
    let html = concat!(
        r#"<div class="st-DetailCard-field"><p class="st-DetailCard-label">Severity:</p>"#,
        r#"<div class="st-DetailCard-value">Critical</div></div>"#,
        r#"<div class="st-DetailCard-field"><p class="st-DetailCard-label">Current State:</p>"#,
        r#"<div class="st-DetailCard-value"><p>Investigating</p></div></div><p>After</p>"#,
    );
    assert_eq!(
        plain(html),
        "Severity: Critical\nCurrent State: Investigating\n\nAfter"
    );
}

#[test]
fn stat_tiles_are_a_line_each() {
    let html = concat!(
        r#"<p class="st-Stat-label">Average Uptime</p><p>99.84%</p>"#,
        r#"<table role="presentation"><tr>"#,
        r#"<td><p class="st-Stat-label">Downtime</p><div>4 hours</div></td>"#,
        r#"<td><p class="st-Stat-label">Incidents</p><div>3</div></td>"#,
        r#"</tr></table><p>After</p>"#,
    );
    assert_eq!(
        plain(html),
        "Average Uptime: 99.84%\n\nDowntime: 4 hours\nIncidents: 3\n\nAfter"
    );
}

#[test]
fn a_label_class_is_found_among_classes_parted_by_spaces() {
    assert_eq!(
        plain(r#"<p class=" st-Stat-label  wide">Downtime</p><p>21m</p>"#),
        "Downtime: 21m"
    );
}

#[test]
fn classes_are_parted_at_spaces_only() {
    // A tab does not part two classes for Node's `.split(" ")`: this is no label.
    assert_eq!(
        plain("<div class=\"st-Stat-label\tx\">Tab class</div><div>v</div>"),
        "Tab class\nv"
    );
}

#[test]
fn an_image_alt_text_is_read_with_its_whitespace_collapsed() {
    assert_eq!(
        plain("<img alt=\"Server\n   load\tgraph\">"),
        "Server load graph"
    );
}

#[test]
fn list_items_in_a_data_cell_stay_on_the_rows_line() {
    assert_eq!(
        plain(
            "<table><tr><th>H</th></tr><tr><td><ul><li>i1</li><li>i2</li></ul></td></tr></table>"
        ),
        "H\n- i1 - i2"
    );
}

#[test]
fn a_rule_in_a_data_cell_stays_on_the_rows_line() {
    assert_eq!(
        plain("<table><tr><th>H</th></tr><tr><td>a<hr>b</td></tr></table>"),
        "H\na --- b"
    );
}

#[test]
fn a_table_head_makes_a_data_table() {
    assert_eq!(
        plain("<table><thead><tr><td>A</td><td>B</td></tr></thead><tr><td>1</td><td>2</td></tr></table>"),
        "A | B\n1 | 2"
    );
}

#[test]
fn a_hidden_header_cell_still_makes_a_data_table() {
    assert_eq!(
        plain(r#"<table><tr><th style="display:none">h</th><td>a</td><td>b</td></tr></table>"#),
        "a | b"
    );
}

#[test]
fn a_mail_link_with_no_address_shows_its_words_alone() {
    assert_eq!(plain(r#"<a href="mailto:">Mail nobody</a>"#), "Mail nobody");
}

#[test]
fn a_link_is_read_back_only_when_its_words_are_about_as_long_as_its_address() {
    // Two characters longer than the address at most: these words are the address.
    assert_eq!(
        plain(r#"<pre><a href="https://x.y"> https://x.y</a></pre>"#),
        "https://x.y"
    );
    // Longer: they are never read back, and the address follows them.
    assert_eq!(
        plain(r#"<pre><a href="https://x.y">   https://x.y   </a></pre>"#),
        "https://x.y    (https://x.y)"
    );
}

#[test]
fn a_tag_with_no_name_opens_nothing() {
    // So the "</>" after it ends nothing either, and the hidden <div> stays open.
    assert_eq!(plain("< p><div hidden>a</>b"), "");
}

#[test]
fn a_byte_order_mark_before_the_html_is_not_text() {
    assert_eq!(plain("\u{FEFF}<p>Hello</p>"), "Hello");
}

#[test]
fn an_equals_sign_where_an_attribute_name_starts_is_stepped_past() {
    assert_eq!(
        plain(r#"<a ="x" href="https://x.y">link</a>"#),
        "link (https://x.y)"
    );
}

#[test]
fn an_image_with_no_alt_text_is_left_out() {
    assert_eq!(plain(r#"<p>a<img src="logo.png">b</p>"#), "ab");
}

#[test]
fn a_hidden_void_or_self_closed_element_hides_nothing_after_it() {
    assert_eq!(
        plain(r#"<p><input type="hidden" hidden>shown</p>"#),
        "shown"
    );
    assert_eq!(plain("<div hidden/>shown"), "shown");
}

#[test]
fn header_cells_outside_a_table_are_parted_by_a_space() {
    assert_eq!(plain("<tr><th>a</th><th>b</th></tr>"), "a b");
}

#[test]
fn cells_outside_a_row_are_not_parted() {
    assert_eq!(plain("<td>a</td><td>b</td>"), "ab");
}

#[test]
fn at_most_one_blank_line_is_kept_in_a_row() {
    assert_eq!(plain("a<br><br><br><br>b"), "a\n\nb");
    assert_eq!(plain("<pre>a\n\n\n\nb</pre>"), "a\n\nb");
}

// ---------------------------------------------------------------------------
// Text as JavaScript measures it: UTF-16 lengths, JavaScript's whitespace, `\p{L}\p{N}`.
// ---------------------------------------------------------------------------

#[test]
fn a_label_ending_in_a_devanagari_vowel_sign_takes_no_colon() {
    // Hindi's "Severity" and "Current State" end in a vowel sign: a mark, which
    // `\p{L}\p{N}` leaves out though Rust's `is_alphanumeric` counts it.
    let html = concat!(
        r#"<p class="st-DetailCard-label">गंभीरता</p><div>गंभीर</div>"#,
        r#"<p class="st-DetailCard-label">स्थिति</p><div>जाँच</div>"#,
    );
    assert_eq!(plain(html), "गंभीरता गंभीर\nस्थिति जाँच");
}

#[test]
fn a_label_ending_in_a_character_past_u_ffff_takes_no_colon() {
    assert_eq!(
        plain(r#"<p class="st-DetailCard-label">Status 🚀</p><div>up</div>"#),
        "Status 🚀 up"
    );
}

#[test]
fn a_text_is_measured_in_utf16_units() {
    // 30 characters, 60 UTF-16 units: past 59, so cut.
    let html = format!("<p>{}</p>", "😀".repeat(30));
    assert_eq!(
        EmailPlainText::from_html(&html, Some(59)),
        format!("{}\n\n{EMAIL_TRUNCATED_TEXT_NOTE}", "😀".repeat(5))
    );
}

#[test]
fn a_cut_through_a_character_past_u_ffff_keeps_a_replacement_character() {
    // Node keeps the first half of the character the cut goes through; it goes out as U+FFFD.
    let html = format!("<p>{}</p>", "😀".repeat(40));
    assert_eq!(
        EmailPlainText::from_html(&html, Some(60)),
        format!("{}\u{FFFD}\n\n{EMAIL_TRUNCATED_TEXT_NOTE}", "😀".repeat(5))
    );
}

#[test]
fn a_text_is_cut_at_its_last_line_break_in_the_second_half_of_the_room() {
    let html = format!("<p>{}</p><p>{}</p>", "a".repeat(20), "b".repeat(60));
    assert_eq!(
        EmailPlainText::from_html(&html, Some(80)),
        format!("{}\n\n{EMAIL_TRUNCATED_TEXT_NOTE}", "a".repeat(20))
    );
}

#[test]
fn a_line_break_right_where_the_room_ends_is_where_the_text_is_cut() {
    // The room beside the note is 31 units; the second line break is the 32nd character.
    let html = format!(
        "{}<br>{}<br>{}",
        "a".repeat(20),
        "b".repeat(10),
        "c".repeat(60)
    );
    assert_eq!(
        EmailPlainText::from_html(&html, Some(80)),
        format!(
            "{}\n{}\n\n{EMAIL_TRUNCATED_TEXT_NOTE}",
            "a".repeat(20),
            "b".repeat(10)
        )
    );
}

#[test]
fn a_text_with_no_line_break_in_the_second_half_is_cut_where_the_room_ends() {
    let html = format!("<p>{}</p><p>{}</p>", "a".repeat(5), "b".repeat(80));
    assert_eq!(
        EmailPlainText::from_html(&html, Some(80)),
        format!(
            "{}\n\n{}\n\n{EMAIL_TRUNCATED_TEXT_NOTE}",
            "a".repeat(5),
            "b".repeat(24)
        )
    );
}

#[test]
fn a_carriage_return_ending_a_preformatted_line_is_kept() {
    assert_eq!(plain("<pre>a\r\nb</pre>"), "a\r\nb");
}

#[test]
fn a_next_line_character_is_no_whitespace_to_trim() {
    // JavaScript's trim() keeps U+0085, which Rust's trim() takes away.
    assert_eq!(plain("<p>\u{85}x</p>"), "\u{85}x");
}

// ---------------------------------------------------------------------------
// Character references: Node's `decodeCharacterReferences`.
// ---------------------------------------------------------------------------

#[test]
fn references_are_decoded_once() {
    assert_eq!(decode_character_references("&amp;lt;b&gt;"), "&lt;b>");
}

#[test]
fn named_references_are_read_in_any_letter_case() {
    assert_eq!(
        decode_character_references("&AMP; &Amp; &hellip;"),
        "& & \u{2026}"
    );
}

#[test]
fn numeric_references_are_read_in_decimal_and_hex() {
    assert_eq!(
        decode_character_references("&#65;&#x42;&#X43;&#x1F600;"),
        "ABC😀"
    );
}

#[test]
fn what_is_no_reference_stays_as_written() {
    for text in [
        "&#x; &#; &#12a; &#xG1;",
        "&#0; &#x110000; &#9999999999; &#xFFFFFFFFF;",
        "&unknown; &hellipsisxyz; &amp &;",
    ] {
        assert_eq!(decode_character_references(text), text);
    }
}

#[test]
fn a_surrogate_pair_written_as_two_references_is_one_character() {
    assert_eq!(decode_character_references("&#xD83D;&#xDE00;"), "😀");
    assert_eq!(decode_character_references("&#55357;&#56832;!"), "😀!");
}

#[test]
fn a_lone_half_of_a_surrogate_pair_is_a_replacement_character() {
    // Node's String.fromCodePoint makes the half; it goes out on the wire as U+FFFD.
    assert_eq!(decode_character_references("&#xD800;x"), "\u{FFFD}x");
    assert_eq!(decode_character_references("&#xDE00;"), "\u{FFFD}");
    assert_eq!(decode_character_references("&#xD83D;&amp;"), "\u{FFFD}&");
}
