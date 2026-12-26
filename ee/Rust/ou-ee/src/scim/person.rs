//! A person as an identity provider describes them: what is kept of that, what a `PUT` or a
//! `PATCH` makes of it, and which address, name and phone number their account takes from it
//! (Node's `ProjectSCIMUserResource`).
//!
//! An attribute that is missing was never sent. One that is `null` was cleared.

use super::{parse_scim_filter, read_scim_active, strip_core_urn_prefix, ScimFilterTerm};
use ou_auth::oidc::is_valid_email;
use ou_db_pg::typed_values;
use serde_json::{json, Map, Value};

/// The most addresses, and the most phone numbers, that are kept of a person.
const MAX_ENTRIES: usize = 10;

/// The longest text that is kept, in characters: a longer one is cut.
const MAX_TEXT_LENGTH: usize = 500;

/// The same for the kind of an address or a number, such as "work".
const MAX_TYPE_LENGTH: usize = 50;

/// The longest path of a `PATCH` that is read.
const MAX_PATH_LENGTH: usize = 256;

const NAME_PARTS: [&str; 3] = ["givenName", "familyName", "formatted"];

/// What is kept of a person, or of one of their addresses and phone numbers.
type Attributes = Map<String, Value>;

/// What an operation of a `PATCH` does at its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Add,
    Replace,
    Remove,
}

impl Op {
    fn of(operation: &Value) -> Option<Self> {
        match operation["op"].as_str()?.to_ascii_lowercase().as_str() {
            "add" => Some(Self::Add),
            "replace" => Some(Self::Replace),
            "remove" => Some(Self::Remove),
            _ => None,
        }
    }
}

/// What a `PUT` or a `POST` - the whole person: what it leaves out is gone - or a `PATCH` makes of
/// what the connection has of them. A `PATCH` with no `Operations` sends attributes to replace.
pub(crate) fn merge_scim_user_attributes(
    existing: &Attributes,
    body: &Value,
    is_put: bool,
) -> Attributes {
    let mut person = match is_put {
        true => Attributes::new(),
        false => existing.clone(),
    };
    let Some(operations) = body["Operations"].as_array().filter(|_| !is_put) else {
        change_each(&mut person, Op::Replace, body);
        return person;
    };
    for operation in operations {
        let Some(op) = Op::of(operation) else {
            continue;
        };
        match operation["path"].as_str().filter(|path| !path.is_empty()) {
            Some(path) => change(&mut person, op, path, operation.get("value")),
            // A removal says what it removes.
            None if op == Op::Remove => {}
            None => change_each(&mut person, op, &operation["value"]),
        }
    }
    person
}

/// Every attribute of `attributes`, each as if it were the path of an operation of its own.
fn change_each(person: &mut Attributes, op: Op, attributes: &Value) {
    for (path, value) in attributes.as_object().into_iter().flatten() {
        change(person, op, path, Some(value));
    }
}

