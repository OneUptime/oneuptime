//! What a policy that is off does with its monitors, and what it turns on again once it is on.
//!
//! A policy that is turned off turns off the monitors that run, and turns those on again when it
//! is turned on. What a person decided about a monitor stays: no pass over its policy turns on one
//! that somebody turned off, and one that somebody turned on while the policy is off keeps running
//! (#20583).
//!
//! So a monitor whose policy is off says which of the two it is (`Monitor.whileAlertPolicyIsOff`,
//! not in the model), and nothing while the policy is on. The policy writes that with its switch of
//! the monitor. When anybody else switches the monitor, the database itself notes that it is left
//! as it is (the migration `KeepMonitorsPeopleTurnedOff`).

use super::{db, PolicyEngine, PolicyRunContext};
use async_trait::async_trait;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, UpdateBy};
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use uuid::Uuid;

/// What a policy that is off did with one of its monitors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WhileOff {
    /// It turned the monitor off, and turns it on again.
    TurnedOff,
    /// A person had turned the monitor off before, or has switched it since.
    LeftAsItIs,
}

impl WhileOff {
    const fn as_str(self) -> &'static str {
        match self {
            Self::TurnedOff => "TurnedOff",
            Self::LeftAsItIs => "LeftAsItIs",
        }
    }

    fn read(stored: &str) -> Self {
        if stored == Self::TurnedOff.as_str() {
            Self::TurnedOff
        } else {
            Self::LeftAsItIs
        }
    }
}

/// A monitor of a policy, as a run over the policy finds it.
#[derive(Debug, Clone, Copy)]
pub(super) struct OwnedMonitor {
    pub(super) id: Uuid,
    /// The device it was made for.
    pub(super) device_id: Option<Uuid>,
    is_off: bool,
    while_off: Option<WhileOff>,
}

