//! A run of OneUptime AI for an AI insight, an exception or a service is read by whoever may read
//! that (#18914), a task in Code by whoever may read what people added to its requests (#18916),
//! and work on a pull request by whoever may read that (#20680), over a real PostgreSQL: listed,
//! opened and counted, and so is what is read through the run, by a role limited to what its
//! holder owns, by one limited to a label, by one that a label blocks, by those that read the
//! whole project, and by a run of OneUptime's own for everybody who reads its report.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::ai_run_privacy::{AiRunCondition, AiRunReader};
use ou_db_pg::read_audience_reader::for_project;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, DbError, FindBy, HookContext, InteractionProps, ModelHooks, OnFind, ParamBinder,
    PermissionScope, PgHookRegistry, PgService, PgServiceConfig, PlanType, ScopePredicate,
    SqlParam, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::deleted_resource_limits::{give_label, id, stored};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: u128 = 1;
const TEAM: u128 = 2;
const LABEL: u128 = 3;

/// The hooks that hold the reads of runs, and of what names one, to the rule.
pub(crate) struct ReadsOfRuns {
    /// The column that names the run; `None` for the runs themselves.
    pub(crate) column: Option<&'static str>,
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

/// The records of `table` that `props` lists. Opening every seventh and counting them tells the
/// same.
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
    for record in all.keys().step_by(7) {
        let one = db.find_one_by_id(descriptor, *record, Some(&select), props);
        let is_opened = one.await?.is_some();
        assert_eq!(is_opened, listed.contains(record), "{table} {record}");
    }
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

/// A task in Code whose request holds `added`.
fn request(added: Value) -> Value {
    let request = json!({ "message": "Look into it", "context": [added] });
    json!({ "codeFixTaskType": "CodeRequest", "taskContext": { "request": request } })
}

/// Tasks whose request, or whose first reply, holds an exception, a monitor, the logs or a profile
/// of one of the three services, with a reply that holds nothing; and tasks that hold a note, an
/// exception named by no id, and an exception and a monitor that are gone.
async fn tasks_given_something(pool: &PgPool) -> TestResult<World> {
    let mut world = World::new(pool).await?;
    let project = id(PROJECT);
    world.runs.clear();
    world.pull_requests.clear();
    for table in ["AIAgentTaskPullRequest", "AIRun"] {
        let sql = format!(r#"DELETE FROM "{table}""#);
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(pool)
            .await?;
    }
    for (number, name) in [
        (10, "the owned one"),
        (20, "the labelled one"),
        (30, "the rest"),
    ] {
        let monitor = id(number + 5);
        stored(pool, "Monitor", monitor, project, json!({})).await?;
        for (kind, added) in [
            (
                "exception",
                json!({ "type": "Exception", "recordId": id(number + 1) }),
            ),
            ("monitor", json!({ "type": "Monitor", "recordId": monitor })),
            ("logs", json!({ "type": "Logs", "serviceId": id(number) })),
            (
                "profile",
                json!({ "type": "Profile", "serviceId": id(number) }),
            ),
        ] {
            let on_the_task = world
                .run(pool, format!("{kind} of {name}"), request(added.clone()))
                .await?;
            let note = json!({ "type": "Note", "text": "Look again" });
            let on_a_reply = world
                .run(pool, format!("later {kind} of {name}"), request(note))
                .await?;
            let mut reply = request(added);
            reply["codeTaskId"] = json!(on_a_reply);
            let what = format!("reply with {kind} of {name}");
            world.run(pool, what, reply).await?;
            for (what, task) in [("reply on", on_the_task), ("next reply on", on_a_reply)] {
                let reply = json!({ "codeTaskId": task });
                let what = format!("{what} {kind} of {name}");
                world.run(pool, what, reply).await?;
            }
        }
    }
    let owned = json!({ "monitorId": id(15), "teamId": id(TEAM) });
    stored(pool, "MonitorOwnerTeam", id(41), project, owned).await?;
    give_label(pool, "Monitor", id(25), id(LABEL)).await?;
    for (name, added) in [
        ("a note", json!({ "type": "Note", "text": "Look into it" })),
        ("no id", json!({ "type": "Exception", "recordId": "x" })),
        (
            "a gone exception",
            json!({ "type": "Exception", "recordId": id(62) }),
        ),
        (
            "a gone monitor",
            json!({ "type": "Monitor", "recordId": id(63) }),
        ),
    ] {
        world.run(pool, name.to_string(), request(added)).await?;
    }
    Ok(world)
}

#[tokio::test]
async fn a_task_is_read_by_those_who_may_read_what_was_added_to_its_requests() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool)?;
    let world = tasks_given_something(&pool).await?;
    let label = || [id(LABEL).to_string()];
    let of = |what: &[&str]| -> BTreeSet<String> {
        let named = |run: &&String| what.iter().any(|one| run.ends_with(one));
        world.runs.values().filter(named).cloned().collect()
    };
    let (owned, labelled, rest) = ("the owned one", "the labelled one", "the rest");
    let (note, no_id) = ("a note", "no id");
    let of_everyone = of(&[owned, labelled, rest, note, no_id]);
    assert_eq!(of_everyone.len(), 3 * 4 * 5 + 2);

