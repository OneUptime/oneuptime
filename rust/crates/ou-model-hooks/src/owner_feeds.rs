//! What adding or removing one of a resource's owners does (Node's `<Resource>OwnerUserService`
//! and `<Resource>OwnerTeamService`, #14522): an entry in the resource's feed, crediting whoever
//! did it - "👨🏻‍💻 Added **Ada** as an owner of [Host web-1](…)." in gray when a person is added,
//! "👨🏻‍👩🏻‍👦🏻 Removed team **SRE** as an owner of [Host web-1](…)." in red when a team is
//! removed - and, for some resources, more:
//!
//! - a database ([`OnOwnerAdded::ForgetAutomaticAssignment`]) and a message queue
//!   ([`HAND_PICKED_OWNERS`]): an owner a person adds, rather than an owner rule, is theirs, so
//!   the resource no longer counts it among the assignments its rules made on their own
//!   (`automaticAssignments`, `forgetAutomaticAssignments`), which do not keep a discovered
//!   resource from being archived automatically;
//! - a data store ([`OnOwnerAdded::ExpireProposedStoreOwners`]): the owners OneUptime AI proposed
//!   for it and that wait for a person are no longer needed once it has one
//!   (`expireOwnersProposedForStore`).
//!
//! A person is named as every feed entry names them (`FeedPersonName`, [`user_markdown`]); a team
//! by its name, and a team without one is not written about, as in Node. The removed entry is
//! made of the rows read before the delete, the delete held to them
//! (`findRowsAndHoldDeleteToThem`): they are gone by the time it is written.
//!
//! [`register_owner_feed_hooks`] registers them all, as each table's own hooks.

use crate::feed::{
    columns, create_feed_item, find_by_id, is_uuid, record_markdown_link, team_name, text_of,
    user_markdown, FeedItem, FeedTable, RecordPage, GRAY_500, RED_500,
};
use crate::{DashboardUrl, ModelHookDeps};
use async_trait::async_trait;
use ou_config::each_once;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::{
    find_column, find_table, CarryForward, DbError, DeleteBy, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnCreate, OnDelete, PgHookRegistry, PgRow, PgService,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

/// What an entry about a person made or no longer an owner opens with (👨🏻‍💻).
pub const OWNER_USER_EMOJI: &str = "\u{1F468}\u{1F3FB}\u{200D}\u{1F4BB}";
/// What an entry about a team made or no longer an owner opens with (👨🏻‍👩🏻‍👦🏻).
pub const OWNER_TEAM_EMOJI: &str =
    "\u{1F468}\u{1F3FB}\u{200D}\u{1F469}\u{1F3FB}\u{200D}\u{1F466}\u{1F3FB}";

/// A kind of owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OwnerKind {
    /// A person (`<Resource>OwnerUser`).
    User,
    /// A team (`<Resource>OwnerTeam`).
    Team,
}

impl OwnerKind {
    /// Both kinds.
    pub const ALL: [Self; 2] = [Self::User, Self::Team];

    /// The column an owner row names its owner by.
    pub const fn column(self) -> &'static str {
        match self {
            Self::User => "userId",
            Self::Team => "teamId",
        }
    }

    /// The feed's event type for an owner of this kind added.
    pub const fn added_event_type(self) -> &'static str {
        match self {
            Self::User => "OwnerUserAdded",
            Self::Team => "OwnerTeamAdded",
        }
    }

    /// The feed's event type for an owner of this kind removed.
    pub const fn removed_event_type(self) -> &'static str {
        match self {
            Self::User => "OwnerUserRemoved",
            Self::Team => "OwnerTeamRemoved",
        }
    }

    /// The list `automaticAssignments` keeps the owners of this kind a rule added in
    /// (`<Resource>AutomaticAssignmentKind`).
    pub const fn automatic_assignment_kind(self) -> &'static str {
        match self {
            Self::User => "ownerUserIds",
            Self::Team => "ownerTeamIds",
        }
    }
}

/// What adding an owner does beside the feed entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnOwnerAdded {
    /// Nothing.
    Nothing,
    /// An owner a person adds (a write that is not OneUptime's own, as an owner rule's is) is
    /// no longer one of the assignments the resource's rules made on their own
    /// (`forgetAutomaticAssignments`), before the entry is written.
    ForgetAutomaticAssignment,
    /// The owners OneUptime AI proposed for the data store and that wait for a person expire
    /// (`expireOwnersProposedForStore`), after the entry is written, whoever adds the owner.
    ExpireProposedStoreOwners,
}

