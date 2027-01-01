//! What a resource that telemetry discovers is held to when a person adds one ahead of its
//! telemetry, or edits the column its telemetry is matched on, as Node's
//! `DiscoveredResourceCreate` and `DiscoveredResourceUpdate` held it:
//!
//! - added without a name, or with a blank one, it is named after its identifier, as ingest
//!   names the one it discovers ([`fill_name`]). A person's identifier and name are stored
//!   without the spaces around them: ingest looks a resource up by the trimmed value its
//!   telemetry reports, and would make a second one beside a stored " web-01 ".
//! - one that is already there is refused in plain words, by its identifier first and then by
//!   its name, archived ones included ([`refuse_clash`]; one that has no identifier but its name
//!   is refused by that).
//! - a person's edit of the column its telemetry is matched on is stored trimmed, may not be
//!   blank, and is refused when another resource of the project has it
//!   ([`check_match_column`]). Only a change is looked up: an edit form sends the column back
//!   with every save.
//!
//! OneUptime's own (root) writes are left as they come, but for a missing name. Each refusal
//! is made once the caller has passed the permission checks, so only a caller who may make
//! the write learns what else exists.
//!
//! Node's answers also carried the code a program tells a value an archived resource holds by
//! (`name_taken_by_archived`, `value_taken_by_archived`) and the holder's id; this server's
//! answers carry `name_taken` and `value_taken` alone, for every table (#15074). The words
//! say when the holder is archived.

use crate::archivable_value_guard::same_text;
use crate::js;
use crate::owner_feeds::id_of;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    OnCreate, PgHookRegistry, PgRow, TakenBy, UpdateBy,
};
use rand::Rng;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// Palette OneUptime picks default `Service.serviceColor` from (`Utils/DistinctColor.ts`).
pub const SERVICE_DISTINCT_COLORS: &[&str] = &[
    "#6366f1", "#d97706", "#0d9488", "#ec4899", "#65a30d", "#0284c7", "#ef4444", "#a855f7",
    "#16a34a", "#d946ef",
];

/// Said after a refusal whose clash is with a resource no list shows (`ARCHIVED_RESOURCE_HINT`).
pub const ARCHIVED_RESOURCE_HINT: &str = "It is archived: unarchive it instead of adding it again.";

/// What a resource added without a name is named after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultName {
    /// Its identifier, without the spaces around it (`getNameFromIdentity`).
    Identity,
    /// "AWS ECS · us-east-1 · 123456789012": its platform, Region and account, or the parts of
    /// its key (`getCloudEnvironmentNameFromIdentity`).
    CloudEnvironment,
    /// "Pool 3f2a9c1e", as a pool Xen Orchestra reports without a name is called
    /// (`XcpNgTelemetryUtil.getDefaultPoolName`).
    XcpNgPool,
}

/// A resource matched to its telemetry by one identifier and named after it unless a person
/// names it (`DiscoveredResourceNaming`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Naming {
    /// The resource's table.
    pub table: &'static str,
    /// The column its telemetry is matched on.
    pub identity_column: &'static str,
    /// One resource, as a sentence names it: "host", "Kubernetes cluster".
    pub resource_name: &'static str,
    /// Its identifier, as a sentence names it: "host name", "cluster name".
    pub identity_name: &'static str,
    /// What it is named after when added without a name.
    pub default_name: DefaultName,
}

