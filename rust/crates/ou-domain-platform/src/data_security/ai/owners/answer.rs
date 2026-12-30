//! OneUptime AI's answer about who owns a store, held to its evidence (Node's
//! `Utils/DataSecurity/DataStoreOwnerAnswer.ts` at `9d77202ce4e`).
//!
//! OneUptime AI is told the store, the candidates the evidence names - a team by its name, a
//! person only as "P1" - and each piece of evidence by its id. Nothing it answers is taken on its
//! word:
//!
//! - an owner that is no candidate - one it made up - is dropped, and so is evidence that is not
//!   the store's;
//! - every owner kept rests on evidence that names it: the evidence it cited that does, or else
//!   every piece that does;
//! - where it says the evidence disagrees, it is at most Low sure, so a person looks before
//!   approving;
//! - its sentences name the candidates by reference only ("{T1}"), and are written with their
//!   names here, so a person's name or email never reaches it.

use super::proposal::{
    Candidate, Confidence, Evidence, CONFIDENCES, MAX_PROPOSED_OWNERS, MAX_REASON_LENGTH,
};
use crate::data_security::ai::strict_answer::is_js_space;
use ou_database_agent::js::{js_trim, utf16_len, utf16_prefix};
use ou_sandbox::js::regexp::JsRegExp;
use serde_json::Value;

/// The answer as OneUptime AI gives it (`DataStoreOwnerAnswer`), read strictly first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerAnswer {
    /// The refs of the owners it picked.
    pub owners: Vec<String>,
    /// The ids of the evidence they rest on.
    pub rests_on: Vec<String>,
    /// How sure it is.
    pub confidence: String,
    /// Why, in one sentence.
    pub reason: String,
    /// Where the evidence disagrees.
    pub disagreement: String,
}

impl OwnerAnswer {
    /// The answer of a strictly read object.
    pub fn of(value: &Value) -> Self {
        let texts = |key: &str| -> Vec<String> {
            value
                .get(key)
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        };
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Self {
            owners: texts("owners"),
            rests_on: texts("restsOn"),
            confidence: text("confidence"),
            reason: text("reason"),
            disagreement: text("disagreement"),
        }
    }
}

/// What is left of the answer (`HeldDataStoreOwnerAnswer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeldAnswer {
    /// The owners it picked that the evidence supports.
    Owners {
        /// Each one of the candidates.
        owners: Vec<Candidate>,
        /// The evidence they rest on, by id.
        rests_on: Vec<String>,
        /// How sure it is.
        confidence: Confidence,
        /// Why, the candidates by their names.
        reason: String,
        /// Where the evidence disagrees, the same way.
        disagreement: String,
        /// The owners it named that are no candidate: dropped.
        invented_owners: Vec<String>,
        /// The evidence it named that is not the store's: dropped.
        invented_evidence: Vec<String>,
    },
    /// No owner: why, as a decision's detail code.
    Nothing {
        /// "no-owner-named" or "evidence-disagrees".
        detail: &'static str,
        /// The owners it named that are no candidate.
        invented_owners: Vec<String>,
        /// The evidence it named that is not the store's.
        invented_evidence: Vec<String>,
    },
}

/// `readRef`: a ref or an id as it is compared - its braces left out, upper case.
fn read_ref(value: &str) -> String {
    let text = js_trim(value);
    let text = text.strip_prefix('{').unwrap_or(text);
    let text = text.strip_suffix('}').unwrap_or(text);
    js_trim(text).to_uppercase()
}

/// `confidenceOf`.
fn confidence_of(value: &str) -> Confidence {
    let folded = js_trim(value).to_lowercase();
    CONFIDENCES
        .into_iter()
        .find(|confidence| confidence.as_str().to_lowercase() == folded)
        .unwrap_or(Confidence::Low)
}

/// `text.replace(/\s+/g, " ")` and the like, for a few fixed patterns.
fn replace_all(text: &str, pattern: &str, with: &str) -> String {
    let Ok(regex) = JsRegExp::compile(pattern, "g") else {
        return text.to_string();
    };
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for found in regex.find_all(text) {
        out.push_str(&text[at..found.byte_start]);
        out.push_str(&ou_sandbox::js::regexp::expand_replacement(
            with, text, &found,
        ));
        at = found.byte_end;
    }
    out.push_str(&text[at..]);
    out
}

