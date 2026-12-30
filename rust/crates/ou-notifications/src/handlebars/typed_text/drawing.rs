//! Emails drawn so that each place of a template is shown, with markup in every value.

use super::walk::{Is, Need, Place, Walk};
use crate::email_templates::EMAIL_LANGUAGE_VARIABLE_NAMES;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The text that a drawing gives for `value`: one that a reader would miss if it were HTML.
pub(super) fn marked(value: &str) -> String {
    format!("<b>{value}</b> & \"name\"")
}

/// What an email is given for a value.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Given {
    Nothing,
    /// The text of [`marked`].
    Marked,
    /// Words that a branch of the template asks for.
    Words(String),
}

/// One email of a template, with the places that it shows.
#[derive(Default)]
pub(super) struct Drawing<'p> {
    /// What those places need. Every other value is marked.
    given: BTreeMap<&'p str, Given>,
    pub(super) places: Vec<&'p Place>,
}

impl<'p> Drawing<'p> {
    /// Drawings that show all of `places`, many in each. A place that asks for a value and for its
    /// absence is in none, as no email shows it.
    pub(super) fn of_all(places: &[&'p Place]) -> Vec<Self> {
        let mut drawings: Vec<Self> = Vec::new();
        for place in places {
            let fits = |(at, drawing): (usize, &Self)| Some((at, drawing.with(place)?));
            match drawings.iter().enumerate().find_map(fits) {
                Some((at, drawing)) => drawings[at] = drawing,
                None => drawings.extend(Self::default().with(place)),
            }
        }
        drawings
    }

    /// This drawing with `place` in it too, if one email can show them all.
    fn with(&self, place: &'p Place) -> Option<Self> {
        let mut given = self.given.clone();
        for Need { value, is } in &place.needs {
            let wanted = match is {
                Is::Nothing => Given::Nothing,
                Is::Exactly(words) => Given::Words(words.clone()),
                Is::Something | Is::Not(_) => self::given(&given, value),
            };
            given.insert(value.as_str(), wanted);
        }
        let own = self::given(&given, &place.value);
        given.insert(place.value.as_str(), own);
        let mut places = self.places.clone();
        places.push(place);
        let drawing = Self { given, places };
        let shows_all = drawing.places.iter().all(|place| drawing.shows(place));
        shows_all.then_some(drawing)
    }

    /// Whether the email shows `place` with its value marked.
    fn shows(&self, place: &Place) -> bool {
        let is_met = |need: &Need| {
            let given = given(&self.given, &need.value);
            let is_nothing = given == Given::Nothing || given == Given::Words(String::new());
            match &need.is {
                Is::Something => !is_nothing,
                Is::Nothing => is_nothing,
                Is::Exactly(words) => given == Given::Words(words.clone()),
                Is::Not(words) => given != Given::Words(words.clone()),
            }
        };
        given(&self.given, &place.value) == Given::Marked && place.needs.iter().all(is_met)
    }

    /// What the email is given: each value that `walk` found, those of `own` in words of ours.
    pub(super) fn variables(&self, walk: &Walk<'_>, own: &BTreeSet<&str>) -> Value {
        let mut variables = json!({});
        for value in &walk.values {
            // A list, or an item of one: it is given with the values in it.
            let is_in = |other: &String| {
                let rest = other.strip_prefix(value.as_str());
                rest.is_some_and(|rest| rest.starts_with(['.', '[']))
            };
            let is_language = EMAIL_LANGUAGE_VARIABLE_NAMES.contains(&value.as_str());
            if is_language || walk.values.iter().any(is_in) {
                continue;
            }
            let text = match given(&self.given, value) {
                Given::Nothing => continue,
                Given::Words(words) => words,
                Given::Marked if own.contains(value.as_str()) => "our own".to_owned(),
                Given::Marked => marked(value),
            };
            put(&mut variables, value, &Value::String(text));
        }
        for list in &walk.lists {
            if given(&self.given, list) == Given::Nothing {
                put(&mut variables, list, &Value::Null);
            }
        }
        // The server says which language an email is in. Persian is read from right to left.
        if given(&self.given, "isEmailRightToLeft") != Given::Nothing {
            for (name, value) in ou_i18n::email_language_variables_map(Some("fa")) {
                put(&mut variables, name, &json!(value));
            }
        }
        variables
    }
}

fn given(given: &BTreeMap<&str, Given>, value: &str) -> Given {
    given.get(value).cloned().unwrap_or(Given::Marked)
}

/// Puts `value` where `name` says: `incidents[].title` into each of a list's two items.
fn put(place: &mut Value, name: &str, value: &Value) {
    let (name, rest) = match name.split_once('.') {
        Some((name, rest)) => (name, Some(rest)),
        None => (name, None),
    };
    if !place.is_object() {
        *place = json!({});
    }
    let Some(name) = name.strip_suffix("[]") else {
        return match rest {
            Some(rest) => put(&mut place[name], rest, value),
            None => place[name] = value.clone(),
        };
    };
    if !place[name].is_array() {
        place[name] = json!([null, null]);
    }
    for item in place[name].as_array_mut().into_iter().flatten() {
        match rest {
            Some(rest) => put(item, rest, value),
            None => *item = value.clone(),
        }
    }
}
