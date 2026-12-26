//! When the last report or request of a monitor came, as those see it who read the monitor
//! through the API (`MonitorLatestArrivals.putOverRows`).
//!
//! The report of a server, and a request that says what the last one said, are written to the
//! monitor's row only every so often; the time each came is kept in the cache. The server's own
//! reads see the row as it is.

use crate::criteria::date_at;
use crate::heartbeat_state::{HeartbeatArrivalKind, MonitorHeartbeatState};
use crate::incoming_request::iso_time;
use chrono::{DateTime, Utc};
use ou_db_pg::PgRow;
use serde_json::{Map, Value};
use uuid::Uuid;

/// The column with the time of a server's last report.
const LAST_REPORT_AT: &str = "serverMonitorRequestReceivedAt";

/// The column with a monitor's last request, and the field of that with its time.
const LAST_REQUEST: &str = "incomingMonitorRequest";
const RECEIVED_AT: &str = "incomingRequestReceivedAt";

impl MonitorHeartbeatState {
    /// Puts the time that is kept over the one in each of `monitors`, where it is the later one:
    /// that of a server's last report, and that of the last request where the row holds one.
    /// Nothing else changes, nor a column that was not read. The cache is asked once for each of
    /// the two; what it does not answer leaves the rows as they are.
    pub async fn put_latest_arrivals_over(&self, monitors: &mut [PgRow]) {
        let reported = ids_of(monitors, |row| row.contains_key(LAST_REPORT_AT));
        let requested = ids_of(monitors, |row| {
            row.get(LAST_REQUEST).is_some_and(Value::is_object)
        });
        let (reports, requests) = tokio::join!(
            self.get_latest_arrivals(HeartbeatArrivalKind::ServerReport, &reported),
            self.get_latest_arrivals(HeartbeatArrivalKind::IncomingRequest, &requested),
        );
        for monitor in monitors {
            let Some(id) = id_of(monitor) else {
                continue;
            };
            if let Some(kept) = reports.get(&id) {
                put_over(monitor, LAST_REPORT_AT, *kept);
            }
            let request = monitor.get_mut(LAST_REQUEST);
            if let Some((request, kept)) = request
                .and_then(Value::as_object_mut)
                .zip(requests.get(&id))
            {
                put_over(request, RECEIVED_AT, *kept);
            }
        }
    }
}

fn id_of(monitor: &PgRow) -> Option<Uuid> {
    Uuid::parse_str(monitor.get("_id")?.as_str()?).ok()
}

/// The ids of the monitors that were read with what `has_it` looks for.
fn ids_of(monitors: &[PgRow], has_it: impl Fn(&PgRow) -> bool) -> Vec<Uuid> {
    let read = monitors.iter().filter(|monitor| has_it(monitor));
    read.filter_map(id_of).collect()
}

