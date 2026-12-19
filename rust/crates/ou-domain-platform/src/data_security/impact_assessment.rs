//! A data protection impact assessment for a store that needs one (Node's
//! `Types/DataSecurity/ImpactAssessment.ts`, #10375, at `9d77202ce4e`): which stores need one,
//! and how far a store's assessment is.
//!
//! GDPR Article 35 asks for an assessment before processing that is likely to put people at high
//! risk. Data Security knows which of the project's stores those are
//! ([`impact_assessment_triggers`]): one that holds special category data, one that holds data
//! about many people, read from its record count, and one whose data leaves the countries its
//! people are in (the record's transfers). OneUptime AI drafts it on request, in Article 35(7)'s
//! four parts; a part a person edited is never drafted again.

use super::compliance_facts::read_compliance_facts;
use super::record_of_processing::RecordTransfer;
use ou_database_agent::js::{js_trim, utf16_prefix};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// Why a store needs an impact assessment (`ImpactAssessmentTrigger`), as stored and sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ImpactAssessmentTrigger {
    /// Health data, or another of Article 9's special categories.
    SpecialCategory,
    /// About [`LARGE_SCALE_RECORDS`] records or more.
    LargeScale,
    /// Its data leaves the countries its people are in.
    LeavesCountries,
}

impl ImpactAssessmentTrigger {
    fn read(value: &str) -> Option<Self> {
        match value {
            "SpecialCategory" => Some(Self::SpecialCategory),
            "LargeScale" => Some(Self::LargeScale),
            "LeavesCountries" => Some(Self::LeavesCountries),
            _ => None,
        }
    }
}

/// About how many records make a store's processing large-scale for this purpose
/// (`LARGE_SCALE_RECORDS`): Article 35(3)(b)'s "large scale" has no number in the law; a hundred
/// thousand records is where an assessment is worth a look, and the team decides.
pub const LARGE_SCALE_RECORDS: f64 = 100_000.0;

/// The categories GDPR Article 9 protects most (`SPECIAL_CATEGORIES`).
pub const SPECIAL_CATEGORIES: [&str; 2] = ["Health", "Special category"];

/// One reason a store needs an assessment (`ImpactAssessmentTriggerView`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImpactAssessmentTriggerView {
    /// The reason.
    pub trigger: ImpactAssessmentTrigger,
    /// The special categories it holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub categories: Option<Vec<String>>,
    /// About how many records it holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub records: Option<i64>,
    /// Where its data leaves its people's countries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfers: Option<Vec<RecordTransfer>>,
}

/// `getImpactAssessmentTriggers`: why a store needs an impact assessment, or nothing when it does
/// not - its categories, its record count and its transfers, each a reason of its own. A store
/// OneUptime declares never needs one here: what it holds is known by design (#10398).
pub fn impact_assessment_triggers(
    data_categories: &[String],
    estimated_records: Option<f64>,
    transfers: &[RecordTransfer],
    is_declared: bool,
) -> Vec<ImpactAssessmentTriggerView> {
    if is_declared {
        return Vec::new();
    }
    let mut triggers = Vec::new();
    let special: Vec<String> = SPECIAL_CATEGORIES
        .iter()
        .filter(|category| data_categories.iter().any(|held| held == *category))
        .map(|category| (*category).to_string())
        .collect();
    if !special.is_empty() {
        triggers.push(ImpactAssessmentTriggerView {
            trigger: ImpactAssessmentTrigger::SpecialCategory,
            categories: Some(special),
            records: None,
            transfers: None,
        });
    }
    if let Some(records) =
        estimated_records.filter(|records| records.is_finite() && *records >= LARGE_SCALE_RECORDS)
    {
        // `Math.round`: half up, which for a count of records is half away from zero.
        let rounded = records.round() as i64;
        triggers.push(ImpactAssessmentTriggerView {
            trigger: ImpactAssessmentTrigger::LargeScale,
            categories: None,
            records: Some(rounded),
            transfers: None,
        });
    }
    if !transfers.is_empty() {
        triggers.push(ImpactAssessmentTriggerView {
            trigger: ImpactAssessmentTrigger::LeavesCountries,
            categories: None,
            records: None,
            transfers: Some(transfers.to_vec()),
        });
    }
    triggers
}

/// Article 35(7)'s parts, in its order (`IMPACT_ASSESSMENT_PARTS`): the keys of an assessment's
/// sections. Never rename one.
pub const IMPACT_ASSESSMENT_PARTS: [&str; 4] = ["processing", "necessity", "risks", "measures"];