/// A kind of resource whose feed says who was made or is no longer one of its owners.
#[derive(Debug, Clone, Copy)]
pub struct OwnedResource {
    /// The resource's table (`Host`).
    pub table: &'static str,
    /// The table of the people who own one (`HostOwnerUser`).
    pub owner_user_table: &'static str,
    /// The table of the teams who own one (`HostOwnerTeam`).
    pub owner_team_table: &'static str,
    /// The column an owner row names the resource by (`hostId`).
    pub record_column: &'static str,
    /// The resource's feed (`HostFeed`).
    pub feed: FeedTable,
    /// How the entry names the resource (`HostService.getHostMarkdownLink`).
    pub link: ResourceLink,
    /// What adding an owner does beside the entry.
    pub on_owner_added: OnOwnerAdded,
}

impl OwnedResource {
    /// The table of its owners of `kind`.
    pub const fn owner_table(&self, kind: OwnerKind) -> &'static str {
        match kind {
            OwnerKind::User => self.owner_user_table,
            OwnerKind::Team => self.owner_team_table,
        }
    }
}

/// A resource's feed, its record column and its event type column (`<record>Id`,
/// `<record>FeedEventType`).
const fn feed(
    table: &'static str,
    record_column: &'static str,
    event_type_column: &'static str,
) -> FeedTable {
    FeedTable {
        table,
        record_column,
        event_type_column,
    }
}

/// `CloudResourceKind.Resource`: a row Cloud monitors, rather than an environment.
const CLOUD_RESOURCE_KIND_RESOURCE: &str = "resource";

/// How an entry names its resource: as a link to the resource's page
/// (`<Resource>Service.get<Resource>MarkdownLink`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceLink {
    /// `[<label> <name>](<dashboard>/<project>/<route>/<id>)`, its name read as OneUptime, and
    /// none for a resource with none or one that is gone ([`RecordPage`]).
    Page {
        /// What the link calls the kind ("Docker Host").
        label: &'static str,
        /// The route of the kind's pages ("docker").
        route: &'static str,
    },
    /// `CloudResourceService.getCloudResourceMarkdownLink`: an environment is a "Cloud
    /// Environment" with its page in App Platforms, a resource a "Cloud Resource" with its page
    /// in Cloud, as the one read of the row's name and kind says (a row with no kind is an
    /// environment); a row that is gone links to Cloud, as a resource.
    CloudResource,
    /// `DataAssetService.getDataAssetMarkdownLink`: a watched table, "[Table schema.name](…)",
    /// or by its name alone when it has no schema.
    DataAsset,
}

impl ResourceLink {
    /// The resource `record_id` of `table` in `project_id`, as the entry names it. A read that
    /// fails fails the caller, as Node's does.
    pub async fn markdown_link(
        &self,
        table: &'static str,
        service: &PgService,
        dashboard_url: &DashboardUrl,
        project_id: &str,
        record_id: &str,
    ) -> Result<MarkdownText, DbError> {
        match *self {
            Self::Page { label, route } => {
                let page = RecordPage {
                    table,
                    label,
                    route,
                };
                page.markdown_link(service, dashboard_url, project_id, record_id)
                    .await
            }
            Self::CloudResource => {
                let row =
                    find_by_id(service, table, record_id, &["name", "cloudResourceKind"]).await?;
                let name = row.as_ref().and_then(|row| text_of(row, "name"));
                let is_resource = row.as_ref().is_none_or(|row| {
                    text_of(row, "cloudResourceKind") == Some(CLOUD_RESOURCE_KIND_RESOURCE)
                });
                let (noun, route) = if is_resource {
                    ("Cloud Resource", "cloud")
                } else {
                    ("Cloud Environment", "app-platforms")
                };
                let link = dashboard_url.add_route(&format!("/{project_id}/{route}/{record_id}"));
                Ok(record_markdown_link(noun, name.unwrap_or_default(), &link))
            }
            Self::DataAsset => {
                let row = find_by_id(service, table, record_id, &["name", "schemaName"]).await?;
                let name = row
                    .as_ref()
                    .and_then(|row| text_of(row, "name"))
                    .unwrap_or_default();
                let schema = row
                    .as_ref()
                    .and_then(|row| text_of(row, "schemaName"))
                    .filter(|schema| !schema.is_empty());
                let name = match schema {
                    Some(schema) => format!("{schema}.{name}"),
                    None => name.to_string(),
                };
                let link = dashboard_url.add_route(&format!(
                    "/{project_id}/data-observability/tables/{record_id}"
                ));
                Ok(record_markdown_link("Table", &name, &link))
            }
        }
    }
}