/// One operation at `path` (RFC 7644, section 3.5.2). An attribute OneUptime does not keep, or a
/// value it cannot read, changes nothing.
fn change(person: &mut Attributes, op: Op, path: &str, value: Option<&Value>) {
    let path = path.trim();
    if path.len() > MAX_PATH_LENGTH {
        return;
    }
    let attribute = strip_core_urn_prefix(&path.to_ascii_lowercase());
    for (list, key) in [("emails", "emails"), ("phonenumbers", "phoneNumbers")] {
        if let Some(rest) = attribute.strip_prefix(list) {
            // As it was written: a new entry takes its kind from there.
            let place = Place::of(&path[path.len() - rest.len()..]);
            let kept = person.get(key).and_then(entries).unwrap_or_default();
            if let Some(next) = place.and_then(|place| place.change(kept, op, value)) {
                person.insert(key.to_string(), next);
            }
            return;
        }
    }

    let cleared = Value::Null;
    let value = match op {
        Op::Remove => &cleared,
        Op::Add | Op::Replace => match value {
            Some(value) => value,
            None => return,
        },
    };
    let mut texts = ["userName", "externalId", "displayName"].into_iter();
    if let Some(key) = texts.find(|key| key.eq_ignore_ascii_case(&attribute)) {
        keep_text(person, key, value);
    } else if attribute == "name" && value.is_null() {
        person.insert("name".to_string(), Value::Null);
    } else if attribute == "name" && value.is_object() {
        // The parts that are not sent stay, but for the whole name the former parts made.
        let is_sent = |part: &str| attribute_of(value, part).is_some();
        let mut name = name_of(person);
        if is_sent("givenName") || is_sent("familyName") {
            name.remove("formatted");
        }
        for part in NAME_PARTS {
            if let Some(value) = attribute_of(value, part) {
                keep_text(&mut name, part, value);
            }
        }
        person.insert("name".to_string(), Value::Object(name));
    } else if let Some(part) = attribute.strip_prefix("name.") {
        let mut name = name_of(person);
        let mut parts = NAME_PARTS.into_iter();
        let part = parts.find(|known| known.eq_ignore_ascii_case(part));
        if part.is_some_and(|part| keep_text(&mut name, part, value)) {
            person.insert("name".to_string(), Value::Object(name));
        }
    }
}

fn name_of(person: &Attributes) -> Attributes {
    let name = person.get("name").and_then(Value::as_object);
    name.cloned().unwrap_or_default()
}

/// Keeps `value` as text under `key`, `null` as cleared. Whether it is anything that can be kept.
fn keep_text(attributes: &mut Attributes, key: &str, value: &Value) -> bool {
    let text = text_of(value, MAX_TEXT_LENGTH);
    let is_kept = text.is_some() || value.is_null();
    if is_kept {
        attributes.insert(key.to_string(), json!(text));
    }
    is_kept
}

/// Text as it is kept: cut to fit, and a number or a boolean written out.
fn text_of(value: &Value, longest: usize) -> Option<String> {
    match value {
        Value::String(text) => Some(text.chars().take(longest).collect()),
        Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// The value of an object's attribute, in whatever case its name is written (RFC 7643, section
/// 2.1).
fn attribute_of<'a>(object: &'a Value, name: &str) -> Option<&'a Value> {
    let mut attributes = object.as_object()?.iter();
    let found = attributes.find(|(key, _)| key.eq_ignore_ascii_case(name));
    found.map(|(_, value)| value)
}

/// The addresses or phone numbers an identity provider sends, as a list or one on its own. Those
/// without a value are left out.
fn entries(sent: &Value) -> Option<Vec<Attributes>> {
    let sent = match sent {
        Value::Null => return None,
        Value::Array(list) => list.as_slice(),
        one => std::slice::from_ref(one),
    };
    Some(sent.iter().filter_map(entry).take(MAX_ENTRIES).collect())
}

fn entry(sent: &Value) -> Option<Attributes> {
    // Some send the address or the number alone.
    let value = if sent.is_object() {
        attribute_of(sent, "value")?
    } else {
        sent
    };
    let mut entry = with_value(&text_of(value, MAX_TEXT_LENGTH)?);
    let kind = attribute_of(sent, "type").and_then(|kind| text_of(kind, MAX_TYPE_LENGTH));
    if let Some(kind) = kind {
        entry.insert("type".to_string(), json!(kind));
    }
    if let Some(is_primary) = attribute_of(sent, "primary").and_then(read_scim_active) {
        entry.insert("primary".to_string(), json!(is_primary));
    }
    Some(entry)
}

fn with_value(value: &str) -> Attributes {
    Attributes::from_iter([("value".to_string(), json!(value))])
}

/// What a path is about, of a person's addresses or phone numbers: those that meet every equality
/// of its filter (`emails[type eq "work"]`), or all of them; whole, or their value alone
/// (`emails[type eq "work"].value`).
struct Place {
    filter: Vec<ScimFilterTerm>,
    is_value: bool,
}