/// Who wrote a part (`ImpactAssessmentSectionSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ImpactAssessmentSectionSource {
    /// OneUptime AI's draft: Draft Again may write it again.
    Drafted,
    /// A person edited it: never drafted again.
    Edited,
}

/// One part of an assessment (`ImpactAssessmentSection`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactAssessmentSection {
    /// Its part.
    pub part: String,
    /// Its words, as Markdown: paragraphs and lists, no headings.
    pub markdown: String,
    /// Who wrote it.
    pub source: ImpactAssessmentSectionSource,
    /// The keys of the facts a drafted part rests on.
    pub fact_keys: Vec<String>,
    /// What its facts said when it was written.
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

/// What a store keeps (`StoreImpactAssessment`, `DataStore.impactAssessment`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreImpactAssessment {
    /// `IMPACT_ASSESSMENT_VERSION`.
    pub version: i64,
    /// The language its drafted parts are written in.
    pub language: String,
    /// Its parts, by their key.
    pub sections: BTreeMap<String, ImpactAssessmentSection>,
    /// The facts its drafted parts were written from.
    pub facts: Vec<Value>,
    /// Why the store needed it, when it was drafted.
    pub triggers: Vec<ImpactAssessmentTrigger>,
    /// When it was drafted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drafted_at: Option<String>,
}

/// The longest part a person may write (`MAX_EDITED_SECTION_LENGTH`).
pub const MAX_EDITED_SECTION_LENGTH: usize = 20_000;

fn read_text(value: Option<&Value>, max_length: usize) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| utf16_prefix(text, max_length).to_string())
        .unwrap_or_default()
}

fn read_optional_text(value: Option<&Value>, max_length: usize) -> Option<String> {
    Some(read_text(value, max_length)).filter(|text| !text.is_empty())
}

