//! The startup migration `CreateFirstAdminFromConfiguration`
//! (`Server/Utils/FirstAdmin/FirstAdminFromConfiguration.ts`): on a
//! self-hosted server with no accounts, the admin account
//! `ONEUPTIME_FIRST_ADMIN_EMAIL` and `ONEUPTIME_FIRST_ADMIN_PASSWORD` name,
//! made as `UserService.createFirstAdmin` makes it: a master admin, its
//! email verified, its password hashed as `PasswordHash.hash` hashes it,
//! elected under the lock the Node release's sign-ups take.

use crate::error_text;
use crate::password_rule::password_validation_error;
use ou_auth::first_admin::FIRST_ACCOUNT_LOCK_SQL;
use ou_cache::{DistributedLock, LockLease};
use ou_config::setup::FirstAdminSettings;
use ou_db_pg::Slug;
use serde::Serialize;
use sqlx::{PgExecutor, PgPool};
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
    /// The lock a Node server's sign-ups take, when the server has one
    /// (Valkey). This server's take [`FIRST_ACCOUNT_LOCK_SQL`], as this does.
    pub election: Option<&'a dyn DistributedLock>,
    /// The server's setup token, when this process knows it (Node's
    /// `FirstAdminSetupToken.isKnown`): every app and worker process does, as
    /// it loads the key the server signs its tokens with; a migrate job only
    /// when ONEUPTIME_SETUP_TOKEN is set or ENCRYPTION_SECRET is the
    /// operator's own. The log has the link that holds it while the server
    /// has no account.
    pub setup_token: Option<&'a str>,
}

impl std::fmt::Debug for FirstAdminStep<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FirstAdminStep")
            .field("settings", self.settings)
            .field("accounts_url", &self.accounts_url)
            .field("election", &self.election.is_some())
            .field("setup_token", &self.setup_token.is_some())
            .finish_non_exhaustive()
    }
}

/// How many rows `table` holds, soft-deleted ones aside (`countBy`).
async fn count(executor: impl PgExecutor<'_>, table: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM \"{table}\" WHERE \"deletedAt\" IS NULL"
    )))
    .fetch_one(executor)
    .await
}

/// Whether the server has no account and no project (`isAwaitingFirstAccount`).
pub async fn is_awaiting_first_account(pool: &PgPool) -> Result<bool, sqlx::Error> {
    Ok(count(pool, "User").await? == 0 && count(pool, "Project").await? == 0)
}

/// The query parameter of the register page that carries the setup token
/// (Node's `SETUP_TOKEN_QUERY_PARAM`).
pub const SETUP_TOKEN_QUERY_PARAM: &str = "setup";

/// The link that creates the first account (`FirstAdminSetupToken.getSetupLink`):
/// the register page at the server's own address, `accounts_url`, with `token`
/// as its `setup` parameter, encoded as `encodeURIComponent` encodes it.
pub fn setup_link(accounts_url: &str, token: &str) -> String {
    let mut encoded = String::with_capacity(token.len());
    for byte in token.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!(
        "{}/register?{SETUP_TOKEN_QUERY_PARAM}={encoded}",
        accounts_url.trim_end_matches('/')
    )
}

/// Writes the setup link to the log, for the person installing the server,
/// who can read it there (`logSetupLink`). Not in a process that does not
/// know the setup token: the app and its workers write it.
fn log_setup_link(step: &FirstAdminStep<'_>) {
    match step.setup_token {
        Some(token) => tracing::info!(
            "Create the admin account at {} - this OneUptime server has no accounts yet, and only a link that holds its setup token can create the first one, which becomes its admin.",
            setup_link(step.accounts_url, token)
        ),
        None => tracing::debug!("This process does not know the server's setup token (ONEUPTIME_SETUP_TOKEN is not set), so the app writes the setup link to its log instead."),
    }
}

