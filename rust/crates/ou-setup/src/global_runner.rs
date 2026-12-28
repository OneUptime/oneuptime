//! The startup migration `SeedBundledGlobalRunner`
//! (`Workers/StartupMigrations/SeedBundledGlobalRunner.ts`): the global
//! Runner that runs with the server, kept with the key `GLOBAL_RUNNER_KEY`
//! says at every start, and removed when the server runs none.

use crate::{decrypt_stored, encrypt_column, error_text};
use ou_config::setup::{is_shipped_secret_value, EncryptionSettings, GlobalRunnerSettings};
use ou_db_pg::Slug;
use serde::Serialize;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The bundled global Runner's id (`BUNDLED_GLOBAL_RUNNER_ID`).
pub const BUNDLED_GLOBAL_RUNNER_ID: Uuid = Uuid::from_u128(2);

/// Its name (`BUNDLED_GLOBAL_RUNNER_NAME`).
pub const BUNDLED_GLOBAL_RUNNER_NAME: &str = "Global Runner";

/// Its description (`BUNDLED_GLOBAL_RUNNER_DESCRIPTION`).
pub const BUNDLED_GLOBAL_RUNNER_DESCRIPTION: &str = "Runs with this server.";

/// `SHIPPED_KEY_MESSAGE`.
pub const SHIPPED_KEY_MESSAGE: &str = "GLOBAL_RUNNER_KEY is a value the OneUptime repository ships, which is public, so the bundled global Runner is off. Set GLOBAL_RUNNER_KEY to a long random value on the OneUptime server and on the global Runner: with Docker Compose, npm start and npm run update put one in config.env; the Helm chart generates one unless globalRunner.key is set.";

/// `NOT_GLOBAL_MESSAGE`.
pub const NOT_GLOBAL_MESSAGE: &str = "A Runner that is not a global Runner holds the bundled global Runner's id (00000000-0000-0000-0000-000000000002), so the bundled global Runner was not set up. Delete that Runner, then restart OneUptime.";

/// The longest key, before it is encrypted (`ColumnLength.ShortText`).
const MAX_KEY_LENGTH: usize = 100;

/// The longest slug (`ColumnLength.Slug`).
const MAX_SLUG_LENGTH: usize = 100;

/// What the seed does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GlobalRunnerAction {
    /// The server runs none, and none is set up.
    Off,
    /// The server runs none: the bundled one is removed.
    Remove,
    /// Another Runner holds its id: nothing is changed.
    NotGlobal,
    /// It is set up with the configured key.
    Unchanged,
    /// Its key is changed to the configured one.
    Update,
    /// It is set up.
    Create,
}

/// Whether `text` is a number that is zero to JavaScript's `Number`
/// (`Number(replicas) === 0`): `0`, `00`, `0.0`, `-0`, `0e5`, `0x0` and the like.
pub fn is_javascript_zero(text: &str) -> bool {
    for prefix in ["0x", "0b", "0o"] {
        if let Some(digits) = text.strip_prefix(prefix) {
            let radix = match prefix {
                "0x" => 16,
                "0b" => 2,
                _ => 8,
            };
            return !digits.is_empty()
                && digits.chars().all(|digit| digit.is_digit(radix))
                && digits.chars().all(|digit| digit == '0');
        }
    }
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match unsigned.split_once('e') {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    let exponent_ok = exponent.is_none_or(|exponent| {
        let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    });
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits_ok = !(whole.is_empty() && fraction.is_empty())
        && whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit());
    exponent_ok && digits_ok && whole.bytes().chain(fraction.bytes()).all(|b| b == b'0')
}

/// `runsNoReplica`: `GLOBAL_RUNNER_REPLICAS` is set, and zero.
fn runs_no_replica(replicas: &str) -> bool {
    !replicas.is_empty() && is_javascript_zero(replicas)
}

/// The bundled Runner as stored. Not `Debug`: it holds the Runner's key.
#[derive(Clone, PartialEq, Eq)]
struct StoredRunner {
    key: String,
    is_global_runner: bool,
    has_project: bool,
}

async fn find_bundled(
    pool: &PgPool,
    encryption: &EncryptionSettings,
) -> Result<Option<StoredRunner>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT \"key\", \"isGlobalRunner\", \"projectId\" FROM \"Runner\" WHERE \"_id\" = $1 AND \"deletedAt\" IS NULL",
    )
    .bind(BUNDLED_GLOBAL_RUNNER_ID)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(StoredRunner {
        key: decrypt_stored(
            row.try_get::<Option<String>, _>("key")?.as_deref(),
            encryption,
        ),
        is_global_runner: row.try_get("isGlobalRunner")?,
        has_project: row.try_get::<Option<Uuid>, _>("projectId")?.is_some(),
    }))
}