/// Every resource whose owners' services wrote its feed, as Node's did: what each entry calls
/// the resource and where it links (`get<Resource>MarkdownLink`), and what adding an owner does
/// beside it.
pub const OWNED_RESOURCES: &[OwnedResource] = &[
    OwnedResource {
        table: "CephCluster",
        owner_user_table: "CephClusterOwnerUser",
        owner_team_table: "CephClusterOwnerTeam",
        record_column: "cephClusterId",
        feed: feed(
            "CephClusterFeed",
            "cephClusterId",
            "cephClusterFeedEventType",
        ),
        link: ResourceLink::Page {
            label: "Ceph Cluster",
            route: "ceph",
        },
        on_owner_added: OnOwnerAdded::Nothing,
    },
    OwnedResource {
        table: "CloudResource",
        owner_user_table: "CloudResourceOwnerUser",
        owner_team_table: "CloudResourceOwnerTeam",
        record_column: "cloudResourceId",
        feed: feed(
            "CloudResourceFeed",
            "cloudResourceId",
            "cloudResourceFeedEventType",
        ),
        link: ResourceLink::CloudResource,
        on_owner_added: OnOwnerAdded::Nothing,
    },
    OwnedResource {
        table: "DataAsset",
        owner_user_table: "DataAssetOwnerUser",
        owner_team_table: "DataAssetOwnerTeam",
        record_column: "dataAssetId",
        feed: feed("DataAssetFeed", "dataAssetId", "dataAssetFeedEventType"),
        link: ResourceLink::DataAsset,
        on_owner_added: OnOwnerAdded::Nothing,
    },
    OwnedResource {
        table: "DataStore",
        owner_user_table: "DataStoreOwnerUser",
        owner_team_table: "DataStoreOwnerTeam",
        record_column: "dataStoreId",
        feed: feed("DataStoreFeed", "dataStoreId", "dataStoreFeedEventType"),
        link: ResourceLink::Page {
            label: "Data Store",
            route: "data-security/stores",
        },
        on_owner_added: OnOwnerAdded::ExpireProposedStoreOwners,
    },
    OwnedResource {
        table: "DatabaseServer",
        owner_user_table: "DatabaseServerOwnerUser",
        owner_team_table: "DatabaseServerOwnerTeam",
        record_column: "databaseServerId",
        feed: feed(
            "DatabaseServerFeed",
            "databaseServerId",
            "databaseServerFeedEventType",
        ),
        link: ResourceLink::Page {
            label: "Database",
            route: "databases",
        },
        on_owner_added: OnOwnerAdded::ForgetAutomaticAssignment,
    },
    OwnedResource {
        table: "DockerHost",
        owner_user_table: "DockerHostOwnerUser",
        owner_team_table: "DockerHostOwnerTeam",
        record_column: "dockerHostId",
        feed: feed("DockerHostFeed", "dockerHostId", "dockerHostFeedEventType"),
        link: ResourceLink::Page {
            label: "Docker Host",
            route: "docker",
        },
        on_owner_added: OnOwnerAdded::Nothing,
    },
    OwnedResource {
        table: "DockerSwarmCluster",
        owner_user_table: "DockerSwarmClusterOwnerUser",
        owner_team_table: "DockerSwarmClusterOwnerTeam",
        record_column: "dockerSwarmClusterId",
        feed: feed(
            "DockerSwarmClusterFeed",
            "dockerSwarmClusterId",
            "dockerSwarmClusterFeedEventType",
        ),
        link: ResourceLink::Page {
            label: "Docker Swarm Cluster",
            route: "docker-swarm",
        },
        on_owner_added: OnOwnerAdded::Nothing,
    },
    OwnedResource {
        table: "Host",
        owner_user_table: "HostOwnerUser",
        owner_team_table: "HostOwnerTeam",
        record_column: "hostId",
        feed: feed("HostFeed", "hostId", "hostFeedEventType"),
        link: ResourceLink::Page {
            label: "Host",
            route: "host",
        },
        on_owner_added: OnOwnerAdded::Nothing,
    },
    OwnedResource {
        table: "KubernetesCluster",
        owner_user_table: "KubernetesClusterOwnerUser",
        owner_team_table: "KubernetesClusterOwnerTeam",
        record_column: "kubernetesClusterId",
        feed: feed(
            "KubernetesClusterFeed",
            "kubernetesClusterId",
            "kubernetesClusterFeedEventType",
        ),
        link: ResourceLink::Page {
            label: "Kubernetes Cluster",
            route: "kubernetes",
        },
        on_owner_added: OnOwnerAdded::Nothing,
    },
    OwnedResource {
        table: "OpenStackCloud",
        owner_user_table: "OpenStackCloudOwnerUser",
        owner_team_table: "OpenStackCloudOwnerTeam",
        record_column: "openStackCloudId",
        feed: feed(
            "OpenStackCloudFeed",
            "openStackCloudId",
            "openStackCloudFeedEventType",
        ),
        link: ResourceLink::Page {
            label: "OpenStack Cloud",
            route: "openstack",
        },
        on_owner_added: OnOwnerAdded::Nothing,
    },
    OwnedResource {
        table: "PodmanHost",
        owner_user_table: "PodmanHostOwnerUser",
        owner_team_table: "PodmanHostOwnerTeam",
        record_column: "podmanHostId",
        feed: feed("PodmanHostFeed", "podmanHostId", "podmanHostFeedEventType"),
        link: ResourceLink::Page {
            label: "Podman Host",
            route: "podman",
        },
        on_owner_added: OnOwnerAdded::Nothing,
    },
    OwnedResource {
        table: "ProxmoxCluster",
        owner_user_table: "ProxmoxClusterOwnerUser",
        owner_team_table: "ProxmoxClusterOwnerTeam",
        record_column: "proxmoxClusterId",
        feed: feed(
            "ProxmoxClusterFeed",
            "proxmoxClusterId",
            "proxmoxClusterFeedEventType",
        ),
        link: ResourceLink::Page {
            label: "Proxmox Cluster",
            route: "proxmox",
        },
        on_owner_added: OnOwnerAdded::Nothing,
    },
    OwnedResource {
        table: "Service",
        owner_user_table: "ServiceOwnerUser",
        owner_team_table: "ServiceOwnerTeam",
        record_column: "serviceId",
        feed: feed("ServiceFeed", "serviceId", "serviceFeedEventType"),
        link: ResourceLink::Page {
            label: "Service",
            route: "service",
        },
        on_owner_added: OnOwnerAdded::Nothing,
    },
    OwnedResource {
        table: "StorageArray",
        owner_user_table: "StorageArrayOwnerUser",
        owner_team_table: "StorageArrayOwnerTeam",
        record_column: "storageArrayId",
        feed: feed(
            "StorageArrayFeed",
            "storageArrayId",
            "storageArrayFeedEventType",
        ),
        link: ResourceLink::Page {
            label: "Storage Array",
            route: "storage-arrays",
        },
        on_owner_added: OnOwnerAdded::Nothing,
    },
    OwnedResource {
        table: "VMwareVCenter",
        owner_user_table: "VMwareVCenterOwnerUser",
        owner_team_table: "VMwareVCenterOwnerTeam",
        record_column: "vmwareVCenterId",
        feed: feed(
            "VMwareVCenterFeed",
            "vmwareVCenterId",
            "vmwareVCenterFeedEventType",
        ),
        link: ResourceLink::Page {
            label: "vCenter",
            route: "vmware",
        },
        on_owner_added: OnOwnerAdded::Nothing,
    },
    OwnedResource {
        table: "XcpNgPool",
        owner_user_table: "XcpNgPoolOwnerUser",
        owner_team_table: "XcpNgPoolOwnerTeam",
        record_column: "xcpNgPoolId",
        feed: feed("XcpNgPoolFeed", "xcpNgPoolId", "xcpNgPoolFeedEventType"),
        link: ResourceLink::Page {
            label: "XCP-ng Pool",
            route: "xcp-ng",
        },
        on_owner_added: OnOwnerAdded::Nothing,
    },
];

