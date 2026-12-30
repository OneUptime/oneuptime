//! OneUptime looks by the clock whether an email, a request, the report of a server or the poll of
//! a device did not come. Such a look closes what silence opened and nothing else (#18653): what an
//! email, a request, a report or a poll opened stays until the next one says that it is over.

use super::records::{records_on, seed_monitor, seed_project, Node, StandIns, Statuses};
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::{MonitorStatusWriter, PgMonitorEvaluator};
use ou_monitor::incoming_request::INCOMING_REQUEST;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestError = Box<dyn Error>;
type TestResult = Result<(), TestError>;

/// A criteria by its name: the status it sets, and the filters, which are all to be met. It opens
/// an incident unless it sets the monitor online.
type Criteria = (&'static str, &'static str, Value);

/// A monitor that is judged on what comes and on what does not.
struct Watched {
    _database: TestPgDatabase,
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
    monitor_type: &'static str,
    id: Uuid,
    statuses: Arc<Statuses>,
    status_names: HashMap<String, &'static str>,
    started: DateTime<Utc>,
}

impl Watched {
    async fn new(
        monitor_type: &'static str,
        criteria: &[Criteria],
    ) -> Result<Option<Self>, TestError> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let node = Node::load()?;
        seed_project(&pool, &node, node.scenario("offline-opens")?).await?;
        let (online, offline) = (node.id("online")?, node.id("offline")?);
        let degraded = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus"
                 ("_id", "version", "projectId", "name", "slug", "color", "priority")
               SELECT $1, 1, "projectId", 'degraded', 'degraded', '#ffff00', 2
               FROM "MonitorStatus" WHERE "_id" = $2"#,
        )
        .bind(degraded)
        .bind(online)
        .execute(&pool)
        .await?;
        let ids = HashMap::from([
            ("online", online),
            ("degraded", degraded),
            ("offline", offline),
        ]);
        let severity = node.id("sevHigh")?;
        let criteria: Vec<Value> = criteria
            .iter()
            .map(|(name, status, filters)| {
                json!({
                    "id": name,
                    "name": name,
                    "filterCondition": "All",
                    "filters": filters,
                    "changeMonitorStatus": true,
                    "monitorStatusId": ids[status],
                    "createIncidents": *status != "online",
                    "incidents": [{
                        "id": format!("{name}-incident"),
                        "title": name,
                        "description": name,
                        "incidentSeverityId": severity,
                        "autoResolveIncident": true
                    }]
                })
            })
            .collect();
        let criteria: Vec<&Map<String, Value>> =
            criteria.iter().filter_map(Value::as_object).collect();
        let steps = node.steps_with(&criteria, Some(json!(online)));
        let id = Uuid::new_v4();
        seed_monitor(&pool, &node, id, "Shop", &steps, online).await?;
        sqlx::query(r#"UPDATE "Monitor" SET "monitorType" = $2 WHERE "_id" = $1"#)
            .bind(id)
            .bind(monitor_type)
            .execute(&pool)
            .await?;
        let statuses = Statuses::at(online);
        let evaluator = PgMonitorEvaluator::new(
            pool.clone(),
            statuses.clone(),
            records_on(&pool, &StandIns::new(&pool), &EnvSource::new())?,
            Arc::new(LocalCacheBackend::new(100)),
        );
        Ok(Some(Self {
            _database: database,
            pool,
            evaluator,
            monitor_type,
            id,
            statuses,
            status_names: ids
                .into_iter()
                .map(|(name, id)| (id.to_string(), name))
                .collect(),
            started: Utc::now(),
        }))
    }

    fn at(&self, minute: i64) -> DateTime<Utc> {
        self.started + Duration::minutes(minute)
    }

    /// The criteria whose incidents are open, and the monitor's status, once `check` was judged at
    /// this minute.
    async fn after(&self, minute: i64, mut check: Value) -> Result<String, TestError> {
        let at = self.at(minute);
        check["monitorId"] = json!(self.id);
        let judge = &self.evaluator;
        match self.monitor_type {
            monitor_type::INCOMING_EMAIL => judge.evaluate_incoming_email(&check, None, at).await?,
            monitor_type::SERVER => judge.evaluate_server_monitor(&check, None, at).await?,
            monitor_type::NETWORK_DEVICE => judge.evaluate_network_device(&check, at).await?,
            _ => judge.evaluate_incoming_request(&check, None, at).await?,
        };
        let open: Vec<String> = sqlx::query_scalar(
            r#"SELECT i."createdCriteriaId" FROM "Incident" i
               JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
               WHERE NOT s."isResolvedState" ORDER BY 1"#,
        )
        .fetch_all(&self.pool)
        .await?;
        let status = self.statuses.current_status("").await?;
        let status = status.and_then(|status| self.status_names.get(&status).copied());
        Ok(format!("{}: {}", status.unwrap_or("?"), open.join(", ")))
    }

    /// The criteria of every incident there ever was.
    async fn opened(&self) -> Result<Vec<String>, TestError> {
        let criteria = r#"SELECT "createdCriteriaId" FROM "Incident" ORDER BY 1"#;
        Ok(sqlx::query_scalar(criteria).fetch_all(&self.pool).await?)
    }

    fn email(&self, minute: i64, body: &str) -> Value {
        json!({
            "emailSubject": "Nightly backup",
            "emailFrom": "backups@example.com",
            "emailBody": body,
            "emailReceivedAt": self.at(minute),
        })
    }

    /// The look for missing email at this minute, with the last one that came.
    fn no_email(&self, minute: i64, mut last: Value) -> Value {
        last["onlyCheckForIncomingEmailReceivedAt"] = json!(true);
        last["checkedAt"] = json!(self.at(minute));
        last
    }

    fn request(&self, minute: i64, status: &str) -> Value {
        json!({
            "incomingRequestReceivedAt": self.at(minute),
            "requestBody": { "status": status },
            "requestHeaders": {},
        })
    }

    fn no_request(&self, minute: i64, mut last: Value) -> Value {
        last["onlyCheckForIncomingRequestReceivedAt"] = json!(true);
        last["checkedAt"] = json!(self.at(minute));
        last
    }

    fn report(&self, minute: i64, disk: u32) -> Value {
        let disk = json!({ "diskPath": "/", "percentUsed": disk });
        json!({
            "requestReceivedAt": self.at(minute),
            "hostname": "db-1",
            "basicInfrastructureMetrics": { "diskMetrics": [disk] },
        })
    }

    fn no_report(&self, minute: i64, last: i64) -> Value {
        json!({
            "onlyCheckRequestReceivedAt": true,
            "requestReceivedAt": self.at(last),
            "hostname": "db-1",
            "timeNow": self.at(minute),
        })
    }
}

