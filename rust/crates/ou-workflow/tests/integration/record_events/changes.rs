//! What makes sure that a change starts the workflows that wait for it (#18843): the job that is
//! written together with it. Here the workflows cannot be read for a while, the queue takes no
//! run, or the server stops as soon as the change is saved.

use super::*;
use async_trait::async_trait;
use ou_cache::LocalCacheBackend;
use ou_db_pg::WORKFLOWS_OF_CHANGE_JOB;
use ou_workers::consumers::workflows_of_change::WorkflowsOfChangeConsumer;
use ou_workers::cron::{WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use std::time::Duration;
use tokio::sync::Notify;

/// How long anything here may take.
const LIMIT: Duration = Duration::from_secs(60);

/// What stands between a change that is saved and the start of its workflows.
#[derive(Debug, Clone, Copy)]
enum Trouble {
    /// The project's workflows cannot be read.
    Unread,
    /// The queue takes no run.
    Unqueued,
    /// The server stops as it comes to start them.
    Stopped,
}

const TROUBLES: [Trouble; 3] = [Trouble::Unread, Trouble::Unqueued, Trouble::Stopped];

/// The emitter of a server that stops as it comes to start workflows.
struct Stopping {
    real: Arc<PgWorkflowTriggerEmitter>,
    stopped: Notify,
}

impl Stopping {
    async fn stop<T>(&self) -> T {
        self.stopped.notify_one();
        std::future::pending().await
    }
}

#[async_trait]
impl WorkflowTriggerEmitter for Stopping {
    async fn emit_workflow(&self, _event: WorkflowTriggerEvent) {
        self.stop().await
    }

    async fn emit_change(&self, _change: &WorkflowChange) -> Result<(), DbError> {
        self.stop().await
    }

    async fn is_awaited(&self, event: &WorkflowTriggerEvent) -> bool {
        self.real.is_awaited(event).await
    }
}

/// The database layer of another server of `app`, which stops as it comes to start workflows, and
/// what says that it did.
fn stopping_server(app: &App) -> (PgService, Arc<Stopping>) {
    let emitter = Arc::new(Stopping {
        real: app.emitter.clone(),
        stopped: Notify::new(),
    });
    let config = PgServiceConfig {
        encryption_secret: ENCRYPTION_SECRET.to_string(),
        workflow_emitter: Some(emitter.clone()),
        ..PgServiceConfig::default()
    };
    let executor = SqlxPgExecutor::new(app.pool.clone(), None);
    (PgService::new(Arc::new(executor), config), emitter)
}

async fn execute(pool: &PgPool, sql: &'static str) -> TestResult {
    sqlx::query(sql).execute(pool).await?;
    Ok(())
}

/// Has a server that has `trouble` make a write.
async fn write_in(
    app: &App,
    trouble: Trouble,
    write: impl AsyncFnOnce(&PgService) -> Result<u64, DbError>,
) -> TestResult {
    let pool = &app.pool;
    match trouble {
        Trouble::Unread => {
            rename_table(pool, "Workflow", "away").await?;
            let written = write(&app.service).await;
            rename_table(pool, "away", "Workflow").await?;
            written?;
        }
        Trouble::Unqueued => {
            let takes_no_run = r#"ALTER TABLE "ou_jobs"
                ADD CONSTRAINT "takes_no_run" CHECK ("queue" <> 'Workflow') NOT VALID"#;
            execute(pool, takes_no_run).await?;
            let written = write(&app.service).await;
            let takes_runs = r#"ALTER TABLE "ou_jobs" DROP CONSTRAINT "takes_no_run""#;
            execute(pool, takes_runs).await?;
            written?;
        }
        Trouble::Stopped => {
            let (service, server) = stopping_server(app);
            tokio::select! {
                written = write(&service) => {
                    return Err(format!("the write came to its end: {written:?}").into());
                }
                () = server.stopped.notified() => {}
            }
        }
    }
    Ok(())
}

/// Has the worker do the jobs of changes that wait, each twice, as though it had not heard that
/// the first came to its end. Returns how many jobs there were.
async fn do_waiting(app: &App) -> Fallible<usize> {
    let waiting: Vec<Value> = sqlx::query_scalar(
        "DELETE FROM ou_jobs WHERE queue = 'RecordCreatedFollowUp' RETURNING payload",
    )
    .fetch_all(&app.pool)
    .await?;
    let service = Arc::new(app.service.clone());
    let cache = Arc::new(LocalCacheBackend::new(10));
    let worker =
        WorkflowsOfChangeConsumer::new(ExecutorDeps::new(app.pool.clone(), service, cache));
    for payload in waiting.iter().chain(&waiting) {
        assert_eq!(payload["jobName"], json!(WORKFLOWS_OF_CHANGE_JOB));
        let job = WorkerJobContext::new(
            WORKFLOWS_OF_CHANGE_JOB,
            QueueName::RecordCreatedFollowUp,
            payload.clone(),
            JobDeadline::none(),
        );
        worker.run(job).await?;
    }
    Ok(waiting.len())
}

async fn rename_label(service: &PgService, label: Uuid, name: &str) -> Result<u64, DbError> {
    let labels = find_table("Label").ok_or_else(|| DbError::Database("no labels".to_string()))?;
    let written = row(json!({ "name": name }));
    let root = InteractionProps::root();
    service
        .update_one_by_id(labels, label, written, None, &root)
        .await
}

/// The names that the runs of `workflow` were given, of a label they were told of the change of.
/// Each of these runs has its job.
async fn names_given(app: &App, project: &str, workflow: &str) -> Fallible<Vec<String>> {
    let logs = run_logs(&app.pool, project).await?;
    let jobs = jobs(&app.pool).await?;
    let mut names = Vec::new();
    for run in logs.iter().filter(|run| run.workflow_id == workflow) {
        job_of(&jobs, run)?;
        let given = run.trigger_values.as_ref().ok_or("what it was given")?;
        let name = given["data"]["miscData"]["updatedFields"]["name"].as_str();
        names.push(name.ok_or("the name it was given")?.to_string());
    }
    names.sort();
    Ok(names)
}

/// A workflow that waits for a change or a deletion runs once for each, whatever comes between the
/// write and its start, and is given what that change wrote, also when the record has changed again
/// since.
#[tokio::test]
async fn a_change_starts_its_workflows_once_whatever_it_meets() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let labels = find_table("Label").ok_or("Label")?;
    for trouble in TROUBLES {
        let project = seed_project(pool, None, None, false).await?;
        let label = Uuid::parse_str(&create_label(&app, &project, "Staging").await?)?;
        let on_update = seed_workflow(pool, &project, "label-on-update", None, ON).await?;
        let either = "label-on-create-or-update";
        let on_either = seed_workflow(pool, &project, either, None, ON).await?;
        let on_delete = seed_workflow(pool, &project, "label-on-delete", None, ON).await?;

        write_in(&app, trouble, async |service| {
            rename_label(service, label, "Production").await
        })
        .await?;
        rename_label(&app.service, label, "Live").await?;
        assert_eq!(do_waiting(&app).await?, 1, "{trouble:?}");
        for workflow in [&on_update, &on_either] {
            let names = names_given(&app, &project, workflow).await?;
            assert_eq!(names, ["Live", "Production"], "{trouble:?}");
        }

        write_in(&app, trouble, async |service| {
            let root = InteractionProps::root();
            service.delete_one_by_id(labels, label, false, &root).await
        })
        .await?;
        assert_eq!(do_waiting(&app).await?, 1, "{trouble:?}");
        let logs = run_logs(pool, &project).await?;
        assert_eq!(logs.len(), 5, "{trouble:?}: {logs:?}");
        let run = run_of(&logs, &on_delete)?;
        let deleted = json!({ "data": { "_id": label } });
        assert_scheduled(run, &deleted)?;
        assert_queued(job_of(&jobs(pool).await?, run)?, run, &deleted)?;
    }
    Ok(())
}

