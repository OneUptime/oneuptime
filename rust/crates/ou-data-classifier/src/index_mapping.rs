//! The fields of an index of a search cluster (Elasticsearch, OpenSearch), as its mapping lists
//! them.

use serde_json::{Map, Value};

/// How many names lead to an object whose fields are still read.
const MAX_NAMES: usize = 12;

/// The types of fields a scan has no use for, and how much room there is to name them.
#[derive(Debug, Clone, Copy)]
pub struct MappingRules<'a> {
    /// Types that hold nothing a scan could read.
    pub skipped: &'a [&'a str],
    /// Types that the cluster is asked to leave out of its answers.
    pub left_out: &'a [&'a str],
    /// Bytes that the address of a question may have.
    pub longest_address: usize,
}

/// What a scan needs to know of the fields of an index.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MappedFields {
    /// How many of them can be read.
    pub readable: usize,
    /// Whether `@timestamp` says when a document was written.
    pub has_timestamp: bool,
    /// The names of those that the cluster is asked to leave out: none if they do not fit into
    /// the address of the question together.
    pub left_out: Vec<String>,
}

impl MappedFields {
    /// Reads the answer to `GET /<index>/_mapping`.
    pub fn read(mapping: &Value, rules: MappingRules<'_>) -> Self {
        let mut reader = Reader {
            rules,
            names: Vec::new(),
            left_out_bytes: 0,
            fields: Self::default(),
        };
        if let Some(properties) = properties_of(mapping) {
            reader.walk(properties);
        }
        reader.fields
    }
}

/// The fields of the index an answer tells of. Up to version 6 a cluster names a type of
/// documents around them.
fn properties_of(mapping: &Value) -> Option<&Map<String, Value>> {
    let index = mapping.as_object()?.values().next()?;
    let mappings = index.get("mappings")?.as_object()?;
    let properties = match mappings.get("properties") {
        None if mappings.len() == 1 => mappings.values().next()?.get("properties"),
        properties => properties,
    };
    properties?.as_object()
}

struct Reader<'a> {
    rules: MappingRules<'a>,
    /// The names that lead to the field being read.
    names: Vec<&'a str>,
    /// What the names of the fields to leave out take, with the signs between them.
    left_out_bytes: usize,
    fields: MappedFields,
}

impl<'a> Reader<'a> {
    fn walk(&mut self, properties: &'a Map<String, Value>) {
        if self.names.len() > MAX_NAMES {
            return;
        }
        for (name, field) in properties {
            let Some(field) = field.as_object() else {
                continue;
            };
            self.names.push(name);
            match field.get("properties") {
                Some(properties) => {
                    if let Some(properties) = properties.as_object() {
                        self.walk(properties);
                    }
                }
                None => self.note(field.get("type").and_then(Value::as_str)),
            }
            self.names.pop();
        }
    }

    /// Notes the field that the names lead to.
    fn note(&mut self, kind: Option<&str>) {
        let kind = kind.unwrap_or("object");
        if !self.rules.skipped.contains(&kind) {
            self.fields.readable += 1;
        }
        if self.names == ["@timestamp"] && matches!(kind, "date" | "date_nanos") {
            self.fields.has_timestamp = true;
        }
        if self.rules.left_out.contains(&kind) {
            let bytes: usize = self.names.iter().map(|name| name.len() + 1).sum();
            self.left_out_bytes = self.left_out_bytes.saturating_add(bytes);
            if self.left_out_bytes > self.rules.longest_address {
                self.fields.left_out.clear();
            } else {
                self.fields.left_out.push(self.names.join("."));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RULES: MappingRules<'static> = MappingRules {
        skipped: &["boolean", "dense_vector"],
        left_out: &["binary", "dense_vector"],
        longest_address: 40,
    };

    fn read(properties: Value) -> MappedFields {
        let mapping = json!({ "orders-2026.01": { "mappings": { "properties": properties } } });
        MappedFields::read(&mapping, RULES)
    }

    #[test]
    fn a_mapping_tells_what_can_be_read_and_what_is_left_out() {
        let properties = json!({
            "@timestamp": { "type": "date" },
            "paid": { "type": "boolean" },
            "seen": { "type": "date" },
            "user": { "properties": {
                "email": { "type": "keyword" },
                "face": { "type": "dense_vector" },
                "meta": {},
                "nothing": { "properties": "none" },
            } },
            "receipt": { "type": "binary" },
            "bad": "no field",
        });
        let expected = MappedFields {
            readable: 5,
            has_timestamp: true,
            left_out: vec!["receipt".to_string(), "user.face".to_string()],
        };
        assert_eq!(read(properties.clone()), expected);
        // A cluster of version 6.
        let old = json!({ "orders": { "mappings": { "_doc": { "properties": properties } } } });
        assert_eq!(MappedFields::read(&old, RULES), expected);

        for none in [
            json!(null),
            json!({}),
            json!({ "orders": { "mappings": {} } }),
            json!({ "orders": { "mappings": { "a": {}, "b": { "properties": { "c": {} } } } } }),
        ] {
            assert_eq!(MappedFields::read(&none, RULES), MappedFields::default());
        }
    }

    #[test]
    fn only_a_date_of_the_document_itself_is_its_timestamp() {
        for (properties, has_timestamp) in [
            (json!({ "@timestamp": { "type": "date_nanos" } }), true),
            (json!({ "@timestamp": { "type": "keyword" } }), false),
            (
                json!({ "event": { "properties": { "@timestamp": { "type": "date" } } } }),
                false,
            ),
        ] {
            assert_eq!(
                read(properties.clone()).has_timestamp,
                has_timestamp,
                "{properties}"
            );
        }
    }

    #[test]
    fn names_that_do_not_fit_into_an_address_are_not_kept() {
        let binary = json!({ "type": "binary" });
        // With the sign behind each: 20 and 20 bytes.
        let long = "x".repeat(17);
        let fits = json!({ "a": { "properties": { &long: binary } }, "b": { "properties": { &long: binary } } });
        let left_out = read(fits).left_out;
        assert_eq!(left_out, [format!("a.{long}"), format!("b.{long}")]);
        let too_many = json!({
            "a": { "properties": { &long: binary } },
            "b": { "properties": { &long: binary } },
            "c": binary,
        });
        let fields = read(too_many);
        assert_eq!((fields.readable, fields.left_out.len()), (3, 0));
    }

    #[test]
    fn fields_are_read_thirteen_names_deep() {
        for (names, readable) in [(1, 1), (13, 1), (14, 0)] {
            let mut properties = json!({ "leaf": { "type": "keyword" } });
            for _ in 1..names {
                properties = json!({ "level": { "properties": properties } });
            }
            assert_eq!(read(properties).readable, readable, "{names}");
        }
    }
}
