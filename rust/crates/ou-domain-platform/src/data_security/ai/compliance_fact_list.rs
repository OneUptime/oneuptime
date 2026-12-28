//! The facts of one draft, as they are made (Node's `ComplianceFactList`, `AiComplianceFacts` and
//! `COMPLIANCE_FACT_KIND_WORDS` at `9d77202ce4e`): each fact is given its id as it is added
//! ("F1", "F2"), kept as the draft keeps it, and sent to OneUptime AI under the words that say
//! what kind of fact it is, with its empty fields left out. Reading the facts back and hashing
//! them is [`crate::data_security::compliance_facts`]' job.

use super::data::Data;
use super::input::Marks;
use crate::data_security::compliance_facts::{kind, MAX_COMPLIANCE_FACTS};
use serde_json::{Map, Value};

/// `COMPLIANCE_FACT_KIND_WORDS`: what each kind of fact is, as OneUptime AI and an export are told
/// it.
pub fn kind_words(fact_kind: &str) -> &'static str {
    match fact_kind {
        kind::STORE_HOLDS => "what the store holds",
        kind::STORE_IDENTITY => "what the store is",
        kind::STORE_TAGS => "the store's cloud tags",
        kind::LOCATION => "where the store's data is",
        kind::SERVICE_USE => "a service seen using the store",
        kind::EXTERNAL_HOST => "a host outside the project that a service using the store calls",
        kind::AI_PROVIDER => "an AI provider the store's data, or a service using it, is sent to",
        kind::COPY => "a copy of the store's data in another store",
        kind::BACKUPS => "how the store is backed up and recovered",
        kind::TELEMETRY_RETENTION => "how long OneUptime keeps the store's records",
        kind::DECLARED_CODE => "the code that declares the store",
        kind::EXPOSURE => "how exposed the store is",
        kind::ENCRYPTION => "how the store is encrypted",
        kind::REACH => "who can reach the store, counted",
        kind::OPEN_ISSUE => "an open issue of the store",
        kind::FIXED_ISSUE => "an issue of the store fixed lately",
        kind::RECORD_ENTRY => "what the store's record of processing says",
        kind::REQUIREMENT_SCOPE => "the stores the requirement covers",
        kind::CHECK_STATE => "a check that is evidence for it",
        kind::ISSUE_HISTORY => "its issues in the period",
        kind::ACCEPTED_RISK => "an accepted risk",
        kind::TURNED_OFF => "a resource that turned it off",
        kind::EXPOSURE_ISSUE => "an issue that found the store exposed, and when it was open",
        kind::EXPOSURE_WINDOW => "how long the store was exposed, in UTC",
        kind::EXPOSURE_READS => "whether reads of the store were logged, and who could read it",
        kind::SECRET_FOUND => {
            "a secret found in the store, by its type and where - never its value"
        }
        kind::PEOPLE_LIVE_IN => "where a person said the people the data is about live",
        kind::BREACH_OBLIGATION => {
            "a notice a breach law may ask for, as plain code applied the law to these facts"
        }
        kind::US_STATE_LAWS => {
            "how many US states' breach notices may apply if any of the people live in those states - nobody has said which states they live in"
        }
        kind::DATA_HELD_FOR => {
            "whether a person said the organization holds the data for another organization, which owns it"
        }
        _ => "",
    }
}

/// What a draft is written from (`AiComplianceFacts`): its facts as the draft keeps them, as
/// OneUptime AI reads them, and the texts that read like instructions.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiComplianceFacts {
    /// As the draft keeps them: each a JSON object with its `id`, `key` and `kind`.
    pub facts: Vec<Value>,
    /// As OneUptime AI reads them: each with its `id` and the words of its kind.
    pub data: Vec<Data>,
    /// The texts that read like instructions.
    pub marks: Marks,
}

/// `ComplianceFactList`: the facts of one draft, given their ids as they are added.
#[derive(Debug, Clone)]
pub struct ComplianceFactList {
    prefix: &'static str,
    facts: Vec<Value>,
    data: Vec<Data>,
}

impl ComplianceFactList {
    /// A list whose ids start with `prefix`: "F" gives "F1", "F2".
    pub fn new(prefix: &'static str) -> Self {
        Self {
            prefix,
            facts: Vec::new(),
            data: Vec::new(),
        }
    }

