//! A change to a store that holds sensitive data, from the record the cloud's activity log keeps
//! of the call to the alert of the rule library's rule: stored as a cloud connection's read
//! stores it, made a security event by the worker's own jobs, and judged by the project's rules,
//! those that run as events arrive and the scheduled ones (#17946).

use crate::common::real_time::{
    add_rule, close_queue, open_queue, stored, waiting, EVERY_EVENT, NOT_TOLD,
};
use crate::common::stored_jobs::StoredJobs;
use crate::detection_rules_pg_ch::{hooked_service, seed_project};
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_domain_core::cloud_reads::aws_changes::read_aws_trail_event;
use ou_domain_core::cloud_reads::changes::{record, ChangeSink, CloudChange};
use ou_domain_core::cloud_reads::oneuptime_aws_sessions::{
    remember, AwsRolePurpose, RememberAwsSession,
};
use ou_domain_core::cloud_savings::aws::role_session_name;
use ou_domain_platform::data_security::exposure::changes::response_action_store_feed_markdown;
use ou_domain_platform::detection_rule_evaluator::evaluate_due_detection_rules;
use ou_domain_platform::security_rule_library::all_library_rules;
use ou_security_rules::real_time::REAL_TIME_JOB;
use ou_testkit::{or_skip, TestClickHouseDatabase, TestPgDatabase};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const ACCOUNT: &str = "111122223333";
const REGION: &str = "us-east-1";
const ROLE_NAME: &str = "OneUptimeReadOnly";
/// The key AWS handed OneUptime for its session in the account.
const SESSION_KEY: &str = "ASIA2ONEUPTIMETEST01";

const BUCKET: &str = "AWS S3 Bucket";
const DATABASE: &str = "AWS RDS Instance";
const CLUSTER: &str = "AWS Aurora Cluster";

const MADE_PUBLIC: &str = "A sensitive bucket was made public";
const SHARED: &str = "A snapshot of a sensitive database was shared";
const UNPROTECTED: &str = "Protection was removed from a sensitive store";
const EXPORTED: &str = "A sensitive database was exported";

/// A server with one project, whose cloud connection reads one account of AWS.
struct Server {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    cache: Arc<LocalCacheBackend>,
    deps: ExecutorDeps,
    worker: StoredJobs,
    project: Uuid,
    connection: Uuid,
    _postgres: TestPgDatabase,
    _events: TestClickHouseDatabase,
}

async fn server() -> TestResult<Option<Server>> {
    let Some((postgres, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let Some((events, clickhouse)) = fresh_clickhouse_tables(&[
        "ChangeEventV1",
        "SecurityEventItemV1",
        "ThreatIntelIndicatorItemV1",
    ])
    .await?
    else {
        return Ok(None);
    };
    let project = seed_project(&pool).await?.project_id;
    let connection = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "isEnabled")
           VALUES ($1, 1, $2, 'Production', 'aws', '', true)"#,
    )
    .bind(connection)
    .bind(project)
    .execute(&pool)
    .await?;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let deps = ExecutorDeps::new(pool.clone(), hooked_service(&pool)?, cache.clone())
        .with_clickhouse(clickhouse.clone());
    let worker = StoredJobs::new(&deps).await?;
    Ok(Some(Server {
        pool,
        clickhouse,
        cache,
        deps,
        worker,
        project,
        connection,
        _postgres: postgres,
        _events: events,
    }))
}

/// A data store of the account, as rules name it.
struct Store {
    id: Uuid,
    entity: String,
}

