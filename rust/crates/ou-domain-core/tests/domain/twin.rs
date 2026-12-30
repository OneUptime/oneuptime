//! The store every behaviour test runs against: memory in the `domain`
//! binary, Node's tables in a database of the test's own in
//! `domain_on_postgres` (with `OU_TEST_PG_URL`; memory without it, unless
//! `OU_TEST_REQUIRE_SERVICES=1`).
//!
//! A test's database is one of a few kept on the test server for these tests
//! (`ou_twin_core_<baseline>_<n>`, copied once from the baseline's template
//! and kept for the next run, as the template is): a test takes one under an
//! advisory lock, clears what the test before it wrote, and frees it when it
//! ends. Copying the baseline for each of some three hundred tests would make
//! every one wait on a checkpoint of the whole server. A test that finds
//! none free for a while (one holding a database while it waits for a
//! second, as a test with two fixtures does, could otherwise wait on
//! another doing the same) gets a copy of its own, dropped when it ends.
//! Drop the kept ones with `DROP DATABASE` like any other once no test runs.
//!
//! On PostgreSQL what a test seeds is written as Node writes it, before the
//! store is next read: through `PgCoreStore` where it writes that record,
//! else by the statements below. A record field Node keeps in no table (a
//! project's invoices, which are Stripe's, say) is kept here, from what was
//! last written, and laid over what the database answers, so a test reads
//! back what it seeded there as it does in memory. The areas whose
//! PostgreSQL store is still to come are kept in memory on both; a record
//! of an area on PostgreSQL that names one of theirs (a monitor's network
//! device, a packet capture's file) keeps that name here too, as no row
//! holds what it names.

use chrono::{DateTime, Utc};
use ou_db_pg::product_usage::ProductUsage;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{
    AccountChange, ApiKeyRecord, CoreDomainConfig, DomainError, GlobalConfigState,
    GlobalConfigStore, InMemoryCoreStore, LegacyChecklistCounts, MemberOnboardingState,
    PasswordRehash, ProfilePicture, ProjectPlanLimits, ProjectRecord, ProjectStore,
    ProjectWelcomeChecklistRow, ServerEmailLogEntry, SettingsChange, TeamMemberRecord, TeamRecord,
    UserRecord, UserStore, UserTotpAuthenticator, WelcomeChecklistMutation,
};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgConnection, PgPool};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How many databases the tests on PostgreSQL take turns at.
const LEASED_DATABASES: u32 = 16;

/// How long a test waits for one of them to come free before it makes a
/// copy of its own, in seconds.
const LEASE_WAIT_SECONDS: u64 = 30;

/// How long making a database may take, in seconds.
const COPY_WAIT_SECONDS: u64 = 240;

/// Every table the store and the seeds write, rows that refer to others
/// first: what a test leaves behind.
const WRITTEN_TABLES: &[&str] = &[
    "ServerEmailLog",
    "AlertSeverity",
    "UserNotificationRule",
    "UserNotificationSetting",
    "UserEmail",
    "UserSMS",
    "UserCall",
    "UserWhatsApp",
    "UserIncomingCallNumber",
    "UserTelegram",
    "UserSlack",
    "UserMicrosoftTeams",
    "UserMattermost",
    "UserWebhook",
    "UserPush",
    "CustomNotificationChannel",
    "StatusPageDomain",
    "DashboardDomain",
    "FormDomain",
    "Domain",
    "StatusPage",
    "Dashboard",
    "Form",
    "IncidentStateTimeline",
    "Incident",
    "IncidentState",
    "IncidentSeverity",
    "AlertStateTimeline",
    "Alert",
    "AlertState",
    "IncidentCustomField",
    "AlertCustomField",
    "ScheduledMaintenanceCustomField",
    "MonitorCustomField",
    "StatusPageCustomField",
    "OnCallDutyPolicyCustomField",
    "TeamCustomField",
    "TeamMemberCustomField",
    "InventoryItemCustomField",
    "SecurityCaseCustomField",
    "ServiceCustomField",
    "AcmeChallenge",
    "AcmeCertificate",
    "ShownImage",
    "AIAgentTaskPullRequest",
    "AIRun",
    "CodeRepository",
    "MonitorStatusTimeline",
    "MonitorProbe",
    "MonitorLabel",
    "MonitorGroupResource",
    "MonitorGroupLabel",
    "MonitorTemplateLabel",
    "MonitorTemplateChange",
    "NetworkDeviceAutoImportRule",
    "NetworkDeviceNamingRuleSite",
    "NetworkDeviceNamingRule",
    "NetworkSiteAssignmentRule",
    "NetworkSiteLink",
    "NetworkControllerConnection",
    "KubernetesAiAgent",
    "KubernetesCluster",
    "ResourceAiAgent",
    "CloudResourceLabel",
    "CloudResource",
    "CloudConnection",
    "OpenStackProjectNotice",
    "OpenStackCloud",
    "HostLogSession",
    "Host",
    "NetworkDeviceDiscoveryImport",
    "NetworkDeviceDiscoveryScan",
    "NetworkTopologySuppression",
    "NetworkEndpoint",
    "NetworkDeviceLink",
    "NetworkDevice",
    "ScheduledMaintenanceNetworkSite",
    "ScheduledMaintenance",
    "ScheduledMaintenanceState",
    "NetworkSite",
    "PacketCapture",
    "MonitorGroup",
    "Monitor",
    "MonitorTemplate",
    "MonitorStatus",
    "Probe",
    "ApiKeyPermissionLabel",
    "ApiKeyPermission",
    "Label",
    "TeamMember",
    "Team",
    "ProjectUserPreference",
    "ProjectSSO",
    "ProjectOIDC",
    "ProjectCallSMSConfig",
    "BillingInvoice",
    "DeletedProject",
    "ApiKey",
    "UserSession",
    "UserTotpAuth",
    "UserTwoFactorBackupCode",
    "UserWebAuthn",
    "EmailVerificationToken",
    "Project",
    "User",
    "File",
];

/// The first key of the advisory locks the databases are taken under, so
/// they share no key with another lock.
const LEASE_LOCK_CLASS: i32 = 0x0754_7769;

/// A database taken for the test that holds this; dropping it frees the
/// database for the next test, or drops the test's own copy.
enum Lease {
    Kept {
        name: String,
        _release: std::sync::mpsc::Sender<()>,
    },
    Copy(TestPgDatabase),
}

/// What the thread that takes a database hands the test.
enum Taken {
    Kept(String),
    Copy(TestPgDatabase),
}

/// The session the fixture signs `user` in with: the first one `user` is
/// seeded with on PostgreSQL.
pub fn session_of(user: &str) -> String {
    format!("5e551010{}", user.get(8..).unwrap_or_default())
}

/// A record written before the store was next read.
enum Seed {
    GlobalConfig(GlobalConfigState),
    User(UserRecord),
    Project(Box<ProjectRecord>),
    ApiKey(ApiKeyRecord),
    /// An allow of an API key's: its key, the key's project, the permission and its labels.
    ApiKeyAllow(ApiKeyAllowSeed),
    Team(TeamRecord),
    TeamMember(TeamMemberRecord),
    Monitors(monitors::MonitorSeed),
    Channels(channels::ChannelSeed),
    Settings(settings::SettingsSeed),
    Network(network::NetworkSeed),
}