/// A change that no workflow of its project waits for leaves no job: those that listen for it are
/// off, archived or another project's, or watch another field, or the record is private.
#[tokio::test]
async fn a_change_that_no_workflow_waits_for_leaves_no_job() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let other_project = seed_project(pool, None, None, false).await?;
    let label = Uuid::parse_str(&create_label(&app, &project, "Staging").await?)?;
    let needs = seed_incident_needs(pool, &project).await?;
    let private = seed_incident(pool, &project, needs, true, false).await?;
    let off = Seeded {
        is_enabled: false,
        ..ON
    };
    let archived = Seeded {
        is_archived: true,
        ..ON
    };
    let watches_color = json!({ "listen-on": { "color": true } });
    for (project, trigger, arguments, seeded) in [
        (&project, "label-on-update", None, off),
        (&project, "label-on-update", Some(watches_color), ON),
        (&project, "label-on-delete", None, archived),
        (&other_project, "label-on-update", None, ON),
        (&other_project, "label-on-delete", None, ON),
        (&project, "incident-on-update", None, ON),
        (&project, "incident-on-delete", None, ON),
    ] {
        seed_workflow(pool, project, trigger, arguments, seeded).await?;
    }

    // A server that stops as it comes to start workflows, and never comes to that here.
    let (service, _) = stopping_server(&app);
    let root = InteractionProps::root();
    for (table, id, written) in [
        ("Label", label, json!({ "name": "Production" })),
        ("Incident", private, json!({ "title": "Checkout is down" })),
    ] {
        let table = find_table(table).ok_or("the record's table")?;
        let updated = service.update_one_by_id(table, id, row(written), None, &root);
        assert_eq!(tokio::time::timeout(LIMIT, updated).await??, 1);
        let deleted = service.delete_one_by_id(table, id, false, &root);
        assert_eq!(tokio::time::timeout(LIMIT, deleted).await??, 1);
    }
    let left = jobs(pool).await?;
    assert!(left.is_empty(), "{left:?}");
    Ok(())
}

