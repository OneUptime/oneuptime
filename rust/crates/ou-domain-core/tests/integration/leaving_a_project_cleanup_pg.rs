//! What somebody who leaves a project leaves behind in it, whether they leave on their own or are
//! removed (`TeamMemberService`'s delete hook and its leave cleanups): their places in its on-call
//! schedules and policies, what they own, their chat accounts and how they are notified go, each
//! through its own hooks; who is on call is worked out again; what is over stays as it was.

use super::leaving_a_project_pg::{Person, Scene, Server, TestResult, SECRET};
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Utc};
use ou_auth::oidc::SsrfGuardedOidcHttpFetcher;
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::project_sso_confirmation::{
    account_link, check_link, LinkKind, ProjectSsoConfirmationOutcome,
};
use ou_auth::router::{IdentityAppState, IdentityStore as _};
use ou_auth::sso_consent::{AskedConsent, ProviderToConfirm, SAML};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::Outage;
use ou_db_pg::{
    AuditUpdate, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnDelete,
    PermissionRefreshRelay, PgHookRegistry, PgService, PgServiceConfig, RecordingAuditEmitter,
    SqlxPgExecutor,
};
use ou_domain_core::hooks::{
    register_model_hooks_with_deps, CoreHookDeps, TEAM_MEMBER_ONE_MEMBER_REQUIRED_MESSAGE,
};
use ou_model_hooks::{ScheduleRosterRefresher, ScheduleRosterRefresherRelay};
use ou_schema_ir::pg_tables;
use ou_testkit::or_skip;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{AssertSqlSafe, PgConnection, PgPool};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// What was asked of [`Rosters`], and how things stood as it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Asked {
    project: Uuid,
    schedule: Uuid,
    people: Vec<Uuid>,
    /// How many layer places and overrides still put these people on call.
    places_left: i64,
    /// Who the schedule's stored roster named.
    on_roster: Option<Uuid>,
}

/// Works out no roster, but keeps what it was asked.
#[derive(Debug)]
struct Rosters {
    pool: PgPool,
    asked: Mutex<Vec<Asked>>,
}

#[async_trait]
impl ScheduleRosterRefresher for Rosters {
    async fn refresh_schedule(&self, project: Uuid, schedule: Uuid, people: &[Uuid]) {
        let places_left = sqlx::query_scalar(
            r#"SELECT (SELECT COUNT(*) FROM "OnCallDutyPolicyScheduleLayerUser"
                       WHERE "projectId" = $1 AND "userId" = ANY($2))
                    + (SELECT COUNT(*) FROM "OnCallDutyPolicyUserOverride"
                       WHERE "projectId" = $1 AND "endsAt" > now()
                         AND ("overrideUserId" = ANY($2) OR "routeAlertsToUserId" = ANY($2)))"#,
        )
        .bind(project)
        .bind(people)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(-1);
        let on_roster = sqlx::query_scalar(
            r#"SELECT "currentUserIdOnRoster" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
        )
        .bind(schedule)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .flatten();
        self.asked.lock().push(Asked {
            project,
            schedule,
            people: people.to_vec(),
            places_left,
            on_roster,
        });
    }
}

/// The deletes a table's own hooks saw: the table, and how many of its rows each removed.
type SeenDeletes = Arc<Mutex<Vec<(&'static str, usize)>>>;

struct Watching(&'static str, SeenDeletes);

#[async_trait]
impl ModelHooks for Watching {
    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.1.lock().push((self.0, deleted_ids.len()));
        Ok(())
    }
}

/// Lets none of its table's rows go.
struct Refusing;

#[async_trait]
impl ModelHooks for Refusing {
    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        _delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        Err(DbError::BadData("These rows stay.".to_string()))
    }
}

/// A project whose records are written through this crate's hooks, and what those ask of the rest
/// of the server.
struct World {
    scene: Scene,
    records: Arc<PgService>,
    rosters: Arc<Rosters>,
    deletes: SeenDeletes,
    audit: Arc<RecordingAuditEmitter>,
}

impl World {
    async fn start(pool: PgPool) -> TestResult<Self> {
        Self::start_with(pool, &[]).await
    }

