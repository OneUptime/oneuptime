//! The pages that a change of a record starts (#17704): it gets serious, or its owners change.
//! Here such a change is made on a server whose connection to PostgreSQL breaks at one statement
//! of it, at each in turn. Once the change is saved, everybody it pages is paged once: by that
//! server, or by the job that was saved with it.

use crate::failed_reads_pg::outside_working_hours;
use crate::failed_starts_pg::run_sql;
use crate::on_call_world::{Kind, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, PROJECT};
use crate::quiet_alerts_pg::worker;
use futures::{stream, StreamExt, TryStreamExt};
use ou_cache::CacheBackend;
use ou_db_pg::{
    find_table, CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_domain_incidents::hooks::{
    register_model_hooks, FormFollowUpStateChangeRelay, IncidentsHookDeps,
};
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::policy_runs::run_starter::RunStarterRelay;
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_schema_ir::PgTableDescriptor;
use ou_workers::queues::QueueName;
use ou_workers::{JobProcessOutcome, PgQueueBackend, WorkerRuntime};
use serde_json::{json, Map, Value};
use sqlx::postgres::{PgPoolOptions, PgSslMode};
use sqlx::PgPool;
use std::io;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::sleep;
use uuid::Uuid;

const RUNS: &str = "OnCallDutyPolicyExecutionLog";

/// How many changes are made side by side.
pub(crate) const AT_ONCE: usize = 6;

/// What goes wrong at one statement of a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The connection breaks before the statement arrives.
    Lost,
    /// It breaks before the answer does: the statement is done, and the server does not know.
    Unanswered,
    /// The server stops: nothing arrives from here on.
    Stopped,
}

/// What a server's connections to PostgreSQL go through.
#[derive(Debug)]
struct Wire {
    postgres: (String, u16),
    failure: Failure,
    /// The statement it fails at, counted from 1.
    at: usize,
    statements: AtomicUsize,
    /// The first statement that ended a transaction; 0 for none. The change is saved there at the
    /// earliest.
    saved_at: AtomicUsize,
}

impl Wire {
    /// Counts one more statement: whether it fails.
    fn fails_now(&self, statement: &[u8]) -> bool {
        let number = self.statements.fetch_add(1, Ordering::SeqCst) + 1;
        if statement.starts_with(b"COMMIT") {
            let order = Ordering::SeqCst;
            let _ = self.saved_at.compare_exchange(0, number, order, order);
        }
        number == self.at || (number > self.at && self.failure == Failure::Stopped)
    }

    /// Carries one connection until either end hangs up, or it breaks.
    async fn carry(self: Arc<Self>, server: TcpStream) -> io::Result<()> {
        let postgres = TcpStream::connect((self.postgres.0.as_str(), self.postgres.1)).await?;
        // A message goes on at once. It would wait 40 ms until the one before it is confirmed.
        server.set_nodelay(true)?;
        postgres.set_nodelay(true)?;
        let (mut asked, mut answer) = server.into_split();
        let (mut answered, mut ask) = postgres.into_split();
        let is_answer_lost = AtomicBool::new(false);
        let asking = async {
            // The first message of a connection says no kind.
            let hello = message(&mut asked, None).await?;
            ask.write_all(&hello).await?;
            loop {
                let kind = asked.read_u8().await?;
                let message = message(&mut asked, Some(kind)).await?;
                // Execute, or a simple Query, whose text follows its kind and length.
                if matches!(kind, b'E' | b'Q') && self.fails_now(&message[5..]) {
                    if self.failure != Failure::Unanswered {
                        return Ok(());
                    }
                    is_answer_lost.store(true, Ordering::SeqCst);
                }
                ask.write_all(&message).await?;
            }
        };
        let answering = async {
            loop {
                let kind = answered.read_u8().await?;
                let message = message(&mut answered, Some(kind)).await?;
                if !is_answer_lost.load(Ordering::SeqCst) {
                    answer.write_all(&message).await?;
                } else if kind == b'Z' {
                    // Ready for the next one: this one is done.
                    return Ok(());
                }
            }
        };
        tokio::select! {
            ended = asking => ended,
            ended = answering => ended,
        }
    }
}

