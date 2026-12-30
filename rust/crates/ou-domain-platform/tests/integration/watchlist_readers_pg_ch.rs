//! A watchlist holds the same for whoever reads it (#17418): the search on events, a hunt, a
//! Security Events monitor and a detection rule are asked about the same values and the same
//! events, "is on the list" and "is not", each by the code its product runs.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::reads::count_rows_as;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient, QuerySettings,
    Statement,
};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_hunts::hunt::SecurityHuntFilters;
use ou_domain_platform::security_hunts::search::{build_security_hunt_query, HuntRead};
use ou_domain_platform::sigma_clickhouse::compile;
use ou_monitor::evaluator::{
    EvaluationError, MonitorStatusWriter, PgMonitorEvaluator, StatusChange, StatusWrite,
};
use ou_monitor::records::MonitorRecords;
use ou_monitor::telemetry_monitor::TelemetryMonitorEvaluator;
use ou_security::sigma::parse_definition;
use ou_security_rules::reader::RuleReader;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// What a list of a kind holds, what an event has, and whether that is on the list.
const VALUES: [(&str, &str, &str, bool); 25] = [
    ("User", r"CORP\svc_*", r"CORP\svc_backup", true),
    ("User", r"CORP\svc_*", r"corp\SVC_Backup", true),
    ("User", r"CORP\svc_*", "CORPsvc_backup", false),
    ("User", r"CORP\svc_*", r"CORP\svc-backup", false),
    ("User", r"CORP\ann", r"corp\ann", true),
    (
        "Process",
        r"C:\Users\*\AppData\*.exe",
        r"C:\Users\ann\AppData\evil.exe",
        true,
    ),
    (
        "Process",
        r"C:\Users\*\AppData\*.exe",
        r"C:\Users\ann\Desktop\evil.exe",
        false,
    ),
    ("Process", r"*\evil.exe", r"C:\Temp\evil.exe", true),
    ("Process", r"*\evil.exe", r"C:\Temp\notevil.exe", false),
    ("Process", r"C:\Temp\*", r"C:\Temp\evil.exe", true),
    // Only the star stands for something else.
    (
        "URL",
        "https://evil.example/login?id=*",
        "https://evil.example/login?id=7",
        true,
    ),
    (
        "URL",
        "https://evil.example/login?id=*",
        "https://evil.example/loginXid=7",
        false,
    ),
    ("User", "who?", "who?", true),
    ("User", "who?", "whom", false),
    ("Other", "100%*", "100% sure", true),
    ("Other", "100%*", "100 sure", false),
    ("User", "\"ann\"", "\"ann\"", true),
    ("User", "\"ann\"", "ann", false),
    ("User", "Jürgen*", "JÜRGEN.K", true),
    ("User", "*", "ann", false),
    ("IP Address", "10.0.0.0/8", "10.1.2.3", true),
    ("IP Address", "10.0.0.0/8", "11.1.2.3", false),
    ("IP Address", "10.0.0.0/8", "", false),
    ("IP Address", "10.1.*", "10.1.2.3", true),
    // A range is one only on a list of addresses.
    ("User", "10.0.0.0/8", "10.1.2.3", false),
];

/// An address of a threat intel feed, from and until when it is valid in days from now, whether
/// the feed took it back, and whether it is on the list that follows the feed.
const INDICATORS: [(&str, i64, i64, bool, bool); 4] = [
    ("203.0.113.1", -2, 2, false, true),
    ("203.0.113.2", 7, 9, false, false),
    ("203.0.113.3", -9, -7, false, false),
    ("203.0.113.4", -2, 2, true, false),
];

/// An event, a list, and whether what the event has is on it.
#[derive(Debug)]
struct Case {
    list: String,
    column: &'static str,
    has: &'static str,
    is_on_list: bool,
    /// What tells the event from those of the other cases.
    host: String,
    source: Uuid,
}

impl Case {
    fn new(number: usize, list: String, (kind, has): (&str, &'static str), is_on: bool) -> Self {
        let is_address = kind == "IP Address";
        Self {
            list,
            column: if is_address {
                "principalIp"
            } else {
                "principalUser"
            },
            has,
            is_on_list: is_on,
            host: format!("host-{number:02}"),
            source: Uuid::new_v4(),
        }
    }

    /// The field as somebody types it into a search or a rule.
    fn typed(&self, in_a_rule: bool) -> &'static str {
        match (self.column, in_a_rule) {
            ("principalIp", true) => "src_ip",
            ("principalIp", false) => "ip",
            _ => "user",
        }
    }
}

/// Monitors here change no status.
#[derive(Debug)]
struct NoStatuses;

#[async_trait]
impl MonitorStatusWriter for NoStatuses {
    async fn current_status(&self, _monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        Ok(None)
    }

    async fn last_status(&self, _monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        Ok(None)
    }

    async fn change_status(&self, _change: StatusChange) -> Result<StatusWrite, EvaluationError> {
        Ok(StatusWrite::Written)
    }
}

