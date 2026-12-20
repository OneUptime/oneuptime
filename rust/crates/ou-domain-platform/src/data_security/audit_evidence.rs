//! Evidence an auditor can read, for each framework requirement (Node's
//! `Types/DataSecurity/AuditEvidence.ts`, #10375, at `9d77202ce4e`).
//!
//! Each requirement's evidence is worked out by plain code from Data Security's own records for a
//! period the person picks. OneUptime AI drafts, on request, the paragraph an auditor reads under
//! each requirement, from that requirement's facts alone; a paragraph that cites none of them, or
//! says a number none of them holds, is dropped, and the requirement reads its facts alone. A
//! person edits a paragraph as they would a document's; an edited one is never drafted again. Pure.

use super::compliance::{framework_info, requirements_of};
use super::compliance_facts::{facts_hash, kind, read_compliance_facts};
use super::held_text::{char_count, hold_text_to_facts, TextToHold};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_database_agent::js::{js_trim, utf16_prefix};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Non-breaking space matching Node's `NO_BREAK_SPACE`.
const NO_BREAK_SPACE: &str = "\u{00a0}";

/// The periods evidence is read over, in days: the last month, quarter, half year or year
/// (`AUDIT_EVIDENCE_PERIODS`).
pub const AUDIT_EVIDENCE_PERIODS: [i64; 4] = [30, 90, 180, 365];

/// Default period when none (or an unsupported one) is passed (`DEFAULT_AUDIT_EVIDENCE_PERIOD`).
pub const DEFAULT_AUDIT_EVIDENCE_PERIOD: i64 = 90;

/// `AUDIT_EVIDENCE_VERSION`.
pub const AUDIT_EVIDENCE_VERSION: i64 = 1;

/// The longest paragraph a draft keeps (`MAX_EVIDENCE_PARAGRAPH_LENGTH`).
pub const MAX_EVIDENCE_PARAGRAPH_LENGTH: usize = 1_500;

/// The longest paragraph a person may write (`MAX_EDITED_EVIDENCE_PARAGRAPH_LENGTH`).
pub const MAX_EDITED_EVIDENCE_PARAGRAPH_LENGTH: usize = 6_000;

/// `EVIDENCE_PARAGRAPH_TOO_LONG_MESSAGE`.
pub const EVIDENCE_PARAGRAPH_TOO_LONG_MESSAGE: &str =
    "This paragraph is longer than the evidence keeps. Shorten it, then save it again.";

/// `EVIDENCE_REQUIREMENT_UNKNOWN_MESSAGE`.
pub const EVIDENCE_REQUIREMENT_UNKNOWN_MESSAGE: &str =
    "This framework has no such requirement, so nothing was saved.";

/// `readAuditEvidencePeriod`.
pub fn read_audit_evidence_period(value: Option<&Value>) -> i64 {
    let Some(number) = value.and_then(Value::as_f64) else {
        return DEFAULT_AUDIT_EVIDENCE_PERIOD;
    };
    if number.is_finite() && number.fract() == 0.0 {
        let days = number as i64;
        if AUDIT_EVIDENCE_PERIODS.contains(&days) {
            return days;
        }
    }
    DEFAULT_AUDIT_EVIDENCE_PERIOD
}

/// Whether `requirement` belongs to `framework` (`isRequirementOf`).
pub fn is_requirement_of(framework: &str, requirement: &str) -> bool {
    requirements_of(framework).any(|info| info.requirement == requirement)
}

/// `getAuditEvidenceEntryKey`.
pub fn audit_evidence_entry_key(framework: &str, period_in_days: i64) -> String {
    format!("{framework}|{period_in_days}")
}

/// `getRequirementFactKeyPrefix`.
pub fn requirement_fact_key_prefix(requirement: &str) -> String {
    format!("{requirement}:")
}

/// `getRequirementFacts`: facts whose `key` starts with `<requirement>:`.
pub fn requirement_facts(facts: &[Value], requirement: &str) -> Vec<Value> {
    let prefix = requirement_fact_key_prefix(requirement);
    facts
        .iter()
        .filter(|fact| {
            fact.get("key")
                .and_then(Value::as_str)
                .is_some_and(|key| key.starts_with(&prefix))
        })
        .cloned()
        .collect()
}

/// `getRequirementFactsHash`: sixty-four hex digits for one requirement's facts, whatever their
/// ids.
pub fn requirement_facts_hash(facts: &[Value], requirement: &str) -> String {
    let own = requirement_facts(facts, requirement);
    let keys: Vec<String> = own
        .iter()
        .filter_map(|fact| fact.get("key").and_then(Value::as_str).map(str::to_string))
        .collect();
    facts_hash(&own, &keys)
}