/// A kind of resource without a feed whose owners a person adds are hand-picked
/// (`MessageQueueOwnerUserService`, `MessageQueueOwnerTeamService`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandPickedOwners {
    /// The resource's table, which keeps `automaticAssignments`.
    pub table: &'static str,
    /// The table of the people who own one.
    pub owner_user_table: &'static str,
    /// The table of the teams who own one.
    pub owner_team_table: &'static str,
    /// The column an owner row names the resource by.
    pub record_column: &'static str,
}

impl HandPickedOwners {
    /// The table of its owners of `kind`.
    pub const fn owner_table(&self, kind: OwnerKind) -> &'static str {
        match kind {
            OwnerKind::User => self.owner_user_table,
            OwnerKind::Team => self.owner_team_table,
        }
    }
}

/// The resources without a feed whose owners a person adds are hand-picked: message queues.
pub const HAND_PICKED_OWNERS: &[HandPickedOwners] = &[HandPickedOwners {
    table: "MessageQueue",
    owner_user_table: "MessageQueueOwnerUser",
    owner_team_table: "MessageQueueOwnerTeam",
    record_column: "messageQueueId",
}];

/// The tables whose hooks [`register_owner_feed_hooks`] registers.
pub fn owner_hook_tables() -> Vec<&'static str> {
    let monitors = crate::monitor_owner_feeds::MONITOR_OWNER_TABLES;
    let owned = OWNED_RESOURCES
        .iter()
        .flat_map(|resource| OwnerKind::ALL.map(|kind| resource.owner_table(kind)));
    let hand_picked = HAND_PICKED_OWNERS
        .iter()
        .flat_map(|resource| OwnerKind::ALL.map(|kind| resource.owner_table(kind)));
    owned.chain(hand_picked).chain(monitors).collect()
}

