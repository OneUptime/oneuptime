//! What a probe is handed again and again, each time that it is due: the collections it makes
//! without an agent (`collections.rs`), and the checks of OpenStack clouds
//! (`openstack_checks.rs`).
//!
//! One rule says what a probe has to do ([`Planned::rows`]), whether it asks for what is due now
//! or is told when the next will be. Something is handed out only to a probe that its project may
//! use now, and while the project is neither blocked nor behind with paying.

use super::*;
use ou_db_pg::{one_of_many, StoredJson};
use ou_domain_core::claim_set_aside::{
    claim_set_aside_statement, run_set_aside_rounds, ClaimRowSource, ClaimSetAside, SetAsideCounts,
    SET_ASIDE_FOR_MINUTES, SET_ASIDE_PER_CLAIM, SET_ASIDE_SPREAD_IN_MINUTES,
};
use sqlx::postgres::PgRow;

/// How often something is done that does not say.
pub(super) const USUAL_INTERVAL_IN_MINUTES: i64 = 5;

/// Holds where the project of the row `r` may use the probe `pr` now: one of its own, or, on a
/// server that does not bill its projects (`$2`), one of the instance's (`check_collecting_probe`).
pub(super) const MAY_USE_THE_PROBE: &str = r#"pr."deletedAt" IS NULL
                   AND CASE WHEN pr."isGlobalProbe" OR pr."projectId" IS NULL THEN NOT $2
                            ELSE pr."projectId" = r."projectId" END"#;

/// The row `name` as JSON, without the columns that can be large and that no probe is told.
pub(super) fn as_json(name: &str) -> String {
    format!(
        "to_jsonb({name}) - ARRAY['apiCheckResult', 'capacitySnapshot', 'collectionSummary', \
         'lifecycleRecords', 'priceList', 'spendSnapshot']"
    )
}

/// The rows of a table that a probe does something for each time they are due.
pub(super) struct Planned {
    pub(super) table: &'static str,
    /// Which of the rows `r` the probe `$1` is chosen for, and which of them are switched on.
    pub(super) is_its: String,
    /// Which of those without a time in `next` were never done, and are due at once.
    pub(super) is_new: &'static str,
    /// The column with the time that the next is due, and the one with the minutes between two.
    pub(super) next: &'static str,
    pub(super) interval: &'static str,
    /// What else is written as one is handed out, each with a comma after it.
    pub(super) also_written: &'static str,
    /// The row with what the probe logs in with, as JSON.
    pub(super) beside: String,
    /// Index sources for setting aside unclaimable due rows (`(from, where_sql)`).
    pub(super) set_aside_sources: Vec<(String, String)>,
    /// Extra `LEFT JOIN`s needed by `set_aside_is_probes_row` / `set_aside_claimable_self`.
    pub(super) set_aside_extra_joins: &'static str,
    /// Predicate re-checking ownership by probe `$1` under the row lock.
    pub(super) set_aside_is_probes_row: &'static str,
    /// Row-level claimable predicate (before `deletedAt`, probe, and project checks).
    pub(super) set_aside_claimable_self: String,
}

impl Planned {
    /// The rows `r` that the probe `$1` has to do something for now or later, but for those it
    /// says that it is at (`$5`). None that is halted, or whose project is blocked.
    fn rows(&self) -> String {
        let Self {
            table,
            is_its,
            is_new,
            next,
            ..
        } = self;
        format!(
            r#"FROM "{table}" r
                 INNER JOIN "Project" p ON p."_id" = r."projectId"
                 INNER JOIN "Probe" pr ON pr."_id" = $1
                 WHERE {is_its}
                   AND r."deletedAt" IS NULL
                   AND (r."{next}" IS NOT NULL OR {is_new})
                   AND NOT (r."_id" = ANY($5::uuid[]))
                   AND {MAY_USE_THE_PROBE}
                   AND p."deletedAt" IS NULL
                   AND p."isBlocked" = false
                   AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($3::text[]))
                   AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($3::text[]))"#
        )
    }
}