    /// `add`: a fact of `fact_kind` about `key`, its fields in the order Node writes them, with
    /// `None` for a field it leaves undefined. Past [`MAX_COMPLIANCE_FACTS`], nothing is added.
    ///
    /// The draft keeps every field that has a value, an empty one too (`JSON.stringify`). OneUptime
    /// AI is sent only the fields that say something (`withoutEmpty`).
    pub fn add(&mut self, key: &str, fact_kind: &str, fields: Vec<(&str, Option<Data>)>) {
        if self.facts.len() >= MAX_COMPLIANCE_FACTS {
            return;
        }
        let id = format!("{}{}", self.prefix, self.facts.len() + 1);
        let mut kept = Map::new();
        kept.insert("key".to_string(), Value::String(key.to_string()));
        kept.insert("kind".to_string(), Value::String(fact_kind.to_string()));
        for (name, value) in &fields {
            if let Some(value) = value {
                kept.insert((*name).to_string(), value.to_value());
            }
        }
        kept.insert("id".to_string(), Value::String(id.clone()));
        self.facts.push(Value::Object(kept));
        let mut sent: Vec<(&str, Option<Data>)> = vec![
            ("id", Some(Data::text(id))),
            ("fact", Some(Data::text(kind_words(fact_kind)))),
        ];
        sent.extend(fields);
        self.data.push(Data::without_empty(sent));
    }

    /// The facts made, with the texts that read like instructions.
    pub fn into_facts(self, marks: Marks) -> AiComplianceFacts {
        AiComplianceFacts {
            facts: self.facts,
            data: self.data,
            marks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::compliance_facts::{
        facts_hash, read_compliance_fact, COMPLIANCE_FACT_KINDS,
    };
    use serde_json::json;

    #[test]
    fn each_kind_of_fact_has_its_words() {
        for fact_kind in COMPLIANCE_FACT_KINDS {
            assert!(!kind_words(fact_kind).is_empty(), "{fact_kind}");
        }
        assert_eq!(kind_words("NoSuchKind"), "");
    }

    #[test]
    fn a_fact_is_kept_whole_and_sent_with_what_says_something() {
        let mut list = ComplianceFactList::new("F");
        list.add(
            "store:exposure",
            kind::EXPOSURE,
            vec![
                ("exposure", Some(Data::text("Public"))),
                ("isPublicByDesign", Some(Data::Bool(false))),
            ],
        );
        list.add(
            "store",
            kind::STORE_IDENTITY,
            vec![
                ("name", Some(Data::text("Example Store"))),
                ("storeKind", Some(Data::text(""))),
                ("provider", None),
            ],
        );
        let made = list.into_facts(Marks::default());
        assert_eq!(
            made.facts,
            vec![
                json!({ "id": "F1", "key": "store:exposure", "kind": "Exposure", "exposure": "Public",
                        "isPublicByDesign": false }),
                json!({ "id": "F2", "key": "store", "kind": "StoreIdentity", "name": "Example Store",
                        "storeKind": "" }),
            ]
        );
        assert_eq!(
            made.data[1].to_json_text(),
            r#"{"id":"F2","fact":"what the store is","name":"Example Store"}"#
        );
        assert_eq!(
            made.data[0].to_json_text(),
            r#"{"id":"F1","fact":"how exposed the store is","exposure":"Public","isPublicByDesign":false}"#
        );
        // What is kept reads back as it was made, and hashes by its key.
        assert_eq!(
            read_compliance_fact(&made.facts[0]),
            Some(made.facts[0].clone())
        );
        assert_eq!(
            facts_hash(&made.facts, &["store".to_string()]),
            facts_hash(&[made.facts[1].clone()], &["store".to_string()])
        );
    }

    #[test]
    fn past_the_most_a_draft_keeps_nothing_is_added() {
        let mut list = ComplianceFactList::new("F");
        for index in 0..=MAX_COMPLIANCE_FACTS {
            list.add(
                &format!("issue:{index}"),
                kind::EXPOSURE,
                vec![("exposure", Some(Data::text("Public")))],
            );
        }
        let made = list.into_facts(Marks::default());
        assert_eq!(made.facts.len(), MAX_COMPLIANCE_FACTS);
        assert_eq!(
            made.facts.last().and_then(|fact| fact.get("id")),
            Some(&json!(format!("F{MAX_COMPLIANCE_FACTS}")))
        );
    }
}
