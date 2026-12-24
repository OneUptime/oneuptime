//! A queue, a database or a database's endpoint somebody adds by hand: it gets the identity its
//! telemetry finds it by, in the one form ingest and discovery look for, so that its data lands
//! on it and no second one is made (Node's `MessageQueueService`, `DatabaseServerService` and
//! `DatabaseServerEndpointService`). What OneUptime writes itself brings its identity along and
//! passes.

use crate::feed::{columns, create_feed_item, text_of, FeedItem, GRAY_500, RED_500};
use crate::js;
use crate::owner_feeds::{actor_of, id_of, OwnedResource, OWNED_RESOURCES};
use crate::service_references::{create_project, find_one, lookup_props, table_named};
use crate::{DashboardUrl, ModelHookDeps};
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_databases::endpoint::{
    identifier, is_kubernetes_service_dns, server_display_name, DatabaseEndpoint, Named,
};
use ou_databases::manual::{cluster_qualifier_hint, Typed};
use ou_databases::system::{display_name, normalize};
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnCreate, OnDelete, PgHookRegistry, PgRow, PgService,
};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_message_queues::identity::build_message_queue_display_name;
use ou_message_queues::manual::{quote_typed, resolve_manual_message_queue};
use ou_message_queues::system::messaging_system_display_name;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

const QUEUE: &str = "MessageQueue";
const DATABASE: &str = "DatabaseServer";
const ENDPOINT: &str = "DatabaseServerEndpoint";

/// What found a queue or a database a person adds.
const ADDED_BY_HAND: &str = "manual";
/// Who gave a database an endpoint: a person, or OneUptime for one.
const PERSONS_ENDPOINT: &str = "user";
const MAX_ENDPOINT_LENGTH: usize = 500;
/// The most clusters a refusal names.
const MAX_LISTED_CLUSTERS: u32 = 10;

/// Registers the hooks of this module.
pub(crate) fn register(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    let Some(database) = OWNED_RESOURCES
        .iter()
        .find(|resource| resource.table == DATABASE)
    else {
        return Err(HookRegistryError::UnknownTable(DATABASE.to_string()));
    };
    registry.register_additional(QUEUE, Arc::new(MessageQueueHooks))?;
    registry.register_additional(DATABASE, Arc::new(DatabaseServerHooks))?;
    registry.register_additional(
        ENDPOINT,
        Arc::new(DatabaseServerEndpointHooks {
            database: *database,
            dashboard_url: deps.dashboard_url.clone(),
        }),
    )
}

fn bad(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}

/// What is typed under `column`: nothing for a value that is no text.
fn typed<'a>(data: &'a PgRow, column: &str) -> &'a str {
    text_of(data, column).unwrap_or("")
}

/// The name of the record `id` of `table`, as a refusal ends with it, when the caller may
/// read it (`get<Record>NameIfReadable`).
async fn readable_name(
    service: &PgService,
    table: &str,
    id: &str,
    props: &InteractionProps,
) -> Option<String> {
    let query = json!({ "_id": id });
    let row = find_one(service, table, query, &["name"], props).await;
    let row = row.ok()??;
    text_of(&row, "name")
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// The refusal of a second one of `what`, the record `id` of `table`.
async fn already_exists(
    service: &PgService,
    table: &str,
    row: &PgRow,
    what: &str,
    props: &InteractionProps,
) -> DbError {
    let name = match text_of(row, "_id") {
        Some(id) => readable_name(service, table, id, props).await,
        None => None,
    };
    let name = name.map_or_else(String::new, |name| format!(": \"{name}\""));
    DbError::BadData(format!("{what} already exists{name}."))
}

#[derive(Debug, Default)]
struct MessageQueueHooks;

#[async_trait]
impl ModelHooks for MessageQueueHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if create_by.props.is_root {
            return Ok(OnCreate::new(create_by));
        }
        let project = create_project(&create_by)
            .ok_or_else(|| bad("Project ID is required to add a queue."))?;
        let data = &create_by.data;
        let queue = resolve_manual_message_queue(
            typed(data, "messagingSystem"),
            typed(data, "destinationName"),
            typed(data, "brokerScope"),
        )
        .map_err(DbError::BadData)?;
        let same = json!({ "projectId": project, "queueIdentifier": queue.queue_identifier });
        if let Some(row) = find_one(ctx.service, QUEUE, same, &["_id"], &lookup_props()).await? {
            let namespace = if queue.broker_scope.is_empty() {
                String::new()
            } else {
                format!(" in the {} namespace", quote_typed(&queue.broker_scope))
            };
            let what = format!(
                "The {} queue {}{namespace}",
                messaging_system_display_name(&queue.system),
                quote_typed(&queue.destination)
            );
            return Err(already_exists(ctx.service, QUEUE, &row, &what, &create_by.props).await);
        }
        let name = match js::trim(typed(data, "name")) {
            "" => build_message_queue_display_name(&queue.destination),
            name => name.to_string(),
        };
        let data = &mut create_by.data;
        data.remove("brokerScope");
        if !queue.broker_scope.is_empty() {
            data.insert("brokerScope".to_string(), json!(queue.broker_scope));
        }
        for (column, value) in [
            ("messagingSystem", queue.system),
            ("destinationName", queue.destination),
            ("queueIdentifier", queue.queue_identifier),
            ("discoverySource", ADDED_BY_HAND.to_string()),
            ("name", name),
        ] {
            data.insert(column.to_string(), Value::String(value));
        }
        Ok(OnCreate::new(create_by))
    }
}