/// The rest of a message whose `kind` has been read, with it.
async fn message(from: &mut (impl AsyncReadExt + Unpin), kind: Option<u8>) -> io::Result<Vec<u8>> {
    let length = from.read_u32().await?;
    let mut message: Vec<u8> = kind.into_iter().chain(length.to_be_bytes()).collect();
    let start = message.len();
    let rest = usize::try_from(length).unwrap_or_default();
    message.resize(start + rest.saturating_sub(4), 0);
    from.read_exact(&mut message[start..]).await?;
    Ok(message)
}

/// Another server of the installation, whose statements go over a [`Wire`].
pub(crate) struct Server {
    pub(crate) service: Arc<PgService>,
    wire: Arc<Wire>,
    pub(crate) pool: PgPool,
    listening: JoinHandle<()>,
}

impl Server {
    async fn new(w: &OnCallWorld, failure: Failure, at: usize) -> TestResult<Self> {
        Self::with_followers(w, failure, at, &FormFollowUpStateChangeRelay::new()).await
    }

    /// One that tells `followers`, who made a request in a form, of each state its record moves to.
    pub(crate) async fn with_followers(
        w: &OnCallWorld,
        failure: Failure,
        at: usize,
        followers: &FormFollowUpStateChangeRelay,
    ) -> TestResult<Self> {
        let options = w.pool.connect_options().as_ref().clone();
        let wire = Arc::new(Wire {
            postgres: (options.get_host().to_string(), options.get_port()),
            failure,
            at,
            statements: AtomicUsize::new(0),
            saved_at: AtomicUsize::new(0),
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let options = options
            .host("127.0.0.1")
            .port(listener.local_addr()?.port())
            .ssl_mode(PgSslMode::Disable);
        let of_all = Arc::clone(&wire);
        let listening = tokio::spawn(async move {
            while let Ok((server, _)) = listener.accept().await {
                tokio::spawn(Arc::clone(&of_all).carry(server));
            }
        });
        let pool = PgPoolOptions::new()
            .max_connections(3)
            .connect_lazy_with(options);

        let dashboard = DashboardUrl::new(true, "oneuptime.example.com");
        let run_starter = RunStarterRelay::default();
        run_starter.fill(Arc::clone(&w.starter));
        let mut hooks = PgHookRegistry::new();
        register_base_model_hooks(
            &mut hooks,
            &ModelHookDeps::default()
                .with_postgres(pool.clone())
                .with_dashboard_url(dashboard.clone())
                .with_on_call_run_feed(w.run_feed.clone()),
        )?;
        register_model_hooks(
            &mut hooks,
            &IncidentsHookDeps::new(false)
                .with_postgres(pool.clone())
                .with_dashboard_url(dashboard)
                .with_run_starter(run_starter)
                .with_form_follow_up_state_changes(followers.clone())
                .with_cache(Arc::clone(&w.cache) as Arc<dyn CacheBackend>),
        )?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        ));
        Ok(Self {
            service,
            wire,
            pool,
            listening,
        })
    }

    /// One that nothing goes wrong with.
    async fn sound(w: &OnCallWorld) -> TestResult<Self> {
        Self::new(w, Failure::Lost, usize::MAX).await
    }

    /// How many statements it sent.
    pub(crate) fn statements(&self) -> usize {
        self.wire.statements.load(Ordering::SeqCst)
    }

    /// Which of its statements are to end in `failure`, on another server that makes the same change.
    /// Before the change is saved, a server that stops has changed nothing, and an answer that is
    /// lost is a statement that is.
    pub(crate) fn statements_that_fail(&self, failure: Failure) -> RangeInclusive<usize> {
        let first = match failure {
            Failure::Lost => 1,
            Failure::Unanswered | Failure::Stopped => self.wire.saved_at.load(Ordering::SeqCst),
        };
        first.max(1)..=self.statements()
    }