    /// The same, where these tables let none of their rows go.
    async fn start_with(pool: PgPool, refusing: &[&'static str]) -> TestResult<Self> {
        let rosters = Arc::new(Rosters {
            pool: pool.clone(),
            asked: Mutex::default(),
        });
        let schedule_roster_refresher = ScheduleRosterRefresherRelay::new();
        assert!(schedule_roster_refresher.fill(rosters.clone()));
        let permissions = PermissionRefreshRelay::new();
        let mut hooks = PgHookRegistry::new();
        register_model_hooks_with_deps(
            &mut hooks,
            CoreHookDeps {
                permissions: permissions.clone(),
                schedule_roster_refresher,
                ..CoreHookDeps::default()
            },
        )?;
        let deletes = SeenDeletes::default();
        for table in [
            "OnCallDutyPolicyEscalationRuleUser",
            "OnCallDutyPolicyUserOverride",
        ] {
            hooks.register_additional(table, Arc::new(Watching(table, deletes.clone())))?;
        }
        for table in refusing {
            hooks.register_additional(table, Arc::new(Refusing))?;
        }
        let audit = Arc::new(RecordingAuditEmitter::default());
        let records = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                encryption_secret: SECRET.to_string(),
                audit_emitter: Some(audit.clone()),
                ..PgServiceConfig::default()
            },
        ));
        let server = Server {
            records: Some((Arc::clone(&records), permissions)),
            ..Server::default()
        };
        Ok(Self {
            scene: Scene::start_on(pool, server).await?,
            records,
            rosters,
            deletes,
            audit,
        })
    }

    /// `person` leaves the team of `membership` on their own.
    async fn leave(&self, person: &Person, membership: Uuid) -> TestResult {
        let uri = format!("/api/team-member/{membership}/leave");
        let (status, body) = self.scene.ask(person, Method::POST, &uri, None).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(())
    }

    /// `owner` removes `person` from the project.
    async fn remove(&self, owner: &Person, person: Uuid) -> TestResult {
        let (status, body) = self
            .scene
            .ask(
                owner,
                Method::POST,
                "/api/team-member/remove-user-from-project",
                Some(json!({ "userId": person })),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(())
    }

    /// Deletes a row of `table` as the API, Terraform and an identity provider's sync do.
    async fn delete(&self, table: &str, id: Uuid) -> TestResult {
        let table = find_table(table).ok_or("no such table")?;
        let root = InteractionProps::root();
        let deleted = self
            .records
            .delete_one_by_id(table, id, false, &root)
            .await?;
        assert_eq!(deleted, 1, "{}", table.table_name);
        Ok(())
    }

    /// What the audit log was told of each new link of a shared calendar.
    fn new_links(&self) -> Vec<AuditUpdate> {
        let mut told = self.audit.updates();
        told.retain(|told| told.include_columns == ["tokenHint", "rotatedAt"]);
        told
    }

    /// Runs the jobs that went with a leaving and still wait, as the worker does: how many there
    /// were.
    async fn clean_up_later(&self) -> TestResult<usize> {
        let name = "TeamMember:CleanUpAfterLeaving";
        let pool = &self.scene.pool;
        let cache = Arc::new(LocalCacheBackend::new(16));
        let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&self.records), cache);
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_domain_core::register_executors(&mut registry, &deps);
        let mut extra = registry.extra_jobs().iter().copied();
        let spec = extra.find(|spec| spec.name == name).ok_or("no such job")?;
        let waiting: Vec<Value> = sqlx::query_scalar(
            r#"DELETE FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1 RETURNING "payload""#,
        )
        .bind(name)
        .fetch_all(pool)
        .await?;
        for payload in &waiting {
            let until = JobDeadline::none();
            let ctx = WorkerJobContext::new(name, spec.queue, payload.clone(), until);
            registry.resolve(spec).execute(spec, &ctx).await?;
        }
        Ok(waiting.len())
    }

    /// Gives the project a shared calendar that gets a new link when a member leaves.
    async fn share_a_calendar(&self) -> TestResult {
        let mut conn = self.scene.pool.acquire().await?;
        unchecked(&mut conn, true).await?;
        let calendar = json!({
            "projectId": self.scene.project, "isEnabled": true, "rotateWhenMemberLeaves": true,
            "tokenHash": "hash", "token": "the old link", "tokenHint": "link",
        });
        put(&mut conn, "ProjectOnCallCalendarFeed", calendar).await?;
        unchecked(&mut conn, false).await
    }

    /// Gives each of `people` everything somebody can have in the project.
    async fn give_everything(&self, people: &[&Person]) -> TestResult<Records> {
        let project = self.scene.project;
        let mut conn = self.scene.pool.acquire().await?;
        unchecked(&mut conn, true).await?;
        let records = Records::put(&mut conn, project).await?;
        for person in people {
            records.name(&mut conn, project, person.id).await?;
        }
        unchecked(&mut conn, false).await?;
        Ok(records)
    }
}

/// Puts a row in `table` holding `given` and, in every other column that must hold something,
/// anything. Its connection checks no foreign key ([`unchecked`]): what it names need not exist.
pub(super) async fn put(conn: &mut PgConnection, table: &str, given: Value) -> TestResult<Uuid> {
    let required: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT column_name::text, data_type::text FROM information_schema.columns
           WHERE table_schema = 'public' AND table_name = $1 AND is_nullable = 'NO'"#,
    )
    .bind(table)
    .fetch_all(&mut *conn)
    .await?;
    assert!(!required.is_empty(), "there is no table {table}");
    let id = Uuid::new_v4();
    let mut row = Map::new();
    for (column, data_type) in required {
        let anything = match data_type.as_str() {
            "uuid" => json!(Uuid::new_v4()),
            "boolean" => json!(false),
            "integer" | "smallint" => json!(1),
            "timestamp with time zone" => json!(Utc::now()),
            "jsonb" => json!({}),
            _ => json!(id.simple().to_string()[..8]),
        };
        row.insert(column, anything);
    }
    row.insert("_id".to_string(), json!(id));
    row.extend(given.as_object().cloned().unwrap_or_default());
    sqlx::query(AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" SELECT * FROM jsonb_populate_record(NULL::"{table}", $1)"#
    )))
    .bind(Value::Object(row))
    .execute(conn)
    .await
    .map_err(|err| format!("{table}: {err}"))?;
    Ok(id)
}

