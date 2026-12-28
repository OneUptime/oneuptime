//! What a workflow can be made of (Node's `getCatalog` and `searchWorkflowComponents` in
//! `Toolbox/WorkflowBuilderTools`): the Builder's built-in steps, then each model's record
//! steps and triggers, with the columns a record step can be given.
//!
//! The components are the Builder's own, written in TypeScript for it
//! (`packages/Common/Types/Workflow`). `components.json.gz` is the copy of what the server
//! reads of them that `Scripts/RustCodegen/GenerateWorkflowComponentCatalog.js` writes from
//! `ComponentCatalogForServer.ts`, and a test of the Builder's holds it to them.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::io::Read;
use std::sync::LazyLock;

use flate2::read::GzDecoder;
use serde::Deserialize;

/// The copy of the Builder's components, as `GenerateWorkflowComponentCatalog.js` wrote it.
const COMPONENTS_GZ: &[u8] = include_bytes!("components.json.gz");

/// A step or a trigger (`ComponentType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum ComponentType {
    /// What starts a run.
    Trigger,
    /// A step.
    Component,
}

impl ComponentType {
    /// As a graph keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trigger => "Trigger",
            Self::Component => "Component",
        }
    }
}

/// One of a Choice setting's choices: what is stored (`ArgumentChoice.value`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ArgumentChoice {
    /// What is stored.
    pub value: String,
}

/// A setting that is part of the step only while another one says so (`ArgumentShownWhen`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArgumentShownWhen {
    /// The other setting.
    pub argument_id: String,
    /// Its values this one is shown for.
    pub values: Vec<String>,
    /// Whether it is shown while the other is empty too.
    #[serde(default)]
    pub includes_empty: bool,
}

/// A required setting another one can make unnecessary (`ArgumentNotRequiredWhen`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArgumentNotRequiredWhen {
    /// The other setting.
    pub argument_id: String,
    /// Its values that make this one unnecessary; any value, when none are named.
    #[serde(default)]
    pub values: Option<Vec<String>>,
}

/// One of a step's settings (`Argument`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Argument {
    /// How a step's arguments name it.
    pub id: String,
    /// What the Builder calls it.
    pub name: String,
    /// What it holds (`ComponentInputType`): "Text", "JSON", "Database Query", ...
    #[serde(rename = "type")]
    pub input_type: String,
    /// Whether it has to be filled in (read through [`super::rules::is_argument_required`]).
    pub required: bool,
    /// What it is for.
    pub description: String,
    /// An example of it.
    #[serde(default)]
    pub placeholder: Option<String>,
    /// A Choice setting's choices, the first being what an empty one means.
    #[serde(default)]
    pub choices: Option<Vec<ArgumentChoice>>,
    /// The table whose records' IDs it takes.
    #[serde(default)]
    pub linked_table: Option<String>,
    /// When it is part of the step.
    #[serde(default)]
    pub shown_when: Option<ArgumentShownWhen>,
    /// When it need not be filled in.
    #[serde(default)]
    pub not_required_when: Option<ArgumentNotRequiredWhen>,
}

/// What a step gives the steps after it (`ReturnValue`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReturnValue {
    /// How a reference reads it.
    pub id: String,
    /// What the Builder calls it.
    pub name: String,
    /// What it is (`ComponentInputType`).
    #[serde(rename = "type")]
    pub value_type: String,
}

/// One of a step's outputs: a dot its connections leave from (`Port`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Port {
    /// How a connection names it.
    pub id: String,
    /// What its card calls it.
    pub title: String,
    /// When the run goes that way.
    pub description: String,
}

/// A step or trigger a workflow can be made of (`ComponentMetadata`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Component {
    /// How a step names it: "webhook", "if-else", "incident-create-one".
    pub id: String,
    /// What the Builder calls it.
    pub title: String,
    /// Where the Builder lists it.
    pub category: String,
    /// What it does.
    pub description: String,
    /// A trigger or a step.
    pub component_type: ComponentType,
    /// The table of a record step's records.
    #[serde(default)]
    pub table_name: Option<String>,
    /// Its settings.
    pub arguments: Vec<Argument>,
    /// What it gives later steps.
    pub return_values: Vec<ReturnValue>,
    /// Its outputs, unless its settings decide them ([`super::out_ports`]).
    pub out_ports: Vec<Port>,
}

impl Component {
    /// Whether it starts a run.
    pub fn is_trigger(&self) -> bool {
        self.component_type == ComponentType::Trigger
    }

    /// The setting of this id.
    pub fn argument(&self, id: &str) -> Option<&Argument> {
        self.arguments.iter().find(|argument| argument.id == id)
    }
}

/// The copy as it was written.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogFile {
    components: Vec<Component>,
    record_columns: HashMap<String, Vec<String>>,
}

/// Everything a workflow can be made of.
#[derive(Debug, Default)]
pub struct Catalog {
    components: Vec<Component>,
    by_id: HashMap<String, usize>,
    record_columns: HashMap<String, Vec<String>>,
}

impl Catalog {
    fn from_file(file: CatalogFile) -> Self {
        let by_id = file
            .components
            .iter()
            .enumerate()
            .map(|(index, component)| (component.id.clone(), index))
            .collect();
        Self {
            components: file.components,
            by_id,
            record_columns: file.record_columns,
        }
    }

    /// Every component, the built-in steps first.
    pub fn components(&self) -> &[Component] {
        &self.components
    }

    /// The component of this id (`getWorkflowComponent`).
    pub fn component(&self, id: &str) -> Option<&Component> {
        self.by_id
            .get(id)
            .and_then(|index| self.components.get(*index))
    }

