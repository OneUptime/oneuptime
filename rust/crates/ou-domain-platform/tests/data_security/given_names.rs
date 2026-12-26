//! The name a person gives a store is for people: discovery and the reads of its cloud leave it,
//! and what OneUptime asks the cloud of the store goes by its id there.

use crate::cloud_responses::test_aws_keys;
use crate::support::{at, Harness, TestResult};
use axum::http::{Method, StatusCode, Uri};
use chrono::Duration;
use ou_db_pg::trial_features::NothingHeldBack;
use ou_db_pg::{find_table, InteractionProps};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_observability::store_scanner::server_database_host_guard;
use ou_domain_platform::data_security::cloud::runner::{read_connection, ConnectionReadOutcome};
use ou_domain_platform::data_security::content_scan::runner::{
    scan_store, ScanContext, ScanOutcome,
};
use ou_domain_platform::data_security::discovery::discover_project;
use ou_domain_platform::data_security::response::actions::ResponseAction;
use ou_domain_platform::data_security::response::service::{run, RunResponseInput};
use parking_lot::Mutex;
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

const BUCKET: &str = "acme-prod-7f3a";
/// The file in it, when it holds one.
const FILE: &str = "orders.csv";

/// An AWS account on this machine that holds one bucket, which anybody can read.
pub struct Account {
    pub clouds: Clouds,
    /// The buckets it was asked about.
    asked: Arc<Mutex<BTreeSet<String>>>,
    file: Arc<Mutex<File>>,
    server: JoinHandle<()>,
}

/// The file in the bucket: how many times it was written, and what it holds, when it is there.
type File = (u32, Option<&'static str>);

impl Account {
    /// An account whose bucket holds `csv` in one file, or nothing.
    pub async fn start(csv: Option<&'static str>) -> TestResult<Self> {
        let asked = Arc::new(Mutex::new(BTreeSet::new()));
        let file = Arc::new(Mutex::new((1, csv)));
        let (buckets, held) = (Arc::clone(&asked), Arc::clone(&file));
        let app = axum::Router::new().fallback(move |method: Method, uri: Uri, body: String| {
            let bucket = uri
                .path()
                .strip_prefix("/aws/s3/us-east-1/")
                .and_then(|path| path.split('/').next())
                .filter(|bucket| !bucket.is_empty());
            if let Some(bucket) = bucket {
                buckets.lock().insert(bucket.to_string());
            }
            let answer = answer(&method, &uri, &body, *held.lock());
            async move { answer }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            clouds: Clouds::local(&base, test_aws_keys())?,
            asked,
            file,
            server,
        })
    }

    /// Somebody writes the file of the bucket anew.
    pub fn write(&self, csv: &'static str) {
        let mut file = self.file.lock();
        *file = (file.0 + 1, Some(csv));
    }

    /// The buckets it was asked about since this was called last.
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock())
            .into_iter()
            .collect()
    }

    /// Reads what `store`, its bucket, holds.
    pub async fn scan(&self, h: &Harness, store: Uuid) -> TestResult<ScanOutcome> {
        let service = &h.deps.service;
        let guard = server_database_host_guard(&h.deps);
        let scanning = ScanContext {
            pool: &h.pool,
            service,
            guard: &guard,
            secrets: (service.encryption_secret(), None),
            trial_gate: &NothingHeldBack,
            clouds: Some(&self.clouds),
            is_billing_enabled: false,
            env: None,
        };
        Ok(scan_store(&scanning, h.project, store).await?)
    }
}

/// The connection through which the project reads the account, and what its stores hold.
pub async fn connect(h: &Harness) -> TestResult<Uuid> {
    let connection = Uuid::new_v4();
    let keys = json!({ "accessKeyId": "KEY", "secretAccessKey": "SECRET" }).to_string();
    let keys = ou_crypto::encrypt(&keys, h.deps.service.encryption_secret());
    h.run(&[&format!(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ('{connection}', 1, '{{project}}', 'Cloud', 'aws',
                   '{{"authMethod": "aws-access-key", "regions": ["us-east-1"],
                      "dataSecurity": "content", "dataSecurityResponse": "block"}}', '{keys}', true)"#
    )])
    .await?;
    Ok(connection)
}

