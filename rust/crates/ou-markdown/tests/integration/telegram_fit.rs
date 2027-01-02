//! Telegram messages held to what Telegram takes, as Node's
//! `Utils/TelegramMessageFit.ts` holds them. The expected texts are what the
//! Node functions return for the same input.

use ou_markdown::{fit_telegram_html, fit_telegram_message, TRUNCATED_TEXT_NOTE};
use std::time::{Duration, Instant};

fn noted(kept: &str) -> String {
    format!("{kept}\n\n{TRUNCATED_TEXT_NOTE}")
}

#[test]
fn html_no_longer_than_the_limit_is_returned_as_it_is() {
    assert_eq!(fit_telegram_html("<b>hi</b>", 9), "<b>hi</b>");
}

#[test]
fn html_whose_text_fits_is_returned_as_it_is_whatever_its_tags() {
    let html = format!("{}hi{}", "<b>".repeat(1_500), "</b>".repeat(1_500));
    assert_eq!(fit_telegram_html(&html, 4_096), html);
}

#[test]
fn unclosed_tag_counts_as_the_text_it_is() {
    let html = format!("<b>{}<{}", "a".repeat(50), "z".repeat(100));
    assert_eq!(fit_telegram_html(&html, 60), noted("<b>aaaaaaaaaaa</b>"));
}

#[test]
fn closed_tags_are_not_closed_again_and_references_count_as_one() {
    let html = format!("<b>bold</b> &amp; <i>{}</i>", "x".repeat(100));
    assert_eq!(
        fit_telegram_html(&html, 60),
        noted("<b>bold</b> &amp; <i>xxxx</i>")
    );
}

#[test]
fn tag_names_are_matched_without_case() {
    let html = format!("<b>bold</b> <I>it</I> <a href='x'>{}</a>", "x".repeat(100));
    assert_eq!(
        fit_telegram_html(&html, 60),
        noted("<b>bold</b> <I>it</I> <a href='x'>xxx</a>")
    );
}

#[test]
fn a_closing_tag_closes_the_last_of_its_name_wherever_it_was_opened() {
    let html = format!("<b>1<i>2<b>3</i>4<u>5</b>6{}", "x".repeat(100));
    assert_eq!(
        fit_telegram_html(&html, 60),
        noted("<b>1<i>2<b>3</i>4<u>5</b>6xxxxx</u></b>")
    );
}

#[test]
fn a_message_with_many_tags_is_cut_in_time_in_line_with_its_length() {
    let tags = 40_000;
    let (opened, closed) = ("<b>".repeat(tags), "</b>".repeat(tags));
    let html = format!("{opened}{}{closed}", "x".repeat(5_000));
    let started = Instant::now();
    let fitted = fit_telegram_html(&html, 4_096);
    let took = started.elapsed();
    let kept = "x".repeat(4_096 - TRUNCATED_TEXT_NOTE.chars().count() - 2);
    assert!(fitted == noted(&format!("{opened}{kept}{closed}")));
    assert!(took < Duration::from_secs(5), "{took:?}");
}

#[test]
fn self_closing_and_stray_closing_tags_close_nothing() {
    assert_eq!(
        fit_telegram_html(&format!("<br/>{}", "a".repeat(100)), 60),
        noted("<br/>aaaaaaaaaaa")
    );
    assert_eq!(
        fit_telegram_html(&format!("</b>{}", "a".repeat(100)), 60),
        noted("</b>aaaaaaaaaaa")
    );
}

#[test]
fn ampersand_with_no_semicolon_is_one_character() {
    assert_eq!(
        fit_telegram_html(&format!("&{}", "a".repeat(100)), 60),
        noted("&aaaaaaaaaa")
    );
}

#[test]
fn reference_is_measured_in_utf16_units_not_bytes() {
    // 21 UTF-16 units from "&" to ";" (Node: referenceEnd - index <= 32): one
    // character, though its 41 bytes are more than 32.
    let html = format!("&{};{}", "é".repeat(20), "x".repeat(100));
    assert_eq!(
        fit_telegram_html(&html, 60),
        noted(&format!("&{};xxxxxxxxxx", "é".repeat(20)))
    );
}

#[test]
fn semicolon_more_than_32_units_away_ends_no_reference() {
    // 33 units from "&" to ";": the "&" is a character on its own.
    let html = format!("&{};{}", "😀".repeat(16), "x".repeat(100));
    assert_eq!(fit_telegram_html(&html, 60), noted("&😀😀😀😀😀"));
    // 32 units: still one reference.
    let html = format!("&{}a;{}", "😀".repeat(15), "x".repeat(100));
    assert_eq!(
        fit_telegram_html(&html, 60),
        noted(&format!("&{}a;xxxxxxxxxx", "😀".repeat(15)))
    );
}

#[test]
fn short_message_keeps_its_parse_mode() {
    let fitted = fit_telegram_message("hi", Some("MarkdownV2"));
    assert_eq!(fitted.text, "hi");
    assert_eq!(fitted.parse_mode.as_deref(), Some("MarkdownV2"));
}