impl Naming {
    /// The name a resource added without one is given, from `data`; empty when there is
    /// nothing to name it after.
    pub fn default_name_of(&self, data: &PgRow) -> String {
        match self.default_name {
            DefaultName::Identity => read_text(data.get(self.identity_column)).to_string(),
            DefaultName::CloudEnvironment => cloud_environment_name(
                read_text(data.get("cloudPlatform")),
                read_text(data.get("cloudAccountId")),
                read_text(data.get("cloudRegion")),
                read_text(data.get("resourceIdentifier")),
            ),
            DefaultName::XcpNgPool => default_pool_name(
                data.get("poolIdentifier")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
        }
    }

    /// The refusal when another resource of the project has `identity`.
    pub fn identity_taken_message(&self, identity: &str) -> String {
        match self.default_name {
            DefaultName::CloudEnvironment => format!(
                "A cloud environment for this platform, account and region ({identity}) already exists."
            ),
            DefaultName::XcpNgPool => {
                format!("An XCP-ng pool with the pool UUID \"{identity}\" already exists.")
            }
            DefaultName::Identity => identifier_taken_message(
                self.resource_name,
                self.identity_name,
                identity,
            ),
        }
    }
}

/// Every resource a person may add ahead of its telemetry and leave unnamed, as each one's
/// Node service named it.
pub const NAMED_AFTER_IDENTITY: [Naming; 8] = [
    Naming {
        table: "CloudResource",
        identity_column: "resourceIdentifier",
        resource_name: "cloud environment",
        identity_name: "platform, account and region",
        default_name: DefaultName::CloudEnvironment,
    },
    Naming {
        table: "DockerHost",
        identity_column: "hostIdentifier",
        resource_name: "Docker host",
        identity_name: "host name",
        default_name: DefaultName::Identity,
    },
    Naming {
        table: "Host",
        identity_column: "hostIdentifier",
        resource_name: "host",
        identity_name: "host name",
        default_name: DefaultName::Identity,
    },
    Naming {
        table: "KubernetesCluster",
        identity_column: "clusterIdentifier",
        resource_name: "Kubernetes cluster",
        identity_name: "cluster name",
        default_name: DefaultName::Identity,
    },
    Naming {
        table: "PodmanHost",
        identity_column: "hostIdentifier",
        resource_name: "Podman host",
        identity_name: "host name",
        default_name: DefaultName::Identity,
    },
    Naming {
        table: "RumApplication",
        identity_column: "appIdentifier",
        resource_name: "RUM application",
        identity_name: "app name",
        default_name: DefaultName::Identity,
    },
    Naming {
        table: "ServerlessFunction",
        identity_column: "functionIdentifier",
        resource_name: "serverless function",
        identity_name: "function name",
        default_name: DefaultName::Identity,
    },
    Naming {
        table: "XcpNgPool",
        identity_column: "poolIdentifier",
        resource_name: "XCP-ng pool",
        identity_name: "pool UUID",
        default_name: DefaultName::XcpNgPool,
    },
];

/// What a resource's telemetry is matched on, as its Settings page edits it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchedOn {
    /// An identifier of its own, named so in a sentence ("host name"): `matchedOnIdentifier`.
    Identifier(&'static str),
    /// Its name: `matchedOnName`.
    Name,
}

/// The column a resource's telemetry is matched on, and the words its refusals use
/// (`MatchColumn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchColumn {
    /// The resource's table.
    pub table: &'static str,
    /// The column.
    pub column: &'static str,
    /// One resource, as a sentence names it.
    pub resource_name: &'static str,
    /// What the column is.
    pub matched_on: MatchedOn,
}

impl MatchColumn {
    /// The refusal of a blank value.
    pub fn blank_message(&self) -> String {
        match self.matched_on {
            MatchedOn::Identifier(identity_name) => format!(
                "Enter the {identity_name} this {}'s telemetry reports.",
                self.resource_name
            ),
            MatchedOn::Name => format!(
                "Enter the name this {}'s telemetry reports.",
                self.resource_name
            ),
        }
    }

    /// The refusal of one write that would give the value to more than one resource.
    pub fn shared_message(&self) -> String {
        match self.matched_on {
            MatchedOn::Identifier(identity_name) => format!(
                "Each {} needs a {identity_name} of its own.",
                self.resource_name
            ),
            MatchedOn::Name => format!("Each {} needs a name of its own.", self.resource_name),
        }
    }

    /// The refusal when another resource of the project has `value`.
    pub fn taken_message(&self, value: &str) -> String {
        match self.matched_on {
            MatchedOn::Identifier(identity_name) => {
                identifier_taken_message(self.resource_name, identity_name, value)
            }
            MatchedOn::Name => format!(
                "Another {} is already named \"{value}\".",
                self.resource_name
            ),
        }
    }
}

/// Every resource whose matched column its Settings page edits, as each one's Node service
/// held it.
pub const MATCH_COLUMNS: [MatchColumn; 13] = [
    MatchColumn {
        table: "CephCluster",
        column: "name",
        resource_name: "Ceph cluster",
        matched_on: MatchedOn::Name,
    },
    MatchColumn {
        table: "DockerHost",
        column: "hostIdentifier",
        resource_name: "Docker host",
        matched_on: MatchedOn::Identifier("host name"),
    },
    MatchColumn {
        table: "DockerSwarmCluster",
        column: "name",
        resource_name: "Docker Swarm cluster",
        matched_on: MatchedOn::Name,
    },
    MatchColumn {
        table: "Host",
        column: "hostIdentifier",
        resource_name: "host",
        matched_on: MatchedOn::Identifier("host name"),
    },
    MatchColumn {
        table: "IoTFleet",
        column: "name",
        resource_name: "IoT fleet",
        matched_on: MatchedOn::Name,
    },
    MatchColumn {
        table: "KubernetesCluster",
        column: "clusterIdentifier",
        resource_name: "Kubernetes cluster",
        matched_on: MatchedOn::Identifier("cluster name"),
    },
    MatchColumn {
        table: "OpenStackCloud",
        column: "name",
        resource_name: "OpenStack cloud",
        matched_on: MatchedOn::Name,
    },
    MatchColumn {
        table: "PodmanHost",
        column: "hostIdentifier",
        resource_name: "Podman host",
        matched_on: MatchedOn::Identifier("host name"),
    },
    MatchColumn {
        table: "ProxmoxCluster",
        column: "name",
        resource_name: "Proxmox cluster",
        matched_on: MatchedOn::Name,
    },
    MatchColumn {
        table: "Service",
        column: "name",
        resource_name: "service",
        matched_on: MatchedOn::Name,
    },
    MatchColumn {
        table: "StorageArray",
        column: "name",
        resource_name: "storage array",
        matched_on: MatchedOn::Name,
    },
    MatchColumn {
        table: "VMwareVCenter",
        column: "name",
        resource_name: "vCenter",
        matched_on: MatchedOn::Name,
    },
    MatchColumn {
        table: "XcpNgPool",
        column: "poolIdentifier",
        resource_name: "XCP-ng pool",
        matched_on: MatchedOn::Identifier("pool UUID"),
    },
];