/// The monitors `policy_id` owns, of the devices `only` when given.
pub(super) async fn owned_monitors(
    pool: &PgPool,
    project_id: Uuid,
    policy_id: Uuid,
    only: Option<&[Uuid]>,
) -> Result<Vec<OwnedMonitor>, DbError> {
    let rows: Vec<(Uuid, Option<Uuid>, bool, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "autoProvisionedNetworkDeviceId", "disableActiveMonitoring",
                  "whileAlertPolicyIsOff"
           FROM "Monitor"
           WHERE "projectId" = $1 AND "networkAlertPolicyId" = $2 AND "deletedAt" IS NULL
             AND ($3::uuid[] IS NULL OR "autoProvisionedNetworkDeviceId" = ANY($3))
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .bind(only)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let monitor = |(id, device_id, is_off, while_off): (_, _, _, Option<String>)| OwnedMonitor {
        id,
        device_id,
        is_off,
        while_off: while_off.as_deref().map(WhileOff::read),
    };
    Ok(rows.into_iter().map(monitor).collect())
}

/// Writes, with the switch of a monitor, what its policy did with it.
#[derive(Debug)]
struct Mark {
    monitor_id: Uuid,
    while_off: Option<WhileOff>,
}

#[async_trait]
impl WritesWithRecord for Mark {
    fn columns(&self) -> &'static [&'static str] {
        &["_id"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        _after: &PgRow,
    ) -> Result<(), DbError> {
        sqlx::query(r#"UPDATE "Monitor" SET "whileAlertPolicyIsOff" = $2 WHERE "_id" = $1"#)
            .bind(self.monitor_id)
            .bind(self.while_off.map(WhileOff::as_str))
            .execute(connection)
            .await
            .map_err(db)?;
        Ok(())
    }
}

impl PolicyEngine<'_> {
    /// Turns off the monitors of a policy that is off, as many as the run may write. One that is
    /// off already was turned off by a person, and stays off when the policy is on again.
    pub(super) async fn turn_off_with_policy(
        &self,
        ctx: &mut PolicyRunContext,
        policy_id: Uuid,
        monitors: &[OwnedMonitor],
    ) -> Result<(), DbError> {
        let (off_already, running): (Vec<&OwnedMonitor>, Vec<&OwnedMonitor>) = monitors
            .iter()
            .filter(|monitor| monitor.while_off.is_none())
            .partition(|monitor| monitor.is_off);
        let off_already: Vec<Uuid> = off_already.iter().map(|monitor| monitor.id).collect();
        if !off_already.is_empty() {
            sqlx::query(
                r#"UPDATE "Monitor" SET "whileAlertPolicyIsOff" = $2
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
                     AND "disableActiveMonitoring"
                     AND "whileAlertPolicyIsOff" IS NULL"#,
            )
            .bind(&off_already)
            .bind(WhileOff::LeftAsItIs.as_str())
            .execute(self.pool)
            .await
            .map_err(db)?;
        }
        for monitor in running {
            if ctx.is_truncated {
                break;
            }
            self.switch_with_policy(ctx, monitor.id, policy_id, Some(WhileOff::TurnedOff))
                .await?;
        }
        Ok(())
    }

    /// Turns `monitor` on again if its policy, which is on, had turned it off.
    pub(super) async fn turn_on_with_policy(
        &self,
        ctx: &mut PolicyRunContext,
        policy_id: Uuid,
        monitor: &OwnedMonitor,
    ) -> Result<(), DbError> {
        if monitor.while_off == Some(WhileOff::TurnedOff) {
            self.switch_with_policy(ctx, monitor.id, policy_id, None)
                .await?;
        }
        Ok(())
    }

    /// The policy is on: the monitors that people decided about while it was off are like its
    /// others again, so that they are turned off with it the next time.
    pub(super) async fn forget_what_was_left(
        &self,
        monitors: &[OwnedMonitor],
    ) -> Result<(), DbError> {
        let left: Vec<Uuid> = monitors
            .iter()
            .filter(|monitor| monitor.while_off == Some(WhileOff::LeftAsItIs))
            .map(|monitor| monitor.id)
            .collect();
        if left.is_empty() {
            return Ok(());
        }
        sqlx::query(
            r#"UPDATE "Monitor" SET "whileAlertPolicyIsOff" = NULL
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL AND "whileAlertPolicyIsOff" = $2"#,
        )
        .bind(&left)
        .bind(WhileOff::LeftAsItIs.as_str())
        .execute(self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    /// Turns the monitor off for its policy, which is off, or on again with it: `while_off` is
    /// what the monitor says from then on. One that somebody switched since the run found it is
    /// left to them.
    async fn switch_with_policy(
        &self,
        ctx: &mut PolicyRunContext,
        monitor_id: Uuid,
        policy_id: Uuid,
        while_off: Option<WhileOff>,
    ) -> Result<(), DbError> {
        if !ctx.take_budget() {
            return Ok(());
        }
        let table =
            find_table("Monitor").ok_or_else(|| DbError::NotFound("Monitor".to_string()))?;
        let turns_off = while_off.is_some();
        let column = "disableActiveMonitoring".to_string();
        let mut query = Self::monitor_query(ctx.project_id, monitor_id, policy_id);
        query.insert(column.clone(), Value::Bool(!turns_off));
        let data = Map::from_iter([(column, Value::Bool(turns_off))]);
        let mut update = UpdateBy::new(query, data, InteractionProps::root());
        update.limit = 1;
        update.writes.push(Arc::new(Mark {
            monitor_id,
            while_off,
        }));
        match self.service.update_by(table, update).await {
            Ok(0) => {}
            Ok(_) => ctx.monitors_paused += 1,
            Err(err) => ctx.record_failure(format!(
                "Could not {} policy-owned monitor {monitor_id}: {err}",
                if turns_off { "pause" } else { "resume" }
            )),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_done_with_a_monitor_is_read_back_as_it_was_written() {
        for while_off in [WhileOff::TurnedOff, WhileOff::LeftAsItIs] {
            assert_eq!(WhileOff::read(while_off.as_str()), while_off);
        }
        // What a later version may write is no reason to turn a monitor on.
        assert_eq!(WhileOff::read("Something else"), WhileOff::LeftAsItIs);
    }
}
