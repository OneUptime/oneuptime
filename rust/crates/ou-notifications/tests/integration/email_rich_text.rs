//! A table, lists and code somebody wrote in Markdown, as a mail client shows them in an email:
//! in a light and a dark window, in one read from the left and one read from the right.

use ou_markdown::render_email_markdown;
use ou_notifications::email_templates::{render_email, EmailEnvelope, EmailRenderSettings};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DESCRIPTION: &str = "| Region | Status |\n| --- | --- |\n| EU | `down` |\n| US | up |\n\n\
    - Impact\n  - EU customers cannot pay\n\n\
    3. Roll back `checkout@4.2.1`\n4. Purge the CDN\n\n\
    * [x] Page the on-call\n* [ ] Write the postmortem";

/// The colour `styles` give `property`, the first of them that does: red, green and blue.
pub(crate) fn color(styles: &str, property: &str) -> Option<[f64; 3]> {
    let value = styles.split(';').find_map(|style| {
        let (name, value) = style.split_once(':')?;
        (name.trim() == property).then_some(value.trim())
    })?;
    let color = u32::from_str_radix(value.strip_prefix('#')?.get(..6)?, 16).ok()?;
    Some([16, 8, 0].map(|shift| f64::from((color >> shift) & 0xff) / 255.0))
}

/// How well text of one colour reads on the other (the contrast ratio of the Web Content
/// Accessibility Guidelines, which ask for 4.5): 1 when they are the same colour.
pub(crate) fn contrast(one: [f64; 3], other: [f64; 3]) -> f64 {
    let luminance = |color: [f64; 3]| {
        let [red, green, blue] = color.map(|part| {
            if part <= 0.04045 {
                part / 12.92
            } else {
                ((part + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * red + 0.7152 * green + 0.0722 * blue
    };
    let (one, other) = (luminance(one), luminance(other));
    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

#[test]
fn rich_text_reads_in_a_light_and_a_dark_window_from_either_side() -> TestResult {
    let html = render_email_markdown(DESCRIPTION);
    for language in ["en", "ar"] {
        let envelope: EmailEnvelope = serde_json::from_value(json!({
            "subject": "Checkout is down",
            "templateType": "IncidentOwnerAdded.hbs",
            "language": language,
            "vars": {
                "incidentTitle": "Checkout is down",
                "incidentDescription": html,
                "incidentViewLink": "https://oneuptime.example.com/incidents/1",
            },
        }))?;
        let body = render_email(&envelope, &EmailRenderSettings::default(), true)?.body;
        assert_eq!(body.contains(r#" dir="rtl""#), language == "ar");
        assert!(
            body.contains(&html),
            "{language}: every tag keeps its styles"
        );

        let (_, dark) = body
            .split_once("@media (prefers-color-scheme: dark) {")
            .ok_or("no dark rules")?;
        // What the dark rules say of a selector, which goes over a tag's own style.
        let in_the_dark = |selector: &str| -> String {
            dark.lines()
                .take_while(|line| line.trim() != "}")
                .filter_map(|rule| rule.split_once('{'))
                .filter(|(selectors, _)| selectors.split(',').any(|one| one.trim() == selector))
                .map(|(_, styles)| styles.trim().trim_end_matches('}'))
                .collect()
        };
        let dark_card = color(&in_the_dark(".st-DetailCard"), "background-color").ok_or("card")?;

        for tag in ["th", "td", "code"] {
            let (own, _) = html
                .split_once(&format!(r#"<{tag} style=""#))
                .and_then(|(_, rest)| rest.split_once('"'))
                .ok_or(tag)?;
            let over = in_the_dark(&format!(".st-Rich {tag}"));
            for (window, card, styles) in [
                ("light", [1.0; 3], own.to_string()),
                ("dark", dark_card, format!("{over};{own}")),
            ] {
                let text = color(&styles, "color").ok_or(tag)?;
                let behind = color(&styles, "background-color").unwrap_or(card);
                let contrast = contrast(text, behind);
                assert!(
                    contrast >= 4.5,
                    "{language}: {tag} in a {window} window has a contrast of {contrast:.1}"
                );
            }
        }
    }
    Ok(())
}