/// "A host with the host name "web-01" already exists." (`getIdentityTakenMessage`).
fn identifier_taken_message(resource_name: &str, identity_name: &str, identity: &str) -> String {
    format!("A {resource_name} with the {identity_name} \"{identity}\" already exists.")
}

/// The refusal when another resource already has the name, with what to do about it
/// (`getDiscoveredResourceNameTakenMessage`).
pub fn name_taken_message(resource_name: &str, name: &str, is_archived: bool) -> String {
    if is_archived {
        format!(
            "An archived {resource_name} is already named \"{name}\". Unarchive it, or give this one a different display name."
        )
    } else {
        format!(
            "Another {resource_name} is already named \"{name}\". Give this one a different display name."
        )
    }
}

/// A text value without the spaces around it; empty for anything else (`readText`).
fn read_text(value: Option<&Value>) -> &str {
    match value {
        Some(Value::String(text)) => js::trim(text),
        _ => "",
    }
}

/// A pool's identity as OneUptime keys it: XAPI UUIDs are lower-case hex, so a value is
/// trimmed and lower-cased before it is compared or stored (`normalizePoolIdentifier`).
pub fn normalize_pool_identifier(value: &str) -> String {
    js::trim(value).to_lowercase()
}

/// "Pool 3f2a9c1e": the first block of the pool's UUID, at most eight characters
/// (`getDefaultPoolName` with no pool name, `getShortIdentifier`).
pub fn default_pool_name(pool_identifier: &str) -> String {
    let normalized = normalize_pool_identifier(pool_identifier);
    let first_block = normalized
        .split('-')
        .next()
        .filter(|block| !block.is_empty())
        .unwrap_or(&normalized);
    let short: String = first_block.chars().take(8).collect();
    format!("Pool {short}")
}

/// What a managed platform is called on a page (`getManagedCloudPlatformLabel`): an unknown one
/// by its value, so nothing renders blank.
pub fn cloud_platform_label(platform: &str) -> &str {
    match platform {
        "aws_ecs" => "AWS ECS",
        "aws_elastic_beanstalk" => "AWS Elastic Beanstalk",
        "aws_app_runner" => "AWS App Runner",
        "gcp_cloud_run" => "GCP Cloud Run",
        "gcp_app_engine" => "GCP App Engine",
        "azure_container_apps" => "Azure Container Apps",
        "azure_container_instances" => "Azure Container Instances",
        "azure_app_service" => "Azure App Service",
        other => other,
    }
}

/// "AWS ECS · us-east-1 · 123456789012" (`buildCloudEnvironmentName`).
fn environment_name(platform: &str, account_id: &str, region: &str) -> String {
    let mut parts = vec![cloud_platform_label(platform)];
    let region = js::trim(region);
    let account_id = js::trim(account_id);
    if !region.is_empty() {
        parts.push(region);
    }
    if !account_id.is_empty() {
        parts.push(account_id);
    }
    parts.join(" · ")
}

/// The name of a cloud environment created without one (`getCloudEnvironmentNameFromIdentity`):
/// from its platform, account and Region; when only its key ("aws_ecs|123456789012|us-east-1")
/// was given, from the parts of the key; the key itself when that has no platform; empty when
/// there is nothing to name it after. Every value is already trimmed.
pub fn cloud_environment_name(platform: &str, account_id: &str, region: &str, key: &str) -> String {
    if !platform.is_empty() {
        return environment_name(platform, account_id, region);
    }
    // `parseCloudEnvironmentKey`: three parts, the first of them not empty.
    let parts: Vec<&str> = key.split('|').collect();
    if let [key_platform, key_account, key_region] = parts.as_slice() {
        if !key_platform.is_empty() && !js::trim(key_platform).is_empty() {
            return environment_name(js::trim(key_platform), key_account, key_region);
        }
    }
    key.to_string()
}

/// From a create's `onBeforeCreate`, before the required-field check (`fillName`): a missing
/// or blank name becomes the resource's default name (any caller), and a person's identifier
/// and name lose the spaces around them. Nothing to name it after leaves the name as it came,
/// and the required-field check refuses the create as before.
pub fn fill_name(create_by: &mut CreateBy, naming: &Naming) {
    let is_person = !create_by.props.is_root;
    let values = &mut create_by.data;
    if is_person {
        if let Some(Value::String(identity)) = values.get(naming.identity_column) {
            let trimmed = js::trim(identity).to_string();
            values.insert(naming.identity_column.to_string(), Value::String(trimmed));
        }
    }
    let sent_name = read_text(values.get("name")).to_string();
    if !sent_name.is_empty() {
        if is_person {
            values.insert("name".to_string(), Value::String(sent_name));
        }
        return;
    }
    let default_name = naming.default_name_of(values);
    if !default_name.is_empty() {
        values.insert("name".to_string(), Value::String(default_name));
    }
}

