//! What a security case keeps of its exposure assessment (`SecurityCase.exposureAssessment`; the
//! stored assessment of Node's `Types/DataSecurity/ExposureAssessment.ts` at `9d77202ce4e`).
//!
//! The case keeps only what is not worked out: which store the assessment is about and who
//! started it, where a person said the people live, whether the organization holds the data for
//! another, what OneUptime last read of the store's access logs, and OneUptime AI's write-up -
//! what it means, the notices and an internal summary - each part held to the facts it rests on,
//! and each part a person edited theirs from then on. What plain code works out is never kept: it
//! is worked out every time the assessment is read ([`super::view`]). Pure.

use super::breach_laws::BreachPlace;
use super::log_reads::{read_log_read, LogRead};
use crate::data_security::compliance_facts::{fact_text, facts_hash, read_compliance_facts};
use crate::data_security::impact_assessment::{
    ImpactAssessmentSection, ImpactAssessmentSectionSource,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_database_agent::js::{js_trim, utf16_prefix};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// `EXPOSURE_ASSESSMENT_VERSION`.
pub const EXPOSURE_ASSESSMENT_VERSION: i64 = 1;

/// The longest part a person may write (`MAX_EDITED_EXPOSURE_DRAFT_LENGTH`).
pub const MAX_EDITED_EXPOSURE_DRAFT_LENGTH: usize = 20_000;

/// What OneUptime AI writes from the facts (`ExposureDraftPart`): the keys of an assessment's
/// sections, never renamed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DraftPart {
    /// What happened, what it means and what to do first.
    Explanation,
    /// From an organization that holds the data for another to the data's owner (#11513):
    /// drafted only once a person says it does.
    OwnerNotice,
    /// To the regulator.
    RegulatorNotice,
    /// To the people the data is about.
    PeopleNotice,
    /// For the case's closing note and leadership.
    InternalSummary,
}

/// `EXPOSURE_DRAFT_PARTS`, in their order.
pub const DRAFT_PARTS: [DraftPart; 5] = [
    DraftPart::Explanation,
    DraftPart::OwnerNotice,
    DraftPart::RegulatorNotice,
    DraftPart::PeopleNotice,
    DraftPart::InternalSummary,
];

/// `EXPOSURE_NOTICES_TO_OTHERS`: the notices addressed to someone else, which name only laws
/// that may apply.
pub const NOTICES_TO_OTHERS: [DraftPart; 3] = [
    DraftPart::OwnerNotice,
    DraftPart::RegulatorNotice,
    DraftPart::PeopleNotice,
];

/// `EXPOSURE_NOTICE_PARTS`: the drafts a person edits and copies, in the order the page folds
/// them - the notice to the data's owner first, as it is usually due first.
pub const NOTICE_PARTS: [DraftPart; 4] = [
    DraftPart::OwnerNotice,
    DraftPart::RegulatorNotice,
    DraftPart::PeopleNotice,
    DraftPart::InternalSummary,
];

