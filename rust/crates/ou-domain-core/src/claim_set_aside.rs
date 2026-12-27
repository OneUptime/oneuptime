//! Setting aside due probe rows that nothing may claim right now
//! (Node's `Common/Server/Utils/Probe/ClaimSetAside.ts`, issue #7919).
//!
//! Probe claims walk a probe's rows in `(probeId, ..., dueColumn)` index order
//! and advance only the rows they hand out. A row that is due (`due <= now`)
//! but not claimable — disabled, archived, switched to an agent, missing a
//! connection variable, or in a blocked/unpaid/deleted project — would keep its
//! old due time at the head of that index forever and be stepped over on every
//! subsequent poll.
//!
//! After a claim runs, [`claim_set_aside_statement`] inspects the probe's
//! oldest due rows (`SET_ASIDE_PER_CLAIM`), re-judges each by the claim's exact
//! rule (`IS NOT TRUE`), and pushes unclaimable rows forward by
//! `SET_ASIDE_FOR_MINUTES` + `random() * SET_ASIDE_SPREAD_IN_MINUTES` under
//! `FOR NO KEY UPDATE SKIP LOCKED`. It also stamps `due = now` on unscheduled
//! rows (`due IS NULL`) so the next claim either hands them out or sets them
//! aside.

use std::future::Future;
use uuid::Uuid;

/// Minutes a due but unclaimable row is set aside for, before spread
/// (`SET_ASIDE_FOR_MINUTES`).
pub const SET_ASIDE_FOR_MINUTES: f64 = 15.0;

/// Random spread on top of [`SET_ASIDE_FOR_MINUTES`], in minutes
/// (`SET_ASIDE_SPREAD_IN_MINUTES`).
pub const SET_ASIDE_SPREAD_IN_MINUTES: f64 = 5.0;

/// Maximum rows one set-aside statement moves per round (`SET_ASIDE_PER_CLAIM`).
pub const SET_ASIDE_PER_CLAIM: i64 = 500;

/// Maximum rounds run after a single claim (`SET_ASIDE_ROUNDS_PER_CLAIM`).
pub const SET_ASIDE_ROUNDS_PER_CLAIM: usize = 4;

/// Index of the first rule-specific SQL bind parameter in
/// [`claim_set_aside_statement`] (`$1` probe, `$2` now, `$3` per-claim limit,
/// `$4` base minutes, `$5` spread minutes).
pub const SET_ASIDE_FIRST_RULE_PARAMETER: usize = 6;

/// One index range producing a probe's rows (`ClaimRowSource`), with the probe
/// UUID bound as `$1`.
#[derive(Debug, Clone, Copy)]
pub struct ClaimRowSource<'a> {
    /// `FROM` clause (with any join needed to match the probe).
    pub from: &'a str,
    /// `WHERE` predicate selecting the probe's rows (binding `$1`).
    pub where_sql: &'a str,
}

/// Specification for [`claim_set_aside_statement`] (`ClaimSetAside`).
#[derive(Debug, Clone, Copy)]
pub struct ClaimSetAside<'a> {
    /// Target table name (without quotes).
    pub table: &'a str,
    /// Table alias used in `sources`, `joins`, `is_probes_row`, and `claimable`.
    pub alias: &'a str,
    /// Due timestamp column name (without quotes).
    pub due_column: &'a str,
    /// One or more index sources for the probe's rows (`$1`).
    pub sources: &'a [ClaimRowSource<'a>],
    /// `LEFT JOIN` clauses required to evaluate `is_probes_row` and `claimable`.
    pub joins: &'a str,
    /// Predicate re-checking ownership by probe `$1` under the row lock.
    pub is_probes_row: &'a str,
    /// The claim's own claimable predicate with rule parameters starting at `$6`.
    pub claimable: &'a str,
    /// Optional condition on `due IS NULL` rows that may be stamped `due = now`.
    /// `None` leaves `due IS NULL` rows untouched (e.g. `NetworkDevice`).
    /// `Some("TRUE")` schedules every `due IS NULL` row; a narrower predicate
    /// such as `r."collectionStatus" IS NULL` keeps intentionally halted rows
    /// (`AuthFailed`, `UntrustedIdentity`) untouched.
    pub make_unscheduled_due_when: Option<&'a str>,
}

/// Row counts moved by a set-aside run (`SetAsideCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SetAsideCounts {
    /// Unclaimable due rows pushed forward by 15–20 minutes.
    pub set_aside: i64,
    /// Unscheduled (`due IS NULL`) rows stamped `due = now`.
    pub made_due: i64,
}