    pub(crate) async fn update(&self, kind: Kind, record: Uuid, data: Value) -> TestResult {
        let table = table(kind.table())?;
        let props = InteractionProps::root();
        self.service
            .update_one_by_id(table, record, object(data), None, &props)
            .await?;
        Ok(())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

fn table(name: &str) -> TestResult<&'static PgTableDescriptor> {
    Ok(find_table(name).ok_or("no such table")?)
}

pub(crate) fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// What changes about a record, and pages somebody.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// An incident gets serious: one rule pages Ada for it, another keeps Bob informed.
    Severity,
    /// An alert gets serious whose page waits for working hours: a rule pages Ada at once now.
    SeverityOfOneThatWaits,
    /// Cat becomes an alert's owner: a rule pages Ada for what is hers.
    NewOwner,
    /// Cat is no owner of an alert any more: a rule pages Ada for what is not hers.
    OwnerLeaves,
}

impl Change {
    const fn kind(self) -> Kind {
        match self {
            Self::Severity => Kind::Incident,
            _ => Kind::Alert,
        }
    }

    /// Whom it pages, by name.
    const fn pages(self) -> &'static [&'static str] {
        match self {
            Self::Severity => &["Ada", "Bob"],
            _ => &["Ada"],
        }
    }

    /// Writes the rules that page for it.
    async fn write_rules(self, w: &OnCallWorld) -> TestResult {
        let kind = self.kind();
        let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
        let rule = w
            .on_call_rule(kind, "Serious", "Right Away", Severity::Critical, &[policy])
            .await?;
        match self {
            Self::Severity => {
                let policy = w.policy("Sales", &[(&[BOB], 30)]).await?;
                observed_by(w, policy).await?;
            }
            Self::SeverityOfOneThatWaits => {
                let (name, when) = ("Office", "Working Hours");
                let office = w
                    .on_call_rule(kind, name, when, Severity::Low, &[policy])
                    .await?;
                outside_working_hours(w, kind, office).await?;
            }
            Self::NewOwner | Self::OwnerLeaves => {
                let operator = if self == Self::NewOwner {
                    "HasAnyOf"
                } else {
                    "HasNoneOf"
                };
                let criteria = json!({ "schemaVersion": 1, "filterCondition": "All",
                    "filters": [{ "field": "alertOwners", "operator": operator, "value": [CAT] }] });
                sqlx::query(r#"UPDATE "AlertOnCallRule" SET "criteria" = $2 WHERE "_id" = $1"#)
                    .bind(rule)
                    .bind(criteria)
                    .execute(&w.pool)
                    .await?;
            }
        }
        Ok(())
    }

    /// A record that is to change, about which nobody has been paged.
    async fn open(self, w: &OnCallWorld) -> TestResult<Uuid> {
        if self != Self::OwnerLeaves {
            return w.open(self.kind(), Severity::Low, &[]).await;
        }
        let alert = json!({ "projectId": PROJECT, "title": "Checkout down",
            Kind::Alert.severity_column(): Kind::Alert.severity(Severity::Low) });
        let mut create_by = CreateBy::new(object(alert), InteractionProps::root());
        create_by.misc_data_props = object(json!({ "ownerUsers": [CAT] }));
        let created = w.service.create_with(table("Alert")?, create_by).await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::parse_str(id.ok_or("the alert has no ID")?)?)
    }

    /// Makes the change through `server`.
    async fn make(self, w: &OnCallWorld, server: &Server, record: Uuid) -> TestResult {
        let owners = table("AlertOwnerUser")?;
        let props = InteractionProps::root();
        match self {
            Self::Severity | Self::SeverityOfOneThatWaits => {
                let kind = self.kind();
                let serious = json!({ kind.severity_column(): kind.severity(Severity::Critical) });
                server.update(kind, record, serious).await?;
            }
            Self::NewOwner => {
                let owner = json!({ "projectId": PROJECT, "alertId": record, "userId": CAT });
                server
                    .service
                    .create(owners, object(owner), &props, Vec::new())
                    .await?;
            }
            Self::OwnerLeaves => {
                let owner: Uuid = sqlx::query_scalar(
                    r#"SELECT "_id" FROM "AlertOwnerUser" WHERE "alertId" = $1"#,
                )
                .bind(record)
                .fetch_one(&w.pool)
                .await?;
                server
                    .service
                    .delete_one_by_id(owners, owner, false, &props)
                    .await?;
            }
        }
        Ok(())
    }

    async fn is_saved(self, w: &OnCallWorld, record: Uuid) -> TestResult<bool> {
        let (kind, serious) = (self.kind(), self.kind().severity(Severity::Critical));
        let sql = match self {
            Self::Severity | Self::SeverityOfOneThatWaits => format!(
                r#"SELECT "{}" = '{serious}' FROM "{}" WHERE "_id" = $1"#,
                kind.severity_column(),
                kind.table()
            ),
            Self::NewOwner | Self::OwnerLeaves => format!(
                r#"SELECT EXISTS (SELECT 1 FROM "AlertOwnerUser"
                                  WHERE "alertId" = $1 AND "deletedAt" IS NULL) = {}"#,
                self == Self::NewOwner
            ),
        };
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(record)
            .fetch_one(&w.pool)
            .await?)
    }
}

