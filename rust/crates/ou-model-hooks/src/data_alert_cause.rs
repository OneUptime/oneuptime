//! One issue per cause: what is written down of a data monitor's alert (the shared part of Node's
//! `Common/Server/Utils/DataObservability/DataAlertCause.ts`).
//!
//! When a table is late, every table built from it is late too, and an alert for each would page
//! people for each of them. So a monitor of Data Observability finds out, before it opens an
//! alert, what the alert is about - a table, a pipeline or a whole data store - and whether an
//! alert on what that is built from is open already (`ou-monitor`'s `records::data_alerts`). It
//! hands both over with the alert's create ([`HandedOverDataAlert`]). Once the alert exists,
//! [`finish`] writes them down as its `DataAlert`, from which its page shows its data, its
//! lineage and its cause, and the page of its cause its downstream impact; says in its feed what
//! caused it; and puts it in the episode of its cause.
//!
//! Never in the way of the alert: what fails is logged.

use crate::alert_feed::{AlertFeedEventType, ALERT_FEED};
use crate::feed::{create_feed_item_once, FeedItem, GRAY_500};
use crate::resource_rules::{database, table};
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The attributes the metrics of Data Observability carry, which a monitor's query names what it
/// watches by.
const DATA_STORE_ID: &str = "oneuptime.data.store.id";
const DATA_PIPELINE_ID: &str = "oneuptime.data.pipeline.id";
const DATA_CHECK_ID: &str = "oneuptime.data.check.id";
/// "schema.table": what a data store's monitor groups by, one series for each table.
pub const DATA_TABLE_KEY: &str = "oneuptime.data.table.key";

/// The metrics that say how late a table is.
const LATENESS_METRICS: [&str; 2] = [
    "oneuptime.data.table.overdue_seconds",
    "oneuptime.data.table.seconds_since_change",
];

/// What the metric queries of a data monitor name (`DataAlertScope`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DataAlertScope {
    /// The data store.
    pub store_id: Option<Uuid>,
    /// The pipeline.
    pub pipeline_id: Option<Uuid>,
    /// The check on a table.
    pub check_id: Option<Uuid>,
    /// The one table of the data store.
    pub table_key: Option<String>,
    /// Whether they measure how late a table is.
    pub measures_lateness: bool,
}

/// What a typed value (`{ _type, value }`) holds.
fn unwrapped(value: &Value) -> &Value {
    value
        .get("value")
        .filter(|inner| inner.is_object())
        .unwrap_or(value)
}

fn read_id(value: Option<&Value>) -> Option<Uuid> {
    let text = value?.as_str()?;
    Uuid::try_parse(text).ok().filter(|_| text.len() == 36)
}

/// The table a series' labels, or the attributes of a query, name; none when they name no table
/// (`getSeriesTableKey`).
pub fn table_key(attributes: &Map<String, Value>) -> Option<&str> {
    let key = attributes.get(DATA_TABLE_KEY)?.as_str()?.trim();
    (!key.is_empty()).then_some(key)
}

impl DataAlertScope {
    /// Of a monitor with these steps: the first of its queries that names a data store, a pipeline
    /// or a check (`getDataAlertScope`). `None` for any other monitor.
    pub fn of_steps(monitor_steps: &Value) -> Option<Self> {
        let steps = unwrapped(monitor_steps)
            .get("monitorStepsInstanceArray")?
            .as_array()?;
        let queries = steps.iter().filter_map(|step| {
            unwrapped(step)
                .pointer("/metricMonitor/metricViewConfig/queryConfigs")?
                .as_array()
        });
        queries
            .flatten()
            .filter_map(|query| query.pointer("/metricQueryData/filterData")?.as_object())
            .find_map(Self::of_filter)
    }

