//! Which connection a cloud account belongs to, with everything in it (#19379): the one that found
//! it, until that one reads it no more and another does.
//!
//! Only its own connection writes what is known of a resource, and is asked about it: its health,
//! its live reads and its savings go through that connection. One that found an account and does
//! not read it any more would keep all of that as it was. The metrics that people added for a
//! resource of the account go along; those added for every resource of a type are the connection's.

use crate::cloud_connections::{
    add_cloud_added_metric, normalize_cloud_provider, read_cloud_added_metrics,
    to_stored_cloud_added_metrics, CloudAddedMetric, ADDED_METRIC_ALREADY_READ,
};
use crate::DomainError;
use chrono::{DateTime, Duration, Utc};
use ou_telemetry::discovery::cloud_account_reads::{
    account_reads_of, AccountReads, ACCOUNT_READS_KEY,
};
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// A connection that has not read an account for this long cannot any more. Every account of a
/// connection is read within it.
const NOT_READ_FOR: Duration = Duration::days(1);

/// A connection of the project, and what its reads can tell of its accounts.
#[derive(Debug, Clone, Default)]
struct Connection {
    id: Uuid,
    is_on: bool,
    /// When a read of it last went well.
    read_at: Option<DateTime<Utc>>,
    /// By the account's id, in lower case.
    accounts: BTreeMap<String, AccountReads>,
}

/// The accounts `reader` reads that `holder` does not read any more.
fn left_to(reader: &Connection, holder: &Connection, now: DateTime<Utc>) -> Vec<String> {
    let a_day_ago = now - NOT_READ_FOR;
    let is_left = |account_id: &str, read: &AccountReads| {
        if read.left_at.is_some() || read.last_read().is_none_or(|at| at < a_day_ago) {
            return false;
        }
        let held = holder.accounts.get(account_id);
        if !holder.is_on || held.is_some_and(|held| held.left_at.is_some()) {
            return true;
        }
        let last_read = match held {
            Some(held) => held.last_read(),
            // It has told of its accounts, and this is none of them.
            None if !holder.accounts.is_empty() => None,
            None => holder.read_at,
        };
        // After a pause of OneUptime itself, the holder has as long to come back to it.
        read.read_since.is_some_and(|since| since < a_day_ago)
            && last_read.is_none_or(|at| at < a_day_ago)
    };
    let accounts = reader.accounts.iter();
    accounts
        .filter(|(account_id, read)| is_left(account_id, read))
        .map(|(account_id, _)| account_id.clone())
        .collect()
}