/// Has a rule keep the people of `policy` informed of serious incidents.
async fn observed_by(w: &OnCallWorld, policy: Uuid) -> TestResult {
    let serious = Severity::Critical;
    let rule = w
        .on_call_rule(Kind::Incident, "Informed", "Right Away", serious, &[policy])
        .await?;
    sqlx::query(r#"UPDATE "IncidentOnCallRule" SET "pageAs" = 'Observers' WHERE "_id" = $1"#)
        .bind(rule)
        .execute(&w.pool)
        .await?;
    Ok(())
}

/// How many jobs wait that page for a change of the record.
async fn jobs_about(w: &OnCallWorld, record: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        r#"SELECT count(*) FROM "ou_jobs"
           WHERE "payload"->>'jobName' = 'RecordChangedPaging'
             AND "payload"->'data'->>'recordId' = $1::text
             AND "status" IN ('queued', 'running')"#,
    )
    .bind(record)
    .fetch_one(&w.pool)
    .await?)
}

/// How many policies are on the record that have no run about it.
async fn policies_without_run(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<i64> {
    let (table, triggered_by) = (kind.table(), kind.triggered_by());
    let record_column = format!("{}{}Id", table[..1].to_lowercase(), &table[1..]);
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT count(*) FROM "{table}OnCallDutyPolicy" policy
           WHERE policy."{record_column}" = $1 AND NOT EXISTS (
               SELECT 1 FROM "{RUNS}" run
               WHERE run."{triggered_by}" = $1
                 AND run."onCallDutyPolicyId" = policy."onCallDutyPolicyId")"#
    )))
    .bind(record)
    .fetch_one(&w.pool)
    .await?)
}

/// The worker of another server.
async fn worker_of(w: &OnCallWorld) -> TestResult<WorkerRuntime> {
    worker_with_service(w, &w.service).await
}

/// The worker of a server that writes through `service`.
pub(crate) async fn worker_with_service(
    w: &OnCallWorld,
    service: &Arc<PgService>,
) -> TestResult<WorkerRuntime> {
    let run_starter = RunStarterRelay::default();
    run_starter.fill(Arc::clone(&w.starter));
    let queue = Arc::new(PgQueueBackend::new(w.pool.clone()));
    worker(&w.pool, service, queue, run_starter).await
}

/// Runs the jobs that wait as if their time had come: whether each came to a good end.
pub(crate) async fn run_follow_up_jobs(
    w: &OnCallWorld,
    worker: &WorkerRuntime,
) -> TestResult<Vec<bool>> {
    end_wait_of_jobs(w).await?;
    take_jobs(worker).await
}

/// The time has come of the jobs that wait.
pub(crate) async fn end_wait_of_jobs(w: &OnCallWorld) -> TestResult {
    let sql = r#"UPDATE "ou_jobs" SET "available_at" = now() WHERE "status" = 'queued'"#;
    run_sql(w, sql).await
}