/// `writeOwnerSentence`: a sentence of OneUptime AI's, with each candidate's reference ("{T1}", or
/// a bare "T1") written as its name, any other braced reference left out, on one line and held to
/// a length.
pub fn write_owner_sentence(sentence: &str, candidates: &[Candidate]) -> String {
    let name_of = |reference: &str| {
        candidates
            .iter()
            .find(|candidate| candidate.reference.to_uppercase() == reference.to_uppercase())
            .map(|candidate| candidate.name.clone())
    };
    let text = utf16_prefix(sentence, MAX_REASON_LENGTH * 3);
    // One pass over what OneUptime AI wrote, so a name written in is never read as a reference
    // again; the braces left over go after it.
    let mut written = String::with_capacity(text.len());
    match JsRegExp::compile(r"\{\s*([A-Za-z]\d{1,3})\s*\}|\b([TP]\d{1,3})\b", "g") {
        Ok(regex) => {
            let mut at = 0;
            for found in regex.find_all(text) {
                written.push_str(&text[at..found.byte_start]);
                let whole = &text[found.byte_start..found.byte_end];
                let braced = found.groups.get(1).cloned().flatten();
                let bare = found.groups.get(2).cloned().flatten();
                // `byRef.get(ref) || whole`: a candidate with no name keeps a bare ref as written.
                let replaced = match (braced, bare) {
                    (Some(braced), _) => name_of(&braced).unwrap_or_default(),
                    (None, bare) => name_of(&bare.unwrap_or_default())
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| whole.to_string()),
                };
                written.push_str(&replaced);
                at = found.byte_end;
            }
            written.push_str(&text[at..]);
        }
        Err(_) => written.push_str(text),
    }
    let written: String = written.chars().filter(|c| *c != '{' && *c != '}').collect();
    let written = replace_all(&written, r"\s+", " ");
    let written = replace_all(&written, r"\s+([.,;:!?])", "$1");
    let written = written.trim_matches(is_js_space).to_string();
    if utf16_len(&written) > MAX_REASON_LENGTH {
        let cut = utf16_prefix(&written, MAX_REASON_LENGTH - 1).trim_matches(is_js_space);
        format!("{cut}…")
    } else {
        written
    }
}

/// `holdDataStoreOwnerAnswerToEvidence`.
pub fn hold_to_evidence(
    answer: &OwnerAnswer,
    candidates: &[Candidate],
    evidence: &[Evidence],
) -> HeldAnswer {
    let candidate_of = |reference: &str| {
        candidates
            .iter()
            .find(|candidate| candidate.reference.to_uppercase() == reference)
    };
    let evidence_of = |id: &str| evidence.iter().find(|item| item.id.to_uppercase() == id);

    let mut invented_owners: Vec<String> = Vec::new();
    let mut owners: Vec<&Candidate> = Vec::new();
    for named in &answer.owners {
        let reference = read_ref(named);
        match candidate_of(&reference) {
            Some(candidate) => {
                if !owners.iter().any(|known| std::ptr::eq(*known, candidate)) {
                    owners.push(candidate);
                }
            }
            None => {
                if !reference.is_empty() && !invented_owners.contains(&reference) {
                    invented_owners.push(reference);
                }
            }
        }
    }

    let mut invented_evidence: Vec<String> = Vec::new();
    let mut cited: Vec<String> = Vec::new();
    for named in &answer.rests_on {
        let id = read_ref(named);
        if evidence_of(&id).is_none() {
            if !id.is_empty() && !invented_evidence.contains(&id) {
                invented_evidence.push(id);
            }
            continue;
        }
        if !cited.contains(&id) {
            cited.push(id);
        }
    }

    let disagreement = write_owner_sentence(&answer.disagreement, candidates);
    let kept: Vec<&Candidate> = owners.into_iter().take(MAX_PROPOSED_OWNERS).collect();
    if kept.is_empty() {
        return HeldAnswer::Nothing {
            detail: if disagreement.is_empty() {
                "no-owner-named"
            } else {
                "evidence-disagrees"
            },
            invented_owners,
            invented_evidence,
        };
    }

    // What the owners rest on: the cited evidence that names one of them, and, for an owner none
    // of it names, every piece that does.
    let names_owner = |id: &str, owner: &Candidate| {
        owner
            .evidence_ids
            .iter()
            .any(|evidence_id| evidence_id.to_uppercase() == id)
    };
    let mut rests_on: Vec<String> = cited
        .iter()
        .filter(|id| kept.iter().any(|owner| names_owner(id, owner)))
        .cloned()
        .collect();
    for owner in &kept {
        if rests_on.iter().any(|id| names_owner(id, owner)) {
            continue;
        }
        for evidence_id in &owner.evidence_ids {
            let id = evidence_id.to_uppercase();
            if evidence_of(&id).is_some() && !rests_on.contains(&id) {
                rests_on.push(id);
            }
        }
    }
    let confidence = if disagreement.is_empty() {
        confidence_of(&answer.confidence)
    } else {
        Confidence::Low
    };
    HeldAnswer::Owners {
        owners: kept.into_iter().cloned().collect(),
        rests_on: rests_on
            .iter()
            .filter_map(|id| evidence_of(id).map(|item| item.id.clone()))
            .collect(),
        confidence,
        reason: write_owner_sentence(&answer.reason, candidates),
        disagreement,
        invented_owners,
        invented_evidence,
    }
}

