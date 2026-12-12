//! `oneuptime migrate`: brings PostgreSQL and ClickHouse to this release's
//! schema, in the order `packages/App/Migrate.ts` does for the Node release:
//! refuse an upgrade that skips a major version, the PostgreSQL schema (the
//! Node release's baseline on a new database, a check of an existing one),
//! this release's job tables, the ClickHouse tables and views, then record
//! the version the database is migrated to.
//!
//! It reads the settings the Node release reads (`DATABASE_*`,
//! `CLICKHOUSE_*`, `ONEUPTIME_ALLOW_MAJOR_SKIP`, `APP_VERSION`) and prints
//! what it did as JSON. `--dry-run` prints what it would do, and changes
//! nothing. What the Node migrate job does and this one does not do yet is
//! listed under `notYetPorted`.

use ou_config::{ClickHouseSettings, DatastoreConfig, EnvSource, PostgresSettings};
use ou_db_ch::{
    apply_clickhouse_baseline, plan_clickhouse_baseline, ClickHouseBaseline, ClickHouseClient,
    ClickHouseConfig, ClusterTarget,
};
use ou_db_pg::{plan_schema_migrations, run_schema_migrations_with, Baseline, MigrationOptions};
use ou_jobs::PgJobQueue;
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use sqlx::PgPool;
use std::time::Duration;

/// What the Node release's migrate job does that this one does not do yet.
pub const NOT_YET_PORTED: &[&str] = &[
    "the data migration UpdateGlobalConfigFromEnv, which copies SMTP, Twilio and SendGrid settings from this server's configuration into GlobalConfig",
    "the ENCRYPTION_SECRET check (InstanceEncryptionKeyCheck)",
    "the startup migrations: CreateFirstAdminFromConfiguration, SeedBundledGlobalRunner, SeedGlobalLlmProviderFromEnv and SeedHelpAndSupportFromConfiguration",
    "the records OneUptime Health and the instance's change log read: MigrationRun, InstanceChangeEvent (migrations-ran) and ClickhouseSchemaSync",
];

/// Where the upgrade guide is.
pub const UPGRADING_DOCS_URL: &str = "https://oneuptime.com/docs/installation/upgrading";

/// The singleton row of GlobalConfig.
const GLOBAL_CONFIG_ID: &str = "00000000-0000-0000-0000-000000000000";

/// How `oneuptime migrate` was asked to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrateOptions {
    /// Look, and change nothing.
    pub dry_run: bool,
    /// Let an upgrade skip a major version (`--allow-major-skip`, or
    /// `ONEUPTIME_ALLOW_MAJOR_SKIP`).
    pub allow_major_skip: bool,
}

/// Runs `oneuptime migrate` with the settings in `env`; the report, as JSON.
pub async fn run_migrate(env: &EnvSource, options: MigrateOptions) -> Result<String, String> {
    let config = DatastoreConfig::from_env(env);
    for warning in &config.warnings {
        tracing::warn!(key = warning.key.as_str(), "{}", warning.message);
    }
    let version = env
        .get_non_empty("APP_VERSION")
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let allow_major_skip =
        options.allow_major_skip || is_major_skip_allowed(env.get("ONEUPTIME_ALLOW_MAJOR_SKIP"));

    let pool = PgPoolOptions::new()
        .max_connections(4)
        .acquire_timeout(Duration::from_millis(config.postgres.connect_timeout_ms))
        .connect_with(postgres_options(&config.postgres))
        .await
        .map_err(|err| {
            format!(
                "could not connect to PostgreSQL at {}:{} (DATABASE_HOST, DATABASE_PORT): {err}",
                config.postgres.host, config.postgres.port
            )
        })?;
    let report = migrate(&pool, &config, &version, allow_major_skip, options.dry_run).await;
    pool.close().await;
    report.map(|report| report.to_string())
}

