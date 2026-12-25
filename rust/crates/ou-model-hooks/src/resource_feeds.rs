//! The lines a discovered resource's feed gets when one is added, edited, archived or restored
//! through the API (Node's `write<Resource>CreatedFeed` and `write<Resource>UpdatedFeed` in each
//! `<Resource>Service`, worded by `ResourceFeedUtil`): hosts, Docker and Podman hosts, Docker
//! Swarm, Kubernetes, Ceph and Proxmox clusters, databases, storage arrays, vCenters, XCP-ng
//! pools, OpenStack clouds, cloud resources and environments, and services.
//!
//! - Added: "🚀 [Host web-1](…) was created by **[Ada](…)**." in green, with who added it, how,
//!   and its identifier and description beside; "🤖 [Host web-1](…) was created automatically by
//!   OneUptime the first time telemetry for it arrived." when no person is named on the create.
//! - Archived or restored: "🗄️ [Host web-1](…) was archived." in yellow, "♻️ [Host web-1](…) was
//!   restored from the archive." in blue, crediting whoever did it.
//! - Edited: "📝 [Host web-1](…) was updated." in gray, the fields named beside. Only a change of
//!   its name, description, labels or retention earns one ([`MEANINGFUL_UPDATE_COLUMNS`]): each
//!   of these is written on every heartbeat.
//!
//! Each line is written after the write it tells of, and one that cannot be written is logged:
//! the write goes on, as in Node, where each writer ran on its own. A database added by a person
//! also says what found it (`**Discovered from**`), and one added with no person named says how
//! it came (`describeCreationOrigin`) as far as the row tells it.

use crate::feed::{
    create_feed_item, find_by_id, text_of, user_markdown, FeedItem, BLUE_500, GRAY_500, GREEN_500,
    YELLOW_500,
};
use crate::owner_feeds::{actor_of, id_of, OwnedResource, OWNED_RESOURCES};
use crate::DashboardUrl;
use crate::ModelHookDeps;
use async_trait::async_trait;
use ou_config::EnvSource;
use ou_db_pg::{
    DbError, HookContext, HookRegistryError, ModelHooks, OnCreate, OnUpdate, PgHookRegistry, PgRow,
    PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The columns whose change earns an "updated" line (`MEANINGFUL_UPDATE_COLUMNS`): a whitelist,
/// as every one of these resources is written on each heartbeat (`lastSeenAt`,
/// `otelCollectorStatus`, `agentVersion`, the rollup counters).
pub const MEANINGFUL_UPDATE_COLUMNS: [&str; 6] = [
    "name",
    "description",
    "labels",
    "isArchived",
    "retainTelemetryDataForDays",
    "telemetryRetentionConfig",
];

/// How the "added" line names a kind of resource and the value its telemetry is matched on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Naming {
    /// One kind, named so in a sentence ("Docker host"), with the identifier its telemetry is
    /// matched on, if the line shows one: its label and its column.
    Fixed {
        /// The kind, as a sentence names it.
        type_name: &'static str,
        /// The identifier the line shows: its label ("Host identifier") and its column.
        identifier: Option<(&'static str, &'static str)>,
    },
    /// A cloud resource or a cloud environment, as the row's `cloudResourceKind` says: a
    /// resource by its provider's id (its identifier is a hash of its identity), an environment
    /// by its identifier.
    CloudResource,
}

impl Naming {
    /// The kind of `row`, as a sentence names it, and the identifier the line shows.
    fn of(self, row: &PgRow) -> (&'static str, Option<(&'static str, &'static str)>) {
        match self {
            Self::Fixed {
                type_name,
                identifier,
            } => (type_name, identifier),
            Self::CloudResource => {
                if text_of(row, "cloudResourceKind") == Some("resource") {
                    (
                        "cloud resource",
                        Some(("Provider resource ID", "providerResourceId")),
                    )
                } else {
                    (
                        "cloud environment",
                        Some(("Resource identifier", "resourceIdentifier")),
                    )
                }
            }
        }
    }
}

/// A kind of resource whose feed is told: its table, how its lines name it, and the prefix of
/// its feed's event types (`HostCreated`, `HostUpdated`, `HostArchived`, `HostRestored`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeedWords {
    /// The resource's table.
    pub table: &'static str,
    /// How its "added" line names it.
    pub naming: Naming,
}

