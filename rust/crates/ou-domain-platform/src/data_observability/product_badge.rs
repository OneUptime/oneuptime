//! A data product's badge, "data as of ...", for a BI dashboard or a wiki (Node's
//! `DataProductBadge.ts`, at `9d77202ce4e`).
//!
//! The people looking at a dashboard want to know whether its numbers are today's without asking
//! anyone. The badge says what the data is as of - the oldest last change among the product's
//! tables - in UTC, green while the product is on time and amber, with "late", once it is not:
//! the word as well as the colour, for a reader who cannot tell them apart. It is hand-built SVG,
//! so every value in it is escaped.

use chrono::{DateTime, Utc};
use ou_sandbox::js::value::number_to_js_string;

const LABEL: &str = "data as of";
const FONT_WIDTH: f64 = 6.6;
const PADDING: f64 = 12.0;

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// What the badge says: "Nov 3, 07:12 UTC", with "late" once the product is.
fn badge_text(is_late: bool, data_as_of: Option<DateTime<Utc>>) -> String {
    match data_as_of {
        None => "unknown".to_string(),
        Some(at) => {
            let as_of = at.format("%b %-d, %H:%M UTC");
            if is_late {
                format!("{as_of} - late")
            } else {
                as_of.to_string()
            }
        }
    }
}

fn text_width(text: &str) -> f64 {
    (text.chars().count() as f64 * FONT_WIDTH + PADDING).round()
}

/// The badge of a product of `status` whose data is as of `data_as_of`, as SVG
/// (`renderDataProductBadge`).
pub fn render_data_product_badge(
    status: Option<&str>,
    data_as_of: Option<DateTime<Utc>>,
) -> String {
    let color = match status {
        Some("On Time") => "#16a34a",
        Some("Late") => "#d97706",
        _ => "#6b7280",
    };
    let value = badge_text(status == Some("Late"), data_as_of);
    let label_width = text_width(LABEL);
    let value_width = text_width(&value);
    let width = number_to_js_string(label_width + value_width);
    let label_middle = number_to_js_string(label_width / 2.0);
    let value_middle = number_to_js_string(label_width + value_width / 2.0);
    let label_width = number_to_js_string(label_width);
    let value_width = number_to_js_string(value_width);
    let label = escaped(LABEL);
    let text = escaped(&value);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="20" role="img" aria-label="{label}: {text}">
  <title>{label}: {text}</title>
  <linearGradient id="b" x2="0" y2="100%">
    <stop offset="0" stop-color="#bbb" stop-opacity=".1"/>
    <stop offset="1" stop-opacity=".1"/>
  </linearGradient>
  <mask id="a">
    <rect width="{width}" height="20" rx="3" fill="#fff"/>
  </mask>
  <g mask="url(#a)">
    <path fill="#555" d="M0 0h{label_width}v20H0z"/>
    <path fill="{color}" d="M{label_width} 0h{value_width}v20H{label_width}z"/>
    <path fill="url(#b)" d="M0 0h{width}v20H0z"/>
  </g>
  <g fill="#fff" text-anchor="middle" font-family="DejaVu Sans,Verdana,Geneva,sans-serif" font-size="11">
    <text x="{label_middle}" y="15" fill="#010101" fill-opacity=".3">{label}</text>
    <text x="{label_middle}" y="14">{label}</text>
    <text x="{value_middle}" y="15" fill="#010101" fill-opacity=".3">{text}</text>
    <text x="{value_middle}" y="14">{text}</text>
  </g>
</svg>"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_badge_says_the_day_and_whether_it_is_late() {
        let at = DateTime::from_timestamp(1_793_689_920, 0);
        assert_eq!(badge_text(false, at), "Nov 3, 07:12 UTC");
        assert_eq!(badge_text(true, at), "Nov 3, 07:12 UTC - late");
        let late = render_data_product_badge(Some("Late"), at);
        assert!(late.contains("aria-label=\"data as of: Nov 3, 07:12 UTC - late\""));
        assert!(late.contains("#d97706"));
        // 10 and 23 characters at 6.6 pixels, and the padding of each.
        assert!(late.contains("width=\"242\""), "{late}");
        assert!(late.contains("<text x=\"39\" y=\"14\">data as of</text>"));
        assert!(late.contains("<text x=\"160\" y=\"14\">"));
        let unknown = render_data_product_badge(None, None);
        assert!(unknown.contains("data as of: unknown"));
        assert!(unknown.contains("#6b7280"));
    }
}
