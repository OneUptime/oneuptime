//! `ThreatIntel:PollThreatIntelFeeds` on the test PostgreSQL and ClickHouse, as Node's
//! `ThreatIntelFeedPoller` polls a project's feeds: a TAXII collection read a page at a time from
//! its cursor, its indicators written as rows ClickHouse resolves by version, withdrawals written
//! rather than skipped; a list kept the same as the feed, values it no longer holds let go; and a
//! poll that fails saying why on the feed. The feeds are saved as the feed form saves them, through
//! their hooks.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_data_hooks::egress::Egress;
use ou_domain_platform::security_data_hooks::threat_intel_feed::ThreatIntelFeedHooks;
use ou_domain_platform::threat_intel::poller::{ThreatIntelPolls, SOURCE_NOT_READ};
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

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Looks every host up as one public address, as the feed form's save checks it.
#[derive(Debug)]
struct Public;

#[async_trait]
impl HostResolver for Public {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
        Ok(vec![IpAddr::from([93, 184, 216, 34])])
    }
}

fn service(pool: &PgPool) -> TestResult<Arc<PgService>> {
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

fn polls(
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

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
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
async fn create_feed(service: &PgService, project: Uuid, fields: Value) -> TestResult<Uuid> {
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
async fn feed_of(pool: &PgPool, feed: Uuid) -> TestResult<sqlx::postgres::PgRow> {
    Ok(sqlx::query(
        r#"SELECT "lastPolledAt", "lastError", "lastPollSummary", "cursor", "nextPageToken"
           FROM "ThreatIntelFeed" WHERE "_id" = $1"#,
    )
    .bind(feed)
    .fetch_one(pool)
    .await?)
}

/// Makes the feed due again.
async fn make_due(pool: &PgPool, feed: Uuid) -> TestResult {
    sqlx::query(r#"UPDATE "ThreatIntelFeed" SET "lastPolledAt" = NOW() - INTERVAL '1 day' WHERE "_id" = $1"#)
        .bind(feed)
        .execute(pool)
        .await?;
    Ok(())
}

/// Each identity of the feed at its latest version: (STIX id, value) -> (type, revoked).
async fn identities(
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

fn answer(status: u16, body: &str, headers: &[(&str, &str)]) -> Answer {
    Answer::new(
        status,
        body,
        headers
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect(),
    )
}

fn indicator(id: &str, pattern: &str, extra: Value) -> Value {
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
    // A Google SecOps feed's page says it is not read; nothing is asked.
    sqlx::query(
        r#"INSERT INTO "ThreatIntelFeed" ("_id", "version", "projectId", "name", "feedType", "isEnabled",
               "minimumConfidence", "pollIntervalInMinutes", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'SecOps', 'google-secops', true, 0, 60, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(&pool)
    .await?;
    let before = api.requests().len();
    polls(&pool, &service, &ch, &api)
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    let error: Option<String> = sqlx::query_scalar(
        r#"SELECT "lastError" FROM "ThreatIntelFeed" WHERE "projectId" = $1 AND "feedType" = 'google-secops'"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(error.as_deref(), Some(SOURCE_NOT_READ));
    assert_eq!(api.requests().len(), before);
    Ok(())
}
