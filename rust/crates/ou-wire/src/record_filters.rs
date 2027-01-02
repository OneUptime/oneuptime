//! The filters that ask of a record as a whole, and not of one of its fields: who owns it
//! (`OwnedBy`, under `owners`), what it is linked to (`LinkedTo`, under `linkedTo`) and which of
//! several filters it matches (`FilterGroups`, under `filterGroups`).
//!
//! A filter that names nothing, or says what it means in a way nobody can read, is refused with
//! what to send instead: taken as it stands, it would find no record or, as "none of these",
//! every one. Whoever reads such a filter reads it here, a request's body and the database layer.

use crate::error::refused_value;
use serde_json::{Map, Value};
use std::collections::HashSet;

/// The key of a query that a filter by who owns the records goes under.
pub const OWNED_BY_QUERY_KEY: &str = "owners";
/// The key of a query that a filter by what the records are linked to goes under.
pub const LINKED_TO_QUERY_KEY: &str = "linkedTo";
/// The key of a query that a filter of several groups goes under.
pub const FILTER_GROUPS_QUERY_KEY: &str = "filterGroups";

/// The most people and teams one filter by owners names, together.
pub const MAX_OWNED_BY_IDS: usize = 1_000;
/// The most records one filter by linked records names, through all its relations together.
pub const MAX_LINKED_TO_IDS: usize = 1_000;
/// The most relations one filter by linked records names.
pub const MAX_LINKED_TO_RELATIONS: usize = 32;

/// Which records a filter by owners finds (Node's `OwnedByMatch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnersMatch {
    /// Owned by at least one of the people and teams named.
    AnyOf,
    /// Owned by none of them: a record that nobody owns too.
    NoneOf,
    /// Owned by somebody.
    AnyOwner,
    /// Owned by nobody.
    NoOwner,
}

impl OwnersMatch {
    const ALL: [Self; 4] = [Self::AnyOf, Self::NoneOf, Self::AnyOwner, Self::NoOwner];

    /// The word a request says it with.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AnyOf => "AnyOf",
            Self::NoneOf => "NoneOf",
            Self::AnyOwner => "AnyOwner",
            Self::NoOwner => "NoOwner",
        }
    }
}

/// Which records a filter by linked records, or one of several groups, finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMatch {
    /// Those that at least one entry of its list holds for.
    AnyOf,
    /// Those that none holds for.
    NoneOf,
}

impl ListMatch {
    const ALL: [Self; 2] = [Self::AnyOf, Self::NoneOf];

    /// The word a request says it with.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AnyOf => "AnyOf",
            Self::NoneOf => "NoneOf",
        }
    }
}

/// A filter by who owns the records (Node's `OwnedBy`).
#[derive(Debug, Clone, PartialEq)]
pub struct OwnedByFilter {
    /// How it reads the owners of a record.
    pub matches: OwnersMatch,
    /// The people it names, each once, as they were sent: whether each is an ID is not asked here.
    pub user_ids: Vec<Value>,
    /// The teams it names, each once.
    pub team_ids: Vec<Value>,
    /// Whether it names the person who asks.
    pub me: bool,
    /// Whether it names the teams the person who asks is in.
    pub my_teams: bool,
}

impl OwnedByFilter {
    /// What `filter` says, or what to send instead.
    pub fn read(filter: &Map<String, Value>) -> Result<Self, String> {
        let key = OWNED_BY_QUERY_KEY;
        let known = OwnersMatch::ALL.map(|matches| (matches.as_str(), matches));
        let read = Self {
            matches: read_match(filter, key, &known, OwnersMatch::AnyOf)?,
            user_ids: owner_ids(filter, "userIds")?,
            team_ids: owner_ids(filter, "teamIds")?,
            me: read_switch(filter, "me")?,
            my_teams: read_switch(filter, "myTeams")?,
        };
        let named = read.user_ids.len() + read.team_ids.len();
        let names_somebody = named > 0 || read.me || read.my_teams;
        let matches = read.matches.as_str();
        match read.matches {
            OwnersMatch::AnyOf | OwnersMatch::NoneOf if !names_somebody => Err(format!(
                "\"{key}\" with match {matches} names at least one person (userIds, or me for the person asking) or team (teamIds, or myTeams for their teams)."
            )),
            OwnersMatch::AnyOwner | OwnersMatch::NoOwner if names_somebody => Err(format!(
                "\"{key}\" with match {matches} asks whether a record has owners at all, so it names no people or teams."
            )),
            _ if named > MAX_OWNED_BY_IDS => Err(format!(
                "\"{key}\" names at most {MAX_OWNED_BY_IDS} people and teams together."
            )),
            _ => Ok(read),
        }
    }
}