/// Whether `conn` leaves foreign keys unchecked from now on.
async fn unchecked(conn: &mut PgConnection, unchecked: bool) -> TestResult {
    let role = if unchecked { "replica" } else { "origin" };
    sqlx::query(AssertSqlSafe(format!(
        "SET session_replication_role = {role}"
    )))
    .execute(conn)
    .await?;
    Ok(())
}

/// The rows naming somebody on a record that opens and closes: their table, the column naming the
/// record, and the record's table.
const ON_RECORDS: [(&str, &str, &str); 7] = [
    ("AlertEpisodeOwnerUser", "alertEpisodeId", "AlertEpisode"),
    ("AlertOwnerUser", "alertId", "Alert"),
    (
        "IncidentEpisodeOwnerUser",
        "incidentEpisodeId",
        "IncidentEpisode",
    ),
    (
        "IncidentEpisodeRoleMember",
        "incidentEpisodeId",
        "IncidentEpisode",
    ),
    ("IncidentMember", "incidentId", "Incident"),
    ("IncidentOwnerUser", "incidentId", "Incident"),
    (
        "ScheduledMaintenanceOwnerUser",
        "scheduledMaintenanceId",
        "ScheduledMaintenance",
    ),
];

/// Every table that says who owns something, or that is a person's own in a project, by its name;
/// and the others that hold what somebody has in one.
fn tables_naming_a_member() -> Vec<&'static str> {
    pg_tables()
        .iter()
        .filter(|table| {
            ["projectId", "userId"]
                .iter()
                .all(|name| table.columns().iter().any(|column| column.name == *name))
        })
        .map(|table| table.table_name)
        .filter(|name| {
            name.ends_with("OwnerUser")
                || name.starts_with("User")
                || [
                    "IncidentEpisodeRoleMember",
                    "IncidentMember",
                    "McpOAuthGrant",
                    "OnCallDutyPolicyEscalationRuleUser",
                    "OnCallDutyPolicyScheduleLayerUser",
                    "OnCallDutyPolicyTimeLog",
                    "WorkspaceUserAuthToken",
                ]
                .contains(name)
        })
        .collect()
}

/// An open record and one that is over, of each table that opens and closes.
struct Records(BTreeMap<&'static str, [Uuid; 2]>);

impl Records {
    async fn put(conn: &mut PgConnection, project: Uuid) -> TestResult<Self> {
        let mut records = BTreeMap::new();
        for (states, over, column, tables) in [
            (
                "IncidentState",
                "isResolvedState",
                "currentIncidentStateId",
                ["Incident", "IncidentEpisode"].as_slice(),
            ),
            (
                "AlertState",
                "isResolvedState",
                "currentAlertStateId",
                ["Alert", "AlertEpisode"].as_slice(),
            ),
            (
                "ScheduledMaintenanceState",
                "isEndedState",
                "currentScheduledMaintenanceStateId",
                ["ScheduledMaintenance"].as_slice(),
            ),
        ] {
            let is_open = json!({ "projectId": project, "order": 1 });
            let open = put(conn, states, is_open).await?;
            let is_over = json!({ "projectId": project, "order": 2, over: true });
            let closed = put(conn, states, is_over).await?;
            for table in tables {
                let in_state = |state: Uuid| json!({ "projectId": project, column: state });
                let pair = [
                    put(conn, table, in_state(open)).await?,
                    put(conn, table, in_state(closed)).await?,
                ];
                records.insert(*table, pair);
            }
        }
        Ok(Self(records))
    }

    /// Gives `user` a row in every table that names a member of a project: one of an open record
    /// and one of a closed one where a record opens and closes, and an email still waiting to go
    /// out beside one that went.
    async fn name(&self, conn: &mut PgConnection, project: Uuid, user: Uuid) -> TestResult {
        for table in tables_naming_a_member() {
            let theirs = json!({ "projectId": project, "userId": user });
            let mut rows = vec![Map::new()];
            if let Some((_, column, record)) = ON_RECORDS.iter().find(|(name, ..)| *name == table) {
                rows = self.0[record]
                    .iter()
                    .map(|id| Map::from_iter([((*column).to_string(), json!(id))]))
                    .collect();
            } else if table == "UserNotificationEmailRollupItem" {
                rows.push(Map::from_iter([("sentAt".to_string(), json!(Utc::now()))]));
            } else if table == "UserOnCallCalendarFeed" {
                rows[0].insert("isEnabled".to_string(), json!(true));
            } else if table == "UserProjectSsoConsent" {
                // The link that asks for one is a deleted row until it is answered.
                rows.push(Map::from_iter([(
                    "deletedAt".to_string(),
                    json!(Utc::now()),
                )]));
            }
            for mut row in rows {
                row.extend(theirs.as_object().cloned().unwrap_or_default());
                put(conn, table, Value::Object(row)).await?;
            }
        }
        Ok(())
    }

    /// How many rows of `user` still name an open record.
    async fn open_ones_naming(&self, pool: &PgPool, user: Uuid) -> TestResult<i64> {
        let mut found: i64 = 0;
        for (table, column, record) in ON_RECORDS {
            let [open, _] = self.0[record];
            let sql = format!(
                r#"SELECT COUNT(*) FROM "{table}" WHERE "userId" = $1 AND "{column}" = $2"#
            );
            let count: i64 = sqlx::query_scalar(AssertSqlSafe(sql))
                .bind(user)
                .bind(open)
                .fetch_one(pool)
                .await?;
            found += count;
        }
        Ok(found)
    }
}

/// How many rows name `user` in each table that does.
async fn rows_naming(pool: &PgPool, user: Uuid) -> TestResult<BTreeMap<&'static str, i64>> {
    let mut found = BTreeMap::new();
    for table in tables_naming_a_member() {
        let sql = format!(r#"SELECT COUNT(*) FROM "{table}" WHERE "userId" = $1"#);
        let count: i64 = sqlx::query_scalar(AssertSqlSafe(sql))
            .bind(user)
            .fetch_one(pool)
            .await?;
        if count > 0 {
            found.insert(table, count);
        }
    }
    Ok(found)
}

/// What is left of somebody who had everything ([`World::give_everything`]) and left.
fn left_of_a_leaver() -> BTreeMap<&'static str, i64> {
    BTreeMap::from([
        // On a record that is over: who ran it and owned it stays on the record.
        ("AlertEpisodeOwnerUser", 1),
        ("AlertOwnerUser", 1),
        ("IncidentEpisodeOwnerUser", 1),
        ("IncidentEpisodeRoleMember", 1),
        ("IncidentMember", 1),
        ("IncidentOwnerUser", 1),
        ("ScheduledMaintenanceOwnerUser", 1),
        // What they did, and what was sent to them.
        ("OnCallDutyPolicyTimeLog", 1),
        ("UserNotificationEmailRollupBatch", 1),
        ("UserNotificationEmailRollupItem", 1),
        ("UserOnCallLog", 1),
        ("UserOnCallLogTimeline", 1),
        ("UserOnCallShiftReminderLog", 1),
        // Turned off, so that whatever subscribed to it empties itself.
        ("UserOnCallCalendarFeed", 1),
    ])
}