#[cfg(test)]
mod tests {
    use super::super::proposal::{EvidenceSource, OwnerKind};
    use super::*;

    fn candidate(reference: &str, name: &str, evidence_ids: &[&str]) -> Candidate {
        Candidate {
            kind: if reference.starts_with('T') {
                OwnerKind::Team
            } else {
                OwnerKind::User
            },
            id: reference.to_lowercase(),
            reference: reference.to_string(),
            name: name.to_string(),
            evidence_ids: evidence_ids.iter().map(|id| (*id).to_string()).collect(),
            can_open_store: true,
        }
    }

    fn evidence(id: &str) -> Evidence {
        Evidence {
            id: id.to_string(),
            source: Some(EvidenceSource::CloudTag),
            ..Evidence::default()
        }
    }

    #[test]
    fn a_sentence_names_the_candidates_and_nothing_it_was_not_told() {
        let candidates = [
            candidate("T1", "Payments", &[]),
            candidate("P1", "Example User", &[]),
        ];
        assert_eq!(
            write_owner_sentence(
                "The tag names {T1} , and { p1 } changed it ; {X9} too.",
                &candidates
            ),
            "The tag names Payments, and Example User changed it; too."
        );
        assert_eq!(
            write_owner_sentence("T1 owns it, not T2 or T1234 or xT1.", &candidates),
            "Payments owns it, not T2 or T1234 or xT1."
        );
        let long = "word ".repeat(100);
        let written = write_owner_sentence(&long, &candidates);
        assert_eq!(utf16_len(&written), 300);
        assert!(written.ends_with("…"));
    }

    #[test]
    fn owners_are_held_to_the_candidates_and_rest_on_evidence_that_names_them() {
        let candidates = [
            candidate("T1", "Payments", &["E1", "E3"]),
            candidate("P1", "Example User", &["E2"]),
        ];
        let evidence = [evidence("E1"), evidence("E2"), evidence("E3")];
        let held = hold_to_evidence(
            &OwnerAnswer {
                owners: vec![
                    "{t1}".to_string(),
                    "P1".to_string(),
                    "T7".to_string(),
                    "T1".to_string(),
                ],
                rests_on: vec!["E3".to_string(), "E9".to_string(), "e3".to_string()],
                confidence: "HIGH".to_string(),
                reason: "{T1} is tagged.".to_string(),
                disagreement: String::new(),
            },
            &candidates,
            &evidence,
        );
        assert_eq!(
            held,
            HeldAnswer::Owners {
                owners: candidates.to_vec(),
                // E3 was cited for Payments; nothing cited names Example User, so all that names them.
                rests_on: vec!["E3".to_string(), "E2".to_string()],
                confidence: Confidence::High,
                reason: "Payments is tagged.".to_string(),
                disagreement: String::new(),
                invented_owners: vec!["T7".to_string()],
                invented_evidence: vec!["E9".to_string()],
            }
        );
    }

    #[test]
    fn a_disagreement_makes_it_low_and_no_owner_says_why() {
        let candidates = [candidate("T1", "Payments", &["E1"])];
        let evidence = [evidence("E1")];
        let answer = OwnerAnswer {
            owners: vec!["T1".to_string()],
            rests_on: Vec::new(),
            confidence: "high".to_string(),
            reason: String::new(),
            disagreement: "{T1} and another team.".to_string(),
        };
        let held = hold_to_evidence(&answer, &candidates, &evidence);
        assert!(
            matches!(
                &held,
                HeldAnswer::Owners { confidence: Confidence::Low, rests_on, .. }
                    if rests_on == &vec!["E1".to_string()]
            ),
            "{held:?}"
        );
        let none = OwnerAnswer {
            owners: Vec::new(),
            ..answer.clone()
        };
        assert!(matches!(
            hold_to_evidence(&none, &candidates, &evidence),
            HeldAnswer::Nothing {
                detail: "evidence-disagrees",
                ..
            }
        ));
        let nobody = OwnerAnswer {
            owners: vec!["P4".to_string()],
            disagreement: String::new(),
            ..answer
        };
        assert!(matches!(
            hold_to_evidence(&nobody, &candidates, &evidence),
            HeldAnswer::Nothing {
                detail: "no-owner-named",
                ..
            }
        ));
    }
}
