//! What an incident or alert that a workflow opens is about: the setting **Affected Resources**
//! of Create One Incident, Create One Alert, Incident From Another Tool and Alert From Another
//! Tool, looked up and added to the record's lists.
//!
//! A port of Node's `AffectedResourcesSetting`, `AffectedResourcesArgument` and
//! `AffectedResourceReferences`. Each entry is looked for in every kind of resource the record
//! can be linked to, whole and in any case: by name, by the addresses and identifiers the kind
//! is known by, or by ID. Everything it matches is linked, archived resources aside. An entry
//! that matches nothing never fails the step, and the run's log says what each one linked.
//!
//! Monitors are not among the kinds. Linking a monitor to an incident pauses its checks until
//! the incident is resolved: a choice to make in JSON Object, never the side effect of a name
//! that matched.
//!
//! Not as Node: a list an earlier step returned arrives here as its JSON text and is read as
//! the list, where Node looks for a resource called `["web-1"`; and a kind whose read failed is
//! named in the run's log, where Node only tells the server's.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use ou_config::js::{number_to_string, substring, trim};
use ou_db_pg::resolve_reference_id;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{entries_of, locale_order, Table};
use crate::components::{BaseModelStore, CalledAnyOf};
use crate::js;
use crate::principal::RunPrincipal;
use crate::step_log::StepLog;
use crate::types::WorkflowError;

/// The tables whose steps have the setting.
const TABLES_WITH_THE_SETTING: [&str; 2] = ["Incident", "Alert"];

/// The most entries one step looks up: a longer list is a payload pasted by mistake.
const MAX_REFERENCES: usize = 25;

/// The most resources one step links.
const MAX_LINKED: usize = 50;

/// The longest single entry: a name, an address or an ID.
const MAX_REFERENCE_LENGTH: usize = 200;

/// A kind of resource an incident or an alert can be linked to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Kind {
    table: &'static str,
    /// The record's list of them.
    relation: &'static str,
    /// What the run's log calls one.
    noun: &'static str,
    /// The columns whose text an entry is compared with. Identifiers only: a resource is never
    /// linked because its description mentions the entry.
    texts: &'static [&'static str],
    /// The columns holding values separated by commas, each of which an entry is compared with.
    lists: &'static [&'static str],
}

/// A kind known by its name alone.
const fn named(table: &'static str, relation: &'static str, noun: &'static str) -> Kind {
    Kind {
        table,
        relation,
        noun,
        texts: &["name"],
        lists: &[],
    }
}

/// Every kind, in the order the incident's Affected Resources card lists them
/// (`AI_AFFECTED_RESOURCE_KINDS`).
const KINDS: [Kind; 16] = [
    Kind {
        texts: &["name", "hostIdentifier"],
        lists: &["hostIpAddresses"],
        ..named("Host", "hosts", "host")
    },
    Kind {
        texts: &["name", "hostname", "dnsName"],
        ..named("NetworkDevice", "networkDevices", "network device")
    },
    named(
        "KubernetesCluster",
        "kubernetesClusters",
        "Kubernetes cluster",
    ),
    named("DockerHost", "dockerHosts", "Docker host"),
    named("PodmanHost", "podmanHosts", "Podman host"),
    named("ProxmoxCluster", "proxmoxClusters", "Proxmox cluster"),
    named("OpenStackCloud", "openStackClouds", "OpenStack cloud"),
    named("VMwareVCenter", "vmwareVCenters", "VMware vCenter"),
    named("XcpNgPool", "xcpNgPools", "XCP-ng pool"),
    named("CephCluster", "cephClusters", "Ceph cluster"),
    named("StorageArray", "storageArrays", "storage array"),
    named(
        "DockerSwarmCluster",
        "dockerSwarmClusters",
        "Docker Swarm cluster",
    ),
    named("IoTFleet", "iotFleets", "IoT fleet"),
    named("DatabaseServer", "databaseServers", "database server"),
    Kind {
        texts: &["name", "providerResourceId"],
        ..named("CloudResource", "cloudResources", "cloud resource")
    },
    named("Service", "services", "service"),
];

/// What the setting names, each entry once, as it was first written.
#[derive(Debug, Default, PartialEq, Eq)]
struct References {
    entries: Vec<String>,
    /// How many more there were than [`MAX_REFERENCES`].
    left_out: usize,
    /// What the entries are told apart by, those left out too.
    seen: BTreeSet<String>,
}

