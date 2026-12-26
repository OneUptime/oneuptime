//! A BigQuery dataset is scanned by the rules a database is scanned by: what its exclusions name is
//! not asked for, passwords kept as typed fail their check, copies are found, and a scan that
//! reaches one of its limits keeps what it found and leaves the rest to the next (#20403).

use crate::cloud_responses::{conn_settings, make_gcp_sa_json, test_aws_keys};
use crate::kept_passwords::about_passwords;
use crate::support::{Harness, TestResult};
use async_trait::async_trait;
use axum::extract::Query;
use axum::http::{StatusCode, Uri};
use chrono::{Duration, Utc};
use ou_db_pg::trial_features::NothingHeldBack;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_observability::collection::DatabaseHostGuard;
use ou_domain_platform::data_security::content_scan::bigquery::sample_bigquery_dataset;
use ou_domain_platform::data_security::content_scan::runner::{
    scan_store, ScanContext, ScanOutcome,
};
use ou_domain_platform::data_security::content_scan::setup::scan_setup;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// Where Google lists the tables of the dataset.
const TABLES: &str = "/gcp-bigquery/projects/demo-proj/datasets/shop/tables";
/// The most rows it sends in one answer.
const ROWS_PER_PAGE: usize = 20;
/// The table that does not answer the first time it is asked for its rows.
const LATE: &str = "late";
/// The table whose rows are sent once [`Google::meanwhile`] is done.
pub const HELD: &str = "held";

/// Card numbers, as people write them.
const CARDS: [&str; 8] = [
    "4211 9533 8740 9805",
    "4490 4167 7552 7879",
    "4830 5287 8886 4088",
    "4131 9529 5532 1407",
    "4054 7030 2008 5805",
    "4317 8900 4029 1498",
    "4676 7739 3426 2327",
    "4408 7059 5532 8343",
];

/// A table: its name, the fields of its schema, and its rows, each with the values of its cells.
pub type Table = (&'static str, Value, Vec<Vec<Value>>);

/// A Google on this machine that holds the dataset `shop`.
pub struct Google {
    clouds: Clouds,
    /// What it was asked about the dataset's tables, the first first.
    asked: Arc<Mutex<Vec<String>>>,
    held: Arc<Held>,
    server: JoinHandle<()>,
}

/// When the rows of [`HELD`] are asked for, and when they may go.
#[derive(Default)]
struct Held {
    asked_for: Notify,
    let_go: Notify,
}

impl Google {
    pub async fn start(tables: Vec<Table>) -> TestResult<Self> {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let held = Arc::new(Held::default());
        let (requests, holding) = (Arc::clone(&asked), Arc::clone(&held));
        let tables = Arc::new(tables);
        let app = axum::Router::new().fallback(move |uri: Uri| {
            let (tables, requests) = (Arc::clone(&tables), Arc::clone(&requests));
            let held = Arc::clone(&holding);
            async move { answer(&uri, &tables, &requests, &held).await }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            clouds: Clouds::local(&base, test_aws_keys())?,
            asked,
            held,
            server,
        })
    }

    /// Has `work` done while a scan reads [`HELD`].
    pub async fn meanwhile<T>(&self, work: impl Future<Output = T>) -> T {
        self.held.asked_for.notified().await;
        let done = work.await;
        self.held.let_go.notify_one();
        done
    }

    /// What it was asked since this was called last.
    pub fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock())
    }

    /// Reads what `store` holds, as the worker does.
    pub async fn scan(&self, h: &Harness, store: Uuid) -> TestResult<ScanOutcome> {
        let service = &h.deps.service;
        let scanning = ScanContext {
            pool: &h.pool,
            service,
            guard: &ThisMachine,
            secrets: (service.encryption_secret(), None),
            trial_gate: &NothingHeldBack,
            clouds: Some(&self.clouds),
            is_billing_enabled: false,
            env: None,
        };
        Ok(scan_store(&scanning, h.project, store).await?)
    }
}