/// Runs the jobs whose time has come, one after the other: whether each came to a good end.
pub(crate) async fn take_jobs(worker: &WorkerRuntime) -> TestResult<Vec<bool>> {
    let mut ended = Vec::new();
    let queue = QueueName::RecordCreatedFollowUp;
    while let Some(outcome) = worker
        .process_next_job(queue)
        .await
        .map_err(|error| error.to_string())?
    {
        ended.push(matches!(
            outcome,
            JobProcessOutcome::OneOff {
                succeeded: true,
                ..
            }
        ));
    }
    Ok(ended)
}

/// Makes `change` once for each statement of it that can end in `failure`, and sees whom it paged
/// a minute later.
async fn pages_once(change: Change, failure: Failure) -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let kind = change.kind();
    change.write_rules(&w).await?;

    let sound = Server::sound(&w).await?;
    let record = change.open(&w).await?;
    assert!(w.people_notified(kind, record).await?.is_empty());
    change.make(&w, &sound, record).await?;
    let people = w
        .wait_for_people(kind, record, change.pages().len())
        .await?;
    assert_eq!(people.len(), change.pages().len(), "{people:?}");
    assert_eq!(jobs_about(&w, record).await?, 0, "nothing is left to do");
    let statements = sound.statements();
    let mut cases = Vec::new();
    for at in sound.statements_that_fail(failure) {
        cases.push((change.open(&w).await?, at));
    }
    // What the creates left to do is none of this test's.
    run_sql(&w, r#"DELETE FROM "ou_jobs""#).await?;

    let made: Vec<(Uuid, bool, i64, String)> = stream::iter(cases)
        .map(|(record, at)| {
            let w = &w;
            async move {
                let server = Server::new(w, failure, at).await?;
                let answer = change.make(w, &server, record).await;
                on_their_way::finish().await;
                server.pool.close().await;
                let is_saved = change.is_saved(w, record).await?;
                let what = format!("{failure:?} at {at} of {statements}, answered {answer:?}");
                assert!(is_saved || answer.is_err(), "{what}");
                TestResult::Ok((record, is_saved, jobs_about(w, record).await?, what))
            }
        })
        .buffer_unordered(AT_ONCE)
        .try_collect()
        .await?;
    let is_left_to_job = made.iter().any(|(_, saved, jobs, _)| *saved && *jobs > 0);
    assert!(is_left_to_job, "{made:#?}");

    let worker = worker_of(&w).await?;
    let ended = run_follow_up_jobs(&w, &worker).await?;
    assert!(ended.iter().all(|ended| *ended), "{ended:?}");
    w.run_job(0).await?;
    w.settle().await;
    let mut wrong = Vec::new();
    for (record, is_saved, jobs, what) in made {
        let mut people = w.people_notified(kind, record).await?;
        people.sort();
        let expected = if is_saved { change.pages() } else { &[] };
        let unpaged = policies_without_run(&w, kind, record).await?;
        if people != expected || unpaged > 0 || (!is_saved && jobs > 0) {
            wrong.push(format!(
                "{what}: saved {is_saved}, {jobs} jobs, paged {people:?}, {unpaged} policies \
                 without a run, {:?}",
                w.runs(kind, record).await?
            ));
        }
        assert_eq!(jobs_about(&w, record).await?, 0);
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

/// Each failure in a test of its own: a change has many statements.
macro_rules! whatever_fails {
    ($($name:ident: $change:expr;)+) => {$(
        mod $name {
            use super::{pages_once, Change, Failure, TestResult};

            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn when_a_statement_is_lost() -> TestResult {
                pages_once($change, Failure::Lost).await
            }

            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn when_an_answer_is_lost() -> TestResult {
                pages_once($change, Failure::Unanswered).await
            }

            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn when_the_server_stops() -> TestResult {
                pages_once($change, Failure::Stopped).await
            }
        }
    )+};
}

whatever_fails! {
    an_incident_that_gets_serious_pages_once: Change::Severity;
    a_page_that_waits_starts_once: Change::SeverityOfOneThatWaits;
    a_new_owner_pages_once: Change::NewOwner;
    an_owner_who_leaves_pages_once: Change::OwnerLeaves;
}

/// No run can be written for a while. The policy is not put on the incident meanwhile, where it
/// would pass for one that paged: the job tries again until it has its run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_goes_on_the_incident_only_with_its_run() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let (kind, serious) = (Kind::Incident, Severity::Critical);
    w.on_call_rule(kind, "Serious", "Right Away", serious, &[policy])
        .await?;
    let incident = w.open(kind, Severity::Low, &[]).await?;
    run_sql(
        &w,
        &format!(
            r#"DELETE FROM "ou_jobs";
               CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN RAISE EXCEPTION 'the connection was lost'; END $$;
               CREATE TRIGGER refuse BEFORE INSERT ON "{RUNS}"
               FOR EACH ROW EXECUTE FUNCTION refuse()"#
        ),
    )
    .await?;
    let severity = json!({ kind.severity_column(): kind.severity(serious) });
    w.change(kind.table(), incident, severity).await?;
    assert_eq!(policies_without_run(&w, kind, incident).await?, 0);

    let worker = worker_of(&w).await?;
    assert_eq!(run_follow_up_jobs(&w, &worker).await?, [false]);
    assert_eq!(policies_without_run(&w, kind, incident).await?, 0);
    run_sql(&w, &format!(r#"DROP TRIGGER refuse ON "{RUNS}""#)).await?;
    assert_eq!(run_follow_up_jobs(&w, &worker).await?, [true]);
    assert_eq!(w.wait_for_people(kind, incident, 1).await?, ["Ada"]);
    let on_it: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyId" FROM "IncidentOnCallDutyPolicy" WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(on_it, [policy]);
    Ok(())
}

/// How many statements wait to write a run.
async fn writers_held_up(w: &OnCallWorld) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT count(*) FROM pg_locks
           WHERE NOT granted AND relation = '"{RUNS}"'::regclass
             AND database = (SELECT oid FROM pg_database WHERE datname = current_database())"#
    )))
    .fetch_one(&w.pool)
    .await?)
}