    /// The columns a record step of `table` can be given, as Ask AI lists them
    /// (`describeRecordColumns`): "title: Long Text, required", "monitors: takes the ID of a
    /// Monitor".
    pub fn record_columns(&self, table: &str) -> &[String] {
        self.record_columns
            .get(table)
            .map_or(&[][..], Vec::as_slice)
    }

    /// The components a search finds, the best first (`searchWorkflowComponents`): every word
    /// of it found somewhere - in the title (it counts for most), the id, the category or the
    /// description - and only triggers or only steps when `trigger` says. What was asked for
    /// by its own name comes first, and a built-in step before a record step that happens to
    /// hold the word.
    pub fn search(&self, query: &str, trigger: Option<bool>) -> Vec<&Component> {
        let asked = super::js_lower(super::js_trim(query));
        let words: Vec<&str> = asked
            .split(super::is_js_whitespace)
            .filter(|word| !word.is_empty())
            .collect();
        let mut scored: Vec<(&Component, u32)> = Vec::new();
        for component in &self.components {
            if trigger.is_some_and(|trigger| trigger != component.is_trigger()) {
                continue;
            }
            let title = super::js_lower(&component.title);
            let id = super::js_lower(&component.id);
            let category = super::js_lower(&component.category);
            let description = super::js_lower(&component.description);
            let mut score = 0;
            let mut is_every_word_found = true;
            for word in &words {
                let found = if title.contains(word) { 4 } else { 0 }
                    + if id.contains(word) { 3 } else { 0 }
                    + if category.contains(word) { 2 } else { 0 }
                    + u32::from(description.contains(word));
                if found == 0 {
                    is_every_word_found = false;
                    break;
                }
                score += found;
            }
            if is_every_word_found {
                let by_name = if title == asked || id == asked {
                    100
                } else {
                    0
                };
                let built_in = u32::from(component.table_name.is_none());
                scored.push((component, score + by_name + built_in));
            }
        }
        // A stable sort, as JavaScript's is.
        scored.sort_by(|(a, a_score), (b, b_score)| {
            b_score
                .cmp(a_score)
                .then_with(|| super::locale_compare(&a.title, &b.title))
        });
        scored.into_iter().map(|(component, _)| component).collect()
    }
}

/// The catalog, read once. A copy that cannot be read is no catalog at all: a test reads it,
/// so that fails there, not here.
static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    let mut json = Vec::new();
    let read = GzDecoder::new(COMPONENTS_GZ)
        .read_to_end(&mut json)
        .map_err(|error| error.to_string())
        .and_then(|_| {
            serde_json::from_slice::<CatalogFile>(&json).map_err(|error| error.to_string())
        });
    match read {
        Ok(file) => Catalog::from_file(file),
        Err(error) => {
            tracing::error!("The workflow component catalog could not be read: {error}");
            Catalog::default()
        }
    }
});

/// Everything a workflow can be made of.
pub fn catalog() -> &'static Catalog {
    &CATALOG
}

/// The component of this id (`getWorkflowComponent`).
pub fn component(id: &str) -> Option<&'static Component> {
    catalog().component(id)
}

/// Orders two titles as the search's tie-break does (`localeCompare`).
pub fn title_order(a: &str, b: &str) -> Ordering {
    super::locale_compare(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::trial_features::workflow_component_calls_out;

    #[test]
    fn the_catalog_holds_every_built_in_step_and_each_models_record_steps() {
        let catalog = catalog();
        assert!(
            catalog.components().len() > 3_000,
            "{}",
            catalog.components().len()
        );
        let webhook = component("webhook");
        assert_eq!(webhook.map(Component::is_trigger), Some(true));
        let create = component("incident-create-one");
        assert_eq!(
            create.and_then(|component| component.table_name.as_deref()),
            Some("Incident")
        );
        assert!(catalog
            .record_columns("Incident")
            .iter()
            .any(|row| row == "title: Long Text, required"));
        assert!(catalog.record_columns("NoSuchTable").is_empty());
    }

    /// A step that runs code the project wrote, or asks an address it chose, waits for a card on a
    /// trial: also one that is added.
    #[test]
    fn a_step_that_takes_code_or_an_address_waits_for_a_card_on_a_trial() {
        for step in catalog().components() {
            let id = step.id.as_str();
            let mut settings = step.arguments.iter();
            let takes_one = settings.any(|s| matches!(s.input_type.as_str(), "JavaScript" | "URL"));
            // Email goes through a server the project names, and so does IRC.
            let is_sent = matches!(id, "send-email" | "irc-send-message-to-channel");
            let calls_out = !step.is_trigger() && (takes_one || is_sent);
            assert_eq!(workflow_component_calls_out(id), calls_out, "{id}");
        }
    }

    #[test]
    fn a_search_needs_every_word_and_puts_a_name_asked_for_first() {
        let catalog = catalog();
        let found: Vec<&str> = catalog
            .search("if else", None)
            .into_iter()
            .map(|component| component.id.as_str())
            .collect();
        assert_eq!(found.first(), Some(&"if-else"));
        let triggers = catalog.search("incident created", Some(true));
        assert!(triggers.iter().all(|component| component.is_trigger()));
        let webhook: Vec<&str> = catalog
            .search("Webhook", None)
            .into_iter()
            .map(|component| component.id.as_str())
            .collect();
        assert_eq!(webhook.first(), Some(&"webhook"));
        assert!(catalog.search("no such words anywhere", None).is_empty());
    }
}