/// Registers the hooks of the owner tables of [`OWNED_RESOURCES`] and [`HAND_PICKED_OWNERS`],
/// as each table's own.
pub fn register_owner_feed_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    for resource in OWNED_RESOURCES {
        for kind in OwnerKind::ALL {
            registry.register(
                resource.owner_table(kind),
                Arc::new(OwnerFeedHooks {
                    resource: *resource,
                    kind,
                    dashboard_url: deps.dashboard_url.clone(),
                }),
            )?;
        }
    }
    for resource in HAND_PICKED_OWNERS {
        for kind in OwnerKind::ALL {
            registry.register(
                resource.owner_table(kind),
                Arc::new(HandPickedOwnerHooks {
                    resource: *resource,
                    kind,
                }),
            )?;
        }
    }
    crate::monitor_owner_feeds::register_monitor_owner_hooks(registry, deps)
}

/// The id `row` holds under `column`; empty when it holds none.
pub(crate) fn id_of(row: &PgRow, column: &str) -> String {
    row.get(column).and_then(read_id).unwrap_or_default()
}

/// Who made a write: its user (`props.userId`), else none.
pub(crate) fn actor_of(props: &InteractionProps) -> Option<String> {
    props.user_id.clone().filter(|user_id| !user_id.is_empty())
}

/// The owner rows a delete removes, read before it (`findRowsAndHoldDeleteToThem`).
#[derive(Debug)]
pub(crate) struct OwnersToRemove {
    /// The rows: their id, resource, project and owner.
    pub(crate) rows: Vec<PgRow>,
}

/// `onBeforeDelete` of an owner table: the rows the delete removes - their resource (under
/// `record_column`), project and owner of `kind` - read before it, and the delete held to them
/// (`findRowsAndHoldDeleteToThem`), carried to `onDeleteSuccess`, by when they are gone.
pub(crate) async fn owners_to_remove(
    ctx: HookContext<'_>,
    mut delete_by: DeleteBy,
    record_column: &str,
    kind: OwnerKind,
) -> Result<OnDelete, DbError> {
    let select = columns(&["_id", record_column, "projectId", kind.column()]);
    let rows = ctx
        .service
        .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
        .await?;
    Ok(OnDelete::with_carry_forward(
        delete_by,
        CarryForward::new(OwnersToRemove { rows }),
    ))
}

/// The hooks of one owner table of an [`OwnedResource`].
#[derive(Debug)]
struct OwnerFeedHooks {
    resource: OwnedResource,
    kind: OwnerKind,
    dashboard_url: DashboardUrl,
}

impl OwnerFeedHooks {
    /// The entry saying the owner `owner_id` was added to (`removed` false) or removed from
    /// (`removed` true) the resource `record_id`; none when there is nobody to name - a person
    /// removed whom the feed cannot name, a team with no name. A read that fails fails the
    /// caller, as Node's does.
    async fn entry(
        &self,
        service: &PgService,
        project_id: &str,
        record_id: &str,
        owner_id: &str,
        removed: bool,
    ) -> Result<Option<MarkdownText>, DbError> {
        let verb = if removed { "Removed" } else { "Added" };
        match self.kind {
            OwnerKind::User => {
                let owner =
                    user_markdown(service, &self.dashboard_url, owner_id, Some(project_id)).await?;
                // Someone removed whom the entry cannot name is not written about; the
                // added entry names whoever it can.
                if removed && owner.is_empty() {
                    return Ok(None);
                }
                let link = self.link(service, project_id, record_id).await?;
                let opening = format!("{OWNER_USER_EMOJI} {verb} **");
                Ok(Some(FeedMarkdown::template(
                    &[opening.as_str(), "** as an owner of ", "."],
                    &[MarkdownArg::Markdown(&owner), MarkdownArg::Markdown(&link)],
                )))
            }
            OwnerKind::Team => {
                let Some(name) = team_name(service, owner_id).await? else {
                    return Ok(None);
                };
                let link = self.link(service, project_id, record_id).await?;
                let opening = format!("{OWNER_TEAM_EMOJI} {verb} team **");
                Ok(Some(FeedMarkdown::template(
                    &[opening.as_str(), "** as an owner of ", "."],
                    &[MarkdownArg::Text(&name), MarkdownArg::Markdown(&link)],
                )))
            }
        }
    }

    /// The resource, as the entry names it.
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

    /// Writes `entry` into the resource's feed.
    async fn write(
        &self,
        service: &PgService,
        project_id: &str,
        record_id: &str,
        removed: bool,
        entry: MarkdownText,
        user_id: Option<String>,
    ) {
        let (event_type, color) = if removed {
            (self.kind.removed_event_type(), RED_500)
        } else {
            (self.kind.added_event_type(), GRAY_500)
        };
        let item = FeedItem {
            record_id: record_id.to_string(),
            project_id: project_id.to_string(),
            event_type: event_type.to_string(),
            feed_info_in_markdown: entry.into_string(),
            display_color: Some(color.to_string()),
            user_id,
            ..FeedItem::default()
        };
        create_feed_item(service, self.resource.feed, item).await;
    }
}