/// Who wrote a requirement's paragraph (`AuditEvidenceParagraphSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum AuditEvidenceParagraphSource {
    /// OneUptime AI's draft: Draft Again may write it again.
    Drafted,
    /// A person edited it: never drafted again.
    Edited,
}

/// One requirement's paragraph (`AuditEvidenceParagraph`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEvidenceParagraph {
    /// The requirement name (`"Art. 32"`).
    pub requirement: String,
    /// The paragraph text.
    pub text: String,
    /// Who wrote it.
    pub source: AuditEvidenceParagraphSource,
    /// The keys of the facts a drafted paragraph rests on.
    pub fact_keys: Vec<String>,
    /// What its requirement's facts said when it was written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub facts_hash: Option<String>,
    /// When OneUptime AI drafted it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drafted_at: Option<String>,
    /// When a person edited it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<String>,
    /// Who edited it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edited_by_user_id: Option<String>,
}

/// `isEvidenceParagraphStale`: whether `paragraph` was written over facts that say something else
/// now.
pub fn is_evidence_paragraph_stale(paragraph: &AuditEvidenceParagraph, facts: &[Value]) -> bool {
    paragraph
        .facts_hash
        .as_deref()
        .filter(|hash| !hash.is_empty())
        .is_some_and(|hash| hash != requirement_facts_hash(facts, &paragraph.requirement))
}

/// One framework's paragraphs for one period, as the project keeps them (`FrameworkAuditEvidence`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameworkAuditEvidence {
    /// The framework name.
    pub framework: String,
    /// The period in days.
    pub period_in_days: i64,
    /// The language its drafted paragraphs are in.
    pub language: String,
    /// By requirement, as the catalog names it.
    pub paragraphs: BTreeMap<String, AuditEvidenceParagraph>,
    /// The facts its drafted paragraphs were written from.
    pub facts: Vec<Value>,
    /// When OneUptime AI drafted it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drafted_at: Option<String>,
}

/// What the project keeps in `DataSecuritySetting.auditEvidence` (`ProjectAuditEvidence`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAuditEvidence {
    /// `AUDIT_EVIDENCE_VERSION`.
    pub version: i64,
    /// `<framework>|<period>` -> its evidence.
    pub entries: BTreeMap<String, FrameworkAuditEvidence>,
}

fn read_text(value: Option<&Value>, max_length: usize) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| utf16_prefix(text, max_length).to_string())
        .unwrap_or_default()
}

fn read_optional_text(value: Option<&Value>, max_length: usize) -> Option<String> {
    Some(read_text(value, max_length)).filter(|text| !text.is_empty())
}

fn read_paragraph(
    framework: &str,
    requirement: &str,
    value: &Value,
) -> Option<AuditEvidenceParagraph> {
    if !is_requirement_of(framework, requirement) {
        return None;
    }
    let obj = value.as_object()?;
    let text = js_trim(&read_text(
        obj.get("text"),
        MAX_EDITED_EVIDENCE_PARAGRAPH_LENGTH,
    ))
    .to_string();
    if text.is_empty() {
        return None;
    }
    let source = if obj.get("source").and_then(Value::as_str) == Some("Edited") {
        AuditEvidenceParagraphSource::Edited
    } else {
        AuditEvidenceParagraphSource::Drafted
    };
    let fact_keys = obj
        .get("factKeys")
        .and_then(Value::as_array)
        .map(|keys| {
            keys.iter()
                .filter_map(Value::as_str)
                .take(40)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(AuditEvidenceParagraph {
        requirement: requirement.to_string(),
        text,
        source,
        fact_keys,
        facts_hash: read_optional_text(obj.get("factsHash"), 64),
        drafted_at: read_optional_text(obj.get("draftedAt"), 40),
        edited_at: read_optional_text(obj.get("editedAt"), 40),
        edited_by_user_id: read_optional_text(obj.get("editedByUserId"), 40),
    })
}

fn read_framework_evidence(value: &Value) -> Option<FrameworkAuditEvidence> {
    let obj = value.as_object()?;
    let framework = obj.get("framework").and_then(Value::as_str)?;
    framework_info(framework)?;
    let mut paragraphs = BTreeMap::new();
    if let Some(kept) = obj.get("paragraphs").and_then(Value::as_object) {
        for (requirement, paragraph) in kept {
            if let Some(read) = read_paragraph(framework, requirement, paragraph) {
                paragraphs.insert(requirement.clone(), read);
            }
        }
    }
    Some(FrameworkAuditEvidence {
        framework: framework.to_string(),
        period_in_days: read_audit_evidence_period(obj.get("periodInDays")),
        language: read_optional_text(obj.get("language"), 20).unwrap_or_else(|| "en".to_string()),
        paragraphs,
        facts: read_compliance_facts(obj.get("facts")),
        drafted_at: read_optional_text(obj.get("draftedAt"), 40),
    })
}

/// `readProjectAuditEvidence`: what the project keeps, read safely.
pub fn read_project_audit_evidence(value: Option<&Value>) -> ProjectAuditEvidence {
    let mut entries = BTreeMap::new();
    if let Some(kept) = value
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("entries"))
        .and_then(Value::as_object)
    {
        for entry in kept.values() {
            if let Some(read) = read_framework_evidence(entry) {
                let key = audit_evidence_entry_key(&read.framework, read.period_in_days);
                entries.insert(key, read);
            }
        }
    }
    ProjectAuditEvidence {
        version: AUDIT_EVIDENCE_VERSION,
        entries,
    }
}

/// One paragraph of OneUptime AI's answer (`AuditEvidenceAnswerParagraph`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEvidenceAnswerParagraph {
    /// The requirement name.
    pub requirement: String,
    /// The paragraph text before holding to facts.
    pub text: String,
    /// The fact ids cited.
    pub facts: Vec<String>,
}

