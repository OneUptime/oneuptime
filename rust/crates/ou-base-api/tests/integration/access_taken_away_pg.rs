//! What somebody may do is gone once it is taken away, in whatever order the servers read and
//! write what they keep of it: before the change, while it is made, and after it; on the server
//! that makes it and on another one; with Valkey and without. The same for each thing
//! `PgAuthResolver` keeps: what people and API keys may do, sessions and accounts, projects and
//! their sign-in rules, and the master API key.
//!
//! A read is held once it has found what was before: in PostgreSQL, where a statement goes on
//! with the rows it began with, or at the cache, which has answered.

use super::pg_auth_node::{
    master_key_user, permission_names, run, seeded, session_for, session_id, settings, sso_cookie,
    FixedClock, TestResult, ACME, ADMIN, ALICE, NOW_MS, SECRET, SSO_PROJECT,
};
use async_trait::async_trait;
use http::HeaderMap;
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_base_api::{
    announce_access_change, AccessChange, AuthResolver, PgAuthResolver, PgAuthSettings,
    ProjectAuthState, ResolvedApiKey, SsoCheckStatus, ACCESS_CHANGES_CHANNEL,
    PERMISSION_MARK_KEYS_START,
};
use ou_cache::generations::CACHE_GENERATIONS_CHANNEL;
use ou_cache::testing::each_server_cache;
use ou_cache::{
    CacheBackend, CacheError, LocalCacheBackend, PubSubBackend, PubSubEvent, ServerCache,
};
use ou_db_pg::{DbError, UserTenantAccessPermission};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgPool, Postgres};
use std::collections::BTreeSet;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

/// The team that gives Alice `CreateIncident` in Acme, and Acme's key that has `ReadMonitor`.
const ENGINEERS: &str = "d0000000-0000-4000-8000-000000000001";
const DEPLOY_BOT: &str = "5e000000-0000-4000-8000-000000000001";
/// The namespace of the generations of what a project's API keys may do.
const KEY_PERMISSIONS: &str = "api-key-permissions-generation";
const HOUR: Duration = Duration::from_secs(3_600);

/// What somebody may do, until it is taken away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Right {
    /// Alice is in Acme.
    InProject,
    /// She may do there what her team gives her, until she leaves it.
    ByMembership,
    /// The same, until her team does not give it any more: told for each member of the team.
    ByTeam,
    /// Told for everybody in the project at once.
    ByTeamForAll,
    /// She is on the team.
    OnTeam,
    /// What an API key may do.
    KeyMay,
    /// The API key works.
    Key,
    /// The master API key works.
    MasterKey,
    /// It acts as the newest master admin.
    MasterAdmin,
    /// A session of Alice's goes on, until it is ended.
    Session,
    /// The same, until all of hers are ended.
    Sessions,
    /// Her account is not blocked.
    Account,
    /// Acme is not blocked.
    Project,
    /// Acme asks for no SSO sign-in.
    NoSso,
    /// The server asks for none.
    NoSsoAnywhere,
    /// Her sign-in through a project's provider lets her into it.
    SignIn,
    /// Her sign-in through a provider of the server does.
    ServersSignIn,
    /// The same, through one that is kept to the projects it is attached to.
    AttachedSignIn,
}

const OF_PEOPLE: [Right; 5] = [
    Right::InProject,
    Right::ByMembership,
    Right::ByTeam,
    Right::ByTeamForAll,
    Right::OnTeam,
];
const OF_KEYS: [Right; 4] = [
    Right::KeyMay,
    Right::Key,
    Right::MasterKey,
    Right::MasterAdmin,
];
const OF_SIGN_INS: [Right; 9] = [
    Right::Session,
    Right::Sessions,
    Right::Account,
    Right::Project,
    Right::NoSso,
    Right::NoSsoAnywhere,
    Right::SignIn,
    Right::ServersSignIn,
    Right::AttachedSignIn,
];

fn every_right() -> impl Iterator<Item = Right> {
    OF_PEOPLE.into_iter().chain(OF_KEYS).chain(OF_SIGN_INS)
}

/// Where a right is: a column of some rows, with what it holds once the right is taken away, and
/// what it holds before.
struct Rows {
    table: &'static str,
    column: &'static str,
    taken: &'static str,
    given: &'static str,
    which: String,
}

fn flag(table: &'static str, column: &'static str, given: bool, which: String) -> Rows {
    let (given, taken) = if given {
        ("true", "false")
    } else {
        ("false", "true")
    };
    Rows {
        table,
        column,
        taken,
        given,
        which,
    }
}

/// Rows that are there until they are deleted.
fn there(table: &'static str, which: String) -> Rows {
    Rows {
        table,
        column: "deletedAt",
        taken: "now()",
        given: "NULL",
        which,
    }
}

