//! The monitors a monitor depends on, its parents: while one of them is down, the monitor opens
//! no incident and no alert. In a circle each monitor holds the next one back, so nobody is
//! paged while all of them are down: an update may not close one
//! (`MonitorService.validateDependencyConfiguration`).

use super::*;
use std::collections::{BTreeMap, BTreeSet};

const PARENTS: &str = "dependsOnMonitors";

/// How many levels of parents a monitor may have above it.
const MAX_LEVELS: usize = 32;

const ITSELF_MESSAGE: &str = "A monitor cannot depend on itself.";
const CIRCLE_MESSAGE: &str = "This dependency would create a cycle: one of the selected monitors (or a monitor it depends on) already depends on this monitor.";
const LEVEL_TOO_WIDE_MESSAGE: &str = "This dependency graph is too large to verify for cycles. Please reduce the number of monitors sharing one dependency level.";
const TOO_DEEP_MESSAGE: &str = "Monitor dependency chains deeper than 32 levels are not supported.";

/// Whether the monitor `monitor` depends on the monitor `on`, itself or through others, as a
/// condition of SQL. Both are SQL too, such as a column and a parameter. A parent of which this
/// is true is in a circle with its child, and holds nothing of it back: one saved before circles
/// were refused, or by two people at the same moment. A deleted monitor breaks a circle.
pub fn monitor_depends_on_sql(monitor: &str, on: &str) -> String {
    format!(
        r#"EXISTS (
               WITH RECURSIVE above("_id") AS (
                   SELECT {monitor}
                 UNION
                   SELECT link."dependsOnMonitorId" FROM above
                   INNER JOIN "Monitor" child ON child."_id" = above."_id" AND child."deletedAt" IS NULL
                   INNER JOIN "MonitorDependency" link ON link."monitorId" = child."_id"
                   WHERE above."_id" <> {on}
               )
               SELECT 1 FROM above WHERE above."_id" = {on}
           )"#
    )
}

/// The monitors an update writes the parents of, by the parents it leaves them with.
pub(super) struct NewParents(BTreeMap<BTreeSet<String>, BTreeSet<String>>);

impl NewParents {
    /// What `update_by` makes of its monitors' parents; the update is held to them. A monitor
    /// that only loses parents is left out, so taking one away works in an older circle too.
    pub(super) async fn of_update(
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<Self, DbError> {
        let written = update_by.data.get(PARENTS).map(ids_of);
        let changes = update_by.list_changes.as_ref();
        let entries = changes.and_then(|changes| changes.get(PARENTS)).cloned();
        let mut monitors: BTreeMap<_, BTreeSet<String>> = BTreeMap::new();
        if written.as_ref().is_none_or(BTreeSet::is_empty) && entries.is_none() {
            return Ok(Self(monitors));
        }
        for row in rows_of_update(ctx, update_by, &[], &[PARENTS]).await? {
            let held = row.get(PARENTS).map(ids_of).unwrap_or_default();
            let mut parents = written.clone().unwrap_or_else(|| held.clone());
            if let Some(entries) = &entries {
                parents.extend(entries.add.iter().map(ToString::to_string));
                let removed: Vec<String> = entries.remove.iter().map(ToString::to_string).collect();
                parents.retain(|parent| !removed.contains(parent));
            }
            if parents.is_subset(&held) && parents.len() < held.len() {
                continue;
            }
            let monitor = row_text(&row, "_id").map(normalize);
            monitors.entry(parents).or_default().extend(monitor);
        }
        Ok(Self(monitors))
    }

    /// Refuses a monitor that would be its own parent.
    pub(super) fn check_not_itself(&self) -> Result<(), DbError> {
        for (parents, monitors) in &self.0 {
            if !parents.is_disjoint(monitors) {
                return Err(refusal(ITSELF_MESSAGE));
            }
        }
        Ok(())
    }

    /// Refuses a circle: walks up from the parents, one read a level, and may not meet a monitor
    /// of the update. A level that was not read whole is refused, as it could hide one.
    pub(super) async fn check_no_circle(&self, service: &PgService) -> Result<(), DbError> {
        for (parents, monitors) in &self.0 {
            let mut seen = parents.clone();
            let mut level = parents.clone();
            for _ in 0..MAX_LEVELS {
                if level.is_empty() {
                    break;
                }
                if !level.is_disjoint(monitors) {
                    return Err(refusal(CIRCLE_MESSAGE));
                }
                level = parents_of(service, &level).await?;
                level.retain(|parent| seen.insert(parent.clone()));
            }
            if !level.is_empty() {
                return Err(refusal(TOO_DEEP_MESSAGE));
            }
        }
        Ok(())
    }
}

/// The parents of the monitors `ids`, read as OneUptime.
async fn parents_of(
    service: &PgService,
    ids: &BTreeSet<String>,
) -> Result<BTreeSet<String>, DbError> {
    let query = Map::from_iter([(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    )]);
    let select = select_of(&["_id"], &[PARENTS]);
    let monitors = service
        .find_by(
            table_named("Monitor")?,
            query,
            Some(&select),
            None,
            0,
            LIMIT_PER_PROJECT,
            &lookup_props(),
            false,
        )
        .await?
        .rows;
    if monitors.len() >= LIMIT_PER_PROJECT as usize {
        return Err(refusal(LEVEL_TOO_WIDE_MESSAGE));
    }
    let parents = monitors.iter().filter_map(|monitor| monitor.get(PARENTS));
    Ok(parents.flat_map(ids_of).collect())
}

/// The ids a list of monitors names, as they are compared.
fn ids_of(list: &Value) -> BTreeSet<String> {
    let ids = resolve_reference_ids(list);
    ids.iter().map(|id| normalize(id)).collect()
}

fn refusal(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}
