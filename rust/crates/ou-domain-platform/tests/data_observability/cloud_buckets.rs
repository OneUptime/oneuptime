//! The watched paths of the buckets in a customer's clouds, listed through the server's own
//! clients of them: by the name a bucket has there, and in AWS only as a role that is known to
//! refuse whoever does not have the project's external id.

use crate::collect_engines::{
    asset_row, generate_test_rsa_pkcs8_pem, insert_cloud_connection, insert_store, pg_service,
    ThisMachine, SECRET,
};
use crate::support::{database, project, RecordingWriter, TestResult};
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::Router;
use ou_cache::LocalCacheBackend;
use ou_domain_core::cloud_savings::aws::{role_without_external_id_message, AwsKeys};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_observability::collection::{
    claim_and_queue_due_stores, collect_store, CollectionContext,
};
use ou_domain_platform::data_observability::table_health_ingest::NoWatchedTableLimit;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

const DENIED: &str = "<ErrorResponse><Error><Code>AccessDenied</Code></Error></ErrorResponse>";
const SESSION: &str = "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIAEXAMPLE</AccessKeyId><SecretAccessKey>a made-up secret</SecretAccessKey><SessionToken>a made-up token</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>";
const S3_LIST: &str = "<ListBucketResult><IsTruncated>false</IsTruncated>\
    <Contents><Key>exports/orders.parquet</Key><LastModified>2026-06-01T11:50:00.000Z</LastModified><Size>4096</Size><StorageClass>STANDARD</StorageClass></Contents>\
    <Contents><Key>exports/cold.parquet</Key><LastModified>2026-06-01T11:59:00.000Z</LastModified><Size>9999</Size><StorageClass>GLACIER</StorageClass></Contents>\
    </ListBucketResult>";
const AZURE_LIST: &str = "<EnumerationResults><Blobs>\
    <Blob><Name>daily</Name><Properties><ResourceType>directory</ResourceType><Content-Length>0</Content-Length></Properties></Blob>\
    <Blob><Name>daily/part-0.csv</Name><Properties><Last-Modified>Mon, 01 Jun 2026 11:55:00 GMT</Last-Modified><Content-Length>2048</Content-Length></Properties></Blob>\
    </Blobs><NextMarker/></EnumerationResults>";
const GOOGLE_LIST: &str = r#"{"items": [{"name": "raw/events.json", "size": "1536", "updated": "2026-06-01T11:45:00.000Z"}]}"#;

/// AWS, Google Cloud and Azure, with a bucket in each.
#[derive(Default)]
struct World {
    /// What AWS answers a check of the project's role, when not that it needs its external id.
    says_of_role: Mutex<Option<(u16, &'static str)>>,
    /// The buckets it was asked for.
    asked_for: Mutex<Vec<String>>,
}

impl World {
    async fn start(self: &Arc<Self>) -> Result<Clouds, Box<dyn std::error::Error>> {
        let app = Router::new().fallback(answer).with_state(Arc::clone(self));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(clouds_at(&base)?)
    }

