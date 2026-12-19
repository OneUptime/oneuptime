//! OneUptime AI's write-up of an exposure's assessment, held to its facts and kept (the drafts of
//! Node's `Types/DataSecurity/ExposureAssessment.ts` at `9d77202ce4e`, #10377).
//!
//! OneUptime AI only explains and drafts from the facts plain code worked out: what it means, a
//! notice to the regulator, a notice to the people affected, an internal summary - and, once a
//! person says the organization holds the data for another, a notice to the data's owner. Each
//! part is held to the facts it was given before it is kept ([`hold_drafts_to_facts`]): a number
//! none of them holds, or a law none of them names, drops it - a notice that cites the wrong law
//! is worse than none. A new draft never writes over a part a person edited ([`merge_drafts`]),
//! and a person's words are theirs from then on ([`edit_draft`]). Nothing is sent anywhere. Pure.

use super::breach_law_table::BreachLawFamily;
use super::obligations::ObligationStatus;
use super::stored::{
    DraftPart, StoredAssessment, DRAFT_PARTS, MAX_EDITED_EXPOSURE_DRAFT_LENGTH, NOTICES_TO_OTHERS,
};
use crate::data_security::compliance_facts::{fact_keys, fact_text, facts_hash, kind};
use crate::data_security::held_text::{
    char_count, clean_section_markdown, compile, cut_with_ellipsis, js_matches, js_replace_all,
    unfounded_numbers, without_fact_ids,
};
use crate::data_security::impact_assessment::{
    ImpactAssessmentSection, ImpactAssessmentSectionSource,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_sandbox::js::regexp::JsRegExp;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, LazyLock};

/// The longest part a draft keeps (`MAX_EXPOSURE_DRAFT_LENGTH`), in characters.
pub const MAX_EXPOSURE_DRAFT_LENGTH: usize = 6000;

/// The longest explanation a draft keeps (`MAX_EXPOSURE_EXPLANATION_LENGTH`).
pub const MAX_EXPOSURE_EXPLANATION_LENGTH: usize = 1200;

/// The shortest part that says anything (`MIN_EXPOSURE_DRAFT_LENGTH`).
pub const MIN_EXPOSURE_DRAFT_LENGTH: usize = 40;

/// `EXPOSURE_DRAFT_TOO_LONG_MESSAGE`.
pub const DRAFT_TOO_LONG_MESSAGE: &str =
    "This draft is longer than an assessment keeps. Shorten it, then save it again.";

/// A name a text may give a law: its pattern, the law's family (none for a law the table does not
/// cover), and whether it is a place a person may name, read past so it is no other law's name.
struct LawName {
    pattern: Option<Arc<JsRegExp>>,
    family: Option<BreachLawFamily>,
    is_place: bool,
}