fn of_id(id: &str) -> String {
    format!(r#""_id" = '{id}'"#)
}

async fn signs_in(
    server: &PgAuthResolver,
    project_id: &str,
    shown: &HeaderMap,
) -> Result<bool, DbError> {
    let status = server.check_project_sso(ALICE, project_id, shown).await?;
    Ok(status == SsoCheckStatus::Satisfied)
}

async fn acme(server: &PgAuthResolver) -> Result<ProjectAuthState, Box<dyn Error>> {
    Ok(server.get_project(ACME).await?.ok_or("no Acme")?)
}

impl Right {
    fn rows(self) -> Rows {
        match self {
            Self::InProject | Self::ByMembership | Self::OnTeam => {
                let hers = format!(r#""userId" = '{ALICE}' AND "projectId" = '{ACME}'"#);
                there("TeamMember", hers)
            }
            Self::ByTeam | Self::ByTeamForAll => {
                let given = r#""permission" = 'CreateIncident'"#;
                there("TeamPermission", given.to_string())
            }
            Self::KeyMay => {
                let given = r#""permission" = 'ReadMonitor'"#;
                there("ApiKeyPermission", given.to_string())
            }
            Self::Key => {
                let key = of_id("90000000-0000-4000-8000-000000000001");
                flag("ApiKey", "isEnabled", true, key)
            }
            Self::MasterKey => {
                let all = "true".to_string();
                flag("GlobalConfig", "isMasterApiKeyEnabled", true, all)
            }
            Self::MasterAdmin => flag("User", "isMasterAdmin", true, of_id(ADMIN)),
            Self::Session | Self::Sessions => {
                flag("UserSession", "isRevoked", false, of_id(&session_id(1)))
            }
            Self::Account => flag("User", "isBlocked", false, of_id(ALICE)),
            Self::Project => flag("Project", "isBlocked", false, of_id(ACME)),
            Self::NoSso => flag("Project", "requireSsoForLogin", false, of_id(ACME)),
            Self::NoSsoAnywhere => {
                let all = "true".to_string();
                flag("GlobalConfig", "requireSsoForLogin", false, all)
            }
            Self::SignIn => {
                let provider = of_id("70000000-0000-4000-8000-000000000001");
                flag("ProjectSSO", "isEnabled", true, provider)
            }
            Self::ServersSignIn => {
                let provider = of_id("72000000-0000-4000-8000-000000000001");
                flag("GlobalOIDC", "isEnabled", true, provider)
            }
            Self::AttachedSignIn => {
                let attached = of_id("73000000-0000-4000-8000-000000000001");
                flag("GlobalSSOProject", "isEnabled", true, attached)
            }
        }
    }

    /// Whether `server` grants it.
    async fn is_there(self, server: &PgAuthResolver) -> Result<bool, Box<dyn Error>> {
        let may = |set, permission: &str| {
            let names = permission_names(set);
            names.iter().any(|name| name == permission)
        };
        Ok(match self {
            Self::InProject => {
                let global = server.get_user_global_permissions(ALICE).await?;
                global.project_ids.iter().any(|id| id == ACME)
            }
            Self::ByMembership | Self::ByTeam | Self::ByTeamForAll => {
                let set = server.get_user_tenant_permissions(ALICE, ACME).await?;
                may(set, "CreateIncident")
            }
            Self::OnTeam => {
                let teams = server.get_user_team_ids(ALICE, ACME).await?;
                teams.iter().any(|id| id == ENGINEERS)
            }
            Self::KeyMay => match server.resolve_api_key(Uuid::parse_str(DEPLOY_BOT)?).await? {
                Some(ResolvedApiKey::Project { permissions, .. }) => {
                    may(Some(permissions), "ReadMonitor")
                }
                _ => false,
            },
            Self::Key => {
                let key = server.resolve_api_key(Uuid::parse_str(DEPLOY_BOT)?);
                key.await?.is_some()
            }
            Self::MasterKey => master_key_user(server).await?.is_some(),
            Self::MasterAdmin => master_key_user(server).await?.as_deref() == Some(ADMIN),
            Self::Session | Self::Sessions => {
                let token = session_for(ALICE, &session_id(1), false);
                match server.resolve_user_session(&token).await {
                    Ok(_) => true,
                    Err(DbError::NotAuthenticated(_)) => false,
                    Err(other) => return Err(other.into()),
                }
            }
            Self::Account => !server.is_user_blocked(ALICE).await?,
            Self::Project => !acme(server).await?.is_blocked,
            Self::NoSso | Self::NoSsoAnywhere => !acme(server).await?.requires_sso,
            Self::SignIn => {
                let shown = sso_cookie("aliceOnSso", SSO_PROJECT)?;
                signs_in(server, SSO_PROJECT, &shown).await?
            }
            Self::ServersSignIn => {
                let shown = sso_cookie("aliceGlobalOidc", "")?;
                signs_in(server, ACME, &shown).await?
            }
            Self::AttachedSignIn => {
                let shown = sso_cookie("aliceGlobal", "")?;
                signs_in(server, SSO_PROJECT, &shown).await?
            }
        })
    }

    /// Whether it is in the sets every server shares.
    fn is_in_a_set(self) -> bool {
        self.set_key().is_some()
    }

    fn set_key(self) -> Option<String> {
        match self {
            Self::InProject => Some(format!("user-{ALICE}")),
            Self::ByMembership | Self::ByTeam | Self::ByTeamForAll => {
                Some(format!("project-permissions-{ALICE}:{ACME}"))
            }
            _ => None,
        }
    }

    /// The key every server reads it by from the cache they share, or what it goes by.
    fn shared_key(self) -> Option<String> {
        match self {
            Self::KeyMay => Some(format!("{KEY_PERMISSIONS}-{ACME}")),
            _ => self.set_key(),
        }
    }

    /// What the write that takes it away tells, on the server that makes it.
    async fn tell(self, servers: &Servers) -> TestResult {
        let here = &servers.here;
        let rules_of = |project: Option<&str>| AccessChange::SignInRulesChanged {
            project_id: project.map(str::to_string),
        };
        let account = |user: &str| AccessChange::AccountChanged {
            user_id: user.to_string(),
        };
        let change = match self {
            Self::InProject | Self::ByMembership | Self::OnTeam => {
                return Ok(here.refresh_permissions_in_project(ALICE, ACME).await?);
            }
            Self::ByTeam => {
                let members = [(ALICE, ACME), (ADMIN, ACME)];
                here.forget_permissions_in_projects(&members).await;
                return Ok(());
            }
            Self::ByTeamForAll => {
                here.forget_permissions_of_everyone_in(ACME).await;
                return Ok(());
            }
            Self::KeyMay => return servers.bump(KEY_PERMISSIONS, ACME).await,
            Self::Key => return servers.bump("api-key-cache-generation", "all").await,
            Self::MasterKey => AccessChange::MasterApiKeyChanged,
            Self::MasterAdmin => account(ADMIN),
            Self::Session => AccessChange::SessionsEnded {
                user_id: None,
                session_ids: Some(vec![session_id(1)]),
            },
            Self::Sessions => AccessChange::SessionsEnded {
                user_id: Some(ALICE.to_string()),
                session_ids: None,
            },
            Self::Account => account(ALICE),
            Self::Project => AccessChange::ProjectBlockChanged {
                project_id: ACME.to_string(),
            },
            Self::NoSso => rules_of(Some(ACME)),
            Self::SignIn => rules_of(Some(SSO_PROJECT)),
            Self::NoSsoAnywhere | Self::ServersSignIn | Self::AttachedSignIn => rules_of(None),
        };
        here.announce(change).await;
        Ok(())
    }

    /// Every order of a read and the change, for a read on `on`.
    fn orders(self, on: On) -> Vec<When> {
        let mut orders = vec![When::BeforeTheRead, When::AfterTheRead];
        let hears: &[Hears] = match on {
            On::TheServerThatChangesIt => &[Hears::AtOnce],
            On::AnotherServer => &[Hears::AtOnce, Hears::OnceItIsThrough],
        };
        for hears in hears {
            orders.push(When::DuringIt(Held::InTheRows, Reads::Asks, *hears));
            if self.shared_key().is_some() {
                orders.push(When::DuringIt(Held::AtTheCache, Reads::Asks, *hears));
            }
            if self.is_in_a_set() {
                orders.push(When::DuringIt(Held::InTheRows, Reads::SignsIn, *hears));
                orders.push(When::DuringIt(Held::InTheRows, Reads::IsToldOf, *hears));
            }
        }
        orders
    }
}

/// Which server reads.
#[derive(Debug, Clone, Copy)]
enum On {
    TheServerThatChangesIt,
    AnotherServer,
}

/// When a right is taken away.
#[derive(Debug, Clone, Copy)]
enum When {
    BeforeTheRead,
    /// While the read is held with what was before.
    DuringIt(Held, Reads, Hears),
    /// Once every server has read it, and keeps it.
    AfterTheRead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    InTheRows,
    AtTheCache,
}

/// What reads what is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reads {
    /// A request asks for the right.
    Asks,
    /// Alice signs in, which builds her sets again.
    SignsIn,
    /// Another change to her teams was made just before, and builds them again.
    IsToldOf,
}

/// When the server that reads hears of the change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hears {
    AtOnce,
    OnceItIsThrough,
}