    fn answer(&self, path: &str, asked: &str) -> (u16, &'static str) {
        if path.starts_with("/aws/sts/") {
            // Only a check gives its session a policy, which allows nothing.
            return if asked.contains("&Policy=") {
                self.says_of_role.lock().unwrap_or((403, DENIED))
            } else {
                (200, SESSION)
            };
        }
        if path.starts_with("/azure-login/") || path == "/gcp-token" {
            return (200, r#"{"access_token": "a-token", "expires_in": 3600}"#);
        }
        self.asked_for.lock().push(path.to_string());
        match path {
            "/aws/s3/us-east-1/acme-lake" => (200, S3_LIST),
            "/gcp-storage/b/acme-events/o" => (200, GOOGLE_LIST),
            "/azure-blob/acmelake/landing" => (200, AZURE_LIST),
            _ => (404, ""),
        }
    }
}

async fn answer(
    State(world): State<Arc<World>>,
    uri: Uri,
    asked: String,
) -> (StatusCode, &'static str) {
    let (status, said) = world.answer(uri.path(), &asked);
    (StatusCode::from_u16(status).unwrap_or_default(), said)
}

fn clouds_at(base: &str) -> Result<Clouds, String> {
    let server = AwsKeys {
        access_key_id: "AKIAEXAMPLE".to_string(),
        secret_access_key: "a made-up secret".to_string(),
        session_token: None,
    };
    Clouds::local(base, server)
}

/// A bucket that people gave a name of their own, found by a connection to its cloud.
async fn bucket(
    pool: &PgPool,
    project_id: Uuid,
    kind: &str,
    cloud_id: &str,
    paths: &str,
    (provider, config, secrets): (&str, Value, Value),
) -> Result<Uuid, sqlx::Error> {
    let connection =
        insert_cloud_connection(pool, project_id, provider, config, secrets, true).await?;
    let store = insert_store(pool, project_id, "Our exports", kind, None).await?;
    sqlx::query(
        r#"UPDATE "DataStore" SET "cloudConnectionId" = $2, "providerResourceId" = $3,
                                  "watchedPaths" = $4, region = 'us-east-1' WHERE "_id" = $1"#,
    )
    .bind(store)
    .bind(connection)
    .bind(cloud_id)
    .bind(paths)
    .execute(pool)
    .await?;
    Ok(store)
}

/// How the last collection of a store went, and what it says of it.
async fn state_of(pool: &PgPool, store: Uuid) -> Result<(String, String), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT COALESCE("tableHealthStatus", ''), COALESCE("tableHealthMessage", '')
           FROM "DataStore" WHERE "_id" = $1"#,
    )
    .bind(store)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn a_buckets_watched_paths_are_read_whatever_people_call_it() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let key = json!({
        "client_email": "storage@acme-gcp.iam.gserviceaccount.com",
        "private_key": generate_test_rsa_pkcs8_pem()?,
        "token_uri": "https://oauth2.googleapis.com/token"
    });
    let buckets = [
        (
            "AWS S3 Bucket",
            "arn:aws:s3:::acme-lake",
            "exports/",
            (
                "aws",
                json!({ "authMethod": "aws-access-key" }),
                json!({ "accessKeyId": "AKIAEXAMPLE", "secretAccessKey": "a made-up secret" }),
            ),
            ("acme-lake.exports/", 4096_i64),
        ),
        (
            "Google Cloud Storage Bucket",
            "//storage.googleapis.com/acme-events",
            "raw/",
            (
                "gcp",
                json!({}),
                json!({ "serviceAccountKey": key.to_string() }),
            ),
            ("acme-events.raw/", 1536),
        ),
        (
            "Azure Storage Account",
            "/subscriptions/1/resourceGroups/data/providers/Microsoft.Storage/storageAccounts/acmelake",
            "landing/daily/",
            (
                "azure",
                json!({
                    "tenantId": "contoso.onmicrosoft.com",
                    "clientId": "11111111-2222-3333-4444-555555555555"
                }),
                json!({ "clientSecret": "a made-up secret" }),
            ),
            ("landing.daily/", 2048),
        ),
    ];
    let mut stores = Vec::new();
    for (kind, cloud_id, paths, connection, expected) in buckets {
        let store = bucket(&pool, project_id, kind, cloud_id, paths, connection).await?;
        stores.push((store, expected));
    }
    assert_eq!(claim_and_queue_due_stores(&pool, &|| false).await?, 3);

    let clouds = Arc::new(World::default()).start().await?;
    let service = pg_service(&pool);
    let writer = RecordingWriter::default();
    let ctx = CollectionContext {
        pool: &pool,
        service: &service,
        cache: &LocalCacheBackend::new(16),
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
        guard: &ThisMachine,
        encryption_secret: SECRET,
        previous_encryption_secret: None,
        transport: None,
        clouds: Some(&clouds),
    };
    for (store, (path, size)) in &stores {
        let read = collect_store(&ctx, project_id, *store).await?;
        let read = read.ok_or_else(|| format!("{path} was not read"))?;
        assert_eq!(read.created, 1, "{path}");
        let row = asset_row(&pool, *store, path).await?;
        assert_eq!(row.try_get::<String, _>("assetKind")?, "Storage Path");
        // An archived object and a folder are not counted.
        assert_eq!(row.try_get::<Option<i64>, _>("rowCount")?, Some(1));
        assert_eq!(row.try_get::<Option<i64>, _>("sizeInBytes")?, Some(*size));
    }
    // A path has metrics, and no lineage.
    let lineage: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "DataAssetLineage""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(lineage, 0);
    assert!(!writer.rows().is_empty());