/// A filter by what the records are linked to (Node's `LinkedTo`).
#[derive(Debug, Clone, PartialEq)]
pub struct LinkedToFilter {
    /// Whether a record is linked to one of those named, or to none.
    pub matches: ListMatch,
    /// Each relation that names a record, with those it names, each once and as it was sent.
    pub relations: Vec<(String, Vec<Value>)>,
}

impl LinkedToFilter {
    /// What `filter` says, or what to send instead.
    pub fn read(filter: &Map<String, Value>) -> Result<Self, String> {
        let key = LINKED_TO_QUERY_KEY;
        let known = ListMatch::ALL.map(|matches| (matches.as_str(), matches));
        let matches = read_match(filter, key, &known, ListMatch::AnyOf)?;
        let named = filter
            .get("relations")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                format!("\"{key}\" in the query names its relations, each with the IDs it should reach.")
            })?;
        let mut relations = Vec::with_capacity(named.len());
        for (relation, records) in named {
            if !is_field_name(relation) {
                return Err(format!(
                    "Invalid relation for \"{key}\" in the query: {}. A relation is a column of the record, such as \"monitors\".",
                    in_quotes(&Value::from(relation.as_str()))
                ));
            }
            let records = read_ids(records, relation, key)?;
            if !records.is_empty() {
                relations.push((relation.clone(), records));
            }
        }
        let records: usize = relations.iter().map(|(_, records)| records.len()).sum();
        if relations.is_empty() {
            Err(format!(
                "\"{key}\" in the query names at least one record, through one relation."
            ))
        } else if relations.len() > MAX_LINKED_TO_RELATIONS {
            Err(format!(
                "\"{key}\" names at most {MAX_LINKED_TO_RELATIONS} relations."
            ))
        } else if records > MAX_LINKED_TO_IDS {
            Err(format!(
                "\"{key}\" names at most {MAX_LINKED_TO_IDS} records, every relation together."
            ))
        } else {
            Ok(Self { matches, relations })
        }
    }
}

/// The most groups one filter holds (`MAX_FILTER_GROUPS`).
const MAX_FILTER_GROUPS: usize = 32;
/// The most columns one group names (`MAX_FILTER_GROUP_COLUMNS`).
const MAX_FILTER_GROUP_COLUMNS: usize = 16;

/// The groups of a filter of several (Node's `FilterGroups`), and whether a record matches one of
/// them or none: at least one group, each an object that names a field.
pub fn read_filter_groups(filter: &Map<String, Value>) -> Result<(ListMatch, &[Value]), String> {
    let key = FILTER_GROUPS_QUERY_KEY;
    let known = ListMatch::ALL.map(|matches| (matches.as_str(), matches));
    let matches = read_match(filter, key, &known, ListMatch::AnyOf)?;
    let groups = filter
        .get("groups")
        .and_then(Value::as_array)
        .filter(|groups| !groups.is_empty())
        .ok_or_else(|| format!("\"{key}\" in the query holds at least one group of filters."))?;
    if groups.len() > MAX_FILTER_GROUPS {
        return Err(format!(
            "\"{key}\" holds at most {MAX_FILTER_GROUPS} groups."
        ));
    }
    let check = |(at, group): (usize, &Value)| match group.as_object() {
        Some(fields) if fields.is_empty() => Err(format!(
            "Group {} of \"{key}\" in the query names no column.",
            at + 1
        )),
        Some(fields) if fields.len() > MAX_FILTER_GROUP_COLUMNS => Err(format!(
            "A group of \"{key}\" names at most {MAX_FILTER_GROUP_COLUMNS} columns."
        )),
        Some(_) => Ok(()),
        None => Err(format!(
            "Group {} of \"{key}\" in the query is a filter: each column with what it must hold.",
            at + 1
        )),
    };
    groups.iter().enumerate().try_for_each(check)?;
    Ok((matches, groups))
}

