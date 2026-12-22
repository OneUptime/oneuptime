//! A cost report as an email (`CloudCostReportSender.getEmail`): the
//! `CloudCostReport` template's variables, written in the reader's words,
//! with the figures attached as a CSV.

use super::content::ReportContent;
use super::words::{ReportText, Tone, REPORT_CSV_ATTACHED};
use base64::Engine as _;
use ou_i18n::ServerTranslator;
use ou_notifications::email::EmailFileAttachment;
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{json, Map, Value};

/// The template a report is written in.
pub const REPORT_TEMPLATE: &str = "CloudCostReport.hbs";

/// A report as an email: its envelope and its attachments.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportEmail {
    /// What it says.
    pub envelope: EmailEnvelope,
    /// The CSV of its figures, when it has figures.
    pub attachments: Vec<EmailFileAttachment>,
}

fn tone_text(tone: Tone) -> &'static str {
    match tone {
        Tone::Up => "up",
        Tone::Down => "down",
        Tone::Flat => "flat",
    }
}

/// The email of a report written in `text` (`getEmail`), saying `why` the
/// reader gets it.
pub fn report_email(
    content: &ReportContent,
    text: &ReportText,
    translator: &ServerTranslator,
    why: &str,
) -> ReportEmail {
    let attachments: Vec<EmailFileAttachment> = if content.csv.is_empty() {
        Vec::new()
    } else {
        vec![EmailFileAttachment {
            file_name: content.csv_file_name.clone(),
            mime_type: "text/csv".to_string(),
            base64: base64::engine::general_purpose::STANDARD.encode(content.csv.as_bytes()),
        }]
    };
    let mut notes: Vec<Value> = text.notes.iter().map(|note| json!(note)).collect();
    if !attachments.is_empty() {
        notes.push(json!(translator.translate_text(REPORT_CSV_ATTACHED)));
    }
    let report = json!({
        "title": text.title,
        "lead": text.lead,
        "totalLabel": text.total_label,
        "total": text.total,
        "change": text.change.clone().unwrap_or_default(),
        "changeTone": tone_text(text.change_tone),
        "previous": text.previous,
        "stats": text.stats.iter().map(|stat| json!({
            "label": stat.label,
            "value": stat.value,
            "hint": stat.hint.clone().unwrap_or_default(),
        })).collect::<Vec<Value>>(),
        "hasStats": !text.stats.is_empty(),
        "sections": text.sections.iter().map(|section| json!({
            "title": section.title,
            "rows": section.rows.iter().map(|row| json!({
                "name": row.name,
                "value": row.value,
                "hint": row.hint.clone().unwrap_or_default(),
                "isUp": row.tone == Some(Tone::Up),
                "isDown": row.tone == Some(Tone::Down),
            })).collect::<Vec<Value>>(),
        })).collect::<Vec<Value>>(),
        "notes": notes,
        "buttonText": text.button_text,
        "why": why,
    });
    let mut vars = Map::new();
    vars.insert("report".to_string(), report);
    vars.insert("costsUrl".to_string(), json!(text.costs_url));
    vars.insert("reportName".to_string(), json!(text.title));
    ReportEmail {
        envelope: EmailEnvelope {
            subject: text.subject.clone(),
            is_subject_literal: true,
            template_type: Some(REPORT_TEMPLATE.to_string()),
            vars,
            body: None,
            language: Some(translator.language().to_string()),
        },
        attachments,
    }
}
