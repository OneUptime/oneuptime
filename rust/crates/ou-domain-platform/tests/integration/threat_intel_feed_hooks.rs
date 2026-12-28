//! `ThreatIntelFeed` through `PgService` and its hooks on the test PostgreSQL, as the feed form
//! saves and edits one: each source with its own fields in the form's words, the fields of
//! another source refused, the addresses typed held to what the server may reach, a token or a
//! user name and password but never both, a source that cannot change, and a feed pointed
//! elsewhere, or given another confidence, reading its source from the start. Node's
//! `ThreatIntelFeedService` is the reference.

use async_trait::async_trait;
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_platform::security_data_hooks::egress::Egress;
use ou_domain_platform::security_data_hooks::threat_intel_feed::{
    ThreatIntelFeedHooks, ONE_CREDENTIAL, SOURCE_FIXED, SOURCE_REFUSED,
};
use ou_notifications::smtp_egress::{EgressPolicy, HostResolver};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Looks every host up as one public address.
#[derive(Debug)]
struct Public;

#[async_trait]
impl HostResolver for Public {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
        Ok(vec![IpAddr::from([93, 184, 216, 34])])
    }
}

fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        "ThreatIntelFeed",
        Arc::new(ThreatIntelFeedHooks::with_egress(Egress::with_policy(
            EgressPolicy::new(false),
            Arc::new(Public),
        ))),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "threat-intel-hooks-test-encryption-secret-0123".to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

fn feeds() -> TestResult<&'static PgTableDescriptor> {
    ou_db_pg::metadata::find_table("ThreatIntelFeed")
        .ok_or_else(|| "no ThreatIntelFeed table".into())
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Threat intel', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("threat-intel-{}", project.simple()))
    .execute(pool)
    .await?;
    Ok(project)
}

async fn seed_connection(pool: &PgPool, project: Uuid, provider: &str) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "SecurityEventConnection" ("version", "projectId", "name", "provider", "secrets", "createdByActorType")
           VALUES (1, $1, $2, $3, '{}', 'System') RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("{provider} {}", Uuid::new_v4().simple()))
    .bind(provider)
    .fetch_one(pool)
    .await?)
}

fn record(entries: Value) -> Map<String, Value> {
    entries.as_object().cloned().unwrap_or_default()
}

fn refusal<T>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        Err(other) => format!("unexpected error: {other}"),
        Ok(_) => "saved".to_string(),
    }
}

fn feed(project: Uuid, fields: Value) -> Map<String, Value> {
    let mut data = record(json!({
        "projectId": project.to_string(),
        "name": format!("Feed {}", Uuid::new_v4().simple()),
    }));
    data.extend(record(fields));
    data
}

fn id_of(created: &ou_db_pg::CreateResult) -> TestResult<Uuid> {
    created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| "no id".into())
}

async fn count(pool: &PgPool, project: Uuid) -> TestResult<i64> {
    Ok(
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ThreatIntelFeed" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_one(pool)
            .await?,
    )
}