/// How `filter` matches: one of the `known` ways, and `unsaid` where it does not say.
fn read_match<T: Copy>(
    filter: &Map<String, Value>,
    key: &str,
    known: &[(&str, T)],
    unsaid: T,
) -> Result<T, String> {
    let said = match filter.get("match") {
        None | Some(Value::Null) => return Ok(unsaid),
        Some(Value::String(word)) if word.is_empty() => return Ok(unsaid),
        Some(said) => said,
    };
    let found = known.iter().find(|(word, _)| said.as_str() == Some(*word));
    found.map(|(_, matches)| *matches).ok_or_else(|| {
        let words: Vec<&str> = known.iter().map(|(word, _)| *word).collect();
        format!(
            "Invalid match for \"{key}\" in the query: {}. It is one of {}.",
            in_quotes(said),
            words.join(", ")
        )
    })
}

/// A switch of a filter by owners: off where it is left out.
fn read_switch(filter: &Map<String, Value>, name: &str) -> Result<bool, String> {
    match filter.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(is_on)) => Ok(*is_on),
        Some(other) => Err(format!(
            "\"{name}\" of \"{OWNED_BY_QUERY_KEY}\" in the query is true or false, not {}.",
            in_quotes(other)
        )),
    }
}

/// The people or the teams a filter by owners names under `name`: none where it is left out.
fn owner_ids(filter: &Map<String, Value>, name: &str) -> Result<Vec<Value>, String> {
    match filter.get(name) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(ids) => read_ids(ids, name, OWNED_BY_QUERY_KEY),
    }
}

/// The IDs a list holds, each once, however its letters are written. One sent as an `ObjectID` is
/// its text.
fn read_ids(ids: &Value, name: &str, key: &str) -> Result<Vec<Value>, String> {
    let ids = ids
        .as_array()
        .ok_or_else(|| format!("\"{name}\" of \"{key}\" in the query is a list of IDs."))?;
    let mut seen = HashSet::with_capacity(ids.len());
    Ok(ids
        .iter()
        .map(|id| id_text(id).map_or_else(|| id.clone(), Value::from))
        .filter(|id| seen.insert(id.to_string().to_ascii_lowercase()))
        .collect())
}

/// The text of an ID sent as `{ "_type": "ObjectID", "value": "..." }`.
fn id_text(id: &Value) -> Option<&str> {
    id.get("_type")
        .filter(|kind| kind.as_str() == Some("ObjectID"))
        .and_then(|_| id.get("value")?.as_str())
}

/// Whether `name` can be a field of a record: a letter, then letters and digits.
fn is_field_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_alphabetic())
        && name.chars().all(|letter| letter.is_ascii_alphanumeric())
}