/// Builds the self-committing set-aside SQL statement
/// (`getClaimSetAsideStatement`).
///
/// Bind parameters:
/// - `$1`: `probe_id` (`Uuid`)
/// - `$2`: `now` (`DateTime<Utc>`)
/// - `$3`: [`SET_ASIDE_PER_CLAIM`] (`i64`)
/// - `$4`: [`SET_ASIDE_FOR_MINUTES`] (`f64`)
/// - `$5`: [`SET_ASIDE_SPREAD_IN_MINUTES`] (`f64`)
/// - `$6..`: rule-specific parameters referenced by `spec.claimable`
pub fn claim_set_aside_statement(spec: &ClaimSetAside<'_>) -> String {
    let alias = spec.alias;
    let table = spec.table;
    let due_col = spec.due_column;
    let due = format!(r#"{alias}."{due_col}""#);

    let probes_rows = |condition: &str, order_by: &str| -> String {
        let ranges: Vec<String> = spec
            .sources
            .iter()
            .map(|source| {
                format!(
                    r#"SELECT {alias}."_id"
          FROM {from}
          WHERE {where_sql}
            AND {condition}{order_by}
          LIMIT $3"#,
                    from = source.from,
                    where_sql = source.where_sql,
                )
            })
            .collect();
        if ranges.len() == 1 {
            ranges.into_iter().next().unwrap_or_default()
        } else {
            ranges
                .into_iter()
                .map(|range| format!("({range})"))
                .collect::<Vec<_>>()
                .join("\n        UNION ALL\n        ")
        }
    };

    let due_order = format!("\n          ORDER BY {due} ASC");
    let oldest_due = probes_rows(&format!("{due} <= $2"), &due_order);

    let set_aside_ctes = format!(
        r#"WITH "oldestDue" AS (
        {oldest_due}
      ),
      "unclaimable" AS (
        SELECT {alias}."_id"
        FROM "{table}" {alias}
        {joins}
        WHERE {alias}."_id" = ANY(ARRAY(SELECT "_id" FROM "oldestDue"))
          AND {is_probes_row}
          AND {due} <= $2
          AND (
            {claimable}
          ) IS NOT TRUE
        FOR NO KEY UPDATE OF {alias} SKIP LOCKED
      ),
      "setAside" AS (
        UPDATE "{table}" AS {alias}
        SET "{due_col}" = $2::timestamptz
          + ($4::double precision + random() * $5::double precision)
            * INTERVAL '1 minute'
        FROM "unclaimable"
        WHERE {alias}."_id" = "unclaimable"."_id"
        RETURNING {alias}."_id"
      )"#,
        joins = spec.joins,
        is_probes_row = spec.is_probes_row,
        claimable = spec.claimable,
    );

    let Some(unscheduled_filter) = spec.make_unscheduled_due_when else {
        return format!(
            r#"{set_aside_ctes}
      SELECT
        (SELECT COUNT(*) FROM "setAside")::bigint AS "setAside",
        0::bigint AS "madeDue""#
        );
    };

    let extra_condition = if unscheduled_filter.trim().eq_ignore_ascii_case("TRUE") {
        String::new()
    } else {
        format!("\n          AND ({unscheduled_filter})")
    };
    let unscheduled = probes_rows(&format!("{due} IS NULL{extra_condition}"), "");

    format!(
        r#"{set_aside_ctes},
      "unscheduled" AS (
        SELECT {alias}."_id"
        FROM "{table}" {alias}
        WHERE {alias}."_id" IN (
          {unscheduled}
        )
          AND {due} IS NULL{extra_condition}
        FOR NO KEY UPDATE OF {alias} SKIP LOCKED
      ),
      "madeDue" AS (
        UPDATE "{table}" AS {alias}
        SET "{due_col}" = $2::timestamptz
        FROM "unscheduled"
        WHERE {alias}."_id" = "unscheduled"."_id"
        RETURNING {alias}."_id"
      )
      SELECT
        (SELECT COUNT(*) FROM "setAside")::bigint AS "setAside",
        (SELECT COUNT(*) FROM "madeDue")::bigint AS "madeDue""#
    )
}