#[async_trait]
impl ModelHooks for OwnerFeedHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let record_id = id_of(&created, self.resource.record_column);
        let project_id = id_of(&created, "projectId");
        let owner_id = id_of(&created, self.kind.column());
        let props = &on_create.create_by.props;
        let added_by = Some(id_of(&created, "createdByUserId"))
            .filter(|user_id| !user_id.is_empty())
            .or_else(|| actor_of(props));

        // Added by a person, not an owner rule: whoever added this owner first, it counts as
        // somebody investing in the resource now.
        if self.resource.on_owner_added == OnOwnerAdded::ForgetAutomaticAssignment
            && !record_id.is_empty()
            && !owner_id.is_empty()
            && !props.is_root
        {
            forget_automatic_assignments(
                ctx.service,
                self.resource.table,
                &record_id,
                self.kind.automatic_assignment_kind(),
                &[owner_id.as_str()],
            )
            .await;
        }

        if !record_id.is_empty() && !owner_id.is_empty() && !project_id.is_empty() {
            if let Some(entry) = self
                .entry(ctx.service, &project_id, &record_id, &owner_id, false)
                .await?
            {
                self.write(ctx.service, &project_id, &record_id, false, entry, added_by)
                    .await;
            }
        }

        if self.resource.on_owner_added == OnOwnerAdded::ExpireProposedStoreOwners
            && !record_id.is_empty()
        {
            expire_proposed_store_owners(ctx.service, &record_id).await;
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        owners_to_remove(ctx, delete_by, self.resource.record_column, self.kind).await
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(removed) = on_delete.carry_forward.take::<OwnersToRemove>() else {
            return Ok(());
        };
        let removed_by = actor_of(&on_delete.delete_by.props);
        for row in removed.rows {
            let record_id = id_of(&row, self.resource.record_column);
            let project_id = id_of(&row, "projectId");
            let owner_id = id_of(&row, self.kind.column());
            if record_id.is_empty() || project_id.is_empty() || owner_id.is_empty() {
                continue;
            }
            if let Some(entry) = self
                .entry(ctx.service, &project_id, &record_id, &owner_id, true)
                .await?
            {
                self.write(
                    ctx.service,
                    &project_id,
                    &record_id,
                    true,
                    entry,
                    removed_by.clone(),
                )
                .await;
            }
        }
        Ok(())
    }
}

/// The hooks of one owner table of a [`HandPickedOwners`] resource.
#[derive(Debug)]
struct HandPickedOwnerHooks {
    resource: HandPickedOwners,
    kind: OwnerKind,
}

#[async_trait]
impl ModelHooks for HandPickedOwnerHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let record_id = id_of(&created, self.resource.record_column);
        let owner_id = id_of(&created, self.kind.column());
        if !record_id.is_empty() && !owner_id.is_empty() && !on_create.create_by.props.is_root {
            forget_automatic_assignments(
                ctx.service,
                self.resource.table,
                &record_id,
                self.kind.automatic_assignment_kind(),
                &[owner_id.as_str()],
            )
            .await;
        }
        Ok(created)
    }
}

/// The ids `automaticAssignments` keeps of `ids` (`normalizeAssignmentIds`): lowercase UUIDs,
/// each once; anything else left out.
fn assignment_ids(ids: &[&str]) -> Vec<String> {
    let ids = ids.iter().map(|id| id.trim().to_ascii_lowercase());
    each_once(ids.filter(|id| is_uuid(id)))
}

/// `<Resource>Service.forgetAutomaticAssignments`: a person (re)added `ids` as the `kind`
/// (`ownerUserIds`, `ownerTeamIds`, `labelIds`) of the `resource_table` row `record_id`, so
/// from now on they count as somebody investing in it: they are taken out of its
/// `automaticAssignments`. One statement, as Node's; it never fails the write it annotates -
/// what goes wrong is logged.
pub async fn forget_automatic_assignments(
    service: &PgService,
    resource_table: &'static str,
    record_id: &str,
    kind: &'static str,
    ids: &[&str],
) {
    let ids = assignment_ids(ids);
    if ids.is_empty() {
        return;
    }
    let outcome = match (service.primary_pool(), Uuid::parse_str(record_id.trim())) {
        (None, _) => Err("the server has no database pool for it".to_string()),
        (Some(_), Err(error)) => Err(error.to_string()),
        (Some(pool), Ok(record_id)) => {
            let statement = format!(
                r#"UPDATE "{resource_table}"
                   SET "automaticAssignments" = "automaticAssignments" || jsonb_build_object(
                     $2::text,
                     (
                       SELECT COALESCE(jsonb_agg(assigned.id), '[]'::jsonb)
                       FROM jsonb_array_elements_text("automaticAssignments" -> $2::text) AS assigned(id)
                       WHERE NOT (assigned.id = ANY($3::text[]))
                     )
                   )
                   WHERE "_id" = $1
                     AND jsonb_typeof("automaticAssignments") = 'object'
                     AND jsonb_typeof("automaticAssignments" -> $2::text) = 'array'"#
            );
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .bind(record_id)
                .bind(kind)
                .bind(&ids)
                .execute(pool)
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        }
    };
    if let Err(error) = outcome {
        tracing::warn!(
            "{resource_table}: could not forget the automatic {kind} of {record_id}: {error}"
        );
    }
}