impl References {
    /// The entries of the setting: text split at commas, semicolons and line breaks, or a list
    /// of such texts and of numbers. Anything else names nothing.
    fn read(setting: Option<&Value>) -> Self {
        let mut references = Self::default();
        match setting {
            Some(Value::Array(items)) => references.add_all(items),
            Some(Value::String(text)) => match json_list(text) {
                Some(items) => references.add_all(&items),
                None => references.add_text(text),
            },
            Some(value) => references.add_all(std::slice::from_ref(value)),
            None => {}
        }
        references
    }

    fn add_all(&mut self, items: &[Value]) {
        for item in items {
            match item {
                Value::String(text) => self.add_text(text),
                Value::Number(number) => {
                    if let Some(number) = number.as_f64() {
                        self.add(&number_to_string(number));
                    }
                }
                _ => {}
            }
        }
    }

    fn add_text(&mut self, text: &str) {
        for entry in text.split([',', ';', '\n', '\r']) {
            self.add(entry);
        }
    }

    fn add(&mut self, entry: &str) {
        let entry = substring(trim(entry), MAX_REFERENCE_LENGTH);
        let entry = trim(&entry);
        if entry.is_empty() || !self.seen.insert(entry.to_lowercase()) {
            return;
        }
        if self.entries.len() < MAX_REFERENCES {
            self.entries.push(entry.to_string());
        } else {
            self.left_out += 1;
        }
    }
}

/// The items of `text` when it is a JSON list of texts and numbers.
fn json_list(text: &str) -> Option<Vec<Value>> {
    if !trim(text).starts_with('[') {
        return None;
    }
    let items: Vec<Value> = serde_json::from_str(text).ok()?;
    let names_resources = |item: &Value| item.is_string() || item.is_number();
    items.iter().all(names_resources).then_some(items)
}

/// Whether `text` is an ID (`ObjectID.isValidUUID`).
fn is_id(text: &str) -> bool {
    text.len() == 36 && Uuid::parse_str(text).is_ok()
}

/// A resource an entry names.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Resource {
    id: String,
    name: String,
}

/// What the entries of one step name.
struct Wanted {
    entries: Vec<String>,
    /// The entries in lower case, in the same order.
    keys: Vec<String>,
    /// The entries that are IDs, and those that are not, in lower case.
    ids: Vec<String>,
    names: Vec<String>,
    /// Which entries a resource answered.
    is_answered: Vec<bool>,
}

impl Wanted {
    fn new(entries: Vec<String>) -> Self {
        let keys: Vec<String> = entries.iter().map(|entry| entry.to_lowercase()).collect();
        let (ids, names) = keys.iter().cloned().partition(|key| is_id(key));
        Self {
            is_answered: vec![false; entries.len()],
            entries,
            keys,
            ids,
            names,
        }
    }

    /// The resources of `kind` among `rows` that an entry names, by name, each once.
    fn answered_by(&mut self, kind: &Kind, rows: &[Value]) -> Vec<Resource> {
        let mut seen = BTreeSet::new();
        let mut resources: Vec<Resource> = rows
            .iter()
            .filter(|row| row.get("isArchived") != Some(&Value::Bool(true)))
            .filter_map(|row| {
                let id = row.get("_id").and_then(Value::as_str)?.to_lowercase();
                let known_by = known_by(kind, row, &id);
                let mut is_named = false;
                for (key, is_answered) in self.keys.iter().zip(&mut self.is_answered) {
                    if known_by.contains(key) {
                        *is_answered = true;
                        is_named = true;
                    }
                }
                (is_named && seen.insert(id.clone())).then(|| Resource {
                    id,
                    name: trim(text_of(row, "name")).to_string(),
                })
            })
            .collect();
        resources.sort_by(by_name);
        resources
    }

    /// The entries nothing answered, as written.
    fn unanswered(&self) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .zip(&self.is_answered)
            .filter(|(_, is_answered)| !**is_answered)
            .map(|(entry, _)| entry.as_str())
    }
}

fn text_of<'a>(row: &'a Value, column: &str) -> &'a str {
    row.get(column).and_then(Value::as_str).unwrap_or_default()
}

fn by_name(a: &Resource, b: &Resource) -> Ordering {
    locale_order(&a.name, &b.name).then_with(|| a.id.cmp(&b.id))
}

