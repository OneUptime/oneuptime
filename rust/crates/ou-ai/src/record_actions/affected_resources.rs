//! The infrastructure and services an incident or an alert that Ask AI declares, or changes,
//! is linked to: which kinds there are, how a call names them, which of them are linked, and
//! what the card and the model are told of it.
//!
//! What everything after the record's creation reads is these links: its investigation reaches
//! the resources, auto-remediation fixes them, their owners and labels pass on to it. So a
//! record declared from a resource's page is linked to that resource when the call names none.
//!
//! Monitors are not among them, on purpose: a monitor linked to an incident a person declares
//! stops its own checks until the incident is resolved, which is the person's choice to make
//! on the form, never a side effect of a conversation.

use ou_db_pg::{DbError, InteractionProps, PgRow};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::subject::Subject;
use super::{columns, read_one};
use crate::ask_ai::page_context::PageContext;
use crate::setup_actions::reads::{read_as_person, row_flag, row_id};
use crate::setup_actions::words::{json_text, list, term_in_sentence, Sentence, SentenceValue};
use crate::setup_actions::{ActionFailure, SetupActionContext};

/// The argument every action that links takes them in.
pub(super) const ARGUMENT: &str = "affectedResources";

/// The most resources one call links: the most an investigation reaches.
const MAX_LINKED: usize = 10;

/// What the model is told of a monitor it names: that it is not linked, why, and who can.
const NO_MONITOR_IS_LINKED: &str = "OneUptime AI links no monitors: a monitor that is linked to an incident somebody declared is not checked again until that incident is resolved, so linking one is the person's own choice. They can link it in OneUptime, on the page of the incident or alert, under Affected Resources.";

/// A kind of resource an incident or an alert has a list of.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct LinkableKind {
    /// Its name in the argument, which is also its table.
    name: &'static str,
    /// The incident's and the alert's list of it.
    relation: &'static str,
    /// What one is called in a sentence.
    noun: &'static str,
    /// Whether auto-remediation can fix one. The others are linked for what the link gives
    /// everything else: the investigation's telemetry, the owners, the resource's own page.
    is_fixable: bool,
}

const fn kind(
    name: &'static str,
    relation: &'static str,
    noun: &'static str,
    is_fixable: bool,
) -> LinkableKind {
    LinkableKind {
        name,
        relation,
        noun,
        is_fixable,
    }
}

/// Every kind, in the order an incident's Affected Resources lists them.
static KINDS: [LinkableKind; 16] = [
    kind("Host", "hosts", "host", true),
    kind("NetworkDevice", "networkDevices", "network device", false),
    kind(
        "KubernetesCluster",
        "kubernetesClusters",
        "Kubernetes cluster",
        true,
    ),
    kind("DockerHost", "dockerHosts", "Docker host", true),
    kind("PodmanHost", "podmanHosts", "Podman host", true),
    kind("ProxmoxCluster", "proxmoxClusters", "Proxmox cluster", true),
    kind("OpenStackCloud", "openStackClouds", "OpenStack cloud", true),
    kind("VMwareVCenter", "vmwareVCenters", "VMware vCenter", true),
    kind("XcpNgPool", "xcpNgPools", "XCP-ng pool", true),
    kind("CephCluster", "cephClusters", "Ceph cluster", true),
    kind("StorageArray", "storageArrays", "storage array", false),
    kind(
        "DockerSwarmCluster",
        "dockerSwarmClusters",
        "Docker Swarm cluster",
        true,
    ),
    kind("IoTFleet", "iotFleets", "IoT fleet", false),
    kind("DatabaseServer", "databaseServers", "database server", true),
    kind("CloudResource", "cloudResources", "cloud resource", true),
    kind("Service", "services", "service", false),
];

