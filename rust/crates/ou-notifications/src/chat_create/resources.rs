//! The resources an incident is about, as a chat's form finds and links them (Node's
//! `WorkspaceAffectedResources`): hosts, clusters, databases, cloud resources and services.
//!
//! A search reads as the member the form is for, and what they picked is read again as the
//! member who sends the form: only what they may view, and nothing archived. Monitors are not
//! here. One linked to an incident a person declares pauses its checks, so a form asks for them
//! in a field that says so.

use std::collections::HashMap;

use futures::stream::{self, StreamExt as _};
use ou_db_pg::{find_table, DbError, InteractionProps};
use ou_markdown::{cut_to_length, fit_text_to_length, FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::chat_members::find_if_allowed;
use crate::chat_reader::{id_of, text_of, ChatReader, Row};
use crate::workspace_channel_members::join_names;

/// The most one incident is linked to by a form.
pub(crate) const MAX_PICKS: usize = 50;

/// The longest text a search takes. A pasted line still finds what it starts with.
const MAX_SEARCH_LENGTH: usize = 200;

/// How many kinds are searched at once.
const SEARCHED_AT_ONCE: usize = 4;

/// How many resources an answer names before it counts the rest.
const MAX_NAMED: usize = 5;

/// The longest a choice's title is.
const MAX_TITLE_LENGTH: usize = 80;

/// A kind of resource.
#[derive(Debug, PartialEq, Eq)]
struct ResourceKind {
    /// Its table, which a pick's value names it by.
    table: &'static str,
    /// The list of them an incident has, and an alert.
    list: &'static str,
    label: &'static str,
    /// Where a search looks.
    searched: &'static [&'static str],
    /// What tells two of one name apart.
    detail: Option<&'static str>,
}

const NAME_AND_DESCRIPTION: &[&str] = &["name", "description"];

const fn kind(table: &'static str, list: &'static str, label: &'static str) -> ResourceKind {
    ResourceKind {
        table,
        list,
        label,
        searched: NAME_AND_DESCRIPTION,
        detail: None,
    }
}

/// In the order a form lists them.
static KINDS: [ResourceKind; 16] = [
    ResourceKind {
        searched: &["name", "hostIdentifier", "hostIpAddresses", "description"],
        ..kind("Host", "hosts", "Host")
    },
    ResourceKind {
        searched: &["name", "hostname", "dnsName", "description"],
        detail: Some("hostname"),
        ..kind("NetworkDevice", "networkDevices", "Network Device")
    },
    kind(
        "KubernetesCluster",
        "kubernetesClusters",
        "Kubernetes Cluster",
    ),
    kind("DockerHost", "dockerHosts", "Docker Host"),
    kind("PodmanHost", "podmanHosts", "Podman Host"),
    kind("ProxmoxCluster", "proxmoxClusters", "Proxmox Cluster"),
    kind("OpenStackCloud", "openStackClouds", "OpenStack Cloud"),
    kind("VMwareVCenter", "vmwareVCenters", "vCenter"),
    kind("XcpNgPool", "xcpNgPools", "XCP-ng Pool"),
    kind("CephCluster", "cephClusters", "Ceph Cluster"),
    kind("StorageArray", "storageArrays", "Storage Array"),
    kind(
        "DockerSwarmCluster",
        "dockerSwarmClusters",
        "Docker Swarm Cluster",
    ),
    kind("IoTFleet", "iotFleets", "IoT Fleet"),
    kind("DatabaseServer", "databaseServers", "Database"),
    kind("CloudResource", "cloudResources", "Cloud Resource"),
    kind("Service", "services", "Service"),
];

/// A resource somebody can pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Resource {
    kind: &'static ResourceKind,
    id: Uuid,
    name: String,
    detail: Option<String>,
}

impl Resource {
    fn of_row(kind: &'static ResourceKind, row: &Row) -> Option<Self> {
        let name = text_of(row, "name")?;
        let detail = kind.detail.and_then(|column| text_of(row, column));
        Some(Self {
            kind,
            id: id_of(row)?,
            name: name.to_owned(),
            detail: detail
                .filter(|detail| detail.to_lowercase() != name.to_lowercase())
                .map(str::to_owned),
        })
    }

    /// As a form sends it: "Host:<id>".
    pub(crate) fn value(&self) -> String {
        format!("{}:{}", self.kind.table, self.id)
    }

    /// "api-1 (Host)", "core-sw-01 (Network Device · 10.0.4.1)".
    pub(crate) fn title(&self) -> String {
        let kind = self.kind.label;
        let title = match &self.detail {
            Some(detail) => format!("{} ({kind} · {detail})", self.name),
            None => format!("{} ({kind})", self.name),
        };
        fit_text_to_length(&title, MAX_TITLE_LENGTH, "…")
    }
}

