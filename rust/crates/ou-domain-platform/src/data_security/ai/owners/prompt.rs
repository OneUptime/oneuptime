//! What OneUptime AI is asked about who owns a store, and how its answer is read (Node's
//! `Server/Utils/AI/DataSecurity/DataStoreOwnerPrompt.ts` and `buildStoreOwnersPrompt` of
//! `DataSecurityAiInput.ts` at `9d77202ce4e`).
//!
//! It is told the store as a feature about the store sends it - without the tags that name an
//! owner, which the evidence carries as they may be sent - the candidates the evidence names (a
//! team by its name, a person only as "P1") and each piece of evidence: never a value of the
//! store's data, a sample, or a person's name or email address. Its answer is held to the evidence
//! before anyone sees it ([`super::answer`]).

use super::proposal::{
    is_owner_tag_key, Candidate, Evidence, EvidenceSource, OwnerKind, Unmatched, MAX_CANDIDATES,
    MAX_EVIDENCE, MAX_PROPOSED_OWNERS, MAX_REASON_LENGTH,
};
use crate::data_security::ai::data::Data;
use crate::data_security::ai::input::{
    customer_text, store_facts, DataTypeNamer, Marks, Prompt, StoreRecord,
    MAX_FINDING_LOCATION_LENGTH,
};
use crate::data_security::ai::strict_answer::Shape;
use chrono::{DateTime, SecondsFormat, Utc};

/// The most a candidate's or a piece of evidence's text takes (`MAX_OWNER_TEXT_LENGTH`).
const MAX_OWNER_TEXT_LENGTH: usize = 200;
/// The most a tag's key or value takes (`MAX_TAG_LENGTH`).
const MAX_TAG_LENGTH: usize = 200;
/// The most a word takes (`MAX_WORD_LENGTH`).
const MAX_WORD_LENGTH: usize = 100;

/// `DATA_STORE_OWNER_MAX_TOKENS`: a short answer.
pub const OWNER_MAX_TOKENS: u32 = 400;
/// `DATA_STORE_OWNER_TEMPERATURE`: as little sampling as a model takes, so the same evidence is
/// answered the same way.
pub const OWNER_TEMPERATURE: f64 = 0.0;

/// `DATA_STORE_OWNER_INSTRUCTIONS`: what OneUptime AI is asked, in OneUptime's own words.
pub fn owner_instructions() -> String {
    [
        "You are OneUptime AI, working out who owns a data store, so that its data security issues reach the people who can fix them. An owner is told about the store and its issues, so the wrong owner is told what the store holds: propose only owners the evidence supports.".to_string(),
        "The user message holds the store, the candidates the evidence names, and the evidence. Pick owners only from the candidates, by their ref: T1, T2 for teams, P1, P2 for people. Never name anyone else.".to_string(),
        "Weigh the evidence: a cloud tag that names an owner, and the code owners of the file that declares the store, say who owns it on purpose - the strongest evidence. The owners of the services that use the store, or whose telemetry it is, are strong, above all when one service alone uses it. Who changed the store, and who added it to OneUptime, are the weakest: they may be a platform team or an automation.".to_string(),
        "Prefer a team to a person where both point the same way: people move teams. A candidate whose canOpenStore is false cannot open the store today; prefer one who can, and say so where the evidence names only one who cannot.".to_string(),
        "Where the evidence disagrees - a tag names one team, and the only service that uses the store is another team's - say so in disagreement, in one sentence naming both, and propose the owners the stronger evidence names; where neither is stronger, propose none.".to_string(),
        format!("Answer with one JSON object and nothing else: {{\"owners\": [\"T1\"], \"restsOn\": [\"E1\"], \"confidence\": \"high\", \"reason\": \"...\", \"disagreement\": \"\"}}. owners: the refs of the owners, at most {MAX_PROPOSED_OWNERS}, or [] when you cannot stand behind any. restsOn: the ids of the evidence the owners rest on. confidence: high where strong evidence agrees, medium where one piece of strong evidence or only a service's owners point there, low where the evidence is weak or disagrees. reason: one sentence, under {MAX_REASON_LENGTH} characters, of why, naming candidates only as {{T1}} or {{P1}}. disagreement: one sentence where the evidence disagrees, naming candidates the same way; \"\" where it does not."),
    ]
    .join("\n\n")
}