/// The select of a clash's lookup.
fn holder_select() -> Map<String, Value> {
    Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("isArchived".to_string(), Value::Bool(true)),
    ])
}

/// The resource of `project_id` whose `column` holds `value`, spaces around it and case aside,
/// archived ones included, one in service before an archived one; none but `except`.
async fn find_holder(
    ctx: HookContext<'_>,
    project_id: &str,
    column: &str,
    value: &str,
    except: Option<&str>,
) -> Result<Option<PgRow>, DbError> {
    let mut query = Map::from_iter([
        ("projectId".to_string(), Value::from(project_id)),
        (column.to_string(), same_text(value)),
    ]);
    if let Some(id) = except {
        query.insert("_id".to_string(), json!({"_type": "NotEqual", "value": id}));
    }
    let sort = Map::from_iter([("isArchived".to_string(), json!("ASC"))]);
    let found = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&holder_select()),
            Some(&sort),
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows.into_iter().next())
}

fn is_archived(row: &PgRow) -> bool {
    row.get("isArchived") == Some(&Value::Bool(true))
}

/// `NameTakenBy.getHolder`: the resource that holds a value - archived or not - named where
/// the caller may read it.
async fn taken_by(ctx: HookContext<'_>, holder: &PgRow, props: &InteractionProps) -> TakenBy {
    let id = holder.get("_id").and_then(relation_id::read);
    ctx.service
        .taken_by(ctx.table, id.as_deref(), is_archived(holder), props)
        .await
}

/// `message`, with what to do when the resource that holds the value is archived.
fn with_archived_hint(message: String, archived: bool) -> String {
    if archived {
        format!("{message} {ARCHIVED_RESOURCE_HINT}")
    } else {
        message
    }
}

/// The project a new resource is of.
fn project_of(create_by: &CreateBy) -> Option<String> {
    Some(id_of(&create_by.data, "projectId"))
        .filter(|id| !id.is_empty())
        .or_else(|| {
            create_by
                .props
                .tenant_id
                .clone()
                .filter(|id| !id.is_empty())
        })
}

/// From a create's `onBeforeCreateUniqueCheck` (`refuseClash`): a person's clash with a
/// resource of the project is refused in plain words, the identifier first, then the name.
pub async fn refuse_clash(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    naming: &Naming,
) -> Result<(), DbError> {
    if create_by.props.is_root {
        return Ok(());
    }
    let values = &create_by.data;
    let Some(project_id) = project_of(create_by) else {
        return Ok(());
    };
    let identity = read_text(values.get(naming.identity_column));
    if !identity.is_empty() {
        if let Some(holder) =
            find_holder(ctx, &project_id, naming.identity_column, identity, None).await?
        {
            let archived = is_archived(&holder);
            return Err(DbError::ValueTaken {
                message: with_archived_hint(naming.identity_taken_message(identity), archived),
                key_columns: vec!["projectId".to_string(), naming.identity_column.to_string()],
                constraint: None,
                field: Some(naming.identity_column.to_string()),
                taken_by: Some(Box::new(taken_by(ctx, &holder, &create_by.props).await)),
            });
        }
    }
    let name = read_text(values.get("name"));
    if !name.is_empty() {
        if let Some(holder) = find_holder(ctx, &project_id, "name", name, None).await? {
            return Err(DbError::NameTaken {
                message: name_taken_message(naming.resource_name, name, is_archived(&holder)),
                key_columns: vec!["projectId".to_string(), "name".to_string()],
                constraint: None,
                taken_by: Some(Box::new(taken_by(ctx, &holder, &create_by.props).await)),
            });
        }
    }
    Ok(())
}

/// The same text as `findWithSameText` compares it: case and spaces aside (`isSameText`).
fn is_same_text(stored: Option<&Value>, value: &str) -> bool {
    match stored {
        Some(Value::String(stored)) => {
            js::trim(stored).to_lowercase() == js::trim(value).to_lowercase()
        }
        _ => false,
    }
}

/// Whether `value` is what is stored, to the letter. In another case it may be what PostgreSQL
/// holds for another resource's: some letters, as the `İ`, it lower-cases in another way than
/// [`is_same_text`].
fn is_stored_so(stored: Option<&Value>, value: &str) -> bool {
    stored.and_then(Value::as_str) == Some(value)
}