/// The project whose lists and events are read.
struct Readers {
    pool: PgPool,
    ch: ClickHouseClient,
    project: Uuid,
    now: DateTime<Utc>,
    monitors: TelemetryMonitorEvaluator,
}

impl Readers {
    fn new(pool: PgPool, ch: ClickHouseClient) -> Self {
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let evaluator = PgMonitorEvaluator::new(
            pool.clone(),
            Arc::new(NoStatuses),
            MonitorRecords::new(pool.clone(), service, &EnvSource::new()),
            Arc::new(LocalCacheBackend::new(100)),
        );
        Self {
            monitors: TelemetryMonitorEvaluator::new(pool.clone(), ch.clone(), evaluator),
            pool,
            ch,
            project: Uuid::new_v4(),
            now: Utc::now(),
        }
    }

    async fn count(&self, query: Map<String, Value>) -> TestResult<u64> {
        let props = InteractionProps {
            tenant_id: Some(self.project.to_string()),
            ..InteractionProps::root()
        };
        let table = "SecurityEventItemV1";
        let events = count_rows_as(&self.ch, &self.pool, &props, table, query, true).await;
        Ok(events.map_err(|error| format!("{error:?}"))?)
    }

    /// The query the Events page sends.
    async fn search(&self, case: &Case, is_on: bool) -> TestResult<u64> {
        let operator = if is_on {
            "OnWatchlist"
        } else {
            "NotOnWatchlist"
        };
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(self.project));
        query.insert("principalHost".to_string(), json!(case.host));
        let list = json!({ "_type": operator, "value": case.list });
        query.insert(case.column.to_string(), list);
        self.count(query).await
    }

    async fn hunt(&self, case: &Case, is_on: bool) -> TestResult<u64> {
        let (minus, field) = (if is_on { "" } else { "-" }, case.typed(false));
        let search = format!("host:{} {minus}{field}:%{}%", case.host, case.list);
        let read = HuntRead::Happened {
            start: self.now - Duration::hours(1),
            end: self.now,
        };
        let filters = SecurityHuntFilters::default();
        let project = self.project.to_string();
        let query = build_security_hunt_query(&project, Some(&search), &filters, read);
        self.count(query).await
    }

    /// Whether a monitor for any such event holds.
    async fn monitor(&self, case: &Case, is_on: bool) -> TestResult<u64> {
        let events = json!({
            "telemetryServiceIds": [case.source],
            "lastXSecondsOfEvents": 3600,
            "watchlistFilters": [
                { "field": case.column, "watchlist": case.list, "isNotOnList": !is_on },
            ],
        });
        let any_event =
            json!({ "checkOn": "Security Event Count", "filterType": "Greater Than", "value": 0 });
        let steps = json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step",
                    "securityEventsMonitor": events,
                    "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                        "monitorCriteriaInstanceArray": [{
                            "_type": "MonitorCriteriaInstance",
                            "value": {
                                "id": "any",
                                "name": "Any event",
                                "filterCondition": "All",
                                "filters": [any_event],
                                "incidents": [],
                                "alerts": [],
                                "changeMonitorStatus": false,
                                "createIncidents": false,
                                "createAlerts": false,
                            },
                        }],
                    } },
                },
            }] },
        });
        let monitor = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor" (
                   "_id", "version", "projectId", "name", "slug", "monitorType", "monitorSteps",
                   "currentMonitorStatusId"
               ) SELECT $1, 1, $2, 'Events', $3, 'Security Events', $4, "_id"
                 FROM "MonitorStatus" WHERE "projectId" = $2"#,
        )
        .bind(monitor)
        .bind(self.project)
        .bind(format!("events-{}", monitor.simple()))
        .bind(steps)
        .execute(&self.pool)
        .await?;
        let judged = self.monitors.evaluate_monitor(monitor, self.now).await?;
        Ok(u64::from(judged.criteria_met_id.is_some()))
    }

    async fn rule(&self, case: &Case, is_on: bool) -> TestResult<u64> {
        let (not, field) = (if is_on { "" } else { "not " }, case.typed(true));
        let yaml = format!(
            "title: T\ndetection:\n  event:\n    host: {}\n  list:\n    {field}|expand: '%{}%'\n  condition: event and {not}list",
            case.host, case.list
        );
        let definition = parse_definition(&yaml, None)?;
        let bound = RuleReader::new(&self.pool, self.project)
            .bind(definition)
            .await?;
        let rule = *bound.rules().first().ok_or("a rule")?;
        let mut events = Statement::from_sql(format!(
            "SELECT count() AS events FROM SecurityEventItemV1 WHERE projectId = '{}' AND (",
            self.project
        ));
        events.append(&compile(rule)?);
        events.push_sql(")");
        let rows = self
            .ch
            .query_statement_json_values(&events, &QuerySettings::background())
            .await?;
        let events = rows.first().map(|row| &row["events"]).ok_or("a count")?;
        let events = events.as_u64().or_else(|| events.as_str()?.parse().ok());
        Ok(events.ok_or("a number")?)
    }

    async fn watchlist(
        &self,
        (name, kind): (&str, &str),
        value: Option<&str>,
        feed: Option<Uuid>,
    ) -> TestResult {
        let list = Uuid::new_v4();
        let source = if feed.is_some() {
            "Threat Intel Feed"
        } else {
            "Values"
        };
        sqlx::query(
            r#"INSERT INTO "SecurityWatchlist" (
                   "_id", "version", "projectId", "name", "entityType", "source", "threatIntelFeedId"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(list)
        .bind(self.project)
        .bind(name)
        .bind(kind)
        .bind(source)
        .bind(feed)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "SecurityWatchlistItem" (
                   "_id", "version", "projectId", "securityWatchlistId", "value"
               ) SELECT $1, 1, $2, $3, $4 WHERE $4 IS NOT NULL"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(list)
        .bind(value)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Makes a list that follows a feed of the [`INDICATORS`].
    async fn list_of_a_feed(&self, name: &str) -> TestResult {
        let feed = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ThreatIntelFeed" (
                   "_id", "version", "projectId", "name", "feedType", "isEnabled",
                   "minimumConfidence"
               ) VALUES ($1, 1, $2, 'Bad addresses', 'PlainList', true, 50)"#,
        )
        .bind(feed)
        .bind(self.project)
        .execute(&self.pool)
        .await?;
        let in_days = |days| format_clickhouse_datetime64(self.now + Duration::days(days));
        let indicators = INDICATORS.map(|(address, from, until, is_revoked, _)| {
            json!({
                "_id": Uuid::now_v7(),
                "createdAt": format_clickhouse_datetime(self.now),
                "projectId": self.project,
                "feedId": feed,
                "feedName": "Bad addresses",
                "stixId": format!("indicator--{address}"),
                "indicatorType": "ipv4-addr",
                "indicatorValue": address,
                "indicatorName": address,
                "confidence": 90,
                "revoked": is_revoked,
                "validFrom": in_days(from),
                "validUntil": in_days(until),
                "version": 1,
                "retentionDate": format_clickhouse_datetime(self.now + Duration::days(30)),
            })
        });
        self.store("ThreatIntelIndicatorItemV1", &indicators)
            .await?;
        self.watchlist((name, "IP Address"), None, Some(feed)).await
    }

    async fn store(&self, table: &str, rows: &[Value]) -> TestResult {
        let lines: String = rows.iter().map(|row| format!("{row}\n")).collect();
        self.ch
            .insert_json_each_row_bytes(table, lines.as_bytes())
            .await?;
        Ok(())
    }

    fn event(&self, case: &Case) -> Value {
        let at = self.now - Duration::minutes(5);
        let mut event = json!({
            "_id": Uuid::now_v7(),
            "createdAt": format_clickhouse_datetime(at),
            "projectId": self.project,
            "primaryEntityId": case.source,
            "primaryEntityType": "Service",
            "time": format_clickhouse_datetime64(at),
            "eventUid": Uuid::new_v4(),
            "principalHost": case.host,
            "retentionDate": format_clickhouse_datetime(at + Duration::days(30)),
        });
        event[case.column] = json!(case.has);
        event
    }
}

