//! The secrets of a run that are JSON in themselves: a number, a list, an object. A setting in JSON
//! takes one as the value it is, and then no text holds it as it was written.

use std::collections::{BTreeSet, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::{iter, mem, ptr};

use ou_config::js_json::{self, JsObject, JsValue};
use ou_config::TextRoom;

use crate::js;
use crate::redaction::{
    json_forms, long_pieces, MIN_CARRIED_STRING_LENGTH, WORKFLOW_LOG_REDACTED_VALUE,
};

/// How much memory they may take in MB, as values and as JSON writes them: room for hundreds of a
/// cloud's service accounts, which are long ones. A run keeps several copies of each.
const MAX_SECRET_VALUES_MB: usize = 4;

/// How many of their texts are hidden on their own: of the long ones, and again of those that a
/// step had. Each is looked for at each place of all that the run writes.
pub(crate) const MAX_TEXTS_OF_SECRETS: usize = 1_000;

/// The secrets of a run that are JSON in themselves.
#[derive(Default, Clone)]
pub(crate) struct SecretValues {
    /// What the hashes are made with. Nobody knows it, so nobody can make a value with the hash of
    /// another one; where two have the same by chance, more is hidden than has to be.
    keys: RandomState,
    /// The hash of each secret.
    hashes: HashSet<u64>,
    /// Each secret as JSON writes it, and the long texts in them.
    texts: BTreeSet<String>,
    /// The other texts in them, once a step had them.
    had: BTreeSet<String>,
}

/// The values in another one, each with its name if that one is an object.
type Inner<'v> = Box<dyn Iterator<Item = (Option<String>, &'v JsValue)> + 'v>;

/// A value whose hash is being made.
struct Hashed<'v> {
    value: &'v JsValue,
    /// Its name, if it is in an object.
    name: Option<String>,
    /// The values in it that are left.
    left: Inner<'v>,
    /// What the hashes of the others come to.
    inner: u64,
    /// How many secrets were found before it.
    found: usize,
}

impl<'v> Hashed<'v> {
    fn new(name: Option<String>, value: &'v JsValue, found: usize) -> Self {
        let left: Inner<'v> = match value {
            JsValue::Array(items) => Box::new(items.iter().map(|item| (None, item))),
            JsValue::Object(fields) => {
                Box::new(fields.iter().map(|(name, field)| (Some(name), field)))
            }
            _ => Box::new(iter::empty()),
        };
        Self {
            value,
            name,
            left,
            inner: 0,
            found,
        }
    }

    fn hash(&self, keys: &RandomState) -> u64 {
        let kind = mem::discriminant(self.value);
        match self.value {
            JsValue::Null => keys.hash_one(kind),
            JsValue::Bool(flag) => keys.hash_one((kind, flag)),
            // JSON writes `-0` as `0`.
            JsValue::Number(number) => keys.hash_one((kind, (number + 0.0).to_bits())),
            JsValue::String(text) => keys.hash_one((kind, text)),
            JsValue::Array(_) | JsValue::Object(_) => keys.hash_one((kind, self.inner)),
        }
    }
}

impl SecretValues {
    pub(crate) fn is_empty(&self) -> bool {
        self.hashes.is_empty()
    }

    /// Adds each of `secrets` that is JSON in itself, as far as there is room for them. One without
    /// room is hidden as the text it is alone, like a secret that is no JSON.
    pub(crate) fn add(&mut self, secrets: &[String]) {
        let room = TextRoom::of_megabytes(MAX_SECRET_VALUES_MB);
        let mut pieces_left = MAX_TEXTS_OF_SECRETS;
        for secret in secrets {
            // What is no JSON takes no room from the others.
            if room.fits_value_of(secret).is_err() {
                continue;
            }
            // `parse` reads 512 levels at most (`js_json::MAX_DEPTH`): what calls itself for each of
            // them (`long_pieces`, `serde`) has the stack for that.
            let Some(value) = js_json::parse(secret).filter(says_something) else {
                continue;
            };
            if room.take_value_of(secret).is_err() || room.take_json(&value).is_err() {
                continue;
            }
            match &value {
                JsValue::String(text) => {
                    self.texts.insert(text.clone());
                }
                value => self.texts.extend(json_forms(value)),
            }
            let mut pieces = long_pieces(&value);
            pieces.truncate(pieces_left);
            pieces_left -= pieces.len();
            self.texts.extend(pieces);
            self.hashes.insert(self.read(&value).0);
        }
    }