/// Runs up to [`SET_ASIDE_ROUNDS_PER_CLAIM`] rounds of set-aside housekeeping
/// (`setAsideUnclaimableRows`), continuing while a round moved a full batch
/// ([`SET_ASIDE_PER_CLAIM`]). Errors are logged and never fail the claim.
pub async fn run_set_aside_rounds<F, Fut>(
    label: &str,
    probe_id: Uuid,
    mut run_round: F,
) -> SetAsideCounts
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<SetAsideCounts, sqlx::Error>>,
{
    let mut total = SetAsideCounts::default();
    for _ in 0..SET_ASIDE_ROUNDS_PER_CLAIM {
        match run_round().await {
            Ok(counts) => {
                total.set_aside = total.set_aside.saturating_add(counts.set_aside);
                total.made_due = total.made_due.saturating_add(counts.made_due);
                if counts.set_aside < SET_ASIDE_PER_CLAIM && counts.made_due < SET_ASIDE_PER_CLAIM {
                    break;
                }
            }
            Err(error) => {
                tracing::warn!(
                    probe_id = %probe_id,
                    error = %error,
                    "{label}: could not set aside unclaimable due rows"
                );
                break;
            }
        }
    }
    if total.set_aside > 0 || total.made_due > 0 {
        tracing::debug!(
            probe_id = %probe_id,
            set_aside = total.set_aside,
            made_due = total.made_due,
            "{label}: set aside unclaimable rows and scheduled unscheduled rows"
        );
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn statement_uses_array_lookup_is_not_true_and_skip_locked() {
        let sources = [ClaimRowSource {
            from: r#""VMwareVCenter" r"#,
            where_sql: r#"r."collectionProbeId" = $1"#,
        }];
        let sql = claim_set_aside_statement(&ClaimSetAside {
            table: "VMwareVCenter",
            alias: "r",
            due_column: "nextCollectionAt",
            sources: &sources,
            joins: r#"LEFT JOIN "Project" p ON p."_id" = r."projectId""#,
            is_probes_row: r#"r."collectionProbeId" = $1"#,
            claimable: r#"r."deletedAt" IS NULL AND p."isBlocked" = false"#,
            make_unscheduled_due_when: Some(r#"r."collectionStatus" IS NULL"#),
        });
        assert!(sql.contains(r#"= ANY(ARRAY(SELECT "_id" FROM "oldestDue"))"#));
        assert!(sql.contains("IS NOT TRUE"));
        assert!(sql.contains("FOR NO KEY UPDATE OF r SKIP LOCKED"));
        assert!(sql.contains(r#"AND (r."collectionStatus" IS NULL)"#));
        assert!(!sql.contains("UNION ALL"));

        let no_unscheduled = claim_set_aside_statement(&ClaimSetAside {
            table: "NetworkDevice",
            alias: "nd",
            due_column: "nextPollAt",
            sources: &[ClaimRowSource {
                from: r#""NetworkDevice" nd"#,
                where_sql: r#"nd."probeId" = $1"#,
            }],
            joins: r#"LEFT JOIN "Project" p ON p."_id" = nd."projectId""#,
            is_probes_row: r#"nd."probeId" = $1"#,
            claimable: r#"nd."isPollingEnabled" = true"#,
            make_unscheduled_due_when: None,
        });
        assert!(!no_unscheduled.contains(r#""unscheduled""#));
        assert!(no_unscheduled.contains(r#"0::bigint AS "madeDue""#));
    }

    #[test]
    fn multi_source_statement_unions_index_ranges() {
        let sources = [
            ClaimRowSource {
                from: r#""OpenStackCloudCheck" r"#,
                where_sql: r#"r."probeId" = $1"#,
            },
            ClaimRowSource {
                from: r#""OpenStackCloudCheck" r INNER JOIN "OpenStackCloud" cloud ON cloud."_id" = r."openStackCloudId""#,
                where_sql: r#"r."probeId" IS NULL AND cloud."collectionProbeId" = $1"#,
            },
        ];
        let sql = claim_set_aside_statement(&ClaimSetAside {
            table: "OpenStackCloudCheck",
            alias: "r",
            due_column: "nextApiCheckAt",
            sources: &sources,
            joins: r#"LEFT JOIN "OpenStackCloud" cloud ON cloud."_id" = r."openStackCloudId""#,
            is_probes_row: r#"(r."probeId" = $1 OR (r."probeId" IS NULL AND cloud."collectionProbeId" = $1))"#,
            claimable: r#"r."isApiCheckEnabled" = true"#,
            make_unscheduled_due_when: Some("TRUE"),
        });
        assert!(sql.contains("UNION ALL"));
        assert!(sql.contains(r#"SET "nextApiCheckAt" = $2::timestamptz"#));
    }

    #[tokio::test]
    async fn rounds_stop_on_partial_batch_cap_at_four_and_swallow_errors() {
        let probe = Uuid::new_v4();
        let calls = AtomicUsize::new(0);
        let partial = run_set_aside_rounds("partial", probe, || {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                Ok(SetAsideCounts {
                    set_aside: if n == 0 { SET_ASIDE_PER_CLAIM } else { 3 },
                    made_due: 0,
                })
            }
        })
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(partial.set_aside, SET_ASIDE_PER_CLAIM + 3);

        let capped_calls = AtomicUsize::new(0);
        let capped = run_set_aside_rounds("capped", probe, || {
            capped_calls.fetch_add(1, Ordering::SeqCst);
            async move {
                Ok(SetAsideCounts {
                    set_aside: SET_ASIDE_PER_CLAIM,
                    made_due: 0,
                })
            }
        })
        .await;
        assert_eq!(
            capped_calls.load(Ordering::SeqCst),
            SET_ASIDE_ROUNDS_PER_CLAIM
        );
        assert_eq!(
            capped.set_aside,
            SET_ASIDE_PER_CLAIM * (SET_ASIDE_ROUNDS_PER_CLAIM as i64)
        );

        let err_calls = AtomicUsize::new(0);
        let on_err = run_set_aside_rounds("err", probe, || {
            err_calls.fetch_add(1, Ordering::SeqCst);
            async move { Err(sqlx::Error::RowNotFound) }
        })
        .await;
        assert_eq!(err_calls.load(Ordering::SeqCst), 1);
        assert_eq!(on_err, SetAsideCounts::default());
    }
}