/// `CORP\svc_*`, the service accounts of a domain, held nobody for the search, hunts and
/// monitors: they took the backslash for a sign that the star is a star. An address of a feed
/// was on its list before it was valid.
#[tokio::test]
async fn a_watchlist_holds_the_same_for_everyone_who_reads_it() -> TestResult {
    let tables = ["SecurityEventItemV1", "ThreatIntelIndicatorItemV1"];
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let readers = Readers::new(pool, ch);
    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Lists', 'lists')"#)
        .bind(readers.project)
        .execute(&readers.pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "priority"
           ) VALUES ($1, 1, $2, 'Operational', 'operational', '#2ab57d', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(readers.project)
    .execute(&readers.pool)
    .await?;

    let mut cases = Vec::new();
    for (kind, value, has, is_on) in VALUES {
        let number = cases.len();
        let list = format!("list_{number}");
        readers.watchlist((&list, kind), Some(value), None).await?;
        cases.push(Case::new(number, list, (kind, has), is_on));
    }
    readers.list_of_a_feed("feed").await?;
    for (address, .., is_on) in INDICATORS {
        let of_feed = ("IP Address", address);
        cases.push(Case::new(cases.len(), "feed".to_string(), of_feed, is_on));
    }
    let events: Vec<Value> = cases.iter().map(|case| readers.event(case)).collect();
    readers.store("SecurityEventItemV1", &events).await?;

    let mut wrong = Vec::new();
    for case in &cases {
        for is_on in [true, false] {
            let expected = u64::from(case.is_on_list == is_on);
            for (reader, found) in [
                ("search", readers.search(case, is_on).await?),
                ("hunt", readers.hunt(case, is_on).await?),
                ("monitor", readers.monitor(case, is_on).await?),
                ("rule", readers.rule(case, is_on).await?),
            ] {
                if found != expected {
                    wrong.push(format!("{reader}, is on: {is_on}, found {found}: {case:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