impl Reads {
    /// Reads on `server`, and says whether it found the right, where it says so.
    async fn read(self, right: Right, server: &PgAuthResolver) -> Result<bool, Box<dyn Error>> {
        match self {
            Self::Asks => return right.is_there(server).await,
            Self::SignsIn => server.refresh_all_permissions(ALICE).await?,
            Self::IsToldOf => server.refresh_permissions_in_project(ALICE, ACME).await?,
        }
        Ok(true)
    }
}

/// A database that can hold a read of its rows.
struct World {
    _database: TestPgDatabase,
    pool: PgPool,
}

/// Waits when it is the first to be asked since the sequence was set to 1, for as long as the
/// test has the lock. The statement that asks keeps to the rows it began with.
const HOLD: &str = r#"
    CREATE FUNCTION hold_the_first(asked regclass) RETURNS boolean LANGUAGE plpgsql AS $$
    BEGIN
        IF nextval(asked) = 1 THEN
            PERFORM pg_advisory_lock_shared(42);
            PERFORM pg_advisory_unlock_shared(42);
        END IF;
        RETURN true;
    END $$;"#;

const IS_HELD: &str = r#"SELECT EXISTS (
    SELECT 1 FROM pg_locks WHERE "locktype" = 'advisory' AND NOT "granted"
        AND "database" = (SELECT "oid" FROM pg_database WHERE "datname" = current_database()))"#;

impl World {
    async fn open() -> Result<Option<Self>, Box<dyn Error>> {
        let Some((database, pool)) = seeded().await? else {
            return Ok(None);
        };
        let mut sql = HOLD.to_string();
        let tables: BTreeSet<&str> = every_right().map(|right| right.rows().table).collect();
        for table in tables {
            sql.push_str(&format!(
                r#"
                ALTER TABLE "{table}" RENAME TO "{table}Rows";
                CREATE SEQUENCE "{table}Asked" START 2;
                CREATE VIEW "{table}" AS
                    SELECT * FROM "{table}Rows" WHERE hold_the_first('"{table}Asked"');"#
            ));
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&pool)
            .await?;
        Ok(Some(Self {
            _database: database,
            pool,
        }))
    }