impl Drop for Google {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// The databases of these tests are on this machine, where the server connects to none.
#[derive(Debug)]
struct ThisMachine;

#[async_trait]
impl DatabaseHostGuard for ThisMachine {
    async fn refusal(&self, _host: &str) -> Option<String> {
        None
    }
}

/// Cells as Google sends them: those of a row, or of a record in one.
fn cells<'a>(values: impl IntoIterator<Item = &'a Value>) -> Value {
    let cells: Vec<Value> = values.into_iter().map(|v| json!({ "v": v })).collect();
    json!({ "f": cells })
}

async fn answer(
    uri: &Uri,
    tables: &[Table],
    asked: &Mutex<Vec<String>>,
    held: &Held,
) -> (StatusCode, String) {
    let request = uri.to_string();
    let Some(request) = request.strip_prefix(TABLES) else {
        let token = json!({ "access_token": "token", "expires_in": 3600 });
        return (StatusCode::OK, token.to_string());
    };
    let times = {
        let mut asked = asked.lock();
        asked.push(request.to_string());
        asked.iter().filter(|before| *before == request).count()
    };
    let (path, _) = request.split_once('?').unwrap_or((request, ""));
    let mut parts = path.split('/').skip(1);
    let Some(name) = parts.next() else {
        let listed: Vec<Value> = tables
            .iter()
            .map(|(name, ..)| json!({ "type": "TABLE", "tableReference": { "tableId": name } }))
            .collect();
        return (StatusCode::OK, json!({ "tables": listed }).to_string());
    };
    let Some((_, fields, rows)) = tables.iter().find(|(table, ..)| *table == name) else {
        return (StatusCode::NOT_FOUND, "{}".to_string());
    };
    if parts.next().is_none() {
        let about = json!({ "schema": { "fields": fields }, "numRows": rows.len().to_string() });
        return (StatusCode::OK, about.to_string());
    }
    if name == LATE && times == 1 {
        std::future::pending::<()>().await;
    }
    if name == HELD {
        held.asked_for.notify_one();
        held.let_go.notified().await;
    }

    let Ok(Query(query)) = Query::<HashMap<String, String>>::try_from_uri(uri) else {
        return (StatusCode::BAD_REQUEST, "{}".to_string());
    };
    let number = |key: &str| query.get(key).and_then(|number| number.parse().ok());
    let from: usize = number("pageToken").unwrap_or(0);
    let most: usize = number("maxResults").unwrap_or(0).min(ROWS_PER_PAGE);
    let is_sent = |at: usize| {
        query
            .get("selectedFields")
            .is_none_or(|names| names.split(',').any(|name| fields[at]["name"] == name))
    };
    let page: Vec<Value> = rows
        .iter()
        .skip(from)
        .take(most)
        .map(|row| {
            let sent = row.iter().enumerate().filter(|(at, _)| is_sent(*at));
            cells(sent.map(|(_, value)| value))
        })
        .collect();
    let next = from + page.len();
    let mut answer = json!({ "rows": page });
    if next < rows.len() {
        answer["pageToken"] = json!(next.to_string());
    }
    (StatusCode::OK, answer.to_string())
}

/// A table with an email address and a long note in each row.
pub fn addresses(name: &'static str, rows: usize) -> Table {
    let fields =
        json!([{ "name": "email", "type": "STRING" }, { "name": "note", "type": "STRING" }]);
    let rows = (0..rows)
        .map(|row| {
            vec![
                json!(format!("{name}{row:02}@acme.org")),
                json!("-".repeat(2_000)),
            ]
        })
        .collect();
    (name, fields, rows)
}

