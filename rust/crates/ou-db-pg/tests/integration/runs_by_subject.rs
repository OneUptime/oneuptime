//! A run of OneUptime AI for an AI insight, an exception or a service is read by whoever may read
//! that (#18914), over a real PostgreSQL: listed, opened and counted, and so is what is read
//! through the run, by a role limited to what its holder owns, by one limited to a label, by one
//! that a label blocks, by those that read the whole project, and by a run of OneUptime's own for
//! everybody who reads its report.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::ai_run_privacy::{AiRunCondition, AiRunReader};
use ou_db_pg::read_audience_reader::for_project;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, DbError, FindBy, HookContext, InteractionProps, ModelHooks, OnFind,
    PermissionScope, PgHookRegistry, PgService, PgServiceConfig, PlanType, ScopePredicate,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::deleted_resource_limits::{give_label, id, stored};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: u128 = 1;
const TEAM: u128 = 2;
const LABEL: u128 = 3;

/// The hooks that hold the reads of runs, and of what names one, to the rule.
struct ReadsOfRuns {
    /// The column that names the run; `None` for the runs themselves.
    column: Option<&'static str>,
}

#[async_trait]
impl ModelHooks for ReadsOfRuns {
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let reader = AiRunReader::of(&find_by.props);
        let condition = match self.column {
            Some(column) => AiRunCondition::NamesReadableRun {
                column: column.to_string(),
                reader,
            },
            None => AiRunCondition::Run(reader),
        };
        find_by.narrowed_by.push(ScopePredicate::AiRun(condition));
        Ok(OnFind::new(find_by))
    }
}

fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::default();
    for (table, column) in [("AIRun", None), ("AIAgentTaskPullRequest", Some("aiRunId"))] {
        hooks.register(table, Arc::new(ReadsOfRuns { column }))?;
    }
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// A member of the team who holds `permissions` in the project.
fn member(permissions: Vec<UserPermission>) -> InteractionProps {
    let project = id(PROJECT).to_string();
    let mut props = InteractionProps::for_user(id(4).to_string(), Some(project.clone()));
    props.user_team_ids = vec![id(TEAM).to_string()];
    props.current_plan = Some(PlanType::Enterprise);
    let access = UserTenantAccessPermission {
        permissions,
        is_sso_sign_in_awaited: false,
    };
    props.user_tenant_access_permission.insert(project, access);
    props
}

fn role(name: &str) -> UserPermission {
    UserPermission::allow(name).with_team(id(TEAM).to_string(), Some("Team"))
}

/// The records of `table` that `props` lists. Opening each and counting them tells the same.
async fn read(
    db: &PgService,
    table: &str,
    props: &InteractionProps,
    all: &BTreeMap<Uuid, String>,
) -> TestResult<BTreeSet<String>> {
    let descriptor = find_table(table).ok_or("no table")?;
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let of_project = Map::from_iter([("projectId".to_string(), json!(id(PROJECT)))]);
    let query = of_project.clone();
    let found = db
        .find_by(descriptor, query, Some(&select), None, 0, 100, props, false)
        .await?;
    let listed: BTreeSet<Uuid> = found
        .rows
        .iter()
        .filter_map(|row| Uuid::parse_str(row.get("_id")?.as_str()?).ok())
        .collect();
    let mut opened = BTreeSet::new();
    for record in all.keys() {
        let one = db.find_one_by_id(descriptor, *record, Some(&select), props);
        opened.extend(one.await?.map(|_| *record));
    }
    assert_eq!(opened, listed, "{table}");
    let counted = db.count_by(descriptor, of_project, None, props, false);
    assert_eq!(usize::try_from(counted.await?.count)?, listed.len());
    Ok(listed
        .iter()
        .filter_map(|record| all.get(record).cloned())
        .collect())
}

/// The names of the runs about `what`, each with its reply.
fn runs_about(what: &[&str]) -> BTreeSet<String> {
    ["insight", "exception", "logging", "speed"]
        .iter()
        .flat_map(|kind| what.iter().map(move |one| format!("{kind} of {one}")))
        .flat_map(|run| [format!("reply on {run}"), run])
        .collect()
}

/// Runs for an insight, an exception, the logs and a slow trace of three services - one that the
/// team owns, one that carries the label, one that has neither - each with a reply and a pull
/// request; one for an insight about a host with the label; one for an insight and one for an
/// exception that are gone; and one about nothing.
struct World {
    runs: BTreeMap<Uuid, String>,
    pull_requests: BTreeMap<Uuid, String>,
    next: u128,
}