    async fn write(&self, rows: &Rows, value: &str) -> TestResult {
        let Rows {
            table,
            column,
            which,
            ..
        } = rows;
        let sql = format!(r#"UPDATE "{table}Rows" SET "{column}" = {value} WHERE {which}"#);
        run(&self.pool, &sql).await
    }

    async fn take_away(&self, right: Right) -> TestResult {
        let rows = right.rows();
        self.write(&rows, rows.taken).await
    }

    async fn give_back(&self, right: Right) -> TestResult {
        let rows = right.rows();
        self.write(&rows, rows.given).await
    }

    /// Holds the next read of `table` once it has found its rows.
    async fn hold(&self, table: &str) -> Result<Hold, Box<dyn Error>> {
        let mut lock = self.pool.acquire().await?;
        sqlx::query("SELECT pg_advisory_lock(42)")
            .execute(&mut *lock)
            .await?;
        sqlx::query("SELECT setval($1::regclass, 1, false)")
            .bind(format!(r#""{table}Asked""#))
            .execute(&mut *lock)
            .await?;
        Ok(Hold::InTheRows(lock))
    }
}

/// A read that is held with what was before, until it is let go on.
enum Hold {
    InTheRows(PoolConnection<Postgres>),
    AtTheCache {
        came: oneshot::Receiver<()>,
        go_on: oneshot::Sender<()>,
    },
}

impl Hold {
    /// Waits until the read has found what was before.
    async fn came(&mut self) -> TestResult {
        match self {
            Self::InTheRows(lock) => {
                while !sqlx::query_scalar::<_, bool>(IS_HELD)
                    .fetch_one(&mut **lock)
                    .await?
                {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }
            Self::AtTheCache { came, .. } => came.await?,
        }
        Ok(())
    }

    async fn go_on(self) -> TestResult {
        match self {
            Self::InTheRows(mut lock) => {
                sqlx::query("SELECT pg_advisory_unlock(42)")
                    .execute(&mut *lock)
                    .await?;
            }
            Self::AtTheCache { go_on, .. } => {
                go_on.send(()).map_err(|()| "nobody reads any more")?;
            }
        }
        Ok(())
    }
}

/// The cache of one run, under names of its own, as the tests share one Valkey. It can hold the
/// answer to a read.
struct RunsCache {
    run: String,
    cache: Arc<dyn ServerCache>,
    held: Mutex<Option<HeldAnswer>>,
}

struct HeldAnswer {
    key: String,
    came: oneshot::Sender<()>,
    go_on: oneshot::Receiver<()>,
}

impl RunsCache {
    fn named(&self, key: &str) -> String {
        format!("{}:{key}", self.run)
    }

    /// Holds the answer to the next read of `key`.
    fn hold(&self, key: String) -> Hold {
        let (has_come, came) = oneshot::channel();
        let (go_on, goes_on) = oneshot::channel();
        *self.held.lock() = Some(HeldAnswer {
            key,
            came: has_come,
            go_on: goes_on,
        });
        Hold::AtTheCache { came, go_on }
    }
}

#[async_trait]
impl CacheBackend for RunsCache {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        let found = self.cache.get(&self.named(key)).await;
        let held = self.held.lock().take_if(|held| held.key == key);
        if let Some(held) = held {
            // Nobody waits any more once the test has failed.
            let _ = held.came.send(());
            let _ = held.go_on.await;
        }
        found
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        self.cache.set(&self.named(key), value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.cache.delete(&self.named(key)).await
    }
}

#[async_trait]
impl PubSubBackend for RunsCache {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        self.cache.publish(&self.named(channel), payload).await
    }

    async fn subscribe(&self, channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
        self.cache.subscribe(&self.named(channel)).await
    }

    async fn subscribe_events(
        &self,
        channel: &str,
    ) -> Result<mpsc::Receiver<PubSubEvent>, CacheError> {
        self.cache.subscribe_events(&self.named(channel)).await
    }
}

/// What the servers tell each other, which is heard when the test has it heard.
#[derive(Default)]
struct Line {
    told: Mutex<Vec<(String, String)>>,
    listening: Mutex<Vec<mpsc::Sender<PubSubEvent>>>,
}

impl Line {
    /// Whoever listens is told that something was missed.
    async fn says_that_some_was_missed(&self) -> TestResult {
        let listening = self.listening.lock().clone();
        for listener in listening {
            listener.send(PubSubEvent::ResyncRequired).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl PubSubBackend for Line {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        self.told.lock().push((channel.to_string(), payload));
        Ok(())
    }

    async fn subscribe(&self, _channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
        Err(CacheError::Backend("ask for its events".to_string()))
    }

    async fn subscribe_events(
        &self,
        _channel: &str,
    ) -> Result<mpsc::Receiver<PubSubEvent>, CacheError> {
        let (listener, events) = mpsc::channel(8);
        self.listening.lock().push(listener);
        Ok(events)
    }
}

/// Two servers on one database and one cache, which keep nothing yet: what is changed here is
/// told to the one there.
struct Servers {
    pool: PgPool,
    clock: Arc<FixedClock>,
    cache: Arc<RunsCache>,
    line: Arc<Line>,
    here: PgAuthResolver,
    there: PgAuthResolver,
}

fn server(
    pool: &PgPool,
    clock: &Arc<FixedClock>,
    cache: &Arc<RunsCache>,
    line: &Arc<Line>,
) -> PgAuthResolver {
    PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
        .with_clock(clock.clone())
        .with_shared_cache(cache.clone())
        .with_announcements(line.clone())
}

impl Servers {
    fn on(world: &World, cache: &Arc<dyn ServerCache>) -> Self {
        let clock = FixedClock::at(NOW_MS);
        let cache = Arc::new(RunsCache {
            run: format!("ou-test-access-{}", Uuid::new_v4().simple()),
            cache: cache.clone(),
            held: Mutex::default(),
        });
        let line = Arc::new(Line::default());
        Self {
            pool: world.pool.clone(),
            here: server(&world.pool, &clock, &cache, &line),
            there: server(&world.pool, &clock, &cache, &line),
            clock,
            cache,
            line,
        }
    }

    /// One more, that starts now.
    fn another(&self) -> PgAuthResolver {
        server(&self.pool, &self.clock, &self.cache, &self.line)
    }

    /// A new generation of what the cache keeps under `key`, made here
    /// (`ou_model_hooks::cache_generations`).
    async fn bump(&self, namespace: &str, key: &str) -> TestResult {
        let token = Uuid::new_v4().to_string();
        let shared = format!("{namespace}-{key}");
        self.cache.set(&shared, token.clone(), HOUR).await?;
        let message = json!([namespace, key, token]).to_string();
        self.here.apply_generation_bump(&message);
        self.line
            .publish(CACHE_GENERATIONS_CHANNEL, message)
            .await?;
        Ok(())
    }

    /// What was told so far is heard. A server passes over what it told itself.
    fn hear(&self) {
        let told = std::mem::take(&mut *self.line.told.lock());
        for (channel, message) in told {
            if channel == ACCESS_CHANGES_CHANNEL {
                self.here.apply_access_change(&message);
                self.there.apply_access_change(&message);
            } else {
                self.there.apply_generation_bump(&message);
            }
        }
    }

    /// Has `reader` need only what is held for the right.
    async fn prepare(&self, right: Right, held: Held, reader: &PgAuthResolver) -> TestResult {
        if held == Held::AtTheCache {
            if right == Right::KeyMay {
                // What the key may do was read half a minute ago; whether that still counts is
                // asked for again.
                assert!(right.is_there(reader).await?);
                self.clock.set(NOW_MS + 31_000);
            } else {
                // Another server has built the set.
                assert!(right.is_there(&self.another()).await?);
            }
        }
        if right.is_in_a_set() && right != Right::InProject {
            reader.get_user_global_permissions(ALICE).await?;
        }
        Ok(())
    }
}

/// Takes `right` away `when` it says, with the read `on` that server; whichever server is asked
/// afterwards does not grant it.
async fn is_gone(
    world: &World,
    cache: &Arc<dyn ServerCache>,
    right: Right,
    on: On,
    when: When,
) -> TestResult {
    let servers = Servers::on(world, cache);
    let reader = match on {
        On::TheServerThatChangesIt => &servers.here,
        On::AnotherServer => &servers.there,
    };
    match when {
        When::BeforeTheRead => {
            world.take_away(right).await?;
            right.tell(&servers).await?;
            assert!(!right.is_there(reader).await?);
        }
        When::AfterTheRead => {
            assert!(right.is_there(&servers.here).await?);
            assert!(right.is_there(&servers.there).await?);
            world.take_away(right).await?;
            right.tell(&servers).await?;
        }
        When::DuringIt(held, reads, hears) => {
            if reads == Reads::Asks {
                servers.prepare(right, held, reader).await?;
            }
            let mut hold = match (held, right.shared_key()) {
                (Held::AtTheCache, Some(key)) => servers.cache.hold(key),
                _ => world.hold(right.rows().table).await?,
            };
            let change = async {
                hold.came().await?;
                world.take_away(right).await?;
                right.tell(&servers).await?;
                if hears == Hears::AtOnce {
                    servers.hear();
                    assert!(!right.is_there(reader).await?, "asked meanwhile");
                }
                hold.go_on().await
            };
            let (found, ()) = tokio::try_join!(reads.read(right, reader), change)?;
            // Her set in the project is checked with the projects she is in, which are read
            // again when the change was heard.
            let is_checked =
                right == Right::ByMembership && (held, hears) == (Held::AtTheCache, Hears::AtOnce);
            assert_eq!(found, !is_checked, "what the held read found");
        }
    }
    servers.hear();
    assert!(!right.is_there(&servers.here).await?, "here");
    assert!(!right.is_there(&servers.there).await?, "there");
    assert!(!right.is_there(&servers.another()).await?, "on a new one");
    world.give_back(right).await
}

/// Takes each of `rights` away in every order, on each cache a server can have.
async fn each_is_gone(rights: &[Right]) -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    for cache in each_server_cache().await? {
        for right in rights {
            for on in [On::TheServerThatChangesIt, On::AnotherServer] {
                for when in right.orders(on) {
                    println!("{right:?}, taken away {when:?}, read on {on:?}, with {cache:?}");
                    let gone = is_gone(&world, &cache, *right, on, when);
                    tokio::time::timeout(Duration::from_secs(60), gone).await??;
                }
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn what_somebody_may_do_is_gone_once_it_is_taken_away() -> TestResult {
    each_is_gone(&OF_PEOPLE).await
}

#[tokio::test]
async fn what_an_api_key_may_do_is_gone_once_it_is_taken_away() -> TestResult {
    each_is_gone(&OF_KEYS).await
}

#[tokio::test]
async fn who_may_not_sign_in_any_more_is_refused_from_then_on() -> TestResult {
    each_is_gone(&OF_SIGN_INS).await
}

/// Whether `server` stops granting the right within ten seconds.
async fn is_gone_soon(right: Right, server: &PgAuthResolver) -> Result<bool, Box<dyn Error>> {
    for _ in 0..500 {
        if !right.is_there(server).await? {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(false)
}

/// A server whose connection to Valkey was made again, or that fell behind, is not told what it
/// missed: it asks for everything again.
#[tokio::test]
async fn a_server_that_missed_a_change_asks_again() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    for cache in each_server_cache().await? {
        for right in every_right() {
            let servers = Servers::on(&world, &cache);
            let there = Arc::new(servers.another());
            let line = servers.line.as_ref();
            let listens = [
                there.listen_for_access_changes(line).await?,
                there.listen_for_generation_bumps(line).await?,
            ];
            assert!(right.is_there(&there).await?, "{right:?}");
            world.take_away(right).await?;
            right.tell(&servers).await?;
            // Whether an API key works is asked for by the shared generation every time.
            let is_kept = right != Right::Key;
            assert_eq!(right.is_there(&there).await?, is_kept, "{right:?}");
            line.says_that_some_was_missed().await?;
            assert!(is_gone_soon(right, &there).await?, "{right:?}");
            for listening in listens {
                listening.abort();
            }
            world.give_back(right).await?;
        }
    }
    Ok(())
}

/// A restore puts other rows in place of all: once the servers are told, none goes by what it
/// kept of those before, nor does the one that ran it.
#[tokio::test]
async fn after_a_restore_every_server_asks_again() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    // Nobody asks whether a session goes on once its person's account is blocked: the account
    // has a restore of its own.
    let (account, others): (Vec<_>, Vec<_>) =
        every_right().partition(|right| *right == Right::Account);
    for cache in each_server_cache().await? {
        let servers = Servers::on(&world, &cache);
        let shared = servers.cache.as_ref();
        let both = [Arc::new(servers.another()), Arc::new(servers.another())];
        let mut listens = Vec::new();
        for server in &both {
            listens.push(server.listen_for_access_changes(shared).await?);
        }
        for rights in [&others, &account] {
            for right in rights {
                for server in &both {
                    assert!(right.is_there(server).await?, "{right:?}");
                }
            }
            for right in rights {
                world.take_away(*right).await?;
            }
            for right in rights {
                for server in &both {
                    assert!(right.is_there(server).await?, "{right:?} is kept");
                }
            }
            for whose in [format!("user-{ALICE}"), format!("project-{ACME}")] {
                let mark = format!("{PERMISSION_MARK_KEYS_START}{whose}");
                shared.delete(&mark).await?;
            }
            announce_access_change(shared, AccessChange::AllAccessChanged).await?;
            for right in rights {
                for server in &both {
                    assert!(is_gone_soon(*right, server).await?, "{right:?}");
                }
            }
            for right in rights {
                world.give_back(*right).await?;
            }
        }
        for listening in listens {
            listening.abort();
        }
    }
    Ok(())
}

/// Whoever asks for a project may leave before it is read, with any id: each read still ends, and
/// gives its connection to PostgreSQL back.
#[tokio::test]
async fn a_request_that_leaves_while_its_project_is_read_leaves_no_connection_taken() -> TestResult
{
    const CONNECTIONS: u32 = 2;
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let few = PgPoolOptions::new()
        .max_connections(CONNECTIONS)
        .acquire_timeout(Duration::from_secs(10))
        .connect_with(PgConnectOptions::clone(&pool.connect_options()))
        .await?;
    let server = PgAuthResolver::with_signing_key(few, settings(), SECRET.to_string())
        .with_clock(FixedClock::at(NOW_MS));

    let mut lock = pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "Project" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *lock)
        .await?;
    for reads in 1..=i64::from(CONNECTIONS) {
        let project_id = Uuid::new_v4().to_string();
        let they_wait = async {
            while sqlx::query_scalar::<_, i64>(
                r#"SELECT count(*) FROM pg_locks WHERE NOT "granted"
                   AND "relation" = '"Project"'::regclass"#,
            )
            .fetch_one(&pool)
            .await?
                < reads
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok::<_, sqlx::Error>(())
        };
        tokio::select! {
            found = server.get_project(&project_id) => {
                return Err(format!("read through the lock: {found:?}").into());
            }
            waiting = they_wait => waiting?,
        }
    }
    lock.rollback().await?;
    acme(&server).await?;
    Ok(())
}

/// Self-hosted (`billing_enabled = false`) API key resolution must reject keys belonging to a
/// soft-deleted project and must not stamp `lastUsedAt` on them.
#[tokio::test]
async fn deleted_project_api_key_is_rejected_without_billing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let gone_key: Uuid = "5e000000-0000-4000-8000-00000000000b".parse()?;
    let gone_key_id = "90000000-0000-4000-8000-00000000000b";
    let gone_project = "b0000000-0000-4000-8000-000000000008";

    let resolver = PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            billing_enabled: false,
            ..settings()
        },
        SECRET.to_string(),
    )
    .with_clock(FixedClock::at(NOW_MS));

    let err = resolver
        .resolve_api_key(gone_key)
        .await
        .err()
        .ok_or("deleted project API key must be refused when billing is disabled")?;
    assert_eq!(err.http_status(), 400);
    assert!(
        err.to_string().contains(gone_project),
        "unexpected error: {err}"
    );
    let last_used: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar(r#"SELECT "lastUsedAt" FROM "ApiKey" WHERE "_id" = $1::uuid"#)
            .bind(gone_key_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        last_used.is_none(),
        "refused deleted-project key must not be stamped as used"
    );
    Ok(())
}

/// A soft-deleted team must not confer team membership or `TeamPermission` rows, even if its
/// `TeamMember` and `TeamPermission` rows still have `deletedAt IS NULL`.
#[tokio::test]
async fn soft_deleted_team_confers_no_permissions_or_membership() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    let perm_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
           VALUES ($1, 1, 'Deleted Team User', 'deleted-team-user@example.com', 'deleted-team-user', false, false)"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "deletedAt")
           VALUES ($1, 1, $2::uuid, 'Deleted Team', 'deleted-team', NOW())"#,
    )
    .bind(team_id)
    .bind(ACME)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "deletedAt")
           VALUES ($1, 1, $2::uuid, $3, $4, true, NULL)"#,
    )
    .bind(member_id)
    .bind(ACME)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope", "deletedAt")
           VALUES ($1, 1, $2::uuid, $3, 'ProjectOwner', false, 'All', NULL)"#,
    )
    .bind(perm_id)
    .bind(ACME)
    .bind(team_id)
    .execute(&pool)
    .await?;