impl Place {
    /// Reads what follows the attribute in the path; `None` for one that is not understood.
    fn of(rest: &str) -> Option<Self> {
        let (filter, rest) = match rest.trim_start().strip_prefix('[') {
            Some(rest) => {
                let (filter, rest) = rest.rsplit_once(']')?;
                (parse_scim_filter(filter).ok()?, rest)
            }
            None => (Vec::new(), rest),
        };
        let is_kept = |term: &ScimFilterTerm| {
            term.sub_attribute.is_none()
                && !term.value.is_null()
                && ["value", "type", "primary"].contains(&term.attribute.as_str())
        };
        let rest = rest.trim().to_ascii_lowercase();
        let is_read = filter.iter().all(is_kept) && ["", ".value"].contains(&rest.as_str());
        is_read.then_some(Self {
            filter,
            is_value: !rest.is_empty(),
        })
    }

    /// What an operation makes of the list `kept`, `null` when it leaves nothing of it. `None` for
    /// a value that cannot be read.
    fn change(&self, mut kept: Vec<Attributes>, op: Op, value: Option<&Value>) -> Option<Value> {
        let is_meant = |entry: &Attributes| self.filter.iter().all(|term| meets(entry, term));
        let is_cleared = op == Op::Replace && value.is_some_and(Value::is_null);
        // Text at a filter is the value of what the filter finds, also without `.value`.
        let text = value.and_then(|value| text_of(value, MAX_TEXT_LENGTH));
        let text = text.filter(|_| self.is_value || !self.filter.is_empty());
        let sent = value.filter(|_| !self.is_value).and_then(entries);

        if op == Op::Remove || is_cleared {
            // Without a filter, a removal may list the ones it means.
            let listed = sent.filter(|_| self.filter.is_empty());
            kept.retain(|entry| match &listed {
                Some(listed) => !listed.iter().any(|one| is_same(entry, one)),
                None => !is_meant(entry),
            });
        } else if let Some(text) = text {
            let mut is_there = false;
            for entry in kept.iter_mut().filter(|entry| is_meant(entry)) {
                entry.insert("value".to_string(), json!(text));
                is_there = true;
            }
            if !is_there {
                kept.push(self.asked_for(with_value(&text)));
            }
        } else {
            let sent: Vec<Attributes> = sent?.into_iter().map(|one| self.asked_for(one)).collect();
            let mut at = kept.len();
            if op == Op::Replace || !self.filter.is_empty() {
                // The new ones stand where the first of the former ones stood.
                at = kept.iter().position(is_meant).unwrap_or(at);
                kept.retain(|entry| !is_meant(entry));
            }
            if sent.iter().any(is_primary) {
                // There is one primary address, and one primary number.
                for entry in kept.iter_mut().filter(|entry| is_primary(entry)) {
                    entry.insert("primary".to_string(), json!(false));
                }
            }
            for one in sent {
                match kept.iter_mut().find(|entry| is_same(entry, &one)) {
                    Some(entry) => entry.extend(one),
                    None => {
                        kept.insert(at, one);
                        at += 1;
                    }
                }
            }
        }
        kept.truncate(MAX_ENTRIES);
        Some(match kept.is_empty() {
            true => Value::Null,
            false => json!(kept),
        })
    }

    /// A new entry, with what the filter asks for where it does not say so itself.
    fn asked_for(&self, mut entry: Attributes) -> Attributes {
        for term in &self.filter {
            let asked = match term.attribute.as_str() {
                "type" => text_of(&term.value, MAX_TYPE_LENGTH).map(Value::String),
                "primary" => read_scim_active(&term.value).map(Value::Bool),
                _ => None,
            };
            if let Some(asked) = asked {
                entry.entry(term.attribute.clone()).or_insert(asked);
            }
        }
        entry
    }
}

fn is_primary(entry: &Attributes) -> bool {
    entry.get("primary") == Some(&Value::Bool(true))
}

/// Whether an address or a number meets one equality of a filter.
fn meets(entry: &Attributes, term: &ScimFilterTerm) -> bool {
    if term.attribute == "primary" {
        return Some(is_primary(entry)) == read_scim_active(&term.value);
    }
    is_same_text(entry.get(&term.attribute), Some(&term.value))
}