/// The id of the database `endpoint` belongs to in the project (`findOwnerByEndpoint`).
async fn owner_of_endpoint(
    service: &PgService,
    project: &str,
    endpoint: &str,
) -> Result<Option<String>, DbError> {
    let query = json!({ "projectId": project, "endpoint": endpoint });
    let row = find_one(
        service,
        ENDPOINT,
        query,
        &["databaseServerId"],
        &lookup_props(),
    )
    .await?;
    Ok(row
        .and_then(|row| row.get("databaseServerId").and_then(relation_id::read))
        .filter(|id| !id.is_empty()))
}

/// `getOwnedByOtherDatabaseMessage`.
async fn belongs_to_another(
    service: &PgService,
    endpoint: &str,
    owner: &str,
    props: &InteractionProps,
) -> DbError {
    let owner = match readable_name(service, DATABASE, owner, props).await {
        Some(name) => format!("the database \"{name}\""),
        None => "another database".to_string(),
    };
    DbError::BadData(format!(
        "{endpoint} already belongs to {owner}. An endpoint can belong to only one database in a project - remove it from that database first."
    ))
}

/// Refuses the name of a Kubernetes service without its cluster in a project that has
/// clusters: their applications are matched to the name with the cluster
/// (`refuseUnqualifiedKubernetesServiceName`).
async fn refuse_service_without_cluster(
    service: &PgService,
    project: &str,
    endpoint: &DatabaseEndpoint,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let clusters = "KubernetesCluster";
    if !is_kubernetes_service_dns(&endpoint.host) || cluster_qualifier_hint(endpoint, &[]).is_none()
    {
        return Ok(());
    }
    let of_project = json!({ "projectId": project });
    let any = find_one(
        service,
        clusters,
        of_project.clone(),
        &["_id"],
        &lookup_props(),
    )
    .await?;
    if any.is_none() {
        return Ok(());
    }
    // Only the clusters the caller may read are named; none when they may read none.
    let readable = service
        .find_by(
            table_named(clusters)?,
            of_project.as_object().cloned().unwrap_or_default(),
            Some(&columns(&["clusterIdentifier"])),
            Some(&Map::from_iter([(
                "clusterIdentifier".to_string(),
                json!("ASC"),
            )])),
            0,
            MAX_LISTED_CLUSTERS,
            props,
            false,
        )
        .await;
    let names: Vec<String> = readable.map_or_else(
        |_| Vec::new(),
        |found| {
            let name = |row: &PgRow| text_of(row, "clusterIdentifier").map(str::to_string);
            found.rows.iter().filter_map(name).collect()
        },
    );
    let hint = cluster_qualifier_hint(endpoint, &names).unwrap_or_default();
    Err(DbError::BadData(format!(
        "{hint} To also match a Database Agent or applications that do not report their cluster, add {} as an endpoint on the database's Endpoints tab once it is created.",
        endpoint.format()
    )))
}

/// The endpoint a new database is found by, for the row it gets once the database is there.
struct PrimaryEndpoint {
    project: String,
    endpoint: String,
}

impl PrimaryEndpoint {
    /// Gives the endpoint to `database`. When another database took it meanwhile, the new one
    /// would never get data: it is taken back, and its maker told so
    /// (`claimManualPrimaryEndpoint`).
    async fn claim(
        self,
        service: &PgService,
        database: &str,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let row = Map::from_iter([
            ("projectId".to_string(), json!(self.project)),
            ("databaseServerId".to_string(), json!(database)),
            ("endpoint".to_string(), json!(self.endpoint)),
            ("isPrimary".to_string(), json!(true)),
            ("source".to_string(), json!(PERSONS_ENDPOINT)),
            (
                "lastMatchedAt".to_string(),
                json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
            ),
        ]);
        let endpoints = table_named(ENDPOINT)?;
        let root = InteractionProps::root();
        let made = service.create(endpoints, row, &root, Vec::new()).await;
        let Err(error) = made else {
            return Ok(());
        };
        let owner = owner_of_endpoint(service, &self.project, &self.endpoint).await;
        let owner = owner.ok().flatten();
        if owner.as_deref() == Some(database) {
            return Ok(());
        }
        if let Ok(id) = Uuid::parse_str(database) {
            let databases = table_named(DATABASE)?;
            let without_hooks = InteractionProps::root_no_hooks();
            let deleted = service.delete_one_by_id(databases, id, false, &without_hooks);
            if let Err(error) = deleted.await {
                tracing::warn!(database_server_id = %id, %error, "could not take back a database without its endpoint");
            }
        }
        match owner {
            Some(owner) => Err(belongs_to_another(service, &self.endpoint, &owner, props).await),
            None => Err(error),
        }
    }
}

