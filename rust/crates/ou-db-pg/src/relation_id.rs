//! A many-to-one reference as a write names it (Node's `RelationIdUtil`): under its id
//! column (`cloudAccountId`), as a server write sends it, or as the relation
//! (`cloudAccount: { "_id": ... }`), as a dashboard form posts it. The two are one database
//! column, so a hook that checks or decides on a reference reads both, the id column first,
//! and refuses a write whose two names disagree.

use crate::id_values::is_typed_id;
use crate::props::DbError;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// The id `value` points a reference at (Node's `RelationIdUtil.read` of one name): an id
/// string, an id as the wire writes one (`{"_type": "ObjectID", "value": ...}`), or a
/// relation carrying `_id` or `id`. A typed id is its value, which is what is stored, whatever
/// else it holds. `None` for a value that names nothing: a clear (`null`), an empty string, a
/// relation with no id.
pub fn read(value: &Value) -> Option<String> {
    let names: &[&str] = if is_typed_id(value) {
        &["value"]
    } else {
        &["_id", "id"]
    };
    match value {
        Value::String(id) if !id.is_empty() => Some(id.clone()),
        Value::Object(relation) => {
            names
                .iter()
                .filter_map(|key| relation.get(*key))
                .find_map(|id| match id {
                    Value::String(id) if !id.is_empty() => Some(id.clone()),
                    Value::Number(id) => Some(id.to_string()),
                    Value::Object(_) => read(id),
                    _ => None,
                })
        }
        _ => None,
    }
}

/// Whether `data` writes the reference under any of `keys`, a clear included (Node's
/// `RelationIdUtil.isPresent`).
pub fn is_present(data: &Map<String, Value>, keys: &[&str]) -> bool {
    keys.iter().any(|key| data.contains_key(*key))
}

/// Node's `RelationIdUtil.readConsistent`: the id `data` points the reference at under every
/// name in `keys`, trimmed - `None` when it names none - refusing a write whose names
/// disagree: two ids, or an id and a clear. One id in two cases is one id. `title` names the
/// reference in the refusal.
pub fn read_consistent(
    data: &Map<String, Value>,
    keys: &[&str],
    title: &str,
) -> Result<Option<String>, DbError> {
    let mut first = None;
    let mut distinct = BTreeSet::new();
    let mut sent = Vec::new();
    let mut clears = false;
    for key in keys {
        let Some(value) = data.get(*key) else {
            continue;
        };
        sent.push(*key);
        let id = read(value)
            .map(|id| id.trim().to_string())
            .unwrap_or_default();
        if id.is_empty() {
            clears = true;
            continue;
        }
        distinct.insert(id.to_lowercase());
        first.get_or_insert(id);
    }
    if distinct.len() > 1 || (clears && !distinct.is_empty()) {
        return Err(DbError::BadData(conflict_message(title, &sent)));
    }
    Ok(first)
}

/// Node's `RelationIdUtil.readIntoIdColumn`: `read_consistent`, and, when the write named
/// the reference by its relation alone, its id written into the id column (the first key)
/// too, for the code after the hook that reads the id column.
pub fn read_into_id_column(
    data: &mut Map<String, Value>,
    keys: &[&str],
    title: &str,
) -> Result<Option<String>, DbError> {
    let id = read_consistent(data, keys, title)?;
    if let (Some(id), Some(id_column)) = (&id, keys.first()) {
        if !data.contains_key(*id_column) {
            data.insert((*id_column).to_string(), Value::String(id.clone()));
        }
    }
    Ok(id)
}

/// Node's `RelationIdUtil.stamp`: writes a reference the server decides under its id column
/// (the first key) - `None` clears it - and takes every other name of it out of the write,
/// so nothing a caller sent wins over it.
pub fn stamp(data: &mut Map<String, Value>, keys: &[&str], id: Option<&str>) {
    let Some((id_column, others)) = keys.split_first() else {
        return;
    };
    data.insert(
        (*id_column).to_string(),
        id.map_or(Value::Null, |id| Value::String(id.to_string())),
    );
    for key in others {
        data.remove(*key);
    }
}