impl World {
    async fn run(&mut self, pool: &PgPool, name: String, about: Value) -> TestResult<Uuid> {
        self.next += 2;
        let (run, pull_request) = (id(self.next), id(self.next + 1));
        let mut row = json!({ "runType": "CodeFix", "status": "Completed" });
        if let (Some(row), Some(about)) = (row.as_object_mut(), about.as_object()) {
            row.extend(about.clone());
        }
        stored(pool, "AIRun", run, id(PROJECT), row).await?;
        let opened = json!({ "aiRunId": run });
        stored(
            pool,
            "AIAgentTaskPullRequest",
            pull_request,
            id(PROJECT),
            opened,
        )
        .await?;
        self.runs.insert(run, name.clone());
        self.pull_requests.insert(pull_request, name);
        Ok(run)
    }

    async fn new(pool: &PgPool) -> TestResult<Self> {
        let project = id(PROJECT);
        stored(pool, "Project", project, project, json!({})).await?;
        let mut world = Self {
            runs: BTreeMap::new(),
            pull_requests: BTreeMap::new(),
            next: 1000,
        };
        for (number, name) in [
            (10, "the owned one"),
            (20, "the labelled one"),
            (30, "the rest"),
        ] {
            let [resource, exception, insight] = [0, 1, 2].map(|nth| id(number + nth));
            stored(pool, "Service", resource, project, json!({})).await?;
            let of_service = json!({ "primaryEntityId": resource });
            stored(pool, "TelemetryException", exception, project, of_service).await?;
            let about = json!({ "resourceType": "Service", "resourceId": resource });
            stored(pool, "AIInsight", insight, project, about).await?;
            let in_context = json!({ "telemetryServiceId": resource });
            for (kind, about) in [
                ("insight", json!({ "triggeredByAiInsightId": insight })),
                (
                    "exception",
                    json!({ "triggeredByTelemetryExceptionId": exception }),
                ),
                (
                    "logging",
                    json!({ "codeFixTaskType": "ImproveLogging", "taskContext": in_context }),
                ),
                (
                    "speed",
                    json!({ "codeFixTaskType": "FixPerformance", "taskContext": in_context }),
                ),
            ] {
                let run = format!("{kind} of {name}");
                let task = world.run(pool, run.clone(), about).await?;
                let reply = json!({ "codeTaskId": task });
                world.run(pool, format!("reply on {run}"), reply).await?;
            }
        }
        let owned = json!({ "serviceId": id(10), "teamId": id(TEAM) });
        stored(pool, "ServiceOwnerTeam", id(40), project, owned).await?;
        give_label(pool, "Service", id(20), id(LABEL)).await?;
        stored(pool, "Host", id(50), project, json!({})).await?;
        give_label(pool, "Host", id(50), id(LABEL)).await?;
        let about = json!({ "resourceType": "Host", "resourceId": id(50) });
        stored(pool, "AIInsight", id(51), project, about).await?;
        for (name, about) in [
            ("a host", json!({ "triggeredByAiInsightId": id(51) })),
            (
                "a gone insight",
                json!({ "triggeredByAiInsightId": id(60) }),
            ),
            (
                "a gone exception",
                json!({ "triggeredByTelemetryExceptionId": id(61) }),
            ),
            ("nothing", json!({ "codeFixTaskType": "CodeRequest" })),
        ] {
            world.run(pool, name.to_string(), about).await?;
        }
        Ok(world)
    }
}

/// `runs`, and `more`.
fn with(mut runs: BTreeSet<String>, more: &[&str]) -> BTreeSet<String> {
    runs.extend(more.iter().map(ToString::to_string));
    runs
}