fn body(filter_type: &str) -> Value {
    json!([{ "checkOn": "Email Body", "filterType": filter_type, "value": "error" }])
}

fn email_received(filter_type: &str, minutes: u32) -> Value {
    json!({ "checkOn": "Email Received", "filterType": filter_type, "value": minutes })
}

/// The criteria that a new Incoming Email monitor has, and one for missing email.
fn email_criteria() -> [Criteria; 3] {
    let late = json!([email_received("Not Recieved In Minutes", 60)]);
    [
        ("error", "offline", body("Contains")),
        ("fine", "online", body("Not Contains")),
        ("late", "offline", late),
    ]
}

#[tokio::test]
async fn a_look_for_missing_email_leaves_what_an_email_opened_to_the_next_one() -> TestResult {
    let mut late_first = email_criteria();
    late_first.rotate_right(1);
    for criteria in [email_criteria(), late_first] {
        let monitor =
            ou_testkit::or_skip!(Watched::new(monitor_type::INCOMING_EMAIL, &criteria).await?);
        let failed = monitor.email(0, "It ended with an error.");
        assert_eq!(monitor.after(0, failed.clone()).await?, "offline: error");
        for minute in [1, 2] {
            let look = monitor.no_email(minute, failed.clone());
            assert_eq!(monitor.after(minute, look).await?, "offline: error");
        }
        // Silence opens its own beside it, once.
        for minute in [61, 62] {
            let look = monitor.no_email(minute, failed.clone());
            assert_eq!(monitor.after(minute, look).await?, "offline: error, late");
        }
        // Another error ends the silence, and a good email both.
        let failed = monitor.email(70, "Another error.");
        assert_eq!(monitor.after(70, failed).await?, "offline: error");
        let done = monitor.email(71, "Done.");
        assert_eq!(monitor.after(71, done).await?, "online: ");
        assert_eq!(monitor.opened().await?, ["error", "late"]);
    }
    Ok(())
}

