//! What a scan did not read is said on the store it belongs to, in a sentence that the Dashboard
//! knows.

use super::*;
use crate::data_security::telemetry::scanner::sampling::{
    excluded_owners_for, sample_metrics, sample_source, store_name, ScanState,
};
use axum::http::StatusCode;
use axum::Router;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_testkit::ScanWarnings;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use tokio::net::TcpListener;

const FIRST: &str = "00000000-0000-4000-8000-000000000001";
const SECOND: &str = "00000000-0000-4000-8000-000000000002";
const THIRD: &str = "00000000-0000-4000-8000-000000000003";

/// A ClickHouse that answers a statement with the rows `answer` has for it, or fails where it
/// has none.
async fn clickhouse(
    answer: impl Fn(&str) -> Option<Vec<Value>> + Clone + Send + Sync + 'static,
) -> TestResult<ClickHouseClient> {
    let app = Router::new().fallback(move |sql: String| {
        let answer = answer(&sql);
        async move {
            match answer {
                Some(rows) => Ok(rows
                    .iter()
                    .map(|row| format!("{row}\n"))
                    .collect::<String>()),
                None => Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Code: 159. DB::Exception: Timeout exceeded",
                )),
            }
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok(ClickHouseClient::new(ClickHouseConfig::new(format!(
        "http://{address}"
    )))?)
}

/// Whether `sql` lists which owners have records.
fn lists_owners(sql: &str) -> bool {
    sql.contains(" AS records FROM ")
}

/// Whether `sql` lists the metrics of the services.
fn lists_metrics(sql: &str) -> bool {
    sql.contains(" AS newestMinutePoints")
}

/// Whether `sql` reads metrics of so many series that each has a branch of its own.
fn reads_large_metrics(sql: &str) -> bool {
    sql.starts_with("SELECT * FROM (")
}

/// An owner as a listing of `kind` answers it.
fn listed(kind: &str, owner_id: &str) -> Value {
    json!({
        "ownerKind": kind,
        "ownerId": owner_id,
        "records": 3,
        "newestTimes": ["1766660000000000000"],
    })
}

fn log(owner_id: &str, body: &str) -> Value {
    json!({ "ownerId": owner_id, "readBody": body })
}

fn metric(owner_id: &str, name: &str, newest_minute_points: u64) -> Value {
    json!({
        "ownerId": owner_id,
        "metricName": name,
        "points": 5,
        "newestMinute": Utc::now().timestamp(),
        "newestMinutePoints": newest_minute_points,
    })
}

/// A scan's own part of its state.
struct Scan {
    setup: ScanSetup,
    left_out: TelemetryLeftOut,
    cursors: HashMap<String, u64>,
}

impl Scan {
    fn new() -> Self {
        Self {
            setup: synthetic_test_scan_setup(None),
            left_out: TelemetryLeftOut::default(),
            // Where the last scan stopped in the metrics of the first service.
            cursors: HashMap::from([(FIRST.to_string(), 7)]),
        }
    }

    fn state(&self, bytes_left: u64) -> ScanState<'_> {
        let until = Utc::now();
        ScanState {
            window: TelemetryReadWindow {
                project_id: Uuid::nil(),
                since: until - Duration::hours(1),
                until,
            },
            setup: &self.setup,
            per_owner_limit: 500,
            max_owners: 200,
            bytes_left,
            stores: Vec::new(),
            store_index: HashMap::new(),
            left_out: &self.left_out,
            metric_names_as_keys: HashMap::new(),
            metric_cursors: &self.cursors,
            listed_with: HashMap::new(),
            owners_listed: HashMap::new(),
        }
    }
}

/// The key of each of `warnings` in `ScanWarnings.ts`; one the Dashboard does not know as it is.
fn keys(warnings: &[String]) -> TestResult<Vec<String>> {
    let known = ScanWarnings::read()?;
    Ok(warnings
        .iter()
        .map(|warning| known.key_of(warning).unwrap_or(warning).to_string())
        .collect())
}

/// What the store of each owner says of a scan, and whether all of it was read.
type Said = BTreeMap<String, (Vec<String>, bool)>;

async fn said(state: ScanState<'_>) -> TestResult<Said> {
    let mut said = Said::new();
    for (_, sample) in state.stores {
        let owner = sample.owner_id.clone();
        let result = finished(sample, state.setup).await;
        said.insert(owner, (keys(&result.warnings)?, result.is_complete));
    }
    Ok(said)
}

