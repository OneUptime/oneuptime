//! Microsoft Teams Markdown texts and adaptive cards held to what Teams
//! takes, as Node's `MicrosoftTeamsMessageSize.fitMarkdownText` and
//! `fitAdaptiveCard` (Server/Utils/Workspace/MicrosoftTeams) hold them. The
//! expected values are what the Node methods return for the same input.

use ou_markdown::{
    MicrosoftTeamsMessageSize, MICROSOFT_TEAMS_MARKDOWN_TEXT_BUDGET_IN_BYTES,
    MICROSOFT_TEAMS_TRUNCATED_TEXT_NOTE,
};
use serde_json::{json, Value};

fn json_size(text: &str) -> usize {
    MicrosoftTeamsMessageSize::get_size_in_bytes(&serde_json::to_string(text).unwrap_or_default())
}

#[test]
fn markdown_text_that_fits_is_returned_as_it_is() {
    let fitted = MicrosoftTeamsMessageSize::fit_markdown_text(
        "short",
        json_size,
        MICROSOFT_TEAMS_MARKDOWN_TEXT_BUDGET_IN_BYTES,
    );
    assert_eq!(fitted, "short");
}

#[test]
fn markdown_text_still_over_the_budget_after_a_cut_is_cut_again() {
    // Quotes take twice their length in JSON: cut in proportion, the text is
    // still over the budget, and is measured and cut again.
    let text = format!("{}{}", "\"".repeat(20_000), "a".repeat(20_000));
    let mut measured = 0;
    let fitted = MicrosoftTeamsMessageSize::fit_markdown_text(
        &text,
        |candidate| {
            measured += 1;
            json_size(candidate)
        },
        MICROSOFT_TEAMS_MARKDOWN_TEXT_BUDGET_IN_BYTES,
    );
    assert_eq!(
        fitted,
        format!(
            "{}{}{MICROSOFT_TEAMS_TRUNCATED_TEXT_NOTE}",
            "\"".repeat(20_000),
            "a".repeat(279)
        )
    );
    assert_eq!(measured, 3);
    assert_eq!(json_size(&fitted), 80_668);
}

#[test]
fn card_that_fits_is_returned_as_it_is() {
    let card = json!({ "type": "AdaptiveCard", "body": [{ "type": "TextBlock", "text": "hi" }] });
    assert_eq!(
        MicrosoftTeamsMessageSize::fit_adaptive_card(&card, 1_000),
        card
    );
}

#[test]
fn card_with_no_text_block_is_returned_as_it_is() {
    let card = json!({
        "type": "AdaptiveCard",
        "body": [{ "type": "FactSet", "facts": [{ "title": "a", "value": "v".repeat(5_000) }] }]
    });
    assert_eq!(
        MicrosoftTeamsMessageSize::fit_adaptive_card(&card, 1_000),
        card
    );
}

#[test]
fn card_long_text_block_is_cut_and_the_other_blocks_kept() {
    let card = json!({
        "type": "AdaptiveCard",
        "body": [
            { "type": "TextBlock", "text": "Title" },
            { "type": "TextBlock", "text": "x".repeat(30_000) }
        ]
    });
    let fitted = MicrosoftTeamsMessageSize::fit_adaptive_card(&card, 20 * 1_024);
    assert_eq!(
        fitted,
        json!({
            "type": "AdaptiveCard",
            "body": [
                { "type": "TextBlock", "text": "Title" },
                {
                    "type": "TextBlock",
                    "text": format!("{}{MICROSOFT_TEAMS_TRUNCATED_TEXT_NOTE}", "x".repeat(9_067))
                }
            ]
        })
    );
}

#[test]
fn card_text_block_shorter_than_its_cut_stays_whole() {
    // A budget no card fits: every attempt cuts the long block shorter, while
    // the 40-character one would only grow with the note and is kept.
    let image: Value = json!({
        "type": "Image",
        "url": format!("data:image/png;base64,{}", "A".repeat(1_000))
    });
    let card = json!({
        "type": "AdaptiveCard",
        "body": [
            { "type": "TextBlock", "text": "y".repeat(40) },
            { "type": "TextBlock", "text": "x".repeat(30_000) },
            image
        ]
    });
    let fitted = MicrosoftTeamsMessageSize::fit_adaptive_card(&card, 300);
    assert_eq!(
        fitted,
        json!({
            "type": "AdaptiveCard",
            "body": [
                { "type": "TextBlock", "text": "y".repeat(40) },
                { "type": "TextBlock", "text": format!("x{MICROSOFT_TEAMS_TRUNCATED_TEXT_NOTE}") },
                image
            ]
        })
    );
}