/// The project looks for no names in free text, which needs a model that no test has.
pub async fn harness() -> TestResult<Option<Harness>> {
    let Some(h) = Harness::start().await? else {
        return Ok(None);
    };
    h.run(&[
        r#"INSERT INTO "DataSecuritySetting" ("version", "projectId", "isModelScanEnabled", "maxBytesPerScan", "maxRowsPerTable")
           VALUES (1, '{project}', false, 65536, 5000)"#,
    ])
    .await?;
    Ok(Some(h))
}

/// The dataset as a store of the project, that leaves `exclusions` out of its scans.
pub async fn dataset(h: &Harness, exclusions: Value) -> TestResult<Uuid> {
    let (connection, store) = (Uuid::new_v4(), Uuid::new_v4());
    let keys = json!({ "serviceAccountKey": make_gcp_sa_json("demo-proj")? }).to_string();
    let keys = ou_crypto::encrypt(&keys, h.deps.service.encryption_secret());
    h.run(&[
        &format!(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
               VALUES ('{connection}', 1, '{{project}}', 'Cloud', 'gcp',
                       '{{"projectId": "demo-proj", "dataSecurity": "content"}}', '{keys}', true)"#
        ),
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "environment",
                   "cloudConnectionId", "providerResourceId", "scanExclusions", "isContentScanEnabled")
               VALUES ('{store}', 1, '{{project}}', 'shop', 'cloud:gcp:shop', 'Google BigQuery Dataset', 'gcp', 'Development',
                       '{connection}', '//bigquery.googleapis.com/projects/demo-proj/datasets/shop', '{exclusions}', true)"#
        ),
    ])
    .await?;
    Ok(store)
}

/// Where something was found in the project's stores.
async fn found_in(h: &Harness) -> TestResult<Vec<String>> {
    let found = r#"SELECT DISTINCT "location" FROM "DataStoreFinding" ORDER BY "location""#;
    Ok(sqlx::query_scalar(found).fetch_all(&h.pool).await?)
}