/// However somebody leaves, the same is left of them: what is over, and what was sent to them.
/// Who owns what, who is on call and how they are notified no longer name them, their calendar is
/// off and their on-call time has ended. Whoever stays keeps all of theirs. A new table of a
/// person's own, or of who owns something, has to be dealt with here too.
#[tokio::test]
async fn leaving_and_being_removed_leave_the_same_behind() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::start(pool.clone()).await?;
    let owners = world.scene.team("ProjectOwner").await?;
    let members = world.scene.team("ProjectMember").await?;
    let (owner, _) = world.scene.person(false, &[owners]).await?;
    let (leaver, memberships) = world.scene.person(false, &[members]).await?;
    let (removed, _) = world.scene.person(false, &[members]).await?;
    let (stays, _) = world.scene.person(false, &[members]).await?;

    let people = [&leaver, &removed, &stays];
    let records = world.give_everything(&people).await?;
    let had = rows_naming(&pool, stays.id).await?;
    assert_eq!(had.len(), tables_naming_a_member().len());

    world.leave(&leaver, memberships[0]).await?;
    world.remove(&owner, removed.id).await?;

    for (how, person) in [("left", &leaver), ("was removed", &removed)] {
        let left = rows_naming(&pool, person.id).await?;
        assert_eq!(left, left_of_a_leaver(), "who {how}");
        assert_eq!(
            records.open_ones_naming(&pool, person.id).await?,
            0,
            "who {how}"
        );
        let (calendar_is_on, waiting_emails, open_time_logs): (bool, i64, i64) = sqlx::query_as(
            r#"SELECT (SELECT "isEnabled" FROM "UserOnCallCalendarFeed" WHERE "userId" = $1),
                      (SELECT COUNT(*) FROM "UserNotificationEmailRollupItem"
                       WHERE "userId" = $1 AND "sentAt" IS NULL),
                      (SELECT COUNT(*) FROM "OnCallDutyPolicyTimeLog"
                       WHERE "userId" = $1 AND "endsAt" IS NULL)"#,
        )
        .bind(person.id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            (calendar_is_on, waiting_emails, open_time_logs),
            (false, 0, 0),
            "who {how}"
        );
    }
    assert_eq!(rows_naming(&pool, stays.id).await?, had);
    assert_eq!(world.clean_up_later().await?, 0, "all of it is done");
    Ok(())
}

