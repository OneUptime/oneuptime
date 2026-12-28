//! `SecurityEventDestination` through `PgService` and its hooks on the test PostgreSQL, as the
//! Dashboard's form saves and edits one: settings held to the SIEM's entry in the catalog and to
//! the SIEM's own rules, the addresses typed in them to what the server may reach, credentials
//! stored encrypted and merged on an edit, what to send one of two, the SIEM fixed, settings
//! changed one destination at a time, sending from the moment of saving, and noted on it when it
//! was turned off. Node's `SecurityEventDestinationService` is the reference.

use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer as _, Pkcs8V1Der};
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::RsaKeyPair;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_platform::security_data_hooks::egress::Egress;
use ou_domain_platform::security_data_hooks::security_event_destination::{
    SecurityEventDestinationHooks, DESTINATION_GONE, ONE_DESTINATION_AT_A_TIME, PROVIDER_FIXED,
    SEND_SCOPE_REFUSED,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_notifications::smtp_egress::{EgressPolicy, HostResolver};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::net::IpAddr;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const ENCRYPTION_SECRET: &str = "destination-hooks-test-encryption-secret-0123456789";

/// Looks every host up as one public address, as a SIEM's name resolves on the internet.
#[derive(Debug)]
struct Public;

#[async_trait]
impl HostResolver for Public {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
        Ok(vec![IpAddr::from([93, 184, 216, 34])])
    }
}

fn service_with(pool: &PgPool, hooks: PgHookRegistry) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    )
}

/// The service with the destination's hooks, on a self-hosted server whose SIEMs' names resolve
/// to the internet.
fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        "SecurityEventDestination",
        Arc::new(SecurityEventDestinationHooks::with_egress(
            Egress::with_policy(EgressPolicy::new(false), Arc::new(Public)),
        )),
    )?;
    Ok(service_with(pool, hooks))
}

fn destinations() -> TestResult<&'static PgTableDescriptor> {
    ou_db_pg::metadata::find_table("SecurityEventDestination")
        .ok_or_else(|| "no SecurityEventDestination table".into())
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Destinations', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("destinations-{}", project.simple()))
    .execute(pool)
    .await?;
    Ok(project)
}