impl Server {
    /// Has Data Security know the store `resource`, holding data as sensitive as `sensitivity`.
    async fn store(
        &self,
        kind: &str,
        resource: &str,
        sensitivity: &str,
        posture: Value,
    ) -> TestResult<Store> {
        let (id, key) = (Uuid::new_v4(), format!("cloud:aws:{kind}:{resource}"));
        let name = resource.rsplit(':').next().unwrap_or_default();
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "providerResourceId", "cloudAccountNumber", "region", "sensitivity",
                   "posture", "cloudConnectionId")
               VALUES ($1, 1, $2, $3, $4, $5, 'aws', $6, $7, $8, $9, $10, $11)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .bind(&key)
        .bind(kind)
        .bind(resource)
        .bind(ACCOUNT)
        .bind(REGION)
        .bind(sensitivity)
        .bind(posture)
        .bind(self.connection)
        .execute(&self.pool)
        .await?;
        Ok(Store {
            id,
            entity: format!("data-store:{key}"),
        })
    }

    async fn bucket(&self, name: &str, sensitivity: &str) -> TestResult<Store> {
        let resource = format!("arn:aws:s3:::{name}");
        self.store(BUCKET, &resource, sensitivity, json!({})).await
    }

    /// Adds the library's rules for changes to sensitive stores to the project.
    async fn add_rules(&self, is_real_time: bool) -> TestResult {
        for entry in all_library_rules()
            .iter()
            .filter(|entry| entry.sigma_rule_yaml.contains("data-security.store-change"))
        {
            sqlx::query(
                r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml",
                       "isEnabled", "isRealTime", "evaluationIntervalInMinutes", "groupByField",
                       "matchCountThreshold", "shouldCreateAlert", "shouldCreateIncident",
                       "shouldWriteDetectionFinding", "shouldCreateCase", "createdByActorType")
                   VALUES (gen_random_uuid(), 1, $1, $2, $3, true, $4, $5, $6, $7, true, false, true,
                           false, 'System')"#,
            )
            .bind(self.project)
            .bind(&entry.title)
            .bind(&entry.sigma_rule_yaml)
            .bind(is_real_time)
            .bind(entry.evaluation_interval_in_minutes)
            .bind(&entry.group_by_field)
            .bind(entry.match_count_threshold)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// The calls reach OneUptime at `at`, in a read of the cloud connection.
    async fn read_log(&self, calls: &[Value], at: DateTime<Utc>) -> TestResult {
        let changes: Vec<CloudChange> = calls
            .iter()
            .filter_map(|call| read_aws_trail_event(call, ACCOUNT, REGION))
            .collect();
        let sink = ChangeSink {
            pool: &self.pool,
            claims: Some(&*self.cache),
            cache: Some(&*self.cache),
            clickhouse: Some(&self.clickhouse),
        };
        let outcome = record(&sink, self.project, "aws", &changes, at).await;
        assert_eq!(outcome.recorded, calls.len(), "{outcome:?}");
        Ok(())
    }

    /// One turn of the schedule, run by the server's worker with the job it queues for the
    /// project.
    async fn look_for_changes(&self) -> TestResult {
        let turn = json!({ "jobName": "DataSecurity:RecordStoreChanges" });
        let mut ends = self.worker.run_alone(&turn).await?;
        ends.extend(
            self.worker
                .run("DataSecurity:RecordProjectStoreChanges")
                .await?,
        );
        assert!(
            ends.len() == 2 && ends.iter().all(Result::is_ok),
            "{ends:?}"
        );
        Ok(())
    }

    /// The security events the changes became, the earliest change first.
    async fn events(&self) -> TestResult<Vec<Value>> {
        let mut statement = Statement::from_sql(
            "SELECT toUnixTimestamp(time) AS stampedAt, statusName, message, primaryEntityId, attributes FROM ",
        );
        statement.push_identifier(self.clickhouse.database());
        statement.push_sql(
            ".SecurityEventItemV1 WHERE vendorName = 'OneUptime' AND productName = 'Data Security' AND projectId = ",
        );
        statement.push_param(ChParamType::String, self.project.to_string());
        statement.push_sql(" ORDER BY attributes['oneuptime.change.time'], message");
        Ok(self
            .clickhouse
            .query_statement_json_values(&statement, &QuerySettings::background())
            .await?)
    }

    async fn alerts(&self) -> TestResult<Vec<String>> {
        let mut titles: Vec<String> =
            sqlx::query_scalar(r#"SELECT "title" FROM "Alert" WHERE "projectId" = $1"#)
                .bind(self.project)
                .fetch_all(&self.pool)
                .await?;
        titles.sort();
        Ok(titles)
    }
}

/// A call some minutes ago, as CloudTrail's `LookupEvents` answers it: by whom, what it lists as
/// touched, and the record it keeps of the call, which `record` completes.
fn call(id: &str, operation: &str, minutes_ago: i64, touched: &Value, record: &Value) -> Value {
    let (service, name) = operation.split_once(':').unwrap_or_default();
    let source = format!("{service}.amazonaws.com");
    let mut kept = json!({
        "eventID": id,
        "eventName": name,
        "eventSource": source,
        "awsRegion": REGION,
        "recipientAccountId": ACCOUNT,
        "userIdentity": {
            "type": "IAMUser",
            "arn": format!("arn:aws:iam::{ACCOUNT}:user/alice"),
            "accountId": ACCOUNT,
            "userName": "alice",
        },
    });
    if let (Some(kept), Some(record)) = (kept.as_object_mut(), record.as_object()) {
        kept.extend(record.clone());
    }
    json!({
        "EventId": id,
        "EventName": name,
        "EventSource": source,
        "EventTime": (Utc::now() - Duration::minutes(minutes_ago)).timestamp(),
        "Username": "alice",
        "Resources": touched,
        "CloudTrailEvent": kept.to_string(),
    })
}

/// A call on a bucket, which CloudTrail names by its name.
fn on_bucket(id: &str, operation: &str, bucket: &str, mut parameters: Value) -> Value {
    parameters["bucketName"] = json!(bucket);
    call(
        id,
        operation,
        4,
        &json!([{ "ResourceType": "AWS::S3::Bucket", "ResourceName": bucket }]),
        &json!({ "requestParameters": parameters }),
    )
}

/// A change of who may restore a snapshot, which names the snapshot and not its database.
fn on_snapshot(id: &str, snapshot: &str, mut parameters: Value) -> Value {
    parameters["attributeName"] = json!("restore");
    parameters["dBSnapshotIdentifier"] = json!(snapshot);
    call(
        id,
        "rds:ModifyDBSnapshotAttribute",
        4,
        &json!([{ "ResourceType": "AWS::RDS::DBSnapshot", "ResourceName": snapshot }]),
        &json!({ "requestParameters": parameters }),
    )
}

/// The title of the alert `rule` opens about `store`.
fn alert(rule: &str, store: &Store) -> String {
    format!("[Detection] {rule} — {}", store.entity)
}

/// A day in the account: each change the rules are about, and beside them those that nobody is
/// to be woken for.
async fn each_change_opens_the_alert_of_its_rule(is_real_time: bool) -> TestResult {
    let server = or_skip!(server().await?);
    server.add_rules(is_real_time).await?;
    let database = |name: &str| format!("arn:aws:rds:{REGION}:{ACCOUNT}:db:{name}");

    let cards = server.bucket("example-cards", "Restricted").await?;
    let backups = server.bucket("example-backups", "Restricted").await?;
    let audit = server.bucket("example-audit", "Confidential").await?;
    // The scans found nothing in it, a person knows better.
    let invoices = server.bucket("example-invoices", "Public").await?;
    sqlx::query(
        r#"UPDATE "DataStore" SET "sensitivityOverride" = 'Confidential' WHERE "_id" = $1"#,
    )
    .bind(invoices.id)
    .execute(&server.pool)
    .await?;
    server.bucket("example-photos", "Restricted").await?;
    server.bucket("example-site", "Internal").await?;
    let orders = server
        .store(
            DATABASE,
            &database("orders"),
            "Restricted",
            json!({ "snapshotIds": ["orders-by-hand"] }),
        )
        .await?;
    let users = server
        .store(DATABASE, &database("users"), "Restricted", json!({}))
        .await?;
    let ledger = server
        .store(
            CLUSTER,
            &format!("arn:aws:rds:{REGION}:{ACCOUNT}:cluster:ledger"),
            "Confidential",
            json!({}),
        )
        .await?;

    let to_an_account = json!({ "valuesToAdd": ["444455556666"] });
    let mut refused = on_bucket("refused", "s3:PutBucketPolicy", "example-photos", json!({}));
    let mut kept: Value =
        serde_json::from_str(refused["CloudTrailEvent"].as_str().unwrap_or_default())?;
    kept["errorCode"] = json!("AccessDenied");
    refused["CloudTrailEvent"] = json!(kept.to_string());
    server
        .read_log(
            &[
                on_bucket("policy", "s3:PutBucketPolicy", "example-cards", json!({})),
                on_bucket(
                    "encryption",
                    "s3:DeleteBucketEncryption",
                    "example-invoices",
                    json!({}),
                ),
                on_bucket(
                    "versioning",
                    "s3:PutBucketVersioning",
                    "example-backups",
                    json!({ "VersioningConfiguration": { "Status": "Suspended" } }),
                ),
                on_bucket(
                    "logging",
                    "s3:PutBucketLogging",
                    "example-audit",
                    json!({ "BucketLoggingStatus": {} }),
                ),
                on_snapshot("share", "orders-by-hand", to_an_account.clone()),
                // One made since Data Security last read the database.
                call(
                    "made",
                    "rds:CreateDBSnapshot",
                    9,
                    &json!([]),
                    &json!({ "requestParameters": {
                        "dBSnapshotIdentifier": "just-made", "dBInstanceIdentifier": "users" } }),
                ),
                on_snapshot("share-new", "just-made", to_an_account.clone()),
                // An automated snapshot of the cluster, into a bucket that is sensitive too.
                call(
                    "export",
                    "rds:StartExportTask",
                    4,
                    &json!([{ "ResourceType": "AWS::S3::Bucket", "ResourceName": "example-cards" }]),
                    &json!({ "requestParameters": {
                        "sourceArn": format!(
                            "arn:aws:rds:{REGION}:{ACCOUNT}:cluster-snapshot:rds:ledger-2026-12-24-03-10"
                        ),
                        "s3BucketName": "example-cards",
                        "exportTaskIdentifier": "ledger-export",
                    } }),
                ),
                // Refused, turned on, of a store with nothing sensitive, of one nobody knows, and
                // access that was only taken away.
                refused,
                on_bucket(
                    "versioning-on",
                    "s3:PutBucketVersioning",
                    "example-photos",
                    json!({ "VersioningConfiguration": { "Status": "Enabled" } }),
                ),
                on_bucket("site", "s3:PutBucketPolicy", "example-site", json!({})),
                on_bucket("unknown", "s3:PutBucketPolicy", "example-other", json!({})),
                on_snapshot("somebody", "nobody-s", to_an_account),
                on_snapshot(
                    "revoke",
                    "orders-by-hand",
                    json!({ "valuesToRemove": ["444455556666"] }),
                ),
            ],
            Utc::now(),
        )
        .await?;

    server.look_for_changes().await?;
    if is_real_time {
        let ends = server.worker.run(REAL_TIME_JOB).await?;
        assert!(
            !ends.is_empty() && ends.iter().all(Result::is_ok),
            "{ends:?}"
        );
    } else {
        let later = Utc::now() + Duration::minutes(5);
        let judged =
            evaluate_due_detection_rules(&server.deps, later, StdDuration::from_secs(120)).await?;
        assert_eq!(
            (judged.rules_evaluated, judged.rules_failed),
            (4, 0),
            "{judged:?}"
        );
    }

    let mut expected = [
        alert(MADE_PUBLIC, &cards),
        alert(UNPROTECTED, &invoices),
        alert(UNPROTECTED, &backups),
        alert(UNPROTECTED, &audit),
        alert(SHARED, &orders),
        alert(SHARED, &users),
        alert(EXPORTED, &ledger),
    ];
    expected.sort();
    assert_eq!(server.alerts().await?, expected);
    Ok(())
}

#[tokio::test]
async fn a_change_to_a_sensitive_store_opens_the_alert_of_its_rule_as_it_arrives() -> TestResult {
    each_change_opens_the_alert_of_its_rule(true).await
}

#[tokio::test]
async fn a_change_to_a_sensitive_store_opens_the_alert_of_its_scheduled_rule() -> TestResult {
    each_change_opens_the_alert_of_its_rule(false).await
}

/// The schedule reads a day of changes again and again: a store may be found sensitive only
/// after its change.
#[tokio::test]
async fn a_change_becomes_one_event_however_often_it_is_read_and_up_to_a_day_later() -> TestResult {
    let server = or_skip!(server().await?);
    let cards = server.bucket("example-cards", "Restricted").await?;
    let people = server.bucket("example-people", "Internal").await?;
    let now = Utc::now();
    for (id, bucket, hours_ago) in [
        ("too-old", "example-cards", 25),
        ("yesterday", "example-cards", 23),
        ("early", "example-people", 3),
        ("now", "example-cards", 0),
    ] {
        let arrived_at = now - Duration::hours(hours_ago);
        let mut call = on_bucket(id, "s3:PutBucketPolicy", bucket, json!({}));
        call["EventTime"] = json!((arrived_at - Duration::minutes(4)).timestamp());
        server.read_log(&[call], arrived_at).await?;
    }
    let told = |events: &[Value]| -> Vec<(String, String)> {
        let text = |event: &Value, key: &str| {
            let value = &event["attributes"][key];
            value.as_str().unwrap_or_default().to_string()
        };
        let mut told: Vec<(String, String)> = events
            .iter()
            .map(|event| {
                (
                    text(event, "oneuptime.cloud.event_id"),
                    text(event, "oneuptime.data_store.entity"),
                )
            })
            .collect();
        told.sort();
        told
    };
    let of = |id: &str, store: &Store| (id.to_string(), store.entity.clone());

    server.look_for_changes().await?;
    let first = server.events().await?;
    assert_eq!(told(&first), [of("now", &cards), of("yesterday", &cards)]);
    for event in &first {
        // A rule reads events by their time, and would have passed the change by: the event has
        // the time it is written at, and says when the change was.
        let stamped_at = event["stampedAt"].as_i64().unwrap_or_default();
        assert!(stamped_at >= now.timestamp(), "{event}");
        let changed_at = event["attributes"]["oneuptime.change.time"]
            .as_str()
            .unwrap_or_default();
        assert!(
            DateTime::parse_from_rfc3339(changed_at)? < now - Duration::minutes(3),
            "{event}"
        );
        assert_eq!(event["statusName"], "Success");
        assert_eq!(
            event["message"],
            "alice ran s3:PutBucketPolicy on example-cards, AWS S3 Bucket holding Restricted data."
        );
    }

    server.look_for_changes().await?;
    assert_eq!(server.events().await?, first);

    sqlx::query(r#"UPDATE "DataStore" SET "sensitivity" = 'Restricted' WHERE "_id" = $1"#)
        .bind(people.id)
        .execute(&server.pool)
        .await?;
    server.look_for_changes().await?;
    assert_eq!(
        told(&server.events().await?),
        [
            of("early", &people),
            of("now", &cards),
            of("yesterday", &cards)
        ]
    );

    // All of them under one service of the project's.
    let services: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Service" WHERE "projectId" = $1 AND "name" = 'OneUptime Data Security'"#,
    )
    .bind(server.project)
    .fetch_all(&server.pool)
    .await?;
    assert_eq!(services.len(), 1);
    let filed: Vec<Value> = server.events().await?;
    assert!(filed
        .iter()
        .all(|event| event["primaryEntityId"] == json!(services[0].to_string())));
    Ok(())
}

/// Data Security blocks a bucket's public access, and takes accounts off a snapshot, in the
/// session of the store's cloud connection. Whoever else has the session's name is no OneUptime.
#[tokio::test]
async fn a_change_oneuptime_made_itself_says_so_and_names_its_response() -> TestResult {
    let server = or_skip!(server().await?);
    let cards = server.bucket("example-cards", "Restricted").await?;
    server
        .store(
            DATABASE,
            &format!("arn:aws:rds:{REGION}:{ACCOUNT}:db:orders"),
            "Restricted",
            json!({ "snapshotIds": ["orders-by-hand"] }),
        )
        .await?;
    let now = Utc::now();
    let role = format!("arn:aws:iam::{ACCOUNT}:role/{ROLE_NAME}");
    let issued_at_ms = (now - Duration::minutes(10)).timestamp_millis();
    remember(
        &*server.cache,
        RememberAwsSession {
            project_id: &server.project.to_string(),
            connection_id: &server.connection.to_string(),
            role_arn: &role,
            purpose: AwsRolePurpose::CloudConnect,
            access_key_id: SESSION_KEY,
            issued_at_ms,
            expires_at_ms: issued_at_ms + 3_600_000,
        },
        now,
    )
    .await;
    let line = Uuid::new_v4();
    let words = response_action_store_feed_markdown("Block public access", true, "Blocked it.");
    sqlx::query(
        r##"INSERT INTO "DataStoreFeed" ("_id", "version", "projectId", "dataStoreId",
               "dataStoreFeedEventType", "displayColor", "feedInfoInMarkdown", "createdAt")
           VALUES ($1, 1, $2, $3, 'ResponseActionTaken', '#16a34a', $4, $5)"##,
    )
    .bind(line)
    .bind(server.project)
    .bind(cards.id)
    .bind(words.as_str())
    .bind(now - Duration::minutes(3))
    .execute(&server.pool)
    .await?;

    let session = role_session_name(&server.connection.to_string());
    // The session's own name, by the key AWS handed OneUptime or by another one.
    let in_the_session = |mut call: Value, key: &str| -> TestResult<Value> {
        let mut kept: Value =
            serde_json::from_str(call["CloudTrailEvent"].as_str().unwrap_or_default())?;
        kept["userIdentity"] = json!({
            "type": "AssumedRole",
            "principalId": format!("AROA2ONEUPTIMEROLE01:{session}"),
            "arn": format!("arn:aws:sts::{ACCOUNT}:assumed-role/{ROLE_NAME}/{session}"),
            "accountId": ACCOUNT,
            "accessKeyId": key,
            "sessionContext": { "sessionIssuer": { "type": "Role", "arn": role, "accountId": ACCOUNT } },
        });
        call["CloudTrailEvent"] = json!(kept.to_string());
        call["Username"] = json!(session);
        Ok(call)
    };
    let block = |id: &str| {
        on_bucket(
            id,
            "s3:PutBucketPublicAccessBlock",
            "example-cards",
            json!({}),
        )
    };
    let revoke = on_snapshot(
        "own-revoke",
        "orders-by-hand",
        json!({ "valuesToRemove": ["all"] }),
    );
    server
        .read_log(
            &[
                in_the_session(block("own"), SESSION_KEY)?,
                in_the_session(block("pretended"), "ASIA2SOMEBODYELSE001")?,
                in_the_session(revoke, SESSION_KEY)?,
            ],
            now,
        )
        .await?;
    server.look_for_changes().await?;

    let events = server.events().await?;
    let of = |id: &str| {
        events
            .iter()
            .map(|event| &event["attributes"])
            .find(|attributes| attributes["oneuptime.cloud.event_id"] == json!(id))
    };
    // What only took access away shared nothing.
    assert_eq!(events.len(), 2, "{events:?}");
    let own = of("own").ok_or("OneUptime's own change is no event")?;
    assert_eq!(own["oneuptime.actor"], "oneuptime");
    assert_eq!(
        own["oneuptime.data_store.response_action"],
        "Block public access"
    );
    assert_eq!(
        own["oneuptime.data_store.response_feed_item_id"],
        json!(line.to_string())
    );
    let pretended = of("pretended").ok_or("the change of another key is no event")?;
    for key in ["oneuptime.actor", "oneuptime.data_store.response_action"] {
        assert_eq!(pretended.get(key), None, "{key}");
    }
    Ok(())
}