/// Leaves a write to a record that has one owner, a person or a team, with the one it gives it to:
/// each reference under its id column alone, and the other cleared where it names one of the two.
/// A write that names both keeps both, and one that only clears one leaves the other alone.
/// `owners` are the names of each reference, its id column first, and its title in a refusal.
pub fn hold_to_one_owner(
    data: &mut Map<String, Value>,
    owners: [(&[&str], &str); 2],
) -> Result<(), DbError> {
    let mut is_given = [false; 2];
    for ((keys, title), is_given) in owners.into_iter().zip(&mut is_given) {
        if is_present(data, keys) {
            let owner = read_consistent(data, keys, title)?;
            stamp(data, keys, owner.as_deref());
            *is_given = owner.is_some();
        }
    }
    let [(first, _), (second, _)] = owners;
    let other = match is_given {
        [true, false] => second,
        [false, true] => first,
        _ => return Ok(()),
    };
    stamp(data, other, None);
    Ok(())
}

/// The refusal of a write that names one reference twice, differently (Node's
/// `RelationIdUtil.getConflictMessage`).
pub fn conflict_message(title: &str, keys_sent: &[&str]) -> String {
    let names = match keys_sent {
        [first @ .., last] if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        _ => keys_sent.concat(),
    };
    format!(
        "Conflicting {title} references were provided. {names} are names for the same field and must hold the same value: send only one of them, or the same id in each."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn data(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    const KEYS: [&str; 2] = ["cloudAccountId", "cloudAccount"];

    #[test]
    fn a_reference_is_read_under_either_of_its_names() -> Result<(), DbError> {
        assert_eq!(read(&json!("a")), Some("a".to_string()));
        assert_eq!(read(&json!({"_id": "b"})), Some("b".to_string()));
        assert_eq!(read(&json!({"id": "c"})), Some("c".to_string()));
        assert_eq!(read(&json!({"id": 7})), Some("7".to_string()));
        assert_eq!(
            read(&json!({"_type": "ObjectID", "value": "e"})),
            Some("e".to_string())
        );
        let wire_relation = json!({"_id": {"_type": "ObjectID", "value": "f"}});
        assert_eq!(read(&wire_relation), Some("f".to_string()));
        assert_eq!(read(&json!({"_type": "Name", "value": "g"})), None);
        // An ID is its value, whatever else it holds.
        let two = json!({"_type": "ObjectID", "value": "i", "_id": "j", "id": "k"});
        assert_eq!(read(&two), Some("i".to_string()));
        let empty = json!({"_type": "ObjectID", "value": "", "_id": "j"});
        assert_eq!(read(&empty), None);
        assert_eq!(
            read(&json!({"_id": null, "id": "h"})),
            Some("h".to_string())
        );
        assert_eq!(read(&json!({"name": "d"})), None);
        assert_eq!(read(&json!("")), None);
        assert_eq!(read(&Value::Null), None);
        assert_eq!(read(&json!(true)), None);

        let both = data(json!({"cloudAccountId": " A1 ", "cloudAccount": {"_id": "a1"}}));
        assert_eq!(
            read_consistent(&both, &KEYS, "Cloud Account")?,
            Some("A1".to_string())
        );
        assert_eq!(
            read_consistent(&data(json!({})), &KEYS, "Cloud Account")?,
            None
        );
        let cleared = data(json!({"cloudAccountId": null}));
        assert_eq!(read_consistent(&cleared, &KEYS, "Cloud Account")?, None);
        assert!(is_present(&cleared, &KEYS));
        assert!(!is_present(&data(json!({"name": "x"})), &KEYS));
        Ok(())
    }

    #[test]
    fn two_names_that_disagree_are_refused() {
        let two = data(json!({"cloudAccountId": "a1", "cloudAccount": {"_id": "b2"}}));
        let refused = read_consistent(&two, &KEYS, "Cloud Account");
        assert_eq!(
            refused,
            Err(DbError::BadData(
                "Conflicting Cloud Account references were provided. cloudAccountId and cloudAccount are names for the same field and must hold the same value: send only one of them, or the same id in each.".to_string()
            ))
        );
        let id_and_clear = data(json!({"cloudAccountId": "a1", "cloudAccount": null}));
        assert!(read_consistent(&id_and_clear, &KEYS, "Cloud Account").is_err());
        assert_eq!(
            conflict_message("Cost Group", &["a", "b", "c"]),
            "Conflicting Cost Group references were provided. a, b and c are names for the same field and must hold the same value: send only one of them, or the same id in each."
        );
        assert!(conflict_message("Cost Group", &["a"]).contains(" a are names"));
    }

    #[test]
    fn a_relation_alone_fills_the_id_column_and_a_stamp_leaves_one_name() -> Result<(), DbError> {
        let mut by_relation = data(json!({"cloudAccount": {"_id": "a1"}}));
        let id = read_into_id_column(&mut by_relation, &KEYS, "Cloud Account")?;
        assert_eq!(id, Some("a1".to_string()));
        assert_eq!(by_relation.get("cloudAccountId"), Some(&json!("a1")));

        let mut by_column = data(json!({"cloudAccountId": "a1"}));
        read_into_id_column(&mut by_column, &KEYS, "Cloud Account")?;
        assert_eq!(by_column, data(json!({"cloudAccountId": "a1"})));

        let mut nothing = data(json!({}));
        assert_eq!(
            read_into_id_column(&mut nothing, &KEYS, "Cloud Account")?,
            None
        );
        assert!(nothing.is_empty());

        let mut stamped = data(json!({"cloudAccount": {"_id": "b2"}}));
        stamp(&mut stamped, &KEYS, Some("a1"));
        assert_eq!(stamped, data(json!({"cloudAccountId": "a1"})));
        stamp(&mut stamped, &KEYS, None);
        assert_eq!(stamped, data(json!({"cloudAccountId": null})));
        stamp(&mut stamped, &[], Some("a1"));
        assert_eq!(stamped, data(json!({"cloudAccountId": null})));
        Ok(())
    }

    #[test]
    fn a_record_is_one_persons_or_one_teams() {
        const OWNERS: [(&[&str], &str); 2] =
            [(&["userId", "user"], "User"), (&["teamId", "team"], "Team")];
        for (sent, written) in [
            (
                json!({"userId": "u"}),
                json!({"userId": "u", "teamId": null}),
            ),
            (
                json!({"user": {"_id": "u"}}),
                json!({"userId": "u", "teamId": null}),
            ),
            (
                json!({"teamId": "t"}),
                json!({"userId": null, "teamId": "t"}),
            ),
            (
                json!({"team": {"_id": "t"}, "user": null}),
                json!({"userId": null, "teamId": "t"}),
            ),
            (
                json!({"userId": "u", "team": {"_id": "t"}}),
                json!({"userId": "u", "teamId": "t"}),
            ),
            (json!({"userId": null}), json!({"userId": null})),
            (json!({"team": null}), json!({"teamId": null})),
            (
                json!({"userId": "", "teamId": null}),
                json!({"userId": null, "teamId": null}),
            ),
            (json!({"name": "x"}), json!({"name": "x"})),
        ] {
            let mut left = data(sent.clone());
            assert_eq!(hold_to_one_owner(&mut left, OWNERS), Ok(()), "{sent}");
            assert_eq!(Value::Object(left), written, "{sent}");
        }
        let mut two = data(json!({"userId": "u", "user": {"_id": "v"}}));
        let refused = hold_to_one_owner(&mut two, OWNERS);
        assert_eq!(
            refused,
            Err(DbError::BadData(conflict_message(
                "User",
                &["userId", "user"]
            )))
        );
    }
}
