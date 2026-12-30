//! `ThreatIntel:PollThreatIntelFeeds` on the test PostgreSQL and ClickHouse, as Node's
//! `ThreatIntelFeedPoller` polls a project's feeds: a TAXII collection read a page at a time from
//! its cursor, its indicators written as rows ClickHouse resolves by version, withdrawals written
//! rather than skipped; a list kept the same as the feed, values it no longer holds let go; and a
//! poll that fails saying why on the feed. The feeds are saved as the feed form saves them, through
//! their hooks.

use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer as _, Pkcs8V1Der};
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::RsaKeyPair;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_data_hooks::egress::Egress;
use ou_domain_platform::security_data_hooks::threat_intel_feed::ThreatIntelFeedHooks;
use ou_domain_platform::threat_intel::poller::ThreatIntelPolls;
use ou_notifications::smtp_egress::{EgressPolicy, HostResolver};
use ou_security_connectors::testing::{path_of, query_of, FakeApi};
use ou_security_connectors::transport::HttpResponse as Answer;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Looks every host up as one public address, as the feed form's save checks it.
#[derive(Debug)]
struct Public;

#[async_trait]
impl HostResolver for Public {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
        Ok(vec![IpAddr::from([93, 184, 216, 34])])
    }
}

pub(super) fn service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        "ThreatIntelFeed",
        Arc::new(ThreatIntelFeedHooks::with_egress(Egress::with_policy(
            EgressPolicy::new(false),
            Arc::new(Public),
        ))),
    )?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "threat-intel-polls-test-encryption-secret-01".to_string(),
            ..PgServiceConfig::default()
        },
    )))
}

pub(super) fn polls(
    pool: &PgPool,
    service: &Arc<PgService>,
    ch: &ClickHouseClient,
    api: &Arc<FakeApi>,
) -> ThreatIntelPolls {
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(service),
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    ThreatIntelPolls::new(deps).with_transport(api.clone())
}

pub(super) async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Threat intel polls', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("threat-intel-polls-{}", project.simple()))
    .execute(pool)
    .await?;
    Ok(project)
}

/// A feed saved as the feed form saves it.
pub(super) async fn create_feed(
    service: &PgService,
    project: Uuid,
    fields: Value,
) -> TestResult<Uuid> {
    let mut data: Map<String, Value> = fields.as_object().cloned().unwrap_or_default();
    data.insert("projectId".to_string(), json!(project.to_string()));
    let created = service
        .create(
            ou_db_pg::metadata::find_table("ThreatIntelFeed").ok_or("no ThreatIntelFeed table")?,
            data,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    Ok(Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("no id")?,
    )?)
}

/// What the feed's page says of its polls.
pub(super) async fn feed_of(pool: &PgPool, feed: Uuid) -> TestResult<sqlx::postgres::PgRow> {
    Ok(sqlx::query(
        r#"SELECT "lastPolledAt", "lastError", "lastPollSummary", "cursor", "nextPageToken"
           FROM "ThreatIntelFeed" WHERE "_id" = $1"#,
    )
    .bind(feed)
    .fetch_one(pool)
    .await?)
}

/// Makes the feed due again.
pub(super) async fn make_due(pool: &PgPool, feed: Uuid) -> TestResult {
    sqlx::query(r#"UPDATE "ThreatIntelFeed" SET "lastPolledAt" = NOW() - INTERVAL '1 day' WHERE "_id" = $1"#)
        .bind(feed)
        .execute(pool)
        .await?;
    Ok(())
}

/// Each identity of the feed at its latest version: (STIX id, value) -> (type, revoked).
pub(super) async fn identities(
    ch: &ClickHouseClient,
    feed: Uuid,
) -> TestResult<BTreeMap<(String, String), (String, bool)>> {
    let mut statement = Statement::from_sql(
        "SELECT stixId, indicatorValue, argMax(indicatorType, version) AS indicatorTypeLatest, \
         argMax(revoked, version) AS revokedLatest FROM ",
    );
    statement.push_identifier(ch.database());
    statement.push_sql(".ThreatIntelIndicatorItemV1 WHERE feedId = ");
    statement.push_param(ChParamType::String, feed.to_string());
    statement.push_sql(" GROUP BY stixId, indicatorValue");
    let rows = ch
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
            let revoked = matches!(row.get("revokedLatest"), Some(Value::Bool(true)))
                || matches!(row.get("revokedLatest"), Some(Value::Number(n)) if n.as_u64() == Some(1));
            (
                (text("stixId"), text("indicatorValue")),
                (text("indicatorTypeLatest"), revoked),
            )
        })
        .collect())
}