impl Seed {
    /// Rows a row refers to are written first.
    const fn rank(&self) -> u8 {
        match self {
            Self::GlobalConfig(_) => 0,
            Self::User(_) => 1,
            Self::Project(_) => 2,
            Self::ApiKey(_) | Self::Team(_) => 3,
            Self::TeamMember(_) | Self::ApiKeyAllow(_) => 4,
            Self::Monitors(seed) => seed.rank(),
            Self::Channels(seed) => seed.rank(),
            Self::Settings(seed) => seed.rank(),
            Self::Network(seed) => seed.rank(),
        }
    }
}

/// What a test last wrote of each record, for the fields Node keeps in no
/// table.
#[derive(Default)]
struct Written {
    projects: HashMap<String, ProjectRecord>,
    users: HashMap<String, UserRecord>,
    members: HashMap<String, TeamMemberRecord>,
    monitors: monitors::MonitorsWritten,
    settings: settings::SettingsWritten,
    network: network::NetworkWritten,
}

struct Postgres {
    database: tokio::sync::OnceCell<Option<(Lease, PgCoreStore)>>,
    pending: Mutex<Vec<Seed>>,
    flushing: tokio::sync::Mutex<()>,
    written: Mutex<Written>,
}

/// Memory, or Node's tables.
pub struct TwinStore {
    memory: InMemoryCoreStore,
    postgres: Option<Postgres>,
    /// Whether a password hashed again fails to be stored.
    rehash_fails: AtomicBool,
}

impl std::fmt::Debug for TwinStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TwinStore").finish_non_exhaustive()
    }
}

fn key(id: &str) -> String {
    id.trim().to_ascii_lowercase()
}

impl TwinStore {
    pub fn new(on_postgres: bool) -> Self {
        Self {
            memory: InMemoryCoreStore::new(),
            postgres: on_postgres.then(|| Postgres {
                database: tokio::sync::OnceCell::new(),
                pending: Mutex::new(Vec::new()),
                flushing: tokio::sync::Mutex::new(()),
                written: Mutex::new(Written::default()),
            }),
            rehash_fails: AtomicBool::new(false),
        }
    }

    /// From now on, a password hashed again fails to be stored, as it would
    /// with the database out of reach.
    pub fn fail_password_rehash(&self) {
        self.rehash_fails.store(true, Ordering::SeqCst);
    }

    /// The memory every area still kept there reads and writes.
    pub fn memory(&self) -> &InMemoryCoreStore {
        &self.memory
    }

    fn seed(&self, seed: Seed) {
        let Some(postgres) = &self.postgres else {
            return seed_memory(&self.memory, seed);
        };
        let mut written = postgres.written.lock();
        match &seed {
            Seed::GlobalConfig(_) => {}
            Seed::User(user) => {
                written.users.insert(key(&user.id), user.clone());
            }
            Seed::Project(project) => {
                written
                    .projects
                    .insert(key(&project.id), project.as_ref().clone());
            }
            Seed::TeamMember(member) => {
                written.members.insert(key(&member.id), member.clone());
            }
            Seed::Monitors(seed) => seed.note(&mut written.monitors),
            Seed::Settings(seed) => seed.note(&mut written.settings),
            Seed::Network(seed) => seed.note(&mut written.network),
            Seed::ApiKey(_) | Seed::ApiKeyAllow(_) | Seed::Team(_) | Seed::Channels(_) => {}
        }
        postgres.pending.lock().push(seed);
    }

    /// The PostgreSQL store, with what was seeded written to it; `None` in
    /// memory.
    async fn pg(&self) -> Result<Option<&PgCoreStore>, DomainError> {
        let Some(postgres) = &self.postgres else {
            return Ok(None);
        };
        let slot = postgres.database.get_or_try_init(open_database).await?;
        let _flushing = postgres.flushing.lock().await;
        let mut seeds = std::mem::take(&mut *postgres.pending.lock());
        seeds.sort_by_key(|seed| seed.rank());
        let Some((_, store)) = slot else {
            for seed in seeds {
                seed_memory(&self.memory, seed);
            }
            return Ok(None);
        };
        for seed in seeds {
            // A record whose IDs are not UUIDs, or that names a row that is
            // not there, cannot be in Node's tables: it is not there to find.
            match seed_postgres(store, seed).await {
                Ok(()) | Err(DomainError::BadData(_)) => {}
                Err(err) => return Err(err),
            }
        }
        Ok(Some(store))
    }