/// What a form sent of the resources picked in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ResourcePicks {
    picked: Vec<(&'static ResourceKind, Uuid)>,
    /// How many values name no resource, or are past the most a form links.
    left_out: usize,
}

impl ResourcePicks {
    /// Slack sends a list of values, Microsoft Teams all of them in one text: "Host:<id>,…".
    pub(crate) fn read(sent: Option<&Value>) -> Self {
        let values: Vec<&str> = match sent {
            Some(Value::Array(values)) => values.iter().filter_map(Value::as_str).collect(),
            Some(Value::String(values)) => values.split(',').collect(),
            _ => Vec::new(),
        };
        let mut picks = Self::default();
        for value in values.into_iter().filter(|value| !value.trim().is_empty()) {
            match read_value(value) {
                Some(pick) if picks.picked.contains(&pick) => {}
                Some(pick) if picks.picked.len() < MAX_PICKS => picks.picked.push(pick),
                _ => picks.left_out += 1,
            }
        }
        picks
    }
}

fn read_value(value: &str) -> Option<(&'static ResourceKind, Uuid)> {
    let (table, id) = value.trim().split_once(':')?;
    let kind = KINDS.iter().find(|kind| kind.table == table)?;
    Some((kind, Uuid::try_parse(id.trim()).ok()?))
}

/// The picks a new incident is linked to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct LinkedResources {
    resources: Vec<Resource>,
    /// How many are not: deleted, archived, or none the member may view.
    pub(super) not_linked: usize,
}

impl LinkedResources {
    /// The new incident's lists.
    pub(super) fn set_on(&self, incident: &mut Row) {
        for resource in &self.resources {
            let list = incident
                .entry(resource.kind.list)
                .or_insert_with(|| json!([]));
            if let Some(list) = list.as_array_mut() {
                list.push(json!({ "_id": resource.id }));
            }
        }
    }

    /// "Linked to **[Alert ALT-3](link)**, **api-1** (Host) and **prod** (Kubernetes Cluster)."
    pub(super) fn line(&self, alert: Option<&MarkdownText>) -> Option<MarkdownText> {
        let mut names: Vec<MarkdownText> = alert.into_iter().cloned().collect();
        // One past the cap is named too: "and 1 more" would hide just that name.
        let named = if self.resources.len() > MAX_NAMED + 1 {
            MAX_NAMED
        } else {
            self.resources.len()
        };
        names.extend(self.resources.iter().take(named).map(|resource| {
            let (name, kind) = (&resource.name, resource.kind.label);
            FeedMarkdown::template(
                &["**", "** (", ")"],
                &[MarkdownArg::Text(name), MarkdownArg::Text(kind)],
            )
        }));
        let more = self.resources.len() - named;
        if more > 0 {
            names.push(FeedMarkdown::template(&[&format!("{more} more")], &[]));
        }
        if names.is_empty() {
            return None;
        }
        let names = join_names(&names);
        Some(FeedMarkdown::template(
            &["Linked to ", "."],
            &[MarkdownArg::Markdown(&names)],
        ))
    }
}

/// The project's resources that are not archived.
fn live() -> Row {
    Row::from_iter([("isArchived".to_owned(), Value::Bool(false))])
}

