//! Microsoft Teams text replies held to what Teams takes, as Node's
//! `MicrosoftTeamsMessageSize.fitTextToBudget`
//! (Server/Utils/Workspace/MicrosoftTeams) holds them. The expected values
//! are what the Node method returns for the same input.

use ou_markdown::MicrosoftTeamsMessageSize;

#[test]
fn text_reply_that_fits_is_returned_as_it_is() {
    assert_eq!(
        MicrosoftTeamsMessageSize::fit_text_to_budget("fits", 20, None),
        "fits"
    );
}

#[test]
fn text_reply_is_cut_at_the_last_line_break_that_fits() {
    let text = format!("line one\nline two\n{}", "x".repeat(100));
    assert_eq!(
        MicrosoftTeamsMessageSize::fit_text_to_budget(&text, 60, Some("…")),
        "line one\nline two…"
    );
}

#[test]
fn text_reply_is_cut_at_a_line_break_in_the_first_half_too() {
    // Node keeps the lines that fit wherever the last line break is: not
    // cutToLength's second-half rule.
    let text = format!("a\n{}", "b".repeat(1_000));
    assert_eq!(
        MicrosoftTeamsMessageSize::fit_text_to_budget(&text, 200, Some("!")),
        "a!"
    );
}

#[test]
fn text_reply_with_a_line_break_only_at_its_start_is_cut_mid_line() {
    let text = format!("\n{}", "b".repeat(1_000));
    assert_eq!(
        MicrosoftTeamsMessageSize::fit_text_to_budget(&text, 200, Some("!")),
        format!("\n{}!", "b".repeat(98))
    );
}

#[test]
fn text_reply_is_never_cut_inside_a_surrogate_pair() {
    let text = format!("{}😀b", "b".repeat(99));
    assert_eq!(
        MicrosoftTeamsMessageSize::fit_text_to_budget(&text, 200, Some("")),
        "b".repeat(99)
    );
}

#[test]
fn text_reply_note_that_does_not_fit_is_left_out() {
    assert_eq!(
        MicrosoftTeamsMessageSize::fit_text_to_budget(&"x".repeat(100), 20, None),
        "x".repeat(10)
    );
}