    fn written(&self) -> Option<parking_lot::MutexGuard<'_, Written>> {
        self.postgres.as_ref().map(|p| p.written.lock())
    }

    fn overlay_project(&self, mut project: ProjectRecord) -> ProjectRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.projects.get(&key(&project.id)).cloned())
        {
            project.is_yearly = seeded.is_yearly;
            project.auto_recharge_state = seeded.auto_recharge_state;
            project.can_send_email = seeded.can_send_email;
            project.can_send_sms = seeded.can_send_sms;
            project.can_send_call = seeded.can_send_call;
            project.can_send_whatsapp = seeded.can_send_whatsapp;
            project.invoices = seeded.invoices;
            project.retention.scheduled_maintenance_days =
                seeded.retention.scheduled_maintenance_days;
            project.retention.server_max_days = seeded.retention.server_max_days;
            project.retention.eligible_incidents = seeded.retention.eligible_incidents;
            project.retention.eligible_alerts = seeded.retention.eligible_alerts;
            project.telemetry_limits = seeded.telemetry_limits;
        }
        project
    }

    fn overlay_user(&self, mut user: UserRecord) -> UserRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.users.get(&key(&user.id)).cloned())
        {
            user.is_two_factor_auth_required = seeded.is_two_factor_auth_required;
            user.reduce_routine_emails = user.reduce_routine_emails || seeded.reduce_routine_emails;
            user.has_local_sign_in = seeded.has_local_sign_in;
        }
        user
    }

    fn overlay_member(&self, mut member: TeamMemberRecord) -> TeamMemberRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.members.get(&key(&member.id)).cloned())
        {
            member.has_signed_up = seeded.has_signed_up;
            member.invitation_email_sent = seeded.invitation_email_sent;
            member.invitation_token = seeded.invitation_token;
        }
        member
    }

    pub fn insert_project(&self, project: ProjectRecord) {
        self.seed(Seed::Project(Box::new(project)));
    }

    /// The PostgreSQL database the twin writes to, with what was seeded
    /// written to it; `None` in memory.
    pub async fn postgres_pool(&self) -> Result<Option<PgPool>, DomainError> {
        Ok(self
            .pg()
            .await?
            .and_then(|pg| ou_domain_core::NetworkInventoryStore::pg_pool(pg).cloned()))
    }

    /// Whose sign-up the registration token `token` is good for: the account's ID, its address,
    /// and until when (epoch ms).
    pub async fn registration_token(
        &self,
        token: &str,
    ) -> Result<Option<(String, String, i64)>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return Ok(self.memory.registration_token(token));
        };
        let kept: Option<(Uuid, String, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "userId", "email", "expires" FROM "EmailVerificationToken"
               WHERE "token" = $1::uuid"#,
        )
        .bind(token)
        .fetch_optional(pg.pool())
        .await
        .map_err(|error| DomainError::BadData(error.to_string()))?;
        Ok(
            kept.map(|(user, email, expires)| {
                (user.to_string(), email, expires.timestamp_millis())
            }),
        )
    }
    /// Sets what the project `project_id`'s plan holds it to, in Node's
    /// columns on PostgreSQL.
    pub async fn set_project_plan_limits(
        &self,
        project_id: &str,
        limits: ProjectPlanLimits,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            self.memory.set_project_plan_limits(project_id, limits);
            return Ok(());
        };
        let limit = limits
            .active_monitors_limit
            .map(i32::try_from)
            .transpose()
            .map_err(|e| DomainError::BadData(e.to_string()))?;
        sqlx::query(
            r#"UPDATE "Project" SET "paymentProviderPlanId" = $1, "activeMonitorsLimit" = $2
               WHERE "_id" = $3"#,
        )
        .bind(limits.payment_provider_plan_id)
        .bind(limit)
        .bind(Uuid::parse_str(project_id).map_err(|e| DomainError::BadData(e.to_string()))?)
        .execute(pg.pool())
        .await
        .map_err(sql)?;
        Ok(())
    }

    pub fn insert_team(&self, team: TeamRecord) {
        self.seed(Seed::Team(team));
    }

    pub fn insert_team_member(&self, member: TeamMemberRecord) {
        self.seed(Seed::TeamMember(member));
    }

    pub fn insert_user(&self, user: UserRecord) {
        self.seed(Seed::User(user));
    }

    pub fn insert_global_config(&self, cfg: GlobalConfigState) {
        self.seed(Seed::GlobalConfig(cfg));
    }

    pub fn insert_api_key(&self, key: ApiKeyRecord) {
        self.seed(Seed::ApiKey(key));
    }

    /// Gives the API key `key` of `project` an allow of `permission` at `labels` (none: the
    /// whole project), as its own permission row - with its labels' rows on PostgreSQL.
    pub fn insert_api_key_allow(
        &self,
        key: &str,
        project: &str,
        permission: &str,
        labels: &[&str],
    ) {
        self.seed(Seed::ApiKeyAllow(ApiKeyAllowSeed {
            api_key_id: key.to_string(),
            project_id: project.to_string(),
            permission: permission.to_string(),
            labels: labels.iter().map(|label| (*label).to_string()).collect(),
        }));
    }

    /// Signs `user` in to the session `session_id` too. In memory no session needs a row.
    pub async fn open_session(&self, user: &str, session_id: &str) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return Ok(());
        };
        let id = |id: &str| Uuid::parse_str(id).map_err(|e| DomainError::BadData(e.to_string()));
        insert_session(pg.pool(), id(user)?, id(session_id)?).await
    }

    /// Whether the session `session_id` has been ended.
    pub async fn is_session_revoked(&self, session_id: &str) -> Result<bool, DomainError> {
        let Some(pg) = self.pg().await? else {
            return Ok(self.memory.is_session_revoked(session_id));
        };
        let Ok(id) = Uuid::parse_str(session_id) else {
            return Ok(false);
        };
        let revoked: Option<bool> =
            sqlx::query_scalar(r#"SELECT "isRevoked" FROM "UserSession" WHERE "_id" = $1"#)
                .bind(id)
                .fetch_optional(pg.pool())
                .await
                .map_err(|e| DomainError::Internal(e.to_string()))?;
        Ok(revoked.unwrap_or(false))
    }
}

fn fixture_failed(err: impl std::fmt::Display) -> DomainError {
    DomainError::Internal(format!("test database: {err}"))
}

/// The test's own database, or `None` to run in memory: one of the kept
/// databases, cleared of what the test before wrote, the server's settings
/// as a new store holds them.
async fn open_database() -> Result<Option<(Lease, PgCoreStore)>, DomainError> {
    let Some(admin_url) =
        ou_testkit::service_url(ou_testkit::PG_URL_VAR).map_err(fixture_failed)?
    else {
        return Ok(None);
    };
    let url = admin_url.clone();
    let lease = tokio::task::spawn_blocking(move || take_lease(url))
        .await
        .map_err(fixture_failed)??;
    let pool = match &lease {
        Lease::Kept { name, .. } => {
            let options = PgConnectOptions::from_str(&admin_url)
                .map_err(fixture_failed)?
                .database(name);
            let pool = PgPoolOptions::new()
                .max_connections(4)
                .connect_with(options)
                .await
                .map_err(fixture_failed)?;
            clear(&pool, baseline_settings()?)
                .await
                .map_err(fixture_failed)?;
            pool
        }
        Lease::Copy(db) => db.connect().await.map_err(fixture_failed)?,
    };
    let store = PgCoreStore::new(pool).with_encryption_secret(&encryption_secret());
    store
        .set_global_config(GlobalConfigState::default())
        .await?;
    Ok(Some((lease, store)))
}

/// The server's settings row (`GlobalConfig`) as a copy of the baseline
/// holds it, but for its `instanceId` and timestamps.
fn baseline_settings() -> Result<&'static Value, DomainError> {
    Ok(ou_db_pg::Baseline::embedded()
        .map_err(fixture_failed)?
        .global_config())
}

/// Deletes what a test wrote, and puts the server's settings row back as
/// `settings` has it, keeping the installation's `instanceId`: a test also
/// writes columns of that row which `set_global_config` leaves as they are
/// (the update check's, a mail server's), and the next test here would read
/// them. Its foreign keys are not followed while it goes
/// (`session_replication_role`), as every table that could refer to a
/// project or a person - hundreds - would be visited for each row; where
/// that cannot be turned off, they are.
async fn clear(pool: &PgPool, settings: &Value) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let unchecked = sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .is_ok();
    if !unchecked {
        tx.rollback().await?;
        tx = pool.begin().await?;
    }
    for table in WRITTEN_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!(r#"DELETE FROM "{table}""#)))
            .execute(&mut *tx)
            .await?;
    }
    let instance: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "instanceId" FROM "GlobalConfig" WHERE "_id" = $1"#)
            .bind(Uuid::nil())
            .fetch_optional(&mut *tx)
            .await?
            .flatten();
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&mut *tx)
        .await?;
    // As `oneuptime migrate` writes it into a new database, where a column that a migration adds
    // after it has its default.
    let columns = settings
        .as_object()
        .into_iter()
        .flat_map(|row| row.keys().map(String::as_str))
        .chain(["instanceId", "createdAt", "updatedAt"])
        .map(|column| format!("\"{column}\""))
        .collect::<Vec<_>>()
        .join(", ");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "GlobalConfig" ({columns})
           SELECT {columns} FROM jsonb_populate_record(NULL::"GlobalConfig",
               $1::jsonb || jsonb_build_object('instanceId', COALESCE($2, gen_random_uuid()),
                                               'createdAt', now(),
                                               'updatedAt', now()))"#
    )))
    .bind(settings)
    .bind(instance)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Takes one of the kept databases, on a thread of its own whose session