fn is_same_text(one: Option<&Value>, other: Option<&Value>) -> bool {
    let read = |text: Option<&Value>| Some(text?.as_str()?.to_lowercase());
    read(one).is_some_and(|text| Some(text) == read(other))
}

/// Whether two entries are one address or number: the same value, and not of two kinds.
fn is_same(one: &Attributes, other: &Attributes) -> bool {
    let kinds = (one.get("type"), other.get("type"));
    is_same_text(one.get("value"), other.get("value"))
        && (kinds.0.is_none() || kinds.1.is_none() || is_same_text(kinds.0, kinds.1))
}

/// Addresses or phone numbers in the order an account takes one: the primary one, then the first
/// of each of `kinds`, then the others.
fn preferred<'a>(entries: &'a Value, kinds: &[&str]) -> Vec<&'a Value> {
    let mut entries: Vec<&Value> = entries.as_array().into_iter().flatten().collect();
    entries.sort_by_key(|entry| {
        let kind = entry["type"].as_str().unwrap_or_default();
        let place = kinds
            .iter()
            .position(|known| known.eq_ignore_ascii_case(kind));
        let is_primary = read_scim_active(&entry["primary"]) == Some(true);
        (!is_primary, place.unwrap_or(kinds.len()))
    });
    entries
}

/// The addresses to sign in with, the best one first: the `userName`, which need not be one, then
/// the primary one of `emails`, the one at work and the others.
fn sign_in_addresses(person: &Value) -> impl Iterator<Item = &str> {
    let emails = preferred(&person["emails"], &["work"]);
    let emails = emails.into_iter().map(|entry| &entry["value"]);
    std::iter::once(&person["userName"])
        .chain(emails)
        .filter_map(Value::as_str)
        .map(str::trim)
}

/// The address the account signs in with: the first that is an email address.
pub(crate) fn extract_scim_account_email(person: &Value) -> Option<String> {
    let found =
        sign_in_addresses(person).find(|address| address.len() <= 254 && is_valid_email(address));
    found.map(str::to_ascii_lowercase)
}

/// The address a status page's reader signs in with, as it was sent: the first, whether or not it
/// is an email address.
pub(crate) fn status_page_reader_address(person: &Value) -> Option<&str> {
    sign_in_addresses(person).find(|address| !address.is_empty())
}

/// The name the account takes: the formatted one, else the given and the family name, else the
/// display name.
pub(crate) fn extract_scim_account_name(person: &Value) -> Option<String> {
    let text = |value: &Value| {
        let text = value
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty());
        text.map(str::to_string)
    };
    let name = &person["name"];
    let parts = ["givenName", "familyName"].map(|part| text(&name[part]));
    let parts = parts.into_iter().flatten().collect::<Vec<_>>().join(" ");
    text(&name["formatted"])
        .or_else(|| Some(parts).filter(|parts| !parts.is_empty()))
        .or_else(|| text(&person["displayName"]))
}