/// `holdAuditEvidenceToFacts`: each paragraph held to its own requirement's facts.
pub fn hold_audit_evidence_to_facts(
    framework: &str,
    answer: &[AuditEvidenceAnswerParagraph],
    facts: &[Value],
    now: DateTime<Utc>,
) -> BTreeMap<String, AuditEvidenceParagraph> {
    let mut paragraphs = BTreeMap::new();
    let drafted_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    for raw in answer {
        if !is_requirement_of(framework, &raw.requirement)
            || paragraphs.contains_key(&raw.requirement)
        {
            continue;
        }
        let own = requirement_facts(facts, &raw.requirement);
        let text_value = Value::String(raw.text.clone());
        let cited_value = json!(raw.facts);
        let Some(held) = hold_text_to_facts(TextToHold {
            text: Some(&text_value),
            cited: Some(&cited_value),
            facts: &own,
            max_length: MAX_EVIDENCE_PARAGRAPH_LENGTH,
            min_length: Some(40),
            is_one_line: None,
        }) else {
            continue;
        };
        paragraphs.insert(
            raw.requirement.clone(),
            AuditEvidenceParagraph {
                requirement: raw.requirement.clone(),
                text: held.text,
                source: AuditEvidenceParagraphSource::Drafted,
                fact_keys: held.fact_keys,
                facts_hash: Some(requirement_facts_hash(facts, &raw.requirement)),
                drafted_at: Some(drafted_at.clone()),
                edited_at: None,
                edited_by_user_id: None,
            },
        );
    }
    paragraphs
}

/// `mergeAuditEvidenceDraft`: an edited paragraph stays as its person wrote it; a drafted one is
/// replaced where the new draft wrote one.
pub fn merge_audit_evidence_draft(
    previous: Option<&FrameworkAuditEvidence>,
    framework: &str,
    period_in_days: i64,
    drafted: &BTreeMap<String, AuditEvidenceParagraph>,
    facts: &[Value],
    language: &str,
    now: DateTime<Utc>,
) -> FrameworkAuditEvidence {
    let mut paragraphs = previous
        .map(|prev| prev.paragraphs.clone())
        .unwrap_or_default();
    for (requirement, paragraph) in drafted {
        if paragraphs
            .get(requirement)
            .is_some_and(|existing| existing.source == AuditEvidenceParagraphSource::Edited)
        {
            continue;
        }
        paragraphs.insert(requirement.clone(), paragraph.clone());
    }
    FrameworkAuditEvidence {
        framework: framework.to_string(),
        period_in_days,
        language: language.to_string(),
        paragraphs,
        facts: facts.to_vec(),
        drafted_at: Some(now.to_rfc3339_opts(SecondsFormat::Millis, true)),
    }
}