/// holds its lock until the lease is dropped, or a copy of the test's own.
/// Waits a bounded while.
fn take_lease(admin_url: String) -> Result<Lease, DomainError> {
    let (taken_tx, taken_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(err) => {
                let _ = taken_tx.send(Err(fixture_failed(err)));
                return;
            }
        };
        runtime.block_on(async move {
            match acquire(&admin_url).await {
                Ok(Some((admin, name))) => {
                    if taken_tx.send(Ok(Taken::Kept(name))).is_ok() {
                        // Until the lease is dropped, or its test's process ends.
                        let _ = release_rx.recv();
                    }
                    let _ = admin.close().await;
                }
                Ok(None) => {
                    let copy = ou_db_pg::testing::fresh_database()
                        .await
                        .map_err(fixture_failed)
                        .and_then(|db| db.ok_or_else(|| fixture_failed("no test server")));
                    let _ = taken_tx.send(copy.map(Taken::Copy));
                }
                Err(err) => {
                    let _ = taken_tx.send(Err(err));
                }
            }
        });
    });
    let taken = taken_rx
        .recv_timeout(Duration::from_secs(LEASE_WAIT_SECONDS + COPY_WAIT_SECONDS))
        .map_err(fixture_failed)??;
    Ok(match taken {
        Taken::Kept(name) => Lease::Kept {
            name,
            _release: release_tx,
        },
        Taken::Copy(db) => Lease::Copy(db),
    })
}

