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

use super::{locale_order, Table};
use crate::components::{BaseModelStore, CalledAnyOf};
use crate::js;
use crate::principal::RunPrincipal;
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

/// Links what the setting names to the record `fields` is to become, before it is created. Does
/// nothing for a table without the setting, or for a setting left empty.
pub(crate) async fn link_affected_resources_setting(
    table_name: &str,
    fields: &mut Map<String, Value>,
    setting: Option<&Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut Vec<String>,
) {
    let Some(table) = Some(table_name)
        .filter(|name| TABLES_WITH_THE_SETTING.contains(name))
        .and_then(Table::find)
    else {
        return;
    };
    let References {
        entries, left_out, ..
    } = References::read(setting);
    if entries.is_empty() {
        return;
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
}