/// Every kind of resource whose feed these hooks write, as each one's Node service worded it.
pub const RESOURCE_FEEDS: [FeedWords; 14] = [
    FeedWords {
        table: "CephCluster",
        naming: Naming::Fixed {
            type_name: "Ceph cluster",
            identifier: None,
        },
    },
    FeedWords {
        table: "CloudResource",
        naming: Naming::CloudResource,
    },
    FeedWords {
        table: "DatabaseServer",
        naming: Naming::Fixed {
            type_name: "database",
            identifier: Some(("Database identifier", "databaseIdentifier")),
        },
    },
    FeedWords {
        table: "DockerHost",
        naming: Naming::Fixed {
            type_name: "Docker host",
            identifier: Some(("Host identifier", "hostIdentifier")),
        },
    },
    FeedWords {
        table: "DockerSwarmCluster",
        naming: Naming::Fixed {
            type_name: "Docker Swarm cluster",
            identifier: None,
        },
    },
    FeedWords {
        table: "Host",
        naming: Naming::Fixed {
            type_name: "host",
            identifier: Some(("Host identifier", "hostIdentifier")),
        },
    },
    FeedWords {
        table: "KubernetesCluster",
        naming: Naming::Fixed {
            type_name: "Kubernetes cluster",
            identifier: Some(("Cluster identifier", "clusterIdentifier")),
        },
    },
    FeedWords {
        table: "OpenStackCloud",
        naming: Naming::Fixed {
            type_name: "OpenStack cloud",
            identifier: None,
        },
    },
    FeedWords {
        table: "PodmanHost",
        naming: Naming::Fixed {
            type_name: "Podman host",
            identifier: Some(("Host identifier", "hostIdentifier")),
        },
    },
    FeedWords {
        table: "ProxmoxCluster",
        naming: Naming::Fixed {
            type_name: "Proxmox cluster",
            identifier: None,
        },
    },
    FeedWords {
        table: "Service",
        naming: Naming::Fixed {
            type_name: "service",
            identifier: None,
        },
    },
    FeedWords {
        table: "StorageArray",
        naming: Naming::Fixed {
            type_name: "storage array",
            identifier: None,
        },
    },
    FeedWords {
        table: "VMwareVCenter",
        naming: Naming::Fixed {
            type_name: "vCenter",
            identifier: None,
        },
    },
    FeedWords {
        table: "XcpNgPool",
        naming: Naming::Fixed {
            type_name: "XCP-ng pool",
            identifier: None,
        },
    },
];

/// The tables these hooks are registered on.
pub fn resource_feed_tables() -> Vec<&'static str> {
    RESOURCE_FEEDS.iter().map(|words| words.table).collect()
}

/// Registers the feed hooks of every table of [`RESOURCE_FEEDS`], beside its own hooks.
pub fn register_resource_feed_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    for words in RESOURCE_FEEDS {
        let Some(resource) = OWNED_RESOURCES
            .iter()
            .find(|resource| resource.table == words.table)
        else {
            return Err(HookRegistryError::UnknownTable(words.table.to_string()));
        };
        registry.register_additional(
            words.table,
            Arc::new(ResourceFeedHooks {
                words,
                resource: *resource,
                dashboard_url: deps.dashboard_url.clone(),
            }),
        )?;
    }
    Ok(())
}

/// The columns the "added" line of any of these resources reads.
const CREATED_LINE_COLUMNS: [&str; 20] = [
    "_id",
    "projectId",
    "createdByUserId",
    "description",
    "cloudResourceKind",
    "providerResourceId",
    "resourceIdentifier",
    "databaseIdentifier",
    "hostIdentifier",
    "clusterIdentifier",
    "discoverySource",
    "kubernetesClusterId",
    "dockerHostId",
    "podmanHostId",
    "kubernetesNamespace",
    "workloadName",
    "workloadKind",
    "serverAddress",
    "serverPort",
    "name",
];