/// A list of refs or ids: a longer one is no ref, and is left out (`ownersShape`).
fn refs_shape() -> Shape {
    Shape::list(Shape::text(10).one_line().refused_when_too_long(), 20)
}

/// `DATA_STORE_OWNER_ANSWER_SHAPE`: the answer's shape, read strictly.
pub fn answer_shape() -> Shape {
    Shape::Object(vec![
        ("owners", refs_shape()),
        ("restsOn", refs_shape()),
        ("confidence", Shape::text(20).one_line()),
        ("reason", Shape::text(MAX_REASON_LENGTH * 2).one_line()),
        (
            "disagreement",
            Shape::text(MAX_REASON_LENGTH * 2).one_line(),
        ),
    ])
}

/// `OWNER_EVIDENCE_SOURCE_WORDS`: how each source of evidence reads in the data.
const fn source_words(source: EvidenceSource) -> &'static str {
    match source {
        EvidenceSource::CloudTag => "cloud tag",
        EvidenceSource::ServiceOwners => "owners of a service that uses it",
        EvidenceSource::CodeOwners => "code owners of the file that declares it",
        EvidenceSource::ChangedBy => "changed it, by the cloud's change log",
        EvidenceSource::AddedBy => "added it to OneUptime",
    }
}

/// `OWNER_UNMATCHED_WORDS`: why a piece of evidence names nobody, as the data says it.
const fn unmatched_words(unmatched: Unmatched) -> &'static str {
    match unmatched {
        Unmatched::NoTeamNamed => "no team of the project has this name",
        Unmatched::NoMemberWithEmail => "no member of the project has this email address",
        Unmatched::NotAPerson => "a role or an automation, not a person",
        Unmatched::ServiceHasNoOwners => "the service has no owners",
        Unmatched::UnknownHandle => {
            "a person's handle on the code host, no member of the project is known by"
        }
    }
}

/// `ownerCandidateFacts`: the candidates as OneUptime AI is told them - a team by its ref and
/// name, a person by its ref alone, never a person's name or email address - and whether each can
/// open the store.
pub fn candidate_facts(candidates: &[Candidate], marks: &mut Marks) -> Vec<Data> {
    candidates
        .iter()
        .take(MAX_CANDIDATES)
        .enumerate()
        .map(|(index, candidate)| {
            let is_team = candidate.kind == OwnerKind::Team;
            Data::without_empty(vec![
                (
                    "ref",
                    Some(Data::text(ou_database_agent::js::utf16_prefix(
                        &candidate.reference,
                        10,
                    ))),
                ),
                (
                    "kind",
                    Some(Data::text(if is_team { "team" } else { "person" })),
                ),
                (
                    "name",
                    is_team.then(|| {
                        Data::text(customer_text(
                            Some(&candidate.name),
                            MAX_OWNER_TEXT_LENGTH,
                            &format!("candidates[{index}].name"),
                            marks,
                        ))
                    }),
                ),
                ("canOpenStore", Some(Data::Bool(candidate.can_open_store))),
            ])
        })
        .collect()
}

/// `toIso`: a time as an ISO text, none for what is no time.
fn to_iso(value: Option<&str>) -> Option<String> {
    let value = value.filter(|value| !value.is_empty())?;
    DateTime::parse_from_rfc3339(value).ok().map(|at| {
        at.with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Millis, true)
    })
}