/// The argument's schema.
pub(super) fn schema() -> Value {
    let names: Vec<&str> = KINDS.iter().map(|kind| kind.name).collect();
    json!({
        "type": "array",
        "description": format!("The infrastructure and services this is about, at most {MAX_LINKED}: each {{ resourceType, resourceId }} with the resource's OneUptime ID from query_telemetry_resources (or lookup_context for a service). OneUptime AI investigates and fixes what an incident or alert is linked to."),
        "items": {
            "type": "object",
            "properties": {
                "resourceType": { "type": "string", "enum": names },
                "resourceId": {
                    "type": "string",
                    "description": "The resource's OneUptime ID (a UUID).",
                },
            },
            "required": ["resourceType", "resourceId"],
        },
    })
}

/// A resource a call names, or the conversation's page is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Named {
    kind: &'static LinkableKind,
    id: Uuid,
}

/// The kind a model spells, "kubernetes cluster" or "Kubernetes_Cluster", as one word.
fn spelled(value: Option<&Value>) -> Option<String> {
    Some(
        value?
            .as_str()?
            .chars()
            .filter(|character| !matches!(character, ' ' | '-' | '_'))
            .flat_map(char::to_lowercase)
            .collect(),
    )
}

/// The kind of that word.
fn kind_spelled(spelled: &str) -> Option<&'static LinkableKind> {
    if spelled == "telemetryservice" {
        return kind_named("Service");
    }
    KINDS
        .iter()
        .find(|kind| kind.name.to_lowercase() == spelled)
}

fn kind_named(name: &str) -> Option<&'static LinkableKind> {
    KINDS.iter().find(|kind| kind.name == name)
}

/// The resource the conversation's page is about, when a record can be linked to it: a
/// resource's page, one of its child pages, or a telemetry service's.
fn resource_of_page(page: Option<&PageContext>) -> Option<Named> {
    let page = page?;
    let id = Uuid::parse_str(page.entity_id.as_deref()?).ok()?;
    let kind = match page.kind.as_str() {
        "TelemetryService" => kind_named("Service"),
        "Resource" => kind_named(page.resource_type.as_deref()?),
        _ => None,
    }?;
    Some(Named { kind, id })
}

/// The resource an incident or alert declared on `page` is linked to, when it has one: its kind,
/// as a call names it, and its id.
pub(crate) fn resource_declared_on(page: &PageContext) -> Option<(&'static str, Uuid)> {
    resource_of_page(Some(page)).map(|named| (named.kind.name, named.id))
}

/// What a call asks to link, and what of it could not be read. `None` when the call leaves the
/// argument out; an empty list links nothing.
fn read_argument(value: Option<&Value>) -> Option<(Vec<Named>, Vec<String>)> {
    let value = value.filter(|value| !value.is_null())?;
    let Some(items) = value.as_array() else {
        return Some((
            Vec::new(),
            vec!["affectedResources must be a list of { resourceType, resourceId }.".to_string()],
        ));
    };
    let mut named: Vec<Named> = Vec::new();
    let mut problems = Vec::new();
    let mut left_out = 0;
    for item in items {
        let Some(item) = item.as_object() else {
            problems.push(
                "An entry of affectedResources is not a { resourceType, resourceId } object."
                    .to_string(),
            );
            continue;
        };
        let spelled = spelled(item.get("resourceType")).unwrap_or_default();
        if spelled == "monitor" {
            if !problems
                .iter()
                .any(|problem| problem == NO_MONITOR_IS_LINKED)
            {
                problems.push(NO_MONITOR_IS_LINKED.to_string());
            }
            continue;
        }
        let Some(kind) = kind_spelled(&spelled) else {
            let given: String = item
                .get("resourceType")
                .unwrap_or(&Value::Null)
                .to_string()
                .chars()
                .take(60)
                .collect();
            let names: Vec<&str> = KINDS.iter().map(|kind| kind.name).collect();
            problems.push(format!(
                "resourceType {given} cannot be linked. Use one of: {}.",
                names.join(", ")
            ));
            continue;
        };
        let id = item
            .get("resourceId")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id.trim()).ok());
        let Some(id) = id else {
            problems.push(format!(
                "resourceId of a {} must be its OneUptime ID (a UUID).",
                kind.noun
            ));
            continue;
        };
        let resource = Named { kind, id };
        if named.contains(&resource) {
            continue;
        }
        if named.len() >= MAX_LINKED {
            left_out += 1;
        } else {
            named.push(resource);
        }
    }
    if left_out > 0 {
        problems.push(format!(
            "Only {MAX_LINKED} resources are linked at once; {left_out} more were left out."
        ));
    }
    Some((named, problems))
}

