//! Microsoft Teams Adaptive Card v1.5 and incoming webhook `MessageCard`
//! builders: title, text, inline images and their limits, and actions.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_markdown::MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES;
use ou_notifications::teams::{
    build_adaptive_card_v15, build_incoming_webhook_message_card, TeamsCardButton,
};
use serde_json::{json, Value};

const BUDGET_40K: usize = MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES[0];
const BUDGET_0: usize = MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES[2];
const TINY_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn png_markdown(alt: &str) -> String {
    format!("![{alt}](data:image/png;base64,{TINY_PNG_B64})")
}

fn open_url(title: &str, url: &str) -> TeamsCardButton {
    TeamsCardButton {
        title: title.to_owned(),
        url: Some(url.to_owned()),
        data: None,
    }
}

fn text_block(text: &str) -> Value {
    json!({ "type": "TextBlock", "text": text, "wrap": true })
}

fn body(card: &Value) -> Vec<Value> {
    card["body"].as_array().cloned().unwrap_or_default()
}

#[test]
fn card_shows_a_bold_title_its_text_and_its_images() {
    let markdown = format!("Database is down\n\n{}", png_markdown("CPU graph"));
    let card = build_adaptive_card_v15("DB Alert", &markdown, &[], BUDGET_40K, true);
    assert_eq!(card["type"], json!("AdaptiveCard"));
    assert_eq!(card["version"], json!("1.5"));
    assert_eq!(
        body(&card),
        vec![
            json!({ "type": "TextBlock", "text": "DB Alert", "weight": "Bolder", "size": "Medium", "wrap": true }),
            text_block("Database is down"),
            json!({
                "type": "Image",
                "url": format!("data:image/png;base64,{TINY_PNG_B64}"),
                "altText": "CPU graph",
                "msTeams": { "allowExpand": true }
            }),
        ]
    );
    assert!(card.get("actions").is_none());
}

#[test]
fn card_without_title_or_text_has_an_empty_body() {
    let card = build_adaptive_card_v15("  ", "", &[], BUDGET_40K, true);
    assert_eq!(body(&card), Vec::<Value>::new());
    let card = build_adaptive_card_v15("", "  \n ", &[], BUDGET_40K, false);
    assert_eq!(body(&card), Vec::<Value>::new());
}

#[test]
fn image_without_alt_text_is_described_as_image() {
    let card = build_adaptive_card_v15("", &png_markdown(""), &[], BUDGET_40K, true);
    assert_eq!(body(&card)[0]["altText"], json!("Image"));
}

#[test]
fn image_teams_cannot_show_is_its_alt_text() {
    let webp = STANDARD.encode(b"RIFF\x1a\x00\x00\x00WEBPVP8L\x00\x00");
    let standalone = format!("![wave](data:image/webp;base64,{webp})");
    let card = build_adaptive_card_v15("", &standalone, &[], BUDGET_40K, true);
    assert_eq!(body(&card), vec![text_block("wave")]);

    // An image within a line leaves its alt text in that line: nothing more is added.
    let inline = format!("Latency ![spike](data:image/webp;base64,{webp}) at noon");
    let card = build_adaptive_card_v15("", &inline, &[], BUDGET_40K, true);
    assert_eq!(body(&card), vec![text_block("Latency spike at noon")]);
}

#[test]
fn card_shows_at_most_ten_images() {
    let markdown: Vec<String> = (0..11)
        .map(|i| png_markdown(&format!("shot {i}")))
        .collect();
    let card = build_adaptive_card_v15("", &markdown.join("\n\n"), &[], BUDGET_40K, true);
    let elements = body(&card);
    assert_eq!(elements.len(), 11);
    assert!(elements[..10].iter().all(|e| e["type"] == "Image"));
    assert_eq!(elements[10], text_block("shot 10"));
}

#[test]
fn card_without_images_shows_their_alt_text() {
    let markdown = format!("Database is down\n\n{}", png_markdown("CPU graph"));
    let card = build_adaptive_card_v15("", &markdown, &[], BUDGET_40K, false);
    assert_eq!(
        body(&card),
        vec![text_block("Database is down\n\nCPU graph")]
    );
}

#[test]
fn a_link_that_names_its_address_is_a_link() {
    let named = "Follow [the runbook][1].\n\n[1]: https://example.com/runbook";
    let linked = "Follow [the runbook](https://example.com/runbook).";
    // The picture parts the link from the line with its address.
    let markdown = format!("Down\n\n{}\n\n{named}", png_markdown("CPU graph"));
    let card = build_adaptive_card_v15("", &markdown, &[], BUDGET_40K, true);
    let shown = body(&card);
    assert_eq!(shown.len(), 3, "{card}");
    assert_eq!(shown[2], text_block(linked));

    let card = build_incoming_webhook_message_card("DB Alert", named);
    assert_eq!(card["sections"][0]["text"], json!("Follow the runbook."));
    assert_eq!(
        card["potentialAction"],
        json!([{
            "@type": "OpenUri",
            "name": "the runbook",
            "targets": [{ "os": "default", "uri": "https://example.com/runbook" }]
        }])
    );
}

#[test]
fn buttons_open_a_url_or_submit_their_data() {
    let buttons = [
        open_url("View", "https://oneuptime.local/incidents/1"),
        TeamsCardButton {
            title: "Acknowledge".to_owned(),
            url: None,
            data: Some(json!({ "action": "ack", "incidentId": "1" })),
        },
        TeamsCardButton {
            title: "Refresh".to_owned(),
            url: None,
            data: None,
        },
    ];
    let card = build_adaptive_card_v15("Alert", "Body", &buttons, BUDGET_40K, true);
    assert_eq!(
        card["actions"],
        json!([
            { "type": "Action.OpenUrl", "title": "View", "url": "https://oneuptime.local/incidents/1" },
            { "type": "Action.Submit", "title": "Acknowledge", "data": { "action": "ack", "incidentId": "1" } },
            { "type": "Action.Submit", "title": "Refresh", "data": null }
        ])
    );
    let smallest = build_adaptive_card_v15("Alert", "Body", &buttons, BUDGET_0, true);
    assert!(smallest.get("actions").is_none());
}

#[test]
fn incoming_webhook_card_carries_the_text_without_its_images() {
    let markdown = format!("Database is down {}", png_markdown("CPU graph"));
    assert_eq!(
        build_incoming_webhook_message_card("DB Alert", &markdown),
        json!({
            "@type": "MessageCard",
            "@context": "https://schema.org/extensions",
            "summary": "DB Alert",
            "title": "DB Alert",
            "sections": [{
                "markdown": true,
                "text": "Database is down CPU graph"
            }]
        })
    );
}
