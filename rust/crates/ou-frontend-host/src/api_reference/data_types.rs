//! What the page of each data type says (`data_types.json`, by the page's path): its properties
//! or its values, an example, and the types it belongs with.

use super::catalog::{escape_html_attribute, ReferenceDataType, REFERENCE_DATA_TYPES};
use ou_schema_ir::OrderedJsonObject;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::LazyLock;

/// A property of a type.
#[derive(Debug, Deserialize)]
struct Property {
    name: String,
    /// Its type in words, naming other types of the reference: `Array<MonitorStep>`.
    #[serde(rename = "type")]
    kind: String,
    required: bool,
    description: String,
}

/// A value of an enum.
#[derive(Debug, Deserialize)]
struct EnumValue {
    value: String,
    description: String,
}

/// A type that has to do with this one.
#[derive(Debug, Deserialize)]
struct RelatedType {
    name: String,
    path: String,
    relationship: String,
}

/// One type's page.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DataTypePage {
    /// What the type is, at the head of its page.
    pub(super) description: String,
    #[serde(default)]
    is_enum: bool,
    #[serde(default)]
    properties: Vec<Property>,
    #[serde(default)]
    values: Vec<EnumValue>,
    json_example: String,
    #[serde(default)]
    related_types: Vec<RelatedType>,
    /// The types this one is part of, from the outermost to itself.
    #[serde(default)]
    type_hierarchy: Vec<Value>,
}

/// Every page, by its path. The file is this crate's own, and a test reads it.
static PAGES: LazyLock<HashMap<String, DataTypePage>> =
    LazyLock::new(|| serde_json::from_str(include_str!("data_types.json")).unwrap_or_default());

/// Where each type is described, by the name texts call it: its own, and `Date`'s and the
/// telemetry tables' `DateTime64`'s.
static TYPE_PATHS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    let types = REFERENCE_DATA_TYPES.iter();
    types
        .map(|data_type| (data_type.name, data_type.path))
        .chain([("Date", "date-time"), ("DateTime64", "date-time")])
        .collect()
});

/// Where the type is described that the schema calls `kind`: `Hashed String` is `HashedString`,
/// and a big or a small positive number is a `PositiveNumber`.
pub(super) fn path_of(kind: &str) -> Option<&'static str> {
    let size = ["Big ", "Small "];
    let sized = size.iter().find_map(|size| kind.strip_prefix(size));
    let name = sized.unwrap_or(kind).replace(' ', "");
    TYPE_PATHS.get(name.as_str()).copied()
}

/// The page of the type at `path`.
pub(super) fn page_of(path: &str) -> Option<&'static DataTypePage> {
    PAGES.get(path)
}

/// `text` as HTML, each type it names (`MonitorStep`) a link to that type's page.
fn with_links_to_types(text: &str, lang: &str) -> String {
    let is_in_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut html = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let in_word = is_in_word(first);
        let end = rest.find(|c| is_in_word(c) != in_word);
        let (part, after) = rest.split_at(end.unwrap_or(rest.len()));
        match TYPE_PATHS.get(part).filter(|_| in_word) {
            Some(path) => html.push_str(&format!(
                r#"<a href="/reference/{lang}/{path}" class="text-accent hover:text-accent-strong hover:underline font-medium">{part}</a>"#
            )),
            None => html.push_str(&escape_html_attribute(part)),
        }
        rest = after;
    }
    html
}

/// The `_type` an example is sent with and the keys beside it, in their order: `InBetween`,
/// `startValue` and `endValue`. None for an example that is sent as it is shown.
fn wrapper_of(example: &str) -> Option<(String, Vec<String>)> {
    let OrderedJsonObject(fields) = serde_json::from_str(example).ok()?;
    let (types, others): (Vec<_>, Vec<_>) = fields.into_iter().partition(|(key, _)| key == "_type");
    let (_, kind) = types.into_iter().next()?;
    let keys = others.into_iter().map(|(key, _)| key).collect();
    Some((kind.as_str()?.to_string(), keys))
}

/// What the page of `data_type` is drawn with (`views/data_type.html`).
pub(super) fn page_data(data_type: &ReferenceDataType, page: &DataTypePage, lang: &str) -> Value {
    let properties = page.properties.iter().map(|property| {
        json!({
            "name": property.name,
            "type": with_links_to_types(&property.kind, lang),
            "required": property.required,
            "description": with_links_to_types(&property.description, lang),
        })
    });
    let values = page.values.iter().map(|value| {
        json!({
            "value": value.value,
            "slug": value.value.to_lowercase().split_whitespace().collect::<Vec<_>>().join("-"),
            "description": with_links_to_types(&value.description, lang),
        })
    });
    let related_types = page.related_types.iter().map(|related| {
        let described = REFERENCE_DATA_TYPES
            .iter()
            .find(|one| one.path == related.path);
        json!({
            "name": related.name,
            "path": related.path,
            "relationship": related.relationship,
            "description": described.map(|one| one.description),
        })
    });
    let (wrapper_type, wrapper_keys) = wrapper_of(&page.json_example).unzip();
    json!({
        "title": data_type.name,
        "description": with_links_to_types(&page.description, lang),
        "isEnum": page.is_enum,
        "properties": properties.collect::<Vec<_>>(),
        "values": values.collect::<Vec<_>>(),
        "jsonExample": page.json_example,
        "jsonWrapperType": wrapper_type,
        "jsonWrapperKeys": wrapper_keys,
        "relatedTypes": related_types.collect::<Vec<_>>(),
        "typeHierarchy": page.type_hierarchy,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_type_has_a_page_and_every_page_a_type() {
        let mut described: Vec<&str> = PAGES.keys().map(String::as_str).collect();
        let mut listed: Vec<&str> = REFERENCE_DATA_TYPES.iter().map(|one| one.path).collect();
        described.sort_unstable();
        listed.sort_unstable();
        assert_eq!(described, listed);
    }

    #[test]
    fn a_page_holds_its_type_s_properties_or_values_and_leads_to_other_types() {
        let of = |path: &str| {
            let data_type = REFERENCE_DATA_TYPES.iter().find(|one| one.path == path);
            data_type
                .zip(page_of(path))
                .map(|(data_type, page)| page_data(data_type, page, "de"))
                .unwrap_or_default()
        };
        let steps = of("monitor-steps");
        assert_eq!(steps["properties"][0]["name"], "monitorStepsInstanceArray");
        assert_eq!(
            steps["properties"][0]["type"],
            r#"Array&lt;<a href="/reference/de/monitor-step" class="text-accent hover:text-accent-strong hover:underline font-medium">MonitorStep</a>&gt;"#
        );
        assert_eq!(steps["relatedTypes"][0]["path"], "monitor-step");
        let conditions = of("filter-condition");
        assert_eq!(conditions["isEnum"], true);
        assert!(conditions["values"]
            .as_array()
            .is_some_and(|values| !values.is_empty()));
    }

    #[test]
    fn the_keys_of_an_example_keep_their_order() {
        let between = r#"{"_type": "InBetween", "startValue": 1, "endValue": 2}"#;
        let keys = vec!["startValue".to_string(), "endValue".to_string()];
        assert_eq!(wrapper_of(between), Some(("InBetween".to_string(), keys)));
        assert_eq!(wrapper_of(r#"{"name": "All"}"#), None);
        assert_eq!(wrapper_of(r#""All""#), None);
    }
}