/// `editAuditEvidenceParagraph`: a person's paragraph for one requirement; empty text removes it.
#[allow(clippy::too_many_arguments)]
pub fn edit_audit_evidence_paragraph(
    evidence: Option<&FrameworkAuditEvidence>,
    framework: &str,
    period_in_days: i64,
    requirement: &str,
    text: &str,
    facts: &[Value],
    user_id: Option<&str>,
    language: &str,
    now: DateTime<Utc>,
) -> Result<FrameworkAuditEvidence, &'static str> {
    if !is_requirement_of(framework, requirement) {
        return Err(EVIDENCE_REQUIREMENT_UNKNOWN_MESSAGE);
    }
    if char_count(text) > MAX_EDITED_EVIDENCE_PARAGRAPH_LENGTH {
        return Err(EVIDENCE_PARAGRAPH_TOO_LONG_MESSAGE);
    }
    let mut next = evidence.cloned().unwrap_or_else(|| FrameworkAuditEvidence {
        framework: framework.to_string(),
        period_in_days,
        language: language.to_string(),
        paragraphs: BTreeMap::new(),
        facts: Vec::new(),
        drafted_at: None,
    });
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = js_trim(&normalized).to_string();
    if trimmed.is_empty() {
        next.paragraphs.remove(requirement);
    } else {
        next.paragraphs.insert(
            requirement.to_string(),
            AuditEvidenceParagraph {
                requirement: requirement.to_string(),
                text: trimmed,
                source: AuditEvidenceParagraphSource::Edited,
                fact_keys: Vec::new(),
                facts_hash: Some(requirement_facts_hash(facts, requirement)),
                drafted_at: None,
                edited_at: Some(now.to_rfc3339_opts(SecondsFormat::Millis, true)),
                edited_by_user_id: user_id.map(str::to_string),
            },
        );
    }
    Ok(next)
}

fn format_js_number(value: &Value) -> Option<String> {
    let number = value.as_f64()?;
    if !number.is_finite() {
        return None;
    }
    Some(ou_sandbox::js::value::number_to_js_string(number))
}