impl ChatReader<'_> {
    /// Whether the project has a resource the member may read. A project of monitors alone is
    /// not asked for any.
    pub(super) async fn has_resources(&self) -> bool {
        for kind in &KINDS {
            match self
                .find(kind.table, live(), &["_id"], ("name", "ASC"), 1)
                .await
            {
                Ok(found) if found.is_empty() => {}
                Ok(_) => return true,
                Err(error) => {
                    tracing::debug!(%error, table = kind.table, "Could not tell whether a project has resources to offer in a chat.")
                }
            }
        }
        false
    }

    /// What `text` finds, at most `limit` of all kinds: the names that are the text, those that
    /// start with it, then the rest, and of each every kind in turn, so that no kind fills the
    /// list. Without a text, the first by name.
    pub(crate) async fn search_resources(&self, text: &str, limit: usize) -> Vec<Resource> {
        let text = cut_to_length(text.trim(), MAX_SEARCH_LENGTH).trim_end();
        let searches: Vec<_> = KINDS
            .iter()
            .map(|kind| async move {
                let found = self.search_kind(kind, text, limit).await;
                found.unwrap_or_else(|error| {
                    tracing::warn!(%error, table = kind.table, "Could not search resources for a chat's form.");
                    Vec::new()
                })
            })
            .collect();
        let found: Vec<Vec<Resource>> = stream::iter(searches)
            .buffered(SEARCHED_AT_ONCE)
            .collect()
            .await;
        ranked(found, text, limit)
    }

    async fn search_kind(
        &self,
        kind: &'static ResourceKind,
        text: &str,
        limit: usize,
    ) -> Result<Vec<Resource>, DbError> {
        let with_detail: Vec<&str> = ["_id", "name"].into_iter().chain(kind.detail).collect();
        // Whoever may not read all that is searched finds a resource by its name alone.
        for (searched, select) in [
            (kind.searched, with_detail.as_slice()),
            (&["name"], &["_id", "name"]),
        ] {
            let mut query = live();
            if !text.is_empty() {
                let search = json!({ "_type": "MultiSearch", "value": text, "fields": searched });
                query.insert("_multiFieldSearch".to_owned(), search);
            }
            let columns = select
                .iter()
                .map(|column| ((*column).to_owned(), Value::Bool(true)))
                .collect();
            let found = find_if_allowed(
                self.service,
                self.member,
                kind.table,
                query,
                &columns,
                &Row::from_iter([("name".to_owned(), json!("ASC"))]),
                u32::try_from(limit).unwrap_or(u32::MAX),
            )
            .await?;
            let Some(mut rows) = found else {
                continue;
            };
            // A list that was cut may have lost the names that start with the text.
            if rows.len() >= limit && !text.is_empty() {
                let mut query = live();
                let start = json!({ "_type": "StartsWith", "value": text });
                query.insert("name".to_owned(), start);
                let first = self
                    .find(kind.table, query, select, ("name", "ASC"), limit)
                    .await?;
                rows.extend(first);
            }
            let mut resources: Vec<Resource> = Vec::with_capacity(rows.len());
            for resource in rows.iter().filter_map(|row| Resource::of_row(kind, row)) {
                if !resources.iter().any(|other| other.id == resource.id) {
                    resources.push(resource);
                }
            }
            return Ok(ranked(vec![resources], text, limit));
        }
        Ok(Vec::new())
    }

    /// The picks, read again as the member.
    pub(super) async fn linked_resources(
        &self,
        picks: &ResourcePicks,
    ) -> Result<LinkedResources, DbError> {
        let mut found: HashMap<Uuid, Resource> = HashMap::new();
        for kind in &KINDS {
            let ids: Vec<Uuid> = picks
                .picked
                .iter()
                .filter(|(of, _)| *of == kind)
                .map(|(_, id)| *id)
                .collect();
            if ids.is_empty() {
                continue;
            }
            let mut query = live();
            query.insert(
                "_id".to_owned(),
                json!({ "_type": "Includes", "value": ids }),
            );
            let rows = self
                .find(
                    kind.table,
                    query,
                    &["_id", "name"],
                    ("name", "ASC"),
                    ids.len(),
                )
                .await?;
            let resources = rows.iter().filter_map(|row| Resource::of_row(kind, row));
            found.extend(resources.map(|resource| (resource.id, resource)));
        }
        let resources: Vec<Resource> = picks
            .picked
            .iter()
            .filter_map(|(_, id)| found.remove(id))
            .collect();
        Ok(LinkedResources {
            not_linked: picks.left_out + picks.picked.len() - resources.len(),
            resources,
        })
    }

    /// What an alert is linked to, of which the member may view.
    pub(super) async fn resources_of_alert(&self, alert_id: Uuid) -> Vec<Resource> {
        let lists: Row = KINDS
            .iter()
            .map(|kind| (kind.list.to_owned(), json!({ "_id": true })))
            .collect();
        let read = async {
            let alerts = find_table("Alert")
                .ok_or_else(|| DbError::Database("Alert is not in the schema".to_owned()))?;
            // Which ones the alert lists is OneUptime's to know. Each is read as the member then.
            let alert = self
                .service
                .find_one_by_id(alerts, alert_id, Some(&lists), &InteractionProps::root())
                .await?
                .unwrap_or_default();
            let mut picks = ResourcePicks::default();
            for kind in &KINDS {
                let listed = alert.get(kind.list).and_then(Value::as_array);
                let ids = listed
                    .into_iter()
                    .flatten()
                    .filter_map(|resource| id_of(resource.as_object()?));
                picks.picked.extend(ids.map(|id| (kind, id)));
            }
            picks.picked.truncate(MAX_PICKS);
            self.linked_resources(&picks).await
        };
        read.await.map_or_else(
            |error: DbError| {
                tracing::debug!(%error, "Could not read the resources of an alert for a chat's form.");
                Vec::new()
            },
            |linked| linked.resources,
        )
    }
}

