//! Databases for tests, this crate's and those of the crates above it
//! (enable the `testing` feature in `[dev-dependencies]`), and a project's
//! workspaces that only keep what they are asked to post ([`RecordedChannels`]).
//!
//! `fresh_database` hands each test a database of its own holding the
//! baseline, as `oneuptime migrate` leaves a new installation's. Applying the
//! baseline takes a while, so it is applied once per server and baseline, to
//! a template database (`ou_tpl_<fingerprint>`, kept for the next run), and
//! each test gets a copy of that. Without `OU_TEST_PG_URL` the helpers return
//! `None` and the test skips, unless `OU_TEST_REQUIRE_SERVICES=1`.

use crate::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceAccount, WorkspaceChannelNameSource,
    WorkspaceChannelsCreated, WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany,
    WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
    WorkspaceType,
};
use crate::{run_schema_migrations_with, Baseline, MigrationOptions, PgError};
use async_trait::async_trait;
use ou_testkit::{
    execute_admin, quote_pg_ident, service_url, unique_name, TestPgDatabase, TestkitError,
    PG_URL_VAR,
};
use parking_lot::Mutex;
use sqlx::{Connection, PgConnection, PgPool};

/// Why a fixture could not be set up.
#[derive(Debug, thiserror::Error)]
pub enum TestingError {
    /// The test server could not be found or used.
    #[error("test server: {0}")]
    Testkit(#[from] TestkitError),
    /// The baseline could not be applied.
    #[error("baseline: {0}")]
    Pg(#[from] PgError),
    /// Postgres refused a statement.
    #[error("postgres: {0}")]
    Sqlx(#[from] sqlx::Error),
    /// `OU_TEST_PG_URL` is not a URL.
    #[error("OU_TEST_PG_URL: {0}")]
    Url(#[from] url::ParseError),
}

/// A project's workspaces that post nowhere: what a test's records asked to have posted, and
/// the accounts its people connected.
#[derive(Debug, Default)]
pub struct RecordedChannels {
    /// The workspaces the project is connected to.
    connected: Vec<WorkspaceType>,
    /// Each account somebody connected: their user id, the workspace, the account.
    accounts: Vec<(String, WorkspaceType, WorkspaceAccount)>,
    posted: Mutex<Vec<WorkspaceMessage>>,
}

impl RecordedChannels {
    /// A project connected to `connected`, whose people connected `accounts`.
    pub fn connected_to(
        connected: Vec<WorkspaceType>,
        accounts: Vec<(String, WorkspaceType, WorkspaceAccount)>,
    ) -> Self {
        Self {
            connected,
            accounts,
            posted: Mutex::default(),
        }
    }

    /// What was posted so far, in order.
    pub fn posted(&self) -> Vec<WorkspaceMessage> {
        self.posted.lock().clone()
    }

    /// What was posted since the last look, in order.
    pub fn take(&self) -> Vec<WorkspaceMessage> {
        std::mem::take(&mut *self.posted.lock())
    }
}

#[async_trait]
impl WorkspaceMessaging for RecordedChannels {
    async fn connected_workspaces(&self, _project_id: &str) -> Vec<WorkspaceType> {
        self.connected.clone()
    }

    async fn account_in_workspace(
        &self,
        _project_id: &str,
        user_id: &str,
        workspace_type: WorkspaceType,
    ) -> Option<WorkspaceAccount> {
        self.accounts
            .iter()
            .find(|(user, workspace, _)| user == user_id && *workspace == workspace_type)
            .map(|(_, _, account)| account.clone())
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.posted.lock().push(message.clone());
        Vec::new()
    }

    async fn post_messages_together(&self, messages: &WorkspaceMessagesOfMany) {
        self.posted
            .lock()
            .extend(messages.messages.iter().map(|one| one.message.clone()));
    }

    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}

    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}

    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}

    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}

    fn refresh_on_call_policy_run_message(&self, _execution_log_id: &str) {}

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}
}

/// A database of the test's own, holding the embedded baseline; `None` to skip.
pub async fn fresh_database() -> Result<Option<TestPgDatabase>, TestingError> {
    fresh_database_on(service_url(PG_URL_VAR)?, Baseline::embedded()?).await
}