/// A kept database nobody holds, made from the baseline's template the
/// first time, and the session that holds it; `None` when none came free in
/// `LEASE_WAIT_SECONDS`.
async fn acquire(admin_url: &str) -> Result<Option<(PgConnection, String)>, DomainError> {
    let template = ou_db_pg::testing::baseline_template(admin_url)
        .await
        .map_err(fixture_failed)?;
    let baseline = template.trim_start_matches("ou_tpl_").to_string();
    let mut admin = PgConnection::connect(admin_url)
        .await
        .map_err(fixture_failed)?;
    let deadline = Instant::now() + Duration::from_secs(LEASE_WAIT_SECONDS);
    loop {
        for slot in 0..LEASED_DATABASES {
            let name = format!("ou_twin_core_{baseline}_{slot}");
            let taken: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext($2))")
                .bind(LEASE_LOCK_CLASS)
                .bind(&name)
                .fetch_one(&mut admin)
                .await
                .map_err(fixture_failed)?;
            if !taken {
                continue;
            }
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
                    .bind(&name)
                    .fetch_one(&mut admin)
                    .await
                    .map_err(fixture_failed)?;
            if !exists {
                copy_template(admin_url, &template, &name).await?;
            }
            return Ok(Some((admin, name)));
        }
        if Instant::now() >= deadline {
            let _ = admin.close().await;
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// `name`, made a copy of `template`; tried again while another session
/// copies the template, for a bounded while.
async fn copy_template(admin_url: &str, template: &str, name: &str) -> Result<(), DomainError> {
    let statement = format!(
        "CREATE DATABASE {} TEMPLATE {} STRATEGY WAL_LOG",
        ou_testkit::quote_pg_ident(name),
        ou_testkit::quote_pg_ident(template)
    );
    let deadline = Instant::now() + Duration::from_secs(COPY_WAIT_SECONDS);
    loop {
        match ou_testkit::execute_admin(admin_url, &statement).await {
            Ok(()) => return Ok(()),
            Err(err)
                if err.to_string().contains("is being accessed by other users")
                    && Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            Err(err) => return Err(fixture_failed(err)),
        }
    }
}

fn seed_memory(memory: &InMemoryCoreStore, seed: Seed) {
    match seed {
        Seed::GlobalConfig(cfg) => memory.insert_global_config(cfg),
        Seed::User(user) => memory.insert_user(user),
        Seed::Project(project) => memory.insert_project(*project),
        Seed::ApiKey(key) => memory.insert_api_key(key),
        Seed::ApiKeyAllow(allow) => {
            let labels: Vec<&str> = allow.labels.iter().map(String::as_str).collect();
            memory.insert_api_key_allow(&allow.api_key_id, &allow.permission, &labels);
        }
        Seed::Team(team) => memory.insert_team(team),
        Seed::TeamMember(member) => memory.insert_team_member(member),
        Seed::Monitors(seed) => seed.into_memory(memory),
        Seed::Channels(seed) => seed.into_memory(memory),
        Seed::Settings(seed) => seed.into_memory(memory),
        Seed::Network(seed) => seed.into_memory(memory),
    }
}

fn sql(err: sqlx::Error) -> DomainError {
    DomainError::Internal(format!("seeding: {err}"))
}

/// An allow of an API key's, as a test seeds it.
#[derive(Debug, Clone)]
struct ApiKeyAllowSeed {
    api_key_id: String,
    project_id: String,
    permission: String,
    labels: Vec<String>,
}

fn uuid_of(id: &str) -> Result<Uuid, DomainError> {
    Uuid::parse_str(id).map_err(|err| DomainError::Internal(format!("seeding {id}: {err}")))
}

/// An allow of an API key's, as Node writes one: its row, and a row of each of its labels,
/// each label written first when the project holds none of that id.
async fn seed_api_key_allow(pool: &PgPool, allow: &ApiKeyAllowSeed) -> Result<(), DomainError> {
    let (key, project) = (uuid_of(&allow.api_key_id)?, uuid_of(&allow.project_id)?);
    let row = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermission" ("_id", "version", "apiKeyId", "projectId", "permission", "isBlockPermission")
           VALUES ($1, 1, $2, $3, $4, false)"#,
    )
    .bind(row)
    .bind(key)
    .bind(project)
    .bind(&allow.permission)
    .execute(pool)
    .await
    .map_err(sql)?;
    for label in &allow.labels {
        let label = uuid_of(label)?;
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2, $3, $3, '#000000') ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(label)
        .bind(project)
        .bind(format!("label-{}", label.simple()))
        .execute(pool)
        .await
        .map_err(sql)?;
        sqlx::query(
            r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(row)
        .bind(label)
        .execute(pool)
        .await
        .map_err(sql)?;
    }
    Ok(())
}

async fn seed_postgres(store: &PgCoreStore, seed: Seed) -> Result<(), DomainError> {
    match seed {
        Seed::GlobalConfig(cfg) => seed_global_config(store, cfg).await,
        Seed::User(user) => {
            let sessions = user.sessions_without_sso;
            let id = key(&user.id);
            // The store reads the language that somebody chose, and leaves writing it to them.
            let language = user.language.clone();
            store.upsert_user(user).await?;
            sqlx::query(r#"UPDATE "User" SET "language" = $2 WHERE "_id" = $1"#)
                .bind(uuid_of(&id)?)
                .bind(language)
                .execute(store.pool())
                .await
                .map_err(sql)?;
            seed_sessions(store.pool(), &id, sessions).await
        }
        Seed::Project(project) => {
            let project = *project;
            let id = key(&project.id);
            let deleted = project.is_deleted;
            let providers = (
                project.sso_providers.clone(),
                project.oidc_providers.clone(),
            );
            store.upsert_project(project).await?;
            if deleted {
                return Ok(());
            }
            seed_providers(store.pool(), &id, &providers.0, false).await?;
            seed_providers(store.pool(), &id, &providers.1, true).await
        }
        Seed::ApiKey(key) => store.upsert_api_key(key).await,
        Seed::ApiKeyAllow(allow) => seed_api_key_allow(store.pool(), &allow).await,
        Seed::Team(team) => seed_team(store.pool(), &team).await,
        Seed::TeamMember(member) => store.upsert_team_member(member).await,
        Seed::Monitors(seed) => seed.into_postgres(store).await,
        Seed::Channels(seed) => seed.into_postgres(store, &encryption_secret()).await,
        Seed::Settings(seed) => seed.into_postgres(store).await,
        Seed::Network(seed) => seed.into_postgres(store).await,
    }
}

/// Seeds `GlobalConfig` and any test-seeded `ServerEmailLog` rows into real
/// PostgreSQL columns (no overlay needed).
async fn seed_global_config(
    store: &PgCoreStore,
    cfg: GlobalConfigState,
) -> Result<(), DomainError> {
    let email_configured = cfg.email_configured;
    let twilio_configured = cfg.twilio_configured;
    let (whatsapp_set_up, telegram_set_up) = (cfg.whatsapp_set_up, cfg.telegram_set_up);
    let seeded_logs = cfg.email_logs.clone();
    let app_health = (
        cfg.slack_app_health.clone(),
        cfg.microsoft_teams_app_health.clone(),
        cfg.backup_script_last_run.clone(),
    );
    let telegram_bot = cfg.telegram_bot_username.clone();
    // What is wrong with the settings is read out of them: SendGrid is chosen, and lacks its key.
    let problem = cfg.email_set_up_problem.as_deref().unwrap_or_default();
    let without_its_key = problem.starts_with("SendGrid:").then_some("Sendgrid");
    store.set_global_config(cfg).await?;

    // How the Slack and Microsoft Teams apps fare, the last backup run, and
    // what the Telegram bot is called: written by the code that learns them,
    // never with the settings.
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "slackAppHealth" = $2, "microsoftTeamsAppHealth" = $3,
             "backupScriptLastRun" = $4, "telegramBotUsername" = $5
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .bind(&app_health.0)
    .bind(&app_health.1)
    .bind(&app_health.2)
    .bind(&telegram_bot)
    .execute(store.pool())
    .await
    .map_err(sql)?;

    if email_configured {
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET
                 "emailServerType" = 'Custom SMTP',
                 "smtpHost" = 'smtp.oneuptime.test',
                 "smtpPort" = 587,
                 "smtpFromEmail" = 'noreply@oneuptime.test',
                 "smtpFromName" = 'OneUptime'
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .execute(store.pool())
        .await
        .map_err(sql)?;
    } else {
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET
                 "emailServerType" = $2,
                 "smtpHost" = NULL,
                 "smtpPort" = NULL,
                 "smtpFromEmail" = NULL,
                 "smtpFromName" = NULL,
                 "sendgridApiKey" = NULL,
                 "amazonSesAccessKeyId" = NULL,
                 "mailgunApiKey" = NULL,
                 "postmarkServerToken" = NULL,
                 "resendApiKey" = NULL
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .bind(without_its_key)
        .execute(store.pool())
        .await
        .map_err(sql)?;
    }

    if twilio_configured {
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET
                 "callAndSmsProvider" = 'Twilio',
                 "twilioAccountSID" = 'ACtest0000000000000000000000000001',
                 "twilioAuthToken" = 'test-auth-token',
                 "twilioPrimaryPhoneNumber" = '+15550001111'
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .execute(store.pool())
        .await
        .map_err(sql)?;
    } else {
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET
                 "twilioAccountSID" = NULL,
                 "twilioAuthToken" = NULL,
                 "twilioPrimaryPhoneNumber" = NULL,
                 "twilioSecondaryPhoneNumbers" = NULL,
                 "twilioSmsPhoneNumbers" = NULL,
                 "callAndSmsGatewayUrl" = NULL,
                 "smsProvider" = NULL,
                 "callProvider" = NULL
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .execute(store.pool())
        .await
        .map_err(sql)?;
    }

    // What the server's WhatsApp and Telegram are set up with is read from their tokens.
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET
             "metaWhatsAppAccessToken" = CASE WHEN $2 THEN 'test-meta-token' END,
             "metaWhatsAppPhoneNumberId" = CASE WHEN $2 THEN '1065' END,
             "telegramBotToken" = CASE WHEN $3 THEN '123456:test-bot-token' END
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .bind(whatsapp_set_up)
    .bind(telegram_set_up)
    .execute(store.pool())
    .await
    .map_err(sql)?;

    if !seeded_logs.is_empty() {
        sqlx::query(r#"DELETE FROM "ServerEmailLog""#)
            .execute(store.pool())
            .await
            .map_err(sql)?;
        for (idx, log) in seeded_logs.iter().enumerate() {
            let Some(obj) = log.as_object() else {
                continue;
            };
            let id = obj
                .get("id")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .unwrap_or_else(Uuid::new_v4);
            let to_email = obj
                .get("toEmail")
                .or_else(|| obj.get("to"))
                .and_then(Value::as_str)
                .unwrap_or("ops@acme.test");
            let raw_status = obj
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("Success");
            let db_status = if raw_status.eq_ignore_ascii_case("failed")
                || raw_status.eq_ignore_ascii_case("error")
            {
                "Error"
            } else {
                "Success"
            };
            let subject = obj.get("subject").and_then(Value::as_str);
            let template_type = obj
                .get("templateType")
                .or_else(|| obj.get("templateName"))
                .and_then(Value::as_str);
            let status_message = obj.get("statusMessage").and_then(Value::as_str);
            let project_id = obj
                .get("projectId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            // Keep seeded entries ordered as given (first = newest).
            let created_offset_secs = i64::try_from(idx).unwrap_or(0);
            sqlx::query(
                r#"INSERT INTO "ServerEmailLog"
                   ("_id", "toEmail", "subject", "templateType", "status", "statusMessage",
                    "projectId", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, 1,
                           now() - make_interval(secs => $8), now())"#,
            )
            .bind(id)
            .bind(to_email)
            .bind(subject)
            .bind(template_type)
            .bind(db_status)
            .bind(status_message)
            .bind(project_id)
            .bind(created_offset_secs as f64)
            .execute(store.pool())
            .await
            .map_err(sql)?;
        }
    }
    Ok(())
}

/// The secret the fixture's server encrypts with, which the store reads what
/// Node encrypts at rest with.
fn encryption_secret() -> String {
    CoreDomainConfig::default().encryption_secret
}

/// `user`'s live sessions made with a password, as ou-auth's
/// `create_session` writes them, until there are `count`: the first is the
/// one the fixture signs them in with.
async fn seed_sessions(pool: &PgPool, user: &str, count: u32) -> Result<(), DomainError> {
    let user_id = Uuid::parse_str(user).map_err(|e| DomainError::BadData(e.to_string()))?;
    let live: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserSession" WHERE "userId" = $1 AND "isRevoked" = false"#,
    )
    .bind(user_id)
    .fetch_one(pool)
    .await
    .map_err(sql)?;
    let first =
        Uuid::parse_str(&session_of(user)).map_err(|e| DomainError::BadData(e.to_string()))?;
    let mut first_made: bool =
        sqlx::query_scalar(r#"SELECT EXISTS (SELECT 1 FROM "UserSession" WHERE "_id" = $1)"#)
            .bind(first)
            .fetch_one(pool)
            .await
            .map_err(sql)?;
    for _ in live..i64::from(count) {
        let id = if first_made { Uuid::new_v4() } else { first };
        first_made = true;
        insert_session(pool, user_id, id).await?;
    }
    Ok(())
}

/// The session `id` of `user_id`, made with a password, unless there is one.
async fn insert_session(pool: &PgPool, user_id: Uuid, id: Uuid) -> Result<(), DomainError> {
    sqlx::query(
        r#"INSERT INTO "UserSession" ("_id", "userId", "refreshToken", "refreshTokenExpiresAt",
           "isRevoked", "additionalInfo", "version", "createdByActorType", "createdAt",
           "updatedAt") VALUES ($1, $2, $3, now() + interval '30 days', false,
           '{"isGlobalLogin": true}'::jsonb, 1, 'System', now(), now())
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(id)
    .bind(user_id)
    .bind(Uuid::new_v4().simple().to_string())
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

/// A team as `TeamService` writes one.
async fn seed_team(pool: &PgPool, team: &TeamRecord) -> Result<(), DomainError> {
    let id = Uuid::parse_str(&team.id).map_err(|e| DomainError::BadData(e.to_string()))?;
    let project =
        Uuid::parse_str(&team.project_id).map_err(|e| DomainError::BadData(e.to_string()))?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "shouldHaveAtLeastOneMember",
           "isPermissionsEditable", "isTeamDeleteable", "isTeamEditable", "version",
           "createdAt", "updatedAt") VALUES ($1, $2, $3, $4, $5, true, true, true, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
           "shouldHaveAtLeastOneMember" = EXCLUDED."shouldHaveAtLeastOneMember""#,
    )
    .bind(id)
    .bind(project)
    .bind(team.name.clone())
    .bind(ou_db_pg::Slug::get_slug(&team.name, Some(100)))
    .bind(team.should_have_at_least_one_member)
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

/// A project's SSO (or OIDC) providers, as their CRUD writes them.
async fn seed_providers(
    pool: &PgPool,
    project: &str,
    providers: &[Value],
    oidc: bool,
) -> Result<(), DomainError> {
    let project = Uuid::parse_str(project).map_err(|e| DomainError::BadData(e.to_string()))?;
    // A project's record holds the newest first.
    for (age, provider) in (0_i32..).zip(providers) {
        let id = provider
            .get("_id")
            .or_else(|| provider.get("id"))
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .unwrap_or_else(Uuid::new_v4);
        let name = provider
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Provider")
            .to_string();
        let description = provider
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let enabled = provider
            .get("isEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let statement = if oidc {
            r#"INSERT INTO "ProjectOIDC" ("_id", "projectId", "name", "description", "isEnabled",
               "discoveryURL", "issuerURL", "clientId", "clientSecret", "scopes", "emailClaimName",
               "nameClaimName", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, 'https://idp.test/.well-known/openid-configuration',
               'https://idp.test', 'client', 'secret', 'openid email profile', 'email', 'name', 1,
               now() - make_interval(mins => $6), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
               "description" = EXCLUDED."description", "isEnabled" = EXCLUDED."isEnabled""#
        } else {
            r#"INSERT INTO "ProjectSSO" ("_id", "projectId", "name", "description", "isEnabled",
               "signatureMethod", "digestMethod", "signOnURL", "issuerURL", "publicCertificate",
               "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, 'RSA-SHA256', 'SHA256', 'https://idp.test/sso',
               'https://idp.test', 'certificate', 1, now() - make_interval(mins => $6), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
               "description" = EXCLUDED."description", "isEnabled" = EXCLUDED."isEnabled""#
        };
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(description)
            .bind(enabled)
            .bind(age)
            .execute(pool)
            .await
            .map_err(sql)?;
    }
    Ok(())
}

#[async_trait::async_trait]
impl ProjectStore for TwinStore {
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_project(project_id).await;
        };
        Ok(pg
            .get_project(project_id)
            .await?
            .map(|p| self.overlay_project(p)))
    }

    async fn get_project_plan_limits(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectPlanLimits>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_project_plan_limits(project_id).await;
        };
        pg.get_project_plan_limits(project_id).await
    }

    async fn upsert_project(&self, project: ProjectRecord) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.upsert_project(project).await;
        };
        if let Some(mut written) = self.written() {
            written.projects.insert(key(&project.id), project.clone());
        }
        pg.upsert_project(project).await
    }

    async fn list_projects(&self) -> Result<Vec<ProjectRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.list_projects().await;
        };
        let projects = pg.list_projects().await?;
        Ok(projects
            .into_iter()
            .map(|p| self.overlay_project(p))
            .collect())
    }

    async fn get_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<MemberOnboardingState, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.get_member_onboarding(project_id, user_id).await,
            None => self.memory.get_member_onboarding(project_id, user_id).await,
        }
    }

    async fn set_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
        state: MemberOnboardingState,
    ) -> Result<(), DomainError> {
        match self.pg().await? {
            Some(pg) => pg.set_member_onboarding(project_id, user_id, state).await,
            None => {
                self.memory
                    .set_member_onboarding(project_id, user_id, state)
                    .await
            }
        }
    }

    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.get_team(team_id).await,
            None => self.memory.get_team(team_id).await,
        }
    }

    async fn list_teams_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<TeamRecord>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.list_teams_in_project(project_id).await,
            None => self.memory.list_teams_in_project(project_id).await,
        }
    }

    async fn get_team_member(&self, id: &str) -> Result<Option<TeamMemberRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_team_member(id).await;
        };
        Ok(pg
            .get_team_member(id)
            .await?
            .map(|m| self.overlay_member(m)))
    }

    async fn list_team_members_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.list_team_members_in_project(project_id).await;
        };
        let members = pg.list_team_members_in_project(project_id).await?;
        Ok(members
            .into_iter()
            .map(|m| self.overlay_member(m))
            .collect())
    }

    async fn list_team_members_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.list_team_members_for_user(user_id).await;
        };
        let members = pg.list_team_members_for_user(user_id).await?;
        Ok(members
            .into_iter()
            .map(|m| self.overlay_member(m))
            .collect())
    }

    async fn list_all_team_members(&self) -> Result<Vec<TeamMemberRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.list_all_team_members().await;
        };
        let members = pg.list_all_team_members().await?;
        Ok(members
            .into_iter()
            .map(|m| self.overlay_member(m))
            .collect())
    }

    async fn upsert_team_member(&self, member: TeamMemberRecord) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.upsert_team_member(member).await;
        };
        if let Some(mut written) = self.written() {
            written.members.insert(key(&member.id), member.clone());
        }
        pg.upsert_team_member(member).await
    }

    async fn delete_team_member(&self, id: &str) -> Result<bool, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.delete_team_member(id).await,
            None => self.memory.delete_team_member(id).await,
        }
    }

    async fn is_active_project_member(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.is_active_project_member(project_id, user_id).await,
            None => {
                self.memory
                    .is_active_project_member(project_id, user_id)
                    .await
            }
        }
    }

    async fn update_billing_invoice_status(
        &self,
        project_id: &str,
        payment_provider_invoice_id: &str,
        status: &str,
    ) -> Result<(), DomainError> {
        match self.pg().await? {
            Some(pg) => {
                pg.update_billing_invoice_status(project_id, payment_provider_invoice_id, status)
                    .await
            }
            None => {
                self.memory
                    .update_billing_invoice_status(project_id, payment_provider_invoice_id, status)
                    .await
            }
        }
    }

    async fn set_project_balance_and_reset_flags(
        &self,
        project_id: &str,
        balance_type: &str,
        new_balance_cents: i64,
        reset_flags: bool,
    ) -> Result<(), DomainError> {
        match self.pg().await? {
            Some(pg) => {
                pg.set_project_balance_and_reset_flags(
                    project_id,
                    balance_type,
                    new_balance_cents,
                    reset_flags,
                )
                .await
            }
            None => {
                self.memory
                    .set_project_balance_and_reset_flags(
                        project_id,
                        balance_type,
                        new_balance_cents,
                        reset_flags,
                    )
                    .await
            }
        }
    }

    async fn count_due_resolved_records(
        &self,
        project_id: &str,
        kind: &str,
        retention_in_days: i64,
        keep_completed_postmortem: bool,
        keep_postmortem_status_ids: &[String],
    ) -> Result<(u64, bool), DomainError> {
        match self.pg().await? {
            Some(pg) => {
                pg.count_due_resolved_records(
                    project_id,
                    kind,
                    retention_in_days,
                    keep_completed_postmortem,
                    keep_postmortem_status_ids,
                )
                .await
            }
            None => {
                self.memory
                    .count_due_resolved_records(
                        project_id,
                        kind,
                        retention_in_days,
                        keep_completed_postmortem,
                        keep_postmortem_status_ids,
                    )
                    .await
            }
        }
    }

    async fn get_project_product_usage(
        &self,
        project_id: &str,
    ) -> Result<ProductUsage, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.get_project_product_usage(project_id).await,
            None => self.memory.get_project_product_usage(project_id).await,
        }
    }

    async fn get_project_welcome_checklist(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectWelcomeChecklistRow>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.get_project_welcome_checklist(project_id).await,
            None => self.memory.get_project_welcome_checklist(project_id).await,
        }
    }

    async fn mutate_project_welcome_checklist(
        &self,
        project_id: &str,
        mutation: WelcomeChecklistMutation,
    ) -> Result<Value, DomainError> {
        match self.pg().await? {
            Some(pg) => {
                pg.mutate_project_welcome_checklist(project_id, mutation)
                    .await
            }
            None => {
                self.memory
                    .mutate_project_welcome_checklist(project_id, mutation)
                    .await
            }
        }
    }

    async fn list_project_milestones(&self, project_id: &str) -> Result<Vec<String>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.list_project_milestones(project_id).await,
            None => self.memory.list_project_milestones(project_id).await,
        }
    }

    async fn read_legacy_checklist_counts(
        &self,
        project_id: &str,
    ) -> Result<LegacyChecklistCounts, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.read_legacy_checklist_counts(project_id).await,
            None => self.memory.read_legacy_checklist_counts(project_id).await,
        }
    }

    async fn has_finished_tool_import(&self, project_id: &str) -> Result<bool, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.has_finished_tool_import(project_id).await,
            None => self.memory.has_finished_tool_import(project_id).await,
        }
    }

    async fn list_policies_that_run(&self, project_id: &str) -> Result<Vec<Uuid>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.list_policies_that_run(project_id).await,
            None => self.memory.list_policies_that_run(project_id).await,
        }
    }

    async fn has_pending_project_invitation(&self, project_id: &str) -> Result<bool, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.has_pending_project_invitation(project_id).await,
            None => self.memory.has_pending_project_invitation(project_id).await,
        }
    }
}