    let uid = user_id.to_string();
    let shared_cache = Arc::new(LocalCacheBackend::new(256));
    let stale_key = format!("project-permissions-{uid}:{ACME}");
    shared_cache
        .set(&stale_key, "stale-tenant-set".to_string(), HOUR)
        .await?;
    let resolver = PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
        .with_clock(FixedClock::at(NOW_MS))
        .with_shared_cache(shared_cache.clone());
    assert!(resolver.get_user_team_ids(&uid, ACME).await?.is_empty());

    resolver.refresh_all_permissions(&uid).await?;
    assert_eq!(
        shared_cache.get(&stale_key).await?,
        None,
        "refresh_all_permissions must drop stale cached permissions when all teams are soft-deleted"
    );
    assert!(resolver
        .get_user_tenant_permissions(&uid, ACME)
        .await?
        .is_none());

    let props = props_of_person_in_project(&pool, &uid, ACME).await?;
    assert!(props.user_team_ids.is_empty());
    assert!(props.user_tenant_access_permission.is_empty());
    Ok(())
}

/// What `set` allows and blocks: each permission with whether it is a block, and its labels.
fn rows_of(set: Option<UserTenantAccessPermission>) -> Vec<(String, bool, Vec<String>)> {
    let rows = set.map(|set| set.permissions).unwrap_or_default();
    rows.into_iter()
        .map(|row| (row.permission, row.is_block_permission, row.label_ids))
        .collect()
}