/// What a refusal repeats of a value: its text, or its JSON, in quotes.
fn in_quotes(value: &Value) -> String {
    let text = match value {
        Value::String(text) => refused_value(text),
        other => refused_value(&other.to_string()),
    };
    Value::from(text).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{deserialize_value, serialize_value, WireError};
    use serde_json::json;

    const ADA: &str = "a0000000-0000-4000-8000-000000000001";
    const OPS: &str = "b0000000-0000-4000-8000-000000000001";

    fn filter(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn owned_by(value: Value) -> Result<OwnedByFilter, String> {
        OwnedByFilter::read(&filter(value))
    }

    fn linked_to(value: Value) -> Result<LinkedToFilter, String> {
        LinkedToFilter::read(&filter(value))
    }

    fn ids(from: usize, count: usize) -> Vec<String> {
        (from..from + count)
            .map(|at| format!("c0000000-0000-4000-8000-{at:012}"))
            .collect()
    }

    #[test]
    fn a_filter_by_owners_names_each_owner_once() {
        let asked = json!({
            "userIds": [ADA, ADA.to_uppercase(), { "_type": "ObjectID", "value": ADA }],
            "teamIds": [OPS],
            "me": true,
            "myTeams": null,
        });
        assert_eq!(
            owned_by(asked),
            Ok(OwnedByFilter {
                matches: OwnersMatch::AnyOf,
                user_ids: vec![json!(ADA)],
                team_ids: vec![json!(OPS)],
                me: true,
                my_teams: false,
            })
        );
        for (word, matches) in [
            ("AnyOf", OwnersMatch::AnyOf),
            ("NoneOf", OwnersMatch::NoneOf),
        ] {
            for owners in [json!({ "me": true }), json!({ "myTeams": true })] {
                let mut asked = filter(owners);
                asked.insert("match".to_string(), json!(word));
                let read = OwnedByFilter::read(&asked).map(|read| read.matches);
                assert_eq!(read, Ok(matches), "{asked:?}");
            }
        }
        for (word, matches) in [
            ("AnyOwner", OwnersMatch::AnyOwner),
            ("NoOwner", OwnersMatch::NoOwner),
        ] {
            let asked = json!({ "match": word, "userIds": [], "teamIds": null, "me": false });
            assert_eq!(owned_by(asked).map(|read| read.matches), Ok(matches));
        }
    }

    /// Node's `OwnedBy`, word for word.
    #[test]
    fn a_filter_by_owners_that_cannot_be_read_says_what_to_send() {
        let nobody = |matches: &str| {
            format!("\"owners\" with match {matches} names at least one person (userIds, or me for the person asking) or team (teamIds, or myTeams for their teams).")
        };
        let somebody = |matches: &str| {
            format!("\"owners\" with match {matches} asks whether a record has owners at all, so it names no people or teams.")
        };
        let switch = |name: &str, given: &str| {
            format!("\"{name}\" of \"owners\" in the query is true or false, not {given}.")
        };
        let list = |name: &str| format!("\"{name}\" of \"owners\" in the query is a list of IDs.");
        let matches = |given: &str| {
            format!("Invalid match for \"owners\" in the query: {given}. It is one of AnyOf, NoneOf, AnyOwner, NoOwner.")
        };
        let cut = format!("\"{}…\"", "x".repeat(80));
        let too_many = "\"owners\" names at most 1000 people and teams together.".to_string();
        for (asked, refusal) in [
            (json!({}), nobody("AnyOf")),
            (json!({ "match": "AnyOf", "userIds": [] }), nobody("AnyOf")),
            (json!({ "match": "NoneOf", "me": false }), nobody("NoneOf")),
            (
                json!({ "match": "AnyOwner", "me": true }),
                somebody("AnyOwner"),
            ),
            (
                json!({ "match": "NoOwner", "teamIds": [OPS] }),
                somebody("NoOwner"),
            ),
            (
                json!({ "me": "true", "userIds": [ADA] }),
                switch("me", "\"true\""),
            ),
            (json!({ "myTeams": 1 }), switch("myTeams", "\"1\"")),
            (json!({ "userIds": ADA }), list("userIds")),
            (json!({ "teamIds": { "0": OPS } }), list("teamIds")),
            (json!({ "match": "Mine", "me": true }), matches("\"Mine\"")),
            (json!({ "match": true, "me": true }), matches("\"true\"")),
            (json!({ "match": "x".repeat(200) }), matches(&cut)),
            (
                json!({ "userIds": ids(0, 600), "teamIds": ids(600, 401) }),
                too_many,
            ),
        ] {
            assert_eq!(owned_by(asked.clone()), Err(refusal), "{asked}");
        }
        let most = json!({ "userIds": ids(0, 600), "teamIds": ids(600, 400), "me": true });
        assert!(owned_by(most).is_ok());
    }

    #[test]
    fn a_filter_by_linked_records_names_a_record() {
        let asked = json!({
            "match": "NoneOf",
            "relations": { "hosts": [], "monitorId": [OPS], "monitors": [ADA, ADA] },
        });
        assert_eq!(
            linked_to(asked),
            Ok(LinkedToFilter {
                matches: ListMatch::NoneOf,
                relations: vec![
                    ("monitorId".to_string(), vec![json!(OPS)]),
                    ("monitors".to_string(), vec![json!(ADA)]),
                ],
            })
        );

        let relations =
            "\"linkedTo\" in the query names its relations, each with the IDs it should reach.";
        let no_record =
            "\"linkedTo\" in the query names at least one record, through one relation.";
        let many = |count: usize| -> Map<String, Value> {
            (0..count)
                .map(|at| (format!("relation{at}"), json!([ADA])))
                .collect()
        };
        for (asked, refusal) in [
            (json!({}), relations),
            (json!({ "relations": [ADA] }), relations),
            (json!({ "relations": {} }), no_record),
            (
                json!({ "match": "NoneOf", "relations": { "monitors": [] } }),
                no_record,
            ),
            (
                json!({ "relations": { "monitors": ADA } }),
                "\"monitors\" of \"linkedTo\" in the query is a list of IDs.",
            ),
            (
                json!({ "relations": { "labels.name": [ADA] } }),
                "Invalid relation for \"linkedTo\" in the query: \"labels.name\". A relation is a column of the record, such as \"monitors\".",
            ),
            (
                json!({ "match": "NoOwner", "relations": { "monitors": [ADA] } }),
                "Invalid match for \"linkedTo\" in the query: \"NoOwner\". It is one of AnyOf, NoneOf.",
            ),
            (
                json!({ "relations": many(33) }),
                "\"linkedTo\" names at most 32 relations.",
            ),
            (
                json!({ "relations": { "hosts": ids(0, 1), "monitors": ids(0, 1000) } }),
                "\"linkedTo\" names at most 1000 records, every relation together.",
            ),
        ] {
            assert_eq!(
                linked_to(asked.clone()),
                Err(refusal.to_string()),
                "{asked}"
            );
        }
        assert!(linked_to(json!({ "relations": many(32) })).is_ok());
        assert!(linked_to(json!({ "relations": { "monitors": ids(0, 1000) } })).is_ok());
    }

    /// A body is read by the codec before anybody sees its filter: what it says is refused there
    /// in the same words, and nothing of it is dropped.
    #[test]
    fn a_body_with_a_filter_that_cannot_be_read_is_refused() {
        let body = |owners: Value| {
            let owners = json!({ "query": { "title": "Checkout", "owners": owners } });
            deserialize_value(&owners, false).map(serialize_value)
        };
        assert_eq!(
            body(json!({ "_type": "OwnedBy", "me": "true", "userIds": [ADA] })),
            Err(WireError::Filter(
                "\"me\" of \"owners\" in the query is true or false, not \"true\".".to_string()
            ))
        );
        let typed = json!({ "_type": "ObjectID", "value": OPS });
        assert_eq!(
            body(json!({ "_type": "OwnedBy", "match": "NoneOf", "teamIds": [typed] })),
            Ok(json!({ "query": { "title": "Checkout", "owners": {
                "_type": "OwnedBy", "match": "NoneOf", "userIds": [], "teamIds": [OPS],
            } } }))
        );
    }

    #[test]
    fn a_filter_of_groups_holds_one_and_each_names_a_field() {
        let read = |asked: Value| {
            let asked = filter(asked);
            read_filter_groups(&asked).map(|(matches, groups)| (matches, groups.len()))
        };
        let both = json!({ "match": "NoneOf", "groups": [{ "title": "a" }, { "title": "b" }] });
        assert_eq!(read(both), Ok((ListMatch::NoneOf, 2)));
        let no_group = "\"filterGroups\" in the query holds at least one group of filters.";
        let of_columns = |count: usize| -> Value {
            let columns = (0..count).map(|at| (format!("column{at}"), json!("a")));
            columns.collect::<Map<String, Value>>().into()
        };
        for (asked, refusal) in [
            (json!({ "match": "AnyOf" }), no_group),
            (json!({ "match": "NoneOf", "groups": [] }), no_group),
            (
                json!({ "groups": [{ "title": "a" }, {}] }),
                "Group 2 of \"filterGroups\" in the query names no column.",
            ),
            (
                json!({ "groups": [5] }),
                "Group 1 of \"filterGroups\" in the query is a filter: each column with what it must hold.",
            ),
            (
                json!({ "match": "AllOf", "groups": [{ "title": "a" }] }),
                "Invalid match for \"filterGroups\" in the query: \"AllOf\". It is one of AnyOf, NoneOf.",
            ),
            (
                json!({ "groups": vec![json!({ "title": "a" }); 33] }),
                "\"filterGroups\" holds at most 32 groups.",
            ),
            (
                json!({ "groups": [{ "title": "a" }, of_columns(17)] }),
                "A group of \"filterGroups\" names at most 16 columns.",
            ),
        ] {
            assert_eq!(read(asked.clone()), Err(refusal.to_string()), "{asked}");
        }
        let most = json!({ "groups": vec![of_columns(16); 32] });
        assert_eq!(read(most), Ok((ListMatch::AnyOf, 32)));
    }
}
