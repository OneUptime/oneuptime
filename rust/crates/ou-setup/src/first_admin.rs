//! The startup migration `CreateFirstAdminFromConfiguration`
//! (`Server/Utils/FirstAdmin/FirstAdminFromConfiguration.ts`): on a
//! self-hosted server with no accounts, the admin account
//! `ONEUPTIME_FIRST_ADMIN_EMAIL` and `ONEUPTIME_FIRST_ADMIN_PASSWORD` name,
//! made as `UserService.createFirstAdmin` makes it: a master admin, its
//! email verified, its password hashed as `PasswordHash.hash` hashes it,
//! elected under the lock the Node release's sign-ups take.

use crate::db_error;
use crate::password_rule::password_validation_error;
use ou_cache::{DistributedLock, LockLease};
use ou_config::setup::FirstAdminSettings;
use ou_db_pg::Slug;
use serde::Serialize;
use sqlx::PgPool;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The Valkey key of the first-Master-Admin election, as `Semaphore.lock`
/// names it (`mutex:` + namespace + `-` + key).
pub const ELECTION_LOCK_KEY: &str = "mutex:UserService.firstMasterAdminElection-instance";

/// How long the election may hold the lock (`FIRST_MASTER_ADMIN_ELECTION_LOCK_TIMEOUT_MS`).
pub const ELECTION_LOCK_TTL: Duration = Duration::from_secs(10);

/// How long it waits for the lock (`FIRST_MASTER_ADMIN_ELECTION_ACQUIRE_TIMEOUT_MS`).
pub const ELECTION_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

/// How often it tries the lock while another holds it.
const ELECTION_RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// The longest slug (`ColumnLength.Slug`).
const MAX_SLUG_LENGTH: usize = 100;

/// What the migration did (`FirstAdminOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FirstAdminOutcome {
    /// OneUptime's cloud (`BILLING_ENABLED`): nobody is made an admin from
    /// the configuration.
    NotSelfHosted,
    /// The server has an account or a project already.
    HasAccount,
    /// The admin account was created (or, in a dry run, would be).
    Created,
    /// No admin account is configured.
    NotConfigured,
    /// One is configured, and could not be created.
    NotCreated,
}

/// What the configuration says (`readConfiguration`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirstAdminConfiguration {
    /// Nothing.
    NotSet,
    /// What cannot be used, in the Node release's words.
    Problem(String),
    /// The account to make.
    Account,
}

/// Reads the configuration as `FirstAdminFromConfiguration.readConfiguration` does.
pub fn read_configuration(settings: &FirstAdminSettings) -> FirstAdminConfiguration {
    let email = settings.email.as_str();
    let password = settings.password.as_str();
    if email.is_empty() && password.is_empty() {
        return FirstAdminConfiguration::NotSet;
    }
    if email.is_empty() {
        return FirstAdminConfiguration::Problem("ONEUPTIME_FIRST_ADMIN_PASSWORD is set, but ONEUPTIME_FIRST_ADMIN_EMAIL is not, so OneUptime did not create the admin account. Set ONEUPTIME_FIRST_ADMIN_EMAIL to the admin's email address too, and restart OneUptime.".to_string());
    }
    // `is_valid_email` trims what Rust calls white space; no address holds any.
    if email.trim() != email || !ou_auth::oidc::is_valid_email(email) {
        return FirstAdminConfiguration::Problem("ONEUPTIME_FIRST_ADMIN_EMAIL is not an email address, so OneUptime did not create the admin account. Set it to the admin's email address, and restart OneUptime.".to_string());
    }
    if password.is_empty() {
        return FirstAdminConfiguration::Problem("ONEUPTIME_FIRST_ADMIN_EMAIL is set, but ONEUPTIME_FIRST_ADMIN_PASSWORD is not, so OneUptime did not create the admin account. Set ONEUPTIME_FIRST_ADMIN_PASSWORD to the admin's password too, and restart OneUptime.".to_string());
    }
    if let Some(problem) = password_validation_error(password) {
        return FirstAdminConfiguration::Problem(format!("ONEUPTIME_FIRST_ADMIN_PASSWORD does not meet OneUptime's password rule, so OneUptime did not create the admin account: {problem} Change it, and restart OneUptime."));
    }
    FirstAdminConfiguration::Account
}

/// What the migration reads besides the configuration.
#[derive(Clone, Copy)]
pub struct FirstAdminStep<'a> {
    /// `ONEUPTIME_FIRST_ADMIN_*` and what goes with them.
    pub settings: &'a FirstAdminSettings,
    /// ENCRYPTION_SECRET, which peppers the password hash.
    pub secret: &'a str,
    /// Where people sign in.
    pub accounts_url: &'a str,
    /// The lock other processes' sign-ups take, when the server has one
    /// (Valkey); without one, nothing else creates accounts meanwhile.
    pub election: Option<&'a dyn DistributedLock>,
}