/// The kinds' finds as one list. Each kind's stand in the order of its own list.
fn ranked(found: Vec<Vec<Resource>>, text: &str, limit: usize) -> Vec<Resource> {
    let text = text.to_lowercase();
    let distance = |name: &str| {
        let name = name.to_lowercase();
        if text.is_empty() {
            2
        } else if name == text {
            0
        } else if name.starts_with(&text) {
            1
        } else {
            2
        }
    };
    let mut all: Vec<((u8, usize), Resource)> = found
        .into_iter()
        .flat_map(|of_kind| of_kind.into_iter().enumerate())
        .map(|(place, resource)| ((distance(&resource.name), place), resource))
        .collect();
    all.sort_by_key(|(rank, _)| *rank);
    all.truncate(limit);
    all.into_iter().map(|(_, resource)| resource).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resource(table: &str, id: u128, name: &str) -> Option<Resource> {
        Some(Resource {
            kind: KINDS.iter().find(|kind| kind.table == table)?,
            id: Uuid::from_u128(id),
            name: name.to_owned(),
            detail: None,
        })
    }

    #[test]
    fn every_kind_is_in_the_schema() {
        for kind in &KINDS {
            assert!(find_table(kind.table).is_some(), "{}", kind.table);
            for record in ["Incident", "Alert"] {
                let list = find_table(record).and_then(|record| {
                    ou_db_pg::find_relation(record, kind.list).map(|list| list.target_table)
                });
                assert_eq!(list, Some(kind.table), "{record} {}", kind.list);
            }
        }
    }

    #[test]
    fn picks_are_read_as_each_chat_sends_them() {
        let (host, service) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let sent = format!("Host:{host}, Service:{service},Host:{host},,Monitor:{host},Host:x");
        let picks = ResourcePicks::read(Some(&json!(sent)));
        let kinds: Vec<&str> = picks.picked.iter().map(|(kind, _)| kind.table).collect();
        assert_eq!((kinds, picks.left_out), (vec!["Host", "Service"], 2));

        let many: Vec<String> = (0..60)
            .map(|id| format!("Host:{}", Uuid::from_u128(id)))
            .collect();
        let picks = ResourcePicks::read(Some(&json!(many)));
        assert_eq!((picks.picked.len(), picks.left_out), (50, 10));
        assert_eq!(ResourcePicks::read(None), ResourcePicks::default());
    }

    #[test]
    fn a_name_that_is_the_text_comes_first_and_every_kind_has_its_turn() {
        let found = vec![
            ["core-sw-02", "sw-1", "sw-2"]
                .into_iter()
                .zip(1..)
                .filter_map(|(name, id)| resource("NetworkDevice", id, name))
                .collect::<Vec<_>>(),
            ["SW", "sw-api", "the sw"]
                .into_iter()
                .zip(10..)
                .filter_map(|(name, id)| resource("Service", id, name))
                .collect(),
        ];
        let names = |text: &str, limit: usize| -> Vec<String> {
            let ranked = ranked(found.clone(), text, limit).into_iter();
            ranked.map(|resource| resource.name).collect()
        };
        assert_eq!(names("sw", 4), ["SW", "sw-1", "sw-api", "sw-2"]);
        assert_eq!(names("", 3), ["core-sw-02", "SW", "sw-1"]);
    }

    #[test]
    fn a_resource_is_named_with_its_kind() -> Result<(), &'static str> {
        let device = Row::from_iter([
            ("_id".to_owned(), json!(Uuid::from_u128(1))),
            ("name".to_owned(), json!("core-sw-01")),
            ("hostname".to_owned(), json!("10.0.4.1")),
        ]);
        let device = Resource::of_row(&KINDS[1], &device).ok_or("no device")?;
        assert_eq!(device.title(), "core-sw-01 (Network Device · 10.0.4.1)");
        assert_eq!(
            device.value(),
            format!("NetworkDevice:{}", Uuid::from_u128(1))
        );

        let host = |id: u128| resource("Host", id, &format!("api-{id}"));
        let linked = |resources: Vec<Resource>, not_linked: usize| LinkedResources {
            resources,
            not_linked,
        };
        let line = |linked: &LinkedResources, alert: Option<&MarkdownText>| {
            linked.line(alert).map(MarkdownText::into_string)
        };
        let alert = FeedMarkdown::as_markdown("**Alert ALT-3**");
        let two = linked((1..=2).filter_map(host).collect(), 0);
        assert_eq!(
            line(&two, Some(&alert)).as_deref(),
            Some("Linked to **Alert ALT-3**, **api-1** (Host) and **api-2** (Host).")
        );
        let eight = linked((1..=8).filter_map(host).collect(), 0);
        assert_eq!(
            line(&eight, None).as_deref(),
            Some("Linked to **api-1** (Host), **api-2** (Host), **api-3** (Host), **api-4** (Host), **api-5** (Host) and 3 more.")
        );
        assert_eq!(line(&linked(Vec::new(), 2), None), None);

        let mut incident = Row::new();
        two.set_on(&mut incident);
        let hosts = incident.get("hosts").and_then(Value::as_array);
        assert_eq!(hosts.map(Vec::len), Some(2));
        Ok(())
    }
}
