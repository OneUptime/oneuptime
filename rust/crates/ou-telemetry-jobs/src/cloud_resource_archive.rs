//! Which cloud resources nothing is seen of are archived (`Cloud:CleanupStaleResources`), after
//! `CLOUD_RESOURCE_AUTO_ARCHIVE_DAYS`, by default 7.
//!
//! What could not be read is not gone (#18849), so the days count while somebody looks:
//!
//! - a resource a connection's listing had is archived once its account was listed to the end
//!   since, with an answer for its type: that listing does not have it;
//! - one only metrics know is archived after as many days in which its account was read, or in
//!   which its collector sent something else of the account;
//! - one whose connection was deleted, was turned off or does not read the account any more is
//!   archived after as many days: nobody looks for it.
//!
//! Until then an account that cannot be read keeps its resources, as **Not reporting**, and with
//! them its data stores and its protected addresses. What the reads can tell of an account is in
//! their connection's read state ([`AccountReads`]). Days in which OneUptime itself received
//! nothing never count.

use crate::liveness_sweeps::STATUS_DISCONNECTED;
use chrono::{DateTime, Duration, Utc};
use ou_model_hooks::resource_feeds::cleaned_up::{write_archived_lines, WhyArchived};
use ou_model_hooks::DashboardUrl;
use ou_telemetry::discovery::cloud_account_reads::{AccountReads, ACCOUNT_READS_KEY};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// Resources archived in one statement at most.
const BATCH: i64 = 500;
/// What is seen of an account this long after no connection reads it any more, a collector sends.
const AFTER_ITS_CONNECTION: Duration = Duration::days(1);

/// The silent resources, together by account and by the connection on their rows, with who looks
/// for them. `$1`: silent since before then. `$2`: the read state's key.
const SILENT_ACCOUNTS: &str = r#"
    WITH reading AS MATERIALIZED (
        SELECT "_id" FROM "CloudConnection" WHERE "deletedAt" IS NULL AND "isEnabled" = TRUE
    ), silent AS MATERIALIZED (
        SELECT "projectId", COALESCE("cloudProvider", '') AS provider,
               COALESCE(LOWER("cloudAccountId"), '') AS account, "cloudConnectionId"
        FROM "CloudResource"
        WHERE "deletedAt" IS NULL AND "cloudResourceKind" = 'resource'
          AND COALESCE("isArchived", FALSE) = FALSE AND "autoArchivedAt" IS NULL
          AND COALESCE("lastSeenAt", "createdAt") < $1
        GROUP BY 1, 2, 3, 4
    ), seen AS MATERIALIZED (
        SELECT resource."projectId", COALESCE(resource."cloudProvider", '') AS provider,
               COALESCE(LOWER(resource."cloudAccountId"), '') AS account,
               resource."cloudConnectionId", MAX(resource."lastSeenAt") AS seen_at
        FROM "CloudResource" resource
        WHERE resource."deletedAt" IS NULL AND resource."cloudResourceKind" = 'resource'
          AND resource."projectId" IN (SELECT "projectId" FROM silent)
        GROUP BY 1, 2, 3, 4
    )
    SELECT silent."projectId", silent.provider, silent.account, silent."cloudConnectionId",
           COALESCE(its."_id", account."cloudConnectionId") IN (SELECT "_id" FROM reading),
           COALESCE(its."pullState", other."pullState") -> $2 -> silent.account,
           COALESCE(its."deletedAt", its."updatedAt", account.reached_at),
           seen.seen_at
    FROM silent
    LEFT JOIN "CloudConnection" its ON its."_id" = silent."cloudConnectionId"
    LEFT JOIN LATERAL (
        SELECT found."cloudConnectionId",
               GREATEST(found."lastSeenAt", found."createdAt", found."updatedAt") AS reached_at
        FROM "CloudAccount" found
        WHERE found."projectId" = silent."projectId" AND found."provider" = silent.provider
          AND LOWER(found."accountId") = silent.account AND found."deletedAt" IS NULL
        ORDER BY found."createdAt" LIMIT 1
    ) account ON its."_id" IS NULL
    LEFT JOIN "CloudConnection" other ON other."_id" = account."cloudConnectionId"
    LEFT JOIN seen ON seen."projectId" = silent."projectId" AND seen.provider = silent.provider
      AND seen.account = silent.account
      AND seen."cloudConnectionId" IS NOT DISTINCT FROM silent."cloudConnectionId"
"#;

/// The silent resources of an account that are on one connection's rows, or on none's.
#[derive(Debug, Clone, Default)]
struct Silent {
    project_id: Uuid,
    provider: String,
    /// The account's id in its cloud, in lower case.
    account: String,
    connection_id: Option<Uuid>,
    /// Whether a connection is on that looks for them: theirs, or, when none is on their rows,
    /// the one that found the account.
    is_looked_for: bool,
    /// What its reads can tell of the account.
    reads: AccountReads,
    /// When none does: since when, as far as it is known. The connection was turned off then, or
    /// deleted.
    left_at: Option<DateTime<Utc>>,
    /// When anything was last seen of the account, of what is on the same connection's rows.
    account_seen_at: Option<DateTime<Utc>>,
}