/// The connection options of the PostgreSQL in `settings`, with the TLS the
/// Node release would use.
pub fn postgres_options(settings: &PostgresSettings) -> PgConnectOptions {
    let options = PgConnectOptions::new()
        .host(&settings.host)
        .port(settings.port)
        .username(&settings.username)
        .password(&settings.password)
        .database(&settings.database)
        .application_name("oneuptime-migrate");
    let Some(tls) = &settings.tls else {
        return options.ssl_mode(PgSslMode::Disable);
    };
    let mut options = options.ssl_mode(if tls.verify {
        PgSslMode::VerifyFull
    } else {
        PgSslMode::Require
    });
    if let Some(ca) = &tls.ca_pem {
        options = options.ssl_root_cert_from_pem(ca.as_bytes().to_vec());
    }
    if let Some(cert) = &tls.cert_pem {
        options = options.ssl_client_cert_from_pem(cert.as_bytes());
    }
    if let Some(key) = &tls.key_pem {
        options = options.ssl_client_key_from_pem(key.as_bytes());
    }
    options
}

/// A client of the ClickHouse in `settings`, patient enough for `ON CLUSTER` DDL.
pub fn clickhouse_client(settings: &ClickHouseSettings) -> Result<ClickHouseClient, String> {
    let mut config = ClickHouseConfig::new(settings.url.clone());
    config.database = settings.database.clone();
    config.username = settings.username.clone();
    config.password = settings.password.clone();
    config.request_timeout = Duration::from_secs(600);
    config.tls_ca_pem = settings.tls.as_ref().map(|tls| tls.ca_pem.clone());
    config.tls_client_pem = settings.tls.as_ref().and_then(|tls| tls.client_pem.clone());
    ClickHouseClient::new(config).map_err(say)
}

/// What an error says, for the report.
fn say(err: impl std::fmt::Display) -> String {
    err.to_string()
}

async fn migrate(
    pool: &PgPool,
    config: &DatastoreConfig,
    version: &str,
    allow_major_skip: bool,
    dry_run: bool,
) -> Result<Value, String> {
    // One major version at a time, before anything is migrated.
    let migrated = read_migrated_version(pool).await;
    let major_warning = check_major_version_jump(migrated.as_deref(), version, allow_major_skip)?;
    if let Some(warning) = &major_warning {
        tracing::warn!("{warning}");
    }

    let baseline = Baseline::embedded().map_err(say)?;
    let clickhouse = clickhouse_client(&config.clickhouse)?;
    let target = ClusterTarget::new(
        &config.clickhouse.database,
        &config.clickhouse.cluster,
        config.clickhouse.sharding_key.as_deref(),
    )
    .map_err(say)?;
    let clickhouse_baseline = ClickHouseBaseline::embedded().map_err(say)?;

    let (postgres, clickhouse) = if dry_run {
        let postgres = plan_schema_migrations(pool, baseline, &[])
            .await
            .map_err(say)?;
        let clickhouse = plan_clickhouse_baseline(&clickhouse, clickhouse_baseline, &target)
            .await
            .map_err(|err| format!("ClickHouse at {}: {err}", config.clickhouse.url))?;
        (json!(postgres), json!(clickhouse))
    } else {
        let postgres = run_schema_migrations_with(pool, baseline, &[], MigrationOptions::default())
            .await
            .map_err(say)?;
        PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await
            .map_err(|err| format!("creating the job queue's tables failed: {err}"))?;
        let clickhouse = apply_clickhouse_baseline(&clickhouse, clickhouse_baseline, &target)
            .await
            .map_err(|err| format!("ClickHouse at {}: {err}", config.clickhouse.url))?;
        record_migrated_version(pool, version, migrated.as_deref()).await;
        (json!(postgres), json!(clickhouse))
    };

    Ok(json!({
        "mode": "migrate",
        "dryRun": dry_run,
        "version": version,
        "migratedVersion": migrated,
        "majorVersionWarning": major_warning,
        "postgres": postgres,
        "clickhouse": clickhouse,
        "notYetPorted": NOT_YET_PORTED,
    }))
}

/// `ONEUPTIME_ALLOW_MAJOR_SKIP`, as the Node release reads it.
pub fn is_major_skip_allowed(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("true" | "1" | "yes")
    )
}