/// An incident gets serious, and a label in the same moment. Both have its rules run, and the
/// second finds what the first started: Bob hears of it once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_changes_in_the_same_moment_page_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let kind = Kind::Incident;
    let policy = w.policy("Sales", &[(&[BOB], 30)]).await?;
    observed_by(&w, policy).await?;
    let label = w
        .create_row(
            "Label",
            json!({ "projectId": PROJECT, "name": "Shop", "color": "#dc2626" }),
        )
        .await?;
    let incident = w.open(kind, Severity::Low, &[]).await?;

    // Runs can be read, and not written.
    let mut held_up = w.pool.begin().await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"LOCK TABLE "{RUNS}" IN EXCLUSIVE MODE"#
    )))
    .execute(&mut *held_up)
    .await?;
    let mut changes = Vec::new();
    let serious = json!({ kind.severity_column(): kind.severity(Severity::Critical) });
    for (change, is_saved) in [
        (
            serious,
            format!(
                r#"SELECT "{}" = '{}' FROM "Incident" WHERE "_id" = $1"#,
                kind.severity_column(),
                kind.severity(Severity::Critical)
            ),
        ),
        (
            json!({ "labels": [label] }),
            r#"SELECT EXISTS (SELECT 1 FROM "IncidentLabel" WHERE "incidentId" = $1)"#.to_string(),
        ),
    ] {
        let server = Server::sound(&w).await?;
        changes.push(tokio::spawn(async move {
            server.update(kind, incident, change).await
        }));
        while !sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(is_saved.as_str()))
            .bind(incident)
            .fetch_one(&w.pool)
            .await?
        {
            sleep(Duration::from_millis(10)).await;
        }
    }
    // The second has all the time it needs to come as far as the first, if it does.
    for _ in 0..40 {
        if writers_held_up(&w).await? > 1 {
            break;
        }
        sleep(Duration::from_millis(25)).await;
    }
    held_up.commit().await?;
    for change in changes {
        change.await??;
    }
    w.wait_for_people(kind, incident, 1).await?;
    w.run_job(0).await?;
    w.settle().await;
    assert_eq!(w.people_notified(kind, incident).await?, ["Bob"]);
    assert_eq!(w.runs(kind, incident).await?.len(), 1);
    Ok(())
}