/// Somebody who was removed does not let themselves back in with an email from before: the link
/// that asks them to confirm the project's single sign-on is none any more.
#[tokio::test]
async fn a_link_from_before_somebody_left_confirms_nothing() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::start(pool.clone()).await?;
    let owners = world.scene.team("ProjectOwner").await?;
    let members = world.scene.team("ProjectMember").await?;
    let (owner, _) = world.scene.person(false, &[owners]).await?;
    let (stays, _) = world.scene.person(false, &[members]).await?;
    let (removed, _) = world.scene.person(false, &[members]).await?;
    let provider: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ProjectSSO" ("_id", "version", "projectId", "name", "description",
               "isEnabled", "signOnURL", "issuerURL", "publicCertificate", "signatureMethod",
               "digestMethod")
           VALUES (gen_random_uuid(), 1, $1, 'Okta', 'For our staff', true,
               'https://idp.example.com/sso', 'https://idp.example.com', 'CERT', 'RSA-SHA256',
               'SHA256') RETURNING "_id""#,
    )
    .bind(world.scene.project)
    .fetch_one(&pool)
    .await?;
    let mut server = AuthConfig::new("localhost", HttpProtocol::Http, SECRET);
    server.is_billing_enabled = true;
    let accounts = Arc::new(PgIdentityStore::new(pool.clone(), &server));
    let sign_in = IdentityAppState::new(
        server,
        accounts.clone(),
        Arc::new(InMemoryChallengeStore::new()),
        Arc::new(SsrfGuardedOidcHttpFetcher::default()),
    )?;
    let (project, provider) = (world.scene.project.to_string(), provider.to_string());
    let asks = accounts.find_saml_provider(&provider).await?;
    let asks = ProviderToConfirm::from(&asks.ok_or("no provider")?).consent;
    let address = (SAML, project.as_str(), provider.as_str());

    let mut links = Vec::new();
    for person in [&stays, &removed] {
        let account = accounts.find_user_by_id(&person.id.to_string()).await?;
        let account = account.ok_or("no account")?;
        let asked = AskedConsent {
            token: Uuid::new_v4().to_string(),
            user_id: account.id.clone(),
            project_id: project.clone(),
            provider: asks.clone(),
            asked_at: Utc::now(),
        };
        accounts.ask_project_sso_consent(&asked).await?;
        let link = account_link(&sign_in, LinkKind::Mailbox, &asked, &account.email);
        let (_, signature) = link.rsplit_once("&signature=").ok_or("no signature")?;
        links.push((asked.token, signature.to_string()));
        let checked = check_link(
            &sign_in,
            (LinkKind::Mailbox, &links[links.len() - 1].0, signature),
            address,
        )
        .await?;
        assert!(checked.is_ok(), "{checked:?}");
    }
    world.remove(&owner, removed.id).await?;
    for ((token, signature), refused) in links
        .iter()
        .zip([None, Some(ProjectSsoConfirmationOutcome::InvalidLink)])
    {
        let checked = check_link(&sign_in, (LinkKind::Mailbox, token, signature), address).await?;
        assert_eq!(checked.err(), refused);
    }
    Ok(())
}

/// What the database did not let go at once goes with the job that went with the leaving. The new
/// link of a shared calendar stays as it is then (#18860).
#[tokio::test]
async fn what_could_not_go_at_once_goes_later() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::start(pool.clone()).await?;
    let members = world.scene.team("ProjectMember").await?;
    let (leaver, memberships) = world.scene.person(false, &[members]).await?;
    let records = world.give_everything(&[&leaver]).await?;
    world.share_a_calendar().await?;

    let stuck = [
        "MonitorOwnerUser",
        "OnCallDutyPolicyScheduleLayerUser",
        "UserEmail",
    ];
    let outage = Outage::of_writes(&pool, &stuck).await?;
    world.leave(&leaver, memberships[0]).await?;
    outage.end(&pool).await?;
    let mut left = left_of_a_leaver();
    left.extend(stuck.map(|table| (table, 1)));
    assert_eq!(rows_naming(&pool, leaver.id).await?, left);
    assert_eq!(world.new_links().len(), 1);

    assert_eq!(world.clean_up_later().await?, 1);
    let left = rows_naming(&pool, leaver.id).await?;
    assert_eq!(left, left_of_a_leaver());
    assert_eq!(records.open_ones_naming(&pool, leaver.id).await?, 0);
    assert_eq!(world.new_links().len(), 1);
    Ok(())
}

