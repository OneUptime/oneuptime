//! The background queues, as OneUptime Health judges them (`QueueBacklog.ts`,
//! `QueueWorkersHealth.ts`): which the workers are behind on, by how long the
//! oldest job of each has waited, which no server takes jobs from, and what to
//! do about either on this install.
//!
//! The limits are Capacity's ([`crate::instance_capacity`]), and so are the
//! waits ([`read_waiting_jobs`]) and the settings that give the jobs more
//! room, so the two pages say the same of a queue.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;
use ou_config::EnvSource;
use sqlx::PgPool;

use crate::health_catalogue::{catalogue, finding, FindingBuilder, HealthFinding};
use crate::health_findings::{kubernetes_name, NOTIFICATIONS_QUEUE, PAGING_QUEUE};
use crate::instance_capacity::{
    is_queue_wait_near_limit, queue_wait_share_of_limit, QueueJobsRunBy, QUEUE_BACKLOG_CRITICAL_MS,
    TELEMETRY_QUEUE,
};
use crate::status_health::InstallationHealthLevel;
use crate::upgrade_health::behind_by_amount;

/// The queue of what the probes and the monitors send.
const MONITOR_INGEST_QUEUE: &str = "MonitorIngest";

/// The queues, the ones a stop hurts most first (`QUEUE_NAMING_ORDER`).
const NAMING_ORDER: [&str; 5] = [
    PAGING_QUEUE,
    NOTIFICATIONS_QUEUE,
    "Worker",
    "RecordCreatedFollowUp",
    MONITOR_INGEST_QUEUE,
];

/// How long OneUptime keeps a batch of telemetry that waits to be stored
/// (`TELEMETRY_BODY_LIFETIME_SECONDS`).
const TELEMETRY_KEPT_FOR_MS: f64 = 6.0 * 60.0 * 60.0 * 1000.0;

/// The jobs that are due and wait for a worker. `$1` is now.
const WAITING_JOBS_SQL: &str = r#"SELECT "queue", COUNT(*) AS "waiting",
       GREATEST(0.0, EXTRACT(EPOCH FROM ($1 - MIN("available_at")))::float8 * 1000.0) AS "oldest_ms"
  FROM "ou_jobs"
 WHERE "status" = 'queued'
   AND "available_at" <= $1
 GROUP BY "queue""#;

/// The queue whose workers take the jobs that `ou_jobs` keeps under `name`.
/// `MonitorIngest` waits in parts, one for each kind of report
/// (`incoming-email`): a part's name begins with a small letter, a queue's
/// with a capital one.
pub fn queue_of(name: &str) -> &str {
    if name.starts_with(|first: char| first.is_ascii_lowercase()) {
        MONITOR_INGEST_QUEUE
    } else {
        name
    }
}

/// The jobs of one queue that wait for a worker.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct WaitingJobs {
    /// How many.
    pub count: u64,
    /// How long the oldest has waited, in milliseconds.
    pub oldest_ms: f64,
}

/// The jobs that wait in each queue, with those of its parts. A queue in which
/// none waits is left out.
pub(crate) async fn read_waiting_jobs(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<BTreeMap<String, WaitingJobs>, sqlx::Error> {
    let rows: Vec<(String, i64, f64)> = sqlx::query_as(WAITING_JOBS_SQL)
        .bind(now)
        .fetch_all(pool)
        .await?;
    let mut waiting: BTreeMap<String, WaitingJobs> = BTreeMap::new();
    for (name, count, oldest_ms) in rows {
        let jobs = waiting.entry(queue_of(&name).to_string()).or_default();
        jobs.count = jobs.count.saturating_add(u64::try_from(count).unwrap_or(0));
        jobs.oldest_ms = jobs.oldest_ms.max(oldest_ms);
    }
    Ok(waiting)
}

/// Who works the queues on this install, as the process that checks knows it
/// (`InstallationHealthQueueWorkers`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QueueWorkers {
    /// The app, or workers apart from it.
    pub run_by: QueueJobsRunBy,
    /// The queues this process takes jobs from.
    pub worked_here: Vec<String>,
    /// The critical queues the install leaves to critical workers
    /// (`WORKER_QUEUES=-critical`).
    pub critical_queues: Vec<String>,
    /// The Helm release, which its deployments are named after.
    pub release: Option<String>,
    /// Whether telemetry writers store the telemetry (`TELEMETRY_WRITER_URL`).
    pub has_telemetry_writers: bool,
}

impl Default for QueueWorkers {
    /// The app works every queue, and this process none.
    fn default() -> Self {
        Self {
            run_by: QueueJobsRunBy::App,
            worked_here: Vec::new(),
            critical_queues: Vec::new(),
            release: None,
            has_telemetry_writers: false,
        }
    }
}