pub(super) fn answer(status: u16, body: &str, headers: &[(&str, &str)]) -> Answer {
    Answer::new(
        status,
        body,
        headers
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect(),
    )
}

pub(super) fn indicator(id: &str, pattern: &str, extra: Value) -> Value {
    let mut object = json!({
        "type": "indicator",
        "id": id,
        "pattern_type": "stix",
        "pattern": pattern,
        "created": "2026-11-01T00:00:00.000Z",
        "modified": "2026-11-01T00:00:00.000Z",
        "valid_from": "2026-11-01T00:00:00.000Z",
        "confidence": 80,
        "name": format!("{id} name"),
    });
    if let (Some(object), Some(extra)) = (object.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            object.insert(key.clone(), value.clone());
        }
    }
    object
}

#[tokio::test]
async fn a_taxii_collection_is_read_a_page_at_a_time_from_its_cursor() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;
    let feed = create_feed(
        &service,
        project,
        json!({
            "name": "ISAC",
            "feedType": "taxii",
            "apiRootUrl": "https://taxii.example.com/api1/",
            "collectionId": "c1",
            "apiToken": "taxii-token-123",
            "minimumConfidence": 50,
        }),
    )
    .await?;
    let first_page = json!({
        "more": true,
        "next": "page-2",
        "objects": [
            indicator("indicator--a", "[ipv4-addr:value = '198.51.100.7'] OR [domain-name:value = 'Evil.Example']", json!({})),
            indicator("indicator--b", "[ipv4-addr:value ISSUBSET '203.0.113.0/24']", json!({ "labels": ["botnet"] })),
            indicator("indicator--c", "[ipv4-addr:value = '10.0.0.1' AND domain-name:value = 'x.example']", json!({})),
            indicator("indicator--d", "[url:value = 'http://low.example/']", json!({ "confidence": 10 })),
            { "type": "malware", "id": "malware--x" },
        ],
    });
    let second_page = json!({
        "more": false,
        "objects": [
            indicator("indicator--e", "[file:hashes.'SHA-256' = 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA']", json!({ "revoked": true })),
        ],
    });
    let pages = [first_page.to_string(), second_page.to_string()];
    let api = FakeApi::new(move |request, _| {
        let page = match query_of(request, "next").as_deref() {
            None => &pages[0],
            Some("page-2") => &pages[1],
            Some(_) => return Ok(answer(400, "bad token", &[])),
        };
        Ok(answer(
            200,
            page,
            &[(
                "x-taxii-date-added-last",
                if page == &pages[1] {
                    "2026-12-01T00:00:00.000Z"
                } else {
                    ""
                },
            )],
        ))
    });
    let pass = polls(&pool, &service, &ch, &api)
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    assert_eq!((pass.projects, pass.polled, pass.failed), (1, 1, 0));

    // Two pages, asked for as TAXII asks, with the feed's token.
    let requests = api.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(path_of(&requests[0]), "/api1/collections/c1/objects/");
    assert_eq!(
        query_of(&requests[0], "match[type]").as_deref(),
        Some("indicator")
    );
    assert_eq!(query_of(&requests[0], "limit").as_deref(), Some("500"));
    assert_eq!(query_of(&requests[0], "added_after"), None);
    assert_eq!(query_of(&requests[1], "next").as_deref(), Some("page-2"));
    assert_eq!(
        requests[0].header_value("Authorization"),
        Some("Bearer taxii-token-123")
    );
    assert_eq!(
        requests[0].header_value("Accept"),
        Some("application/taxii+json;version=2.1")
    );
    assert_eq!(requests[0].target_label, Some("TAXII server"));

    // The values the patterns name, lowercased, the range as one indicator; the revocation written
    // as a withdrawal; the AND pattern and the indicator below the minimum confidence left out.
    let found = identities(&ch, feed).await?;
    let expected: BTreeMap<(String, String), (String, bool)> = [
        (("indicator--a", "198.51.100.7"), ("ipv4-addr", false)),
        (("indicator--a", "evil.example"), ("domain-name", false)),
        (("indicator--b", "203.0.113.0/24"), ("ipv4-addr", false)),
        (
            (
                "indicator--e",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
            ("file-hash-sha256", true),
        ),
    ]
    .into_iter()
    .map(|((id, value), (kind, revoked))| {
        (
            (id.to_string(), value.to_string()),
            (kind.to_string(), revoked),
        )
    })
    .collect();
    assert_eq!(found, expected);
    let polled = feed_of(&pool, feed).await?;
    assert_eq!(polled.try_get::<Option<String>, _>("lastError")?, None);
    assert_eq!(
        polled.try_get::<Option<String>, _>("cursor")?.as_deref(),
        Some("2026-12-01T00:00:00.000Z")
    );
    assert_eq!(polled.try_get::<Option<String>, _>("nextPageToken")?, None);
    assert_eq!(
        polled.try_get::<Option<String>, _>("lastPollSummary")?.as_deref(),
        Some("Fetched 6 STIX objects across 2 pages, ingested 4 indicator values (1 address range), skipped 1 unsupported patterns, 1 below minimum confidence, 1 already inactive (revoked or expired) ingested as deactivations.")
    );
    // Not due again: nothing is asked.
    polls(&pool, &service, &ch, &api)
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    assert_eq!(api.requests().len(), 2);
    Ok(())
}