/// A version's parts, as the Node release's `MigratedVersion` reads them
/// (`/^(\d+)\.(\d+)(?:\.(\d+))?/` after an `enterprise-` and a `v`):
/// "18.3.0", "18.3", "v18.3.0" and "enterprise-18.3.0" are [18, 3, 0];
/// "release", "unknown" and the like have none.
pub fn parse_version_parts(version: Option<&str>) -> Option<[u64; 3]> {
    let text = version?.trim();
    let text = text.strip_prefix("enterprise-").unwrap_or(text);
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let (major, rest) = leading_number(text)?;
    let (minor, rest) = leading_number(rest.strip_prefix('.')?)?;
    let patch = rest
        .strip_prefix('.')
        .and_then(leading_number)
        .map_or(0, |(patch, _)| patch);
    (major > 0).then_some([major, minor, patch])
}

/// The number `text` starts with, and what follows it.
fn leading_number(text: &str) -> Option<(u64, &str)> {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    Some((text[..end].parse().ok()?, &text[end..]))
}

/// Whether `version` is newer than `than` (any version is newer than none).
pub fn is_newer(version: Option<&str>, than: Option<&str>) -> bool {
    match (parse_version_parts(version), parse_version_parts(than)) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(parts), Some(than)) => parts > than,
    }
}

/// Refuses an upgrade from `migrated` to `target` that skips a major
/// version, unless allowed; a warning for one that takes the next major.
pub fn check_major_version_jump(
    migrated: Option<&str>,
    target: &str,
    allowed: bool,
) -> Result<Option<String>, String> {
    let (Some([from, ..]), Some([to, ..])) = (
        parse_version_parts(migrated),
        parse_version_parts(Some(target)),
    ) else {
        return Ok(None);
    };
    let migrated = migrated.unwrap_or_default();
    if to <= from {
        return Ok(None);
    }
    if to - from == 1 {
        return Ok(Some(format!(
            "Upgrading to a new major version ({migrated} -> {target}). Its notes say what it asks of you: {UPGRADING_DOCS_URL}"
        )));
    }
    let chain = std::iter::once(from)
        .chain(from + 1..=to)
        .map(|major| format!("v{major}"))
        .collect::<Vec<_>>()
        .join(" -> ");
    if allowed {
        return Ok(Some(format!(
            "Skipping multiple major versions ({migrated} -> {target}: {chain}) because --allow-major-skip or ONEUPTIME_ALLOW_MAJOR_SKIP=true is set. Ensure you have a verified database backup first."
        )));
    }
    let steps = (from + 1..=to)
        .map(|major| format!("v{major}"))
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime {migrated}, and this is {target}. Upgrade one major version at a time ({chain}) so each release's database migrations and setting renames run cleanly: upgrade to the latest release of each major version in order ({steps}). Nothing was migrated. See {UPGRADING_DOCS_URL}. To override this safety check anyway, with a verified database backup, run it again with --allow-major-skip or ONEUPTIME_ALLOW_MAJOR_SKIP=true."
    ))
}