impl std::fmt::Debug for FirstAdminStep<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FirstAdminStep")
            .field("settings", self.settings)
            .field("accounts_url", &self.accounts_url)
            .field("election", &self.election.is_some())
            .finish_non_exhaustive()
    }
}

/// How many rows `table` holds, soft-deleted ones aside (`countBy`).
async fn count(pool: &PgPool, table: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT count(*) FROM \"{table}\" WHERE \"deletedAt\" IS NULL"
    ))
    .fetch_one(pool)
    .await
}

/// Whether the server has no account and no project (`isAwaitingFirstAccount`).
async fn is_awaiting_first_account(pool: &PgPool) -> Result<bool, sqlx::Error> {
    Ok(count(pool, "User").await? == 0 && count(pool, "Project").await? == 0)
}

/// Says how the first account is made, as `logSetupLink` does, without
/// the link: it holds the server's setup token, which no log of this
/// release writes.
fn log_setup_link(settings: &FirstAdminSettings) {
    if settings.setup_token_known {
        tracing::info!("This OneUptime server has no accounts yet, and only a link that holds its setup token can create the first one, which becomes its admin. That link holds a secret, so this log leaves it out: set ONEUPTIME_FIRST_ADMIN_EMAIL and ONEUPTIME_FIRST_ADMIN_PASSWORD and run the migrations again, or open the setup link the OneUptime app writes to its log.");
    } else {
        tracing::debug!("This process does not know the server's setup token (ONEUPTIME_SETUP_TOKEN is not set), so the app writes the setup link to its log instead.");
    }
}

/// What the migration would do, changing nothing.
pub async fn plan_first_admin(
    pool: &PgPool,
    settings: &FirstAdminSettings,
) -> Result<FirstAdminOutcome, String> {
    if settings.billing_enabled {
        return Ok(FirstAdminOutcome::NotSelfHosted);
    }
    if !is_awaiting_first_account(pool).await.map_err(db_error)? {
        return Ok(FirstAdminOutcome::HasAccount);
    }
    Ok(match read_configuration(settings) {
        FirstAdminConfiguration::NotSet => FirstAdminOutcome::NotConfigured,
        FirstAdminConfiguration::Problem(_) => FirstAdminOutcome::NotCreated,
        FirstAdminConfiguration::Account => FirstAdminOutcome::Created,
    })
}

/// Creates the admin account the configuration names, on a server with
/// none (`FirstAdminFromConfiguration.run`).
pub async fn create_first_admin_from_configuration(
    pool: &PgPool,
    step: &FirstAdminStep<'_>,
) -> Result<FirstAdminOutcome, String> {
    let settings = step.settings;
    if settings.billing_enabled {
        return Ok(FirstAdminOutcome::NotSelfHosted);
    }
    if !is_awaiting_first_account(pool).await.map_err(db_error)? {
        return Ok(FirstAdminOutcome::HasAccount);
    }
    match read_configuration(settings) {
        FirstAdminConfiguration::NotSet => {
            log_setup_link(settings);
            return Ok(FirstAdminOutcome::NotConfigured);
        }
        FirstAdminConfiguration::Problem(problem) => {
            tracing::error!("{problem}");
            log_setup_link(settings);
            return Ok(FirstAdminOutcome::NotCreated);
        }
        FirstAdminConfiguration::Account => {}
    }
    match create_first_admin(pool, step).await {
        Ok(true) => {
            tracing::info!(
                "Created the admin account {} from ONEUPTIME_FIRST_ADMIN_EMAIL. Sign in at {} with the password in ONEUPTIME_FIRST_ADMIN_PASSWORD.",
                settings.email,
                step.accounts_url
            );
            Ok(FirstAdminOutcome::Created)
        }
        Ok(false) => Ok(FirstAdminOutcome::HasAccount),
        Err(err) => {
            tracing::error!(
                "OneUptime could not create the admin account {} from ONEUPTIME_FIRST_ADMIN_EMAIL. It tries again at its next start.",
                settings.email
            );
            tracing::error!("{err}");
            log_setup_link(settings);
            Ok(FirstAdminOutcome::NotCreated)
        }
    }
}