/// `ownerEvidenceFacts`: the evidence as OneUptime AI is told it - where each piece came from and
/// what it says, by the names a cloud or a service map gives, and whom it names by the
/// candidates' refs. A tag's value goes in only where it names teams of the project: a value that
/// names a person, or nobody the project knows, could be someone's name, and stays out. A code
/// owner goes in only where it is a team's handle.
pub fn evidence_facts(
    evidence: &[Evidence],
    candidates: &[Candidate],
    marks: &mut Marks,
) -> Vec<Data> {
    let ref_of = |kind: OwnerKind, id: &str| {
        candidates
            .iter()
            .find(|candidate| candidate.kind == kind && candidate.id == id)
            .map(|candidate| candidate.reference.clone())
    };
    evidence
        .iter()
        .take(MAX_EVIDENCE)
        .enumerate()
        .map(|(index, item)| {
            let path = format!("evidence[{index}]");
            let names: Vec<String> = item
                .owners
                .iter()
                .filter_map(|owner| ref_of(owner.kind, &owner.id))
                .filter(|reference| !reference.is_empty())
                .collect();
            let names_team_only = !item.owners.is_empty()
                && item
                    .owners
                    .iter()
                    .all(|owner| owner.kind == OwnerKind::Team);
            let tag = item
                .tag_key
                .as_ref()
                .filter(|key| !key.is_empty())
                .map(|key| {
                    let key =
                        customer_text(Some(key), MAX_TAG_LENGTH, &format!("{path}.tag.key"), marks);
                    let value = names_team_only.then(|| {
                        Data::text(customer_text(
                            item.tag_value.as_deref(),
                            MAX_TAG_LENGTH,
                            &format!("{path}.tag.value"),
                            marks,
                        ))
                    });
                    Data::without_empty(vec![("key", Some(Data::text(key))), ("value", value)])
                });
            let service = customer_text(
                item.service_name.as_deref(),
                MAX_OWNER_TEXT_LENGTH,
                &format!("{path}.service"),
                marks,
            );
            let repository = customer_text(
                item.repository_name.as_deref(),
                MAX_OWNER_TEXT_LENGTH,
                &format!("{path}.repository"),
                marks,
            );
            let file = customer_text(
                item.file_path.as_deref(),
                MAX_FINDING_LOCATION_LENGTH,
                &format!("{path}.file"),
                marks,
            );
            let code_owner = item
                .code_owner
                .as_deref()
                .filter(|owner| owner.contains('/'))
                .map(|owner| {
                    Data::text(customer_text(
                        Some(owner),
                        MAX_OWNER_TEXT_LENGTH,
                        &format!("{path}.codeOwner"),
                        marks,
                    ))
                });
            let operation = customer_text(
                item.operation.as_deref(),
                MAX_WORD_LENGTH,
                &format!("{path}.operation"),
                marks,
            );
            Data::without_empty(vec![
                (
                    "id",
                    Some(Data::text(ou_database_agent::js::utf16_prefix(
                        &item.id, 10,
                    ))),
                ),
                (
                    "source",
                    item.source.map(|source| Data::text(source_words(source))),
                ),
                ("tag", tag),
                ("service", Some(Data::text(service))),
                (
                    "isServiceTelemetry",
                    item.is_service_telemetry.then_some(Data::Bool(true)),
                ),
                ("repository", Some(Data::text(repository))),
                ("file", Some(Data::text(file))),
                ("codeOwner", code_owner),
                ("operation", Some(Data::text(operation))),
                ("changes", item.change_count.map(Data::int)),
                (
                    "lastChangedAt",
                    to_iso(item.last_changed_at.as_deref()).map(Data::text),
                ),
                ("names", Some(Data::texts(&names))),
                (
                    "namesNobodyBecause",
                    item.unmatched
                        .map(|unmatched| Data::text(unmatched_words(unmatched))),
                ),
            ])
        })
        .collect()
}

/// `buildDataStoreOwnerPrompt`: who owns a store - the store as a feature about the store sends
/// it, without the tags that name an owner; the candidates; and the evidence.
pub fn owner_prompt(
    store: &StoreRecord,
    candidates: &[Candidate],
    evidence: &[Evidence],
    services_using_it: usize,
    namer: &DataTypeNamer,
) -> Prompt {
    let mut marks = Marks::default();
    let without_owner_tags = StoreRecord {
        cloud_tags: store
            .cloud_tags
            .iter()
            .filter(|(key, _)| !is_owner_tag_key(key))
            .cloned()
            .collect(),
        ..store.clone()
    };
    let store = store_facts(&without_owner_tags, namer, &mut marks);
    let candidates_sent = candidate_facts(candidates, &mut marks);
    let evidence_sent = evidence_facts(evidence, candidates, &mut marks);
    let facts = Data::without_empty(vec![
        ("store", Some(store)),
        ("candidates", Some(Data::List(candidates_sent))),
        ("evidence", Some(Data::List(evidence_sent))),
        (
            "servicesUsingIt",
            Some(Data::int(
                i64::try_from(services_using_it).unwrap_or(i64::MAX),
            )),
        ),
    ]);
    Prompt::new(&owner_instructions(), facts, &marks)
}

#[cfg(test)]
mod tests {
    use super::super::proposal::OwnerRef;
    use super::*;
    use crate::data_security::ai::strict_answer::read_strict_answer;
    use serde_json::json;

