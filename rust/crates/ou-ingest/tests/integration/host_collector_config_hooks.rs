//! Collector Configs saved through `PgService` with the hooks `ou_ingest::host_collector`
//! registers (as the app registers them), on the test PostgreSQL (`OU_TEST_PG_URL`; skipped
//! without it): what is refused before a config can reach a host, and the versions every
//! change writes (Node's `HostCollectorConfigService`).

use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
    UpdateBy,
};
use ou_ingest::host_collector::defaults::{default_host_collector_config, UNKNOWN_HOST_FEATURES};
use ou_ingest::host_collector::{register_model_hooks, HostCollectorOsType};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const CONFIGS: &str = "HostCollectorConfig";
const NOT_SENT: &str = "This config cannot be sent to hosts. ";

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// A service with the Collector Config hooks over `pool`, which holds a project.
async fn seeded(pool: &PgPool) -> TestResult<(PgService, Uuid)> {
    let project = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'Acme', $2)"#)
        .bind(project)
        .bind(format!("acme-{}", project.simple()))
        .execute(pool)
        .await?;
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    Ok((service, project))
}

async fn create(service: &PgService, data: Value) -> Result<PgRow, DbError> {
    let table = ou_db_pg::find_table(CONFIGS)
        .ok_or_else(|| DbError::Database(format!("no table {CONFIGS}")))?;
    Ok(service
        .create(table, row(data), &InteractionProps::root(), vec![])
        .await?
        .record)
}

async fn update(service: &PgService, query: Value, data: Value) -> Result<u64, DbError> {
    let table = ou_db_pg::find_table(CONFIGS)
        .ok_or_else(|| DbError::Database(format!("no table {CONFIGS}")))?;
    let update_by = UpdateBy::new(row(query), row(data), InteractionProps::root());
    service.update_by(table, update_by).await
}

fn refusal<T: std::fmt::Debug>(result: Result<T, DbError>) -> TestResult<String> {
    match result {
        Err(DbError::BadData(message)) => Ok(message),
        Err(other) => Err(format!("refused otherwise: {other}").into()),
        Ok(done) => Err(format!("not refused: {done:?}").into()),
    }
}

fn id_of(record: &PgRow) -> TestResult<Uuid> {
    Ok(Uuid::parse_str(
        record.get("_id").and_then(Value::as_str).ok_or("no _id")?,
    )?)
}

/// A config every host may run: OneUptime's default for any system, marked.
fn config(mark: &str) -> String {
    format!(
        "# {mark}\n{}",
        default_host_collector_config(Some(HostCollectorOsType::Any), UNKNOWN_HOST_FEATURES)
    )
}

/// The config's YAML, hash and version number, as stored.
async fn stored(pool: &PgPool, id: Uuid) -> TestResult<(String, String, String, i32)> {
    let found = sqlx::query(
        r#"SELECT name, "configYaml", "configHash", "currentVersionNumber" FROM "HostCollectorConfig" WHERE _id = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok((
        found.try_get("name")?,
        found.try_get("configYaml")?,
        found.try_get("configHash")?,
        found.try_get("currentVersionNumber")?,
    ))
}

/// The config's versions, oldest first: number, YAML, hash and note.
async fn versions(pool: &PgPool, id: Uuid) -> TestResult<Vec<(i32, String, String, String)>> {
    let rows = sqlx::query(
        r#"SELECT "versionNumber", "configYaml", "configHash", "changeNote", "projectId", "createdByUserId"
             FROM "HostCollectorConfigVersion" WHERE "hostCollectorConfigId" = $1 ORDER BY "versionNumber""#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|found| {
            assert!(found
                .try_get::<Option<Uuid>, _>("createdByUserId")?
                .is_none());
            Ok((
                found.try_get("versionNumber")?,
                found.try_get("configYaml")?,
                found.try_get("configHash")?,
                found.try_get("changeNote")?,
            ))
        })
        .collect()
}

