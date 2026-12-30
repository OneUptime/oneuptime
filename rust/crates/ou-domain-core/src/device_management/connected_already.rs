//! One connection per tenant in a project (Node's `assertTenantNotConnected`): two would each
//! read it on their own schedule, import every device twice, and use up the requests its
//! service allows twice as fast. And one tenant per connection: its devices are that tenant's.

use super::device::Provider;
use super::settings::{tenant_of, INTUNE_CLOUDS};
use crate::cloud_connections::connection_settings::connected_already;
use ou_db_pg::{CreateBy, DbError, HookContext};
use serde_json::Value;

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
    let Some(wanted) = address(provider, Some(config)) else {
        return Ok(());
    };
    let same = |stored: Option<&Value>| address(provider, stored).as_ref() == Some(&wanted);
    let Some(name) = connected_already(ctx, create_by, provider.as_str(), same).await? else {
        return Ok(());
    };
    let what = what_is_read(provider);
    Err(DbError::BadData(format!(
        "This {what} is connected already, as \"{name}\". Edit that connection instead."
    )))
}