/// The monitor of the guide's third example says at each look that an email came in time.
#[tokio::test]
async fn an_email_that_came_in_time_does_not_end_what_it_opened() -> TestResult {
    let [error, _, late] = email_criteria();
    let arrived = json!([email_received("Recieved In Minutes", 60)]);
    let criteria = [error, late, ("arrived", "online", arrived)];
    let monitor =
        ou_testkit::or_skip!(Watched::new(monitor_type::INCOMING_EMAIL, &criteria).await?);
    let failed = monitor.email(0, "It ended with an error.");
    assert_eq!(monitor.after(0, failed.clone()).await?, "offline: error");
    let look = monitor.no_email(1, failed);
    assert_eq!(monitor.after(1, look).await?, "offline: error");
    let done = monitor.email(5, "Done.");
    assert_eq!(monitor.after(5, done).await?, "online: ");
    Ok(())
}

#[tokio::test]
async fn missing_email_takes_a_monitor_down_whose_last_email_was_fine() -> TestResult {
    let monitor =
        ou_testkit::or_skip!(Watched::new(monitor_type::INCOMING_EMAIL, &email_criteria()).await?);
    let done = monitor.email(0, "Done.");
    assert_eq!(monitor.after(0, done.clone()).await?, "online: ");
    for (minute, expected) in [
        (1, "online: "),
        (61, "offline: late"),
        (62, "offline: late"),
    ] {
        let look = monitor.no_email(minute, done.clone());
        assert_eq!(monitor.after(minute, look).await?, expected);
    }
    let done = monitor.email(70, "Done.");
    assert_eq!(monitor.after(70, done).await?, "online: ");
    Ok(())
}

#[tokio::test]
async fn a_criteria_on_an_email_and_on_its_time_ends_with_either() -> TestResult {
    let received = email_received("Recieved In Minutes", 10);
    let recent_error = json!([received, body("Contains")[0]]);
    let criteria = [("recent error", "offline", recent_error)];
    let monitor =
        ou_testkit::or_skip!(Watched::new(monitor_type::INCOMING_EMAIL, &criteria).await?);
    let failed = monitor.email(0, "It ended with an error.");
    assert_eq!(
        monitor.after(0, failed.clone()).await?,
        "offline: recent error"
    );
    for (minute, expected) in [(5, "offline: recent error"), (11, "online: ")] {
        let look = monitor.no_email(minute, failed.clone());
        assert_eq!(monitor.after(minute, look).await?, expected);
    }
    let failed = monitor.email(20, "An error.");
    assert_eq!(monitor.after(20, failed).await?, "offline: recent error");
    let done = monitor.email(21, "Done.");
    assert_eq!(monitor.after(21, done).await?, "online: ");
    Ok(())
}

fn full(disk_path: &str) -> Value {
    json!([{
        "checkOn": "Disk Usage (in %)", "filterType": "Greater Than", "value": 90,
        "serverMonitorOptions": { "diskPath": disk_path }
    }])
}