/// What more workers would only make worse, as the findings made before say:
/// it is fixed first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct JobsWaitFor {
    /// PostgreSQL is near its connection limit.
    pub postgres: bool,
    /// ClickHouse refuses inserts.
    pub clickhouse: bool,
}

/// What to do, and what fills it in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fix {
    words: &'static str,
    values: BTreeMap<String, String>,
}

impl Fix {
    /// The fix that the catalogue keeps under `key`.
    fn of(key: &str) -> Self {
        Self {
            words: catalogue().word(key),
            values: BTreeMap::new(),
        }
    }

    fn put_on(self, found: FindingBuilder) -> FindingBuilder {
        self.values
            .into_iter()
            .fold(found.fix(self.words), |found, (slot, value)| {
                found.value(&slot, value)
            })
    }
}

impl QueueWorkers {
    /// Who runs the jobs of `queue` (`getQueueJobsRunByOf`).
    fn run_by_of(&self, queue: &str) -> QueueJobsRunBy {
        if self
            .critical_queues
            .iter()
            .any(|critical| critical == queue)
        {
            QueueJobsRunBy::CriticalWorkers
        } else {
            self.run_by
        }
    }

    fn works_here(&self, queue: &str) -> bool {
        self.worked_here.iter().any(|here| here == queue)
    }

    /// What to do about `queue`, which the workers are behind on
    /// (`getQueueBacklogFix`): what its jobs wait for first, then this
    /// install's setting for more room, the one Capacity names.
    fn backlog_fix(
        &self,
        queue: &str,
        install_kind: InstallKind,
        jobs_wait_for: JobsWaitFor,
    ) -> Fix {
        if jobs_wait_for.postgres {
            return Fix::of("queueBacklogFix.postgresFirst");
        }
        if queue == TELEMETRY_QUEUE {
            if jobs_wait_for.clickhouse {
                return Fix::of("queueBacklogFix.clickhouseFirst");
            }
            if self.has_telemetry_writers {
                return Fix::of(if install_kind == InstallKind::DockerComposeQuickstart {
                    "queueBacklogFix.telemetryWritersOnQuickstart"
                } else {
                    "queueBacklogFix.telemetryWriters"
                });
            }
        }
        let run_by = self.run_by_of(queue);
        if let Some(setting) = catalogue().queue_jobs_setting(install_kind, run_by) {
            return Fix {
                words: &setting.template,
                values: setting.slots.clone(),
            };
        }
        Fix::of(if self.works_here(queue) {
            "queueBacklogFix.worksHere"
        } else if run_by == QueueJobsRunBy::CriticalWorkers {
            "queueBacklogFix.criticalWorkers"
        } else {
            "queueBacklogFix.workerTier"
        })
    }

    /// How to have a server take the jobs of `queues` again
    /// (`getNoWorkersFix`).
    fn no_workers_fix(&self, queues: &[String], install_kind: InstallKind) -> Fix {
        if queues.iter().any(|queue| self.works_here(queue)) {
            return Fix::of("noQueueWorkersFix.worksHere");
        }
        let are_critical = queues
            .iter()
            .all(|queue| self.run_by_of(queue) == QueueJobsRunBy::CriticalWorkers);
        let mut fix = Fix::of(match (install_kind, are_critical) {
            (InstallKind::DockerCompose, false) => "noQueueWorkersFix.dockerCompose",
            (InstallKind::DockerCompose, true) => {
                "noQueueWorkersFix.criticalWorkersOnDockerCompose"
            }
            (InstallKind::Kubernetes, false) => "noQueueWorkersFix.kubernetes",
            (InstallKind::Kubernetes, true) => "noQueueWorkersFix.criticalWorkersOnKubernetes",
            (InstallKind::DockerComposeQuickstart, false) => "noQueueWorkersFix.quickstart",
            (InstallKind::DockerComposeQuickstart, true) => {
                "noQueueWorkersFix.criticalWorkersOnQuickstart"
            }
            (InstallKind::Unknown, false) => "noQueueWorkersFix.unknown",
            (InstallKind::Unknown, true) => "noQueueWorkersFix.criticalWorkers",
        });
        if install_kind == InstallKind::Kubernetes {
            let (slot, tier) = if are_critical {
                ("criticalWorkerDeployment", "critical-worker")
            } else {
                ("workerDeployment", "worker")
            };
            let release = self.release.as_deref().unwrap_or("<release>");
            fix.values
                .insert(slot.to_string(), format!("{release}-{tier}"));
        }
        fix
    }
}