    fn of_filter(filter: &Map<String, Value>) -> Option<Self> {
        let attributes = filter.get("attributes")?.as_object()?;
        let metric = filter.get("metricName").and_then(Value::as_str);
        let scope = Self {
            store_id: read_id(attributes.get(DATA_STORE_ID)),
            pipeline_id: read_id(attributes.get(DATA_PIPELINE_ID)),
            check_id: read_id(attributes.get(DATA_CHECK_ID)),
            table_key: table_key(attributes).map(str::to_string),
            measures_lateness: metric.is_some_and(|name| LATENESS_METRICS.contains(&name)),
        };
        let is_of_data =
            scope.store_id.is_some() || scope.pipeline_id.is_some() || scope.check_id.is_some();
        is_of_data.then_some(scope)
    }

    /// Whether they name a data store, and neither a pipeline nor a check.
    pub fn is_of_a_store(&self) -> bool {
        self.store_id.is_some() && self.pipeline_id.is_none() && self.check_id.is_none()
    }
}

/// What a data monitor's alert is about (`DataAlertSubject`): a table, with the data store it is
/// in; a pipeline; or a whole data store.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DataAlertSubject {
    /// The table.
    pub asset_id: Option<Uuid>,
    /// The pipeline.
    pub pipeline_id: Option<Uuid>,
    /// The data store.
    pub store_id: Option<Uuid>,
}

/// What a monitor hands over with a data alert's create (`monitorCreateAdditions.dataAlert`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HandedOverDataAlert {
    /// What the alert is about.
    pub subject: DataAlertSubject,
    /// The open alert on what that is built from.
    pub cause_alert_id: Option<Uuid>,
    /// Whether it opens like any other for all that: nobody was paged for its cause.
    pub is_paged_itself: bool,
    /// How long after the table's update was due the alert opens, when it is about that.
    pub detected_after_in_seconds: Option<i32>,
}

impl HandedOverDataAlert {
    /// As a create hands it over: Node's, with what it does not know beside.
    pub fn to_json(&self) -> Value {
        let mut data_alert = json!({
            "dataAssetId": self.subject.asset_id,
            "dataPipelineId": self.subject.pipeline_id,
            "dataStoreId": self.subject.store_id,
            "causeAlertId": self.cause_alert_id,
        });
        if self.is_paged_itself {
            data_alert["isPagedItself"] = json!(true);
        }
        if let Some(seconds) = self.detected_after_in_seconds {
            data_alert["detectedAfterInSeconds"] = json!(seconds);
        }
        data_alert
    }

    /// What a create handed over (`MonitorCreateAdditionsUtil`): `None` when it says nothing the
    /// alert is about.
    pub fn from_json(value: &Value) -> Option<Self> {
        let subject = DataAlertSubject {
            asset_id: read_id(value.get("dataAssetId")),
            pipeline_id: read_id(value.get("dataPipelineId")),
            store_id: read_id(value.get("dataStoreId")),
        };
        let seconds = value.get("detectedAfterInSeconds").and_then(Value::as_i64);
        (subject != DataAlertSubject::default()).then(|| Self {
            subject,
            cause_alert_id: read_id(value.get("causeAlertId")),
            is_paged_itself: value.get("isPagedItself") == Some(&Value::Bool(true)),
            detected_after_in_seconds: seconds.and_then(|seconds| i32::try_from(seconds).ok()),
        })
    }
}

/// The alert that caused another.
struct Cause {
    title: String,
    number: Option<String>,
    is_private: bool,
    episode_id: Option<Uuid>,
}

/// What an alert's feed says of its cause (`describeConsequence`). The title is placed as text: a
/// table's or a check's name is the project's own words, and its Markdown stays words. A private
/// alert is never named: whoever may read this alert reads its feed.
fn describe_consequence(cause: &Cause, is_paged_itself: bool) -> MarkdownText {
    const BUILT_FROM: &str = "is open on what this alert's table or pipeline is built from";
    const RECOVERS: &str = "It recovers on its own once its data does.";
    let rest = if is_paged_itself {
        format!(
            " {BUILT_FROM}. Nobody was paged for it, so this alert pages as any other does. {RECOVERS}"
        )
    } else {
        format!(" {BUILT_FROM}, so this alert started acknowledged: nobody is paged twice for one problem. {RECOVERS}")
    };
    if cause.is_private {
        let line = format!("**Caused upstream.** A private alert{rest}");
        return FeedMarkdown::template(&[&line], &[]);
    }
    let name = match &cause.number {
        Some(number) => format!("{number} {}", cause.title),
        None => cause.title.clone(),
    };
    FeedMarkdown::template(
        &["**Caused upstream.** Alert ", &rest],
        &[MarkdownArg::Text(&name)],
    )
}

