//! What the settings and the credentials of a connection are checked by when they are saved,
//! whatever it connects to.

use super::*;
use crate::network_controller::meraki::substring_utf16;
use ou_db_pg::relation_id;
use ou_model_hooks::js;

/// How often a connection may be read, in minutes.
const READ_INTERVALS: [i64; 5] = [5, 10, 15, 30, 60];
/// The most of a project's connections looked at.
const MAX_CONNECTIONS: u32 = 10_000;

/// Refuses what `connection` does not take: a mistyped name is not a setting left out.
pub(crate) fn refuse_unknown(
    label: &str,
    given: &Map<String, Value>,
    taken: &[&str],
    connection: &str,
) -> Result<(), String> {
    let Some(unknown) = given.keys().find(|key| !taken.contains(&key.as_str())) else {
        return Ok(());
    };
    let unknown = substring_utf16(unknown, 50);
    let taken = match taken {
        [others @ .., last] if !others.is_empty() => format!("{} and {last}", others.join(", ")),
        _ => taken.concat(),
    };
    Err(format!(
        "{label} has no \"{unknown}\": {connection} takes {taken}."
    ))
}

/// Whether a value is set: null and an empty text are not.
pub(crate) fn is_set(value: &&Value) -> bool {
    !value.is_null() && value.as_str() != Some("")
}

/// The read interval `given`, a number or its text, or `unset` where none is; `Err` with the
/// ones offered for any other.
pub(crate) fn read_interval(given: Option<&Value>, unset: i64) -> Result<i64, String> {
    let Some(given) = given.filter(is_set) else {
        return Ok(unset);
    };
    let minutes = js::to_number(given);
    let offered = READ_INTERVALS
        .into_iter()
        .find(|offered| *offered as f64 == minutes);
    offered.ok_or_else(|| READ_INTERVALS.map(|minutes| minutes.to_string()).join(", "))
}

/// The name of a connection of the same kind and `provider` that the project has already and
/// that `reads_the_same`, by its settings: two would each read it on their own schedule, store
/// everything twice, and use up the requests its service allows twice as fast.
pub(crate) async fn connected_already(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    provider: &str,
    reads_the_same: impl Fn(Option<&Value>) -> bool,
) -> Result<Option<String>, DbError> {
    let project = create_by.data.get("projectId").and_then(relation_id::read);
    let Some(project) = project.or_else(|| create_by.props.normalized_tenant_id()) else {
        return Ok(None);
    };
    let select = ["_id", "name", "config"].map(|column| (column.to_string(), json!(true)));
    let query = Map::from_iter([
        ("projectId".to_string(), json!(project)),
        ("provider".to_string(), json!(provider)),
    ]);
    let connections = ctx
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
    let same = connections
        .rows
        .iter()
        .find(|connection| reads_the_same(connection.get("config")));
    Ok(same.map(|connection| row_str(connection, "name").to_string()))
}