    // Nothing is read over a connection that is off, nor on a server without a client.
    let (first, _) = stores.first().ok_or("no store")?;
    let without = CollectionContext {
        clouds: None,
        ..ctx.clone()
    };
    assert!(collect_store(&without, project_id, *first).await?.is_none());
    let said = "Cloud connections are not configured on this server.";
    assert_eq!(
        state_of(&pool, *first).await?,
        ("Failed".into(), said.into())
    );
    sqlx::query(r#"UPDATE "CloudConnection" SET "isEnabled" = false"#)
        .execute(&pool)
        .await?;
    assert!(collect_store(&ctx, project_id, *first).await?.is_none());
    let said = "This bucket's cloud connection is off or gone.";
    assert_eq!(
        state_of(&pool, *first).await?,
        ("Failed".into(), said.into())
    );
    Ok(())
}

/// Only AWS's refusal of another external id lets the project's role be used. While its answer
/// says nothing of the role, no bucket is listed, its store says why, and the next collection
/// asks again.
#[tokio::test]
async fn a_bucket_is_listed_only_as_a_role_known_to_need_its_external_id() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let service = pg_service(&pool);
    let writer = RecordingWriter::default();
    let slow = "AWS asked OneUptime to slow down while it checked that the role";
    let unanswered = "AWS did not answer while OneUptime checked that the role";
    let unknown = "OneUptime could not check that the role";
    let open_to_all = role_without_external_id_message(&project_id.to_string());
    let nobody = {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        format!("http://{}", listener.local_addr()?)
    };
    for (says_of_role, words) in [
        (Some((200, SESSION)), open_to_all.as_str()),
        (Some((400, "<Error><Code>Throttling</Code></Error>")), slow),
        (Some((429, "")), slow),
        (Some((500, "")), unanswered),
        (Some((503, "<html>")), unanswered),
        (Some((200, "")), unanswered),
        (Some((200, "<html>")), unanswered),
        (Some((403, "<html>")), unknown),
        // Nobody is there to ask.
        (None, unanswered),
    ] {
        let store = bucket(
            &pool,
            project_id,
            "AWS S3 Bucket",
            "arn:aws:s3:::acme-lake",
            "exports/\nexports/orders",
            (
                "aws",
                json!({
                    "authMethod": "aws-role",
                    "roleArn": "arn:aws:iam::123456789012:role/OneUptimeReadOnly"
                }),
                json!({}),
            ),
        )
        .await?;
        let world = Arc::new(World::default());
        *world.says_of_role.lock() = says_of_role;
        let answered = world.start().await?;
        let clouds = match says_of_role {
            Some(_) => answered.clone(),
            None => clouds_at(&nobody)?,
        };
        let ctx = CollectionContext {
            pool: &pool,
            service: &service,
            cache: &LocalCacheBackend::new(16),
            writer: &writer,
            watched_tables: &NoWatchedTableLimit,
            guard: &ThisMachine,
            encryption_secret: SECRET,
            previous_encryption_secret: None,
            transport: None,
            clouds: Some(&clouds),
        };
        let read = collect_store(&ctx, project_id, store).await?;
        assert!(read.is_none(), "{says_of_role:?}");
        let (status, said) = state_of(&pool, store).await?;
        assert_eq!(status, "Failed", "{says_of_role:?}");
        assert!(said.starts_with(words), "{says_of_role:?}: {said}");
        assert!(world.asked_for.lock().is_empty(), "{says_of_role:?}");

        // The role needs its external id, and AWS says so. What was found of it is kept, and an
        // answer that found nothing is not.
        *world.says_of_role.lock() = None;
        let next = CollectionContext {
            clouds: Some(&answered),
            ..ctx.clone()
        };
        let read = collect_store(&next, project_id, store).await?;
        let is_kept = words == open_to_all;
        assert_eq!(
            read.map(|it| it.created),
            (!is_kept).then_some(2),
            "{says_of_role:?}"
        );
        assert_eq!(
            world.asked_for.lock().is_empty(),
            is_kept,
            "{says_of_role:?}"
        );
    }
    Ok(())
}