/// A feed's source, and its place in it: cursor, page token and when it was last polled.
async fn place(
    pool: &PgPool,
    id: Uuid,
) -> TestResult<(String, Option<String>, Option<String>, bool)> {
    let (source, cursor, token, polled): (String, Option<String>, Option<String>, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as(
            r#"SELECT "feedType", "cursor", "nextPageToken", "lastPolledAt" FROM "ThreatIntelFeed" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok((source, cursor, token, polled.is_some()))
}

async fn set_place(pool: &PgPool, id: Uuid) -> TestResult {
    sqlx::query(
        r#"UPDATE "ThreatIntelFeed" SET "cursor" = '2026-12-01T00:00:00.000Z', "nextPageToken" = 'page-2', "lastPolledAt" = NOW() WHERE "_id" = $1"#,
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn each_source_is_saved_with_its_own_fields_in_the_form_s_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let other_project = seed_project(&pool).await?;
    let secops = seed_connection(&pool, project, "google-secops").await?;
    let okta = seed_connection(&pool, project, "okta-system-log").await?;
    let elsewhere = seed_connection(&pool, other_project, "google-secops").await?;
    let service = service(&pool)?;
    let table = feeds()?;
    let root = InteractionProps::root();

    // One of each source; a feed that names none is a TAXII collection.
    let taxii = service
        .create(table, feed(project, json!({ "apiRootUrl": "https://taxii.example.com/api1/", "collectionId": "indicators-1", "apiToken": "t" })), &root, Vec::new())
        .await?;
    assert_eq!(place(&pool, id_of(&taxii)?).await?.0, "taxii");
    service
        .create(table, feed(project, json!({ "feedType": "list", "listUrl": "https://lists.example.com/ips.txt", "pollIntervalInMinutes": 60, "basicAuthUsername": "u", "basicAuthPassword": "p" })), &root, Vec::new())
        .await?;
    service
        .create(table, feed(project, json!({ "feedType": "google-secops", "securityEventConnection": { "_id": secops.to_string() } })), &root, Vec::new())
        .await?;
    service
        .create(table, feed(project, json!({ "feedType": "crowdsec", "apiRootUrl": "http://93.184.216.34:8080/v1/", "apiToken": "bouncer-key", "indicatorConfidence": 80 })), &root, Vec::new())
        .await?;
    assert_eq!(count(&pool, project).await?, 4);

    for (fields, words) in [
        (json!({ "feedType": "rss" }), SOURCE_REFUSED.to_string()),
        (json!({ "apiRootUrl": "https://taxii.example.com/api1/", "collectionId": "c", "apiToken": "t", "basicAuthPassword": "p" }), ONE_CREDENTIAL.to_string()),
        (json!({ "apiRootUrl": "https://taxii.example.com/api1/" }), "Collection ID is required.".to_string()),
        (json!({ "collectionId": "c" }), "TAXII API root URL is required.".to_string()),
        (json!({ "apiRootUrl": "https://taxii.example.com/api1/?x=1", "collectionId": "c" }), "TAXII API root must not carry a query string or fragment.".to_string()),
        (json!({ "apiRootUrl": "https://taxii.example.com/api1/", "collectionId": "a/b" }), "Collection ID must be a plain TAXII collection identifier (letters, digits, dot, dash, underscore).".to_string()),
        (json!({ "apiRootUrl": "https://taxii.example.com/api1/", "collectionId": "c", "pollIntervalInMinutes": 0 }), "Poll interval must be a whole number of minutes between 1 and 1440.".to_string()),
        (json!({ "apiRootUrl": "https://taxii.example.com/api1/", "collectionId": "c", "minimumConfidence": 101 }), "Minimum confidence must be a whole number between 0 and 100.".to_string()),
        (json!({ "feedType": "list", "listUrl": "https://lists.example.com/ips.txt", "indicatorConfidence": 0 }), "Confidence must be a whole number between 1 and 100.".to_string()),
        (json!({ "feedType": "list" }), "List URL is required.".to_string()),
        (json!({ "feedType": "list", "listUrl": "http://lists.example.com/ips.txt" }), "List URL must start with https://.".to_string()),
        (json!({ "feedType": "list", "listUrl": "https://lists.example.com/ips.txt", "pollIntervalInMinutes": 5 }), "A list is downloaded whole on every poll, so it is polled at most every 15 minutes. Set the poll interval to 15 minutes or more.".to_string()),
        (json!({ "feedType": "list", "listUrl": "https://lists.example.com/ips.txt", "collectionId": "c" }), "Collection ID is for a TAXII collection. A list feed does not use it: leave it empty.".to_string()),
        (json!({ "feedType": "list", "listUrl": "https://127.0.0.1/ips.txt" }), "Threat intel list host 127.0.0.1 is not allowed: loopback address.".to_string()),
        (json!({ "feedType": "google-secops" }), "Choose the Google SecOps connection this feed reads through.".to_string()),
        (json!({ "feedType": "google-secops", "securityEventConnectionId": okta.to_string() }), "Choose a Google SecOps connection of this project. Connect Google SecOps under Security Events > Connections first.".to_string()),
        // Another project's connection: the project's reference check answers first, as Node's
        // ProjectReferencesService did before the feed's own hooks.
        (json!({ "feedType": "google-secops", "securityEventConnectionId": elsewhere.to_string() }), format!("This threat intel feed references records that are not in this project: Google SecOps Connection \"{elsewhere}\". Please pick values from this project and try again.")),
        (json!({ "feedType": "google-secops", "securityEventConnectionId": secops.to_string(), "basicAuthUsername": "u" }), "Basic auth username is for a TAXII collection or a list behind a sign-in. A Google SecOps feed does not use it: leave it empty.".to_string()),
        (json!({ "feedType": "google-secops", "securityEventConnectionId": secops.to_string(), "listUrl": "https://lists.example.com/ips.txt" }), "List URL is for a list feed. A Google SecOps feed does not use it: leave it empty.".to_string()),
        (json!({ "feedType": "crowdsec", "apiToken": "k" }), "Local API URL is required: where OneUptime reaches CrowdSec's Local API, as a bouncer's api_url, such as http://127.0.0.1:8080.".to_string()),
        (json!({ "feedType": "crowdsec", "apiRootUrl": "http://93.184.216.34:8080" }), "Bouncer API key is required: the key `sudo cscli bouncers add oneuptime-threat-intel` prints on the CrowdSec host.".to_string()),
        (json!({ "feedType": "crowdsec", "apiRootUrl": "http://127.0.0.1:8080", "apiToken": "k" }), "CrowdSec Local API host 127.0.0.1 is not allowed: loopback address.".to_string()),
        (json!({ "feedType": "crowdsec", "apiRootUrl": "http://93.184.216.34:8080", "apiToken": "k", "securityEventConnectionId": secops.to_string() }), "A CrowdSec feed reads its Local API itself, with a bouncer's key: it reads through no connection. Leave the connection empty.".to_string()),
        (json!({ "feedType": "crowdsec", "apiRootUrl": "http://93.184.216.34:8080", "apiToken": "k", "listUrl": "https://lists.example.com/ips.txt" }), "List URL is not a CrowdSec feed's: it reads its Local API with a bouncer's key. Leave it empty.".to_string()),
    ] {
        let refused = service.create(table, feed(project, fields.clone()), &root, Vec::new()).await;
        assert_eq!(refusal(refused), words, "{fields}");
    }
    assert_eq!(count(&pool, project).await?, 4);
    Ok(())
}

#[tokio::test]
async fn an_edit_keeps_the_source_one_credential_and_repoints_from_the_start() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let table = feeds()?;
    let root = InteractionProps::root();
    let taxii = id_of(
        &service
            .create(table, feed(project, json!({ "apiRootUrl": "https://taxii.example.com/api1/", "collectionId": "indicators-1", "basicAuthUsername": "u", "basicAuthPassword": "p" })), &root, Vec::new())
            .await?,
    )?;
    let update =
        |id: Uuid, data: Value| service.update_one_by_id(table, id, record(data), None, &root);

    // A rename that sends the address back as it is stored repoints nothing.
    set_place(&pool, taxii).await?;
    update(taxii, json!({ "name": "Renamed", "apiRootUrl": "https://taxii.example.com/api1/ ", "collectionId": "indicators-1" })).await?;
    let (_, cursor, token, polled) = place(&pool, taxii).await?;
    assert_eq!(
        (cursor.as_deref(), token.as_deref(), polled),
        (Some("2026-12-01T00:00:00.000Z"), Some("page-2"), true)
    );
    // Another collection starts from the start of it.
    update(taxii, json!({ "collectionId": "indicators-2" })).await?;
    assert_eq!(
        place(&pool, taxii).await?,
        ("taxii".to_string(), None, None, false)
    );

    // What an edit refuses changes nothing.
    for (data, words) in [
        (json!({ "feedType": "list" }), SOURCE_FIXED.to_string()),
        (json!({ "feedType": "rss" }), SOURCE_REFUSED.to_string()),
        (json!({ "collectionId": "" }), "Collection ID must be a plain TAXII collection identifier (letters, digits, dot, dash, underscore).".to_string()),
        (json!({ "collectionId": null }), "Collection ID is required.".to_string()),
        (json!({ "apiToken": "t" }), "This feed uses basic auth. Clear the basic-auth password in the same update (or use the Update Credentials action, which switches automatically) before setting an API token.".to_string()),
        (json!({ "apiToken": "t", "basicAuthPassword": "p2" }), ONE_CREDENTIAL.to_string()),
        (json!({ "minimumConfidence": -1 }), "Minimum confidence must be a whole number between 0 and 100.".to_string()),
    ] {
        assert_eq!(refusal(update(taxii, data.clone()).await), words, "{data}");
    }
    // Switching credentials in one update: the password cleared with the token set.
    update(taxii, json!({ "apiToken": "t", "basicAuthPassword": null })).await?;

    // A CrowdSec feed: a new bouncer key starts it again, the key is never cleared.
    let crowdsec = id_of(
        &service
            .create(table, feed(project, json!({ "feedType": "crowdsec", "apiRootUrl": "http://93.184.216.34:8080", "apiToken": "bouncer-1" })), &root, Vec::new())
            .await?,
    )?;
    set_place(&pool, crowdsec).await?;
    // The edit form sends the address back with every save: a key cleared with it is refused.
    assert_eq!(
        refusal(update(crowdsec, json!({ "apiRootUrl": "http://93.184.216.34:8080", "apiToken": "" })).await),
        "Bouncer API key is required: the key `sudo cscli bouncers add oneuptime-threat-intel` prints on the CrowdSec host."
    );
    update(crowdsec, json!({ "apiToken": "bouncer-2" })).await?;
    assert_eq!(
        place(&pool, crowdsec).await?,
        ("crowdsec".to_string(), None, None, false)
    );
    // A list kept at its interval; a shorter one is refused.
    let list = id_of(
        &service
            .create(
                table,
                feed(
                    project,
                    json!({ "feedType": "list", "listUrl": "https://lists.example.com/ips.txt" }),
                ),
                &root,
                Vec::new(),
            )
            .await?,
    )?;
    assert_eq!(
        refusal(update(list, json!({ "pollIntervalInMinutes": 10 })).await),
        "A list is downloaded whole on every poll, so it is polled at most every 15 minutes. Set the poll interval to 15 minutes or more."
    );
    assert_eq!(
        refusal(
            update(
                list,
                json!({ "listUrl": "https://lists.example.com/other.txt", "apiToken": "t" })
            )
            .await
        ),
        "API token is for a TAXII collection. A list feed does not use it: leave it empty."
    );
    Ok(())
}

#[tokio::test]
async fn another_confidence_reads_the_source_from_the_start() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let table = feeds()?;
    let root = InteractionProps::root();
    let connection = seed_connection(&pool, project, "google-secops").await?;
    let goes_on = |source: &str| {
        (
            source.to_string(),
            Some("2026-12-01T00:00:00.000Z".to_string()),
            Some("page-2".to_string()),
            true,
        )
    };
    // What each source is read by: the minimum its indicators pass, or the confidence it gives
    // each of them.
    let minimum = ("minimumConfidence", "indicatorConfidence");
    let given = ("indicatorConfidence", "minimumConfidence");
    for (source, address, (own, other)) in [
        (
            "taxii",
            json!({ "apiRootUrl": "https://taxii.example.com/api1/", "collectionId": "indicators-1" }),
            minimum,
        ),
        (
            "google-secops",
            json!({ "securityEventConnectionId": connection.to_string() }),
            minimum,
        ),
        (
            "list",
            json!({ "listUrl": "https://lists.example.com/ips.txt" }),
            given,
        ),
        (
            "crowdsec",
            json!({ "apiRootUrl": "http://93.184.216.34:8080", "apiToken": "bouncer-1" }),
            given,
        ),
    ] {
        let mut fields = record(address);
        fields.insert("feedType".to_string(), json!(source));
        fields.insert(own.to_string(), json!(50));
        let id = id_of(
            &service
                .create(table, feed(project, json!(fields)), &root, Vec::new())
                .await?,
        )?;
        let update = |data: Value| service.update_one_by_id(table, id, record(data), None, &root);

        // The form sends every field back with a save. As it is stored it changes nothing, and
        // neither does the confidence this source is not read by.
        set_place(&pool, id).await?;
        update(json!({ "name": format!("Renamed {source}"), own: 50, other: 70 })).await?;
        assert_eq!(place(&pool, id).await?, goes_on(source));

        update(json!({ own: 70 })).await?;
        assert_eq!(
            place(&pool, id).await?,
            (source.to_string(), None, None, false)
        );
    }
    Ok(())
}

/// Counts host resolutions while answering one public address, so tests can verify that
/// credential-only updates do not re-resolve unchanged feed addresses.
#[derive(Debug)]
struct CountingPublic {
    resolves: Arc<AtomicUsize>,
}

#[async_trait]
impl HostResolver for CountingPublic {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
        self.resolves.fetch_add(1, Ordering::SeqCst);
        Ok(vec![IpAddr::from([93, 184, 216, 34])])
    }
}