/// However many teams somebody is on, and however many permissions an API key has, each of them
/// counts: the oldest block as well as the newest.
#[tokio::test]
async fn the_oldest_of_very_many_teams_and_permissions_count() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let dana = Uuid::new_v4().to_string();
    let rows = format!(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ('{dana}', 1, 'dana@example.com', 'dana');
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               SELECT lpad(n::text, 32, '0')::uuid, 1, '{ACME}', 'Team ' || n, 'team-' || n
               FROM generate_series(1, 10002) n;
           INSERT INTO "TeamMember" ("version", "createdAt", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               SELECT 1, timestamptz '2026-01-01' + n * interval '1 minute', '{ACME}',
                   lpad(n::text, 32, '0')::uuid, '{dana}', true
               FROM generate_series(1, 10002) n;
           INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission", "isBlockPermission")
               VALUES (1, '{ACME}', lpad('1', 32, '0')::uuid, 'ReadProjectIncident', true),
                      (1, '{ACME}', lpad('2', 32, '0')::uuid, 'ProjectOwner', false);
           INSERT INTO "ApiKeyPermission" ("version", "createdAt", "projectId", "apiKeyId", "permission", "isBlockPermission")
               SELECT 1, timestamptz '2026-01-01' + n * interval '1 minute', '{ACME}',
                   '90000000-0000-4000-8000-000000000001',
                   CASE n WHEN 1 THEN 'ReadAlert' ELSE 'ReadMonitor' END, n = 1
               FROM generate_series(1, 10002) n;"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(rows))
        .execute(&pool)
        .await?;
    let server = PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
        .with_clock(FixedClock::at(NOW_MS));
    let held = |rows: &[(String, bool, Vec<String>)], permission: &str, is_block: bool| {
        rows.iter()
            .any(|row| row.0 == permission && row.1 == is_block)
    };
    let is_whole = |rows: Vec<(String, bool, Vec<String>)>| {
        held(&rows, "ReadProjectIncident", true) && held(&rows, "ProjectOwner", false)
    };

    server.refresh_permissions_in_project(&dana, ACME).await?;
    let set = server.get_user_tenant_permissions(&dana, ACME).await?;
    assert!(is_whole(rows_of(set)), "built again after a change");
    assert_eq!(server.get_user_team_ids(&dana, ACME).await?.len(), 10_002);
    let mut props = props_of_person_in_project(&pool, &dana, ACME).await?;
    assert_eq!(props.user_team_ids.len(), 10_002);
    let set = props.user_tenant_access_permission.remove(ACME);
    assert!(is_whole(rows_of(set)), "read for a job");

    let key = server.resolve_api_key(Uuid::parse_str(DEPLOY_BOT)?).await?;
    let Some(ResolvedApiKey::Project { permissions, .. }) = key else {
        return Err("the key is not known".into());
    };
    let rows = rows_of(Some(permissions));
    assert!(held(&rows, "ReadAlert", true), "of {} rows", rows.len());
    Ok(())
}

/// A person and a project are the same ones in capitals. What somebody may do is kept once for all
/// spellings of the two IDs, and in none of them after it was taken away.
#[tokio::test]
async fn what_somebody_may_do_is_kept_once_for_every_spelling_of_the_ids() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let cache = Arc::new(LocalCacheBackend::new(10_000));
    let new_server = || {
        PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
            .with_clock(FixedClock::at(NOW_MS))
            .with_shared_cache(cache.clone())
    };
    let server = new_server();
    let allowed = server.get_user_tenant_permissions(ALICE, ACME).await?;
    let teams = server.get_user_team_ids(ALICE, ACME).await?;
    assert!(allowed.is_some() && teams.len() == 3, "{teams:?}");
    let all_kept = || async {
        let mut keys = cache.keys_starting_with("").await?;
        keys.sort_unstable();
        Ok::<_, CacheError>(keys)
    };
    let kept = all_kept().await?;
    let spellings = [
        (ALICE.to_string(), ACME.to_uppercase()),
        (ALICE.to_uppercase(), ACME.to_string()),
        (ALICE.to_uppercase(), ACME.to_uppercase()),
    ];
    for (user, project) in &spellings {
        for asked in [&server, &new_server()] {
            let set = asked.get_user_tenant_permissions(user, project).await?;
            assert_eq!(rows_of(set), rows_of(allowed.clone()), "{user} {project}");
            assert_eq!(asked.get_user_team_ids(user, project).await?, teams);
        }
        assert_eq!(all_kept().await?, kept, "{user} {project}");
    }

    let left = format!(
        r#"UPDATE "TeamMember" SET "deletedAt" = now() WHERE "userId" = '{ALICE}' AND "projectId" = '{ACME}'"#
    );
    run(&pool, &left).await?;
    server.refresh_permissions_in_project(ALICE, ACME).await?;
    for (user, project) in &spellings {
        for asked in [&server, &new_server()] {
            let set = asked.get_user_tenant_permissions(user, project).await?;
            assert_eq!(rows_of(set), [], "{user} {project}");
            let teams = asked.get_user_team_ids(user, project).await?;
            assert!(teams.is_empty(), "{user} {project} {teams:?}");
        }
    }
    Ok(())
}

