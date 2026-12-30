//! The monitors a monitor depends on, its parents: while one of them is down, the monitor opens
//! no incident and no alert. In a circle each monitor holds the next one back, so nobody is
//! paged while all of them are down: an update may not close one
//! (`MonitorService.validateDependencyConfiguration`).

use super::*;
use std::collections::BTreeSet;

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

/// The parents an update writes, and the monitors it gives new ones.
pub(super) struct NewParents {
    parents: BTreeSet<String>,
    monitors: BTreeSet<String>,
}

impl NewParents {
    /// What `update_by` makes of its monitors' parents; the update is held to them. A monitor
    /// that only loses parents is left out, so taking one away works in an older circle too.
    pub(super) async fn of_update(
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<Self, DbError> {
        let parents = update_by.data.get(PARENTS).map(ids_of).unwrap_or_default();
        let mut monitors = BTreeSet::new();
        if !parents.is_empty() {
            for row in rows_of_update(ctx, update_by, &[], &[PARENTS]).await? {
                let held = row.get(PARENTS).map(ids_of).unwrap_or_default();
                let only_loses = parents.is_subset(&held) && parents.len() < held.len();
                if !only_loses {
                    monitors.extend(row_text(&row, "_id").map(normalize));
                }
            }
        }
        Ok(Self { parents, monitors })
    }

    /// Refuses a monitor that would be its own parent.
    pub(super) fn check_not_itself(&self) -> Result<(), DbError> {
        if self.parents.is_disjoint(&self.monitors) {
            Ok(())
        } else {
            Err(refusal(ITSELF_MESSAGE))
        }
    }

    /// Refuses a circle: walks up from the parents, one read a level, and may not meet a monitor
    /// of the update. A level that was not read whole is refused, as it could hide one.
    pub(super) async fn check_no_circle(&self, service: &PgService) -> Result<(), DbError> {
        if self.monitors.is_empty() {
            return Ok(());
        }
        let mut seen = self.parents.clone();
        let mut level = self.parents.clone();
        for _ in 0..MAX_LEVELS {
            if level.is_empty() {
                return Ok(());
            }
            if !level.is_disjoint(&self.monitors) {
                return Err(refusal(CIRCLE_MESSAGE));
            }
            level = parents_of(service, &level).await?;
            level.retain(|parent| seen.insert(parent.clone()));
        }
        if level.is_empty() {
            Ok(())
        } else {
            Err(refusal(TOO_DEEP_MESSAGE))
        }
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