/// Writes the "added" line of the resource `record_id` of `table` that OneUptime's ingest
/// made with its own SQL, where no hook runs: what Node's services wrote when ingest made one
/// through them, with no person named ("🤖 … was created automatically by OneUptime the first
/// time telemetry for it arrived."). A table without such a feed writes nothing; a line that
/// cannot be written is logged, and never fails the ingest that made the resource.
pub async fn write_discovered_line(
    service: &PgService,
    dashboard_url: &DashboardUrl,
    table: &str,
    record_id: &str,
) {
    let Some(words) = RESOURCE_FEEDS.iter().find(|words| words.table == table) else {
        return;
    };
    let Some(resource) = OWNED_RESOURCES
        .iter()
        .find(|resource| resource.table == words.table)
    else {
        return;
    };
    let hooks = ResourceFeedHooks {
        words: *words,
        resource: *resource,
        dashboard_url: dashboard_url.clone(),
    };
    let held: Vec<&str> = ou_db_pg::find_table(words.table)
        .map(|descriptor| {
            CREATED_LINE_COLUMNS
                .into_iter()
                .filter(|column| {
                    descriptor
                        .columns()
                        .iter()
                        .any(|found| found.name == *column)
                })
                .collect()
        })
        .unwrap_or_default();
    let written = match find_by_id(service, words.table, record_id, &held).await {
        Ok(Some(created)) => hooks.write_created(service, &created, None).await,
        Ok(None) => Ok(()),
        Err(error) => Err(error),
    };
    if let Err(error) = written {
        tracing::error!(
            "{}: the line of a resource ingest added was not written: {error}",
            words.table
        );
    }
}

/// [`write_discovered_line`] for a path that holds only the database, as the host collector,
/// database discovery or a Runner's registration does: the resource read as OneUptime, its
/// links to the dashboard the server's settings name (`HTTP_PROTOCOL`, `HOST`).
pub async fn write_discovered_line_in(pool: &PgPool, table: &str, record_id: &str) {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    let env = EnvSource::from_process_env().unwrap_or_else(|_| EnvSource::new());
    write_discovered_line(&service, &DashboardUrl::from_env(&env), table, record_id).await;
}

/// The columns of an update that earn an "updated" line (`getUpdatedColumnsWorthRecording`),
/// in the order a resource's Settings page shows them, as its form sends them; none for a write
/// of only what heartbeats write.
pub fn columns_worth_recording(data: &PgRow) -> Vec<&'static str> {
    MEANINGFUL_UPDATE_COLUMNS
        .into_iter()
        .filter(|column| data.contains_key(*column))
        .collect()
}

/// What a database's `discoverySource` says found it, in English as the server writes it
/// (`getDatabaseServerDiscoverySourceLabel`): "Unknown" for anything this server does not know.
pub fn database_discovery_source_label(source: Option<&str>) -> &'static str {
    match source.map(|source| source.trim().to_lowercase()).as_deref() {
        Some("collector") => "OpenTelemetry Collector",
        Some("client-spans") => "Application traces",
        Some("kubernetes") => "Kubernetes",
        Some("docker") => "Docker",
        Some("podman") => "Podman",
        Some("manual") => "Added manually",
        _ => "Unknown",
    }
}

/// The feed hooks of one kind of resource.
#[derive(Debug, Clone)]
pub struct ResourceFeedHooks {
    words: FeedWords,
    resource: OwnedResource,
    dashboard_url: DashboardUrl,
}

impl ResourceFeedHooks {
    /// "[Host web-1](…)": the resource as its lines name it (`get<Resource>MarkdownLink`).
    async fn link(
        &self,
        service: &PgService,
        project_id: &str,
        record_id: &str,
    ) -> Result<MarkdownText, DbError> {
        self.resource
            .link
            .markdown_link(
                self.resource.table,
                service,
                &self.dashboard_url,
                project_id,
                record_id,
            )
            .await
    }