#[derive(Debug, Default)]
struct DatabaseServerHooks;

#[async_trait]
impl ModelHooks for DatabaseServerHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if create_by.props.is_root {
            return Ok(OnCreate::new(create_by));
        }
        let project = create_project(&create_by)
            .ok_or_else(|| bad("Project ID is required to add a database."))?;
        let data = &create_by.data;
        let system = normalize(typed(data, "dbSystem")).ok_or_else(|| {
            bad("Database engine is required. Choose the engine this database runs, for example PostgreSQL or MySQL.")
        })?;
        let endpoint = Typed {
            address: data.get("serverAddress"),
            port: data.get("serverPort"),
            system: &system,
            ..Typed::default()
        }
        .endpoint()
        .map_err(DbError::BadData)?;
        let formatted = endpoint.format();
        let props = &create_by.props;
        if let Some(owner) = owner_of_endpoint(ctx.service, &project, &formatted).await? {
            return Err(belongs_to_another(ctx.service, &formatted, &owner, props).await);
        }
        refuse_service_without_cluster(ctx.service, &project, &endpoint, props).await?;
        let identity = identifier(&system, &endpoint);
        let same = json!({ "projectId": project, "databaseIdentifier": identity });
        if let Some(row) = find_one(ctx.service, DATABASE, same, &["_id"], &lookup_props()).await? {
            let what = format!("A {} database at {formatted}", display_name(&system));
            return Err(already_exists(ctx.service, DATABASE, &row, &what, props).await);
        }
        let name = match js::trim(typed(data, "name")) {
            "" => server_display_name(&system, Named::Endpoint(&endpoint)),
            name => name.to_string(),
        };
        let data = &mut create_by.data;
        if let Some(port) = endpoint.port {
            data.insert("serverPort".to_string(), json!(port));
        }
        for (column, value) in [
            ("dbSystem", system),
            ("serverAddress", endpoint.host),
            ("databaseIdentifier", identity),
            ("discoverySource", ADDED_BY_HAND.to_string()),
            ("name", name),
        ] {
            data.insert(column.to_string(), Value::String(value));
        }
        let primary = PrimaryEndpoint {
            project,
            endpoint: formatted,
        };
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(primary),
        ))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let primary = on_create.carry_forward.take::<PrimaryEndpoint>();
        if let (Some(primary), Some(id)) = (primary, text_of(&created, "_id")) {
            let props = &on_create.create_by.props;
            primary.claim(ctx.service, id, props).await?;
        }
        Ok(created)
    }
}

/// The endpoints a person gives a database or takes from it. They decide which calls its pages
/// show, so its feed says so.
#[derive(Debug)]
struct DatabaseServerEndpointHooks {
    database: OwnedResource,
    dashboard_url: DashboardUrl,
}

/// The endpoints a person removes, read while they are there.
struct RemovedEndpoints(Vec<PgRow>);

#[async_trait]
impl ModelHooks for DatabaseServerEndpointHooks {
    /// That the caller may edit the database is checked before (`service_references`).
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if create_by.props.is_root {
            return Ok(OnCreate::new(create_by));
        }
        let keys = ["databaseServerId", "databaseServer"];
        let project = create_project(&create_by)
            .ok_or_else(|| bad("Project ID is required to add a database endpoint."))?;
        let database = relation_id::read_consistent(&create_by.data, &keys, "database")?
            .ok_or_else(|| bad("Select the database this endpoint belongs to."))?;
        let endpoint = self
            .endpoint_of(ctx.service, &project, &database, &create_by.data)
            .await?;
        if js::length(&endpoint) > MAX_ENDPOINT_LENGTH {
            return Err(DbError::BadData(format!(
                "This endpoint is too long. Endpoints can be at most {MAX_ENDPOINT_LENGTH} characters."
            )));
        }
        if let Some(owner) = owner_of_endpoint(ctx.service, &project, &endpoint).await? {
            return Err(if owner.eq_ignore_ascii_case(&database) {
                DbError::BadData(format!(
                    "{endpoint} is already an endpoint of this database."
                ))
            } else {
                belongs_to_another(ctx.service, &endpoint, &owner, &create_by.props).await
            });
        }
        let data = &mut create_by.data;
        relation_id::stamp(data, &keys, Some(&database));
        data.insert("endpoint".to_string(), Value::String(endpoint));
        data.insert("source".to_string(), json!(PERSONS_ENDPOINT));
        data.insert("isPrimary".to_string(), Value::Bool(false));
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let props = &on_create.create_by.props;
        if !props.is_root {
            self.tell(ctx.service, &created, true, actor_of(props))
                .await;
        }
        Ok(created)
    }

    /// That the endpoint a database was made with stays is `ou-domain-core`'s delete guard's.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root {
            return Ok(OnDelete::new(delete_by));
        }
        let select = columns(&["_id", "projectId", "databaseServerId", "endpoint"]);
        let endpoints = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RemovedEndpoints(endpoints)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(RemovedEndpoints(endpoints)) = on_delete.carry_forward.take() else {
            return Ok(());
        };
        let by = actor_of(&on_delete.delete_by.props);
        for endpoint in endpoints {
            let id = Uuid::parse_str(&id_of(&endpoint, "_id"));
            if id.is_ok_and(|id| deleted_ids.contains(&id)) {
                self.tell(ctx.service, &endpoint, false, by.clone()).await;
            }
        }
        Ok(())
    }
}