/// The project's connections to the cloud `provider`.
async fn connections(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
) -> Result<Vec<Connection>, sqlx::Error> {
    type Row = (Uuid, String, bool, Option<DateTime<Utc>>, Option<Value>);
    let rows: Vec<Row> = sqlx::query_as(
        r#"SELECT "_id", COALESCE("provider", ''),
                  COALESCE("isEnabled", FALSE) AND "deletedAt" IS NULL, "lastSuccessfulPullAt",
                  "pullState" -> $2
           FROM "CloudConnection" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .bind(ACCOUNT_READS_KEY)
    .fetch_all(pool)
    .await?;
    let of_the_cloud = |row: &Row| normalize_cloud_provider(&row.1) == Some(provider);
    let connection_of = |(id, _, is_on, read_at, accounts): Row| {
        let state = Map::from_iter(accounts.map(|reads| (ACCOUNT_READS_KEY.to_string(), reads)));
        Connection {
            id,
            is_on,
            read_at,
            accounts: account_reads_of(&state),
        }
    };
    let rows = rows.into_iter().filter(of_the_cloud);
    Ok(rows.map(connection_of).collect())
}

/// Gives the connection the accounts it reads that others found and do not read any more, with
/// everything in them.
pub async fn take_over(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    provider: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let connections = connections(pool, project_id, provider).await?;
    let is_reader = |connection: &&Connection| connection.id == connection_id;
    let Some(reader) = connections.iter().find(is_reader) else {
        return Ok(());
    };
    for holder in connections.iter().filter(|held| held.id != connection_id) {
        let accounts = left_to(reader, holder, now);
        if accounts.is_empty() {
            continue;
        }
        let mut tx = pool.begin().await?;
        let resources: Vec<Uuid> = sqlx::query_scalar(
            r#"WITH accounts AS (
                   UPDATE "CloudAccount" SET "cloudConnectionId" = $1
                   WHERE "projectId" = $2 AND "provider" = $3 AND "cloudConnectionId" = $4
                     AND LOWER("accountId") = ANY($5::text[]) AND "deletedAt" IS NULL
               )
               UPDATE "CloudResource" SET "cloudConnectionId" = $1
               WHERE "projectId" = $2 AND "cloudProvider" = $3 AND "cloudConnectionId" = $4
                 AND LOWER("cloudAccountId") = ANY($5::text[]) AND "deletedAt" IS NULL
               RETURNING "_id""#,
        )
        .bind(connection_id)
        .bind(project_id)
        .bind(provider)
        .bind(holder.id)
        .bind(&accounts)
        .fetch_all(&mut *tx)
        .await?;
        if !resources.is_empty() {
            let resources = resources.iter().map(Uuid::to_string).collect();
            hand_on_added_metrics(&mut tx, holder.id, connection_id, &resources).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}

/// Hands the metrics that people added for `resources` on from one connection's list to the
/// other's, so that they go on being read.
async fn hand_on_added_metrics(
    tx: &mut PgConnection,
    holder: Uuid,
    reader: Uuid,
    resources: &HashSet<String>,
) -> Result<(), sqlx::Error> {
    let lists: Vec<(Uuid, Option<Value>)> = sqlx::query_as(
        r#"SELECT "_id", "addedMetrics" FROM "CloudConnection" WHERE "_id" IN ($1, $2)
           ORDER BY "_id" FOR UPDATE"#,
    )
    .bind(holder)
    .bind(reader)
    .fetch_all(&mut *tx)
    .await?;
    let list_of = |connection: Uuid| {
        let list = lists.iter().find(|(id, _)| *id == connection);
        read_cloud_added_metrics(list.and_then(|(_, list)| list.as_ref()))
    };
    let Some((held, read)) = handed_on(list_of(holder), list_of(reader), resources) else {
        return Ok(());
    };
    for (connection, metrics) in [(holder, held), (reader, read)] {
        sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "addedMetrics" = $2, "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1"#,
        )
        .bind(connection)
        .bind(to_stored_cloud_added_metrics(&metrics))
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// The lists `held` and `read` once the metrics added for one of `resources` went from the first
/// to the second. Nothing when there are none. One that the second has no room for stays.
fn handed_on(
    held: Vec<CloudAddedMetric>,
    mut read: Vec<CloudAddedMetric>,
    resources: &HashSet<String>,
) -> Option<(Vec<CloudAddedMetric>, Vec<CloudAddedMetric>)> {
    let is_handed_on = |metric: &CloudAddedMetric| {
        let resource = metric.cloud_resource_id.as_ref();
        metric.scope == "resource" && resource.is_some_and(|id| resources.contains(id))
    };
    let (handed, mut held): (Vec<_>, Vec<_>) = held.into_iter().partition(is_handed_on);
    if handed.is_empty() {
        return None;
    }
    for metric in handed {
        match add_cloud_added_metric(&read, metric.clone(), &[]) {
            Ok((_, with_it)) => read = with_it,
            // It reads the metric for every resource of the type.
            Err(DomainError::BadData(said)) if said == ADDED_METRIC_ALREADY_READ => {}
            Err(error) => {
                tracing::warn!(
                    "The added metric {} is not read any more, as its account went over to another cloud connection: {error}",
                    metric.key
                );
                held.push(metric);
            }
        }
    }
    Some((held, read))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_connections::CLOUD_MAX_ADDED_METRICS_PER_CONNECTION;
    use serde_json::json;

    /// A metric of virtual machines, added for the resource `of` or for each of them.
    fn added(name: &str, of: Option<&str>) -> CloudAddedMetric {
        let scope = of.map_or("type", |_| "resource");
        let metric = json!({
            "provider": "azure", "scope": scope, "resourceType": "microsoft.compute/virtualmachines",
            "cloudResourceId": of, "azureResourceId": of.map(|of| format!("/subscriptions/1/{of}")),
            "name": name, "aggregation": "Average", "grain": "PT1M", "unit": "Count",
        });
        read_cloud_added_metrics(Some(&json!([metric]))).swap_remove(0)
    }

    #[test]
    fn what_was_added_for_a_resource_goes_over_with_it() {
        let resources = HashSet::from(["vm-1".to_string(), "vm-2".to_string()]);
        let named = |list: &[CloudAddedMetric]| -> Vec<String> {
            let name = |metric: &CloudAddedMetric| {
                let of = metric.cloud_resource_id.as_deref();
                format!("{} {}", metric.name, of.unwrap_or("each"))
            };
            list.iter().map(name).collect()
        };
        let held = vec![
            added("Disk", Some("vm-1")),
            added("Swap", None),
            added("Disk", Some("vm-3")),
            added("Net", Some("vm-2")),
        ];

        // The other connection reads `Net` for every virtual machine already.
        let went = handed_on(held.clone(), vec![added("Net", None)], &resources);
        let (left, read) = went.unwrap_or_default();
        assert_eq!(named(&left), ["Swap each", "Disk vm-3"]);
        assert_eq!(named(&read), ["Net each", "Disk vm-1"]);

        // It has room for one more.
        let more = 1..CLOUD_MAX_ADDED_METRICS_PER_CONNECTION;
        let full: Vec<_> = more
            .map(|n| added("Disk", Some(&format!("other-{n}"))))
            .collect();
        let went = handed_on(held.clone(), full.clone(), &resources);
        let (left, read) = went.unwrap_or_default();
        assert_eq!(named(&left), ["Swap each", "Disk vm-3", "Net vm-2"]);
        assert_eq!(read.len(), CLOUD_MAX_ADDED_METRICS_PER_CONNECTION);

        let others = HashSet::from(["vm-4".to_string()]);
        assert!(handed_on(held, full, &others).is_none());
    }

    fn hour(hour: i64) -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + Duration::days(20_000) + Duration::hours(hour)
    }

    /// Account 1, read every hour from `since` to `at`.
    fn read(since: i64, at: i64) -> AccountReads {
        let mut account = AccountReads::default();
        for passed in since..=at {
            account.metrics_read(hour(passed));
        }
        account
    }

    fn connection(accounts: &[(&str, AccountReads)]) -> Connection {
        let accounts = accounts.iter().cloned();
        Connection {
            is_on: true,
            accounts: accounts.map(|(id, read)| (id.to_string(), read)).collect(),
            ..Connection::default()
        }
    }

    #[test]
    fn an_account_is_left_to_the_connection_that_reads_it() {
        let now = hour(100);
        let left = |reader: &Connection, holder: &Connection| left_to(reader, holder, now);
        let reader = connection(&[("1", read(0, 100)), ("2", read(0, 100))]);
        let since_an_hour = connection(&[("1", read(99, 100))]);

        // Both read it.
        let holder = connection(&[("1", read(0, 99)), ("2", read(0, 99))]);
        assert!(left(&reader, &holder).is_empty());
        // The holder is off, or its settings do not name the account any more.
        let off = Connection {
            is_on: false,
            ..holder.clone()
        };
        assert_eq!(left(&reader, &off), ["1", "2"]);
        assert_eq!(left(&since_an_hour, &off), ["1"]);
        let mut gone = read(0, 99);
        gone.left_at = Some(hour(100));
        let without_it = connection(&[("1", gone.clone()), ("2", read(0, 99))]);
        assert_eq!(left(&reader, &without_it), ["1"]);
        assert_eq!(left(&since_an_hour, &without_it), ["1"]);

        // It is refused the account for more than a day.
        let refused = connection(&[("1", read(0, 70)), ("2", read(0, 80))]);
        assert_eq!(left(&reader, &refused), ["1"]);
        // After a pause of both, whoever reads first does not take it.
        assert!(left(&since_an_hour, &refused).is_empty());

        // Only who reads it now is given it.
        let not_now = connection(&[("1", read(0, 70)), ("2", gone)]);
        assert!(left(&not_now, &off).is_empty());
    }

    #[test]
    fn what_a_connection_never_told_of_an_account_is_no_reading() {
        let now = hour(100);
        let reader = connection(&[("1", read(0, 100))]);
        // It tells of others alone.
        let of_another = connection(&[("2", read(0, 99))]);
        assert_eq!(left_to(&reader, &of_another, now), ["1"]);
        // It has told nothing yet: it reads what it may, unless no read went well for a day.
        let told_nothing = |read_at: Option<i64>| Connection {
            read_at: read_at.map(hour),
            ..connection(&[])
        };
        assert!(left_to(&reader, &told_nothing(Some(90)), now).is_empty());
        assert_eq!(left_to(&reader, &told_nothing(Some(70)), now), ["1"]);
        assert_eq!(left_to(&reader, &told_nothing(None), now), ["1"]);
    }
}