/// What a resource of `kind` is known by, in lower case.
fn known_by(kind: &Kind, row: &Value, id: &str) -> BTreeSet<String> {
    let texts = kind.texts.iter().map(|column| text_of(row, column));
    let listed = kind
        .lists
        .iter()
        .flat_map(|column| text_of(row, column).split(','));
    texts
        .chain(listed)
        .map(|value| trim(value).to_lowercase())
        .filter(|value| !value.is_empty())
        .chain([id.to_string()])
        .collect()
}

/// `linked`, added to the record's list `relation`: each resource once, after those the list
/// holds already.
fn add_to_list(fields: &mut Map<String, Value>, relation: &str, linked: &[&Resource]) {
    let held = match fields.remove(relation) {
        Some(Value::Array(items)) => items,
        Some(single) if js::is_truthy(&single) => vec![single],
        _ => Vec::new(),
    };
    let mut ids = BTreeSet::new();
    let mut list: Vec<Value> = held
        .into_iter()
        .filter(|item| resolve_reference_id(item).is_none_or(|id| ids.insert(id.to_lowercase())))
        .collect();
    for resource in linked {
        if ids.insert(resource.id.clone()) {
            list.push(json!({ "_id": resource.id }));
        }
    }
    fields.insert(relation.to_string(), Value::Array(list));
}

/// Those of the lists `lists` that the incident template `template_id` has, as an incident gets
/// them. Read as the step: one that it may not read gives none, and declaring from it is refused.
async fn lists_of_template(
    template_id: &str,
    lists: &[&str],
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
) -> Result<Map<String, Value>, WorkflowError> {
    let templates = Table::find("IncidentTemplate");
    let select: Map<String, Value> = lists
        .iter()
        .filter(|list| templates.is_some_and(|table| table.is_column(list)))
        .map(|list| ((*list).to_string(), json!({ "_id": true })))
        .collect();
    if select.is_empty() {
        return Ok(select);
    }
    let query = Map::from_iter([
        ("_id".to_string(), json!(template_id)),
        ("projectId".to_string(), json!(principal.project_id)),
    ]);
    let found = store
        .find_many("IncidentTemplate", principal, &query, Some(&select), 1)
        .await?;
    let mut template = found.into_iter().next().map(entries_of).unwrap_or_default();
    template.retain(|column, _| select.contains_key(column));
    Ok(template)
}