    /// The line of a resource added (`getCreatedFeedMarkdown`): what it says, and what it says
    /// beside.
    async fn created_lines(
        &self,
        service: &PgService,
        created: &PgRow,
        project_id: &str,
        record_id: &str,
        created_by: Option<&str>,
    ) -> Result<(MarkdownText, MarkdownText), DbError> {
        let link = self.link(service, project_id, record_id).await?;
        let (type_name, identifier) = self.words.naming.of(created);
        let mut details: Vec<MarkdownText> = Vec::new();
        if let Some((label, column)) = identifier {
            if let Some(value) = text_of(created, column) {
                details.extend(identifier_line(label, value));
            }
        }
        details.extend(description_line(created));
        if let Some(user_id) = created_by {
            let person =
                user_markdown(service, &self.dashboard_url, user_id, Some(project_id)).await?;
            let summary = FeedMarkdown::template(
                &["🚀 ", " was created by **", "**."],
                &[MarkdownArg::Markdown(&link), MarkdownArg::Markdown(&person)],
            );
            let mut more = vec![
                FeedMarkdown::template(
                    &["**Created by**: ", ""],
                    &[MarkdownArg::Markdown(&person)],
                ),
                FeedMarkdown::as_markdown(
                    "**How it was created**: Added by a user, from the OneUptime dashboard or through the OneUptime API.",
                ),
                FeedMarkdown::as_markdown("**Automatically created from telemetry**: No."),
            ];
            more.extend(details);
            return Ok((summary, join_paragraphs(&more)));
        }
        let summary = FeedMarkdown::template(
            &[
                "🤖 ",
                " was created automatically by OneUptime the first time telemetry for it arrived.",
            ],
            &[MarkdownArg::Markdown(&link)],
        );
        let mut more = vec![
            FeedMarkdown::template(
                &[
                    "**Created by**: No user. OneUptime created this ",
                    " on its own.",
                ],
                &[MarkdownArg::Text(type_name)],
            ),
            FeedMarkdown::template(
                &[
                    "**How it was created**: A OneUptime agent or OpenTelemetry collector reported data for a ",
                    " that did not exist in this project yet, so it was registered automatically so the data had somewhere to land.",
                ],
                &[MarkdownArg::Text(type_name)],
            ),
            FeedMarkdown::as_markdown("**Automatically created from telemetry**: Yes."),
        ];
        more.extend(details);
        Ok((summary, join_paragraphs(&more)))
    }

    /// Writes the line of a resource added.
    async fn write_created(
        &self,
        service: &PgService,
        created: &PgRow,
        created_by: Option<String>,
    ) -> Result<(), DbError> {
        let project_id = id_of(created, "projectId");
        let record_id = id_of(created, "_id");
        if project_id.is_empty() || record_id.is_empty() {
            return Ok(());
        }
        let (summary, more) = if self.words.table == "DatabaseServer" {
            self.database_created_lines(
                service,
                created,
                &project_id,
                &record_id,
                created_by.as_deref(),
            )
            .await?
        } else {
            self.created_lines(
                service,
                created,
                &project_id,
                &record_id,
                created_by.as_deref(),
            )
            .await?
        };
        create_feed_item(
            service,
            self.resource.feed,
            FeedItem {
                record_id,
                project_id,
                event_type: format!("{}Created", self.words.table),
                feed_info_in_markdown: summary.into_string(),
                more_information_in_markdown: Some(more.into_string()),
                display_color: Some(GREEN_500.to_string()),
                user_id: created_by,
                ..FeedItem::default()
            },
        )
        .await;
        Ok(())
    }

    /// A database's "added" line (`writeDatabaseServerCreatedFeed`): a person's says what found
    /// it beside; one with no person named says how it came (`describeCreationOrigin`, with no
    /// discovery's context: a create through the API has none).
    async fn database_created_lines(
        &self,
        service: &PgService,
        created: &PgRow,
        project_id: &str,
        record_id: &str,
        created_by: Option<&str>,
    ) -> Result<(MarkdownText, MarkdownText), DbError> {
        let discovered_from = FeedMarkdown::template(
            &["**Discovered from**: ", ""],
            &[MarkdownArg::Text(database_discovery_source_label(text_of(
                created,
                "discoverySource",
            )))],
        );
        if created_by.is_some() {
            let (summary, more) = self
                .created_lines(service, created, project_id, record_id, created_by)
                .await?;
            return Ok((summary, join_paragraphs(&[more, discovered_from])));
        }
        let link = self.link(service, project_id, record_id).await?;
        let origin = database_origin(service, created).await;
        let mut more = vec![
            origin.created_by,
            FeedMarkdown::template(
                &["**How it was created**: ", ""],
                &[MarkdownArg::Text(&origin.explanation)],
            ),
            discovered_from,
        ];
        if let Some(identifier) = text_of(created, "databaseIdentifier") {
            more.extend(identifier_line("Database identifier", identifier));
        }
        more.extend(description_line(created));
        let opening = format!("{} ", origin.emoji);
        let line = FeedMarkdown::template(
            &[opening.as_str(), " ", "."],
            &[
                MarkdownArg::Markdown(&link),
                MarkdownArg::Text(&origin.summary),
            ],
        );
        Ok((line, join_paragraphs(&more)))
    }