/// Which of them are archived. What has no time here stays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Gone {
    /// Those only metrics know, last seen before this.
    seen_before: Option<DateTime<Utc>>,
    /// Those a listing had, last listed before this.
    listed_before: Option<DateTime<Utc>>,
    /// But for those of these types, in lower case.
    types_kept: Vec<String>,
}

impl Silent {
    /// Which are gone, of those silent since before `cutoff`, when `days` count.
    fn gone(&self, cutoff: DateTime<Utc>, days: Duration) -> Gone {
        let others_went_on = self.account_seen_at.map(|at| at - days);
        let read_for_days = self.reads.silent_before(days);
        if !self.is_looked_for || self.reads.left_at.is_some() {
            let left_at = self.reads.left_at.or(self.left_at);
            let days_are_over = left_at.is_none_or(|at| at < cutoff).then_some(cutoff);
            let is_of_a_collector = self.connection_id.is_none()
                && left_at.is_none_or(|left_at| {
                    self.account_seen_at
                        .is_some_and(|at| at > left_at + AFTER_ITS_CONNECTION)
                });
            return Gone {
                seen_before: if is_of_a_collector {
                    others_went_on
                } else {
                    days_are_over
                },
                listed_before: days_are_over,
                types_kept: Vec::new(),
            };
        }
        if self.connection_id.is_none() {
            // Found by a collector, or by a connection that was deleted: the one that reads the
            // account now takes over what it finds.
            return Gone {
                seen_before: others_went_on.max(read_for_days),
                listed_before: read_for_days,
                types_kept: Vec::new(),
            };
        }
        Gone {
            // An account no read names, such as a project in another's metrics scope, was read
            // when something else was seen of it.
            seen_before: match self.reads.read_at {
                Some(_) => read_for_days,
                None => others_went_on,
            },
            listed_before: self.reads.unlisted_before(),
            types_kept: self.reads.types_not_listed.clone(),
        }
    }
}

async fn silent_accounts(pool: &PgPool, cutoff: DateTime<Utc>) -> Result<Vec<Silent>, sqlx::Error> {
    type Row = (
        Uuid,
        String,
        String,
        Option<Uuid>,
        Option<bool>,
        Option<Value>,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
    );
    let rows: Vec<Row> = sqlx::query_as(SILENT_ACCOUNTS)
        .bind(cutoff)
        .bind(ACCOUNT_READS_KEY)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| Silent {
            project_id: row.0,
            provider: row.1,
            account: row.2,
            connection_id: row.3,
            is_looked_for: row.4.unwrap_or(false),
            // An entry that cannot be read tells nothing.
            reads: row
                .5
                .and_then(|reads| serde_json::from_value(reads).ok())
                .unwrap_or_default(),
            left_at: row.6,
            account_seen_at: row.7,
        })
        .collect())
}

