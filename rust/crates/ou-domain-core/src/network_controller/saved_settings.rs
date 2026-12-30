//! What is saved of a connection to Cisco Meraki (Node's `validateNetworkControllerConfig` and
//! `NetworkControllerConnectionService`): its settings and its API key, read just as its test and
//! its reads take them, and an organization once in a project.

use super::meraki::{meraki_text, read_api_key, read_organization_id};
use super::runner::DEFAULT_READ_INTERVAL;
use crate::cloud_connections::connection_settings::{
    connected_already, is_set, read_interval, refuse_unknown,
};
use crate::live_clients::meraki_region_spec;
use ou_db_pg::{CreateBy, DbError, HookContext};
use serde_json::{json, Map, Value};

const SETTINGS: [&str; 4] = [
    "region",
    "organizationId",
    "organizationName",
    "readIntervalInMinutes",
];
const CONNECTION: &str = "a Meraki connection";

fn read_region(given: Option<&Value>) -> Result<&'static str, String> {
    let Some(given) = given.filter(is_set) else {
        return Ok("global");
    };
    let region = given.as_str().and_then(meraki_region_spec);
    region.map(|region| region.key).ok_or_else(|| {
        "Region must be one of Meraki's dashboards: global, canada, china, india or us-fedramp."
            .to_string()
    })
}

fn read_organization(given: Option<&Value>) -> Result<String, String> {
    let id = read_organization_id(given);
    if !id.is_empty() {
        return Ok(id);
    }
    Err(match given.filter(is_set) {
        None => "Pick the Meraki organization to read. Test the API key to see the organizations it can read.",
        Some(Value::String(_) | Value::Number(_)) => "The Meraki organization ID is not one Meraki gives: it is letters and digits, like 123456.",
        Some(_) => "The Meraki organization ID must be text.",
    }
    .to_string())
}

/// Settings as they are stored.
fn read_config(given: &Map<String, Value>) -> Result<Value, String> {
    let region = read_region(given.get("region"))?;
    let interval = given.get("readIntervalInMinutes");
    let interval = read_interval(interval, DEFAULT_READ_INTERVAL)
        .map_err(|offered| format!("Read every must be one of {offered} minutes."))?;
    Ok(json!({
        "region": region,
        "organizationId": read_organization(given.get("organizationId"))?,
        "organizationName": meraki_text(given.get("organizationName"), 100),
        "readIntervalInMinutes": interval,
    }))
}

/// The settings of a new connection as they are stored, or what is wrong with them.
pub(crate) fn new_config(given: &Map<String, Value>) -> Result<Value, String> {
    refuse_unknown("Settings", given, &SETTINGS, CONNECTION)?;
    read_config(given)
}

/// The settings of a saved connection, with those `given` in place of the `stored` ones. It
/// goes on reading its organization.
pub(crate) fn changed_config(
    stored: &Map<String, Value>,
    given: &Map<String, Value>,
) -> Result<Value, String> {
    refuse_unknown("Settings", given, &SETTINGS, CONNECTION)?;
    let mut merged = stored.clone();
    merged.extend(given.clone());
    let changed = read_config(&merged)?;
    let organization = read_organization_id(stored.get("organizationId"));
    if !organization.is_empty() && changed["organizationId"] != organization {
        return Err(
            "A connection reads one Meraki organization. To read another one, connect it as well."
                .to_string(),
        );
    }
    if read_region(stored.get("region")).is_ok_and(|region| changed["region"] != region) {
        return Err("A connection's dashboard region cannot be changed. Connect the organization again from its own region.".to_string());
    }
    Ok(changed)
}

/// The credentials to store: the API key `given`, else the one `kept`.
pub(crate) fn credentials(
    given: &Map<String, Value>,
    kept: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    refuse_unknown("Credentials", given, &["apiKey"], CONNECTION)?;
    let key = given.get("apiKey").filter(is_set);
    let key = read_api_key(key.or_else(|| kept.get("apiKey")))?;
    Ok(Map::from_iter([("apiKey".to_string(), json!(key))]))
}

/// Refuses a connection of an organization that its project has a connection of already, and
/// names that one.
pub(crate) async fn assert_organization_not_connected(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    config: &Value,
) -> Result<(), DbError> {
    let same = |stored: Option<&Value>| {
        let id = stored.and_then(|stored| stored.get("organizationId"));
        config["organizationId"] == read_organization_id(id)
    };
    match connected_already(ctx, create_by, "meraki", same).await? {
        None => Ok(()),
        Some(name) => Err(DbError::BadData(format!(
            "This Meraki organization is connected already, as \"{name}\". Edit that connection instead."
        ))),
    }
}