/// Takes the election lock, as `Semaphore.lock` takes it: tried until it
/// is free or the wait runs out. None when the server has no lock to take.
async fn take_election_lock(
    election: Option<&dyn DistributedLock>,
) -> Result<Option<LockLease>, String> {
    let Some(lock) = election else {
        return Ok(None);
    };
    let started = Instant::now();
    loop {
        match lock.acquire(ELECTION_LOCK_KEY, ELECTION_LOCK_TTL).await {
            Ok(Some(lease)) => return Ok(Some(lease)),
            Ok(None) if started.elapsed() < ELECTION_ACQUIRE_TIMEOUT => {
                tokio::time::sleep(ELECTION_RETRY_INTERVAL).await;
            }
            Ok(None) => {
                return Err(format!(
                    "Timeout acquiring the lock {ELECTION_LOCK_KEY} after {} ms.",
                    ELECTION_ACQUIRE_TIMEOUT.as_millis()
                ))
            }
            Err(err) => return Err(err.to_string()),
        }
    }
}

/// `UserService.createFirstAdmin`: under the election lock, while the
/// server still has no account, the master admin. Whether it was created.
async fn create_first_admin(pool: &PgPool, step: &FirstAdminStep<'_>) -> Result<bool, String> {
    // Hashed before the lock is taken: scrypt takes a while.
    let salt = ou_crypto::generate_password_salt();
    let password = ou_crypto::hash_password(&step.settings.password, &salt, step.secret)
        .map_err(|err| err.to_string())?;
    let lease = match take_election_lock(step.election).await {
        Ok(lease) => lease,
        Err(err) => {
            tracing::error!("Refusing to create an account: could not acquire the first-Master-Admin election lock.");
            tracing::error!("{err}");
            return Err(err);
        }
    };
    let created = elect(pool, step.settings, &password, &salt).await;
    if let (Some(lock), Some(lease)) = (step.election, lease) {
        if let Err(err) = lock.release(&lease).await {
            tracing::error!(
                "Failed to release the first-Master-Admin election lock; it will expire on its own."
            );
            tracing::error!("{err}");
        }
    }
    created
}

/// Creates the master admin while the server has no account
/// (`isInstanceAwaitingFirstUser`).
async fn elect(
    pool: &PgPool,
    settings: &FirstAdminSettings,
    password: &str,
    salt: &str,
) -> Result<bool, String> {
    if count(pool, "User").await.map_err(db_error)? != 0 {
        return Ok(false);
    }
    if count(pool, "Project").await.map_err(db_error)? != 0 {
        tracing::warn!("Refusing to grant Master Admin to a new signup: the User table is empty but this instance already has projects. Grant Master Admin explicitly instead.");
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO \"User\" \
           (\"_id\", \"name\", \"email\", \"slug\", \"password\", \"passwordSalt\", \"isMasterAdmin\", \"isPasswordGenerated\", \
            \"isEmailVerified\", \"version\", \"createdByActorType\", \"createdAt\", \"updatedAt\") \
         VALUES ($1, $2, $3, $4, $5, $6, true, false, true, 1, 'System', now(), now())",
    )
    .bind(Uuid::new_v4())
    .bind(&settings.name)
    .bind(&settings.email)
    .bind(Slug::get_slug(&settings.name, Some(MAX_SLUG_LENGTH)))
    .bind(password)
    .bind(salt)
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(email: &str, password: &str) -> FirstAdminSettings {
        FirstAdminSettings {
            billing_enabled: false,
            email: email.into(),
            password: password.into(),
            name: "Admin".into(),
            setup_token_known: true,
        }
    }

    #[test]
    fn the_configuration_is_read_as_the_node_release_reads_it() {
        let good = "fixture admin pass phrase with words";
        assert_eq!(
            read_configuration(&settings("", "")),
            FirstAdminConfiguration::NotSet
        );
        assert_eq!(
            read_configuration(&settings("admin@fixture.example", good)),
            FirstAdminConfiguration::Account
        );
        let problem = |email: &str, password: &str, starts: &str| matches!(read_configuration(&settings(email, password)), FirstAdminConfiguration::Problem(problem) if problem.starts_with(starts));
        assert!(problem(
            "",
            good,
            "ONEUPTIME_FIRST_ADMIN_PASSWORD is set, but ONEUPTIME_FIRST_ADMIN_EMAIL is not"
        ));
        assert!(problem(
            "admin",
            good,
            "ONEUPTIME_FIRST_ADMIN_EMAIL is not an email address"
        ));
        assert!(problem(
            "\u{85}admin@fixture.example",
            good,
            "ONEUPTIME_FIRST_ADMIN_EMAIL is not an email address"
        ));
        assert!(problem(
            "admin@fixture.example",
            "",
            "ONEUPTIME_FIRST_ADMIN_EMAIL is set, but ONEUPTIME_FIRST_ADMIN_PASSWORD is not"
        ));
        assert_eq!(
            read_configuration(&settings("admin@fixture.example", "short")),
            FirstAdminConfiguration::Problem("ONEUPTIME_FIRST_ADMIN_PASSWORD does not meet OneUptime's password rule, so OneUptime did not create the admin account: Password must be at least 15 characters. Change it, and restart OneUptime.".to_string())
        );
    }
}