/// Links what the setting names to the record `fields` is to become, before it is created. Does
/// nothing for a table without the setting, or for a setting left empty.
///
/// An incident gets a list of its template `template_id` only where it has none of its own, so a
/// list that gains a resource here starts from the template's.
///
/// # Errors
///
/// When the template could not be read.
pub(crate) async fn link_affected_resources_setting(
    table_name: &str,
    fields: &mut Map<String, Value>,
    template_id: Option<&str>,
    setting: Option<&Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut StepLog,
) -> Result<(), WorkflowError> {
    let Some(table) = Some(table_name)
        .filter(|name| TABLES_WITH_THE_SETTING.contains(name))
        .and_then(Table::find)
    else {
        return Ok(());
    };
    let References {
        entries, left_out, ..
    } = References::read(setting);
    if entries.is_empty() {
        return Ok(());
    }
    if left_out > 0 {
        logs.push(format!(
            "Affected Resources: only the first {MAX_REFERENCES} entries are looked up; {left_out} more were left out."
        ));
    }

    let mut wanted = Wanted::new(entries);
    let mut found: Vec<(&Kind, Resource)> = Vec::new();
    let (mut refused, mut failed) = (Vec::new(), Vec::new());
    for kind in KINDS.iter().filter(|kind| table.is_column(kind.relation)) {
        let called = CalledAnyOf {
            ids: &wanted.ids,
            names: &wanted.names,
            texts: kind.texts,
            lists: kind.lists,
        };
        let read = store.find_called(kind.table, principal, &called).await;
        match read {
            Ok(rows) => {
                let resources = wanted.answered_by(kind, &rows);
                found.extend(resources.into_iter().map(|resource| (kind, resource)));
            }
            Err(WorkflowError::NotAuthorized(_)) => refused.push(kind.noun),
            Err(error) => {
                tracing::error!(
                    kind = kind.table,
                    %error,
                    "affected resources of a workflow's step could not be looked up"
                );
                failed.push(kind.noun);
            }
        }
    }

    let left_over = found.len().saturating_sub(MAX_LINKED);
    found.truncate(MAX_LINKED);
    if let Some(template_id) = template_id {
        let gaining = found.iter().map(|(kind, _)| kind.relation);
        let without: Vec<&str> = gaining.filter(|list| !fields.contains_key(*list)).collect();
        fields.extend(lists_of_template(template_id, &without, store, principal).await?);
    }
    for kinds in found.chunk_by(|(a, _), (b, _)| a.table == b.table) {
        if let Some((kind, _)) = kinds.first() {
            let linked: Vec<&Resource> = kinds.iter().map(|(_, resource)| resource).collect();
            add_to_list(fields, kind.relation, &linked);
        }
    }

    if !found.is_empty() {
        let linked: Vec<String> = found
            .iter()
            .map(|(kind, resource)| match resource.name.as_str() {
                "" => format!("{} {}", kind.noun, resource.id),
                name => format!("{} {name}", kind.noun),
            })
            .collect();
        logs.push(format!("Affected Resources: linked {}.", linked.join(", ")));
    }
    logs.extend(wanted.unanswered().map(|entry| {
        format!(
            "Affected Resources: nothing in this project is called \"{entry}\", so it was not linked."
        )
    }));
    if !refused.is_empty() {
        logs.push(format!(
            "Affected Resources: this workflow may not read {} records, so none of them was looked up.",
            refused.join(", ")
        ));
    }
    if !failed.is_empty() {
        logs.push(format!(
            "Affected Resources: {} records could not be read, so none of them was linked.",
            failed.join(", ")
        ));
    }
    if left_over > 0 {
        logs.push(format!(
            "Affected Resources: only {MAX_LINKED} resources are linked at once; {left_over} more were left out."
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use async_trait::async_trait;

    use super::*;
    use crate::base_model::run_base_model_component;
    use crate::components::{pascal_case_to_dashes, InMemoryBaseModelStore};

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    /// What Node's own code answers for the kinds, the values a setting can hold, and whole
    /// steps over the same rows.
    const NODE: &str = include_str!("../../tests/fixtures/affected_resources.json");

    const PROJECT: &str = "00000000-0000-0000-0000-0000000000a1";
    const OTHER_PROJECT: &str = "00000000-0000-0000-0000-0000000000b2";
    const TEMPLATE: &str = "00000000-0000-0000-0000-0000000000c3";

    fn uid(n: usize) -> String {
        format!("00000000-0000-0000-0000-{n:012}")
    }

    fn object(value: &Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn texts(value: &Value) -> Vec<String> {
        let items = value.as_array().into_iter().flatten();
        items
            .filter_map(|item| Some(item.as_str()?.to_string()))
            .collect()
    }

    /// Records in memory; some tables the run may not read, some that cannot be read.
    #[derive(Debug, Default)]
    struct Records {
        held: InMemoryBaseModelStore,
        refused: Vec<String>,
        failing: Vec<String>,
    }

    impl Records {
        /// The rows of Node's fixture, those of another project too.
        fn of(node: &Value) -> Self {
            let records = Self::default();
            for row in node["rows"].as_array().into_iter().flatten() {
                if row["isDeleted"] == json!(true) {
                    continue;
                }
                let elsewhere = row["isElsewhere"] == json!(true);
                records.held.seed_record(
                    row["table"].as_str().unwrap_or_default(),
                    if elsewhere { OTHER_PROJECT } else { PROJECT },
                    row["_id"].as_str().unwrap_or_default(),
                    object(row),
                    false,
                );
            }
            records
        }

        /// Hosts called `host 1`, `host 2` and so on.
        fn hosts(count: usize) -> Self {
            let records = Self::default();
            for n in 1..=count {
                let host =
                    object(&json!({ "name": format!("host {n}"), "hostIdentifier": "rack" }));
                records
                    .held
                    .seed_record("Host", PROJECT, &uid(n), host, false);
            }
            records
        }

        /// Creates a record with these settings: its lists of resources, and the run's log.
        async fn create(
            &self,
            table: &str,
            settings: Value,
        ) -> Fallible<(BTreeMap<String, Vec<String>>, Vec<String>)> {
            let run = RunPrincipal {
                project_id: PROJECT.to_string(),
                workflow_id: "wf-1".to_string(),
                ..RunPrincipal::default()
            };
            let mut log = StepLog::default();
            let component = format!("{}-create-one", pascal_case_to_dashes(table));
            let outcome = run_base_model_component(
                &component,
                table,
                &object(&settings),
                self,
                &run,
                &mut log,
            )
            .await?;
            assert_eq!(outcome.execute_port, "success", "{log:?}");
            let id = outcome.return_values["model"]["_id"].clone();
            let asked = Map::from_iter([("_id".to_string(), Value::from(id))]);
            let created = self.held.find_many(table, &run, &asked, None, 1).await?;
            let created = created.first().ok_or("no record")?;
            let mut lists = BTreeMap::new();
            for (field, value) in object(created) {
                let ids = ou_db_pg::resolve_reference_ids(&value);
                if value.is_array() && !ids.is_empty() {
                    lists.insert(field, ids.iter().map(|id| id.to_lowercase()).collect());
                }
            }
            Ok((lists, log.to_vec()))
        }
    }

    #[async_trait]
    impl BaseModelStore for Records {
        async fn is_private_record(&self, table: &str, id: &str) -> bool {
            self.held.is_private_record(table, id).await
        }

        async fn create_one(
            &self,
            table: &str,
            principal: &RunPrincipal,
            data: Map<String, Value>,
        ) -> Result<Value, WorkflowError> {
            self.held.create_one(table, principal, data).await
        }

        async fn find_many(
            &self,
            table: &str,
            principal: &RunPrincipal,
            query: &Map<String, Value>,
            select: Option<&Map<String, Value>>,
            limit: usize,
        ) -> Result<Vec<Value>, WorkflowError> {
            if self.refused.iter().any(|refused| refused == table) {
                return Err(WorkflowError::NotAuthorized("refused".to_string()));
            }
            if self.failing.iter().any(|failing| failing == table) {
                return Err(WorkflowError::Internal("the database is down".to_string()));
            }
            self.held
                .find_many(table, principal, query, select, limit)
                .await
        }

        async fn update_many(
            &self,
            table: &str,
            principal: &RunPrincipal,
            query: &Map<String, Value>,
            data: &Map<String, Value>,
            skip: usize,
            limit: usize,
        ) -> Result<usize, WorkflowError> {
            self.held
                .update_many(table, principal, query, data, skip, limit)
                .await
        }

        async fn delete_many(
            &self,
            table: &str,
            principal: &RunPrincipal,
            query: &Map<String, Value>,
            skip: usize,
            limit: usize,
        ) -> Result<usize, WorkflowError> {
            self.held
                .delete_many(table, principal, query, skip, limit)
                .await
        }
    }

    /// The kinds are Node's, in its order, known by the same columns, and monitors are not among
    /// them.
    #[test]
    fn the_kinds_and_what_each_is_known_by_are_nodes() -> Fallible<()> {
        let node: Value = serde_json::from_str(NODE)?;
        let kinds: Vec<Value> = KINDS
            .iter()
            .map(|kind| {
                json!({
                    "table": kind.table, "relation": kind.relation, "noun": kind.noun,
                    "texts": kind.texts, "lists": kind.lists
                })
            })
            .collect();
        assert_eq!(json!(kinds), node["kinds"]);
        for kind in &KINDS {
            assert_ne!(kind.table, "Monitor");
            let table = Table::find(kind.table).ok_or(kind.table)?;
            for column in ["_id", "projectId", "isArchived"]
                .iter()
                .chain(kind.texts)
                .chain(kind.lists)
            {
                assert!(table.is_column(column), "{}.{column}", kind.table);
            }
            for record in TABLES_WITH_THE_SETTING {
                let (related, is_list) = Table::find(record)
                    .and_then(|record| record.relation(kind.relation))
                    .ok_or(kind.relation)?;
                assert_eq!((related.name(), is_list), (kind.table, true), "{record}");
            }
        }
        Ok(())
    }

    #[test]
    fn a_setting_names_each_entry_once_in_the_order_written() -> Fallible<()> {
        let node: Value = serde_json::from_str(NODE)?;
        let values = node["values"].as_array().ok_or("values")?;
        assert!(values.len() > 20);
        for one in values {
            let read = References::read(Some(&one["value"]));
            assert_eq!(read.entries, texts(&one["references"]), "{}", one["value"]);
            assert_eq!(json!(read.left_out), one["leftOut"], "{}", one["value"]);
        }
        assert_eq!(References::read(None), References::default());
        Ok(())
    }

    /// A template that is one value gives a list as its JSON text.
    #[test]
    fn a_list_an_earlier_step_returned_names_what_it_lists() -> Fallible<()> {
        let list = json!(["WAN-RTR-01", "10.0.4.1, web 2", 42]);
        let entries = ["WAN-RTR-01", "10.0.4.1", "web 2", "42"];
        for text in [
            list.to_string(),
            serde_json::to_string_pretty(&list)?,
            format!(" {list}\n"),
        ] {
            assert_eq!(References::read(Some(&json!(text))).entries, entries);
        }
        // What is no list of names is text like any other.
        for (text, entries) in [
            ("[core] switch 1, b", vec!["[core] switch 1", "b"]),
            ("[{\"name\":\"a\"}]", vec!["[{\"name\":\"a\"}]"]),
            ("[]", vec![]),
        ] {
            assert_eq!(References::read(Some(&json!(text))).entries, entries);
        }
        Ok(())
    }

    /// Every case Node's code was asked: the same resources in the same lists, and the same
    /// lines in the run's log. A list that a template alone fills in is not among them: the
    /// incident's own hooks fill it in.
    #[tokio::test]
    async fn a_step_links_what_node_links_and_logs_what_it_logs() -> Fallible<()> {
        let node: Value = serde_json::from_str(NODE)?;
        let cases = node["cases"].as_array().ok_or("cases")?;
        assert!(cases.len() >= 30);
        for one in cases {
            let mut records = Records::of(&node);
            records.refused = texts(&one["refused"]);
            let mut json = object(&one["json"]);
            json.insert("title".to_string(), json!("The router is down"));
            let mut settings = json!({ "json": json, "affectedResources": one["setting"] });
            if one["template"].is_object() {
                let lists = object(&one["template"]).into_iter().map(|(list, ids)| {
                    let items = texts(&ids).into_iter().map(|id| json!({ "_id": id }));
                    (list, items.collect())
                });
                records.held.seed_record(
                    "IncidentTemplate",
                    PROJECT,
                    TEMPLATE,
                    lists.collect(),
                    false,
                );
                settings["incidentTemplateId"] = json!(TEMPLATE);
            }
            let mut expected = object(&one["linked"]);
            expected.retain(|list, ids| one["template"].get(list) != Some(&*ids));
            for table in texts(&one["tables"]) {
                let (linked, log) = records.create(&table, settings.clone()).await?;
                assert_eq!(
                    json!(linked),
                    json!(expected),
                    "{table}: {}",
                    one["setting"]
                );
                assert_eq!(json!(log), one["log"], "{table}: {}", one["setting"]);
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_step_links_fifty_resources_at_most_and_says_how_many_it_left_out() -> Fallible<()> {
        let records = Records::hosts(53);
        records.held.seed_record(
            "Service",
            PROJECT,
            &uid(99),
            object(&json!({ "name": "Rack" })),
            false,
        );
        let settings = json!({ "json": { "title": "Down" }, "affectedResources": "RACK" });
        let (linked, log) = records.create("Incident", settings).await?;
        assert_eq!(linked["hosts"].len(), 50);
        assert_eq!(linked.len(), 1, "{linked:?}");
        assert_eq!(log.len(), 2, "{log:?}");
        assert_eq!(
            log[1],
            "Affected Resources: only 50 resources are linked at once; 4 more were left out."
        );
        Ok(())
    }

    /// The incident is what the workflow is for: it is opened, with what could be found.
    #[tokio::test]
    async fn a_kind_that_cannot_be_read_is_named_and_the_rest_is_linked() -> Fallible<()> {
        let mut records = Records::hosts(2);
        records.failing = vec!["NetworkDevice".to_string(), "Service".to_string()];
        let settings = json!({ "json": { "title": "Down" }, "affectedResources": "host 2" });
        let (linked, log) = records.create("Alert", settings).await?;
        let hosts = BTreeMap::from([("hosts".to_string(), vec![uid(2)])]);
        assert_eq!(linked, hosts);
        assert_eq!(
            log,
            [
                "Affected Resources: linked host host 2.",
                "Affected Resources: network device, service records could not be read, so none of them was linked."
            ]
        );
        Ok(())
    }

    /// Only an incident and an alert have the setting.
    #[tokio::test]
    async fn a_step_of_another_table_links_nothing() -> Fallible<()> {
        let settings = json!({ "json": { "title": "Upgrade" }, "affectedResources": "host 1" });
        let records = Records::hosts(1);
        let (linked, log) = records.create("ScheduledMaintenance", settings).await?;
        assert_eq!((linked.len(), log.len()), (0, 0), "{linked:?} {log:?}");
        Ok(())
    }
}