/// A server that stops once somebody has left leaves what it did not get to to the job (#18860).
#[tokio::test]
async fn what_a_server_did_not_get_to_goes_later() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::start(pool.clone()).await?;
    let members = world.scene.team("ProjectMember").await?;
    let (leaver, memberships) = world.scene.person(false, &[members]).await?;
    world.give_everything(&[&leaver]).await?;

    let has_left = async {
        loop {
            let is_member: Result<bool, sqlx::Error> = sqlx::query_scalar(
                r#"SELECT EXISTS (SELECT 1 FROM "TeamMember" WHERE "userId" = $1)"#,
            )
            .bind(leaver.id)
            .fetch_one(&pool)
            .await;
            if matches!(is_member, Ok(false)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::select! {
        biased;
        left = world.leave(&leaver, memberships[0]) => {
            return Err(format!("the server did not stop: {left:?}").into());
        }
        () = has_left => {}
    }
    assert_ne!(rows_naming(&pool, leaver.id).await?, left_of_a_leaver());
    assert_eq!(world.clean_up_later().await?, 1);
    let left = rows_naming(&pool, leaver.id).await?;
    assert_eq!(left, left_of_a_leaver());
    Ok(())
}

/// Somebody who leaves is taken out of the on-call schedules they were in, whose layers close the
/// gaps, and off the overrides still to come or running, on either side of them; those that ended
/// stay. Only then is who is on call worked out again, once for each schedule: whoever comes on
/// call is told by who the stored roster still names, so that is left as it is until then.
#[tokio::test]
async fn who_is_on_call_is_worked_out_again_once_nothing_puts_the_leaver_on_call() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::start(pool.clone()).await?;
    let project = world.scene.project;
    let members = world.scene.team("ProjectMember").await?;
    let (leaver, memberships) = world.scene.person(false, &[members]).await?;
    let (ada, _) = world.scene.person(false, &[members]).await?;
    let (bo, _) = world.scene.person(false, &[members]).await?;

    let mut conn = pool.acquire().await?;
    unchecked(&mut conn, true).await?;
    let mut schedules = Vec::new();
    // One they are in a layer of; one that names them only for somebody they cover; one that is
    // none of theirs; one in which they cover on one of the policies that page it.
    for on_roster in [leaver.id, leaver.id, ada.id, ada.id] {
        let given = json!({ "projectId": project, "currentUserIdOnRoster": on_roster });
        schedules.push(put(&mut conn, "OnCallDutyPolicySchedule", given).await?);
    }
    let for_a_policy = json!({ "schedule_id": schedules[3], "next_user_id": leaver.id });
    put(&mut conn, "ou_policy_rosters", for_a_policy).await?;
    let layer = Uuid::new_v4();
    // Ada and Bo share a number: whoever was added first, the layer has them in the order of these.
    for (id, order, person) in [(3, 2, &ada), (2, 1, &leaver), (1, 2, &bo)] {
        let given = json!({
            "_id": Uuid::from_u128(id), "projectId": project, "userId": person.id, "order": order,
            "onCallDutyPolicyScheduleId": schedules[0],
            "onCallDutyPolicyScheduleLayerId": layer,
        });
        put(&mut conn, "OnCallDutyPolicyScheduleLayerUser", given).await?;
    }
    let rule_place = json!({ "projectId": project, "userId": leaver.id });
    put(&mut conn, "OnCallDutyPolicyEscalationRuleUser", rule_place).await?;
    let (now, hour) = (Utc::now(), chrono::Duration::hours(1));
    let mut overrides = Vec::new();
    for (away, covers, from, until) in [
        // They cover for somebody, and somebody will cover for them.
        (ada.id, leaver.id, now - hour, now + hour),
        (leaver.id, bo.id, now + hour, now + hour * 2),
        // Over.
        (ada.id, leaver.id, now - hour * 3, now - hour * 2),
        // Nobody who leaves.
        (ada.id, bo.id, now + hour * 3, now + hour * 4),
    ] {
        let given = json!({
            "projectId": project, "overrideUserId": away, "routeAlertsToUserId": covers,
            "startsAt": from, "endsAt": until,
        });
        overrides.push(put(&mut conn, "OnCallDutyPolicyUserOverride", given).await?);
    }
    unchecked(&mut conn, false).await?;
    drop(conn);

    world.leave(&leaver, memberships[0]).await?;

    let order: Vec<(Uuid, i32)> = sqlx::query_as(
        r#"SELECT "userId", "order"::int4 FROM "OnCallDutyPolicyScheduleLayerUser"
           WHERE "onCallDutyPolicyScheduleLayerId" = $1 ORDER BY "order""#,
    )
    .bind(layer)
    .fetch_all(&pool)
    .await?;
    assert_eq!(order, [(bo.id, 1), (ada.id, 2)]);
    let mut kept: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OnCallDutyPolicyUserOverride" ORDER BY "startsAt""#,
    )
    .fetch_all(&pool)
    .await?;
    kept.sort_unstable();
    let mut expected = vec![overrides[2], overrides[3]];
    expected.sort_unstable();
    assert_eq!(kept, expected);

    let mut asked = world.rosters.asked.lock().clone();
    asked.sort_by_key(|asked| schedules.iter().position(|id| *id == asked.schedule));
    let as_it_was = |schedule: usize, on_roster: Uuid| Asked {
        project,
        schedule: schedules[schedule],
        people: vec![leaver.id],
        places_left: 0,
        on_roster: Some(on_roster),
    };
    assert_eq!(
        asked,
        [
            as_it_was(0, leaver.id),
            as_it_was(1, leaver.id),
            as_it_was(3, ada.id)
        ]
    );
    // What was worked out is not also left for the job that does it.
    let due: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicySchedule" WHERE "rosterRefreshDueAt" IS NOT NULL"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(due, 0);

    // The hooks of each ran, which say in a policy's feed who was taken off it and put the person
    // they covered for on call again: both overrides at once, when neither names them any more.
    assert_eq!(
        *world.deletes.lock(),
        [
            ("OnCallDutyPolicyEscalationRuleUser", 1),
            ("OnCallDutyPolicyUserOverride", 2)
        ]
    );
    Ok(())
}

/// A shared on-call calendar, as it is stored.
type StoredFeed = (
    String,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
);