impl PgProbeWorkStore {
    /// Takes what is due for a probe that is `running` some already, the longest overdue first and
    /// so many that it has `at_once` at the most: each row as JSON, and the one beside it. The same
    /// statement plans the next of each, so that nobody else is handed it.
    ///
    /// The next is due an interval after this one was, not after it was handed out: a probe asks
    /// every ten seconds, and each would push the one after it back by as much. One that is late by
    /// more than half an interval counts from now, so that what was missed is not made up for.
    pub(super) async fn claim_due(
        &self,
        planned: &Planned,
        probe: Uuid,
        running: &[Uuid],
        at_once: usize,
        now: DateTime<Utc>,
    ) -> Result<Vec<(Value, Value)>, sqlx::Error> {
        let free = at_once.saturating_sub(running.len());
        if free == 0 {
            return Ok(Vec::new());
        }
        let Planned {
            table,
            next,
            interval,
            also_written,
            beside,
            ..
        } = planned;
        let (rows, row) = (planned.rows(), as_json("r"));
        let sql = format!(
            r#"WITH "due" AS (
                 SELECT r."_id", r."{next}" AS "dueAt",
                        make_interval(mins => GREATEST(1, COALESCE(r."{interval}", {USUAL_INTERVAL_IN_MINUTES}))) AS "every"
                 {rows}
                   AND COALESCE(r."{next}", $4) <= $4
                 ORDER BY r."{next}" ASC NULLS FIRST
                 LIMIT $6
                 FOR NO KEY UPDATE OF r SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "{table}" AS r
                 SET {also_written}
                     "{next}" = "due"."every"
                                + CASE WHEN "due"."dueAt" > $4 - "due"."every" / 2
                                       THEN "due"."dueAt" ELSE $4 END,
                     "updatedAt" = CURRENT_TIMESTAMP
                 FROM "due"
                 WHERE r."_id" = "due"."_id"
                 RETURNING r.*, "due"."dueAt"
               )
               SELECT r."_id", {row} AS "row", {beside} AS "beside"
               FROM "claimed" r
               ORDER BY r."dueAt" ASC NULLS FIRST"#
        );
        let claimed = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(probe)
            .bind(self.is_billing_enabled)
            .bind(active_statuses())
            .bind(now)
            .bind(running)
            .bind(i64::try_from(free).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await?;
        self.set_aside_unclaimable_planned(planned, probe, now)
            .await;
        Ok(claimed.iter().filter_map(row_and_beside).collect())
    }

    /// Sets aside stepped-over unclaimable due rows and schedules unscheduled (`due IS NULL`) rows
    /// for `planned` (`ClaimSetAside.ts`, issue #7919). Best effort: never fails the claim.
    async fn set_aside_unclaimable_planned(
        &self,
        planned: &Planned,
        probe: Uuid,
        now: DateTime<Utc>,
    ) {
        let sources: Vec<ClaimRowSource<'_>> = planned
            .set_aside_sources
            .iter()
            .map(|(from, where_sql)| ClaimRowSource {
                from: from.as_str(),
                where_sql: where_sql.as_str(),
            })
            .collect();
        let joins = format!(
            r#"{extra}
        LEFT JOIN "Project" p ON p."_id" = r."projectId"
        LEFT JOIN "Probe" pr ON pr."_id" = $1"#,
            extra = planned.set_aside_extra_joins,
        );
        let claimable = format!(
            r#"{self_rule}
          AND r."deletedAt" IS NULL
          AND pr."_id" IS NOT NULL
          AND pr."deletedAt" IS NULL
          AND CASE WHEN pr."isGlobalProbe" OR pr."projectId" IS NULL THEN NOT $6
                   ELSE pr."projectId" = r."projectId" END
          AND p."_id" IS NOT NULL
          AND p."deletedAt" IS NULL
          AND p."isBlocked" = false
          AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($7::text[]))
          AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($7::text[]))"#,
            self_rule = planned.set_aside_claimable_self,
        );
        let sql = claim_set_aside_statement(&ClaimSetAside {
            table: planned.table,
            alias: "r",
            due_column: planned.next,
            sources: &sources,
            joins: &joins,
            is_probes_row: planned.set_aside_is_probes_row,
            claimable: &claimable,
            make_unscheduled_due_when: Some(planned.is_new),
        });
        let statuses = active_statuses();
        let label = format!("claim_due({})", planned.table);
        run_set_aside_rounds(&label, probe, || {
            let sql = sql.clone();
            let statuses = statuses.clone();
            async move {
                let (set_aside, made_due): (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                    .bind(probe)
                    .bind(now)
                    .bind(SET_ASIDE_PER_CLAIM)
                    .bind(SET_ASIDE_FOR_MINUTES)
                    .bind(SET_ASIDE_SPREAD_IN_MINUTES)
                    .bind(self.is_billing_enabled)
                    .bind(&statuses)
                    .fetch_one(&self.pool)
                    .await?;
                Ok(SetAsideCounts {
                    set_aside,
                    made_due,
                })
            }
        })
        .await;
    }

    /// When the next is due for a probe that is `running` some already. What is due already and was
    /// not handed out counts too: it may be somebody else's just now.
    pub(super) async fn next_due_at(
        &self,
        planned: &Planned,
        probe: Uuid,
        running: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
        let sql = format!(
            r#"SELECT MIN(COALESCE(r."{}", $4)) {}"#,
            planned.next,
            planned.rows()
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(probe)
            .bind(self.is_billing_enabled)
            .bind(active_statuses())
            .bind(now)
            .bind(running)
            .fetch_one(&self.pool)
            .await
    }
}

/// The two rows that a claim answers with; the second is null where there is none. `None` when they
/// cannot be read: what was claimed with them may be other projects', and goes to the probe.
pub(super) fn row_and_beside(claimed: &PgRow) -> Option<(Value, Value)> {
    let read = || {
        let StoredJson(row) = claimed.try_get("row")?;
        let beside: Option<StoredJson> = claimed.try_get("beside")?;
        Ok((row, beside.map_or(Value::Null, |beside| beside.0)))
    };
    one_of_many("work of a probe", claimed.try_get("_id").ok(), read())
}
