//! The uptime report and the cloud cost report in a light and a dark window: whatever is written
//! in them can be read on what is behind it (#12474). Both draw cards and a table with colours of
//! their own, and the table's rows stayed white behind the dark window's light text.

use super::email_rich_text::{color, contrast};
use ou_notifications::email_templates::{render_email, EmailEnvelope, EmailRenderSettings};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Tags that hold nothing, and have no end.
const VOID_TAGS: [&str; 5] = ["br", "hr", "img", "link", "meta"];

/// The page behind an email's card, which both windows' styles name.
const WHITE: [f64; 3] = [1.0; 3];

/// A tag around a text: its name, its classes and its own styles.
struct Tag<'a> {
    name: &'a str,
    classes: Vec<&'a str>,
    styles: &'a str,
}

impl<'a> Tag<'a> {
    /// The tag written as `written`, between its angle brackets.
    fn read(written: &'a str) -> Self {
        let attribute = |name: &str| {
            written
                .split_once(&format!(r#" {name}=""#))
                .and_then(|(_, rest)| rest.split_once('"'))
                .map_or("", |(value, _)| value)
        };
        Self {
            name: written.split([' ', '\n', '/']).next().unwrap_or_default(),
            classes: attribute("class").split_whitespace().collect(),
            styles: attribute("style"),
        }
    }

    /// Whether it is what one part of a selector asks for: `tr`, `.st-Stat`, `tr.st-ReportGroup`.
    fn is(&self, part: &str) -> bool {
        let mut names = part.split('.');
        let tag = names.next().unwrap_or_default();
        (tag.is_empty() || tag == self.name) && names.all(|class| self.classes.contains(&class))
    }
}

/// How much `selector` weighs where it means the innermost of `tags`: how many classes and how
/// many tag names it has. `None` where it means another, or asks for what this test cannot tell.
fn weight(selector: &str, tags: &[Tag]) -> Option<(usize, usize)> {
    if selector.contains([':', '[', '*', '>']) {
        return None;
    }
    let mut parts = selector.split_whitespace().rev();
    let (own, around) = tags.split_last()?;
    if !own.is(parts.next()?) {
        return None;
    }
    let mut around = around.iter().rev();
    for part in parts {
        around.find(|tag| tag.is(part))?;
    }
    let classes = selector.matches('.').count();
    let names = selector
        .split_whitespace()
        .filter(|part| !part.starts_with('.'));
    Some((classes, names.count()))
}

/// The colour that the innermost of `tags` with one has for `property`: what the dark window's
/// `rules` say goes over a tag's own style.
fn shown(tags: &[Tag], rules: &[(&str, &str)], property: &str) -> Option<[f64; 3]> {
    (1..=tags.len()).rev().find_map(|depth| {
        let around = tags.get(..depth)?;
        let mut over = None;
        for (selectors, styles) in rules {
            let says = color(styles, property);
            let is_clear = styles.contains(&format!("{property}: transparent"));
            if says.is_none() && !is_clear {
                continue;
            }
            let heaviest = selectors
                .split(',')
                .filter_map(|selector| weight(selector.trim(), around))
                .max();
            // Of two that weigh the same, the later one counts.
            if heaviest.is_some() && heaviest >= over.map(|(before, _)| before) {
                over = heaviest.map(|heaviest| (heaviest, says));
            }
        }
        match over {
            Some((_, says)) => says,
            None => color(around.last()?.styles, property),
        }
    })
}

/// Every text of `html` that cannot be read on what is behind it, with its contrast.
fn unreadable(html: &str, rules: &[(&str, &str)]) -> Vec<String> {
    let mut found = Vec::new();
    let mut tags: Vec<Tag> = Vec::new();
    let mut rest = html;
    while let Some((text, after)) = rest.split_once('<') {
        // A dot or a space between two words is no text.
        let words = text
            .split(['&', ';'])
            .filter(|part| !matches!(*part, "nbsp" | "zwnj" | "middot" | "copy" | "ndash"));
        let is_text = words.flat_map(str::chars).any(char::is_alphanumeric);
        let is_hidden = tags.iter().any(|tag| tag.styles.contains("display: none"));
        if is_text && !is_hidden {
            let ink = shown(&tags, rules, "color").unwrap_or([0.0; 3]);
            let behind = shown(&tags, rules, "background-color").unwrap_or(WHITE);
            let contrast = contrast(ink, behind);
            if contrast < 4.5 {
                found.push(format!("{}: {contrast:.1}", text.trim()));
            }
        }
        if let Some(comment) = after.strip_prefix("!--") {
            rest = comment.split_once("-->").map_or("", |(_, after)| after);
            continue;
        }
        let (written, after) = after.split_once('>').unwrap_or((after, ""));
        rest = after;
        if let Some(name) = written.strip_prefix('/') {
            if let Some(at) = tags.iter().rposition(|tag| tag.name == name.trim()) {
                tags.truncate(at);
            }
        } else {
            let tag = Tag::read(written);
            if !VOID_TAGS.contains(&tag.name) {
                tags.push(tag);
            }
        }
    }
    found
}

/// A group, a resource in it and one nothing was measured for.
fn uptime_report() -> Value {
    let row = |name: &str, more: Value| {
        let mut row = json!({
            "isGroup": false, "name": name, "indentInPixels": 16,
            "uptimePercentAsString": "99.85%", "downtimeInHoursAndMinutes": "1 hour, 4 minutes",
            "totalIncidentCount": 2, "totalResources": 3,
        });
        if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
            row.extend(more.clone());
        }
        row
    };
    json!({
        "statusPageName": "Acme Cloud",
        "statusPageUrl": "https://status.example.com",
        "hasResources": "true",
        "hasUptime": "true",
        "manageSubscriptionUrl": "https://status.example.com/update-subscription/1",
        "unsubscribeUrl": "https://status.example.com/unsubscribe/1",
        "report": {
            "reportPeriodName": "November 2026",
            "averageUptimePercent": "99.95%",
            "reportStartDate": "Nov 1, 2026",
            "reportEndDate": "Nov 30, 2026",
            "reportTimezone": "Europe/Berlin",
            "totalDowntimeInHoursAndMinutes": "1 hour, 4 minutes",
            "totalIncidents": 2,
            "totalResources": 3,
            "hasGroups": true,
            "rows": [
                row("Platform", json!({ "isGroup": true })),
                row("API", json!({})),
                row("Search", json!({ "notMonitoredText": "Not monitored yet" })),
            ],
        },
    })
}

/// Its total that rose, fell or stayed, and rows that did.
fn cost_report(change_tone: &str) -> Value {
    json!({
        "costsUrl": "https://oneuptime.example.com/costs",
        "report": {
            "title": "Cloud costs", "lead": "What the clouds cost in November 2026.",
            "totalLabel": "Total", "total": "$12,400", "change": "+8% on October",
            "changeTone": change_tone, "previous": "October: $11,480",
            "hasStats": true,
            "stats": [{ "label": "Budget", "value": "82%", "hint": "of $15,000" }],
            "sections": [{
                "title": "What changed the most",
                "rows": [
                    { "name": "Compute", "value": "$8,000", "hint": "+$900", "isUp": true },
                    { "name": "Storage", "value": "$1,200", "hint": "-$300", "isDown": true },
                    { "name": "Network", "value": "$700", "hint": "as before" },
                ],
            }],
            "buttonText": "See costs", "notes": ["Two accounts are not included."],
            "why": "You get this because you own the report.",
        },
    })
}

#[test]
fn every_word_of_a_report_reads_in_a_light_and_a_dark_window() -> TestResult {
    for (template, vars) in [
        ("StatusPageSubscriberReport.hbs", uptime_report()),
        ("CloudCostReport.hbs", cost_report("up")),
        ("CloudCostReport.hbs", cost_report("down")),
        ("CloudCostReport.hbs", cost_report("same")),
    ] {
        let envelope: EmailEnvelope = serde_json::from_value(json!({
            "subject": "Report", "templateType": template, "vars": vars,
        }))?;
        let html = render_email(&envelope, &EmailRenderSettings::default(), true)?.body;
        let (_, body) = html.split_once("</head>").ok_or("no head")?;
        for words in ["1 hour, 4 minutes", "Not monitored yet"] {
            let is_uptime = template.starts_with("StatusPage");
            assert_eq!(body.contains(words), is_uptime, "{template}: {words}");
        }
        let (_, dark) = html
            .split_once("@media (prefers-color-scheme: dark) {")
            .ok_or("no dark rules")?;
        let dark: Vec<(&str, &str)> = dark
            .lines()
            .take_while(|line| line.trim() != "}")
            .filter_map(|rule| rule.trim().trim_end_matches('}').split_once('{'))
            .collect();
        assert!(dark.len() > 30, "{} dark rules", dark.len());

        assert_eq!(unreadable(body, &[]), Vec::<String>::new(), "{template}");
        assert_eq!(
            unreadable(body, &dark),
            Vec::<String>::new(),
            "{template} in a dark window"
        );
    }
    Ok(())
}