/// The project's rules that run in real time hear of an event before it is stored (#18824).
#[tokio::test]
async fn a_change_the_rules_cannot_be_told_of_is_not_stored_and_read_again() -> TestResult {
    let server = or_skip!(server().await?);
    server.bucket("example-cards", "Restricted").await?;
    add_rule(&server.pool, server.project, EVERY_EVENT, 1).await?;
    let change = on_bucket("changed", "s3:PutBucketPolicy", "example-cards", json!({}));
    server.read_log(&[change], Utc::now()).await?;

    close_queue(&server.pool).await?;
    let turn = json!({ "jobName": "DataSecurity:RecordStoreChanges" });
    server.worker.run_alone(&turn).await?;
    let job = "DataSecurity:RecordProjectStoreChanges";
    let ended = server.worker.run_next(job).await?;
    let Some(Err(error)) = &ended else {
        return Err(format!("{ended:?}").into());
    };
    assert!(error.contains(NOT_TOLD), "{error}");
    assert!(server.events().await?.is_empty());

    open_queue(&server.pool).await?;
    server.look_for_changes().await?;
    let events = stored(&server.clickhouse, server.project).await?;
    assert_eq!(events.len(), 1);
    assert_eq!(waiting(&server.pool).await?, events);
    // The next turn finds it stored: the queue is empty when it begins.
    server.look_for_changes().await?;
    assert_eq!(stored(&server.clickhouse, server.project).await?, events);
    assert!(waiting(&server.pool).await?.is_empty());
    Ok(())
}