/// Writes the page's resource into the arguments of a call that names none, so that the person
/// approves exactly what is linked.
pub(super) fn write_out_page_resource(args: &mut Map<String, Value>, ctx: &SetupActionContext) {
    if read_argument(args.get(ARGUMENT)).is_some() {
        return;
    }
    if let Some(resource) = resource_of_page(ctx.page.as_ref()) {
        args.insert(
            ARGUMENT.to_string(),
            json!([{
                "resourceType": resource.kind.name,
                "resourceId": resource.id.to_string(),
            }]),
        );
    }
}

/// A resource that is linked, by the name the person reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Linked {
    kind: &'static LinkableKind,
    id: Uuid,
    name: String,
}

impl Linked {
    /// `host "test01"`, as the model is told it.
    fn described(&self) -> String {
        format!("{} {}", self.kind.noun, Value::from(self.name.as_str()))
    }

    /// The same for a card, its kind in the reader's words.
    fn sentence(&self) -> Sentence {
        Sentence::of(
            "{{kind}} {{name}}",
            vec![
                ("kind", term_in_sentence(self.kind.noun)),
                ("name", json_text(&self.name)),
            ],
        )
    }
}

/// What a call links, and what it asked for and does not link, each with why.
#[derive(Debug, Clone, Default)]
pub(super) struct ToLink {
    pub(super) linked: Vec<Linked>,
    pub(super) not_linked: Vec<String>,
}