/// Puts `kept` over the time in `field` when that is earlier or none, in the form it has there.
fn put_over(within: &mut Map<String, Value>, field: &str, kept: DateTime<Utc>) {
    if date_at(within.get(field)).is_some_and(|written| written >= kept) {
        return;
    }
    let kept = Value::String(iso_time(kept));
    match within.get_mut(field) {
        Some(Value::Object(typed)) if typed.contains_key("_type") => {
            typed.insert("value".to_string(), kept);
        }
        _ => {
            within.insert(field.to_string(), kept);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heartbeat_state::HEARTBEAT_STATE_NAMESPACE;
    use async_trait::async_trait;
    use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
    use parking_lot::Mutex;
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration;

    const WRITTEN: &str = "2026-11-16T11:58:30.000Z";
    const CAME: &str = "2026-11-16T12:00:00.000Z";

    /// A cache that writes down how many keys it was asked for at once, and that can be away.
    struct Counted {
        kept: LocalCacheBackend,
        is_away: bool,
        asked: Mutex<Vec<usize>>,
    }

    #[async_trait]
    impl CacheBackend for Counted {
        async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
            self.kept.get(key).await
        }

        async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
            self.kept.set(key, value, ttl).await
        }

        async fn delete(&self, key: &str) -> Result<(), CacheError> {
            self.kept.delete(key).await
        }

        async fn get_many(&self, keys: &[String]) -> Result<Vec<Option<String>>, CacheError> {
            self.asked.lock().push(keys.len());
            if self.is_away {
                return Err(CacheError::Backend("away".to_string()));
            }
            self.kept.get_many(keys).await
        }
    }

    fn counted(is_away: bool) -> Arc<Counted> {
        Arc::new(Counted {
            kept: LocalCacheBackend::new(100),
            is_away,
            asked: Mutex::default(),
        })
    }

    fn at(time: &str) -> DateTime<Utc> {
        date_at(Some(&json!(time))).unwrap_or_default()
    }

    /// The row of a monitor that was read with these columns.
    fn row(id: Uuid, columns: Value) -> PgRow {
        let mut row = columns.as_object().cloned().unwrap_or_default();
        row.insert("_id".to_string(), json!(id));
        row
    }

    /// `columns` as somebody reads them of a monitor whose last report and last request came at
    /// these times.
    async fn read(columns: Value, report: Option<&str>, request: Option<&str>) -> Value {
        let state = MonitorHeartbeatState::with_cache(counted(false));
        let id = Uuid::new_v4();
        if let Some(report) = report {
            state.record_server_report(id, at(report)).await;
        }
        if let Some(request) = request {
            state.record_incoming_request(id, at(request)).await;
        }
        let mut rows = [row(id, columns)];
        state.put_latest_arrivals_over(&mut rows).await;
        let [mut row] = rows;
        row.remove("_id");
        Value::Object(row)
    }

    #[tokio::test]
    async fn a_server_is_shown_with_its_last_report() {
        let report = |at: Value| json!({ "serverMonitorRequestReceivedAt": at });
        for (written, came, shown) in [
            (json!(WRITTEN), Some(CAME), json!(CAME)),
            // PostgreSQL's own form of a time.
            (json!("2026-11-16T11:58:30+00:00"), Some(CAME), json!(CAME)),
            // The row has the later one, or there is no other.
            (json!(CAME), Some(WRITTEN), json!(CAME)),
            (json!(WRITTEN), None, json!(WRITTEN)),
            // The first report is not in the row yet.
            (Value::Null, Some(CAME), json!(CAME)),
            (Value::Null, None, Value::Null),
        ] {
            let read = read(report(written.clone()), came, None).await;
            assert_eq!(read, report(shown), "{written}, {came:?}");
        }
    }

    #[tokio::test]
    async fn a_request_is_shown_with_the_time_of_the_last_one() {
        let request = |received: Value| {
            json!({ "incomingMonitorRequest": {
                "incomingRequestReceivedAt": received,
                "requestMethod": "POST",
                "requestBody": { "status": "ok" },
            } })
        };
        let typed = |time: &str| json!({ "_type": "DateTime", "value": time });
        for (written, came, shown) in [
            (json!(WRITTEN), Some(CAME), json!(CAME)),
            (typed(WRITTEN), Some(CAME), typed(CAME)),
            (json!(CAME), Some(WRITTEN), json!(CAME)),
            (json!(WRITTEN), None, json!(WRITTEN)),
        ] {
            let read = read(request(written.clone()), None, came).await;
            assert_eq!(read, request(shown), "{written}, {came:?}");
        }
        // What came first is written at once, and nothing is made up before.
        let none = json!({ "incomingMonitorRequest": null });
        assert_eq!(read(none.clone(), None, Some(CAME)).await, none);
    }

    #[tokio::test]
    async fn a_report_is_no_request_and_no_column_is_added() {
        let both = |report: &str, request: &str| {
            json!({
                "serverMonitorRequestReceivedAt": report,
                "incomingMonitorRequest": { "incomingRequestReceivedAt": request },
            })
        };
        let shown = read(both(WRITTEN, WRITTEN), None, Some(CAME)).await;
        assert_eq!(shown, both(WRITTEN, CAME));
        let shown = read(both(WRITTEN, WRITTEN), Some(CAME), None).await;
        assert_eq!(shown, both(CAME, WRITTEN));
        let name = json!({ "name": "Shop" });
        assert_eq!(read(name.clone(), Some(CAME), Some(CAME)).await, name);
    }

    #[tokio::test]
    async fn a_list_asks_the_cache_once_for_each_of_the_two() {
        let columns = json!({
            "serverMonitorRequestReceivedAt": WRITTEN,
            "incomingMonitorRequest": { "incomingRequestReceivedAt": WRITTEN },
        });
        for is_away in [false, true] {
            let cache = counted(is_away);
            let state = MonitorHeartbeatState::with_cache(cache.clone());
            let of_columns = |columns: &Value| {
                let rows = (0..3).map(|_| row(Uuid::new_v4(), columns.clone()));
                rows.collect::<Vec<PgRow>>()
            };
            let read = of_columns(&columns);
            let mut shown = read.clone();
            state.put_latest_arrivals_over(&mut shown).await;
            assert_eq!(shown, read);
            assert_eq!(*cache.asked.lock(), [3, 3], "away: {is_away}");

            // Nothing is asked for a read without these columns.
            let mut names = of_columns(&json!({ "name": "Shop" }));
            state.put_latest_arrivals_over(&mut names).await;
            state.put_latest_arrivals_over(&mut []).await;
            assert_eq!(cache.asked.lock().len(), 2);
        }
    }

    #[tokio::test]
    async fn what_is_kept_and_is_no_time_is_not_shown() {
        let cache = counted(false);
        let state = MonitorHeartbeatState::with_cache(cache.clone());
        let id = Uuid::new_v4();
        let key = format!("{HEARTBEAT_STATE_NAMESPACE}:server-report-{id}");
        let ttl = Duration::from_secs(60);
        for kept in ["not a time", "", "0"] {
            let written = cache.set(&key, kept.to_string(), ttl).await;
            assert!(written.is_ok(), "{written:?}");
            let columns = json!({ "serverMonitorRequestReceivedAt": WRITTEN });
            let mut rows = [row(id, columns.clone())];
            state.put_latest_arrivals_over(&mut rows).await;
            assert_eq!(rows, [row(id, columns)], "{kept}");
        }
        assert_eq!(*cache.asked.lock(), [1, 1, 1]);
    }
}