    /// Writes the lines of an update of the rows `updated_ids` (`write<Resource>UpdatedFeed`).
    async fn write_updated(
        &self,
        service: &PgService,
        on_update: &OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;
        let changed = columns_worth_recording(data);
        if changed.is_empty() || updated_ids.is_empty() {
            return Ok(());
        }
        let archive_change = data.contains_key("isArchived");
        let is_archived = data
            .get("isArchived")
            .is_some_and(|value| value.as_bool().unwrap_or(false));
        let others: Vec<&str> = changed
            .iter()
            .copied()
            .filter(|column| *column != "isArchived")
            .collect();
        let updated_by = actor_of(&on_update.update_by.props);
        for id in updated_ids {
            let record_id = id.to_string();
            let Some(row) =
                find_by_id(service, self.words.table, &record_id, &["projectId"]).await?
            else {
                continue;
            };
            let project_id = id_of(&row, "projectId");
            if project_id.is_empty() {
                continue;
            }
            let link = self.link(service, &project_id, &record_id).await?;
            if archive_change {
                let (event, color, line) = if is_archived {
                    (
                        "Archived",
                        YELLOW_500,
                        FeedMarkdown::template(
                            &["🗄️ ", " was archived."],
                            &[MarkdownArg::Markdown(&link)],
                        ),
                    )
                } else {
                    (
                        "Restored",
                        BLUE_500,
                        FeedMarkdown::template(
                            &["♻️ ", " was restored from the archive."],
                            &[MarkdownArg::Markdown(&link)],
                        ),
                    )
                };
                create_feed_item(
                    service,
                    self.resource.feed,
                    FeedItem {
                        record_id: record_id.clone(),
                        project_id: project_id.clone(),
                        event_type: format!("{}{event}", self.words.table),
                        feed_info_in_markdown: line.into_string(),
                        display_color: Some(color.to_string()),
                        user_id: updated_by.clone(),
                        ..FeedItem::default()
                    },
                )
                .await;
            }
            if !others.is_empty() {
                let fields: Vec<MarkdownText> = others
                    .iter()
                    .map(|column| FeedMarkdown::template(&["`", "`"], &[MarkdownArg::Text(column)]))
                    .collect();
                let fields: Vec<MarkdownArg<'_>> =
                    fields.iter().map(MarkdownArg::Markdown).collect();
                let fields = FeedMarkdown::join(&fields, ", ");
                create_feed_item(
                    service,
                    self.resource.feed,
                    FeedItem {
                        record_id,
                        project_id,
                        event_type: format!("{}Updated", self.words.table),
                        feed_info_in_markdown: FeedMarkdown::template(
                            &["📝 ", " was updated."],
                            &[MarkdownArg::Markdown(&link)],
                        )
                        .into_string(),
                        more_information_in_markdown: Some(
                            FeedMarkdown::template(
                                &["**Updated fields**: ", ""],
                                &[MarkdownArg::Markdown(&fields)],
                            )
                            .into_string(),
                        ),
                        display_color: Some(GRAY_500.to_string()),
                        user_id: updated_by.clone(),
                        ..FeedItem::default()
                    },
                )
                .await;
            }
        }
        Ok(())
    }
}

/// How a database no person is named on came (`DatabaseServerCreationOrigin`).
#[derive(Debug, Clone, PartialEq)]
struct DatabaseOrigin {
    emoji: &'static str,
    /// What follows its link: "was created automatically: detected from ...". Text.
    summary: String,
    /// The "**Created by**" line.
    created_by: MarkdownText,
    /// Text.
    explanation: String,
}