#[tokio::test]
async fn a_config_saved_empty_starts_as_the_default_for_its_system_as_version_1() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (service, project) = seeded(&pool).await?;

    let created = create(
        &service,
        json!({ "projectId": project.to_string(), "name": "  Linux hosts  ", "osType": "linux" }),
    )
    .await?;
    let id = id_of(&created)?;
    // A new Linux config starts from the default for a host that has everything: the config
    // CI runs `otelcol validate` on.
    let default_yaml =
        include_str!("../../src/host_collector/defaults/linux-journald-systemd.yaml");
    let (name, yaml, hash, number) = stored(&pool, id).await?;
    assert_eq!(name, "Linux hosts");
    assert_eq!(yaml, default_yaml);
    assert_eq!(hash, sha256_hex(default_yaml));
    assert_eq!(number, 1);
    assert_eq!(
        versions(&pool, id).await?,
        vec![(
            1,
            default_yaml.to_string(),
            sha256_hex(default_yaml),
            "Created".to_string()
        )]
    );

    // A system left out is Linux's; one given its own YAML keeps it.
    let windows = create(
        &service,
        json!({
            "projectId": project.to_string(),
            "name": "Windows hosts",
            "osType": "windows",
            "configYaml": "   ",
        }),
    )
    .await?;
    let windows_default =
        default_host_collector_config(Some(HostCollectorOsType::Windows), UNKNOWN_HOST_FEATURES);
    assert_eq!(stored(&pool, id_of(&windows)?).await?.1, windows_default);
    let own = config("own");
    let mine = create(
        &service,
        json!({ "projectId": project.to_string(), "name": "Mine", "configYaml": own }),
    )
    .await?;
    let (_, yaml, hash, number) = stored(&pool, id_of(&mine)?).await?;
    assert_eq!(
        (yaml.as_str(), hash, number),
        (own.as_str(), sha256_hex(&own), 1)
    );
    Ok(())
}

#[tokio::test]
async fn a_config_that_could_harm_a_host_is_refused_before_it_is_saved() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (service, project) = seeded(&pool).await?;
    let project = project.to_string();

    assert_eq!(
        refusal(
            create(
                &service,
                json!({ "projectId": project, "name": "BSD", "osType": "freebsd" })
            )
            .await
        )?,
        "System must be linux, windows, darwin (macOS) or any."
    );
    assert_eq!(
        refusal(create(&service, json!({ "projectId": project, "name": "   " })).await)?,
        "Name is required."
    );
    // Sending the host's data anywhere but this OneUptime.
    let elsewhere = config("elsewhere").replace(
        "endpoint: ${env:ONEUPTIME_URL}/otlp",
        "endpoint: https://collector.example.com/otlp",
    );
    let refused = refusal(
        create(
            &service,
            json!({ "projectId": project, "name": "Elsewhere", "configYaml": elsewhere }),
        )
        .await,
    )?;
    assert!(refused.starts_with(NOT_SENT), "{refused}");
    let not_yaml = refusal(
        create(
            &service,
            json!({ "projectId": project, "name": "Broken", "configYaml": "receivers: [" }),
        )
        .await,
    )?;
    assert!(
        not_yaml.starts_with(&format!("{NOT_SENT}The config is not valid YAML: ")),
        "{not_yaml}"
    );
    let written: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "HostCollectorConfig""#)
        .fetch_one(&pool)
        .await?;
    let versions: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "HostCollectorConfigVersion""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!((written, versions), (0, 0));
    Ok(())
}