/// Writes down what a new alert is about and what caused it, once: a create that goes on after its
/// server stopped finds what was written. Never fails: what goes wrong is logged. False when some of
/// it is left, and another try may do it.
pub async fn finish(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    data_alert: &HandedOverDataAlert,
) -> bool {
    let written = write_down(service, pool, project_id, alert_id, data_alert).await;
    if let Err(error) = &written {
        tracing::error!(%project_id, %alert_id, "Could not write down what a data alert is about: {error}");
    }
    let is_written = written.map_or_else(|error| error.is_refusal(), |()| true);
    let Some(cause_id) = data_alert.cause_alert_id else {
        return is_written;
    };
    let cause = match read_cause(pool, project_id, cause_id).await {
        Ok(Some(cause)) => cause,
        Ok(None) => return is_written,
        Err(error) => {
            tracing::error!(%project_id, %alert_id, "Could not read the cause of a data alert: {error}");
            return false;
        }
    };
    let said = describe_consequence(&cause, data_alert.is_paged_itself);
    create_feed_item_once(
        service,
        ALERT_FEED,
        FeedItem {
            record_id: alert_id.to_string(),
            project_id: project_id.to_string(),
            event_type: AlertFeedEventType::ROOT_CAUSE.as_str().to_string(),
            feed_info_in_markdown: said.into_string(),
            display_color: Some(GRAY_500.to_string()),
            ..FeedItem::default()
        },
    )
    .await;
    let Some(episode_id) = cause.episode_id else {
        return is_written;
    };
    match join_episode(service, project_id, alert_id, episode_id).await {
        Ok(()) => is_written,
        // It is in that episode already, or in another and the project allows only one.
        Err(DbError::BadData(why)) => {
            tracing::debug!(%project_id, %alert_id, "A data alert does not join the episode of its cause: {why}");
            is_written
        }
        Err(error) => {
            tracing::error!(%project_id, %alert_id, "Could not add a data alert to the episode of its cause: {error}");
            is_written && error.is_refusal()
        }
    }
}