/// A permission that was limited to labels is limited to them when they are gone: it reaches
/// nothing, and takes nothing away. One that keeps a label keeps to it, and one that never had any
/// is for the whole project. Labels never limited one for what its holder owns.
#[tokio::test]
async fn a_permission_whose_labels_are_all_gone_reaches_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let gone = "c0000000-0000-4000-8000-000000000003";
    let kept = "c0000000-0000-4000-8000-000000000001";
    let (team, key) = (ENGINEERS, "90000000-0000-4000-8000-000000000001");
    for (permission, is_block, labels) in [
        ("ReadAlert", false, vec![gone]),
        ("EditAlert", true, vec![gone]),
        ("ReadHost", false, vec![gone, kept]),
        ("EditHost", true, vec![]),
    ] {
        for (table, holder, id) in [
            ("TeamPermission", "teamId", team),
            ("ApiKeyPermission", "apiKeyId", key),
        ] {
            let row = Uuid::new_v4();
            run(
                &pool,
                &format!(
                    r#"INSERT INTO "{table}" ("_id", "version", "projectId", "{holder}", "permission", "isBlockPermission")
                       VALUES ('{row}', 1, '{ACME}', '{id}', '{permission}', {is_block})"#
                ),
            )
            .await?;
            let join_column = format!("{}{}Id", table[..1].to_lowercase(), &table[1..]);
            for label in &labels {
                run(
                    &pool,
                    &format!(
                        r#"INSERT INTO "{table}Label" ("{join_column}", "labelId") VALUES ('{row}', '{label}')"#
                    ),
                )
                .await?;
            }
        }
    }
    let owned = Uuid::new_v4();
    run(
        &pool,
        &format!(
            r#"WITH owned AS (
                   INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
                   VALUES ('{owned}', 1, '{ACME}', '{team}', 'DeleteHost', false, 'Owned')
                   RETURNING "_id"
               )
               INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
               SELECT "_id", '{gone}' FROM owned"#
        ),
    )
    .await?;
    let cache = Arc::new(LocalCacheBackend::new(10_000));
    let new_server = || {
        PgAuthResolver::with_signing_key(pool.clone(), settings(), SECRET.to_string())
            .with_clock(FixedClock::at(NOW_MS))
            .with_shared_cache(cache.clone())
    };
    let signed_in = new_server();
    signed_in.refresh_all_permissions(ALICE).await?;
    let after_a_sign_in = new_server()
        .get_user_tenant_permissions(ALICE, ACME)
        .await?;
    signed_in
        .refresh_permissions_in_project(ALICE, ACME)
        .await?;
    let after_a_change = signed_in.get_user_tenant_permissions(ALICE, ACME).await?;
    let mut props = props_of_person_in_project(&pool, ALICE, ACME).await?;
    let for_a_job = props.user_tenant_access_permission.remove(ACME);
    let of_the_key = match signed_in
        .resolve_api_key(Uuid::parse_str(DEPLOY_BOT)?)
        .await?
    {
        Some(ResolvedApiKey::Project { permissions, .. }) => Some(permissions),
        _ => None,
    };
    for (read, set) in [
        ("after a sign-in", after_a_sign_in),
        ("after a change", after_a_change),
        ("for a job", for_a_job),
        ("of the key", of_the_key),
    ] {
        let mut added: Vec<_> = rows_of(set)
            .into_iter()
            .filter(|(name, ..)| name.ends_with("Alert") || name.ends_with("Host"))
            .collect();
        added.sort();
        let mut of_host = vec![
            ("DeleteHost".to_string(), false, Vec::new()),
            ("EditHost".to_string(), true, Vec::new()),
            ("ReadHost".to_string(), false, vec![kept.to_string()]),
        ];
        // An API key owns nothing, and is given nothing for what it owns.
        of_host.retain(|(name, ..)| read != "of the key" || name != "DeleteHost");
        assert_eq!(added, of_host, "{read}");
    }
    Ok(())
}