/// `describeCreationOrigin` with no discovery's context: as the row's `discoverySource` says,
/// with the name of its cluster or host where the row names one. A name that cannot be read is
/// left out, never guessed.
async fn database_origin(service: &PgService, row: &PgRow) -> DatabaseOrigin {
    let automatic = || {
        FeedMarkdown::as_markdown(
            "**Created by**: No user. OneUptime created this database on its own.",
        )
    };
    let endpoint = creation_endpoint(row);
    match text_of(row, "discoverySource") {
        Some("kubernetes") => {
            let cluster = parent_name(service, "KubernetesCluster", row, "kubernetesClusterId").await;
            let on = cluster
                .map(|name| format!(" on Kubernetes cluster {name}"))
                .unwrap_or_default();
            DatabaseOrigin {
                emoji: "🤖",
                summary: format!(
                    "was created automatically: detected from {}{on}",
                    kubernetes_workload(row)
                ),
                created_by: automatic(),
                explanation: "The Kubernetes agent reports the pods of the cluster. OneUptime found a database engine running in this workload's pods and registered the workload as one database; the Kubernetes Services in front of it became its endpoints.".to_string(),
            }
        }
        Some(source @ ("docker" | "podman")) => {
            let (platform, table, column) = if source == "docker" {
                ("Docker", "DockerHost", "dockerHostId")
            } else {
                ("Podman", "PodmanHost", "podmanHostId")
            };
            let host = parent_name(service, table, row, column).await;
            let on = host.map_or_else(
                || format!(" on a {platform} host"),
                |name| format!(" on {platform} host {name}"),
            );
            let explanation = match container_service_kind(row) {
                Some(service_kind) => format!(
                    "The {platform} agent reports the containers of the host. OneUptime found a database engine running in the containers of this {service_kind} and registered the service as one database, its containers as members."
                ),
                None => format!(
                    "The {platform} agent reports the containers of the host. OneUptime found a database engine running in this container and registered it as a database."
                ),
            };
            DatabaseOrigin {
                emoji: "🤖",
                summary: format!(
                    "was created automatically: detected from {}{on}",
                    container_workload(row)
                ),
                created_by: automatic(),
                explanation,
            }
        }
        Some("client-spans") => DatabaseOrigin {
            emoji: "🤖",
            summary: if endpoint.is_empty() {
                "was created automatically: detected from application traces".to_string()
            } else {
                format!(
                    "was created automatically: detected from application traces calling {endpoint}"
                )
            },
            created_by: automatic(),
            explanation: "Instrumented applications sent database CLIENT spans (OpenTelemetry) that call this server, often enough in a 15-minute window, so OneUptime registered the server they call.".to_string(),
        },
        Some("collector") => DatabaseOrigin {
            emoji: "🤖",
            summary: if endpoint.is_empty() {
                "was created automatically: reported by an OpenTelemetry Collector database receiver".to_string()
            } else {
                format!(
                    "was created automatically: reported by an OpenTelemetry Collector database receiver, which sent engine metrics for {endpoint}"
                )
            },
            created_by: automatic(),
            explanation: "An OpenTelemetry Collector with a database receiver sent engine metrics for a database this project did not have yet, so OneUptime registered it so the metrics had somewhere to land.".to_string(),
        },
        Some("manual") => DatabaseOrigin {
            emoji: "🚀",
            summary: "was added manually".to_string(),
            created_by: FeedMarkdown::as_markdown(
                "**Created by**: An API key or integration, not a signed-in user.",
            ),
            explanation: "Added from the OneUptime dashboard or through the OneUptime API."
                .to_string(),
        },
        _ => DatabaseOrigin {
            emoji: "🤖",
            summary: "was created automatically by OneUptime".to_string(),
            created_by: automatic(),
            explanation: "A OneUptime discovery path reported a database this project did not have yet, so OneUptime registered it.".to_string(),
        },
    }
}

/// `row`'s `column`, without the spaces around it; none when that leaves nothing
/// (`cleanShortText`, `cleanLongText`: what a row holds already fits its column).
fn clean<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    text_of(row, column)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// The name of the cluster or host `column` of `row` names, from `table`, for the line; none
/// when it cannot be read (`readParentName`).
async fn parent_name(
    service: &PgService,
    table: &'static str,
    row: &PgRow,
    column: &str,
) -> Option<String> {
    let id = id_of(row, column);
    if id.is_empty() {
        return None;
    }
    match find_by_id(service, table, &id, &["name"]).await {
        Ok(found) => found
            .as_ref()
            .and_then(|found| clean(found, "name"))
            .map(str::to_string),
        Err(error) => {
            tracing::warn!(
                "DatabaseServer: could not read the name of {id} for a Created feed item: {error}"
            );
            None
        }
    }
}