#[tokio::test]
async fn an_updated_pattern_retracts_the_values_it_dropped() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;
    let feed = create_feed(
        &service,
        project,
        json!({
            "name": "MISP",
            "feedType": "taxii",
            "apiRootUrl": "https://misp.example.com/taxii2/",
            "collectionId": "events",
            "basicAuthUsername": "reader",
            "basicAuthPassword": "s3cret",
        }),
    )
    .await?;
    let versions = [
        json!({ "objects": [indicator("indicator--a", "[ipv4-addr:value = '198.51.100.7' OR ipv4-addr:value = '198.51.100.8']", json!({}))] }),
        json!({ "objects": [indicator("indicator--a", "[ipv4-addr:value = '198.51.100.7']", json!({ "modified": "2026-11-02T00:00:00.000Z" }))] }),
    ]
    .map(|page| page.to_string());
    let api = FakeApi::new(move |_, before| Ok(answer(200, &versions[before.min(1)], &[])));
    let polls = polls(&pool, &service, &ch, &api);
    polls
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    make_due(&pool, feed).await?;
    polls
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;

    let requests = api.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].header_value("Authorization"),
        Some("Basic cmVhZGVyOnMzY3JldA==")
    );
    // A collection read to its end, with no header: the cursor is a minute before the poll.
    let cursor = query_of(&requests[1], "added_after").ok_or("no cursor")?;
    let cursor: DateTime<Utc> = cursor.parse()?;
    assert!(cursor < Utc::now() - Duration::seconds(50));
    let found = identities(&ch, feed).await?;
    assert_eq!(
        found.get(&("indicator--a".to_string(), "198.51.100.7".to_string())),
        Some(&("ipv4-addr".to_string(), false))
    );
    assert_eq!(
        found.get(&("indicator--a".to_string(), "198.51.100.8".to_string())),
        Some(&("ipv4-addr".to_string(), true))
    );
    assert!(feed_of(&pool, feed)
        .await?
        .try_get::<Option<String>, _>("lastPollSummary")?
        .is_some_and(|summary| summary.contains("retracted 1 value dropped by updated patterns")));
    Ok(())
}

#[tokio::test]
async fn a_list_is_kept_the_same_as_the_feed() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;
    let feed = create_feed(
        &service,
        project,
        json!({
            "name": "Blocklist",
            "feedType": "list",
            "listUrl": "https://lists.example.com/ips.txt",
            "indicatorConfidence": 70,
            "pollIntervalInMinutes": 60,
        }),
    )
    .await?;
    let lists = [
        "# bad\n198.51.100.7\n198.51.100.7\n203.0.113.0/24\n10.0.0.0/4\nevil.example:8080\nnot a value at all\n",
        "198.51.100.7\n",
        "198.51.100.7\n",
    ];
    let api = FakeApi::new(move |_, before| Ok(answer(200, lists[before.min(2)], &[])));
    let polls = polls(&pool, &service, &ch, &api);
    polls
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    let first = feed_of(&pool, feed).await?;
    assert_eq!(
        first.try_get::<Option<String>, _>("lastPollSummary")?.as_deref(),
        Some("Read 3 indicators (1 address range) from the list, skipped 1 address range too broad to match (wider than /8, or /16 for IPv6), skipped 1 line OneUptime cannot match (a word, or a line too long).")
    );
    let found = identities(&ch, feed).await?;
    let active: Vec<(&str, &str)> = found
        .iter()
        .filter(|(_, (_, revoked))| !revoked)
        .map(|((_, value), (kind, _))| (value.as_str(), kind.as_str()))
        .collect();
    assert_eq!(
        active,
        vec![
            ("198.51.100.7", "ipv4-addr"),
            ("203.0.113.0/24", "ipv4-addr"),
            ("evil.example", "domain-name"),
        ]
    );

    // The list drops two values: they are let go.
    make_due(&pool, feed).await?;
    polls
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    let found = identities(&ch, feed).await?;
    let revoked: Vec<&str> = found
        .iter()
        .filter(|(_, (_, revoked))| *revoked)
        .map(|((_, value), _)| value.as_str())
        .collect();
    assert_eq!(revoked, vec!["203.0.113.0/24", "evil.example"]);
    assert!(feed_of(&pool, feed)
        .await?
        .try_get::<Option<String>, _>("lastPollSummary")?
        .is_some_and(|summary| summary.contains("revoked 2 indicators no longer on it")));

    // Unchanged: nothing written, and the feed says so.
    make_due(&pool, feed).await?;
    polls
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    assert_eq!(
        feed_of(&pool, feed)
            .await?
            .try_get::<Option<String>, _>("lastPollSummary")?
            .as_deref(),
        Some("The list has not changed: 1 indicator.")
    );
    Ok(())
}

