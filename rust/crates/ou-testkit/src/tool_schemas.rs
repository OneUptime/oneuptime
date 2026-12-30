//! What a model's provider refuses in the description of a tool.

use serde_json::Value;

/// The lists in a tool's JSON schema that do not say what is in them (`items`), at every depth,
/// each by its path: `properties.steps`. OpenAI and Azure OpenAI refuse a whole request ("array
/// schema missing items") for one such list in one of the tools it offers, whatever was asked.
pub fn lists_without_items(schema: &Value) -> Vec<String> {
    let mut found = Vec::new();
    walk(schema, String::new(), &mut found);
    found
}

fn walk(schema: &Value, path: String, found: &mut Vec<String>) {
    let Some(keywords) = schema.as_object() else {
        return;
    };
    let is_list = match keywords.get("type") {
        Some(Value::Array(kinds)) => kinds.iter().any(|kind| kind == "array"),
        kind => kind.is_some_and(|kind| kind == "array"),
    };
    if is_list && !keywords.get("items").is_some_and(Value::is_object) {
        found.push(path.clone());
    }
    for (keyword, value) in keywords {
        let at = if path.is_empty() {
            keyword.clone()
        } else {
            format!("{path}.{keyword}")
        };
        match (keyword.as_str(), value) {
            // Schemas by the name of what they describe.
            (
                "properties" | "patternProperties" | "$defs" | "definitions",
                Value::Object(named),
            ) => {
                for (name, schema) in named {
                    walk(schema, format!("{at}.{name}"), found);
                }
            }
            ("anyOf" | "oneOf" | "allOf" | "prefixItems", Value::Array(schemas)) => {
                for (index, schema) in schemas.iter().enumerate() {
                    walk(schema, format!("{at}.{index}"), found);
                }
            }
            ("items" | "additionalProperties" | "not", schema) => walk(schema, at, found),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_list_is_found_wherever_a_schema_holds_it() {
        let schema = json!({
            "type": "object",
            "properties": {
                "said": { "type": "array", "items": { "type": "string" } },
                "bare": { "type": "array" },
                "maybe": { "type": ["array", "null"] },
                "nested": {
                    "type": "array",
                    "items": { "type": "object", "properties": { "deep": { "type": "array" } } }
                },
                "either": { "anyOf": [{ "type": "string" }, { "type": "array", "items": true }] },
                "map": { "type": "object", "additionalProperties": { "type": "array" } },
                // Data, and an argument that is called as a keyword is.
                "type": { "type": "string", "default": { "type": "array" } }
            }
        });
        let mut found = lists_without_items(&schema);
        found.sort();
        assert_eq!(
            found,
            [
                "properties.bare",
                "properties.either.anyOf.1",
                "properties.map.additionalProperties",
                "properties.maybe",
                "properties.nested.items.properties.deep",
            ]
        );
        assert!(lists_without_items(&json!({ "type": "object" })).is_empty());
        assert!(lists_without_items(&Value::Null).is_empty());
    }
}