impl DraftPart {
    /// Its key, as a case keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Explanation => "explanation",
            Self::OwnerNotice => "ownerNotice",
            Self::RegulatorNotice => "regulatorNotice",
            Self::PeopleNotice => "peopleNotice",
            Self::InternalSummary => "internalSummary",
        }
    }

    /// `isExposureDraftPart`: the part a key names.
    pub fn parse(value: &str) -> Option<Self> {
        DRAFT_PARTS.into_iter().find(|part| part.as_str() == value)
    }

    /// `EXPOSURE_DRAFT_PART_TITLES`: its title, a key the reader's language words.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Explanation => "What This Means",
            Self::OwnerNotice => "Notice to the Data's Owner",
            Self::RegulatorNotice => "Notice to the Regulator",
            Self::PeopleNotice => "Notice to the People Affected",
            Self::InternalSummary => "Internal Summary",
        }
    }

    /// `EXPOSURE_DRAFT_PART_ASKS`: what OneUptime AI is asked to write in it.
    pub const fn ask(self) -> &'static str {
        match self {
            Self::Explanation => "two to four short sentences for the person working the case: what happened, what it means for the people the data is about, and what to do first - name the obligation that is due first, with its deadline as the facts give it",
            Self::OwnerNotice => "a notice to the organization the data is held for, the data's owner, from the organization that holds it: what happened and when it was found, when the exposure started and ended, which kinds of the owner's data and about how many records the facts give, whether reads were logged, the secrets to rotate, and what was done - then each notice owed to the data's owner that may apply, with its law, its deadline exactly as the fact words it, and what the fact says the notice must carry; the owner's own notices, to regulators and to the people, are the owner's to send, so never say they were sent - with a placeholder in square brackets for what only the team knows, such as [name of your contact at the data's owner]",
            Self::RegulatorNotice => "a notice to the regulator of the obligation that is due first (or, when none is, the first that may apply): the nature of the breach, the categories and approximate numbers of people and records the facts give, when it started and ended, its likely consequences, and the measures taken - with a placeholder in square brackets for each thing only the team knows, such as [contact details of your data protection officer]",
            Self::PeopleNotice => "a notice to the people the data is about, in plain words: what happened and when, which kinds of their data, what was done, what they can do to protect themselves (rotate passwords, watch for phishing), and who to contact - a placeholder in square brackets for what only the team knows",
            Self::InternalSummary => "an internal summary for the case's closing note and leadership: what was exposed, for how long and to whom, whether reads were logged, whose data it was, the secrets to rotate, each obligation that may apply with its deadline, and what is still open",
        }
    }
}

/// Who started the assessment (`ExposureAssessmentStarter`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Starter {
    /// Data Security, on its own, as a Critical exposure opened the case.
    DataSecurity,
    /// A person asked for it.
    Person,
}

impl Starter {
    /// As a case keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DataSecurity => "DataSecurity",
            Self::Person => "Person",
        }
    }
}

/// Where a person said the people live, and who said it (`ExposurePeoplePlaces`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeoplePlaces {
    /// The places, each once.
    pub places: Vec<BreachPlace>,
    /// When.
    pub said_at: String,
    /// Who.
    pub said_by_user_id: Option<String>,
}

/// Whether the organization holds this data for another organization - as a vendor, processor
/// or service provider - as a person said, and who said it (`ExposureDataHeldFor`, #11427). No
/// scan can tell whose data a store holds for whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataHeldFor {
    /// It does.
    pub for_another: bool,
    /// When a person said so.
    pub said_at: String,
    /// Who.
    pub said_by_user_id: Option<String>,
}

/// What a case keeps (`StoredExposureAssessment`).
#[derive(Debug, Clone, PartialEq)]
pub struct StoredAssessment {
    /// [`EXPOSURE_ASSESSMENT_VERSION`].
    pub version: i64,
    /// The store it is about.
    pub data_store_id: String,
    /// When it was started.
    pub assessed_at: String,
    /// Who started it.
    pub started_by: Starter,
    /// The person who did.
    pub started_by_user_id: Option<String>,
    /// Where a person said the people live.
    pub people_live_in: Option<PeoplePlaces>,
    /// Whether a person said the organization holds the data for another.
    pub data_held_for: Option<DataHeldFor>,
    /// The language its drafted parts are written in.
    pub language: String,
    /// Its parts, by their key.
    pub sections: BTreeMap<DraftPart, ImpactAssessmentSection>,
    /// The facts its drafted parts were written from.
    pub facts: Vec<Value>,
    /// When OneUptime AI last wrote it up.
    pub drafted_at: Option<String>,
    /// What OneUptime last read of the store's own access logs (#10951): read again for a window
    /// that changed since.
    pub log_read: Option<LogRead>,
}