    for name in ["ProjectMember", "Viewer"] {
        let block = UserPermission::block(name).with_labels(label());
        for (props, expected) in [
            (member(vec![role(name)]), of_everyone.clone()),
            (
                member(vec![role(name).with_scope(PermissionScope::Owned)]),
                of(&[owned, note, no_id]),
            ),
            (
                member(vec![role(name).with_labels(label())]),
                of(&[labelled, note, no_id]),
            ),
            (
                member(vec![role(name), block]),
                of(&[owned, rest, note, no_id]),
            ),
        ] {
            let runs = read(&db, "AIRun", &props, &world.runs).await?;
            assert_eq!(runs, expected, "{name}");
            let table = "AIAgentTaskPullRequest";
            let pull_requests = read(&db, table, &props, &world.pull_requests).await?;
            assert_eq!(pull_requests, expected, "{name}");
        }
    }
    let admin = member(vec![role("ProjectAdmin")]);
    let runs = read(&db, "AIRun", &admin, &world.runs).await?;
    assert_eq!(runs.len(), world.runs.len());

    // For a report, whose readers may be anybody: a team reads only what carries the label.
    let held = json!({
        "teamId": id(TEAM), "permission": "ProjectMember", "scope": "All",
        "isBlockPermission": false,
    });
    stored(&pool, "TeamPermission", id(70), id(PROJECT), held).await?;
    let its_label = json!({ "name": "Payments", "slug": "payments", "color": "#000000" });
    stored(&pool, "Label", id(LABEL), id(PROJECT), its_label).await?;
    let given =
        r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#;
    let given = sqlx::query(given).bind(id(70)).bind(id(LABEL));
    given.execute(&pool).await?;
    let audience = for_project(&pool, id(PROJECT)).await?;
    let runs = read(&db, "AIRun", &audience.read_props(), &world.runs).await?;
    assert_eq!(runs, of(&[owned, rest, note, no_id]));

