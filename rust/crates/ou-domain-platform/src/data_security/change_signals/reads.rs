//! What the change signals read: the cloud's changes that touch how a store is protected, the
//! stores of the project, and the responses on a store's timeline.

use super::event::{ResponseLink, SignalStore};
use crate::data_security::ai::input::effective_sensitivity_of;
use crate::data_security::cloud::runner::POSTURE_CHANGING_OPERATIONS;
use crate::data_security::exposure::changes::{
    attribute, read_posture_change, read_response_action_of_store_feed, snapshot_ids_of_posture,
    PostureChange, StoreForChange, CLOUD_SOURCE,
};
use crate::data_security::exposure::snapshots::SNAPSHOT_MAKING_OPERATIONS;
use crate::data_security::kinds::provider;
use crate::data_security::posture::Posture;
use crate::data_security::risk::Sensitivity;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ChParamType, ClickHouseClient,
    ParamOptions, QuerySettings, Statement,
};
use ou_domain_core::cloud_reads::changes::CLOUD_CHANGE_CLAIM;
use ou_domain_core::cloud_savings::aws::role_session_name;
use ou_telemetry::otlp_codec::TABLE_CHANGE_EVENT_V1;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The changes one statement reads (`MAX_POSTURE_CHANGES_PER_RUN`), and the statements of a run:
/// what is left out then is what arrived first, which earlier runs read.
const CHANGES_PAGE_SIZE: usize = 2000;
const MAX_CHANGE_PAGES: usize = 10;
/// The most projects a look for changes answers.
const MAX_PROJECTS: usize = 10_000;
/// The most lines of a store's timeline that are looked at for the response behind a change.
const MAX_FEED_LINES: i64 = 50;
/// How long before a change the line of the response that made it may be written, by the clocks,
/// and how long after (`RESPONSE_FEED_SLACK_BEFORE_MS`, `RESPONSE_FEED_WINDOW_AFTER_MS`).
const FEED_SLACK_BEFORE: Duration = Duration::minutes(2);
const FEED_WINDOW_AFTER: Duration = Duration::minutes(15);

/// The operations of AWS each response makes, as the account's activity log names them, of those
/// that are read (`DATA_SECURITY_RESPONSE_ACTION_AWS_OPERATIONS`).
const OPERATIONS_OF_RESPONSES: [(&str, &str); 5] = [
    ("Block public access", "s3:PutBucketPublicAccessBlock"),
    ("Revoke sharing", "rds:ModifyDBSnapshotAttribute"),
    ("Revoke sharing", "rds:ModifyDBClusterSnapshotAttribute"),
    ("Turn on versioning", "s3:PutBucketVersioning"),
    (
        "Turn on point-in-time recovery",
        "dynamodb:UpdateContinuousBackups",
    ),
];

fn settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(60),
        ..QuerySettings::background()
    }
}

/// Which changes of the cloud's log a statement is about.
struct Wanted<'a> {
    /// They happened since.
    happened_since: DateTime<Utc>,
    /// They reached OneUptime since, when that counts.
    arrived_since: Option<DateTime<Utc>>,
    operations: &'a [&'a str],
}

impl<'a> Wanted<'a> {
    /// The changes of a store's protection that arrived since: the log reaches OneUptime minutes
    /// after the fact, and what is told again up to three days later is no new change.
    fn arrived_since(since: DateTime<Utc>) -> Self {
        Self {
            happened_since: since - CLOUD_CHANGE_CLAIM,
            arrived_since: Some(since),
            operations: POSTURE_CHANGING_OPERATIONS,
        }
    }