/// The refusal of a `value` that `holder` has.
async fn refusal_of_taken(
    ctx: HookContext<'_>,
    match_column: &MatchColumn,
    value: &str,
    holder: &PgRow,
    props: &InteractionProps,
) -> DbError {
    let column = match_column.column;
    let message = with_archived_hint(match_column.taken_message(value), is_archived(holder));
    let key_columns = vec!["projectId".to_string(), column.to_string()];
    let holder = taken_by(ctx, holder, props).await;
    // A name, with its code; an identifier with the code of any other taken value.
    if column == "name" {
        return DbError::NameTaken {
            message,
            key_columns,
            constraint: None,
            taken_by: Some(Box::new(holder)),
        };
    }
    DbError::ValueTaken {
        message,
        key_columns,
        constraint: None,
        field: Some(column.to_string()),
        taken_by: Some(Box::new(holder)),
    }
}

/// From a create's `onBeforeCreateUniqueCheck`, of a resource that [`refuse_clash`] does not hold:
/// a person's is refused when another resource of the project has what its telemetry is matched
/// on, as [`check_match_column`] refuses an edit.
async fn refuse_taken_match(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    match_column: &MatchColumn,
) -> Result<(), DbError> {
    let value = read_text(create_by.data.get(match_column.column));
    let Some(project_id) = project_of(create_by) else {
        return Ok(());
    };
    if create_by.props.is_root || value.is_empty() {
        return Ok(());
    }
    match find_holder(ctx, &project_id, match_column.column, value, None).await? {
        Some(holder) => {
            Err(refusal_of_taken(ctx, match_column, value, &holder, &create_by.props).await)
        }
        None => Ok(()),
    }
}

/// From an update's `onBeforeUpdateUniqueCheck` (`checkMatchColumn`): a person's write of the
/// column telemetry is matched on loses the spaces around it, may not be blank, and is refused
/// when it would give another resource's value to the resource being saved. Nothing is looked
/// up unless the value changes.
pub async fn check_match_column(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    match_column: &MatchColumn,
) -> Result<(), DbError> {
    if update_by.props.is_root {
        return Ok(());
    }
    let column = match_column.column;
    let Some(Value::String(sent)) = update_by.data.get(column) else {
        return Ok(());
    };
    let value = js::trim(sent).to_string();
    if value.is_empty() {
        return Err(DbError::BadData(match_column.blank_message()));
    }
    update_by
        .data
        .insert(column.to_string(), Value::String(value.clone()));
    // Every row this write reaches, with the write held to them: whether it is refused turns
    // on whether any of them changes.
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("projectId".to_string(), Value::Bool(true)),
        (column.to_string(), Value::Bool(true)),
    ]);
    let targets = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let changing = targets
        .iter()
        .filter(|row| !is_stored_so(row.get(column), &value))
        .count();
    if changing == 0 {
        return Ok(());
    }
    if targets.len() > 1 {
        return Err(DbError::BadData(match_column.shared_message()));
    }
    let Some(target) = targets.first() else {
        return Ok(());
    };
    let project_id = id_of(target, "projectId");
    let target_id = id_of(target, "_id");
    if project_id.is_empty() || target_id.is_empty() {
        return Ok(());
    }
    match find_holder(ctx, &project_id, column, &value, Some(&target_id)).await? {
        Some(holder) => {
            Err(refusal_of_taken(ctx, match_column, &value, &holder, &update_by.props).await)
        }
        None => Ok(()),
    }
}

/// The tables these hooks are registered on.
pub fn discovered_name_tables() -> Vec<&'static str> {
    let mut tables: Vec<&'static str> = NAMED_AFTER_IDENTITY
        .iter()
        .map(|naming| naming.table)
        .chain(MATCH_COLUMNS.iter().map(|column| column.table))
        .collect();
    tables.sort_unstable();
    tables.dedup();
    tables
}

/// Registers the hooks of every table of [`NAMED_AFTER_IDENTITY`] and [`MATCH_COLUMNS`],
/// beside its own hooks.
pub fn register_discovered_name_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    for table in discovered_name_tables() {
        let naming = NAMED_AFTER_IDENTITY
            .iter()
            .find(|naming| naming.table == table)
            .copied();
        let match_column = MATCH_COLUMNS
            .iter()
            .find(|column| column.table == table)
            .copied();
        registry.register_additional(
            table,
            Arc::new(DiscoveredNameHooks {
                naming,
                match_column,
            }),
        )?;
    }
    registry.register_additional("Service", Arc::new(ServiceHooks))?;
    Ok(())
}