/// A database holding `baseline` on the server `admin_url` names, if it names one.
pub async fn fresh_database_on(
    admin_url: Option<String>,
    baseline: &Baseline,
) -> Result<Option<TestPgDatabase>, TestingError> {
    match admin_url {
        Some(admin_url) => {
            let template = template_for(&admin_url, baseline).await?;
            Ok(Some(
                TestPgDatabase::create_on(&admin_url, Some(&template)).await?,
            ))
        }
        None => Ok(None),
    }
}

/// `fresh_database`, with a pool of connections to it.
pub async fn fresh_pool() -> Result<Option<(TestPgDatabase, PgPool)>, TestingError> {
    with_pool(fresh_database().await?).await
}

/// `db`, if there is one, with a pool of connections to it.
pub async fn with_pool(
    db: Option<TestPgDatabase>,
) -> Result<Option<(TestPgDatabase, PgPool)>, TestingError> {
    match db {
        Some(db) => {
            let pool = db.connect().await?;
            Ok(Some((db, pool)))
        }
        None => Ok(None),
    }
}

/// The name of the template holding the embedded baseline on the server
/// `admin_url` names, built first if it is not there.
pub async fn baseline_template(admin_url: &str) -> Result<String, TestingError> {
    template_for(admin_url, Baseline::embedded()?).await
}

/// The name of the template holding `baseline` on the server `admin_url`
/// names, built first if it is not there. Processes that start at once take
/// turns at building it, under an advisory lock of the admin database.
pub async fn template_for(admin_url: &str, baseline: &Baseline) -> Result<String, TestingError> {
    let template = format!("ou_tpl_{}", &baseline.fingerprint()[..24]);

    let mut admin = PgConnection::connect(admin_url).await?;
    let lock_key = template_lock_key(&template);
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(lock_key)
        .execute(&mut admin)
        .await?;
    let built = build_template_unless_there(admin_url, &mut admin, baseline, &template).await;
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(lock_key)
        .execute(&mut admin)
        .await;
    let _ = admin.close().await;
    built.map(|()| template)
}

async fn build_template_unless_there(
    admin_url: &str,
    admin: &mut PgConnection,
    baseline: &Baseline,
    template: &str,
) -> Result<(), TestingError> {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
            .bind(template)
            .fetch_one(&mut *admin)
            .await?;
    if exists {
        return Ok(());
    }

    // Built under another name and renamed when done, so a build that
    // stops part way never passes for a template.
    let building = unique_name("ou_tplb");
    execute_admin(
        admin_url,
        &format!("CREATE DATABASE {}", quote_pg_ident(&building)),
    )
    .await?;
    let db_url = {
        let mut url = url::Url::parse(admin_url)?;
        url.set_path(&format!("/{building}"));
        url.to_string()
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&db_url)
        .await?;
    let applied =
        run_schema_migrations_with(&pool, baseline, &[], MigrationOptions::default()).await;
    pool.close().await;
    if let Err(err) = applied {
        // A template that is not whole is no use to anyone.
        let drop = format!("DROP DATABASE {} WITH (FORCE)", quote_pg_ident(&building));
        execute_admin(admin_url, &drop).await?;
        return Err(err.into());
    }
    execute_admin(
        admin_url,
        &format!(
            "ALTER DATABASE {} RENAME TO {}",
            quote_pg_ident(&building),
            quote_pg_ident(template)
        ),
    )
    .await?;
    // Nobody connects to it, so copying it never waits for a session to end.
    execute_admin(
        admin_url,
        &format!(
            "ALTER DATABASE {} WITH ALLOW_CONNECTIONS false",
            quote_pg_ident(template)
        ),
    )
    .await?;
    Ok(())
}