#[tokio::test]
async fn a_dataset_is_not_asked_for_what_it_excludes_and_passwords_in_it_fail_their_check(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let email = |name: &str| json!({ "name": name, "type": "STRING" });
    let customers = json!([
        email("email"),
        email("billing_email"),
        { "name": "contact", "type": "RECORD", "fields": [email("home_email"), email("work_email")] },
        { "name": "gifts", "type": "RECORD", "mode": "REPEATED", "fields": [email("to_email"), email("from_email")] },
    ]);
    let rows = (0..6)
        .map(|row| {
            let of = |column: &str| json!(format!("{column}{row}@acme.org"));
            let contact = cells(&[of("home"), of("work")]);
            let gift = json!([{ "v": cells(&[of("to"), of("from")]) }]);
            vec![of("own"), of("billing"), contact, gift]
        })
        .collect();
    let logins = json!([{ "name": "password", "type": "STRING" }]);
    let passwords = [
        "sunflower 7",
        "Hoppla-2024!",
        "correct horse",
        "Sommer!Regen",
    ];
    let passwords = passwords.map(|password| vec![json!(password)]);
    let google = Google::start(vec![
        ("customers", customers, rows),
        addresses("invoices", 5),
        ("users", logins, passwords.to_vec()),
    ])
    .await?;
    let exclusions = json!([
        " Shop.Invoices ",
        "customers.Email",
        "customers.contact.work_email",
        "customers.gifts[].from_email",
    ]);
    let store = dataset(&h, exclusions).await?;

    let scanned = google.scan(&h, store).await?;
    assert!(
        matches!(scanned, ScanOutcome::Read { tables: 2, .. }),
        "{scanned:?}"
    );
    assert_eq!(
        google.asked(),
        [
            "?maxResults=500",
            "/customers?fields=schema,numRows",
            "/customers/data?maxResults=5000&selectedFields=billing_email%2Ccontact%2Cgifts",
            "/users?fields=schema,numRows",
            "/users/data?maxResults=5000",
        ]
    );
    let mut found = found_in(&h).await?;
    found.retain(|place| place != "users.password");
    assert_eq!(
        found,
        [
            "customers.billing_email",
            "customers.contact.home_email",
            "customers.gifts[].to_email",
        ]
    );
    assert_eq!(
        h.read(r#"SELECT "status", "rowsRead", "warnings" FROM "DataSecurityScan""#)
            .await?,
        [json!({ "status": "Succeeded", "rowsRead": 10, "warnings": [] })]
    );

    h.evaluate(Utc::now()).await?;
    assert_eq!(
        h.read(
            r#"SELECT "status", "evidence" FROM "DataSecurityIssue" WHERE "checkId" = 'plaintext-passwords'"#
        )
        .await?,
        [json!({ "status": "Open", "evidence": "Plain-text passwords in users.password." })]
    );

    // The dataset's own name stands for all of its tables, as a schema's does.
    h.run(&[r#"UPDATE "DataStore" SET "scanExclusions" = '["SHOP"]'"#])
        .await?;
    google.scan(&h, store).await?;
    assert_eq!(google.asked(), ["?maxResults=500"]);
    Ok(())
}

#[tokio::test]
async fn a_dataset_of_more_than_a_scans_bytes_is_read_over_several_scans() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let names = ["customers", "invoices", "users"];
    let google = Google::start(names.map(|name| addresses(name, 60)).to_vec()).await?;
    let store = dataset(&h, json!([])).await?;
    for name in names {
        let scanned = google.scan(&h, store).await?;
        assert_eq!(
            scanned,
            ScanOutcome::Read {
                tables: 1,
                findings: 1
            }
        );
        // The first page is under the limit and the second is over it, so there is no third.
        assert_eq!(
            google.asked(),
            [
                "?maxResults=500".to_string(),
                format!("/{name}?fields=schema,numRows"),
                format!("/{name}/data?maxResults=5000"),
                format!("/{name}/data?maxResults=4980&pageToken=20"),
            ]
        );
    }

    let scans = h
        .read(
            r#"SELECT "status", "readLog", "rowsRead", "bytesRead", "warnings" FROM "DataSecurityScan"
               ORDER BY "startedAt""#,
        )
        .await?;
    let expected = names.map(|name| {
        let characters = 40 * (format!("{name}00@acme.org").len() + 2_000);
        json!({
            "status": "Partly succeeded",
            "readLog": [name],
            "rowsRead": 40,
            "bytesRead": characters,
            "warnings": ["The scan read its 65536 bytes after 1 of 3 tables."],
        })
    });
    assert_eq!(scans, expected);
    assert_eq!(
        found_in(&h).await?,
        ["customers.email", "invoices.email", "users.email"]
    );
    Ok(())
}

#[tokio::test]
async fn passwords_in_a_dataset_are_an_issue_while_the_scans_read_its_other_tables() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let logins = json!([{ "name": "password", "type": "STRING" }]);
    let passwords = ["sunflower 7", "tulip 8", "Sommer!Regen"].map(|it| vec![json!(it)]);
    let google = Google::start(vec![
        ("accounts", logins, passwords.to_vec()),
        addresses("invoices", 60),
        addresses("users", 60),
    ])
    .await?;
    let store = dataset(&h, json!([])).await?;
    for _ in 0..2 {
        google.scan(&h, store).await?;
        h.evaluate(Utc::now()).await?;
        assert_eq!(
            about_passwords(&h).await?,
            json!(["Open", "Plain-text passwords in accounts.password."])
        );
    }
    assert_eq!(
        h.read(r#"SELECT "readLog" FROM "DataSecurityScan" ORDER BY "startedAt""#)
            .await?,
        [
            json!({ "readLog": ["accounts", "invoices"] }),
            json!({ "readLog": ["users"] }),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_scan_of_a_dataset_ends_at_its_deadline_and_the_next_goes_on_there() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let google = Google::start(vec![
        addresses("customers", 3),
        addresses(LATE, 3),
        addresses("users", 3),
    ])
    .await?;
    let secret = h.deps.service.encryption_secret();
    let settings = conn_settings(
        "gcp",
        json!({ "projectId": "demo-proj" }),
        json!({ "serviceAccountKey": make_gcp_sa_json("demo-proj")? }),
    );
    let known = ou_testkit::ScanWarnings::read()?;
    let mut state = None;
    let mut scans = Vec::new();
    for seconds in [3, 0, 300] {
        let mut setup = scan_setup(&h.pool, h.project, secret, Utc::now()).await?;
        setup.limits.deadline = Utc::now() + Duration::seconds(seconds);
        let scan = sample_bigquery_dataset(
            &google.clouds,
            &settings,
            "demo-proj",
            "shop",
            &[],
            state.as_ref(),
            &setup,
        )
        .await?;
        assert!(known.unknown(&scan.warnings).is_empty(), "{scan:?}");
        assert_eq!(scan.is_complete, scan.warnings.is_empty(), "{scan:?}");
        let found: Vec<String> = scan.locations.into_iter().map(|f| f.location).collect();
        scans.push(json!([scan.read_log, found, scan.rows_read, scan.warnings]));
        state = scan.next_state;
    }
    assert_eq!(
        scans,
        [
            // What it read before the table that kept it waiting is not lost.
            json!([
                ["customers"],
                ["customers.email"],
                3,
                ["The scan reached its time limit after 1 of 3 tables."]
            ]),
            // One with no time leaves the next where it was to go on.
            json!([
                [],
                [],
                0,
                ["The tables of demo-proj.shop were not listed: the read reached its limit."]
            ]),
            json!([
                ["late", "users", "customers"],
                ["late.email", "users.email", "customers.email"],
                9,
                []
            ]),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_databases_column_that_was_copied_into_a_dataset_is_found_as_a_copy() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let Some(database) = TestPgDatabase::create_empty().await? else {
        return Ok(());
    };
    // The database keeps the digits only, and the dataset the numbers as people write them.
    let shop = PgPool::connect(database.url()).await?;
    sqlx::query("CREATE TABLE payments (id serial, card_number text)")
        .execute(&shop)
        .await?;
    for card in CARDS {
        sqlx::query("INSERT INTO payments (card_number) VALUES ($1)")
            .bind(card.replace(' ', ""))
            .execute(&shop)
            .await?;
    }
    shop.close().await;
    let connection = ou_crypto::encrypt(database.url(), h.deps.service.encryption_secret());
    let source = Uuid::new_v4();
    h.run(&[&format!(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "environment",
               "connectionString", "isContentScanEnabled")
           VALUES ('{source}', 1, '{{project}}', 'payments', 'manual:payments', 'PostgreSQL', 'self-managed', 'Production',
                   '{connection}', true)"#
    )])
    .await?;
    let columns = json!([{ "name": "card_number", "type": "STRING" }]);
    let rows = CARDS.map(|card| vec![json!(card)]).to_vec();
    let google = Google::start(vec![("export", columns, rows)]).await?;
    let copy = dataset(&h, json!([])).await?;

    for store in [source, copy] {
        let scanned = google.scan(&h, store).await?;
        assert!(
            matches!(scanned, ScanOutcome::Read { tables: 1, findings } if findings > 0),
            "{scanned:?}"
        );
    }
    h.evaluate(Utc::now()).await?;
    assert_eq!(
        h.read(
            r#"SELECT source."name" AS "from", destination."name" AS "to", flow."overlapPercent"
               FROM "DataSecurityFlow" flow
               JOIN "DataStore" source ON source."_id" = flow."sourceDataStoreId"
               JOIN "DataStore" destination ON destination."_id" = flow."destinationDataStoreId"
               WHERE flow."kind" = 'Copy' AND flow."deletedAt" IS NULL"#
        )
        .await?,
        [json!({ "from": "payments", "to": "shop", "overlapPercent": 100 })]
    );
    Ok(())
}