/// `readSection`.
fn read_section(part: &str, value: Option<&Value>) -> Option<ImpactAssessmentSection> {
    let kept = value?.as_object()?;
    let markdown = read_text(kept.get("markdown"), MAX_EDITED_SECTION_LENGTH);
    if js_trim(&markdown).is_empty() {
        return None;
    }
    let source = if kept.get("source").and_then(Value::as_str) == Some("Edited") {
        ImpactAssessmentSectionSource::Edited
    } else {
        ImpactAssessmentSectionSource::Drafted
    };
    Some(ImpactAssessmentSection {
        part: part.to_string(),
        markdown,
        source,
        fact_keys: kept
            .get("factKeys")
            .and_then(Value::as_array)
            .map(|keys| {
                keys.iter()
                    .filter_map(Value::as_str)
                    .take(60)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        facts_hash: read_optional_text(kept.get("factsHash"), 64),
        drafted_at: read_optional_text(kept.get("draftedAt"), 40),
        edited_at: read_optional_text(kept.get("editedAt"), 40),
        edited_by_user_id: read_optional_text(kept.get("editedByUserId"), 40),
    })
}

/// `readStoreImpactAssessment`: an assessment as a store keeps it, or `None` - none, or one this
/// build cannot read.
pub fn read_store_impact_assessment(value: Option<&Value>) -> Option<StoreImpactAssessment> {
    let kept = value?.as_object()?;
    let kept_sections = kept.get("sections")?.as_object()?;
    let sections: BTreeMap<String, ImpactAssessmentSection> = IMPACT_ASSESSMENT_PARTS
        .iter()
        .filter_map(|part| {
            read_section(part, kept_sections.get(*part))
                .map(|section| ((*part).to_string(), section))
        })
        .collect();
    if sections.is_empty() {
        return None;
    }
    Some(StoreImpactAssessment {
        version: 1,
        language: read_optional_text(kept.get("language"), 20).unwrap_or_else(|| "en".to_string()),
        sections,
        facts: read_compliance_facts(kept.get("facts")),
        triggers: kept
            .get("triggers")
            .and_then(Value::as_array)
            .map(|triggers| {
                triggers
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(ImpactAssessmentTrigger::read)
                    .collect()
            })
            .unwrap_or_default(),
        drafted_at: read_optional_text(kept.get("draftedAt"), 40),
    })
}

/// Whether a store needs an impact assessment, and how far its assessment is
/// (`ImpactAssessmentStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ImpactAssessmentStatus {
    /// It needs none.
    NotNeeded,
    /// It needs one, and none is drafted yet.
    Needed,
    /// OneUptime AI drafted it, and no person edited it yet.
    Drafted,
    /// A person edited at least one part.
    Edited,
}

/// `getImpactAssessmentStatus`: how far a store's impact assessment is, from whether it needs one
/// and what it keeps.
pub fn impact_assessment_status(
    triggers: &[ImpactAssessmentTriggerView],
    assessment: Option<&StoreImpactAssessment>,
) -> ImpactAssessmentStatus {
    let Some(assessment) = assessment else {
        return if triggers.is_empty() {
            ImpactAssessmentStatus::NotNeeded
        } else {
            ImpactAssessmentStatus::Needed
        };
    };
    if assessment
        .sections
        .values()
        .any(|section| section.source == ImpactAssessmentSectionSource::Edited)
    {
        ImpactAssessmentStatus::Edited
    } else {
        ImpactAssessmentStatus::Drafted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::record_of_processing::RecordTransferRoute;
    use serde_json::json;

    fn transfer() -> RecordTransfer {
        RecordTransfer {
            route: RecordTransferRoute::Store,
            from_countries: vec!["DE".to_string()],
            to_country: Some("US"),
            to_region: "us-east-1".to_string(),
            leaves_eea: true,
            copy_store_name: None,
        }
    }

    #[test]
    fn a_store_needs_an_assessment_for_each_reason_of_its_own() {
        let categories = vec![
            "Special category".to_string(),
            "Health".to_string(),
            "Financial".to_string(),
        ];
        let triggers =
            impact_assessment_triggers(&categories, Some(250_000.4), &[transfer()], false);
        assert_eq!(
            serde_json::to_value(&triggers).unwrap_or_default(),
            json!([
                { "trigger": "SpecialCategory", "categories": ["Health", "Special category"] },
                { "trigger": "LargeScale", "records": 250000 },
                { "trigger": "LeavesCountries", "transfers": [{
                    "route": "Store", "fromCountries": ["DE"], "toCountry": "US",
                    "toRegion": "us-east-1", "leavesEea": true,
                }] },
            ])
        );
        assert!(
            impact_assessment_triggers(&["Financial".to_string()], Some(99_999.0), &[], false)
                .is_empty()
        );
        // A store OneUptime declares never needs one here.
        assert!(impact_assessment_triggers(&categories, Some(1e9), &[transfer()], true).is_empty());
    }

    #[test]
    fn an_assessment_is_drafted_until_a_person_edits_a_part() {
        let needs = impact_assessment_triggers(&["Health".to_string()], None, &[], false);
        assert_eq!(
            impact_assessment_status(&needs, None),
            ImpactAssessmentStatus::Needed
        );
        assert_eq!(
            impact_assessment_status(&[], None),
            ImpactAssessmentStatus::NotNeeded
        );
        let drafted = read_store_impact_assessment(Some(&json!({
            "sections": {
                "processing": { "markdown": "What it holds.", "source": "Drafted", "factKeys": ["store"] },
                "risks": { "markdown": "   " },
                "elsewhere": { "markdown": "Not a part." },
            },
            "triggers": ["LargeScale", "Gossip"],
        })));
        assert_eq!(
            drafted.as_ref().map(|assessment| assessment
                .sections
                .keys()
                .cloned()
                .collect::<Vec<_>>()),
            Some(vec!["processing".to_string()])
        );
        assert_eq!(
            drafted
                .as_ref()
                .map(|assessment| assessment.triggers.clone()),
            Some(vec![ImpactAssessmentTrigger::LargeScale])
        );
        assert_eq!(
            impact_assessment_status(&[], drafted.as_ref()),
            ImpactAssessmentStatus::Drafted
        );
        let edited = read_store_impact_assessment(Some(&json!({
            "sections": {
                "processing": { "markdown": "What it holds." },
                "measures": { "markdown": "Our words.", "source": "Edited" },
            },
        })));
        assert_eq!(
            impact_assessment_status(&needs, edited.as_ref()),
            ImpactAssessmentStatus::Edited
        );
        // None kept, or nothing of it this build reads: no assessment.
        assert_eq!(
            read_store_impact_assessment(Some(&json!({ "sections": {} }))),
            None
        );
        assert_eq!(
            read_store_impact_assessment(Some(&json!({ "sections": [] }))),
            None
        );
        assert_eq!(read_store_impact_assessment(None), None);
    }
}