    /// ` FROM ... WHERE ...` of them. A table's change that says it moved only its throughput is
    /// none: auto scaling makes them all day.
    fn push_to(&self, statement: &mut Statement, database: &str) {
        statement.push_sql(" FROM ");
        statement.push_identifier(database);
        statement.push_sql(".");
        statement.push_identifier(TABLE_CHANGE_EVENT_V1);
        statement.push_sql(" WHERE time >= ");
        statement.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(self.happened_since),
        );
        if let Some(arrived_since) = self.arrived_since {
            statement.push_sql(" AND createdAt >= ");
            statement.push_param(
                ChParamType::DateTime,
                format_clickhouse_datetime(arrived_since),
            );
        }
        statement.push_sql(" AND attributes[");
        statement.push_param(ChParamType::String, attribute::SOURCE);
        statement.push_sql("] = ");
        statement.push_param(ChParamType::String, CLOUD_SOURCE);
        statement.push_sql(" AND attributes[");
        statement.push_param(ChParamType::String, attribute::CLOUD_OPERATION);
        statement.push_sql("] IN ");
        let operations: Vec<String> = self
            .operations
            .iter()
            .map(|operation| (*operation).to_string())
            .collect();
        statement.push_text_array_param(&operations, ParamOptions::plain());
        statement.push_sql(" AND attributes[");
        statement.push_param(ChParamType::String, attribute::CLOUD_CHANGES_POSTURE);
        statement.push_sql("] != 'false' AND retentionDate >= now()");
    }
}

/// The projects with a change of a store's protection that arrived since `since`.
pub(super) async fn read_changed_projects(
    clickhouse: &ClickHouseClient,
    since: DateTime<Utc>,
) -> Result<Vec<Uuid>, String> {
    let mut statement = Statement::from_sql("SELECT DISTINCT projectId");
    Wanted::arrived_since(since).push_to(&mut statement, clickhouse.database());
    statement.push_sql(&format!(" LIMIT {MAX_PROJECTS}"));
    let rows = clickhouse
        .query_statement_json_values(&statement, &settings())
        .await
        .map_err(|error| format!("The projects whose cloud changed could not be read: {error}"))?;
    Ok(rows
        .iter()
        .filter_map(|row| Uuid::parse_str(row.get("projectId")?.as_str()?).ok())
        .collect())
}

/// The project's changes of a store's protection that arrived since `since`, the newest first
/// (`readPostureChanges`).
pub(super) async fn read_changes(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    since: DateTime<Utc>,
) -> Result<Vec<PostureChange>, String> {
    read_wanted(clickhouse, project_id, &Wanted::arrived_since(since)).await
}

/// The snapshots that were made in the time those changes happened in.
pub(super) async fn read_snapshot_makings(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    since: DateTime<Utc>,
) -> Result<Vec<PostureChange>, String> {
    let makings = Wanted {
        arrived_since: None,
        operations: &SNAPSHOT_MAKING_OPERATIONS,
        ..Wanted::arrived_since(since)
    };
    read_wanted(clickhouse, project_id, &makings).await
}

async fn read_wanted(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    wanted: &Wanted<'_>,
) -> Result<Vec<PostureChange>, String> {
    let mut changes = Vec::new();
    for page in 0..MAX_CHANGE_PAGES {
        let mut statement =
            Statement::from_sql("SELECT toUnixTimestamp64Milli(time) AS timeInMs, attributes");
        wanted.push_to(&mut statement, clickhouse.database());
        statement.push_sql(" AND projectId = ");
        statement.push_param(ChParamType::String, project_id.to_string());
        statement.push_sql(&format!(
            " ORDER BY createdAt DESC, time DESC, _id DESC LIMIT {CHANGES_PAGE_SIZE} OFFSET {}",
            page * CHANGES_PAGE_SIZE
        ));
        let rows = clickhouse
            .query_statement_json_values(&statement, &settings())
            .await
            .map_err(|error| format!("The project's cloud changes could not be read: {error}"))?;
        changes.extend(rows.iter().filter_map(read_posture_change));
        if rows.len() < CHANGES_PAGE_SIZE {
            return Ok(changes);
        }
    }
    tracing::warn!(
        %project_id,
        read = changes.len(),
        "DataSecurity: the project has more cloud changes than one run reads; the newest were read."
    );
    Ok(changes)
}