/// A lock key of its own for each template name.
fn template_lock_key(template: &str) -> i64 {
    template
        .bytes()
        .fold(0x4f55_5450_4c00_0000_i64, |key, byte| {
            key.wrapping_mul(31).wrapping_add(i64::from(byte))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_errors_say_where_they_come_from() {
        let cases = [
            (
                TestingError::from(TestkitError::ClickHouse("x".into())),
                "test server: clickhouse: x",
            ),
            (
                TestingError::from(PgError::InvalidBaseline("y".into())),
                "baseline: the database baseline is broken: y",
            ),
            (
                TestingError::from(sqlx::Error::PoolClosed),
                "postgres: attempted to acquire a connection on a closed pool",
            ),
            (
                TestingError::from(url::ParseError::EmptyHost),
                "OU_TEST_PG_URL: empty host",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }

    #[tokio::test]
    async fn a_broken_server_url_is_reported() {
        assert!(matches!(
            baseline_template("postgres://u:p@127.0.0.1:1/postgres").await,
            Err(TestingError::Sqlx(_))
        ));
    }

    /// The least a baseline holds, under a name no other run has used, so
    /// its template is built here and now.
    fn small_baseline(extra: &str) -> Result<Baseline, PgError> {
        let schema = format!(
            r#"CREATE EXTENSION IF NOT EXISTS "uuid-ossp" WITH SCHEMA public;
CREATE TABLE public.migrations (id serial PRIMARY KEY, "timestamp" bigint NOT NULL, name varchar NOT NULL);
CREATE TABLE public."DataMigrations" (_id uuid DEFAULT public.uuid_generate_v4() NOT NULL, version integer NOT NULL, name varchar NOT NULL, executed boolean NOT NULL, "executedAt" timestamptz NOT NULL, "createdByActorType" varchar);
CREATE TABLE public."GlobalConfig" (_id uuid NOT NULL, "createdAt" timestamptz, "updatedAt" timestamptz, "instanceId" uuid);
CREATE TABLE public.{} (id integer);
{extra}"#,
            unique_name("only_here")
        );
        Baseline::parse(
            &schema,
            "1717605043663\tInitialMigration1717605043663\n",
            "AddDefaultGlobalConfig\n",
            r#"{"_id": "00000000-0000-0000-0000-000000000000"}"#,
        )
    }

    #[tokio::test]
    async fn without_a_server_there_is_no_database() -> Result<(), TestingError> {
        assert!(fresh_database_on(None, Baseline::embedded()?)
            .await?
            .is_none());
        assert!(with_pool(None).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn templates_are_built_once_and_copied() -> Result<(), Box<dyn std::error::Error>> {
        let admin_url = ou_testkit::or_skip!(service_url(PG_URL_VAR)?);
        let baseline = small_baseline("")?;
        let template = template_for(&admin_url, &baseline).await?;
        assert_eq!(template_for(&admin_url, &baseline).await?, template);

        let copy = fresh_database_on(Some(admin_url.clone()), &baseline).await?;
        let (db, pool) = ou_testkit::or_skip!(with_pool(copy).await?);
        let migrations: i64 = sqlx::query_scalar("SELECT count(*) FROM public.migrations")
            .fetch_one(&pool)
            .await?;
        assert_eq!(migrations, 1);
        pool.close().await;
        drop(db);
        execute_admin(
            &admin_url,
            &format!("DROP DATABASE {}", quote_pg_ident(&template)),
        )
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn a_template_that_cannot_be_built_is_not_left_behind(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let admin_url = ou_testkit::or_skip!(service_url(PG_URL_VAR)?);
        let baseline = small_baseline("SELECT no_such_function();")?;
        assert!(matches!(
            template_for(&admin_url, &baseline).await,
            Err(TestingError::Pg(PgError::BaselineStatement { .. }))
        ));
        let mut admin = PgConnection::connect(&admin_url).await?;
        let template = format!("ou_tpl_{}", &baseline.fingerprint()[..24]);
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_database WHERE datname = $1")
            .bind(&template)
            .fetch_one(&mut admin)
            .await?;
        assert_eq!(left, 0);
        admin.close().await?;
        Ok(())
    }

    #[test]
    fn template_lock_keys_differ_by_name() {
        assert_ne!(template_lock_key("ou_tpl_a"), template_lock_key("ou_tpl_b"));
        assert_eq!(template_lock_key("ou_tpl_a"), template_lock_key("ou_tpl_a"));
    }
}