/// `<Resource>Service.recordAutomaticAssignments`: a rule added `ids` as the `kind`
/// (`labelIds`, `ownerUserIds`, `ownerTeamIds`) of the `resource_table` row `record_id` on its
/// own, so they do not count as somebody investing in it, which would keep a discovered
/// database or queue from being archived: they are added to its `automaticAssignments`, each
/// once. One statement, as Node's; it never fails the write it annotates - what goes wrong is
/// logged.
pub async fn record_automatic_assignments(
    service: &PgService,
    resource_table: &'static str,
    record_id: &str,
    kind: &'static str,
    ids: &[String],
) {
    if ids.is_empty() {
        return;
    }
    let outcome = match (service.primary_pool(), Uuid::parse_str(record_id.trim())) {
        (None, _) => Err("the server has no database pool for it".to_string()),
        (Some(_), Err(error)) => Err(error.to_string()),
        (Some(pool), Ok(record_id)) => {
            record_automatic_assignments_in(pool, resource_table, record_id, kind, ids)
                .await
                .map_err(|error| error.to_string())
        }
    };
    if let Err(error) = outcome {
        tracing::warn!(
            "{resource_table}: could not record the automatic {kind} of {record_id}: {error}"
        );
    }
}

/// [`record_automatic_assignments`] on `executor`, for who attaches `ids` with its own SQL and
/// records them in the same transaction. A kind that keeps no such list is left as it is: nothing
/// asks who attached its labels and owners.
pub async fn record_automatic_assignments_in(
    executor: impl sqlx::PgExecutor<'_>,
    resource_table: &'static str,
    record_id: Uuid,
    kind: &'static str,
    ids: &[String],
) -> Result<(), sqlx::Error> {
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let ids = assignment_ids(&ids);
    let keeps_them = find_table(resource_table)
        .is_some_and(|table| find_column(table, "automaticAssignments").is_some());
    if ids.is_empty() || !keeps_them {
        return Ok(());
    }
    let statement = format!(
        r#"UPDATE "{resource_table}"
           SET "automaticAssignments" =
             (CASE WHEN jsonb_typeof("automaticAssignments") = 'object'
               THEN "automaticAssignments" ELSE '{{}}'::jsonb END)
             || jsonb_build_object(
               $2::text,
               (
                 SELECT COALESCE(jsonb_agg(DISTINCT assigned.id), '[]'::jsonb)
                 FROM jsonb_array_elements_text(
                   (CASE WHEN jsonb_typeof("automaticAssignments" -> $2::text) = 'array'
                     THEN "automaticAssignments" -> $2::text ELSE '[]'::jsonb END)
                   || to_jsonb($3::text[])
                 ) AS assigned(id)
               )
             )
           WHERE "_id" = $1"#
    );
    sqlx::query(sqlx::AssertSqlSafe(statement))
        .bind(record_id)
        .bind(kind)
        .bind(&ids)
        .execute(executor)
        .await
        .map(|_| ())
}

/// `DataSecurityAiProposalKind.SetStoreOwners`: owners OneUptime AI proposes for one store.
const SET_STORE_OWNERS: &str = "SetStoreOwners";
/// `DataSecurityAiProposalStatus.Proposed`: waiting for a person.
const PROPOSED: &str = "Proposed";
/// `DataSecurityAiProposalStatus.Expired`: no longer needed.
const EXPIRED: &str = "Expired";