    #[test]
    fn the_prompt_sends_teams_by_name_people_by_ref_and_no_owner_tag_of_the_store() {
        let store = StoreRecord {
            id: "s1".to_string(),
            name: Some("ledger".to_string()),
            kind: Some("AWS S3 Bucket".to_string()),
            provider: Some("aws".to_string()),
            sensitivity: Some("Confidential".to_string()),
            cloud_tags: vec![
                ("team".to_string(), json!("payments")),
                ("owner".to_string(), json!("user@example.com")),
                ("env".to_string(), json!("prod")),
            ],
            ..StoreRecord::default()
        };
        let candidates = vec![
            Candidate {
                kind: OwnerKind::Team,
                id: "t1".to_string(),
                reference: "T1".to_string(),
                name: "Payments".to_string(),
                evidence_ids: vec!["E2".to_string()],
                can_open_store: true,
            },
            Candidate {
                kind: OwnerKind::User,
                id: "u1".to_string(),
                reference: "P1".to_string(),
                name: "Example User".to_string(),
                evidence_ids: vec!["E1".to_string()],
                can_open_store: false,
            },
        ];
        let evidence = vec![
            Evidence {
                id: "E1".to_string(),
                source: Some(EvidenceSource::CloudTag),
                tag_key: Some("owner".to_string()),
                tag_value: Some("user@example.com".to_string()),
                owners: vec![OwnerRef::user("u1")],
                ..Evidence::default()
            },
            Evidence {
                id: "E2".to_string(),
                source: Some(EvidenceSource::CloudTag),
                tag_key: Some("team".to_string()),
                tag_value: Some("payments".to_string()),
                owners: vec![OwnerRef::team("t1")],
                ..Evidence::default()
            },
            Evidence {
                id: "E3".to_string(),
                source: Some(EvidenceSource::ChangedBy),
                operation: Some("PutBucketPolicy".to_string()),
                change_count: Some(2),
                last_changed_at: Some("2026-12-01T08:00:00.000Z".to_string()),
                owners: vec![OwnerRef::user("u1")],
                ..Evidence::default()
            },
        ];
        let prompt = owner_prompt(
            &store,
            &candidates,
            &evidence,
            1,
            &DataTypeNamer::without_custom_types(),
        );
        assert!(
            prompt.data.to_json_text().starts_with(
                r#"{"store":{"name":"ledger","kind":"AWS S3 Bucket","sensitivity":"Confidential","provider":"aws","tags":{"env":"prod"}},"candidates":[{"ref":"T1","kind":"team","name":"Payments","canOpenStore":true}"#
            ),
            "{}",
            prompt.data.to_json_text()
        );
        assert_eq!(
            prompt.data.to_value(),
            json!({
                "store": {"name": "ledger", "kind": "AWS S3 Bucket", "sensitivity": "Confidential",
                          "provider": "aws", "tags": {"env": "prod"}},
                "candidates": [
                    {"ref": "T1", "kind": "team", "name": "Payments", "canOpenStore": true},
                    {"ref": "P1", "kind": "person", "canOpenStore": false}
                ],
                "evidence": [
                    {"id": "E1", "source": "cloud tag", "tag": {"key": "owner"}, "names": ["P1"]},
                    {"id": "E2", "source": "cloud tag", "tag": {"key": "team", "value": "payments"}, "names": ["T1"]},
                    {"id": "E3", "source": "changed it, by the cloud's change log", "operation": "PutBucketPolicy",
                     "changes": 2, "lastChangedAt": "2026-12-01T08:00:00.000Z", "names": ["P1"]}
                ],
                "servicesUsingIt": 1
            })
        );
        assert!(prompt
            .instructions
            .starts_with("You are OneUptime AI, working out who owns"));
        assert!(!prompt.data.to_json_text().contains("user@example.com"));
        assert!(!prompt.data.to_json_text().contains("Example User"));
    }

    #[test]
    fn the_answer_is_read_strictly_and_a_ref_too_long_is_left_out() {
        let answer = read_strict_answer(
            r#"```json
{"owners": ["T1", "an owner made up here"], "restsOn": ["E1"], "confidence": "high",
 "reason": "{T1} is tagged.", "disagreement": "", "extra": 1}
```"#,
            &answer_shape(),
        );
        assert_eq!(
            answer,
            Some(
                json!({"owners": ["T1"], "restsOn": ["E1"], "confidence": "high",
                        "reason": "{T1} is tagged.", "disagreement": ""})
            )
        );
        assert_eq!(
            read_strict_answer("The owner is T1.", &answer_shape()),
            None
        );
    }
}