/// The project's stores on AWS, whose changes these are: all of them, not only the sensitive
/// ones, so a name two of them have is never taken for the one of them that is.
pub(super) async fn read_stores(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<SignalStore>, sqlx::Error> {
    sqlx::query(
        r#"SELECT "_id", "name", "storeKey", "kind", "sensitivity", "sensitivityOverride", "exposure",
                  "region", "configurationReadAt", "cloudResourceId", "providerResourceId",
                  "cloudAccountNumber", "cloudConnectionId",
                  jsonb_strip_nulls(jsonb_build_object(
                    'versioning', "posture"->'versioning', 'accessLogging', "posture"->'accessLogging',
                    'readAt', "posture"->'readAt', 'snapshotIds', "posture"->'snapshotIds',
                    'sharedSnapshotIds', "posture"->'sharedSnapshotIds')) AS "posture"
           FROM "DataStore"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = false AND "provider" = $2"#,
    )
    .bind(project_id)
    .bind(provider::AWS)
    .fetch_all(pool)
    .await?
    .iter()
    .map(store_of_row)
    .collect()
}

fn store_of_row(row: &PgRow) -> Result<SignalStore, sqlx::Error> {
    let text = |column: &str| row.try_get::<Option<String>, _>(column);
    let id = |column: &str| row.try_get::<Option<Uuid>, _>(column);
    let posture = Posture::of(row.try_get::<Option<Value>, _>("posture")?.as_ref());
    let sensitivity = effective_sensitivity_of(
        text("sensitivity")?.as_deref(),
        text("sensitivityOverride")?.as_deref(),
    );
    Ok(SignalStore {
        place: StoreForChange {
            id: row.try_get::<Uuid, _>("_id")?.to_string(),
            kind: text("kind")?.unwrap_or_default(),
            cloud_resource_id: id("cloudResourceId")?.map(|id| id.to_string()),
            provider_resource_id: text("providerResourceId")?,
            cloud_account_number: text("cloudAccountNumber")?,
            snapshot_ids: snapshot_ids_of_posture(&posture),
        },
        name: text("name")?.unwrap_or_default(),
        store_key: text("storeKey")?.unwrap_or_default(),
        sensitivity: Sensitivity::parse(&sensitivity).unwrap_or_default(),
        exposure: text("exposure")?.unwrap_or_default(),
        region: text("region")?.unwrap_or_default(),
        configuration_read_at: row.try_get("configurationReadAt")?,
        cloud_connection_id: id("cloudConnectionId")?,
        posture,
    })
}

/// A line of a store's timeline that a response wrote.
struct FeedLine {
    id: Uuid,
    markdown: String,
    at: DateTime<Utc>,
}

/// The response that made `change`, one OneUptime made itself in the session of the store's own
/// connection: the one line of the store's timeline that says so, of an action that changed the
/// store and makes this operation, written about when it happened (`pickDataStoreResponseLink`).
/// None when two could be it: a link to the wrong one would be worse.
fn response_of(
    change: &PostureChange,
    store: &SignalStore,
    lines: &[FeedLine],
) -> Option<ResponseLink> {
    let connection_id = store.cloud_connection_id?;
    if !change.made_by_one_uptime || change.actor != role_session_name(&connection_id.to_string()) {
        return None;
    }
    let changed_at = DateTime::from_timestamp_millis(change.time)?;
    let mut links = lines.iter().filter_map(|line| {
        let (action, has_changed) = read_response_action_of_store_feed(&line.markdown)?;
        let is_in_time =
            line.at >= changed_at - FEED_SLACK_BEFORE && line.at <= changed_at + FEED_WINDOW_AFTER;
        let makes_it = OPERATIONS_OF_RESPONSES.contains(&(action, change.operation.as_str()));
        (has_changed && is_in_time && makes_it).then_some(ResponseLink {
            action,
            feed_item_id: line.id,
        })
    });
    links.next().filter(|_| links.next().is_none())
}

/// A line of a store's timeline as it is kept: its id, what it says and when it was written.
type FeedRow = (Uuid, Option<String>, DateTime<Utc>);

/// [`response_of`] a change, the store's timeline read. One that cannot be read is logged: the
/// change is told as OneUptime's own all the same.
pub(super) async fn read_response_of(
    pool: &PgPool,
    project_id: Uuid,
    change: &PostureChange,
    store: &SignalStore,
) -> Option<ResponseLink> {
    let changed_at = DateTime::from_timestamp_millis(change.time)
        .filter(|_| change.made_by_one_uptime && store.cloud_connection_id.is_some())?;
    let store_id = Uuid::parse_str(&store.place.id).ok()?;
    let read: Result<Vec<FeedRow>, sqlx::Error> = sqlx::query_as(
        r#"SELECT "_id", "feedInfoInMarkdown", "createdAt"
           FROM "DataStoreFeed"
           WHERE "projectId" = $1 AND "dataStoreId" = $2
             AND "dataStoreFeedEventType" = 'ResponseActionTaken'
             AND "createdAt" BETWEEN $3 AND $4 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(store_id)
    .bind(changed_at - FEED_SLACK_BEFORE)
    .bind(changed_at + FEED_WINDOW_AFTER)
    .bind(MAX_FEED_LINES)
    .fetch_all(pool)
    .await;
    match read {
        Ok(rows) => {
            let lines: Vec<FeedLine> = rows
                .into_iter()
                .map(|(id, markdown, at)| FeedLine {
                    id,
                    markdown: markdown.unwrap_or_default(),
                    at,
                })
                .collect();
            response_of(change, store, &lines)
        }
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not read the responses of store {}: {error}",
                store.place.id
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::exposure::changes::{
        response_action_store_feed_markdown, RESPONSE_ACTIONS,
    };

    const CONNECTION: Uuid = Uuid::from_u128(1);
    const CHANGED_AT_MS: i64 = 1_793_101_200_000;

    fn own_change(operation: &str) -> PostureChange {
        PostureChange {
            time: CHANGED_AT_MS,
            operation: operation.to_string(),
            actor: role_session_name(&CONNECTION.to_string()),
            made_by_one_uptime: true,
            ..PostureChange::default()
        }
    }

    /// The line a response wrote, so many seconds after the change.
    fn line(id: u128, action: &str, has_changed: bool, seconds_after: i64) -> FeedLine {
        FeedLine {
            id: Uuid::from_u128(id),
            markdown: response_action_store_feed_markdown(action, has_changed, "Done.")
                .into_string(),
            at: DateTime::from_timestamp_millis(CHANGED_AT_MS + seconds_after * 1000)
                .unwrap_or_default(),
        }
    }

    #[test]
    fn a_change_oneuptime_made_is_of_the_one_response_that_makes_such_a_change_then() {
        let store = SignalStore {
            cloud_connection_id: Some(CONNECTION),
            ..SignalStore::default()
        };
        let blocked = own_change("s3:PutBucketPublicAccessBlock");
        let of = |change: &PostureChange, lines: &[FeedLine]| {
            response_of(change, &store, lines)
                .map(|link| (link.action, link.feed_item_id.as_u128()))
        };
        let block = |id: u128, seconds: i64| line(id, "Block public access", true, seconds);

        assert_eq!(
            of(
                &blocked,
                &[
                    line(1, "Turn on versioning", true, 1),
                    block(2, 3),
                    // Said before, and long after.
                    block(3, -600),
                    block(4, 3600),
                    // It found nothing to change.
                    line(5, "Block public access", false, 2),
                ]
            ),
            Some(("Block public access", 2))
        );
        // Two could be it.
        assert_eq!(of(&blocked, &[block(2, 3), block(3, 60)]), None);
        assert_eq!(of(&blocked, &[]), None);
        assert_eq!(
            of(
                &own_change("rds:ModifyDBClusterSnapshotAttribute"),
                &[line(6, "Revoke sharing", true, 0)]
            ),
            Some(("Revoke sharing", 6))
        );

        // Somebody else's, and one in the session of another connection.
        let a_person_s = PostureChange {
            made_by_one_uptime: false,
            ..blocked.clone()
        };
        assert_eq!(of(&a_person_s, &[block(2, 3)]), None);
        let another_s = PostureChange {
            actor: role_session_name(&Uuid::from_u128(9).to_string()),
            ..blocked
        };
        assert_eq!(of(&another_s, &[block(2, 3)]), None);
    }

    #[test]
    fn a_response_is_looked_for_by_its_name_and_by_an_operation_that_is_read() {
        for (action, operation) in OPERATIONS_OF_RESPONSES {
            assert!(RESPONSE_ACTIONS.contains(&action), "{action}");
            assert!(
                POSTURE_CHANGING_OPERATIONS.contains(&operation),
                "{operation}"
            );
        }
    }
}