/// `expireOwnersProposedForStore` (`DataSecurityAiProposalService.expireWaitingOwnersForStore`):
/// a store that has an owner now no longer needs the owners OneUptime AI proposed for it and
/// that wait for a person - they expire, now. It never fails the owner's add: what goes wrong
/// is logged.
pub async fn expire_proposed_store_owners(service: &PgService, data_store_id: &str) {
    let outcome = match (
        service.primary_pool(),
        Uuid::parse_str(data_store_id.trim()),
    ) {
        (None, _) => Err("the server has no database pool for it".to_string()),
        (Some(_), Err(error)) => Err(error.to_string()),
        (Some(pool), Ok(data_store_id)) => sqlx::query(
            r#"UPDATE "DataSecurityAiProposal"
               SET "status" = $3,
                   "expiredAt" = $4,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "dataStoreId" = $1
                 AND "kind" = $2
                 AND "status" = $5
                 AND "deletedAt" IS NULL"#,
        )
        .bind(data_store_id)
        .bind(SET_STORE_OWNERS)
        .bind(EXPIRED)
        .bind(chrono::Utc::now())
        .bind(PROPOSED)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string()),
    };
    if let Err(error) = outcome {
        tracing::error!(
            "DataSecurity owners: could not settle the owners proposed for store {data_store_id}: {error}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::find_table;
    use ou_schema_ir::PgTableDescriptor;
    use std::collections::BTreeSet;

    fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
        find_table(name).ok_or_else(|| format!("no table is named {name}"))
    }

    fn has_column(table: &PgTableDescriptor, column: &str) -> bool {
        table.find_column(column).is_some()
    }

    #[test]
    fn every_owned_resource_names_tables_and_columns_the_schema_has() -> Result<(), String> {
        for resource in OWNED_RESOURCES {
            for kind in OwnerKind::ALL {
                let owners = table(resource.owner_table(kind))?;
                for column in [
                    resource.record_column,
                    kind.column(),
                    "projectId",
                    "createdByUserId",
                ] {
                    assert!(
                        has_column(owners, column),
                        "{} has no {column}",
                        owners.table_name
                    );
                }
            }
            let feed = table(resource.feed.table)?;
            for column in [
                resource.feed.record_column,
                resource.feed.event_type_column,
                "feedInfoInMarkdown",
                "displayColor",
                "userId",
                "postedAt",
                "projectId",
            ] {
                assert!(
                    has_column(feed, column),
                    "{} has no {column}",
                    feed.table_name
                );
            }
            assert_eq!(
                resource.feed.record_column, resource.record_column,
                "{}: the feed names the resource as its owners do",
                resource.feed.table
            );
            let resource_table = table(resource.table)?;
            assert!(
                has_column(resource_table, "name"),
                "{} has no name",
                resource.table
            );
            if resource.on_owner_added == OnOwnerAdded::ForgetAutomaticAssignment {
                assert!(has_column(resource_table, "automaticAssignments"));
            }
        }
        for resource in HAND_PICKED_OWNERS {
            for kind in OwnerKind::ALL {
                let owners = table(resource.owner_table(kind))?;
                assert!(has_column(owners, resource.record_column));
                assert!(has_column(owners, kind.column()));
            }
            assert!(has_column(table(resource.table)?, "automaticAssignments"));
        }
        let proposals = table("DataSecurityAiProposal")?;
        for column in [
            "dataStoreId",
            "kind",
            "status",
            "expiredAt",
            "version",
            "updatedAt",
        ] {
            assert!(
                has_column(proposals, column),
                "DataSecurityAiProposal has no {column}"
            );
        }
        Ok(())
    }

    #[test]
    fn each_owner_table_has_one_set_of_hooks() -> Result<(), HookRegistryError> {
        let tables = owner_hook_tables();
        let unique: BTreeSet<&str> = tables.iter().copied().collect();
        assert_eq!(unique.len(), tables.len());
        assert_eq!(tables.len(), 36);
        let mut registry = PgHookRegistry::new();
        register_owner_feed_hooks(&mut registry, &ModelHookDeps::default())?;
        assert_eq!(
            registry.table_names(),
            unique.into_iter().collect::<Vec<_>>()
        );
        Ok(())
    }

    #[test]
    fn the_emoji_are_node_s() {
        assert_eq!(OWNER_USER_EMOJI, "👨🏻‍💻");
        assert_eq!(OWNER_TEAM_EMOJI, "👨🏻‍👩🏻‍👦🏻");
    }

    #[test]
    fn assignment_ids_are_lowercase_uuids_each_once() {
        assert_eq!(
            assignment_ids(&[
                " A0000000-0000-4000-8000-000000000001 ",
                "a0000000-0000-4000-8000-000000000001",
                "not-an-id",
                "",
                "b0000000-0000-4000-8000-000000000002",
            ]),
            vec![
                "a0000000-0000-4000-8000-000000000001".to_string(),
                "b0000000-0000-4000-8000-000000000002".to_string(),
            ]
        );
    }

    #[test]
    fn the_event_types_are_node_s() {
        assert_eq!(OwnerKind::User.added_event_type(), "OwnerUserAdded");
        assert_eq!(OwnerKind::User.removed_event_type(), "OwnerUserRemoved");
        assert_eq!(OwnerKind::Team.added_event_type(), "OwnerTeamAdded");
        assert_eq!(OwnerKind::Team.removed_event_type(), "OwnerTeamRemoved");
        assert_eq!(OwnerKind::User.automatic_assignment_kind(), "ownerUserIds");
        assert_eq!(OwnerKind::Team.automatic_assignment_kind(), "ownerTeamIds");
    }

    #[test]
    fn many_owners_are_read_in_a_time_in_line_with_their_number() {
        let ids = ou_testkit::very_many_ids();
        let named: Vec<&str> = ids.iter().chain(&ids[..1]).map(String::as_str).collect();
        assert_eq!(assignment_ids(&named), ids);
    }
}