/// What the seed does, from the configuration and what is stored.
fn decide(settings: &GlobalRunnerSettings, existing: Option<&StoredRunner>) -> GlobalRunnerAction {
    let key = settings.key.as_str();
    let is_shipped_key = !key.is_empty() && is_shipped_secret_value(Some(key));
    if key.is_empty() || is_shipped_key || runs_no_replica(&settings.replicas) {
        return match existing {
            Some(existing) if existing.is_global_runner => GlobalRunnerAction::Remove,
            _ => GlobalRunnerAction::Off,
        };
    }
    match existing {
        Some(existing) if !existing.is_global_runner || existing.has_project => {
            GlobalRunnerAction::NotGlobal
        }
        Some(existing) if existing.key == key => GlobalRunnerAction::Unchanged,
        Some(_) => GlobalRunnerAction::Update,
        None => GlobalRunnerAction::Create,
    }
}

/// What the seed would do, changing nothing: in the database of `pool`,
/// or in a new one (none), which holds no Runner yet.
pub async fn plan_bundled_global_runner(
    pool: Option<&PgPool>,
    settings: &GlobalRunnerSettings,
    encryption: &EncryptionSettings,
) -> Result<GlobalRunnerAction, String> {
    let existing = match pool {
        Some(pool) => find_bundled(pool, encryption).await.map_err(error_text)?,
        None => None,
    };
    Ok(decide(settings, existing.as_ref()))
}