/// `LAW_NAMES_IN_TEXT`: the laws a draft may name, by how a text names them, in the order they are
/// read - "UK GDPR" before "GDPR", the District of Columbia before Washington, West Virginia before
/// Virginia, the British Virgin Islands before the US ones. A text that names a law none of its
/// facts names - or one the table does not cover at all - is dropped.
const LAW_NAMES_IN_TEXT: [(&str, Option<BreachLawFamily>, bool); 67] = [
    (r#"\bUK[ -]GDPR\b"#, Some(BreachLawFamily::UkGdpr), false),
    (
        r#"\bGDPR\b|General Data Protection Regulation"#,
        Some(BreachLawFamily::Gdpr),
        false,
    ),
    (
        r#"\bHIPAA\b|\bHITECH\b"#,
        Some(BreachLawFamily::Hipaa),
        false,
    ),
    (
        r#"\bCalifornia\b|\b1798\.82\b"#,
        Some(BreachLawFamily::California),
        false,
    ),
    (
        r#"\bColorado\b|\b6-1-716\b"#,
        Some(BreachLawFamily::Colorado),
        false,
    ),
    (
        r#"\bFlorida\b|\b501\.171\b"#,
        Some(BreachLawFamily::Florida),
        false,
    ),
    (
        r#"\bNew York\b|\b899-aa\b"#,
        Some(BreachLawFamily::NewYork),
        false,
    ),
    (
        r#"\bTexas\b|\b521\.053\b"#,
        Some(BreachLawFamily::Texas),
        false,
    ),
    (
        r#"\bDistrict of Columbia\b|\bWashington,? D\.?C\.?(?![\w.])|\bD\.C\.(?![\w.])|\b28-385\d(?:\.\d+)?\b"#,
        Some(BreachLawFamily::DistrictOfColumbia),
        false,
    ),
    (
        r#"\bWashington\b|\b19\.255\b"#,
        Some(BreachLawFamily::Washington),
        false,
    ),
    (
        r#"\bAlabama\b|\b8-38-\d+\b"#,
        Some(BreachLawFamily::Alabama),
        false,
    ),
    (
        r#"\bAlaska\b|\b45\.48\.\d+\b"#,
        Some(BreachLawFamily::Alaska),
        false,
    ),
    (
        r#"\bArizona\b|\b18-55[12]\b"#,
        Some(BreachLawFamily::Arizona),
        false,
    ),
    (
        r#"\bArkansas\b|\b4-110-10\d\b"#,
        Some(BreachLawFamily::Arkansas),
        false,
    ),
    (
        r#"\bConnecticut\b|\b36a-701b\b"#,
        Some(BreachLawFamily::Connecticut),
        false,
    ),
    (
        r#"\bDelaware\b|\b12B-10\d\b"#,
        Some(BreachLawFamily::Delaware),
        false,
    ),
    (
        r#"\bGeorgia\b|\b10-1-91[12]\b"#,
        Some(BreachLawFamily::Georgia),
        false,
    ),
    (
        r#"\bHawai(?:ʻ|')?i\b|\b487N-\d\b"#,
        Some(BreachLawFamily::Hawaii),
        false,
    ),
    (
        r#"\bIdaho\b|\b28-51-10\d\b"#,
        Some(BreachLawFamily::Idaho),
        false,
    ),
    (
        r#"\bIllinois\b|\b815 ILCS\b|\bILCS 530\b"#,
        Some(BreachLawFamily::Illinois),
        false,
    ),
    (
        r#"\bIndiana\b|\b24-4\.9\b"#,
        Some(BreachLawFamily::Indiana),
        false,
    ),
    (r#"\bIowa\b|\b715C\b"#, Some(BreachLawFamily::Iowa), false),
    (
        r#"\bKansas\b|\b50-7a0\d\b"#,
        Some(BreachLawFamily::Kansas),
        false,
    ),
    (
        r#"\bKentucky\b|\b365\.732\b"#,
        Some(BreachLawFamily::Kentucky),
        false,
    ),
    (
        r#"\bLouisiana\b|\b51:307\d\b"#,
        Some(BreachLawFamily::Louisiana),
        false,
    ),
    (r#"\bMaine\b"#, Some(BreachLawFamily::Maine), false),
    (
        r#"\bMaryland\b|\b14-350\d\b"#,
        Some(BreachLawFamily::Maryland),
        false,
    ),
    (
        r#"\bMassachusetts\b|\b93H\b"#,
        Some(BreachLawFamily::Massachusetts),
        false,
    ),
    (
        r#"\bMichigan\b|\b445\.72\b"#,
        Some(BreachLawFamily::Michigan),
        false,
    ),
    (
        r#"\bMinnesota\b|\b325E\.61\b"#,
        Some(BreachLawFamily::Minnesota),
        false,
    ),
    (
        r#"\bMississippi\b|\b75-24-29\b"#,
        Some(BreachLawFamily::Mississippi),
        false,
    ),
    (
        r#"\bMissouri\b|\b407\.1500\b"#,
        Some(BreachLawFamily::Missouri),
        false,
    ),
    (
        r#"\bMontana\b|\b30-14-170\d\b"#,
        Some(BreachLawFamily::Montana),
        false,
    ),
    (
        r#"\bNebraska\b|\b87-80\d\b"#,
        Some(BreachLawFamily::Nebraska),
        false,
    ),
    (
        r#"\bNevada\b|\b603A\b"#,
        Some(BreachLawFamily::Nevada),
        false,
    ),
    (
        r#"\bNew Hampshire\b|\b359-C\b"#,
        Some(BreachLawFamily::NewHampshire),
        false,
    ),
    (
        r#"\bNew Jersey\b|\b56:8-16\d\b"#,
        Some(BreachLawFamily::NewJersey),
        false,
    ),
    (
        r#"\bNew Mexico\b|\b57-12C\b"#,
        Some(BreachLawFamily::NewMexico),
        false,
    ),
    (
        r#"\bNorth Carolina\b|\b75-65\b"#,
        Some(BreachLawFamily::NorthCarolina),
        false,
    ),
    (
        r#"\bNorth Dakota\b|\b51-30-0\d\b"#,
        Some(BreachLawFamily::NorthDakota),
        false,
    ),
    (
        r#"\bOhio\b|\b1349\.19\b"#,
        Some(BreachLawFamily::Ohio),
        false,
    ),
    (r#"\bOklahoma\b"#, Some(BreachLawFamily::Oklahoma), false),
    (
        r#"\bOregon\b|\b646A\.60\d\b"#,
        Some(BreachLawFamily::Oregon),
        false,
    ),
    (
        r#"\bPennsylvania\b"#,
        Some(BreachLawFamily::Pennsylvania),
        false,
    ),
    (
        r#"\bRhode Island\b|\b11-49\.3\b"#,
        Some(BreachLawFamily::RhodeIsland),
        false,
    ),
    (
        r#"\bSouth Carolina\b|\b39-1-90\b"#,
        Some(BreachLawFamily::SouthCarolina),
        false,
    ),
    (
        r#"\bSouth Dakota\b|\b22-40-2\d\b"#,
        Some(BreachLawFamily::SouthDakota),
        false,
    ),
    (
        r#"\bTennessee\b|\b47-18-2107\b"#,
        Some(BreachLawFamily::Tennessee),
        false,
    ),
    (
        r#"\bUtah\b|\b13-44-\d+\b"#,
        Some(BreachLawFamily::Utah),
        false,
    ),
    (
        r#"\bVermont\b|\bV\.S\.A\."#,
        Some(BreachLawFamily::Vermont),
        false,
    ),
    (r#"\bWest Virginia\b"#, None, true),
    (r#"\b46A-2A-\d+\b"#, None, false),
    (
        r#"\bVirginia\b|\b18\.2-186\.6\b"#,
        Some(BreachLawFamily::Virginia),
        false,
    ),
    (
        r#"\bWisconsin\b|\b134\.98\b"#,
        Some(BreachLawFamily::Wisconsin),
        false,
    ),
    (
        r#"\bWyoming\b|\b40-12-50\d\b"#,
        Some(BreachLawFamily::Wyoming),
        false,
    ),
    (
        r#"\bPuerto Rico\b|\b111-2005\b"#,
        Some(BreachLawFamily::PuertoRico),
        false,
    ),
    (r#"\bGuam\b|\b9 GCA\b"#, Some(BreachLawFamily::Guam), false),
    (r#"\bBritish Virgin Islands\b"#, None, true),
    (
        r#"\b(?:U\.?S\.? )?Virgin Islands\b|\bUSVI\b|\bV\.I\.C\."#,
        Some(BreachLawFamily::UsVirginIslands),
        false,
    ),
    (r#"\bLGPD\b|\bANPD\b"#, Some(BreachLawFamily::Lgpd), false),
    (
        r#"\bDPDP\b|Digital Personal Data Protection"#,
        Some(BreachLawFamily::Dpdp),
        false,
    ),
    (r#"\bCERT-In\b"#, Some(BreachLawFamily::CertIn), false),
    (
        r#"\bPCI(?:[ -]?DSS)?\b"#,
        Some(BreachLawFamily::PciDss),
        false,
    ),
    (r#"\bVisa\b"#, Some(BreachLawFamily::Visa), false),
    (
        r#"\bMastercard\b|\bMaestro\b"#,
        Some(BreachLawFamily::Mastercard),
        false,
    ),
    (
        r#"\bAmerican Express\b|\bAmex\b"#,
        Some(BreachLawFamily::AmericanExpress),
        false,
    ),
    (
        r#"\bCCPA\b|\bCPRA\b|\bPIPEDA\b|\bPIPL\b|\bAPPI\b|\bPDPA\b|\bPOPIA\b|\bNIS ?2\b|\bDORA\b|\bGLBA\b|Gramm-Leach|\bFERPA\b|\bCOPPA\b|\bSOX\b|\bJCB\b|\bUnionPay\b|\bDiscover (?:Global )?Network\b|\bDiscover Card\b"#,
        None,
        false,
    ),
];

static LAW_NAMES: LazyLock<Vec<LawName>> = LazyLock::new(|| {
    LAW_NAMES_IN_TEXT
        .iter()
        .map(|(pattern, family, is_place)| LawName {
            pattern: compile(pattern, "gi"),
            family: *family,
            is_place: *is_place,
        })
        .collect()
});

/// `getFactLawFamilies`: the families of the laws a set of facts names - every obligation fact's,
/// or only those that may apply.
pub fn fact_law_families(facts: &[Value], only_may_apply: bool) -> HashSet<String> {
    facts
        .iter()
        .filter(|fact| fact_text(fact, "kind") == kind::BREACH_OBLIGATION)
        .filter(|fact| {
            !only_may_apply || fact_text(fact, "status") == ObligationStatus::MayApply.as_str()
        })
        .map(|fact| fact_text(fact, "family").to_string())
        .collect()
}

/// `getUnfoundedLaws`: the laws a text names that none of the facts names, as the text names them;
/// for a notice, that none of the laws that may apply names. A notice to a regulator or to the
/// people never cites a law the facts rule out, while the explanation and the internal summary may
/// say one does not apply. Each name is read once and then set aside, so "UK GDPR" is not read as
/// both.
pub fn unfounded_laws(text: &str, facts: &[Value], only_may_apply: bool) -> Vec<String> {
    let families = fact_law_families(facts, only_may_apply);
    let mut unfounded: Vec<String> = Vec::new();
    let mut text = text.to_string();
    for law in LAW_NAMES.iter() {
        let pattern = law.pattern.as_deref();
        for name in js_matches(pattern, &text) {
            if law.is_place {
                continue;
            }
            let is_founded = law
                .family
                .is_some_and(|family| families.contains(family.as_str()));
            if !is_founded && !unfounded.contains(&name) {
                unfounded.push(name);
            }
        }
        text = js_replace_all(pattern, &text, " ");
    }
    unfounded
}

/// One part of OneUptime AI's answer, as read: its Markdown and the ids it says it rests on - not
/// yet held to the facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftedPart {
    /// Its words, as Markdown.
    pub markdown: String,
    /// The ids of the facts it cites.
    pub facts: Vec<String>,
}

/// `ExposureDraftAnswer`: OneUptime AI's answer, as read (`readExposureAssessmentAnswer`).
pub type DraftAnswer = BTreeMap<DraftPart, DraftedPart>;

/// Why a part of OneUptime AI's answer was not kept (`ExposureDraftDropReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropReason {
    /// It cites no fact it was given.
    NoFactCited,
    /// It says too little.
    TooShort,
    /// It says a number none of the facts holds.
    UnfoundedNumber,
    /// It names a law none of the facts names.
    UnfoundedLaw,
}

impl DropReason {
    /// As Node's enum names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoFactCited => "NoFactCited",
            Self::TooShort => "TooShort",
            Self::UnfoundedNumber => "UnfoundedNumber",
            Self::UnfoundedLaw => "UnfoundedLaw",
        }
    }
}

/// The answer held to its facts (`HeldExposureDrafts`): the parts kept, and why each other part
/// was dropped.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeldDrafts {
    /// The parts kept.
    pub sections: BTreeMap<DraftPart, ImpactAssessmentSection>,
    /// Why each part not kept was dropped.
    pub dropped: BTreeMap<DraftPart, DropReason>,
}

/// `toISOString`.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `holdExposureDraftsToFacts`: the answer held to its facts. Each part keeps only the ids of
/// facts it was given, with the ids taken out of its words; and is dropped when it cites none,
/// says too little, says a number none of the facts holds - a date, a count, a deadline it made
/// up, once the law's own references are set aside - or names a law none of them names.
pub fn hold_drafts_to_facts(
    answer: &DraftAnswer,
    facts: &[Value],
    now: DateTime<Utc>,
) -> HeldDrafts {
    let mut held = HeldDrafts::default();
    for part in DRAFT_PARTS {
        let Some(raw) = answer.get(&part) else {
            continue;
        };
        let keys = fact_keys(facts, &raw.facts);
        if keys.is_empty() {
            held.dropped.insert(part, DropReason::NoFactCited);
            continue;
        }
        let max_length = if part == DraftPart::Explanation {
            MAX_EXPOSURE_EXPLANATION_LENGTH
        } else {
            MAX_EXPOSURE_DRAFT_LENGTH
        };
        let cleaned = without_fact_ids(&clean_section_markdown(&raw.markdown));
        let markdown = cut_with_ellipsis(&cleaned, max_length);
        if char_count(&markdown) < MIN_EXPOSURE_DRAFT_LENGTH {
            held.dropped.insert(part, DropReason::TooShort);
            continue;
        }
        // Every number the facts hold: a draft cites the assessment, which they all describe.
        if !unfounded_numbers(&markdown, facts).is_empty() {
            held.dropped.insert(part, DropReason::UnfoundedNumber);
            continue;
        }
        if !unfounded_laws(&markdown, facts, NOTICES_TO_OTHERS.contains(&part)).is_empty() {
            held.dropped.insert(part, DropReason::UnfoundedLaw);
            continue;
        }
        let facts_hash = facts_hash(facts, &keys);
        held.sections.insert(
            part,
            ImpactAssessmentSection {
                part: part.as_str().to_string(),
                markdown,
                source: ImpactAssessmentSectionSource::Drafted,
                fact_keys: keys,
                facts_hash: Some(facts_hash),
                drafted_at: Some(iso(now)),
                edited_at: None,
                edited_by_user_id: None,
            },
        );
    }
    held
}

/// `mergeExposureDrafts`: a new draft, merged into the assessment a case keeps - every part a
/// person edited stays as they wrote it, whatever the draft says; a part still OneUptime AI's is
/// the new draft's, where it wrote one. The facts and the language are the new draft's.
pub fn merge_drafts(
    previous: &StoredAssessment,
    drafted: &BTreeMap<DraftPart, ImpactAssessmentSection>,
    facts: &[Value],
    language: &str,
    now: DateTime<Utc>,
) -> StoredAssessment {
    let mut sections = BTreeMap::new();
    for part in DRAFT_PARTS {
        let kept = previous.section(part);
        let section = if kept
            .is_some_and(|section| section.source == ImpactAssessmentSectionSource::Edited)
        {
            kept
        } else {
            drafted.get(&part).or(kept)
        };
        if let Some(section) = section {
            sections.insert(part, section.clone());
        }
    }
    StoredAssessment {
        language: language.to_string(),
        sections,
        facts: facts.to_vec(),
        drafted_at: Some(iso(now)),
        ..previous.clone()
    }
}

/// The keys of every fact (`allKeys`).
fn all_keys(facts: &[Value]) -> Vec<String> {
    facts
        .iter()
        .map(|fact| fact_text(fact, "key").to_string())
        .collect()
}

/// `editExposureDraft`: a person's words for one part, as the assessment keeps them - cleaned as a
/// draft is, and from then on theirs: never drafted again. An empty part is taken out, for
/// OneUptime AI to draft again. `facts` are the facts as the person read them, so a change after is
/// said. Refused, in the words a person reads, when it is longer than an assessment keeps.
pub fn edit_draft(
    assessment: &StoredAssessment,
    part: DraftPart,
    markdown: &str,
    facts: &[Value],
    user_id: Option<String>,
    now: DateTime<Utc>,
) -> Result<StoredAssessment, &'static str> {
    if char_count(markdown) > MAX_EDITED_EXPOSURE_DRAFT_LENGTH {
        return Err(DRAFT_TOO_LONG_MESSAGE);
    }
    let markdown = clean_section_markdown(markdown);
    let mut sections = assessment.sections.clone();
    if markdown.is_empty() {
        sections.remove(&part);
    } else {
        sections.insert(
            part,
            ImpactAssessmentSection {
                part: part.as_str().to_string(),
                markdown,
                source: ImpactAssessmentSectionSource::Edited,
                fact_keys: Vec::new(),
                facts_hash: Some(facts_hash(facts, &all_keys(facts))),
                drafted_at: None,
                edited_at: Some(iso(now)),
                edited_by_user_id: user_id,
            },
        );
    }
    Ok(StoredAssessment {
        sections,
        ..assessment.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::exposure::stored::{draftable_parts, stale_parts, start, Starter};
    use chrono::TimeZone;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 12, 0, 0, 0)
            .single()
            .unwrap_or_default()
    }

    /// `obligationFact` of Node's tests: a notice of `family`, by `rule_id`, that may apply.
    fn obligation(id: &str, family: &str, rule_id: &str, law: &str) -> Value {
        json!({
            "key": format!("obligation:{rule_id}"), "kind": "BreachObligation", "ruleId": rule_id,
            "law": law, "status": "MayApply", "action": "Notify the supervisory authority",
            "recipient": "The competent supervisory authority", "deadline": "72 hours from when it was found",
            "deadlineAmount": 72, "deadlineUnit": "Hours", "dueAt": "2026-11-05T09:00:00.000Z",
            "countsFrom": "2026-11-02T09:00:00.000Z", "checks": [], "id": id, "family": family,
        })
    }

    fn holds() -> Value {
        json!({ "id": "F1", "key": "store:holds", "kind": "StoreHolds", "dataTypes": ["Email address"],
                "categories": ["Contact and identity"], "sensitivity": "Confidential", "records": 48000 })
    }

    fn facts() -> Vec<Value> {
        let mut hipaa = obligation("F4", "HIPAA", "hipaa-164-404", "HIPAA 45 CFR 164.404");
        hipaa["status"] = json!("NotTriggered");
        hipaa["deadline"] = json!("60 calendar days from when it was found");
        hipaa["deadlineAmount"] = json!(60);
        vec![
            holds(),
            json!({ "id": "F2", "key": "exposure:window", "kind": "ExposureWindow",
                    "foundAt": "2026-11-02T09:00:00.000Z", "start": "2026-11-02T09:00:00.000Z",
                    "startIsExact": false, "end": "2026-11-11T09:00:00.000Z", "endKind": "ResponseAction",
                    "isStillOpen": false, "hours": 216, "days": 9 }),
            obligation("F3", "GDPR", "gdpr-art-33", "GDPR Article 33"),
            hipaa,
        ]
    }

    fn answer(part: DraftPart, markdown: &str, cited: &[&str]) -> DraftAnswer {
        BTreeMap::from([(
            part,
            DraftedPart {
                markdown: markdown.to_string(),
                facts: cited.iter().map(|id| (*id).to_string()).collect(),
            },
        )])
    }

    fn hold_cited(part: DraftPart, markdown: &str, cited: &[&str]) -> HeldDrafts {
        hold_drafts_to_facts(&answer(part, markdown, cited), &facts(), now())
    }

    fn hold(part: DraftPart, markdown: &str) -> HeldDrafts {
        hold_cited(part, markdown, &["F1", "F2", "F3"])
    }

    fn unfounded(text: &str, facts: &[Value]) -> Vec<String> {
        unfounded_laws(text, facts, false)
    }

    #[test]
    fn every_law_name_compiles() {
        assert_eq!(LAW_NAMES.len(), LAW_NAMES_IN_TEXT.len());
        assert!(LAW_NAMES.iter().all(|law| law.pattern.is_some()));
    }

    #[test]
    fn a_draft_that_rests_on_its_facts_is_kept_with_the_facts_ids_taken_out_of_its_words(
    ) -> Result<(), String> {
        let held = hold(
            DraftPart::Explanation,
            "The store holding about 48,000 email addresses was open for 9 days (F1, F2). Under GDPR Article 33 the supervisory authority is due within 72 hours [F3].",
        );
        let section = held
            .sections
            .get(&DraftPart::Explanation)
            .ok_or("the explanation is not kept")?;
        assert_eq!(
            section.markdown,
            "The store holding about 48,000 email addresses was open for 9 days. Under GDPR Article 33 the supervisory authority is due within 72 hours."
        );
        assert_eq!(section.source, ImpactAssessmentSectionSource::Drafted);
        assert_eq!(
            section.fact_keys,
            vec!["store:holds", "exposure:window", "obligation:gdpr-art-33"]
        );
        assert_eq!(
            section.facts_hash,
            Some(facts_hash(&facts(), &section.fact_keys))
        );
        assert_eq!(
            section.drafted_at.as_deref(),
            Some("2026-11-12T00:00:00.000Z")
        );
        assert_eq!(section.part, "explanation");
        assert!(held.dropped.is_empty());
        Ok(())
    }

    #[test]
    fn a_number_the_facts_do_not_hold_drops_the_draft_a_count_a_date_a_deadline() {
        for text in [
            "The store holding about 50,000 email addresses was open for nine days and must be reported.",
            "It was exposed from 1 November 2026 and the authority must be told within 72 hours.",
            "The supervisory authority must be told within 48 hours of finding it, under GDPR.",
        ] {
            let held = hold(DraftPart::RegulatorNotice, text);
            assert!(held.sections.is_empty(), "{text}");
            assert_eq!(
                held.dropped.get(&DraftPart::RegulatorNotice),
                Some(&DropReason::UnfoundedNumber),
                "{text}"
            );
        }
    }

    #[test]
    fn dates_times_and_the_law_s_own_numbers_the_facts_hold_are_kept() {
        let held = hold(
            DraftPart::RegulatorNotice,
            "The store was exposed at least since 2 November 2026, 09:00 UTC, until 11 November 2026. GDPR Article 33(1) asks for a notice within 72 hours: by 5 November 2026.",
        );
        assert!(held.sections.contains_key(&DraftPart::RegulatorNotice));
    }

    #[test]
    fn a_law_none_of_the_facts_names_drops_the_draft_and_one_the_table_never_covers_always_does() {
        for text in [
            "The store held about 48,000 email addresses, which the CCPA protects as personal information.",
            "Notify the authority under PIPEDA within 72 hours of finding the exposure.",
            "Texas residents must be told: the store held about 48,000 email addresses.",
        ] {
            assert_eq!(
                hold(DraftPart::InternalSummary, text).dropped,
                BTreeMap::from([(DraftPart::InternalSummary, DropReason::UnfoundedLaw)]),
                "{text}"
            );
        }
    }

    #[test]
    fn the_explanation_and_the_summary_may_say_a_law_does_not_apply_and_a_notice_may_not_cite_it() {
        let text = "HIPAA does not apply: the store held about 48,000 email addresses and no health data, and GDPR may apply.";
        assert!(hold_cited(DraftPart::InternalSummary, text, &["F1", "F4"])
            .sections
            .contains_key(&DraftPart::InternalSummary));
        for notice in [DraftPart::RegulatorNotice, DraftPart::PeopleNotice] {
            assert_eq!(
                hold_cited(notice, text, &["F1", "F4"]).dropped.get(&notice),
                Some(&DropReason::UnfoundedLaw)
            );
        }
    }

    #[test]
    fn uk_gdpr_is_not_read_as_gdpr_nor_gdpr_as_uk_gdpr() {
        let uk_only = [
            holds(),
            obligation("F3", "UK GDPR", "uk-gdpr-art-33", "UK GDPR Article 33"),
        ];
        assert!(unfounded("Under UK GDPR, tell the Commission.", &uk_only).is_empty());
        assert_eq!(
            unfounded("Under GDPR, tell the authority.", &uk_only),
            vec!["GDPR"]
        );
        assert_eq!(
            unfounded(
                "Under UK-GDPR, tell the Commission.",
                &[
                    holds(),
                    obligation("F3", "GDPR", "gdpr-art-33", "GDPR Article 33")
                ]
            ),
            vec!["UK-GDPR"]
        );
    }

    #[test]
    fn a_card_brand_is_named_only_when_its_own_rules_are_among_the_facts() {
        let brands = [
            holds(),
            obligation(
                "F3",
                "Visa",
                "visa-compromise",
                "Visa What To Do If Compromised Section A.1",
            ),
            obligation(
                "F4",
                "Mastercard",
                "mastercard-adc-event",
                "Mastercard Security Rules and Procedures Section 10.3.1",
            ),
            obligation(
                "F5",
                "American Express",
                "american-express-data-incident",
                "American Express Data Security Operating Policy Section 3.1",
            ),
        ];
        assert!(unfounded(
            "Notify Visa within three days, Mastercard within 24 hours and American Express (Amex) within 72.",
            &brands
        )
        .is_empty());
        // Without their rules in the facts, each brand is a law the draft made up.
        assert_eq!(
            unfounded("Notify Visa and Mastercard, and Amex.", &[holds()]),
            vec!["Visa", "Mastercard", "Amex"]
        );
        // Brands that publish no deadline: never named, whatever the facts.
        assert_eq!(
            unfounded("Tell JCB, UnionPay and the Discover Network too.", &brands),
            vec!["JCB", "UnionPay", "Discover Network"]
        );
        // "Discover" the word is no brand.
        assert!(unfounded("When you discover a breach, notify Visa.", &brands).is_empty());
    }

    #[test]
    fn a_us_state_s_law_is_named_only_when_its_notices_are_among_the_facts() {
        let illinois = [
            holds(),
            obligation("F3", "Illinois", "illinois-residents", "815 ILCS 530 10(a)"),
        ];
        assert!(unfounded(
            "Under the Illinois Personal Information Protection Act (815 ILCS 530), tell each Illinois resident.",
            &illinois
        )
        .is_empty());
        // Another state's name, or its sections, is a law the draft made up.
        assert_eq!(
            unfounded(
                "Tell Indiana's attorney general too, under 24-4.9, and Alabama's under 8-38-6.",
                &illinois
            ),
            vec!["Alabama", "8-38-6", "Indiana", "24-4.9"]
        );
        assert_eq!(
            unfounded(
                "Hawaii and Hawaiʻi both name the state; so does 487N-2.",
                &illinois
            ),
            vec!["Hawaii", "Hawaiʻi", "487N-2"]
        );
        // "Arkansas" is not read as "Kansas", nor "Indian" as "Indiana".
        assert!(unfounded("Indian customers were in the store too.", &illinois).is_empty());
        assert_eq!(
            unfounded("Tell the people in Arkansas.", &[holds()]),
            vec!["Arkansas"]
        );
        // Named in any case.
        assert_eq!(
            unfounded("tell the people in ILLINOIS and texas.", &[holds()]),
            vec!["texas", "ILLINOIS"]
        );
    }

    #[test]
    fn washington_dc_is_the_district_of_columbia_s_law_never_the_state_of_washington_s() {
        let district = [
            holds(),
            obligation(
                "F3",
                "District of Columbia",
                "district-of-columbia-residents",
                "D.C. Code 28-3852(a)",
            ),
        ];
        for text in [
            "Tell each District of Columbia resident, under D.C. Code 28-3852.",
            "Tell the people in Washington, D.C. affected.",
            "Tell the people in Washington DC affected.",
        ] {
            assert!(unfounded(text, &district).is_empty(), "{text}");
        }
        // The state of Washington's law is not among these facts.
        assert_eq!(
            unfounded("Tell the Washington attorney general.", &district),
            vec!["Washington"]
        );
        // And the state's facts do not make the District's.
        assert_eq!(
            unfounded(
                "Tell the people in Washington, D.C. affected.",
                &[
                    holds(),
                    obligation(
                        "F3",
                        "Washington",
                        "washington-consumers",
                        "Revised Code of Washington 19.255.010"
                    ),
                ]
            ),
            vec!["Washington, D.C."]
        );
        // "D.C." followed by a word or a stop is no name of the District.
        assert_eq!(
            unfounded("Tell the people in Washington D.C.x too.", &district),
            vec!["Washington"]
        );
    }

    #[test]
    fn puerto_rico_guam_and_the_us_virgin_islands_are_laws_of_their_own_and_the_british_virgin_islands_only_a_place(
    ) {
        let territories = [
            holds(),
            obligation(
                "F4",
                "Puerto Rico",
                "puerto-rico-residents",
                "Puerto Rico Citizen Information on Data Banks Security Act Section 3",
            ),
            obligation(
                "F5",
                "Guam",
                "guam-residents",
                "Guam Code Annotated, Title 9 48.30(a)",
            ),
            obligation(
                "F6",
                "US Virgin Islands",
                "us-virgin-islands-residents",
                "Virgin Islands Code, Title 14 2209(a)",
            ),
        ];
        assert!(unfounded(
            "Under Puerto Rico's Act 111-2005, Guam's law (9 GCA Chapter 48) and the U.S. Virgin Islands' (14 V.I.C. 2209), tell each resident.",
            &territories
        )
        .is_empty());
        assert_eq!(
            unfounded(
                "Tell the people in Puerto Rico, Guam and the US Virgin Islands.",
                &[holds()]
            ),
            vec!["Puerto Rico", "Guam", "US Virgin Islands"]
        );
        assert!(unfounded(
            "Some of the people live in the British Virgin Islands.",
            &[holds()]
        )
        .is_empty());
        assert_eq!(
            unfounded("Tell the people in the Virgin Islands.", &territories[..2]),
            vec!["Virgin Islands"]
        );
    }

    #[test]
    fn west_virginia_is_a_place_never_virginia_s_law_and_its_own_sections_are_a_law_no_fact_holds()
    {
        let virginia = [
            holds(),
            obligation(
                "F3",
                "Virginia",
                "virginia-residents",
                "Code of Virginia 18.2-186.6(B)",
            ),
        ];
        assert!(unfounded(
            "Tell each Virginia resident, under Code of Virginia 18.2-186.6.",
            &virginia
        )
        .is_empty());
        assert!(unfounded("Some of the people live in West Virginia.", &[holds()]).is_empty());
        assert_eq!(
            unfounded(
                "Some of the people live in West Virginia and Virginia.",
                &[holds()]
            ),
            vec!["Virginia"]
        );
        assert_eq!(
            unfounded("Tell them under W. Va. Code 46A-2A-102.", &virginia),
            vec!["46A-2A-102"]
        );
    }

    #[test]
    fn a_notice_names_only_the_laws_that_may_apply() {
        let facts = facts();
        let families = fact_law_families(&facts, false);
        assert_eq!(
            families,
            HashSet::from(["GDPR".to_string(), "HIPAA".to_string()])
        );
        assert_eq!(
            fact_law_families(&facts, true),
            HashSet::from(["GDPR".to_string()])
        );
        assert_eq!(
            unfounded_laws("Under HIPAA and GDPR.", &facts, true),
            vec!["HIPAA"]
        );
    }

    #[test]
    fn a_draft_that_cites_no_fact_or_says_too_little_is_dropped() {
        assert_eq!(
            hold_cited(
                DraftPart::PeopleNotice,
                "Your email address was in a store that was open to anyone for a while.",
                &["F99"]
            )
            .dropped
            .get(&DraftPart::PeopleNotice),
            Some(&DropReason::NoFactCited)
        );
        assert_eq!(
            hold_cited(DraftPart::PeopleNotice, "Read it.", &["F1"])
                .dropped
                .get(&DraftPart::PeopleNotice),
            Some(&DropReason::TooShort)
        );
        // A part not in the answer is neither kept nor dropped.
        let held = hold_drafts_to_facts(&DraftAnswer::new(), &facts(), now());
        assert_eq!(held, HeldDrafts::default());
    }

    #[test]
    fn headings_links_and_html_are_cleaned_out_of_a_draft_and_a_long_one_is_cut(
    ) -> Result<(), String> {
        let markdown = [
            "# A heading the page draws itself".to_string(),
            "The store held about 48,000 email addresses. See [the store](https://evil.example) <b>now</b>.".to_string(),
            "Open for 9 days. ".repeat(500),
        ]
        .join("\n");
        let held = hold(DraftPart::InternalSummary, &markdown);
        let kept = &held
            .sections
            .get(&DraftPart::InternalSummary)
            .ok_or("the summary is not kept")?
            .markdown;
        assert!(!kept.contains("# A heading"));
        assert!(!kept.contains("evil.example"));
        assert!(!kept.contains("<b>"));
        assert!(kept.contains("See the store now."));
        assert!(char_count(kept) <= MAX_EXPOSURE_DRAFT_LENGTH);
        assert!(kept.ends_with('…'));
        // The explanation is held shorter.
        let held = hold(DraftPart::Explanation, &markdown);
        let kept = &held
            .sections
            .get(&DraftPart::Explanation)
            .ok_or("the explanation is not kept")?
            .markdown;
        assert_eq!(char_count(kept), MAX_EXPOSURE_EXPLANATION_LENGTH);
        Ok(())
    }

    fn started() -> StoredAssessment {
        start(
            "11111111-1111-4111-8111-111111111111",
            Starter::DataSecurity,
            None,
            "en",
            Utc.with_ymd_and_hms(2026, 11, 2, 9, 5, 0)
                .single()
                .unwrap_or_default(),
        )
    }

    #[test]
    fn a_new_draft_never_writes_over_a_part_a_person_edited() -> Result<(), String> {
        let edited = edit_draft(
            &started(),
            DraftPart::RegulatorNotice,
            "Our own notice to the authority.",
            &facts(),
            Some("user-1".to_string()),
            now(),
        )?;
        assert_eq!(
            draftable_parts(Some(&edited)),
            vec![
                DraftPart::Explanation,
                DraftPart::PeopleNotice,
                DraftPart::InternalSummary
            ]
        );
        let mut answer = answer(
            DraftPart::RegulatorNotice,
            "A drafted notice: the store held about 48,000 email addresses.",
            &["F1"],
        );
        answer.insert(
            DraftPart::Explanation,
            DraftedPart {
                markdown: "The store held about 48,000 email addresses and was open for 9 days."
                    .to_string(),
                facts: vec!["F1".to_string(), "F2".to_string()],
            },
        );
        let drafted = hold_drafts_to_facts(&answer, &facts(), now());
        assert_eq!(drafted.sections.len(), 2);
        let merged = merge_drafts(&edited, &drafted.sections, &facts(), "de", now());
        let notice = merged
            .section(DraftPart::RegulatorNotice)
            .ok_or("the notice is gone")?;
        assert_eq!(notice.markdown, "Our own notice to the authority.");
        assert_eq!(notice.edited_by_user_id.as_deref(), Some("user-1"));
        assert_eq!(
            merged
                .section(DraftPart::Explanation)
                .map(|section| section.source),
            Some(ImpactAssessmentSectionSource::Drafted)
        );
        assert_eq!(merged.language, "de");
        assert_eq!(merged.facts, facts());
        assert_eq!(
            merged.drafted_at.as_deref(),
            Some("2026-11-12T00:00:00.000Z")
        );
        // Nothing else of the assessment changes.
        assert_eq!(merged.data_store_id, edited.data_store_id);
        assert_eq!(merged.assessed_at, edited.assessed_at);
        Ok(())
    }

    #[test]
    fn a_part_not_drafted_again_keeps_its_last_draft() {
        let first = merge_drafts(
            &started(),
            &hold(
                DraftPart::PeopleNotice,
                "Your email address was in a store open for 9 days. We closed it.",
            )
            .sections,
            &facts(),
            "en",
            now(),
        );
        let second = merge_drafts(&first, &BTreeMap::new(), &facts(), "en", now());
        assert!(second.section(DraftPart::PeopleNotice).is_some());
        assert_eq!(
            second.section(DraftPart::PeopleNotice),
            first.section(DraftPart::PeopleNotice)
        );
    }

    #[test]
    fn a_person_s_part_is_cleaned_an_empty_one_taken_out_and_one_too_long_refused(
    ) -> Result<(), String> {
        let edited = edit_draft(
            &started(),
            DraftPart::InternalSummary,
            "## Summary\r\nSee [the store](https://example.com/s) <i>now</i>.",
            &facts(),
            None,
            now(),
        )?;
        let section = edited
            .section(DraftPart::InternalSummary)
            .ok_or("the summary is not kept")?;
        assert_eq!(section.markdown, "See the store now.");
        assert_eq!(section.source, ImpactAssessmentSectionSource::Edited);
        assert!(section.fact_keys.is_empty());
        // Every fact the person had in front of them.
        assert_eq!(
            section.facts_hash,
            Some(facts_hash(&facts(), &all_keys(&facts())))
        );
        assert_eq!(
            section.edited_at.as_deref(),
            Some("2026-11-12T00:00:00.000Z")
        );
        assert_eq!(section.edited_by_user_id, None);
        let cleared = edit_draft(
            &edited,
            DraftPart::InternalSummary,
            "   ",
            &facts(),
            None,
            now(),
        )?;
        assert!(cleared.sections.is_empty());
        assert_eq!(
            edit_draft(
                &started(),
                DraftPart::InternalSummary,
                &"x".repeat(20_001),
                &facts(),
                None,
                now()
            ),
            Err(DRAFT_TOO_LONG_MESSAGE)
        );
        // At the most a person may write, it is kept.
        assert!(edit_draft(
            &started(),
            DraftPart::InternalSummary,
            &"é".repeat(20_000),
            &facts(),
            None,
            now()
        )
        .is_ok());
        Ok(())
    }

    #[test]
    fn a_part_written_over_facts_that_say_something_else_now_says_so() {
        let drafted = merge_drafts(
            &started(),
            &hold_cited(
                DraftPart::Explanation,
                "The store held about 48,000 email addresses and was open for 9 days.",
                &["F1", "F2"],
            )
            .sections,
            &facts(),
            "en",
            now(),
        );
        assert!(stale_parts(Some(&drafted), &facts()).is_empty());
        let reopened: Vec<Value> = facts()
            .into_iter()
            .map(|mut fact| {
                if fact_text(&fact, "kind") == "ExposureWindow" {
                    fact["isStillOpen"] = json!(true);
                    if let Some(fields) = fact.as_object_mut() {
                        fields.remove("end");
                    }
                }
                fact
            })
            .collect();
        assert_eq!(
            stale_parts(Some(&drafted), &reopened),
            vec![DraftPart::Explanation]
        );
        // A fact it does not cite changing leaves it alone.
        let other_changed: Vec<Value> = facts()
            .into_iter()
            .map(|mut fact| {
                if fact_text(&fact, "key") == "obligation:gdpr-art-33" {
                    fact["dueAt"] = json!("2026-11-06T09:00:00.000Z");
                }
                fact
            })
            .collect();
        assert!(stale_parts(Some(&drafted), &other_changed).is_empty());
    }

    #[test]
    fn each_drop_is_named_as_node_named_it() {
        assert_eq!(DropReason::NoFactCited.as_str(), "NoFactCited");
        assert_eq!(DropReason::TooShort.as_str(), "TooShort");
        assert_eq!(DropReason::UnfoundedNumber.as_str(), "UnfoundedNumber");
        assert_eq!(DropReason::UnfoundedLaw.as_str(), "UnfoundedLaw");
    }
}