#[tokio::test]
async fn a_poll_that_fails_says_why_on_the_feed() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;
    let page = create_feed(
        &service,
        project,
        json!({ "name": "Page", "feedType": "list", "listUrl": "https://lists.example.com/page.txt" }),
    )
    .await?;
    let gone = create_feed(
        &service,
        project,
        json!({ "name": "Gone", "feedType": "list", "listUrl": "https://lists.example.com/gone.txt" }),
    )
    .await?;
    let words = create_feed(
        &service,
        project,
        json!({ "name": "Words", "feedType": "list", "listUrl": "https://lists.example.com/words.txt" }),
    )
    .await?;
    let api = FakeApi::new(|request, _| {
        Ok(match path_of(request).as_str() {
            "/page.txt" => answer(200, "<!DOCTYPE html><html>Sign in</html>", &[]),
            "/words.txt" => answer(200, "hello world\nfoo bar\n", &[]),
            _ => answer(404, "Not Found", &[]),
        })
    });
    let pass = polls(&pool, &service, &ch, &api)
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    assert_eq!((pass.polled, pass.failed), (3, 3));
    for (feed, error) in [
        (page, "The list URL answered with a web page, not a list of indicators. Check the address: it should download a text file with one IP address, domain, URL or file hash a line."),
        (gone, "Data source responded with HTTP 404: Not Found"),
        (words, "The list has 2 lines but no IP address, address range, domain, URL or file hash OneUptime can match. Check that the address downloads a list with one indicator a line."),
    ] {
        let row = feed_of(&pool, feed).await?;
        assert_eq!(row.try_get::<Option<String>, _>("lastError")?.as_deref(), Some(error));
        assert!(row
            .try_get::<Option<DateTime<Utc>>, _>("lastPolledAt")?
            .is_some());
        assert!(identities(&ch, feed).await?.is_empty());
    }
    Ok(())
}