#[tokio::test]
async fn a_run_is_read_by_those_who_may_read_what_it_is_for() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool)?;
    let world = World::new(&pool).await?;
    let label = || [id(LABEL).to_string()];

    let (owned, labelled, rest) = ("the owned one", "the labelled one", "the rest");
    let of_everyone = with(runs_about(&[owned, labelled, rest]), &["a host", "nothing"]);
    let of_admins = with(of_everyone.clone(), &["a gone insight", "a gone exception"]);
    let of_owner = with(runs_about(&[owned]), &["nothing"]);
    let of_label = with(runs_about(&[labelled]), &["a host", "nothing"]);
    let of_others = with(runs_about(&[owned, rest]), &["nothing"]);

    // A Viewer has no page of AI insights, and reads the runs about them by the same rule.
    for name in ["ProjectMember", "Viewer"] {
        let block = UserPermission::block(name).with_labels(label());
        for (props, expected) in [
            (member(vec![role(name)]), &of_everyone),
            (
                member(vec![role(name).with_scope(PermissionScope::Owned)]),
                &of_owner,
            ),
            (member(vec![role(name).with_labels(label())]), &of_label),
            (member(vec![role(name), block]), &of_others),
        ] {
            let runs = read(&db, "AIRun", &props, &world.runs).await?;
            assert_eq!(&runs, expected, "{name}");
            let table = "AIAgentTaskPullRequest";
            let pull_requests = read(&db, table, &props, &world.pull_requests).await?;
            assert_eq!(&pull_requests, expected, "{name}");
        }
    }
    for name in ["ProjectAdmin", "ProjectOwner"] {
        let runs = read(&db, "AIRun", &member(vec![role(name)]), &world.runs).await?;
        assert_eq!(runs, of_admins, "{name}");
    }
    // A role that reads pull requests and no runs.
    let table = "AIAgentTaskPullRequest";
    let code_viewer = member(vec![role("CodeViewer")]);
    let pull_requests = read(&db, table, &code_viewer, &world.pull_requests).await?;
    assert_eq!(pull_requests, of_everyone);
    Ok(())
}

/// What a run of OneUptime's own reads of the runs for its report: those for what no owner and no
/// label sets apart from somebody who reads it.
#[tokio::test]
async fn a_report_is_told_of_the_runs_that_all_its_readers_may_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool)?;
    let world = World::new(&pool).await?;
    let (project, permission) = (id(PROJECT), id(70));
    let (owned, labelled, rest) = ("the owned one", "the labelled one", "the rest");

    let audience = for_project(&pool, project).await?;
    assert!(audience.narrows_nobody());
    let runs = read(&db, "AIRun", &audience.read_props(), &world.runs).await?;
    let whole = with(runs_about(&[owned, labelled, rest]), &["a host", "nothing"]);
    assert_eq!(runs, whole);

    // A team reads only what it owns, then only what carries the label.
    let held = json!({
        "teamId": id(TEAM), "permission": "ProjectMember", "scope": "Owned",
        "isBlockPermission": false,
    });
    stored(&pool, "TeamPermission", permission, project, held).await?;
    let audience = for_project(&pool, project).await?;
    let runs = read(&db, "AIRun", &audience.read_props(), &world.runs).await?;
    let not_owned = with(runs_about(&[labelled, rest]), &["a host", "nothing"]);
    assert_eq!(runs, not_owned);

    sqlx::query(r#"UPDATE "TeamPermission" SET "scope" = 'All'"#)
        .execute(&pool)
        .await?;
    let label = json!({ "name": "Payments", "slug": "payments", "color": "#000000" });
    stored(&pool, "Label", id(LABEL), project, label).await?;
    let given =
        r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#;
    let given = sqlx::query(given).bind(permission).bind(id(LABEL));
    given.execute(&pool).await?;
    let audience = for_project(&pool, project).await?;
    let runs = read(&db, "AIRun", &audience.read_props(), &world.runs).await?;
    let not_labelled = with(runs_about(&[owned, rest]), &["nothing"]);
    assert_eq!(runs, not_labelled);
    Ok(())
}

/// A service is deleted: its runs stay with those who read every service. An exception that is
/// only marked as deleted is gone too.
#[tokio::test]
async fn a_run_for_what_is_gone_is_read_by_those_who_see_every_record() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool)?;
    let world = World::new(&pool).await?;
    for sql in [
        r#"DELETE FROM "Service" WHERE "_id" = $1"#,
        r#"UPDATE "TelemetryException" SET "deletedAt" = now() WHERE "primaryEntityId" = $1"#,
    ] {
        sqlx::query(sql).bind(id(10)).execute(&pool).await?;
    }
    let of_it = |props: InteractionProps| {
        let (db, world) = (&db, &world);
        async move {
            let runs = read(db, "AIRun", &props, &world.runs).await?;
            let named = |kind: &str| runs.contains(&format!("{kind} of the owned one"));
            TestResult::Ok((named("exception"), named("logging"), named("speed")))
        }
    };
    let owner = role("ProjectMember").with_scope(PermissionScope::Owned);
    assert_eq!(of_it(member(vec![owner])).await?, (false, false, false));
    let everyone = of_it(member(vec![role("ProjectMember")])).await?;
    assert_eq!(everyone, (false, true, true));
    let admin = of_it(member(vec![role("ProjectAdmin")])).await?;
    assert_eq!(admin, (true, true, true));
    Ok(())
}