/// Archives the cloud resources that are gone, of those silent since before `cutoff`, with a line
/// in the Feed of each: how many. Each is looked at again as it is archived, so one seen meanwhile
/// stays.
pub(crate) async fn archive_gone(
    deps: &ExecutorDeps,
    dashboard_url: &DashboardUrl,
    days: i64,
    cutoff: DateTime<Utc>,
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<u64, sqlx::Error> {
    let mut count = 0u64;
    for silent in silent_accounts(&deps.pool, cutoff).await? {
        let gone = silent.gone(cutoff, Duration::days(days));
        if gone.seen_before.is_none() && gone.listed_before.is_none() {
            continue;
        }
        loop {
            if deadline.has_passed() {
                return Ok(count);
            }
            let archived: Vec<(Uuid, Uuid)> = sqlx::query_as(
                r#"UPDATE "CloudResource"
                   SET "isArchived" = TRUE, "archivedAt" = $1, "autoArchivedAt" = $1,
                       "archivedByUserId" = NULL, "otelCollectorStatus" = $2,
                       "healthSeverity" = NULL, "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "CloudResource"
                       WHERE "projectId" = $3 AND COALESCE("cloudProvider", '') = $4
                         AND COALESCE(LOWER("cloudAccountId"), '') = $5
                         AND "cloudConnectionId" IS NOT DISTINCT FROM $6
                         AND "deletedAt" IS NULL AND "cloudResourceKind" = 'resource'
                         AND COALESCE("isArchived", FALSE) = FALSE AND "autoArchivedAt" IS NULL
                         AND COALESCE("lastSeenAt", "createdAt") < $7
                         AND CASE WHEN "inventoriedAt" IS NULL
                               THEN COALESCE("lastSeenAt", "createdAt") < $8
                               ELSE "inventoriedAt" < $9
                                 AND COALESCE(LOWER("cloudResourceType"), '') <> ALL($10)
                             END
                       LIMIT $11
                   )
                   RETURNING "projectId", "_id""#,
            )
            .bind(now)
            .bind(STATUS_DISCONNECTED)
            .bind(silent.project_id)
            .bind(&silent.provider)
            .bind(&silent.account)
            .bind(silent.connection_id)
            .bind(cutoff)
            .bind(gone.seen_before)
            .bind(gone.listed_before)
            .bind(&gone.types_kept)
            .bind(BATCH)
            .fetch_all(&deps.pool)
            .await?;
            let why = WhyArchived::NotSeenForDays(days);
            write_archived_lines(&deps.service, dashboard_url, &archived, why).await;
            count = count.saturating_add(archived.len() as u64);
            if i64::try_from(archived.len()).unwrap_or(0) < BATCH {
                break;
            }
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEEK: Duration = Duration::days(7);

    fn day(day: i64) -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + Duration::days(20_000 + day)
    }

    /// Read since the first day and listed, last on the day given.
    fn read_until(last: i64) -> AccountReads {
        AccountReads {
            read_since: Some(day(1)),
            read_at: Some(day(last)),
            listed_at: Some(day(last)),
            types_not_listed: vec!["aws::s3::bucket".to_string()],
            left_at: None,
        }
    }

    /// On day 20 the days of what was last seen before day 13 are over.
    fn gone(silent: &Silent) -> Gone {
        silent.gone(day(13), WEEK)
    }

    fn all_before(before: Option<DateTime<Utc>>) -> Gone {
        Gone {
            seen_before: before,
            listed_before: before,
            types_kept: Vec::new(),
        }
    }

    #[test]
    fn an_account_tells_what_is_gone_while_it_is_read() {
        let held = |reads: AccountReads| Silent {
            connection_id: Some(Uuid::nil()),
            is_looked_for: true,
            reads,
            left_at: Some(day(2)),
            account_seen_at: Some(day(20)),
            ..Silent::default()
        };
        let read = gone(&held(read_until(20)));
        assert_eq!(read.seen_before, Some(day(13)));
        assert!(read.listed_before.is_some_and(|before| before > day(19)));
        assert_eq!(read.types_kept, ["aws::s3::bucket"]);

        // Not read since day 10: what was there on that day still is.
        let not_read = gone(&held(read_until(10)));
        assert_eq!(not_read.seen_before, Some(day(3)));
        assert!(not_read
            .listed_before
            .is_some_and(|before| before < day(10)));

        // Never named by a read: something else of it was seen on day 20.
        let unnamed = gone(&held(AccountReads::default()));
        assert_eq!(unnamed.seen_before, Some(day(13)));
        assert_eq!(unnamed.listed_before, None);
        // Nothing can be told of one that nothing was seen of.
        let unknown = Silent {
            account_seen_at: None,
            ..held(AccountReads::default())
        };
        assert_eq!(gone(&unknown), Gone::default());
    }

    #[test]
    fn what_nobody_looks_for_goes_after_the_days() {
        // Its connection was turned off, or the account was taken out of it.
        let turned_off = |on: i64| Silent {
            connection_id: Some(Uuid::nil()),
            left_at: Some(day(on)),
            account_seen_at: Some(day(9)),
            ..Silent::default()
        };
        let taken_out = |on: i64| Silent {
            is_looked_for: true,
            reads: AccountReads {
                left_at: Some(day(on)),
                ..read_until(9)
            },
            ..turned_off(2)
        };
        // It was deleted: nothing was seen of the account since.
        let deleted = |on: i64| Silent {
            connection_id: None,
            ..turned_off(on)
        };
        for on in [9, 12] {
            assert_eq!(gone(&turned_off(on)), all_before(Some(day(13))));
            assert_eq!(gone(&taken_out(on)), all_before(Some(day(13))));
            assert_eq!(gone(&deleted(on)), all_before(Some(day(13))));
        }
        // Two days ago, after eleven in which it could not be read: another one, or the same,
        // has the days to read the account again.
        assert_eq!(gone(&turned_off(18)), all_before(None));
        assert_eq!(gone(&taken_out(18)), all_before(None));
        assert_eq!(gone(&deleted(18)), all_before(None));
    }

    #[test]
    fn the_connection_that_reads_the_account_now_has_the_days_to_find_them() {
        let read_by_another = |since: i64| {
            gone(&Silent {
                is_looked_for: true,
                reads: AccountReads {
                    read_since: Some(day(since)),
                    ..read_until(20)
                },
                account_seen_at: Some(day(2)),
                ..Silent::default()
            })
        };
        assert_eq!(read_by_another(12), all_before(Some(day(13))));
        let not_yet = read_by_another(18);
        assert_eq!(not_yet.listed_before, None);
        assert!(not_yet.seen_before.is_none_or(|before| before < day(2)));
    }

    #[test]
    fn a_collector_tells_what_is_gone_while_it_sends() {
        let of_a_collector = |seen_at: i64, left_at: Option<i64>| {
            gone(&Silent {
                account_seen_at: Some(day(seen_at)),
                left_at: left_at.map(day),
                ..Silent::default()
            })
            .seen_before
        };
        assert_eq!(of_a_collector(20, None), Some(day(13)));
        // It stopped on day 10.
        assert_eq!(of_a_collector(10, None), Some(day(3)));
        // Or went on after a connection that was deleted on day 5.
        assert_eq!(of_a_collector(10, Some(5)), Some(day(3)));
    }
}