/// The Helm release this process is of: as the chart tells the app, else what
/// the name of its deployment begins with (`K8S_DEPLOYMENT_NAME`).
pub(crate) fn release_name(env: &EnvSource) -> Option<String> {
    kubernetes_name(env.get("HELM_RELEASE_NAME")).or_else(|| {
        let deployment = kubernetes_name(env.get("K8S_DEPLOYMENT_NAME"))?;
        ["-critical-worker", "-worker", "-app"]
            .iter()
            .find_map(|tier| deployment.strip_suffix(tier))
            .filter(|release| !release.is_empty())
            .map(str::to_string)
    })
}

/// How much waits in a queue that a server works.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct QueueLoad {
    pub queue: String,
    /// The jobs that wait in it.
    pub waiting: u64,
    /// How long the oldest of them has waited, in milliseconds, where that
    /// could be read.
    pub oldest_ms: Option<f64>,
}

/// What the findings of the queues are worded for.
#[derive(Debug, Clone, Copy)]
pub(crate) struct QueueFindings<'a> {
    pub workers: &'a QueueWorkers,
    pub install_kind: InstallKind,
    pub jobs_wait_for: JobsWaitFor,
    /// The page that shows the queues behind.
    pub admin_path: &'a str,
}

impl QueueFindings<'_> {
    /// The queues of `loads` that the workers are behind on, a finding each
    /// (`queueFindings`): those whose oldest job has waited past its limit, the
    /// one furthest past it first; then, of those whose wait could not be read,
    /// those in which more than `limit` jobs wait, the most first.
    pub(crate) fn behind(&self, loads: &[QueueLoad], limit: u64) -> Vec<HealthFinding> {
        let mut waited: Vec<(&QueueLoad, f64)> = loads
            .iter()
            .filter_map(|load| Some((load, load.oldest_ms?)))
            .filter(|(load, oldest_ms)| is_queue_wait_near_limit(&load.queue, *oldest_ms, false))
            .collect();
        waited.sort_by(|(left, left_ms), (right, right_ms)| {
            queue_wait_share_of_limit(&right.queue, *right_ms)
                .total_cmp(&queue_wait_share_of_limit(&left.queue, *left_ms))
        });
        let mut unread: Vec<&QueueLoad> = loads
            .iter()
            .filter(|load| load.oldest_ms.is_none() && load.waiting > limit)
            .collect();
        unread.sort_by_key(|load| Reverse(load.waiting));

        let by_wait = waited
            .into_iter()
            .map(|(load, oldest_ms)| self.waited(load, oldest_ms));
        let by_count = unread
            .into_iter()
            .map(|load| self.of_queue(load, InstallationHealthLevel::Warn).build());
        by_wait.chain(by_count).collect()
    }

    /// The finding of the queue of `load`, whose oldest job has waited
    /// `oldest_ms`: something to fix from an hour on, as in Capacity.
    fn waited(&self, load: &QueueLoad, oldest_ms: f64) -> HealthFinding {
        let level = if oldest_ms >= QUEUE_BACKLOG_CRITICAL_MS {
            InstallationHealthLevel::Fix
        } else {
            InstallationHealthLevel::Warn
        };
        let is_losing = load.queue == TELEMETRY_QUEUE && oldest_ms >= TELEMETRY_KEPT_FOR_MS;
        let words = match (is_losing, load.waiting > 0) {
            (false, true) => "queueWaited.withCount",
            (false, false) => "queueWaited.withoutCount",
            (true, true) => "telemetryQueueLosing.withCount",
            (true, false) => "telemetryQueueLosing.withoutCount",
        };
        let mut found = self
            .of_queue(load, level)
            .words(catalogue().word(words))
            .plural("waited", behind_by_amount(oldest_ms as u64));
        if is_losing {
            found = found.plural("lifetime", behind_by_amount(TELEMETRY_KEPT_FOR_MS as u64));
        }
        found.build()
    }

    /// The finding of the queue of `load`, in the catalogue's words: how many
    /// jobs wait in it.
    fn of_queue(&self, load: &QueueLoad, level: InstallationHealthLevel) -> FindingBuilder {
        let queue = load.queue.as_str();
        let mut found = finding(&format!("queue-backlog-{queue}"), level, self.install_kind)
            .value("queue", queue)
            .admin_path(self.admin_path)
            .guide_path(catalogue().guide("queueWorkers"));
        if load.waiting > 0 {
            found = found.value("count", load.waiting.to_string());
        }
        self.workers
            .backlog_fix(queue, self.install_kind, self.jobs_wait_for)
            .put_on(found)
    }

    /// The finding of `queues`, which no server takes jobs from, the ones a
    /// stop hurts most first; none when there are none.
    pub(crate) fn without_workers(&self, mut queues: Vec<String>) -> Option<HealthFinding> {
        if queues.is_empty() {
            return None;
        }
        queues.sort_by_key(|queue| {
            NAMING_ORDER
                .iter()
                .position(|named| named == queue)
                .unwrap_or(NAMING_ORDER.len())
        });
        let has = |name: &str| queues.iter().any(|queue| queue == name);
        let (words, level) = if has(PAGING_QUEUE) {
            ("noQueueWorkers.paging", InstallationHealthLevel::Fix)
        } else if has(NOTIFICATIONS_QUEUE) {
            ("noQueueWorkers.notifications", InstallationHealthLevel::Fix)
        } else {
            ("noQueueWorkers.other", InstallationHealthLevel::Warn)
        };
        let catalogue = catalogue();
        let found = finding("no-queue-workers", level, self.install_kind)
            .words(catalogue.word(words))
            .value("queues", queues.join(", "))
            .admin_path(catalogue.admin_path("queues"))
            .guide_path(catalogue.guide("queueWorkers"));
        let fix = self.workers.no_workers_fix(&queues, self.install_kind);
        Some(fix.put_on(found).build())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::health_findings::HealthThresholds;
    use crate::instance_capacity::{evaluate_queues, CapacityState, QueueReading, CAPACITY_QUEUES};
    use crate::HealthSettings;
    use ou_config::setup::InstallKind::{
        DockerCompose, DockerComposeQuickstart, Kubernetes, Unknown,
    };

    const MINUTE_MS: f64 = 60.0 * 1000.0;

    /// The queues the critical workers take.
    const CRITICAL_QUEUES: [&str; 4] = [
        "WorkerCritical",
        "MonitorIngest",
        "TelemetryMonitorEvaluation",
        "RecordCreatedFollowUp",
    ];

    fn load(queue: &str, waiting: u64, minutes: impl Into<Option<f64>>) -> QueueLoad {
        QueueLoad {
            queue: queue.to_string(),
            waiting,
            oldest_ms: minutes.into().map(|minutes| minutes * MINUTE_MS),
        }
    }

    fn names(queues: &[&str]) -> Vec<String> {
        queues.iter().map(|queue| (*queue).to_string()).collect()
    }

    /// Workers apart from the app, and none of them here.
    fn workers() -> QueueWorkers {
        QueueWorkers {
            run_by: QueueJobsRunBy::Workers,
            ..QueueWorkers::default()
        }
    }

    fn critical_workers() -> QueueWorkers {
        QueueWorkers {
            critical_queues: names(&CRITICAL_QUEUES),
            ..workers()
        }
    }

    fn findings(workers: &QueueWorkers, install_kind: InstallKind) -> QueueFindings<'_> {
        QueueFindings {
            workers,
            install_kind,
            jobs_wait_for: JobsWaitFor::default(),
            admin_path: "/admin/health/queues",
        }
    }

    /// The findings of `loads` on an install that could not be told.
    fn behind(loads: &[QueueLoad]) -> Vec<HealthFinding> {
        findings(&QueueWorkers::default(), Unknown)
            .behind(loads, HealthThresholds::default().queue_backlog)
    }

    fn sentences(found: &[HealthFinding]) -> Vec<&str> {
        found
            .iter()
            .map(|finding| finding.sentence.as_str())
            .collect()
    }

    /// What to do about `queue`, whose oldest job has waited twenty minutes.
    fn backlog_fix(findings: QueueFindings<'_>, queue: &str) -> String {
        findings
            .behind(&[load(queue, 50, 20.0)], 1000)
            .first()
            .and_then(|finding| finding.fix_sentence.clone())
            .unwrap_or_default()
    }

    /// What to do about `queues`, which no server works.
    fn no_workers_fix(
        workers: &QueueWorkers,
        install_kind: InstallKind,
        queues: &[&str],
    ) -> String {
        findings(workers, install_kind)
            .without_workers(names(queues))
            .and_then(|finding| finding.fix_sentence)
            .unwrap_or_default()
    }

    #[test]
    fn a_queue_is_behind_by_how_long_its_oldest_job_has_waited() {
        let found = behind(&[
            load("Runbook", 50, 15.0),
            // Many jobs, none of which has waited a minute.
            load("Telemetry", 1500, 0.8),
            load("Workflow", 0, 0.0),
        ]);
        assert_eq!(
            sentences(&found),
            ["The oldest job in the Runbook queue has waited 15 minutes (50 waiting), so the workers are behind."]
        );
        let finding = &found[0];
        assert_eq!(finding.id, "queue-backlog-Runbook");
        assert_eq!(finding.level, InstallationHealthLevel::Warn);
        assert_eq!(finding.title, "Background jobs");
        assert_eq!(finding.values["queue"], "Runbook");
        assert_eq!(finding.values["count"], "50");
        assert_eq!(finding.admin_path.as_deref(), Some("/admin/health/queues"));
        assert_eq!(
            finding.guide_path.as_deref(),
            Some(catalogue().guide("queueWorkers"))
        );
    }

    #[test]
    fn a_queue_whose_jobs_were_not_counted_says_how_long_alone() {
        let found = behind(&[load("Workflow", 0, 180.0)]);
        assert_eq!(
            sentences(&found),
            ["The oldest job in the Workflow queue has waited 3 hours, so the workers are behind."]
        );
        assert!(!found[0].values.contains_key("count"));
    }

    #[test]
    fn it_is_something_to_fix_from_an_hour_on() {
        let level = |minutes: f64| behind(&[load("Worker", 1, minutes)])[0].level;
        assert_eq!(level(59.9), InstallationHealthLevel::Warn);
        assert_eq!(level(60.0), InstallationHealthLevel::Fix);
    }

    #[test]
    fn every_queue_behind_is_named_the_furthest_past_its_own_limit_first() {
        let found = behind(&[
            load("Telemetry", 1, 12.0),
            load("WorkerCritical", 1, 3.0),
            load("Workflow", 1, 40.0),
            // Within its limit.
            load("Worker", 1, 5.0),
        ]);
        let ids: Vec<&str> = found.iter().map(|finding| finding.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "queue-backlog-Workflow",
                "queue-backlog-WorkerCritical",
                "queue-backlog-Telemetry"
            ]
        );
    }

    #[test]
    fn a_queue_whose_wait_was_not_read_is_judged_by_how_many_jobs_wait() {
        let found = behind(&[
            load("Telemetry", 5000, None),
            load("Worker", 6000, 1.0),
            load("AuditLogWrite", 9000, None),
            load("Workflow", 1000, None),
            load("WorkerCritical", 3, 90.0),
        ]);
        assert_eq!(
            sentences(&found),
            [
                "The oldest job in the WorkerCritical queue has waited 1 hour (3 waiting), so the workers are behind.",
                "9000 jobs are waiting in the AuditLogWrite queue, so the workers are behind.",
                "5000 jobs are waiting in the Telemetry queue, so the workers are behind.",
            ]
        );
        let levels: Vec<InstallationHealthLevel> =
            found.iter().map(|finding| finding.level).collect();
        assert_eq!(
            levels,
            [
                InstallationHealthLevel::Fix,
                InstallationHealthLevel::Warn,
                InstallationHealthLevel::Warn
            ]
        );
    }

    #[test]
    fn telemetry_that_waits_longer_than_it_is_kept_is_said_to_be_lost() {
        let found = behind(&[load("Telemetry", 7, 359.0)]);
        assert_eq!(
            sentences(&found),
            ["The oldest job in the Telemetry queue has waited 5 hours (7 waiting), so the workers are behind."]
        );
        let found = behind(&[load("Telemetry", 7, 420.0), load("Worker", 7, 420.0)]);
        assert_eq!(
            sentences(&found),
            [
                "The oldest batch in the Telemetry queue has waited 7 hours (7 waiting), longer than OneUptime keeps a batch (6 hours): telemetry that waits that long is lost before it is stored.",
                "The oldest job in the Worker queue has waited 7 hours (7 waiting), so the workers are behind.",
            ]
        );
        assert!(found
            .iter()
            .all(|finding| finding.level == InstallationHealthLevel::Fix));
    }

    #[test]
    fn capacity_and_the_finding_say_the_same_of_each_queue() {
        for queue in CAPACITY_QUEUES {
            for minutes in [0.0, 1.0, 2.0, 3.0, 5.0, 6.0, 9.0, 10.0, 11.0, 30.0, 61.0] {
                let reading = QueueReading {
                    queue: queue.to_string(),
                    oldest_waiting_ms: Some(minutes * MINUTE_MS),
                };
                let capacity = evaluate_queues(&[reading], false, false);
                assert_eq!(
                    !behind(&[load(queue, 1, minutes)]).is_empty(),
                    capacity.state == CapacityState::NearLimit,
                    "{queue} at {minutes} minutes"
                );
            }
        }
    }

    #[test]
    fn a_backlogs_fix_names_who_runs_the_jobs_on_this_install() {
        let app = QueueWorkers::default();
        let workers = workers();
        assert_eq!(
            backlog_fix(findings(&app, DockerCompose), "Worker"),
            "The app runs the background jobs: give it more memory and CPU, or start the worker profile of docker-compose.scale.yml to run them on workers of their own (COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml and COMPOSE_PROFILES=worker in config.env, with DISABLE_QUEUE_WORKERS=true)."
        );
        assert_eq!(
            backlog_fix(findings(&workers, DockerCompose), "Worker"),
            "Let more workers run: raise WORKER_REPLICAS in config.env, or let each run more jobs at once with WORKER_CONCURRENCY, and give them the memory and CPU to match."
        );
        assert_eq!(
            backlog_fix(findings(&app, Kubernetes), "Worker"),
            "The app pods run the background jobs while worker.enabled is false: raise app.replicaCount (app.keda.maxReplicas with KEDA), or turn the worker tier on."
        );
        assert_eq!(
            backlog_fix(findings(&workers, Kubernetes), "Worker"),
            "Let more workers run: raise worker.keda.maxReplicas with KEDA, or worker.replicaCount."
        );
        assert_eq!(
            backlog_fix(findings(&app, DockerComposeQuickstart), "Worker"),
            "The app works the queue itself: give the server more memory and CPU, and read the app's log for jobs that keep failing with docker compose -f compose.quickstart.yml logs app."
        );
        assert_eq!(
            backlog_fix(findings(&workers, DockerComposeQuickstart), "Worker"),
            "In .env beside compose.quickstart.yml, set DISABLE_QUEUE_WORKERS=false and leave WORKER_QUEUES out, so the app works every queue itself: the quickstart runs no worker containers. Then run docker compose -f compose.quickstart.yml up -d."
        );
    }

    #[test]
    fn a_critical_queues_backlog_is_the_critical_workers_where_there_are_some() {
        let critical = critical_workers();
        assert_eq!(
            backlog_fix(findings(&critical, DockerCompose), "WorkerCritical"),
            "Let more critical workers run: raise CRITICAL_WORKER_REPLICAS in config.env, and give them the memory and CPU to match."
        );
        assert_eq!(
            backlog_fix(findings(&critical, Kubernetes), "MonitorIngest"),
            "Let more critical workers run: raise criticalWorker.keda.maxReplicas with KEDA, or criticalWorker.replicaCount."
        );
        assert_eq!(
            backlog_fix(findings(&critical, DockerComposeQuickstart), "WorkerCritical"),
            "WORKER_QUEUES in .env beside compose.quickstart.yml leaves the critical queues to critical workers of their own, which the quickstart does not run. Remove WORKER_QUEUES from .env so the app works them too, then run docker compose -f compose.quickstart.yml up -d."
        );
        for queue in ["Worker", "WorkerNotifications", "Telemetry"] {
            assert_eq!(
                backlog_fix(findings(&critical, Kubernetes), queue),
                "Let more workers run: raise worker.keda.maxReplicas with KEDA, or worker.replicaCount.",
                "{queue}"
            );
        }
    }

    #[test]
    fn a_backlogs_fix_names_each_way_while_the_install_could_not_be_told() {
        let word = |case: &str| catalogue().word(&format!("queueBacklogFix.{case}"));
        let here = QueueWorkers {
            worked_here: names(&["MonitorIngest"]),
            ..workers()
        };
        assert_eq!(
            backlog_fix(findings(&here, Unknown), "MonitorIngest"),
            word("worksHere")
        );
        assert_eq!(
            backlog_fix(findings(&workers(), Unknown), "MonitorIngest"),
            word("workerTier")
        );
        let critical = critical_workers();
        assert_eq!(
            backlog_fix(findings(&critical, Unknown), "WorkerCritical"),
            word("criticalWorkers")
        );
        assert_eq!(
            backlog_fix(findings(&critical, Unknown), "Worker"),
            word("workerTier")
        );
    }

    #[test]
    fn what_the_jobs_wait_for_is_fixed_before_there_are_more_workers() {
        let word = |case: &str| catalogue().word(&format!("queueBacklogFix.{case}"));
        let workers = workers();
        let more_workers = backlog_fix(findings(&workers, Kubernetes), "Worker");
        let refusing = QueueFindings {
            jobs_wait_for: JobsWaitFor {
                clickhouse: true,
                ..JobsWaitFor::default()
            },
            ..findings(&workers, Kubernetes)
        };
        assert_eq!(backlog_fix(refusing, "Telemetry"), word("clickhouseFirst"));
        assert_eq!(backlog_fix(refusing, "Worker"), more_workers);
        let full = QueueFindings {
            jobs_wait_for: JobsWaitFor {
                postgres: true,
                clickhouse: true,
            },
            ..findings(&workers, Kubernetes)
        };
        for queue in ["Telemetry", "Worker"] {
            assert_eq!(backlog_fix(full, queue), word("postgresFirst"), "{queue}");
        }
    }

    #[test]
    fn telemetry_writers_store_what_waits_in_the_telemetry_queue() {
        let word = |case: &str| catalogue().word(&format!("queueBacklogFix.{case}"));
        let writers = QueueWorkers {
            has_telemetry_writers: true,
            ..workers()
        };
        assert_eq!(
            backlog_fix(findings(&writers, Kubernetes), "Telemetry"),
            word("telemetryWriters")
        );
        assert_eq!(
            backlog_fix(findings(&writers, DockerComposeQuickstart), "Telemetry"),
            word("telemetryWritersOnQuickstart")
        );
        assert_eq!(
            backlog_fix(findings(&writers, Kubernetes), "Worker"),
            backlog_fix(findings(&workers(), Kubernetes), "Worker")
        );
    }

    #[test]
    fn the_queues_no_server_works_are_named_the_most_urgent_first() {
        let workers = workers();
        let without = |queues: &[&str]| {
            findings(&workers, DockerCompose)
                .without_workers(names(queues))
                .map(|finding| (finding.id, finding.level, finding.sentence))
        };
        let found = |level: InstallationHealthLevel, sentence: &str| {
            Some(("no-queue-workers".to_string(), level, sentence.to_string()))
        };
        assert_eq!(without(&[]), None);
        assert_eq!(
            without(&["Workflow", "Worker", "WorkerNotifications", "WorkerCritical"]),
            found(
                InstallationHealthLevel::Fix,
                "No server takes jobs from these queues: WorkerCritical, WorkerNotifications, Worker, Workflow. On-call paging, escalations and heartbeat checks are not running."
            )
        );
        assert_eq!(
            without(&["MonitorIngest", "WorkerNotifications"]),
            found(
                InstallationHealthLevel::Fix,
                "No server takes jobs from these queues: WorkerNotifications, MonitorIngest. Subscriber notifications, reports and digests are not sent."
            )
        );
        assert_eq!(
            without(&["Workflow"]),
            found(
                InstallationHealthLevel::Warn,
                "No server takes jobs from these queues: Workflow. Their jobs wait, and none runs."
            )
        );
    }

    #[test]
    fn how_a_server_takes_the_jobs_again_is_said_for_this_install() {
        let word = |case: &str| catalogue().word(&format!("noQueueWorkersFix.{case}"));
        let workers = workers();
        let paging = ["WorkerCritical"];
        assert_eq!(
            no_workers_fix(&workers, DockerCompose, &paging),
            word("dockerCompose")
        );
        assert_eq!(
            no_workers_fix(&workers, DockerComposeQuickstart, &paging),
            word("quickstart")
        );
        assert_eq!(
            no_workers_fix(&workers, Unknown, &paging),
            catalogue().fix_of("no-queue-workers", Unknown)
        );
        assert_eq!(
            no_workers_fix(&workers, Kubernetes, &paging),
            "The worker pods work the queues here (worker.enabled), and none of them takes jobs. See why with kubectl get pods -l app=<release>-worker and kubectl logs deploy/<release>-worker."
        );
        let released = QueueWorkers {
            release: Some("oneuptime".to_string()),
            ..workers.clone()
        };
        assert_eq!(
            no_workers_fix(&released, Kubernetes, &paging),
            "The worker pods work the queues here (worker.enabled), and none of them takes jobs. See why with kubectl get pods -l app=oneuptime-worker and kubectl logs deploy/oneuptime-worker."
        );
        let here = QueueWorkers {
            worked_here: names(&["Worker", "WorkerCritical"]),
            ..workers
        };
        assert_eq!(
            no_workers_fix(&here, DockerCompose, &paging),
            "This server works these queues itself, yet none of its workers takes jobs. Restart OneUptime, and read its log for why."
        );
    }

    #[test]
    fn the_critical_workers_are_named_when_each_of_the_queues_is_theirs() {
        let word = |case: &str| catalogue().word(&format!("noQueueWorkersFix.{case}"));
        let critical = QueueWorkers {
            release: Some("oneuptime".to_string()),
            ..critical_workers()
        };
        let theirs = ["WorkerCritical", "MonitorIngest"];
        assert_eq!(
            no_workers_fix(&critical, Kubernetes, &theirs),
            "The critical worker pods work these queues here (criticalWorker.enabled), and none of them takes jobs. See why with kubectl get pods -l app=oneuptime-critical-worker and kubectl logs deploy/oneuptime-critical-worker."
        );
        assert_eq!(
            no_workers_fix(&critical, DockerCompose, &theirs),
            word("criticalWorkersOnDockerCompose")
        );
        assert_eq!(
            no_workers_fix(&critical, DockerComposeQuickstart, &theirs),
            word("criticalWorkersOnQuickstart")
        );
        assert_eq!(
            no_workers_fix(&critical, Unknown, &theirs),
            word("criticalWorkers")
        );
        assert_eq!(
            no_workers_fix(&critical, DockerCompose, &["WorkerCritical", "Worker"]),
            word("dockerCompose")
        );
        let here = QueueWorkers {
            worked_here: names(&CRITICAL_QUEUES),
            ..critical
        };
        assert_eq!(
            no_workers_fix(&here, Kubernetes, &theirs),
            word("worksHere")
        );
    }

    #[test]
    fn who_works_the_queues_is_read_from_the_settings() {
        let read = |pairs: &[(&str, &str)]| {
            HealthSettings::from_env(&EnvSource::from_pairs(pairs.iter().copied()), false)
                .queue_workers(&names(&["Worker"]))
        };
        let here = QueueWorkers {
            worked_here: names(&["Worker"]),
            ..QueueWorkers::default()
        };
        for pair in [
            ("APP_ROLE", ""),
            ("APP_ROLE", "all"),
            ("DISABLE_QUEUE_WORKERS", "false"),
            ("RECEIVES_INGRESS_TRAFFIC", "true"),
        ] {
            assert_eq!(read(&[pair]), here, "{pair:?}");
        }
        for pair in [
            ("APP_ROLE", " Worker "),
            ("DISABLE_QUEUE_WORKERS", "true"),
            ("RECEIVES_INGRESS_TRAFFIC", "false"),
        ] {
            assert_eq!(read(&[pair]).run_by, QueueJobsRunBy::Workers, "{pair:?}");
        }
        let chart = read(&[
            ("DISABLE_QUEUE_WORKERS", "true"),
            ("WORKER_QUEUES", "-critical"),
            ("HELM_RELEASE_NAME", "status"),
            (
                "TELEMETRY_WRITER_URL",
                "http://status-telemetry-writer:3002",
            ),
        ]);
        let mut critical = chart.critical_queues.clone();
        critical.sort_unstable();
        let mut expected = names(&CRITICAL_QUEUES);
        expected.sort_unstable();
        assert_eq!(critical, expected);
        assert_eq!(chart.release.as_deref(), Some("status"));
        assert!(chart.has_telemetry_writers);
    }

    #[test]
    fn every_word_of_the_queues_is_in_the_catalogue_and_filled() {
        let critical = critical_workers();
        let writers = QueueWorkers {
            has_telemetry_writers: true,
            ..workers()
        };
        for install_kind in [Unknown, DockerCompose, DockerComposeQuickstart, Kubernetes] {
            for who in [&QueueWorkers::default(), &workers(), &critical, &writers] {
                for queue in ["Telemetry", "WorkerCritical", "Worker"] {
                    let fixes = [
                        backlog_fix(findings(who, install_kind), queue),
                        no_workers_fix(who, install_kind, &[queue]),
                    ];
                    for fix in fixes {
                        assert!(
                            !fix.is_empty() && !fix.contains("{{"),
                            "{install_kind:?} {who:?} {queue}: {fix}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_parts_of_monitor_ingest_are_that_queue() {
        assert_eq!(queue_of("incoming-email"), "MonitorIngest");
        assert_eq!(queue_of("MonitorIngest"), "MonitorIngest");
        assert_eq!(queue_of("WorkerCritical"), "WorkerCritical");
        assert_eq!(queue_of(""), "");
    }

    #[test]
    fn the_release_is_the_charts_else_what_the_deployments_name_begins_with() {
        let release =
            |pairs: &[(&str, &str)]| release_name(&EnvSource::from_pairs(pairs.iter().copied()));
        let of = |name: &str| Some(name.to_string());
        assert_eq!(
            release(&[
                ("HELM_RELEASE_NAME", "status"),
                ("K8S_DEPLOYMENT_NAME", "other-app"),
            ]),
            of("status")
        );
        for (deployment, expected) in [
            ("oneuptime-app", of("oneuptime")),
            ("oneuptime-worker", of("oneuptime")),
            ("my-app-critical-worker", of("my-app")),
            ("oneuptime", None),
            ("-worker", None),
            ("", None),
        ] {
            assert_eq!(
                release(&[("K8S_DEPLOYMENT_NAME", deployment)]),
                expected,
                "{deployment}"
            );
        }
    }
}