/// Checks whether `telemetry_service_name` is already held by another `Service` row in
/// `project_id` — either via `telemetryServiceName` directly or as a legacy row whose
/// `telemetryServiceName` is `NULL` and whose `name` matches (`ServiceService.assertTelemetryServiceNameAvailable`).
async fn assert_telemetry_service_name_available(
    ctx: HookContext<'_>,
    project_id: &str,
    telemetry_service_name: &str,
    exclude_id: Option<&str>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let direct_match = find_holder(
        ctx,
        project_id,
        "telemetryServiceName",
        telemetry_service_name,
        exclude_id,
    )
    .await?;

    let clash = if let Some(holder) = direct_match {
        Some(holder)
    } else {
        let mut legacy_query = Map::from_iter([
            ("projectId".to_string(), Value::from(project_id)),
            (
                "telemetryServiceName".to_string(),
                json!({ "_type": "IsNull" }),
            ),
            ("name".to_string(), same_text(telemetry_service_name)),
        ]);
        if let Some(id) = exclude_id {
            legacy_query.insert(
                "_id".to_string(),
                json!({ "_type": "NotEqual", "value": id }),
            );
        }
        let sort = Map::from_iter([("isArchived".to_string(), json!("ASC"))]);
        ctx.service
            .find_by(
                ctx.table,
                legacy_query,
                Some(&holder_select()),
                Some(&sort),
                0,
                1,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next()
    };

    let Some(holder) = clash else {
        return Ok(());
    };

    let archived = is_archived(&holder);
    let message = with_archived_hint(
        format!("A service with the service name \"{telemetry_service_name}\" already exists."),
        archived,
    );
    Err(DbError::ValueTaken {
        message,
        key_columns: vec!["projectId".to_string(), "telemetryServiceName".to_string()],
        constraint: None,
        field: Some("telemetryServiceName".to_string()),
        taken_by: Some(Box::new(taken_by(ctx, &holder, props).await)),
    })
}

fn pick_random_distinct_color() -> &'static str {
    let idx = rand::thread_rng().gen_range(0..SERVICE_DISTINCT_COLORS.len());
    SERVICE_DISTINCT_COLORS[idx]
}

/// `Service`-specific hooks matching Node's `ServiceService` (`#11677`):
/// - Blank `name` falls back to `telemetryServiceName` on non-root create.
/// - Defaults `serviceColor` from [`SERVICE_DISTINCT_COLORS`] when omitted.
/// - Enforces `telemetryServiceName` uniqueness on non-root create & update (including legacy rows
///   whose `telemetryServiceName` is `NULL`, and a new one's `name` when it is made without one).
/// - Preserves legacy `name` into `telemetryServiceName` when renaming a single legacy service
///   without explicitly setting a new `telemetryServiceName`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ServiceHooks;