/// What a call links: the resources it names or, when it names none, the page's. Each is read
/// as the person in the project; one they may not view, one that is not there and an archived
/// one are left out, and why is said.
pub(super) async fn resolve(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ToLink, ActionFailure> {
    let (named, problems) = read_argument(args.get(ARGUMENT)).unwrap_or_else(|| {
        let of_page = resource_of_page(ctx.page.as_ref());
        (of_page.into_iter().collect(), Vec::new())
    });
    let mut to_link = ToLink {
        linked: Vec::new(),
        not_linked: problems,
    };
    for kind in &KINDS {
        let ids: Vec<Uuid> = named
            .iter()
            .filter(|resource| resource.kind == kind)
            .map(|resource| resource.id)
            .collect();
        if !ids.is_empty() {
            read_of_kind(kind, &ids, ctx, &mut to_link).await?;
        }
    }
    Ok(to_link)
}

async fn read_of_kind(
    kind: &'static LinkableKind,
    ids: &[Uuid],
    ctx: &SetupActionContext,
    to_link: &mut ToLink,
) -> Result<(), ActionFailure> {
    let noun = kind.noun;
    let mut query = Map::new();
    let id_texts: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": id_texts }),
    );
    let select = ["_id", "name", "isArchived"];
    let limit = MAX_LINKED as u32;
    let rows = match read_as_person(ctx, kind.name, query, &select, None, limit).await {
        Ok(rows) => rows,
        // They may not read this kind at all.
        Err(DbError::NotAuthorized(_)) => {
            let (named, were) = if ids.len() == 1 {
                (format!("The {noun}"), "it was")
            } else {
                (format!("{} {noun}s", ids.len()), "they were")
            };
            to_link.not_linked.push(format!(
                "{named} named could not be read for the current user (they may not view {noun}s), so {were} not linked."
            ));
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    for &id in ids {
        let Some(row) = rows.iter().find(|row| row_id(row, "_id") == Some(id)) else {
            to_link.not_linked.push(format!(
                "No {noun} with ID {id} that the current user may view exists in this project, so it was not linked."
            ));
            continue;
        };
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map_or_else(|| format!("the {noun}"), str::to_string);
        let resource = Linked { kind, id, name };
        if row_flag(row, "isArchived") {
            to_link.not_linked.push(format!(
                "{} is archived, so it was not linked. Unarchive it in OneUptime to link it.",
                resource.described()
            ));
        } else {
            to_link.linked.push(resource);
        }
    }
    Ok(())
}

/// The lists of a record that holds `held` and is linked to `added` too, each written whole.
fn lists_with(held: &PgRow, added: &[Linked]) -> PgRow {
    let mut lists = PgRow::new();
    for resource in added {
        let relation = resource.kind.relation;
        let ids = lists.entry(relation.to_string()).or_insert_with(|| {
            ids_held(held, relation)
                .into_iter()
                .map(Value::from)
                .collect()
        });
        if let Value::Array(ids) = ids {
            ids.push(Value::from(resource.id.to_string()));
        }
    }
    lists
}

fn ids_held(held: &PgRow, relation: &str) -> Vec<String> {
    held.get(relation)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(ou_db_pg::relation_id::read)
        .map(|id| id.to_lowercase())
        .collect()
}

/// The lists a new record is written with.
pub(super) fn lists_of(linked: &[Linked]) -> PgRow {
    lists_with(&PgRow::new(), linked)
}

/// What linking resources to a record changes.
#[derive(Debug)]
pub(super) struct LinkChange {
    /// The lists that gain one: what each holds already, then the new ones.
    pub(super) lists: PgRow,
    pub(super) added: Vec<Linked>,
    pub(super) already_linked: Vec<Linked>,
}

/// What linking `resources` to the record changes. What the record lists already is read as
/// OneUptime: a list is written whole, and a link the person may not view has to stay.
pub(super) async fn change_of(
    subject: Subject,
    id: Uuid,
    resources: Vec<Linked>,
    ctx: &SetupActionContext,
) -> Result<LinkChange, ActionFailure> {
    let mut select = columns(&["_id"]);
    for resource in &resources {
        select.insert(resource.kind.relation.to_string(), json!({ "_id": true }));
    }
    let held = read_one(
        ctx,
        subject.info().table,
        id,
        &select,
        &InteractionProps::root(),
    )
    .await?
    .unwrap_or_default();
    let (already_linked, added): (Vec<Linked>, Vec<Linked>) =
        resources.into_iter().partition(|resource| {
            ids_held(&held, resource.kind.relation).contains(&resource.id.to_string())
        });
    Ok(LinkChange {
        lists: lists_with(&held, &added),
        added,
        already_linked,
    })
}

/// Whether `written`, what an update of an incident or an alert writes, links it to something a
/// fix can act on (`doesWriteRemediationLinks`): what auto-remediation fixes, or a monitor, whose
/// checks may say which cluster or resource it watches.
pub(crate) fn writes_links_to_fix(written: &PgRow) -> bool {
    let fixable = KINDS.iter().filter(|kind| kind.is_fixable);
    fixable
        .map(|kind| kind.relation)
        .chain(["monitors", "monitor", "monitorId"])
        .any(|column| written.contains_key(column))
}

/// Whether auto-remediation can fix one of them.
pub(super) fn has_fixable(resources: &[Linked]) -> bool {
    resources.iter().any(|resource| resource.kind.is_fixable)
}

/// `host "test01", service "checkout"`, as the model is told it.
pub(super) fn described(resources: &[Linked]) -> String {
    resources
        .iter()
        .map(Linked::described)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The same for a card, listed as the reader's language lists them.
pub(super) fn listed(resources: &[Linked]) -> Vec<Sentence> {
    resources.iter().map(Linked::sentence).collect()
}

/// The lines of an approval card: what is linked, by name, and that something named is not.
pub(super) fn lines_for_person(template: &'static str, to_link: &ToLink) -> Vec<Sentence> {
    let mut lines = Vec::new();
    if !to_link.linked.is_empty() {
        let resources: SentenceValue = list(listed(&to_link.linked));
        lines.push(Sentence::of(template, vec![("resources", resources)]));
    }
    if !to_link.not_linked.is_empty() {
        lines.push(Sentence::plain(if to_link.linked.is_empty() {
            "The resources named will not be linked."
        } else {
            "Some of the other resources named will not be linked."
        }));
    }
    lines
}

#[cfg(test)]
#[path = "affected_resources_tests.rs"]
mod tests;
