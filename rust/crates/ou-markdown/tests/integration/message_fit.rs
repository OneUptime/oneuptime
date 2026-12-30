//! Fitting texts to what a channel takes, as Node's `Utils/MessageFit.ts`
//! and `PushNotificationService.fitMessage` do. The expected texts are what
//! the Node functions return for the same input.

use ou_markdown::{
    fit_push_texts, fit_text_to_length, fit_texts_to_budget, TRUNCATED_NAME_NOTE,
    TRUNCATED_TEXT_NOTE,
};

fn json_utf8_bytes(text: &str) -> usize {
    serde_json::to_string(text).map_or(0, |encoded| encoded.len())
}

#[test]
fn text_within_the_length_is_returned_as_it_is() {
    assert_eq!(fit_text_to_length("hello", 5, TRUNCATED_TEXT_NOTE), "hello");
}

#[test]
fn cut_text_ends_with_the_note() {
    assert_eq!(
        fit_text_to_length("hello world, this is long", 15, TRUNCATED_NAME_NOTE),
        "hello world, t…"
    );
}

#[test]
fn note_longer_than_the_length_is_left_out() {
    assert_eq!(fit_text_to_length("abcdefghij", 3, "…!!!"), "abc");
}

#[test]
fn text_still_over_the_budget_after_a_cut_is_cut_again() {
    // Quotes take two bytes each in JSON: cut in proportion to its length,
    // the text is still over the budget, and is cut shorter.
    let text = format!("{}{}", "\"".repeat(200), "a".repeat(800));
    let fitted = fit_texts_to_budget(
        &[text],
        600,
        |t, _| json_utf8_bytes(t),
        |_| TRUNCATED_NAME_NOTE,
    );
    assert_eq!(
        fitted,
        vec![format!("{}{}…", "\"".repeat(200), "a".repeat(170))]
    );
    assert_eq!(json_utf8_bytes(&fitted[0]), 575);
}

#[test]
fn push_body_ends_with_the_note_and_title_with_an_ellipsis() {
    let fitted = fit_push_texts(&["T".repeat(2_000), "b".repeat(5_000)], 3_072);
    assert_eq!(
        fitted,
        vec![
            format!("{}…", "T".repeat(1_380)),
            format!("{}{TRUNCATED_TEXT_NOTE}", "b".repeat(1_334)),
        ]
    );
}

#[test]
fn push_title_is_cut_even_when_it_reads_as_an_address() {
    // Node never leaves the title or the body out of the texts it cuts: only
    // an address in the notification's data is kept whole.
    let fitted = fit_push_texts(
        &[format!("/{}", "t".repeat(3_000)), "body".to_owned()],
        1_000,
    );
    assert_eq!(
        fitted,
        vec![format!("/{}…", "t".repeat(891)), "body".to_owned()]
    );
}

#[test]
fn push_data_address_is_kept_and_data_text_ends_with_an_ellipsis() {
    let address = format!("https://x.test/{}", "p".repeat(100));
    let fitted = fit_push_texts(
        &[
            "Title".to_owned(),
            "b".repeat(3_000),
            address.clone(),
            "d".repeat(3_000),
        ],
        3_072,
    );
    assert_eq!(
        fitted,
        vec![
            "Title".to_owned(),
            format!("{}{TRUNCATED_TEXT_NOTE}", "b".repeat(1_278)),
            address,
            format!("{}…", "d".repeat(1_324)),
        ]
    );
}