impl DatabaseServerEndpointHooks {
    /// The line on the database's feed for an endpoint a person added or removed
    /// (`writeEndpointFeedItem`). One that cannot be written is logged.
    async fn tell(
        &self,
        service: &PgService,
        endpoint: &PgRow,
        is_added: bool,
        by: Option<String>,
    ) {
        let database = id_of(endpoint, "databaseServerId");
        let project = id_of(endpoint, "projectId");
        let address = js::trim(typed(endpoint, "endpoint"));
        if database.is_empty() || project.is_empty() || address.is_empty() {
            return;
        }
        let link = self.database.link;
        let link = link.markdown_link(DATABASE, service, &self.dashboard_url, &project, &database);
        let link = match link.await {
            Ok(link) => link,
            Err(error) => {
                tracing::warn!(database_server_id = %database, %error, "could not tell a database's feed of its endpoint");
                return;
            }
        };
        let (opening, joined, color, meaning) = if is_added {
            (
                "🔗 Added the endpoint `",
                "` to ",
                GRAY_500,
                "Calls applications make to this endpoint now count as this database's traffic, and no other database can claim it.",
            )
        } else {
            (
                "🔗 Removed the endpoint `",
                "` from ",
                RED_500,
                "Calls to this endpoint no longer count as this database's traffic, and another database may claim it.",
            )
        };
        let address = MarkdownArg::Text(address);
        let said = FeedMarkdown::template(
            &[opening, joined, "."],
            &[address, MarkdownArg::Markdown(&link)],
        );
        let meaning = format!("`\n\n{meaning}");
        let more = FeedMarkdown::template(&["**Endpoint**: `", meaning.as_str()], &[address]);
        let item = FeedItem {
            record_id: database,
            project_id: project,
            event_type: "DatabaseServerUpdated".to_string(),
            feed_info_in_markdown: said.into_string(),
            more_information_in_markdown: Some(more.into_string()),
            display_color: Some(color.to_string()),
            user_id: by,
            ..FeedItem::default()
        };
        create_feed_item(service, self.database.feed, item).await;
    }

    /// The typed endpoint as it is written once, read where the database runs.
    async fn endpoint_of(
        &self,
        service: &PgService,
        project: &str,
        database: &str,
        data: &PgRow,
    ) -> Result<String, DbError> {
        let example = "Enter the host name or IP address applications use to reach this database, with an optional port, for example orders-db.example.com:5432.";
        if js::trim(typed(data, "endpoint")).is_empty() {
            return Err(DbError::BadData(format!("Endpoint is required. {example}")));
        }
        let query = json!({ "_id": database, "projectId": project });
        let select = ["dbSystem", "kubernetesNamespace", "kubernetesClusterId"];
        let row = find_one(service, DATABASE, query, &select, &lookup_props()).await?;
        let row = row.unwrap_or_default();
        let cluster = match row.get("kubernetesClusterId").and_then(relation_id::read) {
            Some(id) => {
                let query = json!({ "_id": id });
                let select = ["clusterIdentifier"];
                find_one(
                    service,
                    "KubernetesCluster",
                    query,
                    &select,
                    &lookup_props(),
                )
                .await?
            }
            None => None,
        };
        Typed {
            address: data.get("endpoint"),
            port: None,
            system: typed(&row, "dbSystem"),
            kubernetes_cluster_name: cluster
                .as_ref()
                .and_then(|cluster| text_of(cluster, "clusterIdentifier")),
            kubernetes_namespace: text_of(&row, "kubernetesNamespace"),
        }
        .endpoint()
        .map(|endpoint| endpoint.format())
        .map_err(DbError::BadData)
    }
}