/// A Security Admin of `project`, signed in.
fn security_admin(project: Uuid) -> InteractionProps {
    let project = project.to_string();
    let mut props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&project));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project.clone()],
        global_permissions: Vec::new(),
    });
    props.user_tenant_access_permission.insert(
        project,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("SecurityAdmin")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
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

/// A Splunk destination of `project`, as the create form sends it.
fn splunk(project: Uuid, config: Value, secrets: Value) -> Map<String, Value> {
    record(json!({
        "projectId": project.to_string(),
        "name": format!("Splunk {}", Uuid::new_v4().simple()),
        "provider": "splunk",
        "config": config,
        "secrets": secrets.to_string(),
    }))
}

/// A destination's row as it is stored: its configuration, its credentials as the column holds
/// them, what it sends, whether it is on, and its cursor.
struct Stored {
    config: Value,
    secrets: String,
    send_scope: String,
    is_enabled: bool,
    cursor: Option<String>,
}

async fn stored(pool: &PgPool, id: Uuid) -> TestResult<Stored> {
    let (config, secrets, send_scope, is_enabled, cursor): (
        Value,
        String,
        String,
        bool,
        Option<String>,
    ) = sqlx::query_as(
        r#"SELECT "config", "secrets", "sendScope", "isEnabled", "cursor"
               FROM "SecurityEventDestination" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(Stored {
        config,
        secrets,
        send_scope,
        is_enabled,
        cursor,
    })
}

/// Up to when a destination's events were sent, and what its last run left.
async fn last_run(pool: &PgPool, id: Uuid) -> TestResult<(Option<String>, Option<Value>)> {
    Ok(sqlx::query_as(
        r#"SELECT "cursor", "lastSendResult" FROM "SecurityEventDestination" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

/// From when to when a destination says that it was off: to no time while it is.
async fn off_times(
    pool: &PgPool,
    id: Uuid,
) -> TestResult<Vec<(DateTime<Utc>, Option<DateTime<Utc>>)>> {
    Ok(sqlx::query_as(
        r#"SELECT ("off"->>'from')::timestamptz, ("off"->>'to')::timestamptz
           FROM "SecurityEventDestination",
               jsonb_array_elements("lastSendResult"->'turnedOff') WITH ORDINALITY AS "noted"("off", "place")
           WHERE "_id" = $1 ORDER BY "place""#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?)
}

/// The credentials a destination holds, as OneUptime reads them back.
async fn secrets_of(service: &PgService, id: Uuid) -> TestResult<Value> {
    let row = service
        .find_one_by_id(
            destinations()?,
            id,
            Some(&record(json!({ "_id": true, "secrets": true }))),
            &InteractionProps::root(),
        )
        .await?
        .ok_or("no destination")?;
    let text = row
        .get("secrets")
        .and_then(Value::as_str)
        .ok_or("no secrets")?;
    Ok(serde_json::from_str(text)?)
}

async fn count(pool: &PgPool, project: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityEventDestination" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?)
}

fn id_of(created: &ou_db_pg::CreateResult) -> TestResult<Uuid> {
    created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| "no id".into())
}

/// A Google Cloud service account's key file, as a person pastes it.
fn service_account_json() -> TestResult<String> {
    let pair = RsaKeyPair::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'_> = pair.as_der()?;
    let private_key = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der.as_ref())
    );
    Ok(json!({
        "type": "service_account",
        "client_email": "importer@example-project.iam.gserviceaccount.com",
        "private_key": private_key,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

const HEC: &str = "https://splunk.example.com:8088";

#[tokio::test]
async fn a_destination_is_saved_as_its_siem_takes_it_and_sends_from_the_moment_it_is_saved(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let table = destinations()?;
    let admin = security_admin(project);

    // A Security Admin's Splunk destination: the detections by default, on, sending from now,
    // the token stored encrypted.
    let before = Utc::now() - Duration::seconds(1);
    let created = service
        .create(
            table,
            splunk(
                project,
                json!({ "hecUrl": HEC }),
                json!({ "hecToken": "0000-hec-token" }),
            ),
            &admin,
            Vec::new(),
        )
        .await?;
    let id = id_of(&created)?;
    let row = stored(&pool, id).await?;
    assert_eq!(row.config, json!({ "hecUrl": HEC }));
    assert_eq!(row.send_scope, "detections");
    assert!(row.is_enabled);
    assert!(!row.secrets.contains("0000-hec-token"), "{}", row.secrets);
    assert_eq!(
        secrets_of(&service, id).await?,
        json!({ "hecToken": "0000-hec-token" })
    );
    let cursor = row
        .cursor
        .as_deref()
        .and_then(|cursor| DateTime::parse_from_rfc3339(cursor).ok())
        .ok_or("no cursor")?;
    assert!(
        cursor >= before && cursor <= Utc::now() + Duration::seconds(1),
        "{cursor}"
    );

    // Even OneUptime's own create sends from now, never from a cursor it names.
    let created = service
        .create(
            table,
            {
                let mut data = splunk(
                    project,
                    json!({ "hecUrl": HEC }),
                    json!({ "hecToken": "t" }),
                );
                data.insert("cursor".to_string(), json!("2020-01-01T00:00:00.000Z"));
                data.insert("sendScope".to_string(), json!("all-events"));
                data
            },
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let row = stored(&pool, id_of(&created)?).await?;
    assert_eq!(row.send_scope, "all-events");
    assert_ne!(row.cursor.as_deref(), Some("2020-01-01T00:00:00.000Z"));

    // A Microsoft Sentinel and a Google SecOps destination, each held to its SIEM's rules.
    service
        .create(
            table,
            record(json!({
                "projectId": project.to_string(),
                "name": "Sentinel",
                "provider": "microsoft-sentinel",
                "config": {
                    "tenantId": "contoso.onmicrosoft.com",
                    "clientId": "00000000-0000-0000-0000-000000000001",
                    "logsIngestionEndpoint": "https://my-dce.eastus-1.ingest.monitor.azure.com",
                    "dcrImmutableId": "dcr-0123456789abcdef0123456789abcdef",
                },
                "secrets": { "clientSecret": "hush" },
            })),
            &admin,
            Vec::new(),
        )
        .await?;
    let key = service_account_json()?;
    let secops = |region: &str, key: &str| {
        record(json!({
            "projectId": project.to_string(),
            "name": format!("SecOps {}", Uuid::new_v4().simple()),
            "provider": "google-secops",
            "config": {
                "region": region,
                "instanceResourceName": "projects/p/locations/us/instances/i",
            },
            "secrets": json!({ "serviceAccountJson": key }).to_string(),
        }))
    };
    service
        .create(table, secops("us", &key), &admin, Vec::new())
        .await?;
    assert_eq!(count(&pool, project).await?, 4);

    // What a save refuses, in Node's words, stores nothing.
    for (data, words) in [
        (
            record(
                json!({ "projectId": project.to_string(), "name": "Pigeon", "provider": "carrier-pigeon", "config": {}, "secrets": "{}" }),
            ),
            "Provider must be one of the SIEMs OneUptime can send security events to.",
        ),
        (
            splunk(project, json!("not an object"), json!({ "hecToken": "t" })),
            "Configuration must be a JSON object.",
        ),
        (
            {
                let mut data = splunk(
                    project,
                    json!({ "hecUrl": HEC }),
                    json!({ "hecToken": "t" }),
                );
                data.insert("secrets".to_string(), json!("[1, 2]"));
                data
            },
            "Credentials must be a JSON object.",
        ),
        (
            {
                let mut data = splunk(
                    project,
                    json!({ "hecUrl": HEC }),
                    json!({ "hecToken": "t" }),
                );
                data.insert("sendScope".to_string(), json!("everything"));
                data
            },
            SEND_SCOPE_REFUSED,
        ),
        (
            splunk(project, json!({ "hecUrl": HEC }), json!({})),
            "HEC token is required for Splunk.",
        ),
        (
            splunk(
                project,
                json!({ "hecUrl": HEC, "indx": "main" }),
                json!({ "hecToken": "t" }),
            ),
            "Configuration contains an unknown setting \"indx\" for Splunk.",
        ),
        (
            splunk(
                project,
                json!({ "hecUrl": "http://splunk.example.com:8088" }),
                json!({ "hecToken": "t" }),
            ),
            "HEC URL must start with https://: the HEC token travels with every request.",
        ),
        (
            splunk(
                project,
                json!({ "hecUrl": "https://127.0.0.1:8088" }),
                json!({ "hecToken": "t" }),
            ),
            "HEC URL host 127.0.0.1 is not allowed: loopback address.",
        ),
        (
            secops("europe", &key),
            "Region must match the locations segment of the instance resource name.",
        ),
        (
            secops("us", "{}"),
            "Service account JSON must contain client_email and private_key as strings.",
        ),
    ] {
        let refused = service.create(table, data, &admin, Vec::new()).await;
        assert_eq!(refusal(refused), words);
    }
    assert_eq!(count(&pool, project).await?, 4);
    Ok(())
}

#[tokio::test]
async fn an_edit_keeps_a_key_left_blank_and_holds_the_siem_and_one_destination_at_a_time(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let table = destinations()?;
    let admin = security_admin(project);
    let created = service
        .create(
            table,
            record(json!({
                "projectId": project.to_string(),
                "name": "Elastic",
                "provider": "elastic-security",
                "config": { "elasticsearchUrl": "https://es.example.com" },
                "secrets": json!({ "apiKey": "stored-key" }).to_string(),
            })),
            &admin,
            Vec::new(),
        )
        .await?;
    let id = id_of(&created)?;
    let update = |data: Value| service.update_one_by_id(table, id, record(data), None, &admin);

    // The edit form's save: its configuration whole, a key left blank kept.
    update(json!({
        "name": "Elastic Cloud",
        "config": { "elasticsearchUrl": "https://ES.example.com/", "dataStream": "logs-security-default" },
        "sendScope": "all-events",
        "isEnabled": true,
        "secrets": json!({ "apiKey": "" }).to_string(),
    }))
    .await?;
    let row = stored(&pool, id).await?;
    assert_eq!(
        row.config,
        json!({ "elasticsearchUrl": "https://ES.example.com/", "dataStream": "logs-security-default" })
    );
    assert_eq!(row.send_scope, "all-events");
    assert_eq!(
        secrets_of(&service, id).await?,
        json!({ "apiKey": "stored-key" })
    );
    // A configuration sent alone replaces the stored one whole; a new key replaces the stored.
    update(json!({ "config": { "elasticsearchUrl": "https://es.example.com" } })).await?;
    assert_eq!(
        stored(&pool, id).await?.config,
        json!({ "elasticsearchUrl": "https://es.example.com" })
    );
    update(json!({ "secrets": json!({ "apiKey": "another-key" }).to_string() })).await?;
    assert_eq!(
        secrets_of(&service, id).await?,
        json!({ "apiKey": "another-key" })
    );
    // The key goes only to the address it was entered for: another address asks for it.
    let elsewhere = json!({ "elasticsearchUrl": "https://es3.example.com" });
    assert_eq!(
        refusal(update(json!({ "config": elsewhere })).await),
        "Enter the API key again: a saved API key is only sent to the address it was entered for."
    );
    update(json!({
        "config": elsewhere,
        "secrets": json!({ "apiKey": "new-key" }).to_string(),
    }))
    .await?;
    assert_eq!(
        stored(&pool, id).await?.config,
        json!({ "elasticsearchUrl": "https://es3.example.com" })
    );
    assert_eq!(
        secrets_of(&service, id).await?,
        json!({ "apiKey": "new-key" })
    );
    // Turning one off, and what it sends, need no key.
    update(json!({ "isEnabled": false, "sendScope": "detections" })).await?;
    let row = stored(&pool, id).await?;
    assert!(!row.is_enabled);
    assert_eq!(row.send_scope, "detections");

    // What an edit refuses changes nothing.
    for (data, words) in [
        (
            json!({ "secrets": json!({ "apiKey": null }).to_string() }),
            "API key is required for Elastic Security.",
        ),
        (
            json!({ "secrets": json!({ "apiKy": null }).to_string() }),
            "Credentials contains an unknown setting \"apiKy\" for Elastic Security.",
        ),
        (json!({ "provider": "splunk" }), PROVIDER_FIXED),
        (json!({ "provider": "elastic-security" }), PROVIDER_FIXED),
        (json!({ "sendScope": "everything" }), SEND_SCOPE_REFUSED),
        (
            json!({ "config": { "elasticsearchUrl": "https://es.example.com", "index": "x" } }),
            "Configuration contains an unknown setting \"index\" for Elastic Security.",
        ),
        (
            json!({
                "config": { "elasticsearchUrl": "https://[::1]:9200" },
                "secrets": json!({ "apiKey": "another-key" }).to_string(),
            }),
            "Elasticsearch URL host ::1 is not allowed: loopback address.",
        ),
    ] {
        assert_eq!(refusal(update(data.clone()).await), words, "{data}");
    }
    assert_eq!(
        stored(&pool, id).await?.config,
        json!({ "elasticsearchUrl": "https://es3.example.com" })
    );
    assert_eq!(
        secrets_of(&service, id).await?,
        json!({ "apiKey": "new-key" })
    );

    // Settings are changed one destination at a time; anything else may be changed for many.
    let by_project = |data: Value| {
        service.update_by(
            table,
            UpdateBy::new(
                record(json!({ "projectId": project.to_string() })),
                record(data),
                InteractionProps::root(),
            ),
        )
    };
    assert_eq!(
        refusal(
            by_project(json!({ "config": { "elasticsearchUrl": "https://es.example.com" } })).await
        ),
        ONE_DESTINATION_AT_A_TIME
    );
    by_project(json!({ "isEnabled": true })).await?;
    assert!(stored(&pool, id).await?.is_enabled);

    // A destination taken away is said to be gone.
    sqlx::query(r#"UPDATE "SecurityEventDestination" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(id)
        .execute(&pool)
        .await?;
    assert_eq!(
        refusal(
            service
                .update_one_by_id(
                    table,
                    id,
                    record(json!({ "secrets": json!({ "apiKey": "x" }).to_string() })),
                    None,
                    &InteractionProps::root(),
                )
                .await
        ),
        DESTINATION_GONE
    );
    Ok(())
}

/// The forwarder goes by it (#20569). Only a switch that turns is noted, whoever turns it and of
/// however many destinations.
#[tokio::test]
async fn when_a_destination_was_off_is_noted_as_it_is_turned_off_and_on_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let table = destinations()?;
    let root = InteractionProps::root();
    let mut made = Vec::new();
    for is_on in [true, false] {
        let mut data = splunk(
            project,
            json!({ "hecUrl": HEC }),
            json!({ "hecToken": "t" }),
        );
        data.insert("isEnabled".to_string(), json!(is_on));
        made.push(id_of(
            &service.create(table, data, &root, Vec::new()).await?,
        )?);
    }
    let (sends, starts_off) = (made[0], made[1]);
    let leave = |result: Value| {
        sqlx::query(
            r#"UPDATE "SecurityEventDestination" SET "lastSendResult" = $2 WHERE "_id" = $1"#,
        )
        .bind(sends)
        .bind(result)
        .execute(&pool)
    };
    leave(json!({ "sent": 3 })).await?;

    // The edit form's save of one that is on.
    let before = last_run(&pool, sends).await?;
    let save = json!({ "isEnabled": true, "sendScope": "all-events" });
    let admin = security_admin(project);
    service
        .update_one_by_id(table, sends, record(save), None, &admin)
        .await?;
    assert_eq!(last_run(&pool, sends).await?, before);

    let turn_all = |is_on: bool| {
        let query = record(json!({ "projectId": project.to_string() }));
        let data = record(json!({ "isEnabled": is_on }));
        service.update_by(table, UpdateBy::new(query, data, InteractionProps::root()))
    };
    let start = Utc::now() - Duration::milliseconds(1);
    turn_all(false).await?;
    let off = off_times(&pool, sends).await?;
    assert!(
        matches!(off[..], [(from, None)] if from >= start),
        "{off:?}"
    );
    assert!(off_times(&pool, starts_off).await?.is_empty());

    turn_all(true).await?;
    let times = off_times(&pool, sends).await?;
    assert!(
        matches!(times[..], [(from, Some(to))] if from == off[0].0 && to >= from),
        "{times:?}"
    );
    let since: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "createdAt" FROM "SecurityEventDestination" WHERE "_id" = $1"#,
    )
    .bind(starts_off)
    .fetch_one(&pool)
    .await?;
    let times = off_times(&pool, starts_off).await?;
    assert!(
        matches!(times[..], [(from, Some(to))] if from == since && to >= start),
        "{times:?}"
    );

    // All are on: nothing moves. The rest of the last run is as it was.
    let after = last_run(&pool, sends).await?;
    turn_all(true).await?;
    assert_eq!(last_run(&pool, sends).await?, after);
    let (cursor, result) = after;
    assert_eq!(cursor, before.0);
    assert_eq!(result.map(|result| result["sent"].clone()), Some(json!(3)));

    // One that an older version of OneUptime turned off was on for its last run.
    let last_attempt = start - Duration::days(2);
    sqlx::query(
        r#"UPDATE "SecurityEventDestination"
           SET "isEnabled" = false, "lastAttemptAt" = $2, "lastSendResult" = NULL WHERE "_id" = $1"#,
    )
    .bind(sends)
    .bind(last_attempt)
    .execute(&pool)
    .await?;
    turn_all(true).await?;
    let times = off_times(&pool, sends).await?;
    assert_eq!(times.len(), 1);
    assert_eq!(
        times[0].0.timestamp_millis(),
        last_attempt.timestamp_millis()
    );

    // No more than a hundred times are kept, the last ones.
    let once = json!({ "from": "2026-01-01T10:00:00.000Z", "to": "2026-01-01T10:00:01.000Z" });
    leave(json!({ "turnedOff": vec![once; 120] })).await?;
    turn_all(false).await?;
    let times = off_times(&pool, sends).await?;
    assert_eq!(times.len(), 100);
    assert!(
        matches!(times.last(), Some((from, None)) if *from >= start),
        "{times:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_server_s_hooks_hold_a_destination_to_its_siem() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let service = service_with(&pool, hooks);
    let refused = service
        .create(
            destinations()?,
            splunk(
                project,
                json!({ "hecUrl": "https://127.0.0.1:8088" }),
                json!({ "hecToken": "t" }),
            ),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await;
    assert_eq!(
        refusal(refused),
        "HEC URL host 127.0.0.1 is not allowed: loopback address."
    );
    assert_eq!(count(&pool, project).await?, 0);
    Ok(())
}