/// The disk may be why the server stopped. It is down all the same.
#[tokio::test]
async fn a_silent_server_keeps_what_its_last_report_opened() -> TestResult {
    let is_online =
        |filter_type: &str| json!([{ "checkOn": "Is Online", "filterType": filter_type }]);
    for disk_path in ["/", "*"] {
        let disk_first = [
            ("disk", "degraded", full(disk_path)),
            ("silent", "offline", is_online("False")),
            ("up", "online", is_online("True")),
        ];
        let mut silent_first = disk_first.clone();
        silent_first.swap(0, 1);
        for criteria in [disk_first, silent_first] {
            let monitor =
                ou_testkit::or_skip!(Watched::new(monitor_type::SERVER, &criteria).await?);
            let report = monitor.report(0, 95);
            assert_eq!(monitor.after(0, report).await?, "degraded: disk");
            for minute in [4, 5] {
                let look = monitor.no_report(minute, 0);
                assert_eq!(monitor.after(minute, look).await?, "offline: disk, silent");
            }
            let report = monitor.report(10, 95);
            assert_eq!(monitor.after(10, report).await?, "degraded: disk");
            let report = monitor.report(11, 40);
            assert_eq!(monitor.after(11, report).await?, "online: ");
            assert_eq!(monitor.opened().await?, ["disk", "silent"]);
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_server_is_not_back_while_it_may_still_be_silent() -> TestResult {
    let is_online = |filter_type: &str| {
        json!([{
            "checkOn": "Is Online", "filterType": filter_type, "evaluateOverTime": true,
            "evaluateOverTimeOptions": {
                "timeValueInMinutes": 10, "evaluateOverTimeType": "All Values"
            }
        }])
    };
    let criteria = [
        ("disk", "degraded", full("/")),
        ("silent", "offline", is_online("False")),
        ("up", "online", is_online("True")),
    ];
    let monitor = ou_testkit::or_skip!(Watched::new(monitor_type::SERVER, &criteria).await?);
    let report = monitor.report(0, 95);
    assert_eq!(monitor.after(0, report).await?, "degraded: disk");
    for (minute, expected) in [(4, "degraded: disk"), (11, "offline: disk, silent")] {
        let look = monitor.no_report(minute, 0);
        assert_eq!(monitor.after(minute, look).await?, expected);
    }
    Ok(())
}

/// A look for missing requests reads the last one again.
#[tokio::test]
async fn missing_requests_leave_what_the_last_one_opened_to_the_next() -> TestResult {
    let body = |filter_type: &str| json!([{ "checkOn": "Request Body", "filterType": filter_type, "value": "error" }]);
    let late = json!([{
        "checkOn": "Incoming Request", "filterType": "Not Recieved In Minutes", "value": 10
    }]);
    let criteria = [
        ("late", "offline", late),
        ("error", "degraded", body("Contains")),
        ("fine", "online", body("Not Contains")),
    ];
    let monitor = ou_testkit::or_skip!(Watched::new(INCOMING_REQUEST, &criteria).await?);
    let failed = monitor.request(0, "error");
    assert_eq!(monitor.after(0, failed.clone()).await?, "degraded: error");
    let looks = [
        (1, "degraded: error"),
        (11, "offline: error, late"),
        (12, "offline: error, late"),
    ];
    for (minute, expected) in looks {
        let look = monitor.no_request(minute, failed.clone());
        assert_eq!(monitor.after(minute, look).await?, expected);
    }
    let failed = monitor.request(20, "error");
    assert_eq!(monitor.after(20, failed).await?, "degraded: error");
    let done = monitor.request(21, "done");
    assert_eq!(monitor.after(21, done).await?, "online: ");
    assert_eq!(monitor.opened().await?, ["error", "late"]);
    Ok(())
}

/// Whether nobody polls the device any more or it does not answer: how its port is, nobody knows.
#[tokio::test]
async fn a_device_that_is_not_heard_of_keeps_what_its_last_poll_opened() -> TestResult {
    let is_online = |filter_type: &str| json!([{ "checkOn": "SNMP Device Is Online", "filterType": filter_type }]);
    let poll = |is_port_up: bool| {
        let port = json!({
            "name": "Gi1/0/1", "isAdministrativelyUp": true, "isOperationallyUp": is_port_up
        });
        json!({
            "isOnline": true,
            "pingResponse": { "isReachable": true, "packetLossPercent": 0 },
            "snmpResponse": { "isOnline": true, "interfaces": [port] },
        })
    };
    let ping = json!({ "isReachable": false, "packetLossPercent": 100 });
    let not_polled = json!({ "isOnline": false, "isStalePoll": true, "pingResponse": ping });
    let no_answer = json!({
        "isOnline": false, "pingResponse": ping, "snmpResponse": { "isOnline": false }
    });
    for port in ["Gi1/0/1", "*"] {
        let port = json!([{
            "checkOn": "SNMP Interface Is Down", "filterType": "True",
            "snmpMonitorOptions": { "interfaceName": port }
        }]);
        let port_first = [
            ("port", "degraded", port),
            ("unreachable", "offline", is_online("False")),
            ("up", "online", is_online("True")),
        ];
        let mut unreachable_first = port_first.clone();
        unreachable_first.swap(0, 1);
        for criteria in [port_first, unreachable_first] {
            let monitor =
                ou_testkit::or_skip!(Watched::new(monitor_type::NETWORK_DEVICE, &criteria).await?);
            assert_eq!(monitor.after(0, poll(false)).await?, "degraded: port");
            for (minute, silent) in [(5, &no_answer), (30, &not_polled)] {
                let after = monitor.after(minute, silent.clone()).await?;
                assert_eq!(after, "offline: port, unreachable");
            }
            assert_eq!(monitor.after(40, poll(false)).await?, "degraded: port");
            assert_eq!(monitor.after(41, poll(true)).await?, "online: ");
            assert_eq!(monitor.opened().await?, ["port", "unreachable"]);
        }
    }
    Ok(())
}