    // A service that is deleted: its logs and profiles stay with those who read every service.
    sqlx::query(r#"DELETE FROM "Service" WHERE "_id" = $1"#)
        .bind(id(30))
        .execute(&pool)
        .await?;
    let whole = member(vec![role("ProjectMember")]);
    let runs = read(&db, "AIRun", &whole, &world.runs).await?;
    assert_eq!(runs, of_everyone);
    let limited = member(vec![
        role("ProjectMember"),
        UserPermission::block("ProjectMember").with_labels(label()),
    ]);
    let runs = read(&db, "AIRun", &limited, &world.runs).await?;
    for (kind, is_read) in [
        ("exception", true),
        ("monitor", true),
        ("logs", false),
        ("profile", false),
    ] {
        let run = format!("later {kind} of {rest}");
        assert_eq!(runs.contains(&run), is_read, "{kind}");
    }
    Ok(())
}

/// The turns that hold something are found by their task: the index is of use to the reads.
#[tokio::test]
async fn the_turns_that_hold_something_are_found_by_their_task() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let mut read = pool.begin().await?;
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *read)
        .await?;
    let reader = AiRunReader::of(&member(vec![role("ProjectMember")]));
    let mut binder = ParamBinder::new();
    let condition = AiRunCondition::Run(reader).compile("t", &mut binder)?;
    let sql = format!(
        r#"EXPLAIN SELECT t."_id" FROM "AIRun" t WHERE t."_id" = '{}' AND {condition}"#,
        id(1)
    );
    let mut plan = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql));
    for param in binder.into_params() {
        plan = match param {
            SqlParam::TextArray(texts) => plan.bind(texts),
            SqlParam::Uuid(id) => plan.bind(id),
            other => return Err(format!("{other:?}").into()),
        };
    }
    let plan = plan.fetch_all(&mut *read).await?.join("\n");
    assert!(plan.contains("IDX_AI_RUN_TASK_NAMES_ADDED"), "{plan}");
    Ok(())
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

/// What OneUptime AI does on pull requests: a review, a revision and an answer in the revision's
/// task on each. The fix of a private incident opened the first, a reply to that fix the second,
/// and a conversation about the incident the third; a fix of nothing private opened the fourth.
/// The fifth, and the first of another repository, are people's own.
async fn work_on_pull_requests(pool: &PgPool) -> TestResult<World> {
    let (project, incident) = (id(PROJECT), id(80));
    let (repository, another_repository) = (id(90), id(91));
    stored(pool, "Project", project, project, json!({})).await?;
    let private = json!({ "isPrivate": true });
    stored(pool, "Incident", incident, project, private).await?;
    let mut world = World {
        runs: BTreeMap::new(),
        pull_requests: BTreeMap::new(),
        next: 1000,
    };
    let of_incident = json!({ "triggeredByIncidentId": incident });
    let fix = world.run(pool, "the fix".into(), of_incident).await?;
    let reply = json!({ "codeTaskId": fix });
    let reply = world.run(pool, "its reply".into(), reply).await?;
    let another = world
        .run(
            pool,
            "another fix".into(),
            json!({ "codeFixTaskType": "CodeRequest" }),
        )
        .await?;
    for (number, opened_by) in [
        (1_u32, json!({ "aiRunId": fix })),
        (2, json!({ "aiRunId": reply })),
        (3, json!({ "carriedIncidentIds": [incident] })),
        (4, json!({ "aiRunId": another })),
    ] {
        let mut row = json!({ "codeRepositoryId": repository, "pullRequestNumber": number });
        if let (Some(row), Some(opened_by)) = (row.as_object_mut(), opened_by.as_object()) {
            row.extend(opened_by.clone());
        }
        let table = "AIAgentTaskPullRequest";
        let record = id(100 + u128::from(number));
        stored(pool, table, record, project, row).await?;
    }
    for (repository, number, name) in [
        (repository, 1, "the fix"),
        (repository, 2, "its reply"),
        (repository, 3, "a conversation"),
        (repository, 4, "another fix"),
        (repository, 5, "a person"),
        (another_repository, 1, "somebody else"),
    ] {
        let work_on = |host: &str| {
            let on = json!({ "codeRepositoryId": repository, "pullRequestNumber": number });
            json!({ "codeRepositoryId": repository, "taskContext": { host: on } })
        };
        let review = work_on("github");
        world
            .run(pool, format!("review for {name}"), review)
            .await?;
        let revision = work_on("codeHostPullRequest");
        let revision = world
            .run(pool, format!("revision for {name}"), revision)
            .await?;
        let reply = json!({ "codeTaskId": revision });
        world.run(pool, format!("answer for {name}"), reply).await?;
    }
    Ok(world)
}