/// What OneUptime writes with SQL of its own and tells of once that is done starts its workflows a
/// little later where they cannot be started just then, each once, also when not even their job
/// can be queued at that moment.
#[tokio::test]
async fn a_change_told_of_afterwards_starts_its_workflows_later() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let label = Uuid::parse_str(&create_label(&app, &project, "Staging").await?)?;
    let on_update = seed_workflow(pool, &project, "label-on-update", None, ON).await?;
    let mut started = Vec::new();
    for trouble in [Trouble::Unread, Trouble::Unqueued] {
        write_in(&app, trouble, async |service| {
            service.announce_update("Label", &[label], &["name"]).await;
            Ok(1)
        })
        .await?;
        assert_eq!(do_waiting(&app).await?, 1, "{trouble:?}");
        started.push("Staging");
        let names = names_given(&app, &project, &on_update).await?;
        assert_eq!(names, started, "{trouble:?}");
    }

    let takes_none = r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "takes_none" CHECK (FALSE) NOT VALID"#;
    execute(pool, takes_none).await?;
    app.service
        .announce_update("Label", &[label], &["name"])
        .await;
    execute(
        pool,
        r#"ALTER TABLE "ou_jobs" DROP CONSTRAINT "takes_none""#,
    )
    .await?;
    let queued = tokio::time::timeout(LIMIT, async {
        while do_waiting(&app).await? == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    });
    queued.await??;
    started.push("Staging");
    let names = names_given(&app, &project, &on_update).await?;
    assert_eq!(names, started);
    Ok(())
}

/// A public note that is published starts the workflows that wait for a new one, once, whatever
/// comes between its write and their start.
#[tokio::test]
async fn a_note_starts_its_workflows_once_it_is_published_whatever_that_meets() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let table = find_table("IncidentPublicNote").ok_or("IncidentPublicNote")?;
    for trouble in TROUBLES {
        let project = seed_project(pool, None, None, false).await?;
        let of = seed_record_of_notes(pool, &project, "Incident").await?;
        let note = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO \"IncidentPublicNote\" (\"_id\", version, \"projectId\", \"incidentId\", note, \
             \"isPublished\") VALUES ($1, 1, $2::uuid, $3, 'We are looking into it', false)",
        )
        .bind(note)
        .bind(&project)
        .bind(of)
        .execute(pool)
        .await?;
        let on_create =
            seed_workflow(pool, &project, "incident-public-note-on-create", None, ON).await?;
        let either = "incident-public-note-on-create-or-update";
        let on_either = seed_workflow(pool, &project, either, None, ON).await?;

        write_in(&app, trouble, async |service| {
            let of_project = Some(project.clone());
            let new = service.awaited_create(table, note, of_project).await;
            let published = row(json!({ "isPublished": true }));
            let mut publish = UpdateBy::by_id(note, published, InteractionProps::root());
            publish
                .jobs
                .extend(new.as_ref().map(|new| (note, new.job())));
            let written = service.update_by(table, publish).await?;
            if let Some(new) = &new {
                service.start_awaited_workflows(new).await;
            }
            Ok(written)
        })
        .await?;
        assert!(do_waiting(&app).await? > 0, "{trouble:?}");
        let logs = run_logs(pool, &project).await?;
        assert_eq!(logs.len(), 2, "{trouble:?}: {logs:?}");
        let new = json!({ "data": { "_id": note } });
        let created = json!({ "data": { "_id": note }, "what-happened": "created" });
        for (workflow, values) in [(&on_create, new), (&on_either, created)] {
            let run = run_of(&logs, workflow)?;
            assert_scheduled(run, &values)?;
            job_of(&jobs(pool).await?, run)?;
        }
    }
    Ok(())
}

/// A server and the job of its change may start the workflows at the same time: each runs once
/// for that change, and again for the next, though it writes the same.
#[tokio::test]
async fn a_change_starts_each_workflow_once_however_often_it_is_told_of() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let on_update = seed_workflow(pool, &project, "label-on-update", None, ON).await?;
    let update = WorkflowTriggerEvent {
        trigger: "on-update".to_string(),
        data: row(json!({ "name": "Production" })),
        ..created("Label", Uuid::new_v4(), &project)
    };
    for changes in 1..=2 {
        let change = WorkflowChange::new(update.clone());
        let told = || app.emitter.emit_change(&change);
        let (a, b, c, d) = tokio::join!(told(), told(), told(), told());
        for told in [a, b, c, d] {
            told?;
        }
        let names = names_given(&app, &project, &on_update).await?;
        assert_eq!(names, vec!["Production"; changes]);
        assert_eq!(jobs(pool).await?.len(), changes);
    }
    Ok(())
}