/// Whoever leaves may have kept the links of the project's shared on-call calendars: each that is
/// on and asks for it gets a new one, stored as such links are - encrypted, and found by its hash -
/// and the old one still answers for a while, with an empty calendar. Somebody who only declined an
/// invitation never had one, so nobody else's calendar goes quiet for them.
#[tokio::test]
async fn shared_calendars_get_a_new_link_when_a_member_leaves_and_not_for_an_invitation(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::start(pool.clone()).await?;
    let project = world.scene.project;
    let members = world.scene.team("ProjectMember").await?;
    let (leaver, memberships) = world.scene.person(false, &[members]).await?;
    let (invited, invitations) = world.scene.person(false, &[members]).await?;
    world.scene.only_invited(&invitations).await?;

    let mut conn = pool.acquire().await?;
    unchecked(&mut conn, true).await?;
    let mut feeds = Vec::new();
    for (table, is_on, asks) in [
        ("OnCallDutyPolicyScheduleCalendarFeed", true, true),
        ("ProjectOnCallCalendarFeed", true, true),
        ("OnCallDutyPolicyScheduleCalendarFeed", false, true),
        ("OnCallDutyPolicyScheduleCalendarFeed", true, false),
    ] {
        let hash = format!("hash-{}", feeds.len());
        let given = json!({
            "projectId": project, "isEnabled": is_on, "rotateWhenMemberLeaves": asks,
            "tokenHash": hash, "token": "the old link", "tokenHint": "link",
        });
        feeds.push((table, put(&mut conn, table, given).await?, hash));
    }
    unchecked(&mut conn, false).await?;
    drop(conn);
    let stored = |table: &'static str, id: Uuid| {
        let sql = format!(
            r#"SELECT "tokenHash", "token", "previousTokenHash", "previousTokenExpiresAt"
               FROM "{table}" WHERE "_id" = $1"#
        );
        sqlx::query_as::<_, StoredFeed>(AssertSqlSafe(sql))
            .bind(id)
            .fetch_one(&pool)
    };

    world.leave(&invited, invitations[0]).await?;
    for (table, id, hash) in &feeds {
        assert_eq!(stored(table, *id).await?.0, *hash);
    }

    let before = Utc::now();
    world.leave(&leaver, memberships[0]).await?;
    for (table, id, hash) in &feeds[..2] {
        let (token_hash, token, previous, answers_until) = stored(table, *id).await?;
        assert_ne!(token_hash, *hash, "{table}");
        assert_eq!(previous.as_deref(), Some(hash.as_str()), "{table}");
        let grace = answers_until.ok_or("the old link ends at once")? - before;
        assert!((29..=30).contains(&grace.num_days()), "{table}: {grace}");

        let row = world
            .records
            .find_by(
                find_table(table).ok_or("no such table")?,
                Map::from_iter([("_id".to_string(), json!(id))]),
                Some(&Map::from_iter([
                    ("token".to_string(), json!(true)),
                    ("tokenHint".to_string(), json!(true)),
                ])),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows
            .pop()
            .ok_or("the calendar is gone")?;
        let link = row["token"].as_str().ok_or("no link")?;
        assert_eq!(hex::encode(Sha256::digest(link)), token_hash, "{table}");
        assert!(link.ends_with(row["tokenHint"].as_str().ok_or("no hint")?));
        assert_ne!(token.as_deref(), Some(link), "{table}: stored as it is");
    }
    for (table, id, hash) in &feeds[2..] {
        assert_eq!(stored(table, *id).await?.0, *hash);
    }

    // The audit log says of both that OneUptime made the new link, by its last characters.
    let told = world.new_links();
    assert_eq!(told.len(), 2, "{told:?}");
    for ((table, id, _), told) in feeds[..2].iter().zip(&told) {
        assert_eq!(told.event.table_name, *table);
        assert_eq!(told.event.record_id, id.to_string());
        assert_eq!(told.event.tenant_id, Some(project.to_string()));
        assert_eq!(told.event.actor_type, "System");
        assert_eq!(told.before["tokenHint"], "link");
        assert_ne!(told.after["tokenHint"], "link");
        assert!(told.after["rotatedAt"].is_string(), "{told:?}");
        assert_eq!(told.after.len(), 2, "{told:?}");
    }
    Ok(())
}

/// Somebody who has not joined a project yet can be put on call there and own things. They keep all
/// of it while an invitation to one of its teams still waits for them, whether the others were taken
/// back or went with their team. Once they decline one, which declines them all, they are out, as
/// whoever leaves is.
#[tokio::test]
async fn somebody_invited_is_out_of_a_project_with_their_last_invitation() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::start(pool.clone()).await?;
    let mut teams = Vec::new();
    for permission in ["ProjectOwner", "ProjectAdmin", "ProjectMember", "Viewer"] {
        teams.push(world.scene.team(permission).await?);
    }
    let (invited, invitations) = world.scene.person(false, &teams).await?;
    world.scene.only_invited(&invitations).await?;
    world.give_everything(&[&invited]).await?;
    let had = rows_naming(&pool, invited.id).await?;

    world.delete("TeamMember", invitations[1]).await?;
    assert_eq!(rows_naming(&pool, invited.id).await?, had, "taken back");
    world.delete("Team", teams[2]).await?;
    assert_eq!(rows_naming(&pool, invited.id).await?, had, "team deleted");

    world.leave(&invited, invitations[0]).await?;
    assert_eq!(rows_naming(&pool, invited.id).await?, left_of_a_leaver());
    Ok(())
}

/// Somebody who joined a project is out of it with the last team they joined, though they are
/// invited to another one that they have not joined.
#[tokio::test]
async fn a_member_is_out_of_a_project_with_the_last_team_they_joined() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::start(pool.clone()).await?;
    let mut teams = Vec::new();
    for permission in ["ProjectAdmin", "ProjectMember", "Viewer"] {
        teams.push(world.scene.team(permission).await?);
    }
    let (member, memberships) = world.scene.person(false, &teams).await?;
    world.scene.only_invited(&memberships[2..]).await?;
    world.give_everything(&[&member]).await?;
    let had = rows_naming(&pool, member.id).await?;

    world.delete("TeamMember", memberships[0]).await?;
    assert_eq!(rows_naming(&pool, member.id).await?, had);
    world.delete("TeamMember", memberships[1]).await?;
    assert_eq!(rows_naming(&pool, member.id).await?, left_of_a_leaver());
    let waiting: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "_id" FROM "TeamMember" WHERE "userId" = $1"#)
            .bind(member.id)
            .fetch_all(&pool)
            .await?;
    assert_eq!(waiting, memberships[2..]);
    Ok(())
}