fn service_with_resolver(pool: &PgPool, resolver: Arc<dyn HostResolver>) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        "ThreatIntelFeed",
        Arc::new(ThreatIntelFeedHooks::with_egress(Egress::with_policy(
            EgressPolicy::new(false),
            resolver,
        ))),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "threat-intel-hooks-test-encryption-secret-0123".to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

#[tokio::test]
async fn credential_only_updates_follow_each_source_s_rules_without_re_resolving_addresses(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let secops = seed_connection(&pool, project, "google-secops").await?;
    let resolves = Arc::new(AtomicUsize::new(0));
    let service = service_with_resolver(
        &pool,
        Arc::new(CountingPublic {
            resolves: Arc::clone(&resolves),
        }),
    )?;
    let table = feeds()?;
    let root = InteractionProps::root();
    let update =
        |id: Uuid, data: Value| service.update_one_by_id(table, id, record(data), None, &root);

    let taxii = id_of(
        &service
            .create(
                table,
                feed(
                    project,
                    json!({
                        "feedType": "taxii",
                        "apiRootUrl": "https://taxii.example.com/api1/",
                        "collectionId": "indicators-1",
                        "basicAuthUsername": "u",
                        "basicAuthPassword": "p",
                    }),
                ),
                &root,
                Vec::new(),
            )
            .await?,
    )?;
    let list = id_of(
        &service
            .create(
                table,
                feed(
                    project,
                    json!({
                        "feedType": "list",
                        "listUrl": "https://lists.example.com/ips.txt",
                        "basicAuthUsername": "u",
                        "basicAuthPassword": "p",
                    }),
                ),
                &root,
                Vec::new(),
            )
            .await?,
    )?;
    let google_secops = id_of(
        &service
            .create(
                table,
                feed(
                    project,
                    json!({
                        "feedType": "google-secops",
                        "securityEventConnectionId": secops.to_string(),
                    }),
                ),
                &root,
                Vec::new(),
            )
            .await?,
    )?;
    let crowdsec = id_of(
        &service
            .create(
                table,
                feed(
                    project,
                    json!({
                        "feedType": "crowdsec",
                        "apiRootUrl": "http://crowdsec.example.com:8080",
                        "apiToken": "bouncer-1",
                    }),
                ),
                &root,
                Vec::new(),
            )
            .await?,
    )?;
    // Creating the list and CrowdSec feeds resolved their hostnames once each.
    assert_eq!(resolves.swap(0, Ordering::SeqCst), 2);

    // CrowdSec: credential-only updates without apiRootUrl still enforce CrowdSec rules.
    set_place(&pool, crowdsec).await?;
    for (data, words) in [
        (
            json!({ "apiToken": "" }),
            "Bouncer API key is required: the key `sudo cscli bouncers add oneuptime-threat-intel` prints on the CrowdSec host.",
        ),
        (
            json!({ "apiToken": null }),
            "Bouncer API key is required: the key `sudo cscli bouncers add oneuptime-threat-intel` prints on the CrowdSec host.",
        ),
        (
            json!({ "basicAuthUsername": "u" }),
            "Basic auth username is not a CrowdSec feed's: it reads its Local API with a bouncer's key. Leave it empty.",
        ),
        (
            json!({ "basicAuthPassword": "p" }),
            "Basic auth password is not a CrowdSec feed's: it reads its Local API with a bouncer's key. Leave it empty.",
        ),
    ] {
        assert_eq!(
            refusal(update(crowdsec, data.clone()).await),
            words,
            "crowdsec {data}"
        );
    }
    // Replacing the bouncer key works and resets the poll position without re-resolving apiRootUrl.
    update(crowdsec, json!({ "apiToken": "bouncer-2" })).await?;
    assert_eq!(
        place(&pool, crowdsec).await?,
        ("crowdsec".to_string(), None, None, false)
    );

    // List: rejects TAXII apiToken even without listUrl, allows updating/clearing basic auth.
    set_place(&pool, list).await?;
    assert_eq!(
        refusal(update(list, json!({ "apiToken": "t" })).await),
        "API token is for a TAXII collection. A list feed does not use it: leave it empty."
    );
    update(
        list,
        json!({ "basicAuthUsername": "u2", "basicAuthPassword": "p2" }),
    )
    .await?;
    assert_eq!(
        place(&pool, list).await?,
        (
            "list".to_string(),
            Some("2026-12-01T00:00:00.000Z".to_string()),
            Some("page-2".to_string()),
            true,
        )
    );
    update(
        list,
        json!({ "basicAuthUsername": null, "basicAuthPassword": null }),
    )
    .await?;
    assert_eq!(
        refusal(update(list, json!({ "apiToken": "t" })).await),
        "API token is for a TAXII collection. A list feed does not use it: leave it empty."
    );

    // Google SecOps: rejects TAXII apiToken and basic auth on credential-only updates.
    for (data, words) in [
        (
            json!({ "apiToken": "t" }),
            "API token is for a TAXII collection. A Google SecOps feed does not use it: leave it empty.",
        ),
        (
            json!({ "basicAuthUsername": "u" }),
            "Basic auth username is for a TAXII collection or a list behind a sign-in. A Google SecOps feed does not use it: leave it empty.",
        ),
        (
            json!({ "basicAuthPassword": "p" }),
            "Basic auth password is for a TAXII collection or a list behind a sign-in. A Google SecOps feed does not use it: leave it empty.",
        ),
    ] {
        assert_eq!(
            refusal(update(google_secops, data.clone()).await),
            words,
            "google-secops {data}"
        );
    }

    // TAXII: enforces exclusivity and allows switching or clearing credentials without repointing.
    set_place(&pool, taxii).await?;
    assert_eq!(
        refusal(update(taxii, json!({ "apiToken": "t" })).await),
        "This feed uses basic auth. Clear the basic-auth password in the same update (or use the Update Credentials action, which switches automatically) before setting an API token."
    );
    update(taxii, json!({ "apiToken": "t", "basicAuthPassword": null })).await?;
    assert_eq!(
        refusal(update(taxii, json!({ "basicAuthPassword": "p2" })).await),
        "This feed uses an API token. Clear the API token in the same update (or use the Update Credentials action, which switches automatically) before setting a basic-auth password."
    );
    update(
        taxii,
        json!({
            "apiToken": null,
            "basicAuthUsername": "u2",
            "basicAuthPassword": "p2",
        }),
    )
    .await?;
    update(
        taxii,
        json!({ "apiToken": null, "basicAuthPassword": null }),
    )
    .await?;
    assert_eq!(
        place(&pool, taxii).await?,
        (
            "taxii".to_string(),
            Some("2026-12-01T00:00:00.000Z".to_string()),
            Some("page-2".to_string()),
            true,
        )
    );

    assert_eq!(
        resolves.load(Ordering::SeqCst),
        0,
        "credential-only updates must not re-resolve unchanged feed addresses"
    );
    Ok(())
}