/// "the pods of StatefulSet data/postgres", "pod data/pg-debug": the Kubernetes workload a
/// database was detected from (`describeKubernetesWorkload`).
fn kubernetes_workload(row: &PgRow) -> String {
    let name = [
        clean(row, "kubernetesNamespace"),
        clean(row, "workloadName"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("/");
    let kind = clean(row, "workloadKind");
    if name.is_empty() {
        return "a Kubernetes workload's pods".to_string();
    }
    match kind {
        Some("Pod") => format!("pod {name}"),
        Some(kind) => format!("the pods of {kind} {name}"),
        None => format!("the pods of {name}"),
    }
}

/// "Compose service" or "Swarm service" when a Docker or Podman database's containers were
/// grouped by one; none for a container of its own (`containerServiceKind`).
fn container_service_kind(row: &PgRow) -> Option<&str> {
    clean(row, "workloadKind").filter(|kind| ["Compose service", "Swarm service"].contains(kind))
}

/// "container e2e-receivers-mariadb", "Compose service shop-postgres": the Docker or Podman
/// workload a database was detected from (`describeContainerWorkload`).
fn container_workload(row: &PgRow) -> String {
    let name = clean(row, "workloadName");
    match (container_service_kind(row), name) {
        (Some(service_kind), Some(name)) => format!("{service_kind} {name}"),
        (Some(service_kind), None) => format!("a {service_kind}"),
        (None, Some(name)) => format!("container {name}"),
        (None, None) => "a container".to_string(),
    }
}

/// The endpoint a database was made for, from its own columns (`describeCreationEndpoint`
/// with no discovery's context): "host:port", "host" without a port, "[v6]:port",
/// `host\instance` (`formatDatabaseEndpoint`); empty without an address.
fn creation_endpoint(row: &PgRow) -> String {
    let Some(host) = clean(row, "serverAddress") else {
        return String::new();
    };
    let Some(port) = row.get("serverPort").and_then(serde_json::Value::as_f64) else {
        return host.to_string();
    };
    let lowered = host.to_lowercase();
    let (host, instance) = match lowered.split_once('\\') {
        Some((host, instance)) => (host.to_string(), instance.to_string()),
        None => (lowered.clone(), String::new()),
    };
    let mut endpoint = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    if !instance.is_empty() {
        endpoint.push('\\');
        endpoint.push_str(&instance);
    }
    if port.fract() == 0.0 && (1.0..=65535.0).contains(&port) {
        endpoint.push_str(&format!(":{port}"));
    }
    endpoint
}

/// "**<label>**: `<value>`", none for no value (`getCreatedFeedMarkdown`'s identifier line).
fn identifier_line(label: &str, value: &str) -> Option<MarkdownText> {
    (!value.is_empty()).then(|| {
        FeedMarkdown::template(
            &["**", "**: `", "`"],
            &[MarkdownArg::Text(label), MarkdownArg::Text(value)],
        )
    })
}

/// "**Description**: <its Markdown>", none without one.
fn description_line(row: &PgRow) -> Option<MarkdownText> {
    text_of(row, "description")
        .filter(|description| !description.is_empty())
        .map(|description| {
            FeedMarkdown::template(
                &["**Description**: ", ""],
                &[MarkdownArg::Markdown(&FeedMarkdown::as_markdown(
                    description,
                ))],
            )
        })
}

/// Paragraphs, one blank line apart (`.join("\n\n")`), the empty ones left out.
fn join_paragraphs(paragraphs: &[MarkdownText]) -> MarkdownText {
    let kept: Vec<MarkdownArg<'_>> = paragraphs
        .iter()
        .filter(|paragraph| !paragraph.is_empty())
        .map(MarkdownArg::Markdown)
        .collect();
    FeedMarkdown::join(&kept, "\n\n")
}

#[async_trait]
impl ModelHooks for ResourceFeedHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        // Ingest creates these rows with no person on them; every dashboard, API and Terraform
        // create made by a person carries one.
        let created_by = Some(id_of(&created, "createdByUserId"))
            .filter(|user_id| !user_id.is_empty())
            .or_else(|| actor_of(&on_create.create_by.props));
        if let Err(error) = self.write_created(ctx.service, &created, created_by).await {
            tracing::error!(
                "{}: the line of a resource added was not written: {error}",
                self.words.table
            );
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Err(error) = self
            .write_updated(ctx.service, on_update, updated_ids)
            .await
        {
            tracing::error!(
                "{}: the lines of a resource changed were not written: {error}",
                self.words.table
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_kind_has_a_feed_and_a_link() {
        for words in RESOURCE_FEEDS {
            assert!(
                OWNED_RESOURCES
                    .iter()
                    .any(|resource| resource.table == words.table),
                "{} has no feed",
                words.table
            );
            assert!(
                ou_db_pg::find_table(words.table).is_some(),
                "{}",
                words.table
            );
        }
    }

    #[test]
    fn only_what_a_person_recognises_earns_a_line() {
        let mut data = PgRow::new();
        for column in [
            "lastSeenAt",
            "otelCollectorStatus",
            "agentVersion",
            "nodeCount",
        ] {
            data.insert(column.to_string(), json!(1));
        }
        assert!(columns_worth_recording(&data).is_empty());
        data.insert("description".to_string(), json!("Web"));
        data.insert("isArchived".to_string(), json!(true));
        data.insert("name".to_string(), json!("web-1"));
        assert_eq!(
            columns_worth_recording(&data),
            vec!["name", "description", "isArchived"]
        );
    }

    #[test]
    fn a_cloud_resource_is_named_by_its_kind() {
        let mut row = PgRow::new();
        row.insert("cloudResourceKind".to_string(), json!("resource"));
        assert_eq!(
            Naming::CloudResource.of(&row),
            (
                "cloud resource",
                Some(("Provider resource ID", "providerResourceId"))
            )
        );
        row.insert("cloudResourceKind".to_string(), json!("environment"));
        assert_eq!(Naming::CloudResource.of(&row).0, "cloud environment");
        assert_eq!(
            Naming::CloudResource.of(&PgRow::new()).0,
            "cloud environment"
        );
    }

    #[test]
    fn a_database_says_what_found_it() {
        assert_eq!(database_discovery_source_label(Some(" Docker ")), "Docker");
        assert_eq!(
            database_discovery_source_label(Some("client-spans")),
            "Application traces"
        );
        assert_eq!(
            database_discovery_source_label(Some("constructor")),
            "Unknown"
        );
        assert_eq!(database_discovery_source_label(None), "Unknown");
    }

    fn row(values: serde_json::Value) -> PgRow {
        values.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_database_s_workload_and_endpoint_are_read_off_its_row() {
        assert_eq!(
            kubernetes_workload(&row(json!({
                "kubernetesNamespace": "data", "workloadName": "postgres", "workloadKind": "StatefulSet"
            }))),
            "the pods of StatefulSet data/postgres"
        );
        assert_eq!(
            kubernetes_workload(&row(
                json!({"kubernetesNamespace": "data", "workloadName": "pg-debug", "workloadKind": "Pod"})
            )),
            "pod data/pg-debug"
        );
        assert_eq!(
            kubernetes_workload(&row(json!({}))),
            "a Kubernetes workload's pods"
        );
        assert_eq!(
            container_workload(&row(
                json!({"workloadName": "shop-postgres", "workloadKind": "Compose service"})
            )),
            "Compose service shop-postgres"
        );
        assert_eq!(
            container_workload(&row(
                json!({"workloadName": "e2e-mariadb", "workloadKind": "Container"})
            )),
            "container e2e-mariadb"
        );
        assert_eq!(
            container_workload(&row(json!({"workloadKind": "Swarm service"}))),
            "a Swarm service"
        );
        assert_eq!(
            creation_endpoint(&row(
                json!({"serverAddress": " DB.Internal ", "serverPort": 5432})
            )),
            "db.internal:5432"
        );
        assert_eq!(
            creation_endpoint(&row(json!({"serverAddress": "::1", "serverPort": 3306}))),
            "[::1]:3306"
        );
        assert_eq!(
            creation_endpoint(&row(
                json!({"serverAddress": "sql\\prod", "serverPort": 1433})
            )),
            "sql\\prod:1433"
        );
        assert_eq!(
            creation_endpoint(&row(json!({"serverAddress": "Db.Internal"}))),
            "Db.Internal"
        );
        assert_eq!(creation_endpoint(&row(json!({}))), "");
    }

    #[test]
    fn an_identifier_is_a_code_span_and_a_column_is_one_too() {
        assert_eq!(
            identifier_line("Host identifier", "web-01").map(MarkdownText::into_string),
            Some("**Host identifier**: `web-01`".to_string())
        );
        assert_eq!(identifier_line("Host identifier", ""), None);
    }
}