/// Has a delete of memberships take a while before it is done, so that another one runs meanwhile.
async fn memberships_go_slowly(pool: &PgPool) -> TestResult {
    for sql in [
        r#"CREATE FUNCTION slow_delete() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN PERFORM pg_sleep(0.5); RETURN NULL; END $$"#,
        r#"CREATE TRIGGER slow_delete AFTER DELETE ON "TeamMember"
           FOR EACH STATEMENT EXECUTE FUNCTION slow_delete()"#,
    ] {
        sqlx::query(sql).execute(pool).await?;
    }
    Ok(())
}

/// A team that has to keep a member who joined it keeps one, also where its last two are removed
/// at the same moment: one of them goes, and the other removal is refused.
#[tokio::test]
async fn of_the_last_two_members_a_team_has_to_keep_one_stays() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::start(pool.clone()).await?;
    let owners = world.scene.team("ProjectOwner").await?;
    sqlx::query(r#"UPDATE "Team" SET "shouldHaveAtLeastOneMember" = true WHERE "_id" = $1"#)
        .bind(owners)
        .execute(&pool)
        .await?;
    let mut memberships = Vec::new();
    for _ in 0..3 {
        let (_, theirs) = world.scene.person(false, &[owners]).await?;
        memberships.extend(theirs);
    }
    // Whoever is only invited is no member it can keep.
    world.scene.only_invited(&memberships[2..]).await?;
    memberships_go_slowly(&pool).await?;

    let table = find_table("TeamMember").ok_or("no such table")?;
    let root = InteractionProps::root();
    let remove = |id| world.records.delete_one_by_id(table, id, false, &root);
    let (one, other) = tokio::join!(remove(memberships[0]), remove(memberships[1]));

    let refusal = DbError::BadData(TEAM_MEMBER_ONE_MEMBER_REQUIRED_MESSAGE.to_string());
    let stays = match (&one, &other) {
        (Ok(1), Err(refused)) if *refused == refusal => memberships[1],
        (Err(refused), Ok(1)) if *refused == refusal => memberships[0],
        _ => return Err(format!("{one:?} and {other:?}").into()),
    };
    let members: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "TeamMember" WHERE "teamId" = $1 AND "hasAcceptedInvitation""#,
    )
    .bind(owners)
    .fetch_all(&pool)
    .await?;
    assert_eq!(members, [stays]);
    Ok(())
}

/// The last two memberships of somebody, both deleted at the same moment, are cleaned up after
/// once: what they had is gone, and a shared calendar gets one new link.
#[tokio::test]
async fn the_last_two_memberships_deleted_at_once_are_cleaned_up_after_once() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::start(pool.clone()).await?;
    let teams = [
        world.scene.team("ProjectAdmin").await?,
        world.scene.team("ProjectMember").await?,
    ];
    let (member, memberships) = world.scene.person(false, &teams).await?;
    let (invited, invitations) = world.scene.person(false, &teams).await?;
    world.scene.only_invited(&invitations).await?;
    world.give_everything(&[&member, &invited]).await?;
    world.share_a_calendar().await?;
    memberships_go_slowly(&pool).await?;

    for (who, person, theirs) in [
        ("a member", member, memberships),
        ("invited", invited, invitations),
    ] {
        let (one, other) = tokio::join!(
            world.delete("TeamMember", theirs[0]),
            world.delete("TeamMember", theirs[1])
        );
        one?;
        other?;
        let left = rows_naming(&pool, person.id).await?;
        assert_eq!(left, left_of_a_leaver(), "{who}");
        // The member's; nobody invited has ever had the link.
        assert_eq!(world.new_links().len(), 1, "{who}");
    }
    Ok(())
}

/// Rows that cannot be removed keep nothing else, and nobody, from leaving.
#[tokio::test]
async fn what_cannot_be_removed_keeps_nothing_else_from_going() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::start_with(pool.clone(), &["McpOAuthGrant", "UserEmail"]).await?;
    let project = world.scene.project;
    let members = world.scene.team("ProjectMember").await?;
    let (leaver, memberships) = world.scene.person(false, &[members]).await?;
    let mut conn = pool.acquire().await?;
    unchecked(&mut conn, true).await?;
    for table in ["McpOAuthGrant", "MonitorOwnerUser", "UserEmail", "UserSMS"] {
        let theirs = json!({ "projectId": project, "userId": leaver.id });
        put(&mut conn, table, theirs).await?;
    }
    unchecked(&mut conn, false).await?;
    drop(conn);

    world.leave(&leaver, memberships[0]).await?;
    assert_eq!(
        rows_naming(&pool, leaver.id).await?,
        BTreeMap::from([("McpOAuthGrant", 1), ("UserEmail", 1)])
    );
    assert_eq!(
        world.clean_up_later().await?,
        0,
        "it would be refused again"
    );
    Ok(())
}
