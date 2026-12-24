//! One connection per tenant in a project (Node's `assertTenantNotConnected`): two would each
//! read it on their own schedule, import every device twice, and use up the requests its
//! service allows twice as fast.

use super::device::Provider;
use super::settings::tenant_of;
use ou_db_pg::{relation_id, CreateBy, DbError, HookContext, InteractionProps};
use serde_json::{json, Map, Value};

/// The clouds an Intune tenant can be in, the worldwide one first: a connection that names none
/// of them reads that one.
const INTUNE_CLOUDS: [&str; 4] = ["public", "gcc", "usgov", "dod"];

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

/// Refuses a connection of a tenant its project has a connection of already, and names that one.
pub(crate) async fn assert_tenant_not_connected(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    provider: &str,
    config: &Value,
) -> Result<(), DbError> {
    let provider = Provider::read(provider);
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
    let what = match provider {
        Provider::Esper => "This Esper tenant",
        Provider::Intune => "This Intune tenant",
        Provider::WorkspaceOne => "This Workspace ONE server",
        Provider::Soti => "This MobiControl server",
    };
    let name = taken.get("name").and_then(Value::as_str).unwrap_or("");
    Err(DbError::BadData(format!(
        "{what} is connected already, as \"{name}\". Edit that connection instead."
    )))
}
