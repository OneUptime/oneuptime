//! Where a value of stored JSON is kept (Node's `RetiredCloudMetricSlot`: an object, and its
//! key on it). Node holds the objects themselves and writes through them; a slot here holds
//! the object's path from the root of the document a move is handed, and reads and writes the
//! same place of it.

use serde_json::{Map, Value};

/// One step down a JSON document: a key of an object, or an index of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Key(String),
    Index(usize),
}

/// Where a value is, from the root of a document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Path(Vec<Step>);

impl Path {
    /// The document itself.
    pub(crate) fn root() -> Self {
        Self(Vec::new())
    }

    /// The value at `key` of the object here.
    pub(crate) fn key(&self, key: &str) -> Self {
        let mut steps = self.0.clone();
        steps.push(Step::Key(key.to_string()));
        Self(steps)
    }

    /// The value at `index` of the list here.
    pub(crate) fn index(&self, index: usize) -> Self {
        let mut steps = self.0.clone();
        steps.push(Step::Index(index));
        Self(steps)
    }

    /// The value here, if there is one.
    pub(crate) fn get<'a>(&self, root: &'a Value) -> Option<&'a Value> {
        self.0.iter().try_fold(root, |value, step| match step {
            Step::Key(key) => value.as_object()?.get(key),
            Step::Index(index) => value.as_array()?.get(*index),
        })
    }

    /// The value here, to change.
    pub(crate) fn get_mut<'a>(&self, root: &'a mut Value) -> Option<&'a mut Value> {
        let mut current = root;
        for step in &self.0 {
            current = match step {
                Step::Key(key) => current.as_object_mut()?.get_mut(key)?,
                Step::Index(index) => current.as_array_mut()?.get_mut(*index)?,
            };
        }
        Some(current)
    }

    /// The object here (`asRecord`): none for anything else.
    pub(crate) fn record<'a>(&self, root: &'a Value) -> Option<&'a Map<String, Value>> {
        self.get(root)?.as_object()
    }

    /// The value at `key` of the object here (`asRecord(here)?.[key]`).
    pub(crate) fn field<'a>(&self, root: &'a Value, key: &str) -> Option<&'a Value> {
        self.record(root)?.get(key)
    }

    /// Whether the value at `key` of the object here is an object.
    pub(crate) fn has_record(&self, root: &Value, key: &str) -> bool {
        self.field(root, key).is_some_and(Value::is_object)
    }

    /// The paths of the list at `key` of the object here, each of an object (`asArray(...)`
    /// with `asRecord` kept), with each one's place in the list.
    pub(crate) fn records_of(&self, root: &Value, key: &str) -> Vec<Self> {
        let at = self.key(key);
        match at.get(root) {
            Some(Value::Array(items)) => items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.is_object())
                .map(|(index, _)| at.index(index))
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// Where a value is kept: an object, and its key on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Slot {
    /// The object.
    pub(crate) holder: Path,
    /// Its key.
    pub(crate) key: String,
}

impl Slot {
    /// The value at `key` of the object at `holder`.
    pub(crate) fn new(holder: Path, key: &str) -> Self {
        Self {
            holder,
            key: key.to_string(),
        }
    }

    /// What is kept there; none when nothing is (`undefined`).
    pub(crate) fn read<'a>(&self, root: &'a Value) -> Option<&'a Value> {
        self.holder.field(root, &self.key)
    }

    /// What is kept there, when it is text.
    pub(crate) fn text<'a>(&self, root: &'a Value) -> Option<&'a str> {
        self.read(root).and_then(Value::as_str)
    }

    /// Keeps `value` there.
    pub(crate) fn write(&self, root: &mut Value, value: Value) {
        if let Some(Value::Object(holder)) = self.holder.get_mut(root) {
            holder.insert(self.key.clone(), value);
        }
    }

    /// Keeps nothing there (`delete holder[key]`).
    pub(crate) fn remove(&self, root: &mut Value) {
        if let Some(Value::Object(holder)) = self.holder.get_mut(root) {
            holder.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_slot_reads_and_writes_the_place_its_path_names() {
        let mut root = json!({"a": [{"b": 1}, "x", {"b": 2}], "c": {"d": "text"}});
        let second = Path::root().key("a").index(2);
        let slot = Slot::new(second.clone(), "b");
        assert_eq!(slot.read(&root), Some(&json!(2)));
        slot.write(&mut root, json!(3));
        assert_eq!(root["a"][2]["b"], 3);
        slot.remove(&mut root);
        assert_eq!(root["a"][2], json!({}));
        assert_eq!(
            Slot::new(Path::root().key("c"), "d").text(&root),
            Some("text")
        );
        // Nothing is there, and nothing is written, where the path leads nowhere.
        let nowhere = Slot::new(Path::root().key("a").index(1), "b");
        assert_eq!(nowhere.read(&root), None);
        nowhere.write(&mut root, json!(1));
        assert_eq!(root["a"][1], "x");
        assert_eq!(
            Path::root().records_of(&root, "a"),
            vec![Path::root().key("a").index(0), second]
        );
        assert!(Path::root().records_of(&root, "c").is_empty());
        assert!(Path::root().has_record(&root, "c"));
        assert!(!Path::root().has_record(&root, "a"));
    }
}