/// The version the database is migrated to (`GlobalConfig.lastMigratedVersion`):
/// none on a new database, or when it cannot be read, which is logged.
pub async fn read_migrated_version(pool: &PgPool) -> Option<String> {
    let read = sqlx::query_scalar::<_, Option<String>>(
        "SELECT \"lastMigratedVersion\" FROM public.\"GlobalConfig\" WHERE _id = $1::uuid",
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await;
    match read {
        Ok(version) => version.flatten().filter(|v| !v.trim().is_empty()),
        Err(err) => {
            // The table (a new database) or the column (an older one) is not there yet.
            let not_there_yet = matches!(
                &err,
                sqlx::Error::Database(db) if matches!(db.code().as_deref(), Some("42P01" | "42703"))
            );
            if !not_there_yet {
                tracing::warn!("could not read the version this database is migrated to, so whether this upgrade skips a major version is not checked: {err}");
            }
            None
        }
    }
}

/// Records `version` as the one the database is migrated to, if it is newer
/// than `recorded`; a failure is logged, never returned.
pub async fn record_migrated_version(pool: &PgPool, version: &str, recorded: Option<&str>) {
    if !is_newer(Some(version), recorded) {
        return;
    }
    let written = sqlx::query(
        "UPDATE public.\"GlobalConfig\" SET \"lastMigratedVersion\" = $1 \
         WHERE _id = $2::uuid AND \"lastMigratedVersion\" IS NOT DISTINCT FROM $3",
    )
    .bind(version)
    .bind(GLOBAL_CONFIG_ID)
    .bind(recorded)
    .execute(pool)
    .await;
    if let Err(err) = written {
        tracing::warn!(
            "could not record {version} as the version this database is migrated to: {err}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_config::{ClickHouseTls, PostgresTls};
    use ou_db_ch::tls::testing::TestTls;
    use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};

    #[test]
    fn versions_are_read_as_the_node_release_reads_them() {
        assert_eq!(parse_version_parts(Some("18.3.0")), Some([18, 3, 0]));
        assert_eq!(parse_version_parts(Some(" 18.3 ")), Some([18, 3, 0]));
        assert_eq!(parse_version_parts(Some("v18.3.2")), Some([18, 3, 2]));
        assert_eq!(parse_version_parts(Some("V7.0.1")), Some([7, 0, 1]));
        assert_eq!(
            parse_version_parts(Some("enterprise-18.3.0")),
            Some([18, 3, 0])
        );
        assert_eq!(parse_version_parts(Some("18.3.4-rc.1")), Some([18, 3, 4]));
        assert_eq!(parse_version_parts(Some("18.3rc.4")), Some([18, 3, 0]));
        assert_eq!(parse_version_parts(Some("18.x")), None);
        assert_eq!(parse_version_parts(Some("0.3.0")), None);
        assert_eq!(parse_version_parts(Some("release")), None);
        assert_eq!(parse_version_parts(Some("unknown")), None);
        assert_eq!(parse_version_parts(Some("")), None);
        assert_eq!(parse_version_parts(Some("18")), None);
        assert_eq!(parse_version_parts(None), None);
    }

    #[test]
    fn newer_compares_every_part() {
        assert!(is_newer(Some("18.8.0"), Some("18.7.9")));
        assert!(is_newer(Some("19.0.0"), Some("18.9.9")));
        assert!(is_newer(Some("18.8.1"), Some("18.8.0")));
        assert!(!is_newer(Some("18.8.0"), Some("18.8.0")));
        assert!(!is_newer(Some("18.7.0"), Some("18.8.0")));
        assert!(is_newer(Some("18.8.0"), None));
        assert!(is_newer(Some("18.8.0"), Some("unknown")));
        assert!(!is_newer(Some("unknown"), None));
    }

    #[test]
    fn the_major_skip_setting_is_read_as_update_js_reads_it() {
        assert!(is_major_skip_allowed(Some("true")));
        assert!(is_major_skip_allowed(Some(" YES ")));
        assert!(is_major_skip_allowed(Some("1")));
        assert!(!is_major_skip_allowed(Some("false")));
        assert!(!is_major_skip_allowed(Some("")));
        assert!(!is_major_skip_allowed(None));
    }

    #[test]
    fn upgrades_take_one_major_version_at_a_time() -> Result<(), String> {
        // Nothing to compare: a new database, or an image without a version.
        assert_eq!(check_major_version_jump(None, "18.8.0", false)?, None);
        assert_eq!(
            check_major_version_jump(Some("18.1.0"), "unknown", false)?,
            None
        );
        // The same major, or a downgrade.
        assert_eq!(
            check_major_version_jump(Some("18.1.0"), "18.8.0", false)?,
            None
        );
        assert_eq!(
            check_major_version_jump(Some("19.0.0"), "18.8.0", false)?,
            None
        );
        // The next major: a warning.
        let next = check_major_version_jump(Some("17.4.0"), "18.8.0", false)?;
        assert!(next.is_some_and(|w| w.contains("17.4.0 -> 18.8.0")));
        // Two majors: refused, unless allowed.
        let refused = check_major_version_jump(Some("16.2.0"), "18.8.0", false);
        assert!(refused
            .as_ref()
            .is_err_and(|e| e.contains("v16 -> v17 -> v18")
                && e.contains("(v17, v18)")
                && e.contains("Nothing was migrated")));
        let allowed = check_major_version_jump(Some("16.2.0"), "18.8.0", true)?;
        assert!(allowed.is_some_and(|w| w.contains("Skipping multiple major versions")));
        Ok(())
    }

    fn settings(tls: Option<PostgresTls>) -> PostgresSettings {
        PostgresSettings {
            host: "db.internal".into(),
            port: 6543,
            username: "oneuptime".into(),
            password: "secret".into(),
            database: "records".into(),
            tls,
            connect_timeout_ms: 5000,
        }
    }

    #[test]
    fn postgres_options_follow_the_settings() {
        let plain = postgres_options(&settings(None));
        assert_eq!(plain.get_host(), "db.internal");
        assert_eq!(plain.get_port(), 6543);
        assert_eq!(plain.get_username(), "oneuptime");
        assert_eq!(plain.get_database(), Some("records"));
        assert!(matches!(plain.get_ssl_mode(), PgSslMode::Disable));
        assert_eq!(plain.get_application_name(), Some("oneuptime-migrate"));

        let checked = postgres_options(&settings(Some(PostgresTls {
            ca_pem: Some("CA".into()),
            cert_pem: Some("CERT".into()),
            key_pem: Some("KEY".into()),
            verify: true,
        })));
        assert!(matches!(checked.get_ssl_mode(), PgSslMode::VerifyFull));
        let unchecked = postgres_options(&settings(Some(PostgresTls {
            ca_pem: None,
            cert_pem: None,
            key_pem: None,
            verify: false,
        })));
        assert!(matches!(unchecked.get_ssl_mode(), PgSslMode::Require));
    }

    #[tokio::test]
    async fn clickhouse_clients_take_the_settings(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mut settings = ClickHouseSettings {
            url: "http://ch.internal:8123".into(),
            username: "writer".into(),
            password: "t0ken".into(),
            database: "telemetry".into(),
            cluster: "oneuptime".into(),
            sharding_key: None,
            tls: None,
        };
        assert_eq!(clickhouse_client(&settings)?.database(), "telemetry");

        let tls = TestTls::generate()?;
        settings.tls = Some(ClickHouseTls {
            ca_pem: tls.ca_pem.clone(),
            client_pem: Some((tls.client_cert_pem.clone(), tls.client_key_pem.clone())),
        });
        let url = tls.serve_once(true).await?;
        settings.url = url;
        clickhouse_client(&settings)?.ping().await?;

        settings.tls = Some(ClickHouseTls {
            ca_pem: "not a certificate".into(),
            client_pem: None,
        });
        let refused = clickhouse_client(&settings).err();
        assert_eq!(
            refused.as_deref(),
            Some("ClickHouse HTTP error: CLICKHOUSE_TLS_CA holds no PEM certificate")
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_unreachable_postgres_is_named() {
        ou_testkit::trace_everything();
        let env = EnvSource::from_pairs([
            ("DATABASE_HOST", "127.0.0.1"),
            ("DATABASE_PORT", "1"),
            ("DATABASE_CONNECTION_TIMEOUT_MS", "200"),
            // Warned about, and the default used.
            ("CLICKHOUSE_PORT", "not-a-port"),
        ]);
        let refused = run_migrate(
            &env,
            MigrateOptions {
                dry_run: true,
                allow_major_skip: false,
            },
        )
        .await;
        assert!(refused.is_err_and(|e| e.starts_with(
            "could not connect to PostgreSQL at 127.0.0.1:1 (DATABASE_HOST, DATABASE_PORT)"
        )));
    }

    /// The settings of a test database and a ClickHouse database of the test's own.
    fn test_env(
        pg: &TestPgDatabase,
        ch: &TestClickHouseDatabase,
        extra: &[(&str, &str)],
    ) -> Result<EnvSource, Box<dyn std::error::Error>> {
        let url = url::Url::parse(pg.url())?;
        let clickhouse = url::Url::parse(&ch.server().base_url)?;
        let mut env = EnvSource::from_pairs([
            (
                "DATABASE_HOST",
                url.host_str().unwrap_or("127.0.0.1").to_string(),
            ),
            ("DATABASE_PORT", url.port().unwrap_or(5432).to_string()),
            ("DATABASE_USERNAME", url.username().to_string()),
            (
                "DATABASE_PASSWORD",
                url.password().unwrap_or_default().to_string(),
            ),
            ("DATABASE_NAME", pg.name().to_string()),
            (
                "CLICKHOUSE_HOST",
                clickhouse.host_str().unwrap_or("127.0.0.1").to_string(),
            ),
            (
                "CLICKHOUSE_PORT",
                clickhouse.port().unwrap_or(8123).to_string(),
            ),
            ("CLICKHOUSE_USER", ch.server().username.clone()),
            ("CLICKHOUSE_PASSWORD", ch.server().password.clone()),
            ("CLICKHOUSE_DATABASE", ch.database().to_string()),
        ]);
        for (key, value) in extra {
            env.set(*key, *value);
        }
        Ok(env)
    }

    /// A PostgreSQL database (empty, or one the baseline is applied to) and
    /// a ClickHouse database name, both the test's own; none without the services.
    async fn services(
        migrated: bool,
    ) -> Result<Option<(TestPgDatabase, TestClickHouseDatabase)>, Box<dyn std::error::Error>> {
        let pg = if migrated {
            ou_db_pg::testing::fresh_database().await?
        } else {
            TestPgDatabase::create_empty().await?
        };
        Ok(pg.zip(TestClickHouseDatabase::reserve()?))
    }

    #[tokio::test]
    async fn a_new_installation_is_migrated_and_then_left_alone(
    ) -> Result<(), Box<dyn std::error::Error>> {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(false).await?);
        let env = test_env(&pg, &ch, &[("APP_VERSION", "18.8.0")])?;
        let dry = MigrateOptions {
            dry_run: true,
            allow_major_skip: false,
        };
        let wet = MigrateOptions {
            dry_run: false,
            ..dry
        };

        // A dry run looks, and changes nothing.
        let plan: Value = serde_json::from_str(&run_migrate(&env, dry).await?)?;
        assert_eq!(plan["dryRun"], true);
        assert_eq!(plan["postgres"]["baseline"]["kind"], "apply");
        assert_eq!(plan["clickhouse"]["clusterFound"], true);
        assert_eq!(plan["clickhouse"]["databaseExists"], false);
        assert_eq!(
            plan["clickhouse"]["missing"].as_array().map(Vec::len),
            Some(81)
        );
        assert_eq!(plan["migratedVersion"], Value::Null);

        let report: Value = serde_json::from_str(&run_migrate(&env, wet).await?)?;
        assert_eq!(report["postgres"]["baselineApplied"], true);
        assert_eq!(report["clickhouse"]["databaseCreated"], true);
        assert_eq!(
            report["clickhouse"]["created"].as_array().map(Vec::len),
            Some(81)
        );
        assert_eq!(report["notYetPorted"].as_array().map(Vec::len), Some(4));

        let pool = pg.connect().await?;
        let recorded: Option<String> =
            sqlx::query_scalar("SELECT \"lastMigratedVersion\" FROM public.\"GlobalConfig\"")
                .fetch_one(&pool)
                .await?;
        assert_eq!(recorded.as_deref(), Some("18.8.0"));
        let jobs: bool = sqlx::query_scalar("SELECT to_regclass('public.ou_jobs') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
        assert!(jobs);

        // Again, as every deploy does: nothing to do.
        let again: Value = serde_json::from_str(&run_migrate(&env, wet).await?)?;
        assert_eq!(again["postgres"]["existingDatabase"], true);
        assert_eq!(
            again["clickhouse"]["created"].as_array().map(Vec::len),
            Some(0)
        );
        assert_eq!(again["migratedVersion"], "18.8.0");

        // A later major is warned about; one two majors later is refused.
        let next = test_env(&pg, &ch, &[("APP_VERSION", "19.0.0")])?;
        let plan: Value = serde_json::from_str(&run_migrate(&next, dry).await?)?;
        assert!(plan["majorVersionWarning"]
            .as_str()
            .is_some_and(|w| w.contains("18.8.0 -> 19.0.0")));
        let skip = test_env(&pg, &ch, &[("APP_VERSION", "20.0.0")])?;
        assert!(run_migrate(&skip, wet)
            .await
            .is_err_and(|e| e.starts_with("Refusing to skip multiple major versions")));
        let allowed = test_env(
            &pg,
            &ch,
            &[
                ("APP_VERSION", "20.0.0"),
                ("ONEUPTIME_ALLOW_MAJOR_SKIP", "true"),
            ],
        )?;
        let report: Value = serde_json::from_str(&run_migrate(&allowed, wet).await?)?;
        assert_eq!(report["version"], "20.0.0");
        let recorded: Option<String> =
            sqlx::query_scalar("SELECT \"lastMigratedVersion\" FROM public.\"GlobalConfig\"")
                .fetch_one(&pool)
                .await?;
        assert_eq!(recorded.as_deref(), Some("20.0.0"));
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_database_of_something_else_is_left_alone() -> Result<(), Box<dyn std::error::Error>>
    {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(false).await?);
        let pool = pg.connect().await?;
        sqlx::query("CREATE TABLE public.orders (id bigint)")
            .execute(&pool)
            .await?;
        pool.close().await;
        let env = test_env(&pg, &ch, &[])?;
        for dry_run in [true, false] {
            let options = MigrateOptions {
                dry_run,
                allow_major_skip: false,
            };
            assert!(run_migrate(&env, options)
                .await
                .is_err_and(|e| e.contains("not a OneUptime database")));
        }
        Ok(())
    }

    #[tokio::test]
    async fn datastore_problems_stop_the_run_with_their_reason(
    ) -> Result<(), Box<dyn std::error::Error>> {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);
        let wet = MigrateOptions {
            dry_run: false,
            allow_major_skip: false,
        };
        let dry = MigrateOptions {
            dry_run: true,
            ..wet
        };

        // A ClickHouse that does not answer.
        let no_clickhouse = test_env(&pg, &ch, &[("CLICKHOUSE_PORT", "1")])?;
        assert!(run_migrate(&no_clickhouse, dry)
            .await
            .is_err_and(|e| e.starts_with("ClickHouse at http://")));
        // Settings no ClickHouse name can hold.
        let bad_name = test_env(&pg, &ch, &[("CLICKHOUSE_DATABASE", "a;b")])?;
        assert!(run_migrate(&bad_name, dry)
            .await
            .is_err_and(|e| e.contains("a;b")));

        // The job queue's tables cannot be made: something else has the name.
        let pool = pg.connect().await?;
        sqlx::query("CREATE VIEW public.ou_jobs AS SELECT 1 AS id")
            .execute(&pool)
            .await?;
        let env = test_env(&pg, &ch, &[])?;
        assert!(run_migrate(&env, wet)
            .await
            .is_err_and(|e| e.starts_with("creating the job queue's tables failed")));
        sqlx::query("DROP VIEW public.ou_jobs")
            .execute(&pool)
            .await?;
        pool.close().await;

        // A ClickHouse without the cluster, once PostgreSQL is done.
        let no_cluster = test_env(&pg, &ch, &[("CLICKHOUSE_CLUSTER_NAME", "no_such_cluster")])?;
        assert!(run_migrate(&no_cluster, wet)
            .await
            .is_err_and(|e| e.contains("no cluster named 'no_such_cluster'")));
        Ok(())
    }

    #[tokio::test]
    async fn the_migrated_version_is_read_and_written_with_care(
    ) -> Result<(), Box<dyn std::error::Error>> {
        ou_testkit::trace_everything();
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        // No GlobalConfig yet: none, quietly.
        assert_eq!(read_migrated_version(&pool).await, None);
        // A GlobalConfig without the column: none, quietly.
        sqlx::query("CREATE TABLE public.\"GlobalConfig\" (_id uuid)")
            .execute(&pool)
            .await?;
        assert_eq!(read_migrated_version(&pool).await, None);
        // Writing to it fails, and is only logged.
        record_migrated_version(&pool, "18.8.0", None).await;
        // An older version is never written over a newer one.
        sqlx::query(
            "ALTER TABLE public.\"GlobalConfig\" ADD COLUMN \"lastMigratedVersion\" varchar",
        )
        .execute(&pool)
        .await?;
        sqlx::query("INSERT INTO public.\"GlobalConfig\" VALUES ('00000000-0000-0000-0000-000000000000', '18.8.0')")
            .execute(&pool)
            .await?;
        record_migrated_version(&pool, "18.7.0", Some("18.8.0")).await;
        assert_eq!(
            read_migrated_version(&pool).await.as_deref(),
            Some("18.8.0")
        );
        // Another failure: logged, and none.
        pool.close().await;
        assert_eq!(read_migrated_version(&pool).await, None);
        Ok(())
    }
}
