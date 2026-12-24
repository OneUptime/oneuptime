//! One connection per tenant in a project (Node's `assertTenantNotConnected`): two would each
//! read it on their own schedule, import every device twice, and use up the requests its
//! service allows twice as fast. And one tenant per connection: its devices are that tenant's.

use super::device::Provider;
use super::settings::{tenant_of, INTUNE_CLOUDS};
use ou_db_pg::{relation_id, CreateBy, DbError, HookContext, InteractionProps};
use serde_json::{json, Map, Value};

/// The most of a project's connections looked at.
const MAX_CONNECTIONS: u32 = 10_000;

/// What tells the tenant a connection reads from others, however it is written
/// (`getDeviceManagementConnectionAddress`): its tenant or server, and the cloud an Intune
/// tenant is in. None for settings that name no tenant.
fn address(provider: Provider, config: Option<&Value>) -> Option<(String, &str)> {
    let tenant = tenant_of(provider.as_str(), config);
    let cloud = config
        .and_then(|config| config.get("cloud"))
        .and_then(Value::as_str)
        .filter(|cloud| provider == Provider::Intune && INTUNE_CLOUDS.contains(cloud))
        .unwrap_or(INTUNE_CLOUDS[0]);
    (!tenant.is_empty()).then_some((tenant, cloud))
}

/// What a connection reads, as a sentence names it.
fn what_is_read(provider: Provider) -> &'static str {
    match provider {
        Provider::Esper => "Esper tenant",
        Provider::Intune => "Intune tenant",
        Provider::WorkspaceOne => "Workspace ONE server",
        Provider::Soti => "MobiControl server",
    }
}

/// Refuses new settings of a saved connection that name another tenant than the `stored` ones,
/// when those name one.
pub(super) fn assert_same_tenant(
    provider: Provider,
    stored: &Value,
    changed: &Value,
) -> Result<(), String> {
    let was = address(provider, Some(stored));
    if was.is_none() || was == address(provider, Some(changed)) {
        return Ok(());
    }
    let in_one_cloud = if provider == Provider::Intune {
        ", in one cloud"
    } else {
        ""
    };
    Err(format!(
        "A connection reads one {}{in_one_cloud}. To read another one, connect it as well.",
        what_is_read(provider)
    ))
}

/// Refuses a connection of a tenant its project has a connection of already, and names that one.
pub(crate) async fn assert_tenant_not_connected(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    provider: Provider,
    config: &Value,
) -> Result<(), DbError> {
    let project = create_by.data.get("projectId").and_then(relation_id::read);
    let project = project.or_else(|| create_by.props.normalized_tenant_id());
    let (Some(project), Some(wanted)) = (project, address(provider, Some(config))) else {
        return Ok(());
    };
    let select = ["_id", "name", "config"].map(|column| (column.to_string(), json!(true)));
    let query = Map::from_iter([
        ("projectId".to_string(), json!(project)),
        ("provider".to_string(), json!(provider.as_str())),
    ]);
    let connected = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&Map::from_iter(select)),
            None,
            0,
            MAX_CONNECTIONS,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let taken = connected
        .rows
        .iter()
        .find(|row| address(provider, row.get("config")).as_ref() == Some(&wanted));
    let Some(taken) = taken else {
        return Ok(());
    };
    let what = what_is_read(provider);
    let name = taken.get("name").and_then(Value::as_str).unwrap_or("");
    Err(DbError::BadData(format!(
        "This {what} is connected already, as \"{name}\". Edit that connection instead."
    )))
}