/// `readText`: a text held to `max_length` UTF-16 units; `""` for anything else.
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
fn read_section(part: DraftPart, value: Option<&Value>) -> Option<ImpactAssessmentSection> {
    let kept = value?.as_object()?;
    let markdown = read_text(kept.get("markdown"), MAX_EDITED_EXPOSURE_DRAFT_LENGTH);
    if js_trim(&markdown).is_empty() {
        return None;
    }
    Some(ImpactAssessmentSection {
        part: part.as_str().to_string(),
        markdown,
        source: if kept.get("source").and_then(Value::as_str) == Some("Edited") {
            ImpactAssessmentSectionSource::Edited
        } else {
            ImpactAssessmentSectionSource::Drafted
        },
        fact_keys: kept
            .get("factKeys")
            .and_then(Value::as_array)
            .map(|keys| {
                keys.iter()
                    .filter_map(Value::as_str)
                    .take(120)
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

/// The places of a list, each once, in their order: what is no place is left out.
fn places_of(values: &[Value]) -> Vec<BreachPlace> {
    let mut places: Vec<BreachPlace> = Vec::new();
    for place in values
        .iter()
        .filter_map(Value::as_str)
        .filter_map(BreachPlace::parse)
    {
        if !places.contains(&place) {
            places.push(place);
        }
    }
    places
}

/// `readPeoplePlaces`.
fn read_people_places(value: Option<&Value>) -> Option<PeoplePlaces> {
    let kept = value?.as_object()?;
    let places = places_of(kept.get("places")?.as_array()?);
    if places.is_empty() {
        return None;
    }
    Some(PeoplePlaces {
        places,
        said_at: read_text(kept.get("saidAt"), 40),
        said_by_user_id: read_optional_text(kept.get("saidByUserId"), 40),
    })
}

/// `readDataHeldFor`.
fn read_data_held_for(value: Option<&Value>) -> Option<DataHeldFor> {
    let kept = value?.as_object()?;
    Some(DataHeldFor {
        for_another: kept.get("forAnother")?.as_bool()?,
        said_at: read_text(kept.get("saidAt"), 40),
        said_by_user_id: read_optional_text(kept.get("saidByUserId"), 40),
    })
}

/// `readStoredExposureAssessment`: an assessment as a case keeps it, or none - none kept, or one
/// this build cannot read.
pub fn read_stored(value: Option<&Value>) -> Option<StoredAssessment> {
    let kept = value?.as_object()?;
    let data_store_id = read_text(kept.get("dataStoreId"), 40);
    if data_store_id.is_empty() {
        return None;
    }
    let kept_sections = kept.get("sections").and_then(Value::as_object);
    let sections = DRAFT_PARTS
        .into_iter()
        .filter_map(|part| {
            read_section(
                part,
                kept_sections.and_then(|sections| sections.get(part.as_str())),
            )
            .map(|section| (part, section))
        })
        .collect();
    Some(StoredAssessment {
        version: EXPOSURE_ASSESSMENT_VERSION,
        data_store_id,
        assessed_at: read_text(kept.get("assessedAt"), 40),
        started_by: if kept.get("startedBy").and_then(Value::as_str) == Some("Person") {
            Starter::Person
        } else {
            Starter::DataSecurity
        },
        started_by_user_id: read_optional_text(kept.get("startedByUserId"), 40),
        people_live_in: read_people_places(kept.get("peopleLiveIn")),
        data_held_for: read_data_held_for(kept.get("dataHeldFor")),
        language: read_optional_text(kept.get("language"), 20).unwrap_or_else(|| "en".to_string()),
        sections,
        facts: read_compliance_facts(kept.get("facts")),
        drafted_at: read_optional_text(kept.get("draftedAt"), 40),
        log_read: read_log_read(kept.get("logRead")),
    })
}

fn said_json(said_at: &str, said_by_user_id: Option<&String>) -> Map<String, Value> {
    let mut out = Map::from_iter([("saidAt".to_string(), json!(said_at))]);
    if let Some(user_id) = said_by_user_id {
        out.insert("saidByUserId".to_string(), json!(user_id));
    }
    out
}

impl StoredAssessment {
    /// `toStoredExposureAssessmentJson`: as a case keeps it, and the server answers it - a field
    /// with no value left out.
    pub fn to_json(&self) -> Value {
        let mut out = Map::from_iter([
            ("version".to_string(), json!(self.version)),
            ("dataStoreId".to_string(), json!(self.data_store_id)),
            ("assessedAt".to_string(), json!(self.assessed_at)),
            ("startedBy".to_string(), json!(self.started_by.as_str())),
            ("language".to_string(), json!(self.language)),
            (
                "sections".to_string(),
                Value::Object(
                    self.sections
                        .iter()
                        .map(|(part, section)| {
                            (
                                part.as_str().to_string(),
                                serde_json::to_value(section).unwrap_or(Value::Null),
                            )
                        })
                        .collect(),
                ),
            ),
            ("facts".to_string(), Value::Array(self.facts.clone())),
        ]);
        if let Some(user_id) = &self.started_by_user_id {
            out.insert("startedByUserId".to_string(), json!(user_id));
        }
        if let Some(people) = &self.people_live_in {
            let mut said = said_json(&people.said_at, people.said_by_user_id.as_ref());
            said.insert(
                "places".to_string(),
                json!(people
                    .places
                    .iter()
                    .map(|place| place.as_str())
                    .collect::<Vec<_>>()),
            );
            out.insert("peopleLiveIn".to_string(), Value::Object(said));
        }
        if let Some(held_for) = &self.data_held_for {
            let mut said = said_json(&held_for.said_at, held_for.said_by_user_id.as_ref());
            said.insert("forAnother".to_string(), json!(held_for.for_another));
            out.insert("dataHeldFor".to_string(), Value::Object(said));
        }
        if let Some(drafted_at) = &self.drafted_at {
            out.insert("draftedAt".to_string(), json!(drafted_at));
        }
        if let Some(log_read) = &self.log_read {
            out.insert("logRead".to_string(), log_read.to_json());
        }
        Value::Object(out)
    }

    /// The part `part`, when the assessment has it written.
    pub fn section(&self, part: DraftPart) -> Option<&ImpactAssessmentSection> {
        self.sections.get(&part)
    }
}

/// `toISOString`.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `startExposureAssessment`: a new assessment of a store, with nothing drafted yet.
pub fn start(
    data_store_id: &str,
    started_by: Starter,
    started_by_user_id: Option<String>,
    language: &str,
    now: DateTime<Utc>,
) -> StoredAssessment {
    StoredAssessment {
        version: EXPOSURE_ASSESSMENT_VERSION,
        data_store_id: data_store_id.to_string(),
        assessed_at: iso(now),
        started_by,
        started_by_user_id,
        people_live_in: None,
        data_held_for: None,
        language: language.to_string(),
        sections: BTreeMap::new(),
        facts: Vec::new(),
        drafted_at: None,
        log_read: None,
    }
}

/// `isExposureDraftPartOf`: whether an assessment has a part - every part but the notice to the
/// data's owner, which only an organization that holds the data for another sends, once a person
/// says it does (#11513). Unanswered, or answered that the data is the organization's own, the
/// part is neither drafted nor shown, and a draft of it kept from an earlier answer waits.
pub fn is_part_of(part: DraftPart, assessment: Option<&StoredAssessment>) -> bool {
    part != DraftPart::OwnerNotice
        || assessment
            .and_then(|assessment| assessment.data_held_for.as_ref())
            .is_some_and(|held_for| held_for.for_another)
}

/// `getExposureDraftPartsOf`: an assessment's parts, in order.
pub fn parts_of(assessment: Option<&StoredAssessment>) -> Vec<DraftPart> {
    DRAFT_PARTS
        .into_iter()
        .filter(|part| is_part_of(*part, assessment))
        .collect()
}

/// `getDraftableExposureParts`: the parts OneUptime AI may draft - the assessment's that no
/// person edited.
pub fn draftable_parts(assessment: Option<&StoredAssessment>) -> Vec<DraftPart> {
    parts_of(assessment)
        .into_iter()
        .filter(|part| {
            assessment
                .and_then(|assessment| assessment.section(*part))
                .map(|section| section.source)
                != Some(ImpactAssessmentSectionSource::Edited)
        })
        .collect()
}

/// The keys of every fact (`allKeys`).
fn all_keys(facts: &[Value]) -> Vec<String> {
    facts
        .iter()
        .map(|fact| fact_text(fact, "key").to_string())
        .collect()
}

/// `getStaleExposureDraftParts`: the parts written over facts that say something else now - the
/// exposure closed, a secret found, a deadline that now applies - for the page to say, and a
/// person to look at. A part the assessment does not have now is not shown, so is never stale.
pub fn stale_parts(assessment: Option<&StoredAssessment>, facts: &[Value]) -> Vec<DraftPart> {
    let Some(assessment) = assessment else {
        return Vec::new();
    };
    parts_of(Some(assessment))
        .into_iter()
        .filter(|part| {
            let Some(section) = assessment.section(*part) else {
                return false;
            };
            let Some(kept_hash) = &section.facts_hash else {
                return false;
            };
            let keys = if section.source == ImpactAssessmentSectionSource::Edited {
                all_keys(facts)
            } else {
                section.fact_keys.clone()
            };
            facts_hash(facts, &keys) != *kept_hash
        })
        .collect()
}

/// `setExposurePeoplePlaces`: where a person says the people live - the places, each once; none
/// takes the answer back.
pub fn set_people_places(
    assessment: &StoredAssessment,
    places: &[Value],
    user_id: Option<String>,
    now: DateTime<Utc>,
) -> StoredAssessment {
    let places = places_of(places);
    StoredAssessment {
        people_live_in: (!places.is_empty()).then(|| PeoplePlaces {
            places,
            said_at: iso(now),
            said_by_user_id: user_id,
        }),
        ..assessment.clone()
    }
}

/// `setExposureDataHeldFor`: whether a person says the organization holds this data for another
/// (#11427) - true or false, and who said it; anything else takes the answer back.
pub fn set_data_held_for(
    assessment: &StoredAssessment,
    for_another: Option<&Value>,
    user_id: Option<String>,
    now: DateTime<Utc>,
) -> StoredAssessment {
    StoredAssessment {
        data_held_for: for_another
            .and_then(Value::as_bool)
            .map(|for_another| DataHeldFor {
                for_another,
                said_at: iso(now),
                said_by_user_id: user_id,
            }),
        ..assessment.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 1, 9, 30, 0)
            .single()
            .unwrap_or_default()
    }

    fn section(markdown: &str, source: &str, facts_hash: Option<&str>) -> Value {
        let mut section = json!({ "markdown": markdown, "source": source, "factKeys": ["store"] });
        if let Some(hash) = facts_hash {
            section["factsHash"] = json!(hash);
        }
        section
    }

    #[test]
    fn an_assessment_reads_back_as_it_was_started_and_kept() {
        let started = start(
            "00000000-0000-4000-8000-000000000001",
            Starter::Person,
            Some("u1".into()),
            "de",
            now(),
        );
        assert_eq!(started.assessed_at, "2026-12-01T09:30:00.000Z");
        let kept = started.to_json();
        assert_eq!(
            kept,
            json!({ "version": 1, "dataStoreId": "00000000-0000-4000-8000-000000000001",
                    "assessedAt": "2026-12-01T09:30:00.000Z", "startedBy": "Person", "startedByUserId": "u1",
                    "language": "de", "sections": {}, "facts": [] })
        );
        assert_eq!(read_stored(Some(&kept)), Some(started));
    }

    #[test]
    fn what_this_build_cannot_read_is_left_out() -> Result<(), String> {
        assert_eq!(read_stored(None), None);
        assert_eq!(read_stored(Some(&json!("an assessment"))), None);
        assert_eq!(read_stored(Some(&json!({ "dataStoreId": "" }))), None);
        let read = read_stored(Some(&json!({
            "dataStoreId": "s1", "startedBy": "Someone", "language": "",
            "peopleLiveIn": { "places": ["NoSuchPlace", "EEA", "EEA"], "saidAt": "2026-12-01T00:00:00.000Z" },
            "dataHeldFor": { "forAnother": "yes" },
            "sections": {
                "explanation": section("It was open.", "Drafted", Some("h1")),
                "regulatorNotice": section("   ", "Edited", None),
                "notAPart": section("Words.", "Edited", None),
            },
            "facts": [{ "id": "F1", "key": "store", "kind": "NoSuchKind" }],
        })));
        let read = read.ok_or("the assessment is not read")?;
        assert_eq!(read.started_by, Starter::DataSecurity);
        assert_eq!(read.language, "en");
        assert_eq!(
            read.people_live_in
                .as_ref()
                .map(|people| people.places.clone()),
            Some(vec![BreachPlace::Eea])
        );
        assert_eq!(read.data_held_for, None);
        assert_eq!(
            read.sections.keys().copied().collect::<Vec<_>>(),
            vec![DraftPart::Explanation]
        );
        assert!(read.facts.is_empty());
        assert_eq!(read_stored(Some(&read.to_json())), Some(read));
        Ok(())
    }

    #[test]
    fn the_notice_to_the_data_s_owner_is_a_part_once_a_person_says_the_data_is_held_for_another() {
        let started = start("s1", Starter::DataSecurity, None, "en", now());
        assert_eq!(
            parts_of(Some(&started)),
            vec![
                DraftPart::Explanation,
                DraftPart::RegulatorNotice,
                DraftPart::PeopleNotice,
                DraftPart::InternalSummary
            ]
        );
        let held = set_data_held_for(&started, Some(&json!(true)), Some("u1".into()), now());
        assert_eq!(parts_of(Some(&held)), DRAFT_PARTS.to_vec());
        assert_eq!(
            held.data_held_for
                .as_ref()
                .map(|held| held.said_at.as_str()),
            Some("2026-12-01T09:30:00.000Z")
        );
        // Anything but true or false takes the answer back.
        assert_eq!(
            set_data_held_for(&held, Some(&json!("yes")), None, now()).data_held_for,
            None
        );
        let own = set_data_held_for(&started, Some(&json!(false)), None, now());
        assert!(!parts_of(Some(&own)).contains(&DraftPart::OwnerNotice));
    }

    #[test]
    fn a_part_a_person_edited_is_never_drafted_and_one_over_changed_facts_is_stale(
    ) -> Result<(), String> {
        let facts = vec![
            json!({ "id": "F1", "key": "store", "kind": "Exposure", "exposure": "Public", "isPublicByDesign": false }),
            json!({ "id": "F2", "key": "exposure:window", "kind": "ExposureWindow", "isStillOpen": true }),
        ];
        let store_hash = facts_hash(&facts, &["store".to_string()]);
        let every_hash = facts_hash(&facts, &all_keys(&facts));
        let assessment = read_stored(Some(&json!({
            "dataStoreId": "s1",
            "sections": {
                "explanation": section("It was open.", "Drafted", Some(&store_hash)),
                "regulatorNotice": section("To the regulator.", "Edited", Some(&every_hash)),
                "peopleNotice": section("To the people.", "Drafted", Some("an older hash")),
                "internalSummary": section("Kept without a hash.", "Drafted", None),
            },
        })))
        .ok_or("the assessment is not read")?;
        assert_eq!(
            draftable_parts(Some(&assessment)),
            vec![
                DraftPart::Explanation,
                DraftPart::PeopleNotice,
                DraftPart::InternalSummary
            ]
        );
        assert_eq!(draftable_parts(None), parts_of(None));
        assert_eq!(
            stale_parts(Some(&assessment), &facts),
            vec![DraftPart::PeopleNotice]
        );
        // A new fact changes what an edited part had in front of it, not a drafted part's own.
        let mut more = facts.clone();
        more.push(json!({ "id": "F3", "key": "secret:aws-key:config", "kind": "SecretFound" }));
        assert_eq!(
            stale_parts(Some(&assessment), &more),
            vec![DraftPart::RegulatorNotice, DraftPart::PeopleNotice]
        );
        assert!(stale_parts(None, &facts).is_empty());
        Ok(())
    }

    #[test]
    fn where_the_people_live_is_each_place_once_and_none_takes_it_back() {
        let started = start("s1", Starter::DataSecurity, None, "en", now());
        let said = set_people_places(
            &started,
            &[json!("US-CA"), json!("EEA"), json!("US-CA"), json!(7)],
            Some("u1".into()),
            now(),
        );
        assert_eq!(
            said.people_live_in
                .as_ref()
                .map(|people| people.places.clone()),
            Some(vec![BreachPlace::California, BreachPlace::Eea])
        );
        assert_eq!(
            said.to_json()["peopleLiveIn"]["places"],
            json!(["US-CA", "EEA"])
        );
        assert_eq!(
            set_people_places(&said, &[], None, now()).people_live_in,
            None
        );
    }

    #[test]
    fn each_part_has_its_key_and_title() {
        for part in DRAFT_PARTS {
            assert_eq!(DraftPart::parse(part.as_str()), Some(part));
            assert!(!part.title().is_empty());
        }
        assert_eq!(DraftPart::parse("closingNote"), None);
        assert_eq!(NOTICE_PARTS[0], DraftPart::OwnerNotice);
        assert!(NOTICES_TO_OTHERS
            .iter()
            .all(|part| NOTICE_PARTS.contains(part)));
    }
}