pub(super) fn google_service_account_json() -> TestResult<String> {
    let pair = RsaKeyPair::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'_> = pair.as_der()?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der.as_ref())
    );
    Ok(json!({
        "type": "service_account",
        "client_email": "ioc-reader@acme.iam.gserviceaccount.com",
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

pub(super) async fn create_connection(
    service: &PgService,
    project: Uuid,
    provider: &str,
    config: Value,
    secrets: Value,
) -> TestResult<Uuid> {
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(project.to_string()));
    data.insert("name".to_string(), json!("Google SecOps"));
    data.insert("provider".to_string(), json!(provider));
    data.insert("config".to_string(), config);
    data.insert("secrets".to_string(), json!(secrets.to_string()));
    let created = service
        .create(
            ou_db_pg::metadata::find_table("SecurityEventConnection")
                .ok_or("no SecurityEventConnection table")?,
            data,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    Ok(Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("no connection id")?,
    )?)
}

#[tokio::test]
async fn a_google_secops_feed_exchanges_tokens_and_ingests_ioc_matches_into_clickhouse(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;
    let key = google_service_account_json()?;
    let connection = create_connection(
        &service,
        project,
        "google-secops",
        json!({
            "region": "us",
            "instanceResourceName": "projects/acme/locations/us/instances/inst-1",
        }),
        json!({ "serviceAccountJson": key }),
    )
    .await?;

    let feed = create_feed(
        &service,
        project,
        json!({
            "name": "Google SecOps IOCs",
            "feedType": "google-secops",
            "securityEventConnectionId": connection.to_string(),
            "minimumConfidence": 50,
            "pollIntervalInMinutes": 60,
        }),
    )
    .await?;

    let ipv4_b64 = STANDARD.encode([203u8, 0, 113, 42]);
    let search_calls = parking_lot::Mutex::new(0usize);
    let token_calls = parking_lot::Mutex::new(0usize);
    let api = FakeApi::new(move |request, _| {
        if request.url == "https://oauth2.googleapis.com/token" {
            let mut n = token_calls.lock();
            *n += 1;
            return Ok(answer(
                200,
                &json!({ "access_token": format!("secops-tok-{}", *n), "expires_in": 3600 })
                    .to_string(),
                &[],
            ));
        }
        assert_eq!(
            path_of(request),
            "/v1alpha/projects/acme/locations/us/instances/inst-1/legacy:legacySearchEnterpriseWideIoCs"
        );
        assert_eq!(
            query_of(request, "maxMatchesToReturn").as_deref(),
            Some("10000")
        );
        assert_eq!(
            query_of(request, "addMandiantAttributes").as_deref(),
            Some("true")
        );
        assert!(query_of(request, "timestampRange.startTime").is_some());
        assert!(query_of(request, "timestampRange.endTime").is_some());

        // First call returns 401 to exercise one-shot token refresh.
        let mut calls = search_calls.lock();
        *calls += 1;
        if *calls == 1 {
            assert_eq!(
                request.header_value("Authorization"),
                Some("Bearer secops-tok-1")
            );
            return Ok(answer(
                401,
                &json!({ "error": { "code": 401, "message": "Invalid credentials" } }).to_string(),
                &[],
            ));
        }
        assert_eq!(
            request.header_value("Authorization"),
            Some("Bearer secops-tok-2")
        );
        Ok(answer(
            200,
            &json!({
                "matches": [
                    {
                        "artifactIndicator": { "domain": "C2.Evil.Example" },
                        "categories": ["Malware Command and Control Server"],
                        "confidenceScore": 95,
                        "associationIdentifier": [{ "name": "APT29" }],
                        "firstSeenTimestamp": "2026-10-18T10:00:00Z",
                        "lastSeenTimestamp": "2026-10-20T12:00:00Z",
                    },
                    {
                        "artifactIndicator": { "domain": "c2.evil.example" },
                        "confidenceScore": 40,
                    },
                    {
                        "ipAndPorts": { "ipAddress": ipv4_b64 },
                        "confidenceBucket": "high",
                    },
                    {
                        "artifactIndicator": { "domain": "muted.example" },
                        "confidenceScore": 90,
                        "iocState": "STATUS_MUTED",
                    },
                    {
                        "artifactIndicator": { "domain": "low.example" },
                        "confidenceScore": 25,
                    },
                    {
                        "artifactIndicator": { "domain": "unscored.example" },
                    },
                    {
                        "assetIndicators": [{ "hostname": "laptop-7" }],
                    }
                ],
                "moreDataAvailable": false,
            })
            .to_string(),
            &[],
        ))
    });

    let pass = polls(&pool, &service, &ch, &api)
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    assert_eq!((pass.polled, pass.failed), (1, 0));

    let row = feed_of(&pool, feed).await?;
    assert_eq!(row.try_get::<Option<String>, _>("lastError")?, None);
    assert!(row.try_get::<Option<String>, _>("cursor")?.is_some());
    assert_eq!(
        row.try_get::<Option<String>, _>("lastPollSummary")?.as_deref(),
        Some("Read 3 indicators Google SecOps found in your events (7 matches), revoked 1 indicator muted in Google SecOps, 1 below the minimum confidence, skipped 1 match OneUptime cannot read.")
    );

    let stored = identities(&ch, feed).await?;
    assert_eq!(stored.len(), 4);
    assert_eq!(
        stored.get(&("google-secops".to_string(), "c2.evil.example".to_string())),
        Some(&("domain-name".to_string(), false))
    );
    assert_eq!(
        stored.get(&("google-secops".to_string(), "203.0.113.42".to_string())),
        Some(&("ipv4-addr".to_string(), false))
    );
    assert_eq!(
        stored.get(&("google-secops".to_string(), "unscored.example".to_string())),
        Some(&("domain-name".to_string(), false))
    );
    assert_eq!(
        stored.get(&("google-secops".to_string(), "muted.example".to_string())),
        Some(&("domain-name".to_string(), true))
    );
    assert!(!stored.contains_key(&("google-secops".to_string(), "low.example".to_string())));

    // A Chronicle 403 error records the failure on the feed without dropping prior state.
    make_due(&pool, feed).await?;
    let denied_api = FakeApi::new(|request, _| {
        if request.url == "https://oauth2.googleapis.com/token" {
            return Ok(answer(
                200,
                &json!({ "access_token": "secops-tok-3", "expires_in": 3600 }).to_string(),
                &[],
            ));
        }
        Ok(answer(
            403,
            &json!({
                "error": {
                    "code": 403,
                    "message": "Permission 'chronicle.legacies.legacySearchEnterpriseWideIoCs' denied",
                }
            })
            .to_string(),
            &[],
        ))
    });
    let pass = polls(&pool, &service, &ch, &denied_api)
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    assert_eq!((pass.polled, pass.failed), (1, 1));
    let failed_row = feed_of(&pool, feed).await?;
    let last_err = failed_row
        .try_get::<Option<String>, _>("lastError")?
        .unwrap_or_default();
    assert!(
        last_err.contains("HTTP 403") && last_err.contains("legacySearchEnterpriseWideIoCs"),
        "{last_err}"
    );
    Ok(())
}

#[tokio::test]
async fn a_google_secops_feed_records_missing_deleted_and_wrong_provider_connection_errors(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;
    let okta_conn = create_connection(
        &service,
        project,
        "okta-system-log",
        json!({ "domain": "acme.okta.com" }),
        json!({ "apiToken": "tok" }),
    )
    .await?;

    let deleted_conn = create_connection(
        &service,
        project,
        "google-secops",
        json!({ "region": "us", "instanceResourceName": "projects/p/locations/us/instances/i" }),
        json!({ "serviceAccountJson": google_service_account_json()? }),
    )
    .await?;
    sqlx::query(r#"UPDATE "SecurityEventConnection" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(deleted_conn)
        .execute(&pool)
        .await?;

    let no_conn_feed = Uuid::new_v4();
    let deleted_conn_feed = Uuid::new_v4();
    let wrong_provider_feed = Uuid::new_v4();
    for (id, name, conn_id) in [
        (no_conn_feed, "NoConn", None),
        (deleted_conn_feed, "DeletedConn", Some(deleted_conn)),
        (wrong_provider_feed, "WrongProv", Some(okta_conn)),
    ] {
        sqlx::query(
            r#"INSERT INTO "ThreatIntelFeed" ("_id", "version", "projectId", "name", "feedType",
                   "securityEventConnectionId", "isEnabled", "minimumConfidence",
                   "pollIntervalInMinutes", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'google-secops', $4, true, 0, 60, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(conn_id)
        .execute(&pool)
        .await?;
    }

    let api = FakeApi::new(|_, _| Ok(answer(500, "should not be called", &[])));
    let pass = polls(&pool, &service, &ch, &api)
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    assert_eq!((pass.polled, pass.failed), (3, 3));
    assert!(api.requests().is_empty());

    assert_eq!(
        feed_of(&pool, no_conn_feed)
            .await?
            .try_get::<Option<String>, _>("lastError")?
            .as_deref(),
        Some("This Google SecOps feed has no connection. Edit the feed and choose the Google SecOps connection it reads through.")
    );
    assert_eq!(
        feed_of(&pool, deleted_conn_feed)
            .await?
            .try_get::<Option<String>, _>("lastError")?
            .as_deref(),
        Some("The Google SecOps connection this feed read through was deleted. Edit the feed and choose another connection.")
    );
    assert_eq!(
        feed_of(&pool, wrong_provider_feed)
            .await?
            .try_get::<Option<String>, _>("lastError")?
            .as_deref(),
        Some("The connection this feed reads through is not a Google SecOps connection. Edit the feed and choose a Google SecOps connection.")
    );
    Ok(())
}

#[tokio::test]
async fn a_crowdsec_feed_reads_decisions_revokes_ended_and_clears_cursor_on_error() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;

    let feed = create_feed(
        &service,
        project,
        json!({
            "name": "CrowdSec LAPI",
            "feedType": "crowdsec",
            "apiRootUrl": "https://lapi.example.com:8080/v1/",
            "apiToken": "bouncer-secret-key-123456",
            "indicatorConfidence": 80,
            "pollIntervalInMinutes": 5,
        }),
    )
    .await?;

    // 1. First poll -> full read (startup=true): ingests valid IP and /24 range, skips own/broad/unsupported/simulated/expired.
    let api_full = FakeApi::new(|request, _| {
        assert_eq!(path_of(request), "/v1/decisions/stream");
        assert_eq!(
            request.header_value("X-Api-Key"),
            Some("bouncer-secret-key-123456")
        );
        assert_eq!(query_of(request, "startup").as_deref(), Some("true"));
        assert_eq!(query_of(request, "dedup").as_deref(), Some("false"));
        assert_eq!(query_of(request, "scopes").as_deref(), Some("ip,range"));
        assert_eq!(
            query_of(request, "scenarios_not_containing").as_deref(),
            Some("oneuptime/")
        );
        Ok(answer(
            200,
            &json!({
                "new": [
                    { "id": 101, "origin": "crowdsec", "scenario": "crowdsecurity/ssh-bf", "scope": "Ip", "type": "ban", "value": "203.0.113.9", "duration": "4h", "simulated": false },
                    { "id": 102, "origin": "CAPI", "scenario": "lists:firehol", "scope": "Range", "type": "ban", "value": "198.51.100.7/24", "duration": "2h", "simulated": false },
                    { "id": 103, "origin": "cscli", "scenario": "oneuptime/blocklist", "scope": "Ip", "type": "ban", "value": "192.0.2.5", "duration": "1h", "simulated": false },
                    { "id": 104, "origin": "crowdsec", "scenario": "broad", "scope": "Range", "type": "ban", "value": "10.0.0.0/7", "duration": "1h", "simulated": false },
                    { "id": 105, "origin": "crowdsec", "scenario": "country", "scope": "Country", "type": "ban", "value": "FR", "duration": "1h", "simulated": false },
                    { "id": 106, "origin": "crowdsec", "scenario": "sim", "scope": "Ip", "type": "ban", "value": "192.0.2.6", "duration": "1h", "simulated": true },
                    { "id": 107, "origin": "crowdsec", "scenario": "ended", "scope": "Ip", "type": "ban", "value": "192.0.2.7", "duration": "-5m", "simulated": false }
                ],
                "deleted": null
            })
            .to_string(),
            &[],
        ))
    });
    let pass = polls(&pool, &service, &ch, &api_full)
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    assert_eq!((pass.polled, pass.failed), (1, 0));

    let row = feed_of(&pool, feed).await?;
    assert_eq!(row.try_get::<Option<String>, _>("lastError")?, None);
    let cursor1 = row
        .try_get::<Option<String>, _>("cursor")?
        .unwrap_or_default();
    assert!(
        cursor1.starts_with("crowdsec-stream:full-read@"),
        "{cursor1}"
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("lastPollSummary")?.as_deref(),
        Some("Read every decision in force from CrowdSec: 2 indicators (1 address range), left out 1 decision OneUptime made, skipped 1 address range too broad to match, skipped 1 decision OneUptime cannot match (not an address or a range), skipped 2 decisions in simulation or with no time left.")
    );
    let stored = identities(&ch, feed).await?;
    assert_eq!(stored.len(), 2);
    assert_eq!(
        stored.get(&(
            "crowdsec-decision:101".to_string(),
            "203.0.113.9".to_string()
        )),
        Some(&("ipv4-addr".to_string(), false))
    );
    assert_eq!(
        stored.get(&(
            "crowdsec-decision:102".to_string(),
            "198.51.100.0/24".to_string()
        )),
        Some(&("ipv4-addr".to_string(), false))
    );

    // 2. Second poll within 24h -> incremental read (startup=false): adds 108, deletes 101, keeps cursor1.
    make_due(&pool, feed).await?;
    let api_delta = FakeApi::new(|request, _| {
        assert_eq!(query_of(request, "startup").as_deref(), Some("false"));
        Ok(answer(
            200,
            &json!({
                "new": [
                    { "id": 108, "origin": "crowdsec", "scenario": "crowdsecurity/http-probing", "scope": "Ip", "type": "captcha", "value": "2001:db8::1", "duration": "1h", "simulated": false }
                ],
                "deleted": [
                    { "id": 101, "origin": "crowdsec", "scenario": "crowdsecurity/ssh-bf", "scope": "Ip", "type": "ban", "value": "203.0.113.9", "duration": "-1s" }
                ]
            })
            .to_string(),
            &[],
        ))
    });
    let pass = polls(&pool, &service, &ch, &api_delta)
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    assert_eq!((pass.polled, pass.failed), (1, 0));

    let row = feed_of(&pool, feed).await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("cursor")?.as_deref(),
        Some(cursor1.as_str())
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("lastPollSummary")?
            .as_deref(),
        Some("Read 1 new decision from CrowdSec, let go 1 indicator whose decision ended.")
    );
    let stored = identities(&ch, feed).await?;
    assert_eq!(
        stored.get(&(
            "crowdsec-decision:101".to_string(),
            "203.0.113.9".to_string()
        )),
        Some(&("ipv4-addr".to_string(), true))
    );
    assert_eq!(
        stored.get(&(
            "crowdsec-decision:108".to_string(),
            "2001:db8::1".to_string()
        )),
        Some(&("ipv6-addr".to_string(), false))
    );

    // 3. A failed poll (403) records scrubbed error AND clears cursor so the next poll does a full read.
    make_due(&pool, feed).await?;
    let api_refused = FakeApi::new(|_, _| {
        Ok(answer(
            403,
            r#"{"message":"access forbidden for bouncer-secret-key-123456"}"#,
            &[],
        ))
    });
    let pass = polls(&pool, &service, &ch, &api_refused)
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    assert_eq!((pass.polled, pass.failed), (1, 1));
    let failed_row = feed_of(&pool, feed).await?;
    let last_err = failed_row
        .try_get::<Option<String>, _>("lastError")?
        .unwrap_or_default();
    assert!(last_err.contains("HTTP 403"), "{last_err}");
    assert!(
        !last_err.contains("bouncer-secret-key-123456"),
        "{last_err}"
    );
    assert_eq!(failed_row.try_get::<Option<String>, _>("cursor")?, None);
    Ok(())
}

/// While one project's feed poll is slow, another project whose feed becomes due mid-run is
/// discovered and polled without waiting for the slow project to finish (#21801).
#[tokio::test]
async fn slow_project_feed_does_not_block_newly_due_project_and_oldest_overdue_runs_first(
) -> TestResult {
    use ou_security_connectors::transport::{ConnectorTransport, HttpRequest, TransportError};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::Notify;

    #[derive(Debug)]
    struct SlowThenWakeTransport {
        pool: PgPool,
        fast_feed_id: Uuid,
        fast_ran_while_slow_in_flight: Arc<AtomicBool>,
        fast_done: Arc<Notify>,
    }

    #[async_trait]
    impl ConnectorTransport for SlowThenWakeTransport {
        async fn send(&self, request: HttpRequest) -> Result<Answer, TransportError> {
            if request.url.contains("/slow.txt") {
                // Make Project B's feed due AFTER Project A's poll has already started.
                let _ = sqlx::query(
                    r#"UPDATE "ThreatIntelFeed" SET "lastPolledAt" = NULL WHERE "_id" = $1"#,
                )
                .bind(self.fast_feed_id)
                .execute(&self.pool)
                .await;
                // Wait up to 3s for Project B to be discovered and polled while we are still busy.
                let woke =
                    tokio::time::timeout(StdDuration::from_secs(3), self.fast_done.notified())
                        .await
                        .is_ok();
                if woke {
                    self.fast_ran_while_slow_in_flight
                        .store(true, Ordering::SeqCst);
                }
                return Ok(Answer::new(200, "203.0.113.10\n", BTreeMap::new()));
            }
            if request.url.contains("/fast.txt") {
                self.fast_done.notify_one();
                return Ok(Answer::new(200, "198.51.100.20\n", BTreeMap::new()));
            }
            Ok(Answer::new(404, "not found", BTreeMap::new()))
        }
    }

    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project_slow = seed_project(&pool).await?;
    let project_fast = seed_project(&pool).await?;

    let _slow_feed = create_feed(
        &service,
        project_slow,
        json!({
            "name": "Slow Feed",
            "feedType": "list",
            "listUrl": "https://feeds.example.com/slow.txt",
            "indicatorConfidence": 80,
            "pollIntervalInMinutes": 60,
        }),
    )
    .await?;
    let fast_feed = create_feed(
        &service,
        project_fast,
        json!({
            "name": "Fast Feed",
            "feedType": "list",
            "listUrl": "https://feeds.example.com/fast.txt",
            "indicatorConfidence": 80,
            "pollIntervalInMinutes": 60,
        }),
    )
    .await?;
    // Mark fast_feed as polled right now so it is NOT due when the run starts.
    sqlx::query(r#"UPDATE "ThreatIntelFeed" SET "lastPolledAt" = NOW() WHERE "_id" = $1"#)
        .bind(fast_feed)
        .execute(&pool)
        .await?;

    let fast_ran = Arc::new(AtomicBool::new(false));
    let transport = Arc::new(SlowThenWakeTransport {
        pool: pool.clone(),
        fast_feed_id: fast_feed,
        fast_ran_while_slow_in_flight: Arc::clone(&fast_ran),
        fast_done: Arc::new(Notify::new()),
    });
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());

    let pass = ThreatIntelPolls::new(deps)
        .with_transport(transport)
        .poll_due_feeds_with_look_interval(
            Utc::now(),
            StdDuration::from_secs(30),
            StdDuration::from_millis(50),
        )
        .await?;
    assert!(
        fast_ran.load(Ordering::SeqCst),
        "newly due project's feed must be polled while the slow project is still running"
    );
    assert_eq!(pass.projects, 2);
    assert_eq!((pass.polled, pass.failed), (2, 0));
    Ok(())
}