/// What OneUptime AI does on a pull request it opened is read by those who may read the pull
/// request, and on another by everybody who reads the project's tasks.
#[tokio::test]
async fn work_on_a_pull_request_is_read_by_those_who_may_read_that() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool)?;
    let world = work_on_pull_requests(&pool).await?;
    let work_for = |names: &[&str]| -> BTreeSet<String> {
        ["review", "revision", "answer"]
            .iter()
            .flat_map(|kind| names.iter().map(move |name| format!("{kind} for {name}")))
            .collect()
    };
    let of_nobody = with(
        work_for(&["another fix", "a person", "somebody else"]),
        &["another fix"],
    );
    let of_incident = with(
        work_for(&["the fix", "its reply", "a conversation"]),
        &["the fix", "its reply"],
    );
    let everything: BTreeSet<String> = of_nobody.union(&of_incident).cloned().collect();

    let someone = member(vec![role("ProjectMember")]);
    let runs = read(&db, "AIRun", &someone, &world.runs).await?;
    assert_eq!(runs, of_nobody);
    let admin = member(vec![role("ProjectAdmin")]);
    let runs = read(&db, "AIRun", &admin, &world.runs).await?;
    assert_eq!(runs, everything);

    // A pull request that is only marked as deleted goes on keeping them.
    sqlx::query(r#"UPDATE "AIAgentTaskPullRequest" SET "deletedAt" = now()"#)
        .execute(&pool)
        .await?;
    let runs = read(&db, "AIRun", &someone, &world.runs).await?;
    assert_eq!(runs, of_nobody);

    // They own the incident now.
    let owner = json!({ "incidentId": id(80), "userId": id(4) });
    stored(&pool, "IncidentOwnerUser", id(81), id(PROJECT), owner).await?;
    let runs = read(&db, "AIRun", &someone, &world.runs).await?;
    assert_eq!(runs, everything);
    Ok(())
}

/// Parses `allocated=<N>kB` from PostgreSQL 17+ `EXPLAIN (MEMORY, SUMMARY)` output.
fn parse_explain_memory_kb(lines: &[String]) -> Option<u64> {
    for line in lines {
        if let Some((_, rest)) = line.split_once("allocated=") {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(kb) = digits.parse::<u64>() {
                return Some(kb);
            }
        }
    }
    None
}