/// The phone number the account takes: the primary one, else the one at work, a mobile one, or
/// any. Text that is no phone number is passed over.
pub(crate) fn extract_scim_phone_number(person: &Value) -> Option<String> {
    let numbers = preferred(&person["phoneNumbers"], &["work", "mobile"]);
    let mut numbers = numbers
        .into_iter()
        .filter_map(|entry| entry["value"].as_str());
    numbers.find_map(|number| typed_values::phone(number).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a `PATCH` of these operations makes of a person of whom `kept` is known.
    fn patched(kept: &Value, operations: Value) -> Value {
        let kept = kept.as_object().cloned().unwrap_or_default();
        let body = json!({ "Operations": operations });
        Value::Object(merge_scim_user_attributes(&kept, &body, false))
    }

    #[test]
    fn an_operation_changes_the_numbers_it_names_and_leaves_the_others() {
        let work = json!({ "value": "+14155550101", "type": "work", "primary": true });
        let mobile = json!({ "value": "+14155550102", "type": "mobile" });
        let fax = json!({ "value": "+14155550103", "type": "fax" });
        let new = "+14155550199";
        let both = json!([work, mobile]);
        let new_mobile = json!([work, { "value": new, "type": "mobile" }]);
        let new_work = json!([{ "value": new, "type": "work", "primary": true }, mobile]);
        let no_primary = json!({ "value": "+14155550101", "type": "work", "primary": false });
        let at = |rest: &str| format!("phoneNumbers{rest}");
        let mobiles = at(r#"[type eq "mobile"]"#);
        let long = at(&format!(r#"[type eq "{}"]"#, "x".repeat(MAX_PATH_LENGTH)));
        let cases = [
            // Those a filter finds, by one attribute or by several, in any case.
            (
                "replace",
                format!("{mobiles}.value"),
                json!(new),
                &new_mobile,
            ),
            ("Add", format!("{mobiles}.value"), json!(new), &new_mobile),
            ("replace", mobiles.clone(), json!(new), &new_mobile),
            (
                "replace",
                mobiles.clone(),
                json!({ "value": new }),
                &new_mobile,
            ),
            (
                "replace",
                mobiles.clone(),
                json!([{ "Value": new }]),
                &new_mobile,
            ),
            (
                "replace",
                at(r#"[TYPE eq "Mobile"].Value"#),
                json!(new),
                &new_mobile,
            ),
            (
                "replace",
                at(r#"[primary eq "True"].value"#),
                json!(new),
                &new_work,
            ),
            (
                "replace",
                at("[primary eq false].value"),
                json!(new),
                &new_mobile,
            ),
            (
                "replace",
                at(r#"[type eq "work" and primary eq true].value"#),
                json!(new),
                &new_work,
            ),
            ("remove", mobiles.clone(), Value::Null, &json!([work])),
            (
                "Remove",
                format!("{mobiles}.value"),
                Value::Null,
                &json!([work]),
            ),
            (
                "replace",
                format!("{mobiles}.value"),
                Value::Null,
                &json!([work]),
            ),
            (
                "remove",
                at(r#"[value eq "+14155550102"]"#),
                Value::Null,
                &json!([work]),
            ),
            (
                "replace",
                at("[primary eq true]"),
                json!({ "value": new }),
                &json!([{ "value": new, "primary": true }, mobile]),
            ),
            // One that is not there yet is added with what the filter says of it.
            (
                "replace",
                at(r#"[type eq "Pager"].value"#),
                json!(new),
                &json!([work, mobile, { "value": new, "type": "Pager" }]),
            ),
            (
                "replace",
                at(r#"[value eq "+14155550103"].value"#),
                json!(new),
                &json!([work, mobile, { "value": new }]),
            ),
            (
                "add",
                at(r#"[type eq "fax" and primary eq true]"#),
                json!({ "value": new, "type": "other" }),
                &json!([no_primary, mobile, { "value": new, "type": "other", "primary": true }]),
            ),
            // The whole list.
            ("add", at(""), json!([fax]), &json!([work, mobile, fax])),
            ("add", at(""), fax.clone(), &json!([work, mobile, fax])),
            (
                "add",
                at(""),
                json!(new),
                &json!([work, mobile, { "value": new }]),
            ),
            ("add", at(""), json!([{ "value": "+14155550102" }]), &both),
            ("add", at(""), Value::Null, &both),
            (
                "add",
                at(""),
                json!([{ "value": "+14155550102", "type": "mobile", "primary": "True" }]),
                &json!([no_primary, { "value": "+14155550102", "type": "mobile", "primary": true }]),
            ),
            (
                "add",
                at(""),
                json!([{ "value": "+14155550102", "type": "other" }]),
                &json!([work, mobile, { "value": "+14155550102", "type": "other" }]),
            ),
            ("replace", at(""), json!([fax]), &json!([fax])),
            ("replace", at(""), Value::Null, &Value::Null),
            ("replace", at(""), json!([]), &Value::Null),
            ("remove", at(""), Value::Null, &Value::Null),
            (
                "remove",
                at(""),
                json!([{ "value": "+14155550102" }]),
                &json!([work]),
            ),
            ("remove", at(""), json!("+14155550102"), &json!([work])),
            ("remove", at(""), json!([{ "display": "Desk" }]), &both),
            (
                "replace",
                at(".value"),
                json!(new),
                &json!([{ "value": new, "type": "work", "primary": true }, { "value": new, "type": "mobile" }]),
            ),
            ("remove", at(".value"), json!([fax]), &Value::Null),
            // What is not understood changes nothing.
            ("move", mobiles.clone(), json!(new), &both),
            ("replace", at(".display"), json!(new), &both),
            ("replace", format!("{mobiles}.display"), json!(new), &both),
            ("remove", at(r#"[display eq "Desk"]"#), Value::Null, &both),
            ("remove", at(r#"[primary eq "maybe"]"#), Value::Null, &both),
            ("remove", at(r#"[type sw "mob"]"#), Value::Null, &both),
            ("remove", at("[]"), Value::Null, &both),
            ("remove", at(r#"[type eq "mobile""#), Value::Null, &both),
            ("remove", long, Value::Null, &both),
            (
                "replace",
                mobiles.clone(),
                json!([[new], { "type": "mobile" }]),
                &json!([work]),
            ),
        ];
        let kept = json!({ "phoneNumbers": both });
        for (op, path, value, numbers) in cases {
            let after = patched(&kept, json!([{ "op": op, "path": path, "value": value }]));
            assert_eq!(&after["phoneNumbers"], numbers, "{op} {path} {value}");
        }
        // An operation that has no value takes nothing away unless it is a removal.
        for operation in [
            json!({ "op": "replace", "path": "phoneNumbers" }),
            json!({ "op": "replace", "path": "displayName" }),
            json!({ "op": "add", "path": format!("{mobiles}.value") }),
            json!({ "path": "phoneNumbers" }),
            json!({ "op": "remove" }),
            json!({ "op": "remove", "path": "" }),
        ] {
            assert_eq!(patched(&kept, json!([operation])), kept, "{operation}");
        }
    }

    #[test]
    fn a_person_has_ten_numbers_at_most() {
        let number = |n: usize| json!({ "value": format!("+141555501{n:02}") });
        let numbers: Vec<Value> = (0..12).map(number).collect();
        let sent = json!({ "phoneNumbers": numbers });
        let kept = Value::Object(merge_scim_user_attributes(&Map::new(), &sent, true));
        assert_eq!(kept["phoneNumbers"], json!(numbers[..10]));
        let more = json!([{ "op": "add", "path": "phoneNumbers", "value": numbers[11] }]);
        assert_eq!(patched(&kept, more), kept);
    }

    #[test]
    fn attributes_are_read_under_a_path_or_as_paths_of_their_own() {
        let core = "urn:ietf:params:scim:schemas:core:2.0:User:";
        let one_by_one = json!([
            { "op": "Add", "path": "username", "value": "ada@acme.test" },
            { "op": "Add", "path": format!("{core}displayName"), "value": "Ada" },
            { "op": "Add", "path": format!("{core}emails[type eq \"Home\"].value"), "value": "ada@home.test" },
            { "op": "Add", "path": "name.FamilyName", "value": "Lovelace" },
            { "op": "Add", "path": "externalId", "value": 17 },
        ]);
        let together = json!([{ "op": "Add", "value": {
            "username": "ada@acme.test",
            "displayName": "Ada",
            "emails[type eq \"Home\"].value": "ada@home.test",
            "name.familyName": "Lovelace",
            "externalId": 17,
            "nickName": "Countess",
        } }]);
        let expected = json!({
            "userName": "ada@acme.test",
            "displayName": "Ada",
            "emails": [{ "value": "ada@home.test", "type": "Home" }],
            "name": { "familyName": "Lovelace" },
            "externalId": "17",
        });
        assert_eq!(patched(&json!({}), one_by_one), expected);
        assert_eq!(patched(&json!({}), together), expected);

        // Of no text, nothing is kept; what is too long is cut; a removal leaves an attribute empty.
        let long = "x".repeat(MAX_TEXT_LENGTH + 1);
        let changed = patched(
            &expected,
            json!([
                { "op": "replace", "path": "userName", "value": ["ada"] },
                { "op": "replace", "path": "displayName", "value": long },
                { "op": "remove", "path": "externalId" },
            ]),
        );
        assert_eq!(changed["userName"], "ada@acme.test");
        assert_eq!(changed["displayName"], long[1..]);
        assert_eq!(changed.get("externalId"), Some(&Value::Null));
    }

    #[test]
    fn a_change_of_one_part_of_a_name_keeps_the_others() {
        let ada = json!({ "givenName": "Ada", "familyName": "Byron", "formatted": "Ada Byron" });
        let cases = [
            // The whole name was made of the part that is another now.
            (
                "name",
                json!({ "familyName": "Lovelace" }),
                json!({ "givenName": "Ada", "familyName": "Lovelace" }),
            ),
            (
                "name",
                json!({ "GivenName": "Augusta", "formatted": "Augusta B" }),
                json!({ "givenName": "Augusta", "familyName": "Byron", "formatted": "Augusta B" }),
            ),
            ("name", json!({ "honorificPrefix": "Dr" }), ada.clone()),
            ("name", json!("Ada"), ada.clone()),
            ("name", Value::Null, Value::Null),
            (
                "name.formatted",
                Value::Null,
                json!({ "givenName": "Ada", "familyName": "Byron", "formatted": null }),
            ),
            ("name.familyName", json!({}), ada.clone()),
            ("name.middleName", json!("King"), ada.clone()),
        ];
        for (path, value, expected) in cases {
            let change = json!([{ "op": "replace", "path": path, "value": value }]);
            let after = patched(&json!({ "name": ada }), change);
            assert_eq!(after["name"], expected, "{path} {value}");
        }
    }

    #[test]
    fn an_account_takes_the_best_number_that_is_one() {
        let number =
            |last: u8, kind: &str| json!({ "value": format!("+1415555010{last}"), "type": kind });
        let mut primary = number(4, "other");
        primary["primary"] = json!(true);
        let cases = [
            (
                json!([
                    number(1, "fax"),
                    number(2, "mobile"),
                    number(3, "Work"),
                    primary
                ]),
                Some("+14155550104"),
            ),
            (
                json!([number(1, "fax"), number(2, "mobile"), number(3, "Work")]),
                Some("+14155550103"),
            ),
            (
                json!([number(1, "fax"), number(2, "mobile")]),
                Some("+14155550102"),
            ),
            (
                json!([{ "value": "ask at the desk", "type": "work" }, number(1, "fax")]),
                Some("+14155550101"),
            ),
            (
                json!([{ "value": "+1 (415) 555-0105", "type": "work" }]),
                Some("+14155550105"),
            ),
            (
                json!([{ "value": "ask at the desk", "primary": true }]),
                None,
            ),
            (Value::Null, None),
        ];
        for (numbers, expected) in cases {
            let taken = extract_scim_phone_number(&json!({ "phoneNumbers": numbers }));
            assert_eq!(taken.as_deref(), expected, "{numbers}");
        }
    }

    #[test]
    fn a_reader_signs_in_with_the_user_name_or_the_best_address_as_it_was_sent() {
        let emails = json!([
            { "value": "ada@home.test", "type": "home" },
            { "value": " not an address ", "type": "work" },
        ]);
        let cases = [
            (
                json!({ "userName": " Ada ", "emails": emails }),
                Some("Ada"),
            ),
            (
                json!({ "userName": " ", "emails": emails }),
                Some("not an address"),
            ),
            (json!({ "emails": null }), None),
        ];
        for (person, expected) in cases {
            assert_eq!(status_page_reader_address(&person), expected, "{person}");
        }
    }
}
