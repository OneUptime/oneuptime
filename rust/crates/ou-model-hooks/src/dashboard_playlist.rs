//! The hooks of a dashboard playlist (`DashboardPlaylistService`): a write is checked for what
//! the player reads - its dashboards a list of `{"dashboardId": "<id>"}` in the order they are
//! shown, and how long each is shown a whole number of seconds from 10 to a day - so a playlist
//! that saves is one the player can play.
//!
//! Which dashboards the ids are is not checked, on purpose: the player reads them as its
//! viewer, and skips one that is deleted, archived or out of the viewer's reach. An editor who
//! saves a playlist keeps the dashboards in it they cannot see themselves.

use crate::feed::is_uuid;
use crate::js;
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy};
use serde_json::{json, Value};

/// The most dashboards a playlist shows (`DASHBOARD_PLAYLIST_MAX_DASHBOARDS`).
pub const MAX_DASHBOARDS: usize = 100;
/// How long each dashboard is shown, in seconds: below ten one is gone before its widgets have
/// read their data, and a day is more than any rotation needs.
pub const MIN_INTERVAL_IN_SECONDS: f64 = 10.0;
/// The longest each dashboard is shown.
pub const MAX_INTERVAL_IN_SECONDS: f64 = 86_400.0;

/// `DASHBOARD_PLAYLIST_DASHBOARDS_SHAPE_PROBLEM`.
pub const DASHBOARDS_SHAPE_PROBLEM: &str = r#"Dashboards must be a list like [{"dashboardId": "<dashboard id>"}], in the order they are shown."#;
/// `DASHBOARD_PLAYLIST_TOO_MANY_DASHBOARDS_PROBLEM`.
pub const TOO_MANY_DASHBOARDS_PROBLEM: &str = "A playlist can show at most 100 dashboards.";
/// `DASHBOARD_PLAYLIST_INTERVAL_PROBLEM`.
pub const INTERVAL_PROBLEM: &str =
    "Interval must be a whole number of seconds, from 10 to 86400 (a day).";

/// Why entry `index` (0-based) of the list cannot be saved (`getDashboardPlaylistEntryProblem`).
pub fn entry_problem(index: usize) -> String {
    format!(
        r#"Dashboard {} of the list must be {{"dashboardId": "<dashboard id>"}}, with a dashboard's id."#,
        index + 1
    )
}

/// The dashboard id an entry names, when the entry is `{"dashboardId": "<id>"}` and nothing
/// else.
fn entry_dashboard_id(entry: &Value) -> Option<&str> {
    let entry = entry.as_object().filter(|entry| entry.len() == 1)?;
    let id = entry.get("dashboardId")?.as_str()?;
    is_uuid(id).then_some(id)
}

/// The list a write's `dashboards` spells, as it is stored: a list as is, JSON text as the list
/// it spells (a form or an API client may send the column as text), nothing as an empty list.
pub fn stored_dashboards(value: &Value) -> Result<Value, DbError> {
    let parsed;
    let list: &[Value] = match value {
        Value::Null => &[],
        Value::Array(list) => list,
        Value::String(text) if js::trim(text).is_empty() => &[],
        Value::String(text) => {
            parsed = serde_json::from_str::<Value>(text).ok();
            parsed
                .as_ref()
                .and_then(Value::as_array)
                .ok_or_else(|| DbError::BadData(DASHBOARDS_SHAPE_PROBLEM.to_string()))?
        }
        _ => return Err(DbError::BadData(DASHBOARDS_SHAPE_PROBLEM.to_string())),
    };
    if list.len() > MAX_DASHBOARDS {
        return Err(DbError::BadData(TOO_MANY_DASHBOARDS_PROBLEM.to_string()));
    }
    list.iter()
        .enumerate()
        .map(|(index, entry)| {
            entry_dashboard_id(entry)
                .map(|id| json!({ "dashboardId": id }))
                .ok_or_else(|| DbError::BadData(entry_problem(index)))
        })
        .collect::<Result<Vec<Value>, DbError>>()
        .map(Value::Array)
}

/// Whether `value` is a time a playlist may show each dashboard for.
fn is_interval(value: &Value) -> bool {
    value.is_number()
        && value.as_f64().is_some_and(|seconds| {
            seconds.fract() == 0.0
                && (MIN_INTERVAL_IN_SECONDS..=MAX_INTERVAL_IN_SECONDS).contains(&seconds)
        })
}

/// The write's playlist settings checked, and its dashboards stored as the list they spell
/// (`checkWrite`). Columns the write leaves out are not looked at.
fn check_write(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(dashboards) = data.get("dashboards") {
        let stored = stored_dashboards(dashboards)?;
        data.insert("dashboards".to_string(), stored);
    }
    if data
        .get("intervalInSeconds")
        .is_some_and(|interval| !is_interval(interval))
    {
        return Err(DbError::BadData(INTERVAL_PROBLEM.to_string()));
    }
    Ok(())
}

/// The hooks of `DashboardPlaylist`.
#[derive(Debug, Clone, Copy, Default)]
pub struct DashboardPlaylistHooks;

#[async_trait]
impl ModelHooks for DashboardPlaylistHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_write(&mut create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_write(&mut update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "11111111-1111-4111-8111-111111111111";

    fn refused(problem: &str) -> Result<Value, DbError> {
        Err(DbError::BadData(problem.to_string()))
    }

    #[test]
    fn a_playlists_dashboards_are_a_list_of_ids() {
        let list = json!([{ "dashboardId": ONE }, { "dashboardId": ONE }]);
        assert_eq!(stored_dashboards(&list), Ok(list.clone()));
        assert_eq!(
            stored_dashboards(&Value::String(list.to_string())),
            Ok(list)
        );
        for nothing in [json!(null), json!(""), json!("  "), json!([])] {
            assert_eq!(stored_dashboards(&nothing), Ok(json!([])), "{nothing}");
        }
        for no_list in [json!({}), json!(5), json!("nope"), json!("{}")] {
            assert_eq!(
                stored_dashboards(&no_list),
                refused(DASHBOARDS_SHAPE_PROBLEM),
                "{no_list}"
            );
        }
        let many = vec![json!({ "dashboardId": ONE }); MAX_DASHBOARDS + 1];
        assert_eq!(
            stored_dashboards(&Value::Array(many)),
            refused(TOO_MANY_DASHBOARDS_PROBLEM)
        );
        for entry in [
            json!(ONE),
            json!({ "dashboardId": "one" }),
            json!({ "dashboardId": ONE, "name": "Wall" }),
            json!({}),
        ] {
            assert_eq!(
                stored_dashboards(&json!([{ "dashboardId": ONE }, entry])),
                refused(
                    r#"Dashboard 2 of the list must be {"dashboardId": "<dashboard id>"}, with a dashboard's id."#
                )
            );
        }
    }

    #[test]
    fn an_interval_is_a_whole_number_of_seconds_up_to_a_day() {
        for taken in [json!(10), json!(60), json!(86_400), json!(60.0)] {
            assert!(is_interval(&taken), "{taken}");
        }
        for refused in [
            json!(9),
            json!(86_401),
            json!(12.5),
            json!("60"),
            json!(null),
        ] {
            assert!(!is_interval(&refused), "{refused}");
        }
    }
}