/// Listing `AIRun`, `AIRunEvent`, `AIAgentTaskPullRequest`, and `RunnerJob` for a member limited
/// to owned records (or labels) must stay well under 20 MB of PostgreSQL planner memory so
/// concurrent Ask AI / AI insight reads cannot OOM PostgreSQL.
#[tokio::test]
async fn ai_run_privacy_planning_memory_stays_bounded_for_limited_member() -> TestResult {
    const MAX_PLANNING_MEMORY_KB: u64 = 20_480;
    const MAX_BACKEND_MEMORY_BYTES: i64 = (MAX_PLANNING_MEMORY_KB as i64) * 1024;
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);

    let owned_member = member(vec![
        role("ProjectMember").with_scope(PermissionScope::Owned),
        role("ReadDataSecurityIssue").with_scope(PermissionScope::Owned),
    ]);
    let labelled_member = member(vec![
        role("ProjectMember").with_labels([id(LABEL).to_string()]),
        role("ReadDataSecurityIssue").with_labels([id(LABEL).to_string()]),
    ]);

    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL jit = off").execute(&mut *tx).await?;
    let pg_version_num: i32 =
        sqlx::query_scalar("SELECT current_setting('server_version_num')::int")
            .fetch_one(&mut *tx)
            .await?;

    for (label, props) in [
        ("owned_member", &owned_member),
        ("labelled_member", &labelled_member),
    ] {
        let reader = AiRunReader::of(props);
        let queries: [(&str, Vec<AiRunCondition>); 4] = [
            ("AIRun", vec![AiRunCondition::Run(reader.clone())]),
            (
                "AIRunEvent",
                vec![AiRunCondition::NamesReadableRun {
                    column: "aiRunId".to_string(),
                    reader: reader.clone(),
                }],
            ),
            (
                "AIAgentTaskPullRequest",
                vec![
                    AiRunCondition::NamesReadableRun {
                        column: "aiRunId".to_string(),
                        reader: reader.clone(),
                    },
                    AiRunCondition::CarriesSeenRecords(reader.clone()),
                ],
            ),
            (
                "RunnerJob",
                vec![AiRunCondition::NamesReadableRun {
                    column: "aiRunId".to_string(),
                    reader: reader.clone(),
                }],
            ),
        ];

        for (table, conditions) in queries {
            let mut binder = ParamBinder::new();
            let project_param = binder.push(SqlParam::Uuid(id(PROJECT)));
            let mut clauses = vec![
                format!("t0.\"projectId\" = {project_param}"),
                "t0.\"deletedAt\" IS NULL".to_string(),
            ];
            for cond in &conditions {
                clauses.push(cond.compile("t0", &mut binder)?);
            }
            let select_sql = format!(
                "SELECT t0.\"_id\" FROM \"{table}\" t0 WHERE {} LIMIT 20",
                clauses.join(" AND ")
            );
            assert!(
                !select_sql.contains("EXISTS ("),
                "{label}/{table} must not use nested EXISTS: len={}",
                select_sql.len()
            );

            let params = binder.into_params();
            let before_bytes: i64 = sqlx::query_scalar(
                "SELECT COALESCE(SUM(total_bytes), 0)::bigint FROM pg_backend_memory_contexts",
            )
            .fetch_one(&mut *tx)
            .await?;

            // Verify planning via EXPLAIN with bound parameters (MEMORY on PG 17+, SUMMARY on all).
            let explain_opts = if pg_version_num >= 170_000 {
                "MEMORY, SUMMARY"
            } else {
                "SUMMARY"
            };
            let explain_sql = format!("EXPLAIN ({explain_opts}) {select_sql}");
            let plan_rows = ou_db_pg::bind_sqlx_params(
                sqlx::query(sqlx::AssertSqlSafe(explain_sql)).persistent(false),
                &params,
            )
            .fetch_all(&mut *tx)
            .await?;
            let plan_lines: Vec<String> = plan_rows
                .iter()
                .map(|row| row.try_get::<String, _>(0))
                .collect::<Result<_, _>>()?;
            assert!(
                plan_lines
                    .iter()
                    .any(|line| line.contains("Planning Time:")),
                "missing Planning Time in EXPLAIN for {label}/{table}: {plan_lines:?}"
            );
            if pg_version_num >= 170_000 {
                let allocated_kb = parse_explain_memory_kb(&plan_lines).ok_or_else(|| {
                    format!("no Memory line in EXPLAIN for {label}/{table}: {plan_lines:?}")
                })?;
                assert!(
                    allocated_kb < MAX_PLANNING_MEMORY_KB,
                    "{label}/{table} planner allocated {allocated_kb} kB (limit {MAX_PLANNING_MEMORY_KB} kB, sql_len={}):\n{}",
                    select_sql.len(),
                    plan_lines.join("\n")
                );
            }

            // Also execute the compiled query with bound parameters to prove runtime SQL validity.
            let rows = ou_db_pg::bind_sqlx_params(
                sqlx::query(sqlx::AssertSqlSafe(select_sql.clone())).persistent(false),
                &params,
            )
            .fetch_all(&mut *tx)
            .await?;
            assert!(rows.is_empty());

            let after_bytes: i64 = sqlx::query_scalar(
                "SELECT COALESCE(SUM(total_bytes), 0)::bigint FROM pg_backend_memory_contexts",
            )
            .fetch_one(&mut *tx)
            .await?;
            let growth_bytes = after_bytes.saturating_sub(before_bytes);
            assert!(
                growth_bytes < MAX_BACKEND_MEMORY_BYTES && after_bytes < MAX_BACKEND_MEMORY_BYTES * 2,
                "{label}/{table} backend memory grew by {growth_bytes} bytes (total {after_bytes} bytes, limit {MAX_BACKEND_MEMORY_BYTES}, sql_len={})",
                select_sql.len()
            );
        }
    }

    tx.rollback().await?;
    Ok(())
}