/// Sets up the bundled global Runner as the configuration says
/// (`SeedBundledGlobalRunner.migrate`).
pub async fn seed_bundled_global_runner(
    pool: &PgPool,
    settings: &GlobalRunnerSettings,
    encryption: &EncryptionSettings,
) -> Result<GlobalRunnerAction, String> {
    if !settings.key.is_empty() && is_shipped_secret_value(Some(&settings.key)) {
        tracing::warn!("{SHIPPED_KEY_MESSAGE}");
    }
    let existing = find_bundled(pool, encryption).await.map_err(error_text)?;
    let action = decide(settings, existing.as_ref());
    match action {
        GlobalRunnerAction::Off | GlobalRunnerAction::Unchanged => {}
        GlobalRunnerAction::NotGlobal => tracing::error!("{NOT_GLOBAL_MESSAGE}"),
        GlobalRunnerAction::Remove => {
            sqlx::query("DELETE FROM \"Runner\" WHERE \"_id\" = $1")
                .bind(BUNDLED_GLOBAL_RUNNER_ID)
                .execute(pool)
                .await
                .map_err(error_text)?;
            tracing::info!("The bundled global Runner is off (GLOBAL_RUNNER_KEY is not set, or GLOBAL_RUNNER_REPLICAS is 0): removed it. Global Runners a master admin added keep running.");
        }
        GlobalRunnerAction::Update => {
            let key = encrypt_column("key", &settings.key, MAX_KEY_LENGTH, &encryption.secret)?;
            sqlx::query(
                "UPDATE \"Runner\" SET \"key\" = $2, \"version\" = \"version\" + 1, \"updatedAt\" = now() WHERE \"_id\" = $1",
            )
            .bind(BUNDLED_GLOBAL_RUNNER_ID)
            .bind(key)
            .execute(pool)
            .await
            .map_err(error_text)?;
            tracing::info!("The bundled global Runner's key changed with GLOBAL_RUNNER_KEY, and it connects with the new key from now on.");
        }
        GlobalRunnerAction::Create => {
            let key = encrypt_column("key", &settings.key, MAX_KEY_LENGTH, &encryption.secret)?;
            sqlx::query(
                "INSERT INTO \"Runner\" \
                   (\"_id\", \"name\", \"description\", \"slug\", \"key\", \"agentVersion\", \"connectionStatus\", \
                    \"canRunRunbooks\", \"canRunAiCommands\", \"isGlobalRunner\", \"version\", \"createdByActorType\", \"createdAt\", \"updatedAt\") \
                 VALUES ($1, $2, $3, $4, $5, '1.0.0', 'disconnected', true, false, true, 1, 'System', now(), now())",
            )
            .bind(BUNDLED_GLOBAL_RUNNER_ID)
            .bind(BUNDLED_GLOBAL_RUNNER_NAME)
            .bind(BUNDLED_GLOBAL_RUNNER_DESCRIPTION)
            .bind(Slug::get_slug(BUNDLED_GLOBAL_RUNNER_NAME, Some(MAX_SLUG_LENGTH)))
            .bind(key)
            .execute(pool)
            .await
            .map_err(error_text)?;
            tracing::info!("Set up the bundled global Runner \"{BUNDLED_GLOBAL_RUNNER_NAME}\": it runs JavaScript steps for every project that uses global Runners.");
        }
    }
    Ok(action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{encryption, migrated, TestResult};

    fn runner(key: &str) -> GlobalRunnerSettings {
        GlobalRunnerSettings {
            key: key.into(),
            replicas: "1".into(),
        }
    }

    #[tokio::test]
    async fn a_runner_the_seed_did_not_make_is_left_alone() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let key = encryption("key-one", None);
        // The key the repository ships: off, and said.
        assert_eq!(
            seed_bundled_global_runner(&pool, &runner("please-change-this"), &key).await?,
            GlobalRunnerAction::Off
        );
        assert_eq!(
            seed_bundled_global_runner(&pool, &runner("runner-value"), &key).await?,
            GlobalRunnerAction::Create
        );
        sqlx::query("UPDATE \"Runner\" SET \"isGlobalRunner\" = false")
            .execute(&pool)
            .await?;
        assert_eq!(
            seed_bundled_global_runner(&pool, &runner("runner-value"), &key).await?,
            GlobalRunnerAction::NotGlobal
        );
        // Turned off, it is not removed either.
        assert_eq!(
            seed_bundled_global_runner(&pool, &runner(""), &key).await?,
            GlobalRunnerAction::Off
        );
        // A key too long to store.
        sqlx::query("DELETE FROM \"Runner\"").execute(&pool).await?;
        assert_eq!(
            seed_bundled_global_runner(&pool, &runner(&"k".repeat(101)), &key).await,
            Err(
                "The value of key can be at most 100 characters long. Shorten it and try again."
                    .to_string()
            )
        );
        pool.close().await;
        assert!(
            seed_bundled_global_runner(&pool, &runner("runner-value"), &key)
                .await
                .is_err()
        );
        assert!(
            plan_bundled_global_runner(Some(&pool), &runner("runner-value"), &key)
                .await
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn zero_is_read_as_javascript_reads_it() {
        for zero in [
            "0", "00", "0.0", ".0", "0.", "-0", "+0", "0e5", "0e-5", "0x0", "0x00", "0b0", "0o0",
        ] {
            assert!(is_javascript_zero(zero), "{zero}");
        }
        for not_zero in [
            "", "1", "0.1", "-0x0", "0x", "0x1", "0xg", "0b2", "0o8", "e5", "0e", "0e+", "abc",
            ".", "1e0",
        ] {
            assert!(!is_javascript_zero(not_zero), "{not_zero}");
        }
        assert!(!runs_no_replica(""));
        assert!(runs_no_replica("0"));
    }

    fn settings(key: &str, replicas: &str) -> GlobalRunnerSettings {
        GlobalRunnerSettings {
            key: key.into(),
            replicas: replicas.into(),
        }
    }

    fn stored(key: &str, is_global_runner: bool, has_project: bool) -> StoredRunner {
        StoredRunner {
            key: key.into(),
            is_global_runner,
            has_project,
        }
    }

    #[test]
    fn the_seed_does_what_the_configuration_asks() {
        let global = stored("fixture-global-runner-value", true, false);
        assert_eq!(decide(&settings("", "1"), None), GlobalRunnerAction::Off);
        assert_eq!(
            decide(&settings("", "1"), Some(&global)),
            GlobalRunnerAction::Remove
        );
        assert_eq!(
            decide(
                &settings("please-change-this-to-random-value", ""),
                Some(&global)
            ),
            GlobalRunnerAction::Remove
        );
        assert_eq!(
            decide(
                &settings("fixture-global-runner-value", "0"),
                Some(&stored("k", false, false))
            ),
            GlobalRunnerAction::Off
        );
        assert_eq!(
            decide(
                &settings("fixture-global-runner-value", "1"),
                Some(&stored("k", false, false))
            ),
            GlobalRunnerAction::NotGlobal
        );
        assert_eq!(
            decide(
                &settings("fixture-global-runner-value", "1"),
                Some(&stored("k", true, true))
            ),
            GlobalRunnerAction::NotGlobal
        );
        assert_eq!(
            decide(&settings("fixture-global-runner-value", "1"), Some(&global)),
            GlobalRunnerAction::Unchanged
        );
        assert_eq!(
            decide(
                &settings("fixture-global-runner-value-2", "1"),
                Some(&global)
            ),
            GlobalRunnerAction::Update
        );
        assert_eq!(
            decide(&settings("fixture-global-runner-value", ""), None),
            GlobalRunnerAction::Create
        );
    }
}