#[async_trait::async_trait]
impl UserStore for TwinStore {
    async fn get_user(&self, user_id: &str) -> Result<Option<UserRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_user(user_id).await;
        };
        Ok(pg.get_user(user_id).await?.map(|u| self.overlay_user(u)))
    }

    async fn profile_picture(&self, user_id: &str) -> Result<Option<ProfilePicture>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.profile_picture(user_id).await,
            None => self.memory.profile_picture(user_id).await,
        }
    }

    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.find_user_by_email(email).await;
        };
        Ok(pg
            .find_user_by_email(email)
            .await?
            .map(|u| self.overlay_user(u)))
    }

    async fn list_users(&self) -> Result<Vec<UserRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.list_users().await;
        };
        let users = pg.list_users().await?;
        Ok(users.into_iter().map(|u| self.overlay_user(u)).collect())
    }

    async fn upsert_user(&self, user: UserRecord) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.upsert_user(user).await;
        };
        if let Some(mut written) = self.written() {
            written.users.insert(key(&user.id), user.clone());
        }
        let (id, sessions) = (key(&user.id), user.sessions_without_sso);
        pg.upsert_user(user).await?;
        // A count of sessions above the live ones is sign-ins that happened.
        seed_sessions(pg.pool(), &id, sessions).await
    }

    async fn change_account(
        &self,
        user_id: &str,
        change: AccountChange<'_>,
    ) -> Result<bool, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.change_account(user_id, change).await;
        };
        // Whether they can sign in on their own is kept here ([`Self::overlay_user`]).
        let has_local_sign_in = match change {
            AccountChange::Password { .. } => Some(true),
            AccountChange::SavedSettingsCleared { .. } => Some(false),
            _ => None,
        };
        let is_changed = pg.change_account(user_id, change).await?;
        if let (true, Some(has), Some(mut written)) =
            (is_changed, has_local_sign_in, self.written())
        {
            if let Some(seeded) = written.users.get_mut(&key(user_id)) {
                seeded.has_local_sign_in = has;
            }
        }
        Ok(is_changed)
    }

    async fn find_totp_authenticator(
        &self,
        authenticator_id: &str,
    ) -> Result<Option<(UserRecord, UserTotpAuthenticator)>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.find_totp_authenticator(authenticator_id).await;
        };
        let found = pg.find_totp_authenticator(authenticator_id).await?;
        Ok(found.map(|(user, app)| (self.overlay_user(user), app)))
    }

    async fn consume_backup_code(
        &self,
        user_id: &str,
        code_hash: &str,
    ) -> Result<bool, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.consume_backup_code(user_id, code_hash).await,
            None => self.memory.consume_backup_code(user_id, code_hash).await,
        }
    }

    async fn set_webauthn_counter(
        &self,
        user_id: &str,
        credential_id: &str,
        counter: u32,
    ) -> Result<(), DomainError> {
        match self.pg().await? {
            Some(pg) => {
                pg.set_webauthn_counter(user_id, credential_id, counter)
                    .await
            }
            None => {
                self.memory
                    .set_webauthn_counter(user_id, credential_id, counter)
                    .await
            }
        }
    }

    async fn revoke_live_session(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<bool, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.revoke_live_session(user_id, session_id).await,
            None => self.memory.revoke_live_session(user_id, session_id).await,
        }
    }

    async fn count_people_with_sessions_without_sso(&self) -> Result<usize, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.count_people_with_sessions_without_sso().await,
            None => self.memory.count_people_with_sessions_without_sso().await,
        }
    }

    async fn end_sessions_without_sso(&self) -> Result<u32, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.end_sessions_without_sso().await,
            None => self.memory.end_sessions_without_sso().await,
        }
    }

    async fn end_user_sessions_without_sso(&self, user_id: &str) -> Result<u32, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.end_user_sessions_without_sso(user_id).await,
            None => self.memory.end_user_sessions_without_sso(user_id).await,
        }
    }

    async fn count_people_with_saved_sign_in_settings(&self) -> Result<usize, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.count_people_with_saved_sign_in_settings().await,
            None => self.memory.count_people_with_saved_sign_in_settings().await,
        }
    }

    async fn list_user_ids_with_saved_sign_in_settings(&self) -> Result<Vec<String>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.list_user_ids_with_saved_sign_in_settings().await,
            None => {
                self.memory
                    .list_user_ids_with_saved_sign_in_settings()
                    .await
            }
        }
    }

    async fn revoke_all_user_sessions(
        &self,
        user_id: &str,
        reason: &str,
    ) -> Result<u32, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.revoke_all_user_sessions(user_id, reason).await,
            None => self.memory.revoke_all_user_sessions(user_id, reason).await,
        }
    }

    async fn save_registration_token(
        &self,
        user_id: &str,
        email: &str,
        token: &str,
        expires_at_ms: i64,
    ) -> Result<(), DomainError> {
        match self.pg().await? {
            Some(pg) => {
                pg.save_registration_token(user_id, email, token, expires_at_ms)
                    .await
            }
            None => {
                self.memory
                    .save_registration_token(user_id, email, token, expires_at_ms)
                    .await
            }
        }
    }

    async fn reduce_routine_emails_for_project(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, DomainError> {
        if let Some(mut written) = self.written() {
            if let Some(u) = written.users.get_mut(&key(user_id)) {
                u.reduce_routine_emails = true;
            }
        }
        match self.pg().await? {
            Some(pg) => {
                pg.reduce_routine_emails_for_project(project_id, user_id)
                    .await
            }
            None => {
                self.memory
                    .reduce_routine_emails_for_project(project_id, user_id)
                    .await
            }
        }
    }

    async fn rehash_password(
        &self,
        user_id: &str,
        rehash: PasswordRehash<'_>,
    ) -> Result<(), DomainError> {
        if self.rehash_fails.load(Ordering::SeqCst) {
            return Err(DomainError::ServiceUnavailable(
                "The password could not be stored.".to_string(),
            ));
        }
        match self.pg().await? {
            Some(pg) => pg.rehash_password(user_id, rehash).await,
            None => self.memory.rehash_password(user_id, rehash).await,
        }
    }

    async fn mark_password_presented(&self, user_id: &str) {
        match self.pg().await {
            Ok(Some(pg)) => pg.mark_password_presented(user_id).await,
            _ => self.memory.mark_password_presented(user_id).await,
        }
    }

    async fn get_api_key(&self, id: &str) -> Result<Option<ApiKeyRecord>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.get_api_key(id).await,
            None => self.memory.get_api_key(id).await,
        }
    }

    async fn upsert_api_key(&self, key: ApiKeyRecord) -> Result<(), DomainError> {
        match self.pg().await? {
            Some(pg) => pg.upsert_api_key(key).await,
            None => self.memory.upsert_api_key(key).await,
        }
    }

    async fn api_key_allow_rows(
        &self,
        api_key_id: &str,
        project_id: &str,
    ) -> Result<Vec<(String, Vec<String>)>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.api_key_allow_rows(api_key_id, project_id).await,
            None => self.memory.api_key_allow_rows(api_key_id, project_id).await,
        }
    }
}