/// The same, as a test expects it.
fn expected(owners: &[(&str, &[&str], bool)]) -> Said {
    owners
        .iter()
        .map(|(owner, keys, is_complete)| {
            let keys = keys.iter().map(|key| (*key).to_string()).collect();
            ((*owner).to_string(), (keys, *is_complete))
        })
        .collect()
}

#[tokio::test]
async fn what_could_not_be_read_is_said_of_each_service_and_application() -> TestResult {
    let clickhouse =
        clickhouse(|sql| lists_owners(sql).then(|| vec![listed("", FIRST), listed("", SECOND)]))
            .await?;
    for (source, key) in [
        (TelemetrySampleSource::Logs, "telemetryServiceLogsUnread"),
        (TelemetrySampleSource::Traces, "telemetryServiceSpansUnread"),
        (
            TelemetrySampleSource::Exceptions,
            "telemetryServiceExceptionsUnread",
        ),
        (
            TelemetrySampleSource::AiConversations,
            "telemetryServiceAiCallsUnread",
        ),
        (
            TelemetrySampleSource::RumLogs,
            "telemetryApplicationLogsUnread",
        ),
        (
            TelemetrySampleSource::RumSpans,
            "telemetryApplicationSpansUnread",
        ),
        (
            TelemetrySampleSource::RumSessions,
            "telemetryApplicationSessionsUnread",
        ),
    ] {
        let scan = Scan::new();
        let mut state = scan.state(1_000_000);
        sample_source(
            &clickhouse,
            source.definition(),
            &mut state,
            &HashSet::new(),
        )
        .await;
        assert_eq!(
            said(state).await?,
            expected(&[(FIRST, &[key], false), (SECOND, &[key], false)]),
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_service_with_restricted_conversations_says_so_and_is_never_read() -> TestResult {
    let ai_call = |owner_id| {
        json!({
            "ownerId": owner_id,
            "readAttributes": [["gen_ai.prompt", "Write to ada@example.com"]],
        })
    };
    // The answer holds the restricted service's calls as well, which nobody asked for.
    let clickhouse = clickhouse(move |sql| {
        Some(if lists_owners(sql) {
            vec![listed("", FIRST), listed("", SECOND)]
        } else {
            vec![ai_call(FIRST), ai_call(SECOND)]
        })
    })
    .await?;
    let restricted = HashSet::from([FIRST.to_string()]);
    let scan = Scan::new();
    let mut state = scan.state(1_000_000);
    sample_source(
        &clickhouse,
        TelemetrySampleSource::AiConversations.definition(),
        &mut state,
        &restricted,
    )
    .await;
    let read: Vec<(&str, u64)> = state
        .stores
        .iter()
        .map(|(_, sample)| (sample.owner_id.as_str(), sample.rows_read))
        .collect();
    assert_eq!(read, [(FIRST, 0), (SECOND, 1)]);
    assert_eq!(
        said(state).await?,
        expected(&[
            (FIRST, &["telemetryRestrictedConversations"], false),
            (SECOND, &[], true),
        ]),
    );

    // Its other spans are not listed at all.
    let excluded = |source: TelemetrySampleSource| {
        excluded_owners_for(source.definition(), &scan.left_out.not_scanned, &restricted)
    };
    assert_eq!(excluded(TelemetrySampleSource::Traces), [FIRST]);
    assert!(excluded(TelemetrySampleSource::AiConversations).is_empty());
    Ok(())
}

/// The Scan Exclusions of a store are its own, and the project's limit is one for every value.
#[tokio::test]
async fn a_scan_reads_only_what_the_settings_let_it() -> TestResult {
    let clickhouse = clickhouse(|sql| {
        let long = "x".repeat(3_000);
        let log = |owner_id| {
            json!({
                "ownerId": owner_id,
                "readBody": long,
                "readAttributes": [["user.email", "ada@example.com"], ["note", long]],
            })
        };
        Some(if lists_owners(sql) {
            vec![listed("", FIRST), listed("", SECOND)]
        } else {
            vec![log(FIRST), log(SECOND)]
        })
    })
    .await?;
    let mut scan = Scan::new();
    scan.setup.limits.max_bytes_per_object = 1_024;
    scan.left_out.exclusions.insert(
        store_name(kind::TELEMETRY_LOGS, FIRST),
        vec!["body".to_string(), "user.email".to_string()],
    );
    let mut state = scan.state(1_000_000);
    sample_source(
        &clickhouse,
        TelemetrySampleSource::Logs.definition(),
        &mut state,
        &HashSet::new(),
    )
    .await;
    let read: Vec<(Vec<&str>, u64)> = state
        .stores
        .iter()
        .map(|(_, sample)| {
            let mut places: Vec<&str> = sample.location_kinds.keys().map(String::as_str).collect();
            places.sort_unstable();
            (places, sample.bytes_read)
        })
        .collect();
    assert_eq!(
        read,
        [
            (vec!["attributes.note"], 1_024),
            (
                vec!["attributes.note", "attributes.user.email", "body"],
                1_024 + 15 + 1_024
            ),
        ],
    );
    Ok(())
}

#[tokio::test]
async fn every_store_whose_sample_did_not_fit_says_that_a_part_was_not_looked_at() -> TestResult {
    let clickhouse = clickhouse(|sql| {
        Some(if lists_owners(sql) {
            vec![listed("", FIRST), listed("", SECOND), listed("", THIRD)]
        } else {
            vec![log(FIRST, "0123456789"), log(SECOND, "a"), log(THIRD, "b")]
        })
    })
    .await?;
    let scan = Scan::new();
    let mut state = scan.state(10);
    sample_source(
        &clickhouse,
        TelemetrySampleSource::Logs.definition(),
        &mut state,
        &HashSet::new(),
    )
    .await;
    assert_eq!(
        said(state).await?,
        expected(&[
            (FIRST, &[], true),
            (SECOND, &["telemetrySampleOutOfBudget"], false),
            (THIRD, &["telemetrySampleOutOfBudget"], false),
        ]),
    );
    Ok(())
}

#[tokio::test]
async fn a_store_with_too_many_attributes_says_how_many_were_read() -> TestResult {
    let mut sample = StoreSample::new(FIRST.to_string(), kind::TELEMETRY_LOGS, false, 500, false);
    let mut bytes_left = 1_000_000;
    for number in 0..=TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE {
        sample.add_value(
            &format!("attributes.number_{number}"),
            DataStoreLocationKind::Attribute,
            "x",
            &mut bytes_left,
            None,
        );
    }
    let result = finished(sample, &synthetic_test_scan_setup(None)).await;
    assert_eq!(keys(&result.warnings)?, ["telemetryTooManyAttributes"]);
    assert!(result.warnings[0].starts_with("More than 500 "));
    Ok(())
}

/// The first service has more metrics than one scan reads, the second a single large one.
fn metrics() -> Vec<Value> {
    (0..120)
        .map(|number| metric(FIRST, &format!("queue_{number}.depth"), 10))
        .chain([metric(SECOND, "requests", 20_000)])
        .collect()
}

/// Reads the metrics of the two services, and gives back what their stores say, how many
/// metrics of each were read, and where the first one's rotation stopped.
async fn read_metrics(
    clickhouse: &ClickHouseClient,
    scan: &Scan,
    bytes_left: u64,
) -> TestResult<(Said, Vec<Option<usize>>, Option<u64>)> {
    let mut state = scan.state(bytes_left);
    sample_metrics(
        clickhouse,
        TelemetrySampleSource::Metrics.definition(),
        &mut state,
    )
    .await;
    let read = state
        .stores
        .iter()
        .flat_map(|(_, sample)| sample.reads.iter().map(|read| read.metrics_read))
        .collect();
    let stopped_at = state.stores.first().ok_or("no store")?.1.metric_cursor;
    Ok((said(state).await?, read, stopped_at))
}

#[tokio::test]
async fn a_service_whose_metrics_were_not_read_says_so_and_goes_on_there_next_time() -> TestResult {
    let owners = || vec![listed("", FIRST), listed("", SECOND)];
    let scan = Scan::new();

    // Neither the rollup nor the data points say which metrics there are.
    let no_list = clickhouse(move |sql| lists_owners(sql).then(owners)).await?;
    let unread: &[&str] = &["telemetryServiceMetricsUnread"];
    assert_eq!(
        read_metrics(&no_list, &scan, 1_000_000).await?,
        (
            expected(&[(FIRST, unread, false), (SECOND, unread, false)]),
            Vec::new(),
            Some(7),
        ),
    );

    // One of the reads fails: only the service whose metrics it was for says so.
    let one_fails = clickhouse(move |sql| {
        if lists_owners(sql) {
            Some(owners())
        } else if lists_metrics(sql) {
            Some(metrics())
        } else {
            reads_large_metrics(sql).then(Vec::new)
        }
    })
    .await?;
    assert_eq!(
        read_metrics(&one_fails, &scan, 1_000_000).await?,
        (
            expected(&[
                (FIRST, &["telemetrySomeMetricsUnread"], false),
                (SECOND, &[], true),
            ]),
            vec![Some(0), Some(1)],
            Some(7),
        ),
    );

    // The first read takes all the bytes there are: the second is not made.
    let long = clickhouse(move |sql| {
        Some(if lists_owners(sql) {
            owners()
        } else if lists_metrics(sql) {
            metrics()
        } else {
            vec![json!({
                "ownerId": FIRST,
                "readMetricName": "queue_1.depth",
                "readAttributes": [["customer", "a name longer than what is left"]],
            })]
        })
    })
    .await?;
    let (says, read, stopped_at) = read_metrics(&long, &scan, 15).await?;
    assert_eq!(
        says,
        expected(&[
            (FIRST, &["telemetrySampleOutOfBudget"], false),
            (SECOND, &["telemetryMetricsOutOfBudget"], false),
        ]),
    );
    assert_eq!(read, [Some(99), Some(0)]);
    assert_ne!(stopped_at, Some(7));

    // Out of time before the first read.
    let mut late = Scan::new();
    late.setup.limits.deadline = Utc::now() - Duration::seconds(1);
    let left: &[&str] = &["telemetryMetricsOutOfBudget"];
    assert_eq!(
        read_metrics(&long, &late, 1_000_000).await?,
        (
            expected(&[(FIRST, left, false), (SECOND, left, false)]),
            vec![Some(0), Some(0)],
            Some(7),
        ),
    );
    Ok(())
}

#[tokio::test]
async fn a_deleted_service_or_application_is_said_to_be_gone() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', 'shop')"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    // The first service has no name, but it is there; the second one was deleted.
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "deletedAt")
           VALUES ($1, 1, $3, '', 'first', NULL), ($2, 1, $3, 'Second', 'second', now())"#,
    )
    .bind(Uuid::parse_str(FIRST)?)
    .bind(Uuid::parse_str(SECOND)?)
    .bind(project_id)
    .execute(&pool)
    .await?;
    // One application is left: without any, a scan looks for no sessions.
    sqlx::query(
        r#"INSERT INTO "RumApplication"
               ("_id", "version", "projectId", "name", "slug", "appIdentifier", "deletedAt")
           VALUES ($1, 1, $3, 'Third', 'third', 'third', now()), ($2, 1, $3, 'Shop', 'shop', 'shop', NULL)"#,
    )
    .bind(Uuid::parse_str(THIRD)?)
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let clickhouse = clickhouse(|sql| {
        Some(if !lists_owners(sql) {
            Vec::new()
        } else if sql.contains("RumSessionV1") {
            vec![listed("rum-sessions", THIRD)]
        } else if sql.contains("LogItemV3") {
            vec![listed("logs", FIRST), listed("logs", SECOND)]
        } else {
            Vec::new()
        })
    })
    .await?;
    let scan = || async {
        let until = Utc::now();
        let scans = scan_project_telemetry(
            &pool,
            &clickhouse,
            project_id,
            500,
            until - Duration::hours(1),
            until,
            &synthetic_test_scan_setup(None),
            &TelemetryLeftOut::default(),
            &HashMap::new(),
        )
        .await;
        scans
            .into_iter()
            .map(|scan| {
                let said = (keys(&scan.result.warnings)?, scan.result.is_complete);
                Ok((scan.service_id, said))
            })
            .collect::<TestResult<Said>>()
    };
    assert_eq!(
        scan().await?,
        expected(&[
            (FIRST, &[], true),
            (SECOND, &["telemetryServiceGone"], true),
            (THIRD, &["telemetryApplicationGone"], true),
        ]),
    );

    // One that could not be looked up is not said to be gone.
    pool.close().await;
    assert_eq!(
        scan().await?,
        expected(&[(FIRST, &[], true), (SECOND, &[], true), (THIRD, &[], true)]),
    );
    Ok(())
}