impl Drop for Account {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn answer(method: &Method, uri: &Uri, body: &str, (times, csv): File) -> (StatusCode, String) {
    let asks_for = |part: &str| {
        uri.query()
            .unwrap_or_default()
            .split('&')
            .any(|field| field.split('=').next() == Some(part))
    };
    let is_storage = uri.path().starts_with("/aws/s3/");
    let found = if body.contains("Action=GetCallerIdentity") {
        "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"
    } else if is_storage && !uri.path().contains(BUCKET) {
        "<ListAllMyBucketsResult><Buckets><Bucket><Name>acme-prod-7f3a</Name><BucketRegion>us-east-1</BucketRegion></Bucket></Buckets></ListAllMyBucketsResult>"
    } else if is_storage && method == Method::PUT {
        ""
    } else if is_storage && uri.path().ends_with(FILE) {
        csv.unwrap_or_default()
    } else if is_storage && asks_for("list-type") {
        let file = csv.map_or_else(String::new, |csv| {
            let size = csv.len();
            format!("<Contents><Key>{FILE}</Key><Size>{size}</Size><ETag>\"etag-{times}\"</ETag><StorageClass>STANDARD</StorageClass></Contents>")
        });
        let listed =
            format!("<ListBucketResult><IsTruncated>false</IsTruncated>{file}</ListBucketResult>");
        return (StatusCode::OK, listed);
    } else if is_storage && asks_for("policyStatus") {
        "<PolicyStatus><IsPublic>true</IsPublic></PolicyStatus>"
    } else {
        // It is not set, or there is none.
        return (
            StatusCode::NOT_FOUND,
            "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code><Message>None</Message></Error>".to_string(),
        );
    };
    (StatusCode::OK, found.to_string())
}

#[tokio::test]
async fn a_bucket_a_person_named_keeps_that_name_and_is_fixed_and_scanned_by_its_id() -> TestResult
{
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let account = Account::start(None).await?;
    let service = &h.deps.service;
    let connection = connect(&h).await?;
    h.run(&[&format!(
        r#"INSERT INTO "CloudResource" ("version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudProvider", "cloudRegion", "cloudAccountId", "cloudResourceType", "providerResourceId")
           VALUES (1, '{{project}}', '{BUCKET}', '{BUCKET}', '{BUCKET}', 'aws', 'us-east-1',
                   '111122223333', 'AWS::S3::Bucket', 'arn:aws:s3:::{BUCKET}')"#
    )])
    .await?;
    let mut now = at("2026-12-17T08:00:00Z");
    let read = read_connection(&h.deps, &account.clouds, h.project, connection, None, now).await?;
    assert!(
        matches!(
            read,
            ConnectionReadOutcome::Recorded {
                stores_recorded: 1,
                ..
            }
        ),
        "{read:?}"
    );
    let store: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "DataStore""#)
        .fetch_one(&h.pool)
        .await?;

    let stores = find_table("DataStore").ok_or("no such table")?;
    let given = json!({ "name": "Customer invoices" });
    let given = given.as_object().cloned().ok_or("not an object")?;
    service
        .update_one_by_id(stores, store, given, None, &InteractionProps::root())
        .await?;

    // Both write what they find of the bucket, and leave its name.
    now += Duration::minutes(15);
    discover_project(&h.deps, h.project, now).await?;
    now += Duration::minutes(15);
    read_connection(&h.deps, &account.clouds, h.project, connection, None, now).await?;
    assert_eq!(
        h.read(r#"SELECT "name", "nameAtSource", "providerResourceId" FROM "DataStore""#)
            .await?,
        vec![json!({
            "name": "Customer invoices",
            "nameAtSource": BUCKET,
            "providerResourceId": format!("arn:aws:s3:::{BUCKET}"),
        })]
    );

    account.asked();
    let fixed = run(RunResponseInput {
        pool: &h.pool,
        service,
        clouds: &account.clouds,
        encryption_secret: service.encryption_secret(),
        previous_encryption_secret: None,
        project_id: h.project,
        data_store_id: store,
        action: ResponseAction::BlockPublicAccess,
        user_id: None,
        data_security_issue_id: None,
        now,
    })
    .await?;
    assert!(
        fixed.changed && fixed.summary.contains(&format!("of bucket {BUCKET}")),
        "{fixed:?}"
    );
    assert_eq!(account.asked(), [BUCKET]);

    account.scan(&h, store).await?;
    assert_eq!(account.asked(), [BUCKET]);
    Ok(())
}