#[async_trait]
impl ModelHooks for ServiceHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.is_root {
            if let Some(Value::String(raw_tel)) = create_by.data.get("telemetryServiceName") {
                let trimmed = js::trim(raw_tel).to_string();
                if trimmed.is_empty() {
                    create_by.data.remove("telemetryServiceName");
                } else {
                    create_by
                        .data
                        .insert("telemetryServiceName".to_string(), Value::String(trimmed));
                }
            }
            if let Some(Value::String(raw_name)) = create_by.data.get("name") {
                let trimmed = js::trim(raw_name).to_string();
                create_by
                    .data
                    .insert("name".to_string(), Value::String(trimmed));
            }
            let name_blank = read_text(create_by.data.get("name")).is_empty();
            let tel_name = read_text(create_by.data.get("telemetryServiceName")).to_string();
            if name_blank && !tel_name.is_empty() {
                create_by
                    .data
                    .insert("name".to_string(), Value::String(tel_name));
            }
        }

        let missing_color = match create_by.data.get("serviceColor") {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => js::trim(s).is_empty(),
            _ => false,
        };
        if missing_color {
            create_by.data.insert(
                "serviceColor".to_string(),
                Value::String(pick_random_distinct_color().to_string()),
            );
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_create_unique_check(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        if create_by.props.is_root {
            return Ok(());
        }
        // Without a service name of its own its telemetry is what comes under its name.
        let found_by = ["telemetryServiceName", "name"]
            .map(|column| read_text(create_by.data.get(column)))
            .into_iter()
            .find(|name| !name.is_empty());
        let (Some(found_by), Some(project_id)) = (found_by, project_of(create_by)) else {
            return Ok(());
        };
        assert_telemetry_service_name_available(ctx, &project_id, found_by, None, &create_by.props)
            .await
    }

    async fn on_before_update_unique_check(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.props.is_root {
            return Ok(());
        }
        let has_tel_write = update_by.data.contains_key("telemetryServiceName");
        if let Some(Value::String(raw)) = update_by.data.get("telemetryServiceName") {
            let trimmed = js::trim(raw).to_string();
            if trimmed.is_empty() {
                update_by
                    .data
                    .insert("telemetryServiceName".to_string(), Value::Null);
            } else {
                update_by
                    .data
                    .insert("telemetryServiceName".to_string(), Value::String(trimmed));
            }
        }
        let new_name = update_by
            .data
            .get("name")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        if new_name.is_none() && !has_tel_write {
            return Ok(());
        }

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
            ("telemetryServiceName".to_string(), Value::Bool(true)),
        ]);
        let targets = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;

        // Rename safety (#11677): preserve original name into telemetryServiceName for legacy
        // services whose telemetryServiceName is unset.
        if let Some(ref next_name) = new_name {
            if !js::trim(next_name).is_empty() && targets.len() == 1 {
                let target = &targets[0];
                let existing_name = read_text(target.get("name")).to_string();
                let existing_tel = read_text(target.get("telemetryServiceName"));
                let written_tel = read_text(update_by.data.get("telemetryServiceName"));
                if !existing_name.is_empty()
                    && existing_tel.is_empty()
                    && written_tel.is_empty()
                    && !is_same_text(Some(&Value::String(existing_name.clone())), next_name)
                {
                    update_by.data.insert(
                        "telemetryServiceName".to_string(),
                        Value::String(existing_name),
                    );
                }
            }
        }

        let effective_tel = read_text(update_by.data.get("telemetryServiceName")).to_string();
        if !effective_tel.is_empty() {
            let changing = targets
                .iter()
                .filter(|row| !is_stored_so(row.get("telemetryServiceName"), &effective_tel))
                .count();
            if changing > 0 {
                if targets.len() > 1 {
                    return Err(DbError::BadData(
                        "Each service needs a service name of its own.".to_string(),
                    ));
                }
                if let Some(target) = targets.first() {
                    let project_id = id_of(target, "projectId");
                    let target_id = id_of(target, "_id");
                    if !project_id.is_empty() && !target_id.is_empty() {
                        assert_telemetry_service_name_available(
                            ctx,
                            &project_id,
                            &effective_tel,
                            Some(&target_id),
                            &update_by.props,
                        )
                        .await?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// The hooks of one table: how it is named on create, and its matched column on update.
#[derive(Debug, Clone, Copy)]
pub struct DiscoveredNameHooks {
    naming: Option<Naming>,
    match_column: Option<MatchColumn>,
}

/// A pool's identifier as written, normalized: every caller's, OneUptime's too.
fn normalize_pool_identifier_of(data: &mut PgRow) {
    if let Some(Value::String(identifier)) = data.get("poolIdentifier") {
        let normalized = normalize_pool_identifier(identifier);
        data.insert("poolIdentifier".to_string(), Value::String(normalized));
    }
}

#[async_trait]
impl ModelHooks for DiscoveredNameHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let mut create_by = create_by;
        if let Some(naming) = &self.naming {
            if naming.default_name == DefaultName::XcpNgPool {
                normalize_pool_identifier_of(&mut create_by.data);
            }
            fill_name(&mut create_by, naming);
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_create_unique_check(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        match (&self.naming, &self.match_column) {
            (Some(naming), _) => refuse_clash(ctx, create_by, naming).await,
            (None, Some(match_column)) => refuse_taken_match(ctx, create_by, match_column).await,
            (None, None) => Ok(()),
        }
    }

    async fn on_before_update_unique_check(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let Some(match_column) = &self.match_column else {
            return Ok(());
        };
        if match_column.table == "XcpNgPool" {
            normalize_pool_identifier_of(&mut update_by.data);
        }
        check_match_column(ctx, update_by, match_column).await
    }

    /// The matched column is held unique here, in these words, and only when it changes
    /// (`getUniqueColumnsCheckedOnUpdate`, #15149).
    fn unique_columns_checked_on_update(&self) -> Vec<&'static str> {
        self.match_column
            .map(|match_column| vec![match_column.column])
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    fn naming(table: &str) -> Naming {
        NAMED_AFTER_IDENTITY
            .iter()
            .find(|naming| naming.table == table)
            .copied()
            .unwrap_or(NAMED_AFTER_IDENTITY[0])
    }

    fn create_by(data: Value, is_root: bool) -> CreateBy {
        let props = if is_root {
            InteractionProps::root()
        } else {
            InteractionProps::for_user("a0000000-0000-4000-8000-000000000002", None::<&str>)
        };
        CreateBy::new(row(data), props)
    }

    #[test]
    fn every_table_is_in_the_schema() {
        for table in discovered_name_tables() {
            assert!(ou_db_pg::find_table(table).is_some(), "{table}");
        }
        for naming in NAMED_AFTER_IDENTITY {
            let table = ou_db_pg::find_table(naming.table);
            assert!(
                table.is_some_and(|table| table
                    .columns()
                    .iter()
                    .any(|column| column.name == naming.identity_column)),
                "{}.{}",
                naming.table,
                naming.identity_column
            );
        }
        for column in MATCH_COLUMNS {
            let table = ou_db_pg::find_table(column.table);
            assert!(
                table.is_some_and(|table| table
                    .columns()
                    .iter()
                    .any(|found| found.name == column.column)),
                "{}.{}",
                column.table,
                column.column
            );
        }
    }

    #[test]
    fn a_resource_added_without_a_name_is_named_after_its_identifier() {
        let mut person = create_by(json!({"hostIdentifier": "  web-01 ", "name": "  "}), false);
        fill_name(&mut person, &naming("Host"));
        assert_eq!(person.data.get("hostIdentifier"), Some(&json!("web-01")));
        assert_eq!(person.data.get("name"), Some(&json!("web-01")));

        // A person's name is trimmed and kept.
        let mut named = create_by(json!({"hostIdentifier": "web-01", "name": " Web "}), false);
        fill_name(&mut named, &naming("Host"));
        assert_eq!(named.data.get("name"), Some(&json!("Web")));

        // OneUptime's own values are left as sent, but for a missing name.
        let mut root = create_by(json!({"hostIdentifier": " web-02 ", "name": " Web "}), true);
        fill_name(&mut root, &naming("Host"));
        assert_eq!(root.data.get("hostIdentifier"), Some(&json!(" web-02 ")));
        assert_eq!(root.data.get("name"), Some(&json!(" Web ")));
        let mut unnamed_root = create_by(json!({"hostIdentifier": " web-02 "}), true);
        fill_name(&mut unnamed_root, &naming("Host"));
        assert_eq!(unnamed_root.data.get("name"), Some(&json!("web-02")));

        // Nothing to name it after: the name is left out, for the required check to refuse.
        let mut nothing = create_by(json!({"hostIdentifier": "  "}), false);
        fill_name(&mut nothing, &naming("Host"));
        assert_eq!(nothing.data.get("name"), None);
    }

    #[test]
    fn a_cloud_environment_is_named_after_its_platform_region_and_account() {
        assert_eq!(
            cloud_environment_name("aws_ecs", "123456789012", "us-east-1", ""),
            "AWS ECS · us-east-1 · 123456789012"
        );
        assert_eq!(
            cloud_environment_name("", "", "", "gcp_cloud_run|my-project|europe-west1"),
            "GCP Cloud Run · europe-west1 · my-project"
        );
        assert_eq!(cloud_environment_name("", "", "", "nomad||"), "nomad");
        assert_eq!(
            cloud_environment_name("", "", "", "just-a-key"),
            "just-a-key"
        );
        assert_eq!(cloud_environment_name("", "", "", "|1|2"), "|1|2");
        assert_eq!(cloud_environment_name("", "", "", ""), "");

        let mut environment = create_by(
            json!({"cloudPlatform": "azure_app_service", "cloudRegion": "westeurope", "resourceIdentifier": "azure_app_service||westeurope"}),
            false,
        );
        fill_name(&mut environment, &naming("CloudResource"));
        assert_eq!(
            environment.data.get("name"),
            Some(&json!("Azure App Service · westeurope"))
        );
    }

    #[test]
    fn a_pool_is_named_after_the_start_of_its_uuid() {
        assert_eq!(
            default_pool_name(" 3F2A9C1E-0000-4000-8000-000000000000 "),
            "Pool 3f2a9c1e"
        );
        assert_eq!(default_pool_name("abcdefghijk"), "Pool abcdefgh");
        assert_eq!(default_pool_name(""), "Pool ");
        assert_eq!(normalize_pool_identifier(" 3F2A9C1E-AA "), "3f2a9c1e-aa");
    }

    #[test]
    fn refusals_are_worded_as_node_worded_them() {
        assert_eq!(
            naming("Host").identity_taken_message("web-01"),
            "A host with the host name \"web-01\" already exists."
        );
        assert_eq!(
            naming("XcpNgPool").identity_taken_message("3f2a"),
            "An XCP-ng pool with the pool UUID \"3f2a\" already exists."
        );
        assert_eq!(
            naming("CloudResource").identity_taken_message("aws_ecs|1|us-east-1"),
            "A cloud environment for this platform, account and region (aws_ecs|1|us-east-1) already exists."
        );
        assert_eq!(
            name_taken_message("Kubernetes cluster", "prod", true),
            "An archived Kubernetes cluster is already named \"prod\". Unarchive it, or give this one a different display name."
        );
        let host = MATCH_COLUMNS[3];
        assert_eq!(host.table, "Host");
        assert_eq!(
            host.blank_message(),
            "Enter the host name this host's telemetry reports."
        );
        assert_eq!(
            host.shared_message(),
            "Each host needs a host name of its own."
        );
        let service = MATCH_COLUMNS[9];
        assert_eq!(service.table, "Service");
        assert_eq!(
            service.blank_message(),
            "Enter the name this service's telemetry reports."
        );
        assert_eq!(
            service.taken_message("checkout"),
            "Another service is already named \"checkout\"."
        );
        assert_eq!(
            with_archived_hint(service.taken_message("checkout"), true),
            "Another service is already named \"checkout\". It is archived: unarchive it instead of adding it again."
        );
        // An update of a pool's UUID was refused in the words of matchedOnIdentifier.
        assert_eq!(
            MATCH_COLUMNS[12].taken_message("3f2a"),
            "A XCP-ng pool with the pool UUID \"3f2a\" already exists."
        );
    }

    #[test]
    fn only_text_is_the_same_text() {
        assert!(is_same_text(Some(&json!(" Web-01 ")), "web-01"));
        assert!(!is_same_text(Some(&json!("web-02")), "web-01"));
        assert!(!is_same_text(None, "web-01"));
        assert!(!is_same_text(Some(&json!(1)), "1"));
    }
}