/// `summarizeRequirementFacts`: plain-English fallback summary of one requirement's facts when no
/// paragraph is present.
pub fn summarize_requirement_facts(facts: &[Value]) -> String {
    let mut sentences: Vec<String> = Vec::new();
    for fact in facts {
        let Some(fact_kind) = fact.get("kind").and_then(Value::as_str) else {
            continue;
        };
        match fact_kind {
            kind::REQUIREMENT_SCOPE => {
                let stores = fact.get("stores").and_then(Value::as_i64).unwrap_or(0);
                if stores == 0 {
                    sentences.push("No store is in its scope.".to_string());
                } else {
                    let noun = if stores == 1 {
                        "store is"
                    } else {
                        "stores are"
                    };
                    sentences.push(format!("{stores} {noun} in its scope."));
                }
            }
            kind::CHECK_STATE => {
                let checks = fact.get("checks").and_then(Value::as_i64).unwrap_or(0);
                let failing_checks = fact
                    .get("failingChecks")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                let failing_stores = fact
                    .get("failingStores")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let open_issues = fact.get("openIssues").and_then(Value::as_i64).unwrap_or(0);
                if checks == 0 {
                    sentences.push(
                        "Data Security meets it by reading every store in scope.".to_string(),
                    );
                } else if failing_checks == 0 {
                    sentences.push(format!(
                        "All {checks} checks that are evidence for it pass on every store in scope."
                    ));
                } else {
                    let store_noun = if failing_stores == 1 {
                        "store"
                    } else {
                        "stores"
                    };
                    let issue_noun = if open_issues == 1 { "issue" } else { "issues" };
                    sentences.push(format!(
                        "{failing_checks} of its {checks} checks fail on {failing_stores} {store_noun}, with {open_issues} open {issue_noun}."
                    ));
                }
            }
            kind::ISSUE_HISTORY => {
                let period = fact
                    .get("periodInDays")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let opened = fact.get("opened").and_then(Value::as_i64).unwrap_or(0);
                let fixed = fact.get("fixed").and_then(Value::as_i64).unwrap_or(0);
                let still_open = fact.get("stillOpen").and_then(Value::as_i64).unwrap_or(0);
                let opened_verb = if opened == 1 {
                    "issue was"
                } else {
                    "issues were"
                };
                let still_verb = if still_open == 1 { "is" } else { "are" };
                let median_part = fact
                    .get("medianDaysToFix")
                    .and_then(|value| {
                        let num = value.as_f64()?;
                        let text = format_js_number(value)?;
                        let day_noun = if (num - 1.0).abs() < f64::EPSILON {
                            "day"
                        } else {
                            "days"
                        };
                        Some(format!(
                            ", in {text}{NO_BREAK_SPACE}{day_noun} at the median"
                        ))
                    })
                    .unwrap_or_default();
                sentences.push(format!(
                    "In the last {period}{NO_BREAK_SPACE}days, {opened} {opened_verb} opened and {fixed} fixed{median_part}; {still_open} {still_verb} still open."
                ));
            }
            kind::ACCEPTED_RISK => {
                let store = fact.get("store").and_then(Value::as_str).unwrap_or("");
                let issue_title = fact.get("issueTitle").and_then(Value::as_str).unwrap_or("");
                let reason = fact.get("reason").and_then(Value::as_str).unwrap_or("");
                let until = fact
                    .get("until")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let expiry = match until {
                    Some(until) => format!(", until {until}"),
                    None => ", with no expiry".to_string(),
                };
                sentences.push(format!(
                    "A risk is accepted on {store} ({issue_title}): \"{reason}\"{expiry}."
                ));
            }
            kind::TURNED_OFF => {
                let whole = if fact.get("isWholeFramework").and_then(Value::as_bool) == Some(true) {
                    "with the whole framework "
                } else {
                    ""
                };
                let resource = fact.get("resource").and_then(Value::as_str).unwrap_or("");
                let reason = fact
                    .get("reason")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|r| format!(": \"{r}\""))
                    .unwrap_or_default();
                sentences.push(format!("It is turned off {whole}on {resource}{reason}."));
            }
            _ => {}
        }
    }
    sentences.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_period_and_summarizes_requirement_facts() {
        assert_eq!(read_audit_evidence_period(Some(&json!(30))), 30);
        assert_eq!(read_audit_evidence_period(Some(&json!(365))), 365);
        assert_eq!(read_audit_evidence_period(Some(&json!(45))), 90);
        assert_eq!(read_audit_evidence_period(None), 90);

        let facts = vec![
            json!({ "id": "E1", "key": "Art. 32:scope", "kind": "RequirementScope", "stores": 2 }),
            json!({ "id": "E2", "key": "Art. 32:checks", "kind": "CheckState", "checks": 4, "failingChecks": [], "failingStores": 0, "openIssues": 0 }),
            json!({ "id": "E3", "key": "Art. 32:history", "kind": "IssueHistory", "periodInDays": 90, "opened": 1, "fixed": 1, "stillOpen": 0, "medianDaysToFix": 1 }),
        ];
        assert_eq!(
            summarize_requirement_facts(&facts),
            "2 stores are in its scope. All 4 checks that are evidence for it pass on every store in scope. In the last 90\u{00a0}days, 1 issue was opened and 1 fixed, in 1\u{00a0}day at the median; 0 are still open."
        );
    }

    #[test]
    fn holds_merges_and_preserves_edited_paragraphs() {
        let now = Utc::now();
        let facts = vec![
            json!({ "id": "E1", "key": "Art. 32:scope", "kind": "RequirementScope", "stores": 3 }),
            json!({ "id": "E2", "key": "Art. 30:scope", "kind": "RequirementScope", "stores": 1 }),
        ];
        let answer = vec![
            AuditEvidenceAnswerParagraph {
                requirement: "Art. 32".to_string(),
                text: "Three 3 stores are in scope for encryption and access controls under this requirement (E1).".to_string(),
                facts: vec!["E1".to_string()],
            },
            // Cross-requirement citation must be dropped.
            AuditEvidenceAnswerParagraph {
                requirement: "Art. 30".to_string(),
                text: "This cites Art. 32 fact only, so it cannot be held to Art. 30.".to_string(),
                facts: vec!["E1".to_string()],
            },
        ];
        let held = hold_audit_evidence_to_facts("GDPR", &answer, &facts, now);
        assert!(held.contains_key("Art. 32"));
        assert!(!held.contains_key("Art. 30"));

        let edited = edit_audit_evidence_paragraph(
            None,
            "GDPR",
            90,
            "Art. 32",
            "Our team's edited audit statement.",
            &facts,
            Some("user-1"),
            "en",
            now,
        );
        let Ok(edited) = edited else {
            assert!(edited.is_ok());
            return;
        };
        let merged =
            merge_audit_evidence_draft(Some(&edited), "GDPR", 90, &held, &facts, "en", now);
        assert_eq!(
            merged.paragraphs["Art. 32"].text,
            "Our team's edited audit statement."
        );
        assert_eq!(
            merged.paragraphs["Art. 32"].source,
            AuditEvidenceParagraphSource::Edited
        );
    }
}