    /// Hides from now on the texts in each secret that is in `values`, which a step was given or
    /// gave back: the steps after it can take one of them alone. Answers whether one is new.
    pub(crate) fn add_texts_in(&mut self, values: &JsValue) -> bool {
        if self.is_empty() {
            return false;
        }
        let before = self.had.len();
        let (_, mut left) = self.read(values);
        while let Some(value) = left.pop() {
            match value {
                JsValue::Array(items) => left.extend(items),
                JsValue::Object(fields) => left.extend(fields.iter().map(|(_, field)| field)),
                JsValue::String(text)
                    if self.had.len() < MAX_TEXTS_OF_SECRETS
                        && js::utf16_len(text) >= MIN_CARRIED_STRING_LENGTH
                        && !self.texts.contains(text) =>
                {
                    self.had.insert(text.clone());
                }
                _ => {}
            }
        }
        self.had.len() > before
    }

    /// The texts to take out of all that the run writes.
    pub(crate) fn texts(&self) -> impl Iterator<Item = &String> {
        self.texts.iter().chain(&self.had)
    }

    /// `values` with `[REDACTED]` for each secret in it. An object stays one: it holds what a step
    /// was given or gave back by its names.
    pub(crate) fn hidden_in(&self, values: JsValue) -> JsValue {
        match values {
            JsValue::Object(fields) => {
                let fields = fields.into_iter();
                let hidden = fields.map(|(name, value)| (name, self.hidden(value)));
                hidden.collect::<JsObject>().into()
            }
            value => self.hidden(value),
        }
    }

    fn hidden(&self, value: JsValue) -> JsValue {
        let (_, found) = self.read(&value);
        let found: HashSet<*const JsValue> = found.into_iter().map(ptr::from_ref).collect();
        if found.is_empty() {
            return value;
        }
        value.with_values(|value| {
            let is_secret = found.contains(&ptr::from_ref(value));
            is_secret.then(|| WORKFLOW_LOG_REDACTED_VALUE.into())
        })
    }

    /// The hash of `value`, and the secrets in it, of which none is in another one.
    ///
    /// Each value in it is hashed once, from the hashes of what is in that one. So this takes time
    /// in line with the size of `value`, however many secrets there are and however much alike. It
    /// is a loop, as what a script hands on can nest deeper than a thread's stack has room for.
    fn read<'v>(&self, value: &'v JsValue) -> (u64, Vec<&'v JsValue>) {
        let mut found = Vec::new();
        let mut current = Hashed::new(None, value, 0);
        // The ones it is in, the innermost last.
        let mut around = Vec::new();
        loop {
            if let Some((name, inner)) = current.left.next() {
                let inner = Hashed::new(name, inner, found.len());
                around.push(mem::replace(&mut current, inner));
                continue;
            }
            let hash = current.hash(&self.keys);
            if self.hashes.contains(&hash) {
                found.truncate(current.found);
                found.push(current.value);
            }
            let Some(outer) = around.pop() else {
                return (hash, found);
            };
            let name = mem::replace(&mut current, outer).name;
            current.inner = match name {
                // The fields of an object can be in any order.
                Some(name) => current.inner.wrapping_add(self.keys.hash_one((name, hash))),
                None => self.keys.hash_one((current.inner, hash)),
            };
        }
    }
}

/// Whether a secret that is `value` in JSON is told by it. `true`, `false`, `null` and what is
/// empty are in many a value, and say nothing. A number that no double holds is written as `null`.
fn says_something(value: &JsValue) -> bool {
    match value {
        JsValue::Number(number) => number.is_finite(),
        JsValue::String(text) => !text.is_empty(),
        JsValue::Array(items) => !items.is_empty(),
        JsValue::Object(fields) => !fields.is_empty(),
        JsValue::Bool(_) | JsValue::Null => false,
    }
}