#[tokio::test]
async fn api_root_url_updates_use_each_source_s_own_rules() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let secops = seed_connection(&pool, project, "google-secops").await?;
    let service = service(&pool)?;
    let table = feeds()?;
    let root = InteractionProps::root();
    let update =
        |id: Uuid, data: Value| service.update_one_by_id(table, id, record(data), None, &root);

    let crowdsec = id_of(
        &service
            .create(
                table,
                feed(
                    project,
                    json!({
                        "feedType": "crowdsec",
                        "apiRootUrl": "http://93.184.216.34:8080",
                        "apiToken": "bouncer-1",
                    }),
                ),
                &root,
                Vec::new(),
            )
            .await?,
    )?;
    let taxii = id_of(
        &service
            .create(
                table,
                feed(
                    project,
                    json!({
                        "feedType": "taxii",
                        "apiRootUrl": "https://taxii.example.com/api1/",
                        "collectionId": "indicators-1",
                    }),
                ),
                &root,
                Vec::new(),
            )
            .await?,
    )?;
    let list = id_of(
        &service
            .create(
                table,
                feed(
                    project,
                    json!({
                        "feedType": "list",
                        "listUrl": "https://lists.example.com/ips.txt",
                    }),
                ),
                &root,
                Vec::new(),
            )
            .await?,
    )?;
    let google_secops = id_of(
        &service
            .create(
                table,
                feed(
                    project,
                    json!({
                        "feedType": "google-secops",
                        "securityEventConnectionId": secops.to_string(),
                    }),
                ),
                &root,
                Vec::new(),
            )
            .await?,
    )?;

    // CrowdSec: invalid apiRootUrl updates report CrowdSec's normalize_lapi_url / egress errors,
    // never TAXII's validation error.
    set_place(&pool, crowdsec).await?;
    for (data, words) in [
        (
            json!({ "apiRootUrl": "not-a-url" }),
            "The Local API URL must be an address such as https://crowdsec.example.com:8080.",
        ),
        (
            json!({ "apiRootUrl": "ftp://93.184.216.34:8080" }),
            "The Local API URL must use https or http.",
        ),
        (
            json!({ "apiRootUrl": "http://93.184.216.34:8080/?x=1" }),
            "The Local API URL must not hold a query, a fragment, a user name or a password.",
        ),
        (
            json!({ "apiRootUrl": "http://user:pass@93.184.216.34:8080" }),
            "The Local API URL must not hold a query, a fragment, a user name or a password.",
        ),
        (
            json!({ "apiRootUrl": "http://127.0.0.1:8080" }),
            "CrowdSec Local API host 127.0.0.1 is not allowed: loopback address.",
        ),
        (
            json!({ "apiRootUrl": "" }),
            "Local API URL is required: where OneUptime reaches CrowdSec's Local API, as a bouncer's api_url, such as http://127.0.0.1:8080.",
        ),
        (
            json!({ "apiRootUrl": null }),
            "Local API URL is required: where OneUptime reaches CrowdSec's Local API, as a bouncer's api_url, such as http://127.0.0.1:8080.",
        ),
    ] {
        assert_eq!(
            refusal(update(crowdsec, data.clone()).await),
            words,
            "crowdsec {data}"
        );
    }
    update(
        crowdsec,
        json!({ "apiRootUrl": "http://93.184.216.34:8081/v1/" }),
    )
    .await?;
    assert_eq!(
        place(&pool, crowdsec).await?,
        ("crowdsec".to_string(), None, None, false)
    );

    // TAXII: apiRootUrl updates still validate TAXII URL rules and repoint on change.
    set_place(&pool, taxii).await?;
    for (data, words) in [
        (
            json!({ "apiRootUrl": "not-a-url" }),
            "TAXII API root must be a valid URL, e.g. https://taxii.example.com/api1/",
        ),
        (
            json!({ "apiRootUrl": "ftp://taxii.example.com/api1/" }),
            "TAXII API root must be an http(s) URL.",
        ),
        (
            json!({ "apiRootUrl": "https://taxii.example.com/api1/?x=1" }),
            "TAXII API root must not carry a query string or fragment.",
        ),
        (
            json!({ "apiRootUrl": "" }),
            "TAXII API root must be a valid URL, e.g. https://taxii.example.com/api1/",
        ),
        (
            json!({ "apiRootUrl": null }),
            "TAXII API root URL is required.",
        ),
    ] {
        assert_eq!(
            refusal(update(taxii, data.clone()).await),
            words,
            "taxii {data}"
        );
    }
    update(
        taxii,
        json!({ "apiRootUrl": "https://taxii.example.com/api2/" }),
    )
    .await?;
    assert_eq!(
        place(&pool, taxii).await?,
        ("taxii".to_string(), None, None, false)
    );

    // List and Google SecOps: setting apiRootUrl (valid or invalid URL) is refused as TAXII-only.
    for bad_url in ["not-a-url", "https://taxii.example.com/api1/"] {
        assert_eq!(
            refusal(update(list, json!({ "apiRootUrl": bad_url })).await),
            "TAXII API root URL is for a TAXII collection. A list feed does not use it: leave it empty.",
            "list {bad_url}"
        );
        assert_eq!(
            refusal(update(google_secops, json!({ "apiRootUrl": bad_url })).await),
            "TAXII API root URL is for a TAXII collection. A Google SecOps feed does not use it: leave it empty.",
            "google-secops {bad_url}"
        );
    }
    Ok(())
}