#[tokio::test]
async fn only_the_hooks_say_which_version_an_update_writes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (service, project) = seeded(&pool).await?;
    let first = config("first");
    let id = id_of(
        &create(
            &service,
            json!({ "projectId": project.to_string(), "name": "Fleet", "configYaml": first }),
        )
        .await?,
    )?;

    // A change of name whose request also carries a version of another YAML, where the hooks
    // keep the version an update writes: the name changes, and no version is written.
    let table = ou_db_pg::find_table(CONFIGS).ok_or("no table")?;
    let mut update_by = UpdateBy::new(
        row(json!({ "_id": id.to_string() })),
        row(json!({ "name": "Fleet B" })),
        InteractionProps::root(),
    );
    update_by.misc_data_props = row(json!({
        "__hostCollectorConfigPendingVersion": {
            "config_id": id.to_string(),
            "project_id": project.to_string(),
            "version_number": 2,
            "config_yaml": "receivers: {}",
            "config_hash": sha256_hex("receivers: {}"),
            "change_note": "Changed",
            "user_id": null,
        }
    }));
    assert_eq!(service.update_by(table, update_by).await?, 1);
    let (name, yaml, _, number) = stored(&pool, id).await?;
    assert_eq!((name.as_str(), yaml, number), ("Fleet B", first.clone(), 1));
    assert_eq!(
        versions(&pool, id).await?,
        vec![(1, first.clone(), sha256_hex(&first), "Created".to_string())]
    );
    Ok(())
}

#[tokio::test]
async fn every_change_is_a_version_and_putting_one_back_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (service, project) = seeded(&pool).await?;
    let (first, second) = (config("first"), config("second"));
    let id = id_of(
        &create(
            &service,
            json!({ "projectId": project.to_string(), "name": "Fleet", "configYaml": first }),
        )
        .await?,
    )?;
    let by_id = json!({ "_id": id.to_string() });

    assert_eq!(
        update(&service, by_id.clone(), json!({ "configYaml": second })).await?,
        1
    );
    assert_eq!(
        stored(&pool, id).await?,
        ("Fleet".to_string(), second.clone(), sha256_hex(&second), 2)
    );
    update(&service, by_id.clone(), json!({ "configYaml": first })).await?;
    // The same YAML again, and a change of name only: no version.
    update(&service, by_id.clone(), json!({ "configYaml": first })).await?;
    update(&service, by_id.clone(), json!({ "name": "  Fleet A  " })).await?;
    let (name, _, hash, number) = stored(&pool, id).await?;
    assert_eq!(
        (name.as_str(), hash, number),
        ("Fleet A", sha256_hex(&first), 3)
    );
    assert_eq!(
        versions(&pool, id).await?,
        vec![
            (1, first.clone(), sha256_hex(&first), "Created".to_string()),
            (
                2,
                second.clone(),
                sha256_hex(&second),
                "Changed".to_string()
            ),
            (
                3,
                first.clone(),
                sha256_hex(&first),
                "Put version 1 back".to_string()
            ),
        ]
    );

    // Refused, and nothing changed.
    assert_eq!(
        refusal(update(&service, by_id.clone(), json!({ "configYaml": "" })).await)?,
        "A config cannot be empty. To go back to OneUptime's default, delete the config."
    );
    let elsewhere = second.replace(
        "x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}",
        "x-oneuptime-token: ${env:AWS_SECRET_ACCESS_KEY}",
    );
    let refused =
        refusal(update(&service, by_id.clone(), json!({ "configYaml": elsewhere })).await)?;
    assert!(refused.starts_with(NOT_SENT), "{refused}");
    assert_eq!(
        refusal(update(&service, by_id.clone(), json!({ "osType": "plan9" })).await)?,
        "System must be linux, windows, darwin (macOS) or any."
    );
    assert_eq!(
        refusal(update(&service, by_id.clone(), json!({ "name": " " })).await)?,
        "Name is required."
    );
    // Each config's next version is its own: one config at a time.
    create(
        &service,
        json!({ "projectId": project.to_string(), "name": "Other", "configYaml": second }),
    )
    .await?;
    assert_eq!(
        refusal(
            update(
                &service,
                json!({ "projectId": project.to_string() }),
                json!({ "configYaml": second })
            )
            .await
        )?,
        "Change the config of one Collector Config at a time."
    );
    let (_, yaml, _, number) = stored(&pool, id).await?;
    assert_eq!((yaml, number), (first, 3));
    assert_eq!(versions(&pool, id).await?.len(), 3);
    Ok(())
}