async fn write_down(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    data_alert: &HandedOverDataAlert,
) -> Result<(), DbError> {
    let is_written: bool =
        sqlx::query_scalar(r#"SELECT EXISTS (SELECT 1 FROM "DataAlert" WHERE "alertId" = $1)"#)
            .bind(alert_id)
            .fetch_one(pool)
            .await
            .map_err(|error| database(&error))?;
    if is_written {
        return Ok(());
    }
    let mut row = PgRow::new();
    row.insert("projectId".to_string(), json!(project_id));
    row.insert("alertId".to_string(), json!(alert_id));
    let subject = data_alert.subject;
    for (column, id) in [
        ("dataAssetId", subject.asset_id),
        ("dataPipelineId", subject.pipeline_id),
        ("dataStoreId", subject.store_id),
        ("causeAlertId", data_alert.cause_alert_id),
    ] {
        if let Some(id) = id {
            row.insert(column.to_string(), json!(id));
        }
    }
    if let Some(seconds) = data_alert.detected_after_in_seconds {
        row.insert("detectedAfterInSeconds".to_string(), json!(seconds));
    }
    let create = CreateBy::new(row, InteractionProps::root());
    service.create_with(table("DataAlert")?, create).await?;
    Ok(())
}

async fn read_cause(
    pool: &PgPool,
    project_id: Uuid,
    cause_id: Uuid,
) -> Result<Option<Cause>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "title", "alertNumberWithPrefix", "alertEpisodeId",
                  COALESCE("isPrivate", FALSE) AS "isPrivate"
           FROM "Alert" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(cause_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let number: Option<String> = row.try_get("alertNumberWithPrefix")?;
    Ok(Some(Cause {
        title: row
            .try_get::<Option<String>, _>("title")?
            .unwrap_or_default(),
        number: number.filter(|number| !number.is_empty()),
        is_private: row.try_get("isPrivate")?,
        episode_id: row.try_get("alertEpisodeId")?,
    }))
}

/// Adds the alert to the episode as a person does it (`addAlertToEpisodeManually`).
async fn join_episode(
    service: &PgService,
    project_id: Uuid,
    alert_id: Uuid,
    episode_id: Uuid,
) -> Result<(), DbError> {
    let row = PgRow::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("alertId".to_string(), json!(alert_id)),
        ("alertEpisodeId".to_string(), json!(episode_id)),
        ("addedBy".to_string(), json!("manual")),
    ]);
    let create = CreateBy::new(row, InteractionProps::root());
    service
        .create_with(table("AlertEpisodeMember")?, create)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const STORE: &str = "11111111-1111-4111-8111-111111111111";
    const PIPELINE: &str = "22222222-2222-4222-8222-222222222222";
    const CHECK: &str = "33333333-3333-4333-8333-333333333333";

    fn id(text: &str) -> Option<Uuid> {
        Uuid::try_parse(text).ok()
    }

    /// The steps of a monitor with one query for each filter.
    fn steps(filters: &[Value]) -> Value {
        let queries: Vec<Value> = filters
            .iter()
            .map(|filter| json!({ "metricQueryData": { "filterData": filter } }))
            .collect();
        json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
            { "_type": "MonitorStep", "value": { "id": "s0" } },
            { "_type": "MonitorStep", "value": {
                "metricMonitor": { "metricViewConfig": { "queryConfigs": queries } }
            } },
        ] } })
    }

    #[test]
    fn a_data_monitor_is_about_what_its_queries_name() {
        let late = json!({
            "metricName": "oneuptime.data.table.overdue_seconds",
            "attributes": { DATA_STORE_ID: STORE },
        });
        let of_store = DataAlertScope {
            store_id: id(STORE),
            measures_lateness: true,
            ..DataAlertScope::default()
        };
        let of_other = json!({ "metricName": "cpu", "attributes": { "host.name": "db-1" } });
        let monitor = steps(&[json!({}), of_other.clone(), late]);
        assert_eq!(DataAlertScope::of_steps(&monitor), Some(of_store.clone()));
        assert!(of_store.is_of_a_store());
        // Also when the steps are not wrapped as a stored column wraps them.
        assert_eq!(DataAlertScope::of_steps(&monitor["value"]), Some(of_store));

        let of_table = json!({ "attributes": {
            DATA_STORE_ID: STORE, DATA_TABLE_KEY: " public.orders ",
        } });
        let scope = DataAlertScope::of_steps(&steps(&[of_table])).unwrap_or_default();
        assert_eq!(scope.table_key.as_deref(), Some("public.orders"));
        assert!(!scope.measures_lateness);

        // A check on a table of the data store is no monitor of the data store.
        let of_part = json!({ "attributes": { DATA_STORE_ID: STORE, DATA_CHECK_ID: CHECK } });
        let scope = DataAlertScope::of_steps(&steps(&[of_part])).unwrap_or_default();
        assert_eq!((scope.store_id, scope.check_id), (id(STORE), id(CHECK)));
        assert!(!scope.is_of_a_store());

        for (attribute, value, scope) in [
            (
                DATA_PIPELINE_ID,
                PIPELINE,
                DataAlertScope {
                    pipeline_id: id(PIPELINE),
                    ..DataAlertScope::default()
                },
            ),
            (
                DATA_CHECK_ID,
                CHECK,
                DataAlertScope {
                    check_id: id(CHECK),
                    ..DataAlertScope::default()
                },
            ),
        ] {
            let monitor = steps(&[json!({ "attributes": { attribute: value } })]);
            assert_eq!(DataAlertScope::of_steps(&monitor).as_ref(), Some(&scope));
            assert!(!scope.is_of_a_store());
        }

        for no_data_monitor in [
            Value::Null,
            json!({}),
            steps(&[]),
            steps(&[of_other]),
            steps(&[json!({ "attributes": { DATA_STORE_ID: "orders" } })]),
        ] {
            assert_eq!(DataAlertScope::of_steps(&no_data_monitor), None);
        }
    }

    #[test]
    fn a_table_is_the_series_that_names_it() {
        let key_of = |labels: Value| {
            let labels = labels.as_object().cloned().unwrap_or_default();
            table_key(&labels).map(str::to_string)
        };
        let named = json!({ DATA_TABLE_KEY: " public.orders " });
        assert_eq!(key_of(named).as_deref(), Some("public.orders"));
        for other in [
            json!({}),
            json!({ DATA_TABLE_KEY: "  " }),
            json!({ DATA_TABLE_KEY: 7 }),
            json!({ "host.name": "db-1" }),
        ] {
            assert_eq!(key_of(other), None);
        }
    }

    /// The first four are what a create that a Node server left behind carries.
    #[test]
    fn a_create_hands_over_what_its_alert_is_about() {
        let handed_over = HandedOverDataAlert {
            subject: DataAlertSubject {
                asset_id: id(CHECK),
                pipeline_id: None,
                store_id: id(STORE),
            },
            cause_alert_id: id(PIPELINE),
            ..HandedOverDataAlert::default()
        };
        let of_node = json!({
            "dataAssetId": CHECK, "dataPipelineId": null, "dataStoreId": STORE,
            "causeAlertId": PIPELINE,
        });
        assert_eq!(handed_over.to_json(), of_node);
        assert_eq!(HandedOverDataAlert::from_json(&of_node), Some(handed_over));

        let more = HandedOverDataAlert {
            is_paged_itself: true,
            detected_after_in_seconds: Some(300),
            ..handed_over
        };
        assert_eq!(HandedOverDataAlert::from_json(&more.to_json()), Some(more));

        for nothing in [
            Value::Null,
            json!("x"),
            json!({ "causeAlertId": PIPELINE }),
            json!({ "dataAssetId": "orders" }),
        ] {
            assert_eq!(HandedOverDataAlert::from_json(&nothing), None);
        }
    }

    #[test]
    fn the_feed_of_a_consequence_says_what_caused_it() {
        let cause = |title: &str, number: Option<&str>, is_private| Cause {
            title: title.to_string(),
            number: number.map(str::to_string),
            is_private,
            episode_id: None,
        };
        let said = |cause: &Cause, is_paged_itself| {
            describe_consequence(cause, is_paged_itself).into_string()
        };
        let late = cause("Table Is Late - public.raw_orders", Some("#41"), false);
        assert_eq!(
            said(&late, false),
            "**Caused upstream.** Alert #41 Table Is Late - public.raw_orders is open on what this alert's table or pipeline is built from, so this alert started acknowledged: nobody is paged twice for one problem. It recovers on its own once its data does."
        );
        assert_eq!(
            said(&late, true),
            "**Caused upstream.** Alert #41 Table Is Late - public.raw_orders is open on what this alert's table or pipeline is built from. Nobody was paged for it, so this alert pages as any other does. It recovers on its own once its data does."
        );
        let private = cause("Payroll Is Late", Some("#7"), true);
        for is_paged_itself in [false, true] {
            let line = said(&private, is_paged_itself);
            assert!(
                line.starts_with("**Caused upstream.** A private alert is open on what"),
                "{line}"
            );
            assert!(!line.contains("Payroll") && !line.contains("#7"), "{line}");
        }
        // A name's Markdown stays words: no link, nothing bold.
        let typed = cause("[orders](https://example.com) **now**", None, false);
        let words =
            "**Caused upstream.** Alert \\[orders\\](https://example.com) \\*\\*now\\*\\* is open";
        let line = said(&typed, false);
        assert!(line.starts_with(words), "{line}");
    }
}