/// What the migration would do, changing nothing: in the database of
/// `pool`, or in a new one (none), which holds no account yet.
pub async fn plan_first_admin(
    pool: Option<&PgPool>,
    settings: &FirstAdminSettings,
) -> Result<FirstAdminOutcome, String> {
    if settings.billing_enabled {
        return Ok(FirstAdminOutcome::NotSelfHosted);
    }
    let awaiting = match pool {
        Some(pool) => is_awaiting_first_account(pool).await.map_err(error_text)?,
        None => true,
    };
    if !awaiting {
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
    if !is_awaiting_first_account(pool).await.map_err(error_text)? {
        return Ok(FirstAdminOutcome::HasAccount);
    }
    match read_configuration(settings) {
        FirstAdminConfiguration::NotSet => {
            log_setup_link(step);
            return Ok(FirstAdminOutcome::NotConfigured);
        }
        FirstAdminConfiguration::Problem(problem) => {
            tracing::error!("{problem}");
            log_setup_link(step);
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
            log_setup_link(step);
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
    let hashed = ou_crypto::hash_password(&step.settings.password, &salt, step.secret);
    let password = hashed.map_err(error_text)?;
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
    let mut election = pool.begin().await.map_err(error_text)?;
    sqlx::query(FIRST_ACCOUNT_LOCK_SQL)
        .execute(&mut *election)
        .await
        .map_err(error_text)?;
    let accounts = count(&mut *election, "User").await;
    if accounts.map_err(error_text)? != 0 {
        return Ok(false);
    }
    let projects = count(&mut *election, "Project").await;
    if projects.map_err(error_text)? != 0 {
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
    .execute(&mut *election)
    .await
    .map_err(error_text)?;
    election.commit().await.map_err(error_text)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{migrated, refuse, TestResult};
    use ou_cache::{CacheError, LocalCacheBackend};

    /// What the election lock does in a test.
    enum Election {
        /// Taken, and `then` runs as it is (another process at work).
        Taken { then: &'static [&'static str] },
        /// Always held by another process.
        Held,
        /// The cache cannot be reached.
        Unreachable,
        /// Taken, and it cannot be released.
        Unreleasable,
    }

    /// An election lock that does what the test asks of it.
    struct TestElection {
        election: Election,
        pool: PgPool,
    }

    #[async_trait::async_trait]
    impl DistributedLock for TestElection {
        async fn acquire(
            &self,
            key: &str,
            _ttl: Duration,
        ) -> Result<Option<LockLease>, CacheError> {
            let lease = LockLease {
                key: key.to_string(),
                token: "test".to_string(),
            };
            match &self.election {
                Election::Taken { then } => {
                    for statement in *then {
                        let done = sqlx::query(*statement).execute(&self.pool).await;
                        assert!(done.is_ok(), "{done:?}");
                    }
                    Ok(Some(lease))
                }
                Election::Held => Ok(None),
                Election::Unreachable => Err(CacheError::Backend("unreachable".to_string())),
                Election::Unreleasable => Ok(Some(lease)),
            }
        }

        async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
            match self.election {
                Election::Unreleasable => Err(CacheError::Backend("gone".to_string())),
                _ => Ok(true),
            }
        }
    }

    const PASSWORD: &str = "fixture admin pass phrase with words";

    fn step<'a>(
        settings: &'a FirstAdminSettings,
        election: Option<&'a dyn DistributedLock>,
    ) -> FirstAdminStep<'a> {
        FirstAdminStep {
            settings,
            secret: "key-one",
            accounts_url: "https://oneuptime.fixture.example/accounts",
            election,
            setup_token: None,
        }
    }

    thread_local! {
        /// The lines logged on this thread while a capture runs.
        static CAPTURED: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
    }

    /// Hands every event of this crate, as "LEVEL message", to the capture running on the thread
    /// that logged it; not the database driver's.
    struct CaptureLayer;

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for CaptureLayer {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _: tracing_subscriber::layer::Context<'_, S>,
        ) {
            if !event
                .metadata()
                .target()
                .starts_with(concat!(env!("CARGO_CRATE_NAME"), "::"))
            {
                return;
            }
            let mut message = String::new();
            event.record(
                &mut |_: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                    message.push_str(&format!("{value:?}"));
                },
            );
            let line = format!("{} {message}", event.metadata().level());
            CAPTURED.with_borrow_mut(|captured| captured.as_mut().map(|lines| lines.push(line)));
        }
    }

    /// Runs `work`, and returns what it logged on this thread. The capturing subscriber is the
    /// global one, set once, so no callsite is cached as unwanted by another test's thread.
    async fn capture_logs<F: std::future::Future>(work: F) -> (F::Output, Vec<String>) {
        use tracing_subscriber::layer::SubscriberExt;
        static INSTALLED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        INSTALLED.get_or_init(|| {
            let subscriber = tracing_subscriber::registry().with(CaptureLayer);
            let _ = tracing::subscriber::set_global_default(subscriber);
        });
        tracing::callsite::rebuild_interest_cache();
        CAPTURED.set(Some(Vec::new()));
        let output = work.await;
        (output, CAPTURED.take().unwrap_or_default())
    }

    #[test]
    fn the_setup_link_is_the_register_page_with_the_token_encoded_as_node_encodes_it() {
        assert_eq!(
            setup_link(
                "https://status.example.com/accounts",
                "0123456789abcdef0123456789abcdef"
            ),
            "https://status.example.com/accounts/register?setup=0123456789abcdef0123456789abcdef"
        );
        // encodeURIComponent's: what it leaves as it is, and the rest as UTF-8 bytes.
        assert_eq!(
            setup_link("http://localhost/accounts/", "a b/c+d=e&f?-_.!~*'()é"),
            "http://localhost/accounts/register?setup=a%20b%2Fc%2Bd%3De%26f%3F-_.!~*'()%C3%A9"
        );
    }

    #[tokio::test]
    async fn a_server_without_accounts_logs_the_link_that_creates_its_admin() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let nothing_set = settings("", "");
        let known = FirstAdminStep {
            setup_token: Some("0123456789abcdef0123456789abcdef"),
            ..step(&nothing_set, None)
        };
        let link_line = "INFO Create the admin account at https://oneuptime.fixture.example/accounts/register?setup=0123456789abcdef0123456789abcdef - this OneUptime server has no accounts yet, and only a link that holds its setup token can create the first one, which becomes its admin.";

        // Nothing configured: the person installing the server opens the link.
        let (outcome, lines) =
            capture_logs(create_first_admin_from_configuration(&pool, &known)).await;
        assert_eq!(outcome?, FirstAdminOutcome::NotConfigured);
        assert_eq!(lines, vec![link_line.to_string()]);
        assert!(!format!("{known:?}").contains("0123456789abcdef"));

        // A configuration that cannot be used: said, and the link too.
        let unusable = settings("not an address", PASSWORD);
        let (outcome, lines) = capture_logs(create_first_admin_from_configuration(
            &pool,
            &FirstAdminStep {
                settings: &unusable,
                ..known
            },
        ))
        .await;
        assert_eq!(outcome?, FirstAdminOutcome::NotCreated);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with("ERROR ONEUPTIME_FIRST_ADMIN_EMAIL is not an email address"));
        assert_eq!(lines[1], link_line);

        // A process that does not know the token writes no link: the app writes it.
        let (outcome, lines) = capture_logs(create_first_admin_from_configuration(
            &pool,
            &step(&nothing_set, None),
        ))
        .await;
        assert_eq!(outcome?, FirstAdminOutcome::NotConfigured);
        assert_eq!(lines, vec!["DEBUG This process does not know the server's setup token (ONEUPTIME_SETUP_TOKEN is not set), so the app writes the setup link to its log instead.".to_string()]);

        // Once the server has an account, the link opens nothing, and is not written.
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "slug", "version") VALUES ($1, 'someone@fixture.example', 'someone', 1)"#,
        )
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await?;
        let (outcome, lines) =
            capture_logs(create_first_admin_from_configuration(&pool, &known)).await;
        assert_eq!(outcome?, FirstAdminOutcome::HasAccount);
        assert!(lines.is_empty(), "{lines:?}");
        pool.close().await;
        Ok(())
    }

    async fn users(pool: &PgPool) -> Result<i64, sqlx::Error> {
        count(pool, "User").await
    }

    #[tokio::test]
    async fn the_admin_is_created_once_and_only_on_a_server_without_accounts() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let configured = settings("admin@fixture.example", PASSWORD);
        let local = LocalCacheBackend::new(16);
        let created =
            create_first_admin_from_configuration(&pool, &step(&configured, Some(&local))).await?;
        assert_eq!(created, FirstAdminOutcome::Created);
        let row: (String, String, bool, bool) = sqlx::query_as(
            "SELECT \"password\", \"passwordSalt\", \"isMasterAdmin\", \"isEmailVerified\" FROM \"User\"",
        )
        .fetch_one(&pool)
        .await?;
        assert!(row.0.starts_with("scrypt$N=16384,r=8,p=1$"));
        assert!(ou_crypto::verify_password(
            PASSWORD,
            &row.0,
            Some(&row.1),
            "key-one"
        )?);
        assert!(row.2 && row.3);
        // The lock is free again.
        assert!(local
            .acquire(ELECTION_LOCK_KEY, ELECTION_LOCK_TTL)
            .await?
            .is_some());

        let again = create_first_admin_from_configuration(&pool, &step(&configured, None)).await?;
        assert_eq!(again, FirstAdminOutcome::HasAccount);
        assert_eq!(
            plan_first_admin(Some(&pool), &configured).await?,
            FirstAdminOutcome::HasAccount
        );
        assert_eq!(users(&pool).await?, 1);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn nothing_is_created_from_a_configuration_that_cannot_be_used() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let cloud = FirstAdminSettings {
            billing_enabled: true,
            ..settings("admin@fixture.example", PASSWORD)
        };
        assert_eq!(
            create_first_admin_from_configuration(&pool, &step(&cloud, None)).await?,
            FirstAdminOutcome::NotSelfHosted
        );
        assert_eq!(
            plan_first_admin(None, &cloud).await?,
            FirstAdminOutcome::NotSelfHosted
        );
        let unset = settings("", "");
        assert_eq!(
            create_first_admin_from_configuration(&pool, &step(&unset, None)).await?,
            FirstAdminOutcome::NotConfigured
        );
        assert_eq!(
            plan_first_admin(None, &unset).await?,
            FirstAdminOutcome::NotConfigured
        );
        let refused = settings("admin", PASSWORD);
        assert_eq!(
            create_first_admin_from_configuration(&pool, &step(&refused, None)).await?,
            FirstAdminOutcome::NotCreated
        );
        assert_eq!(
            plan_first_admin(Some(&pool), &refused).await?,
            FirstAdminOutcome::NotCreated
        );
        assert_eq!(users(&pool).await?, 0);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn the_election_decides_who_is_first() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let configured = settings("admin@fixture.example", PASSWORD);
        let election = |election: Election| TestElection {
            election,
            pool: pool.clone(),
        };

        // The cache cannot be reached, or another process keeps the lock:
        // nobody is made an admin.
        let unreachable = election(Election::Unreachable);
        assert_eq!(
            create_first_admin_from_configuration(&pool, &step(&configured, Some(&unreachable)))
                .await?,
            FirstAdminOutcome::NotCreated
        );
        let held = election(Election::Held);
        assert_eq!(
            create_first_admin_from_configuration(&pool, &step(&configured, Some(&held))).await?,
            FirstAdminOutcome::NotCreated
        );
        assert_eq!(users(&pool).await?, 0);

        // Another process made a project meanwhile: nobody is made an admin.
        let project = election(Election::Taken {
            then: &["INSERT INTO \"Project\" (\"_id\", \"name\", \"slug\", \"version\") VALUES (uuid_generate_v4(), 'P', 'p', 1)"],
        });
        assert_eq!(
            create_first_admin_from_configuration(&pool, &step(&configured, Some(&project)))
                .await?,
            FirstAdminOutcome::HasAccount
        );
        assert_eq!(users(&pool).await?, 0);
        sqlx::query("DELETE FROM \"Project\"")
            .execute(&pool)
            .await?;

        // Another process signed up first.
        let signed_up = election(Election::Taken {
            then: &["INSERT INTO \"User\" (\"_id\", \"email\", \"slug\", \"version\") VALUES (uuid_generate_v4(), 'first@fixture.example', 'first', 1)"],
        });
        assert_eq!(
            create_first_admin_from_configuration(&pool, &step(&configured, Some(&signed_up)))
                .await?,
            FirstAdminOutcome::HasAccount
        );
        sqlx::query("DELETE FROM \"User\"").execute(&pool).await?;

        // A lock that cannot be released expires on its own.
        let unreleasable = election(Election::Unreleasable);
        assert_eq!(
            create_first_admin_from_configuration(&pool, &step(&configured, Some(&unreleasable)))
                .await?,
            FirstAdminOutcome::Created
        );
        assert_eq!(users(&pool).await?, 1);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn an_account_that_cannot_be_written_is_tried_again_at_the_next_start() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let configured = settings("admin@fixture.example", PASSWORD);
        let free = TestElection {
            election: Election::Taken { then: &[] },
            pool: pool.clone(),
        };
        refuse(&pool, "User", "INSERT").await?;
        assert_eq!(
            create_first_admin_from_configuration(&pool, &step(&configured, Some(&free))).await?,
            FirstAdminOutcome::NotCreated
        );
        assert!(format!("{:?}", step(&configured, Some(&free))).contains("election: true"));
        // A database that cannot be asked.
        pool.close().await;
        assert!(
            create_first_admin_from_configuration(&pool, &step(&configured, None))
                .await
                .is_err()
        );
        assert!(plan_first_admin(Some(&pool), &configured).await.is_err());
        assert!(elect(&pool, &configured, "hash", "salt").await.is_err());
        Ok(())
    }

    fn settings(email: &str, password: &str) -> FirstAdminSettings {
        FirstAdminSettings {
            billing_enabled: false,
            email: email.into(),
            password: password.into(),
            name: "Admin".into(),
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