#[async_trait::async_trait]
impl GlobalConfigStore for TwinStore {
    async fn get_global_config(&self) -> Result<GlobalConfigState, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_global_config().await;
        };
        pg.get_global_config().await
    }

    async fn set_global_config(&self, cfg: GlobalConfigState) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.set_global_config(cfg).await;
        };
        seed_global_config(pg, cfg).await
    }

    async fn change_global_config(
        &self,
        change: &mut SettingsChange<'_>,
    ) -> Result<GlobalConfigState, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.change_global_config(change).await,
            None => self.memory.change_global_config(change).await,
        }
    }

    async fn list_server_email_logs(
        &self,
        failed_only: bool,
        skip: u32,
        limit: u32,
    ) -> Result<(Vec<ServerEmailLogEntry>, bool), DomainError> {
        match self.pg().await? {
            Some(pg) => pg.list_server_email_logs(failed_only, skip, limit).await,
            None => {
                self.memory
                    .list_server_email_logs(failed_only, skip, limit)
                    .await
            }
        }
    }

    async fn get_stored_update_check(
        &self,
    ) -> Result<Option<ou_workers::update_check::StoredUpdateCheck>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.get_stored_update_check().await,
            None => self.memory.get_stored_update_check().await,
        }
    }
}

/// A kept database comes to the next test with the server's settings row of
/// a copy of the baseline: the columns of it the test before wrote and
/// `set_global_config` does not (an update check it stored, a mail server
/// it set), are as a new installation has them, and the installation keeps
/// its `instanceId` (#14626).
#[tokio::test]
async fn a_kept_database_forgets_the_server_settings_a_test_wrote(
) -> Result<(), Box<dyn std::error::Error>> {
    // Once, by the binary on PostgreSQL.
    if !crate::ON_POSTGRES {
        return Ok(());
    }
    let Some((_lease, store)) = open_database().await? else {
        return Ok(());
    };
    let pool = store.pool();
    let installation = r#"SELECT "instanceId" FROM "GlobalConfig" WHERE "_id" = $1"#;
    let before: Option<Uuid> = sqlx::query_scalar(installation)
        .bind(Uuid::nil())
        .fetch_one(pool)
        .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "latestReleaseVersion" = '18.9.0',
               "latestReleaseCheckedAt" = now(),
               "securityAdvisories" = '[{"ghsaId": "GHSA-aaaa-bbbb-cccc"}]',
               "updateCheckLastFailure" = 'rate-limited',
               "smtpHost" = 'smtp.example.com',
               "disableSignup" = TRUE,
               "addTeamMembersWithoutInvitation" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;

    clear(pool, baseline_settings()?).await?;

    let row: Value = sqlx::query_scalar(
        r#"SELECT to_jsonb(g) - 'instanceId' - 'createdAt' - 'updatedAt'
           FROM "GlobalConfig" g"#,
    )
    .fetch_one(pool)
    .await?;
    // A column this release's own migrations add after the baseline (such as
    // `addTeamMembersWithoutInvitation`) is not in the baseline's row: a new
    // installation has its default there, and so does a kept database once
    // cleared.
    let mut expected = baseline_settings()?.clone();
    let defaults: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT a.attname::text, pg_get_expr(d.adbin, d.adrelid)
           FROM pg_attribute a
           LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
           WHERE a.attrelid = '"GlobalConfig"'::regclass AND a.attnum > 0 AND NOT a.attisdropped"#,
    )
    .fetch_all(pool)
    .await?;
    for (column, default) in defaults {
        if row.get(&column).is_none() || expected.get(&column).is_some() {
            continue;
        }
        let default = default.as_deref().unwrap_or("NULL::text");
        let value: Option<Value> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT to_jsonb({default})")))
                .fetch_one(pool)
                .await?;
        expected[&column] = value.unwrap_or(Value::Null);
    }
    assert_eq!(row, expected);
    let after: Option<Uuid> = sqlx::query_scalar(installation)
        .bind(Uuid::nil())
        .fetch_one(pool)
        .await?;
    assert!(after.is_some());
    assert_eq!(after, before);
    Ok(())
}

/// A person's notification channels and the server's custom channels on
/// PostgreSQL.
#[path = "twin_channels.rs"]
mod channels;
/// Monitors, probes and packet captures on PostgreSQL.
#[path = "twin_monitors.rs"]
mod monitors;
/// Network inventory, hosts, OpenStack, cloud connections and AI agents on
/// PostgreSQL.
#[path = "twin_network.rs"]
mod network;
/// Stored files, custom fields and domains on PostgreSQL.
#[path = "twin_settings.rs"]
mod settings;
