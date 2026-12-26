//! What a detection, a case and a triage have yet to start, kept with each of them.
//!
//! The decisions of automatic response, the playbooks and OneUptime AI's triage start in jobs
//! that are written in the transaction that writes the detection and the case it opens; what
//! follows from a triage starts in one that is written with the triage. So nothing is lost when
//! the server stops right then, and the first of many cases has its playbooks before the last one
//! is written. A job that could not read or write something is tried again for about forty
//! minutes. It does what was not done yet, and nothing twice. What it could not start by its last
//! try is said on the case's timeline, with how a person starts it.

use crate::security_automatic_response::decide::{ActivePolicies, RecordedDetection};
use crate::security_case_ai_hold::EVENT_AI_RESPONSE;
use crate::security_case_ai_response::{start_after_triage, StartLookRequest};
use crate::security_case_ai_runs::ai_name;
use crate::security_case_ai_triage::EVENT_AI_TRIAGE;
use crate::security_case_triage::triage_new_case;
use crate::security_data_hooks::common::{id_of, worker_job};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use crate::security_detection::{job_data, job_uuid};
use crate::security_playbook_launches::{
    launch_playbooks, Launched, PlaybookLaunch, SourceAndRule, TRIAGED_AS_LIKELY_MALICIOUS,
    TRIGGER_CASE_OPENED, TRIGGER_DETECTION_ADDED,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_ai::ProjectLlm;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{DbError, PgRow};
use ou_jobs::{EnqueueJob, JobError, PgJobQueue};
use ou_markdown::FeedMarkdown;
use ou_model_hooks::feed::YELLOW_500;
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::queues::QueueName;
use ou_workers::ExecutorDeps;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Starts the playbooks that wait for a case that opened, or for a detection that joined one.
const START_PLAYBOOKS_JOB: &str = "SecurityCases:StartPlaybooks";
/// Has OneUptime AI triage a case that a detection opened.
const TRIAGE_NEW_CASE_JOB: &str = "SecurityCases:TriageNewCase";
/// Starts what follows from a triage: the playbooks that wait for its read, and OneUptime AI's
/// work on the case.
const FOLLOW_TRIAGE_JOB: &str = "SecurityCases:FollowTriage";

/// How often each is tried. Its queue waits twice as long after each try, so the tries take about
/// forty minutes: as long as a database needs to come back.
const TRIES: i32 = 10;

/// How long the playbooks of a new case wait for its hooks, which say whether OneUptime AI holds
/// its alerts ([`let_go`]). They start by themselves after that.
const HELD_FOR: Duration = Duration::from_secs(30);

/// `SecurityCaseFeedEventType.PlaybookRun`.
const EVENT_PLAYBOOK_RUN: &str = "PlaybookRun";

/// The most sources and rules of a case's detections its playbooks are matched against.
const MAX_PLAYBOOK_MATCH_DETECTIONS: i64 = 100;

const fn one_off(name: &'static str) -> JobSpec {
    JobSpec {
        name,
        domain: JobDomain::SecurityCases,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 300_000,
        allow_overlap: false,
        is_enterprise: false,
    }
}

static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 3] = [
    one_off(START_PLAYBOOKS_JOB),
    one_off(TRIAGE_NEW_CASE_JOB),
    one_off(FOLLOW_TRIAGE_JOB),
];

/// Registers the jobs on `registry`. `project_llm` says whether the project's AI may work now.
pub(crate) fn register(
    registry: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    project_llm: Option<Arc<dyn ProjectLlm>>,
) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(FollowUps {
        deps: deps.clone(),
        project_llm,
    });
    for spec in &JOBS_NODE_DID_NOT_HAVE {
        registry.register_job(spec.name, Arc::clone(&executor));
    }
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
}

/// The job `name` with `data`, due at once and tried [`TRIES`] times.
pub(crate) fn follow_up(name: &str, data: Value) -> EnqueueJob {
    let mut job = worker_job(name, data, Duration::ZERO, None);
    job.max_attempts = TRIES;
    job
}

/// Queues `jobs` in the transaction that `conn` is in.
pub(crate) async fn queue_on(
    conn: &mut PgConnection,
    jobs: &[EnqueueJob],
) -> Result<(), sqlx::Error> {
    for job in jobs {
        let queued = PgJobQueue::enqueue_on(conn, job).await;
        queued.map_err(|error| match error {
            JobError::Sqlx(error) => error,
            other => sqlx::Error::Protocol(other.to_string()),
        })?;
    }
    Ok(())
}

/// What [`START_PLAYBOOKS_JOB`] starts playbooks for.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlaybooksToStart {
    project_id: Uuid,
    security_case_id: Uuid,
    trigger: String,
    /// The detection that joined the case, else the case.
    about: Uuid,
    /// The source and the rule of the detection behind it; none for a case opened by hand.
    detection: Option<SourceAndRule>,
    /// Only the playbooks that stay inside OneUptime, for the setup test's case.
    only_inside: bool,
}

impl PlaybooksToStart {
    fn job(&self) -> EnqueueJob {
        let mut job = follow_up(START_PLAYBOOKS_JOB, json!(self));
        if self.trigger == TRIGGER_CASE_OPENED {
            job.delay = HELD_FOR;
            job.idempotency_key = Some(held_as(self.security_case_id));
        }
        job
    }
}

/// What the job of a new case's playbooks is called while it waits.
fn held_as(case_id: Uuid) -> String {
    format!("security-case-opened-{case_id}")
}

/// Starts the playbooks of a new case, whose hooks have done their part.
pub(crate) async fn let_go(pool: &PgPool, case_id: Uuid) {
    let playbooks = JobWithRecord {
        queue: QueueName::Worker.as_str(),
        idempotency_key: held_as(case_id),
        payload: Value::Null,
        held_for: Duration::ZERO,
    };
    if let Err(error) = playbooks.let_go(pool).await {
        tracing::warn!(%case_id, %error, "The playbooks of a new case start by themselves in a moment");
    }
}

/// The triage that [`FOLLOW_TRIAGE_JOB`] follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TriageToFollow {
    /// The case's project.
    pub(crate) project_id: Uuid,
    /// The case.
    pub(crate) security_case_id: Uuid,
    /// When the case was triaged, as it keeps it: a triage since then has a job of its own.
    pub(crate) triaged_at: DateTime<Utc>,
    /// The triage read the case as Likely Malicious.
    pub(crate) is_likely_malicious: bool,
    /// The case's data held text written to steer an AI.
    pub(crate) is_steering_text_found: bool,
    /// The case is the setup test's, whose playbooks may not reach outside OneUptime.
    pub(crate) is_setup_test: bool,
}

impl TriageToFollow {
    /// The job that starts what follows from it.
    pub(crate) fn job(&self) -> EnqueueJob {
        follow_up(FOLLOW_TRIAGE_JOB, json!(self))
    }
}

/// How a detection was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordedAs {
    /// It opened its case.
    NewCase,
    /// It joined an open one.
    OnOpenCase,
    /// It is on its case already, and was seen again.
    Repeat,
}

/// What a project has set up to follow from its detections, read before they are recorded.
#[derive(Debug, Default)]
pub(crate) struct WhatFollows {
    policies: ActivePolicies,
    /// The triggers of its enabled playbooks.
    playbook_triggers: Vec<String>,
    triages_new_cases: bool,
}

impl WhatFollows {
    /// # Errors
    ///
    /// When it could not be read: a detection recorded without it would start nothing.
    pub(crate) async fn read(deps: &ExecutorDeps, project_id: Uuid) -> Result<Self, String> {
        let policies = ActivePolicies::read(deps, project_id).await?;
        let set_up: Option<(bool, Vec<String>)> = sqlx::query_as(
            r#"SELECT COALESCE(p."enableAi", TRUE)
                          AND COALESCE(p."enableAutomaticSecurityCaseTriage", FALSE),
                      ARRAY(SELECT DISTINCT b."trigger"::text FROM "SecurityPlaybook" b
                            WHERE b."projectId" = p."_id" AND b."deletedAt" IS NULL
                              AND b."isEnabled" = TRUE AND b."trigger" IS NOT NULL)
               FROM "Project" p WHERE p."_id" = $1 AND p."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(|error| format!("The project's playbooks could not be read: {error}"))?;
        let (triages_new_cases, playbook_triggers) = set_up.unwrap_or_default();
        Ok(Self {
            policies,
            playbook_triggers,
            triages_new_cases,
        })
    }

    /// The jobs a detection starts, recorded on its case just now. A policy acts as the detection
    /// is made, so the decisions come before the playbooks.
    pub(crate) fn jobs(
        &self,
        project_id: Uuid,
        detection: &RecordedDetection,
        recorded: RecordedAs,
    ) -> Vec<EnqueueJob> {
        let case_id = detection.security_case_id;
        let mut jobs = self
            .policies
            .decisions_about(project_id, detection, Utc::now());
        let happened = match recorded {
            RecordedAs::NewCase => Some((TRIGGER_CASE_OPENED, case_id)),
            RecordedAs::OnOpenCase => {
                Some((TRIGGER_DETECTION_ADDED, detection.security_detection_id))
            }
            RecordedAs::Repeat => None,
        };
        if let Some((trigger, about)) = happened {
            if self.playbook_triggers.iter().any(|waits| waits == trigger) {
                let playbooks = PlaybooksToStart {
                    project_id,
                    security_case_id: case_id,
                    trigger: trigger.to_string(),
                    about,
                    detection: Some((detection.source.clone(), detection.detection_rule_id)),
                    only_inside: detection.is_setup_test,
                };
                jobs.push(playbooks.job());
            }
        }
        let is_triaged = recorded == RecordedAs::NewCase && !detection.is_setup_test;
        if is_triaged && self.triages_new_cases {
            jobs.push(follow_up(
                TRIAGE_NEW_CASE_JOB,
                json!({ "projectId": project_id, "securityCaseId": case_id }),
            ));
        }
        jobs
    }
}

/// A case that a person opens: the playbooks that wait for a case start in a job written with it.
#[derive(Debug)]
pub(crate) struct CaseOpenedByHand;

#[async_trait]
impl WritesWithRecord for CaseOpenedByHand {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "projectId"]
    }

    async fn write(
        &self,
        conn: &mut PgConnection,
        _before: &PgRow,
        case: &PgRow,
    ) -> Result<(), DbError> {
        let id = |column: &str| {
            id_of(case, column)
                .and_then(|id| Uuid::parse_str(&id).ok())
                .ok_or_else(|| DbError::Database(format!("The new case has no {column}.")))
        };
        let (project_id, case_id) = (id("projectId")?, id("_id")?);
        let failed = |error: sqlx::Error| DbError::Database(error.to_string());
        let is_waited_for: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "SecurityPlaybook"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE
                     AND "trigger" = $2
               )"#,
        )
        .bind(project_id)
        .bind(TRIGGER_CASE_OPENED)
        .fetch_one(&mut *conn)
        .await
        .map_err(failed)?;
        if !is_waited_for {
            return Ok(());
        }
        let playbooks = PlaybooksToStart {
            project_id,
            security_case_id: case_id,
            trigger: TRIGGER_CASE_OPENED.to_string(),
            about: case_id,
            detection: None,
            only_inside: false,
        };
        queue_on(conn, &[playbooks.job()]).await.map_err(failed)
    }
}

/// What a try came to.
#[derive(Debug, Default)]
struct Tried {
    /// How much it started.
    started: u64,
    /// What kept it from the rest, which another try may do.
    left: Vec<String>,
    /// What the case's timeline says of the rest once no try follows, each an event type's.
    lines: Vec<(&'static str, String)>,
}

impl Tried {
    fn left(why: String, event_type: &'static str, line: String) -> Self {
        Self {
            started: 0,
            left: vec![why],
            lines: vec![(event_type, line)],
        }
    }

    fn of_playbooks(launched: Launched, trigger: &str) -> Self {
        let refused = (launched.refused.iter())
            .map(|(playbook, why)| playbook_not_started(playbook, trigger, Some(why)));
        let failed = (launched.failed.iter())
            .map(|(playbook, _)| playbook_not_started(playbook, trigger, None));
        Self {
            started: launched.started,
            lines: (refused.chain(failed))
                .map(|line| (EVENT_PLAYBOOK_RUN, line))
                .collect(),
            left: (launched.failed.iter())
                .map(|(playbook, why)| format!("{playbook}: {why}"))
                .collect(),
        }
    }

    fn and(mut self, other: Self) -> Self {
        self.started += other.started;
        self.left.extend(other.left);
        self.lines.extend(other.lines);
        self
    }
}

/// Runs the jobs of this module.
#[derive(Debug)]
struct FollowUps {
    deps: ExecutorDeps,
    project_llm: Option<Arc<dyn ProjectLlm>>,
}

#[async_trait]
impl DomainJobExecutor for FollowUps {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let ids = job_uuid(ctx, "projectId").zip(job_uuid(ctx, "securityCaseId"));
        let (project_id, case_id) =
            ids.ok_or_else(|| HandlerError::Failed("The job names no case.".to_string()))?;
        let tried = match spec.name {
            START_PLAYBOOKS_JOB => self.start_playbooks(&read(ctx)?).await,
            TRIAGE_NEW_CASE_JOB => self.triage(project_id, case_id).await,
            FOLLOW_TRIAGE_JOB => self.follow_triage(&read(ctx)?).await,
            other => {
                return Err(HandlerError::Failed(format!(
                    "The follow-ups of a case do not run {other}"
                )))
            }
        };
        if tried.left.is_empty() || ctx.is_last_attempt() {
            for (event_type, line) in &tried.lines {
                self.say(project_id, case_id, event_type, line).await;
            }
        }
        if !tried.left.is_empty() {
            let left = tried.left.join(" ");
            return Err(HandlerError::Failed(format!("Case {case_id}: {left}")));
        }
        Ok(JobExecutionResult {
            records_processed: tried.started,
            summary: format!("Case {case_id}: started {}", tried.started),
        })
    }
}

fn read<T: DeserializeOwned>(ctx: &WorkerJobContext) -> Result<T, HandlerError> {
    T::deserialize(job_data(ctx)).map_err(|error| HandlerError::Failed(error.to_string()))
}

impl FollowUps {
    async fn say(&self, project_id: Uuid, case_id: Uuid, event_type: &str, line: &str) {
        create_security_case_feed_item(
            &self.deps.service,
            &SecurityCaseFeedItem {
                project_id: &project_id.to_string(),
                security_case_id: &case_id.to_string(),
                feed_info_in_markdown: line,
                event_type,
                more_information_in_markdown: None,
                display_color: Some(YELLOW_500),
                user_id: None,
                posted_at: None,
            },
        )
        .await;
    }

    async fn launch(&self, launch: &PlaybookLaunch<'_>) -> Tried {
        match launch_playbooks(&self.deps.service, &self.deps.pool, launch).await {
            Ok(launched) => Tried::of_playbooks(launched, launch.trigger),
            Err(error) => {
                let line = playbooks_not_started(launch.trigger);
                Tried::left(error, EVENT_PLAYBOOK_RUN, line)
            }
        }
    }

    async fn start_playbooks(&self, what: &PlaybooksToStart) -> Tried {
        self.launch(&PlaybookLaunch {
            project_id: what.project_id,
            case_id: what.security_case_id,
            trigger: &what.trigger,
            about: what.about,
            detections: what.detection.as_slice(),
            only_playbooks_that_stay_inside: what.only_inside,
        })
        .await
    }

    async fn triage(&self, project_id: Uuid, case_id: Uuid) -> Tried {
        let project_llm = self.project_llm.as_deref();
        match triage_new_case(&self.deps.pool, project_llm, project_id, case_id).await {
            Ok(run) => Tried {
                started: u64::from(run.is_some()),
                ..Tried::default()
            },
            Err(error) => {
                let line = not_triaged(&ai_name(&self.deps).await);
                Tried::left(error, EVENT_AI_TRIAGE, line)
            }
        }
    }

    /// The playbooks that wait for a read of Likely Malicious (`startMaliciousPlaybooks`), then
    /// what [`start_after_triage`] does. Neither waits for the other.
    async fn follow_triage(&self, triage: &TriageToFollow) -> Tried {
        match is_latest_triage(&self.deps.pool, triage).await {
            Ok(true) => {}
            Ok(false) => return Tried::default(),
            Err(error) => {
                let error = format!("The case could not be read: {error}");
                return self.not_taken_up(triage, error).await;
            }
        }
        let playbooks = if triage.is_likely_malicious && !triage.is_steering_text_found {
            self.start_malicious_playbooks(triage).await
        } else {
            Tried::default()
        };
        playbooks.and(self.work(triage).await)
    }

    async fn start_malicious_playbooks(&self, triage: &TriageToFollow) -> Tried {
        let detections = sqlx::query_as::<_, SourceAndRule>(
            r#"SELECT DISTINCT "source", "detectionRuleId"
                 FROM "SecurityDetection"
                WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
                  AND "source" <> ''
                LIMIT $3"#,
        )
        .bind(triage.project_id)
        .bind(triage.security_case_id)
        .bind(MAX_PLAYBOOK_MATCH_DETECTIONS)
        .fetch_all(&self.deps.pool)
        .await;
        let detections = match detections {
            Ok(detections) => detections,
            Err(error) => {
                let line = playbooks_not_started(TRIAGED_AS_LIKELY_MALICIOUS);
                let error = format!("The case's detections could not be read: {error}");
                return Tried::left(error, EVENT_PLAYBOOK_RUN, line);
            }
        };
        self.launch(&PlaybookLaunch {
            project_id: triage.project_id,
            case_id: triage.security_case_id,
            trigger: TRIAGED_AS_LIKELY_MALICIOUS,
            about: triage.security_case_id,
            detections: &detections,
            only_playbooks_that_stay_inside: triage.is_setup_test,
        })
        .await
    }

    async fn work(&self, triage: &TriageToFollow) -> Tried {
        let deps = &self.deps;
        let ai = ai_name(deps).await;
        let request = StartLookRequest {
            pool: &deps.pool,
            service: &deps.service,
            env: &deps.env,
            project_llm: self.project_llm.as_deref(),
            project_id: triage.project_id,
            case_id: triage.security_case_id,
            ai_name: &ai,
            now: Utc::now(),
        };
        match start_after_triage(&request, triage).await {
            Ok(()) => Tried::default(),
            Err(error) => self.not_taken_up(triage, error).await,
        }
    }

    /// OneUptime AI could not go on after its triage. The case says so where it was to: any other
    /// case is a person's already, as its triage says.
    async fn not_taken_up(&self, triage: &TriageToFollow, error: String) -> Tried {
        let mut tried = Tried::default();
        tried.left.push(error);
        if triage.is_likely_malicious || triage.is_steering_text_found {
            let line = not_taken_up(&ai_name(&self.deps).await, triage.is_steering_text_found);
            tried.lines.push((EVENT_AI_RESPONSE, line));
        }
        tried
    }
}

async fn is_latest_triage(pool: &PgPool, triage: &TriageToFollow) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL AND "aiTriagedAt" = $3
           )"#,
    )
    .bind(triage.security_case_id)
    .bind(triage.project_id)
    .bind(triage.triaged_at)
    .fetch_one(pool)
    .await
}

fn when_of(trigger: &str) -> &'static str {
    match trigger {
        TRIGGER_CASE_OPENED => "when the case opened",
        TRIGGER_DETECTION_ADDED => "for a new detection",
        _ => "when AI triage read the case as Likely Malicious",
    }
}

fn playbook_not_started(playbook: &str, trigger: &str, why: Option<&str>) -> String {
    let line = FeedMarkdown::builder()
        .lit("⚠️ Could not start playbook **")
        .text(playbook)
        .lit("** ")
        .lit(when_of(trigger))
        .lit(". ");
    let line = match why {
        Some(why) => line.text(why),
        None => line.lit("Start it with **Run Playbook**."),
    };
    line.build().into_string()
}

fn playbooks_not_started(trigger: &str) -> String {
    FeedMarkdown::builder()
        .lit("⚠️ Could not start the **")
        .text(trigger)
        .lit("** playbooks of this case. See which of them it needs, and start each with **Run Playbook**.")
        .build()
        .into_string()
}

fn not_triaged(ai: &str) -> String {
    FeedMarkdown::builder()
        .lit("⚠️ **")
        .text(ai)
        .lit("** could not triage this case when it opened. Start it with **Triage with AI**.")
        .build()
        .into_string()
}

fn not_taken_up(ai: &str, is_steering_text_found: bool) -> String {
    let what_to_do = if is_steering_text_found {
        "Some of its data reads like instructions to an AI, so a person has to look at it."
    } else {
        "Look at it yourself, or start it with **Respond with AI**."
    };
    FeedMarkdown::builder()
        .lit("⚠️ **")
        .text(ai)
        .lit("** could not take up this case after its triage. ")
        .lit(what_to_do)
        .build()
        .into_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detection() -> RecordedDetection {
        RecordedDetection {
            security_case_id: Uuid::new_v4(),
            security_detection_id: Uuid::new_v4(),
            source: "Detection Rule".to_string(),
            detection_rule_id: Some(Uuid::new_v4()),
            ..RecordedDetection::default()
        }
    }

    fn names(jobs: &[EnqueueJob]) -> Vec<&str> {
        jobs.iter()
            .filter_map(|job| job.payload["jobName"].as_str())
            .collect()
    }

    #[test]
    fn a_detection_starts_what_the_project_has_set_up_for_it() {
        let project = Uuid::new_v4();
        let detection = detection();
        let set_up = |triggers: &[&str]| WhatFollows {
            playbook_triggers: triggers.iter().map(ToString::to_string).collect(),
            triages_new_cases: true,
            ..WhatFollows::default()
        };
        let both = set_up(&[TRIGGER_CASE_OPENED, TRIGGER_DETECTION_ADDED, "Manual"]);
        let opened = both.jobs(project, &detection, RecordedAs::NewCase);
        assert_eq!(names(&opened), [START_PLAYBOOKS_JOB, TRIAGE_NEW_CASE_JOB]);
        assert!(opened.iter().all(|job| job.max_attempts == TRIES));
        // Whether OneUptime AI holds the case's alerts is said before its playbooks page anyone.
        assert_eq!(opened[0].delay, HELD_FOR);
        assert_eq!(opened[1].delay, Duration::ZERO);
        assert_eq!(
            opened[0].payload["data"]["about"],
            json!(detection.security_case_id)
        );
        let joined = both.jobs(project, &detection, RecordedAs::OnOpenCase);
        assert_eq!(names(&joined), [START_PLAYBOOKS_JOB]);
        assert_eq!(joined[0].delay, Duration::ZERO);
        assert_eq!(
            joined[0].payload["data"]["about"],
            json!(detection.security_detection_id)
        );
        assert!(both
            .jobs(project, &detection, RecordedAs::Repeat)
            .is_empty());
        let nothing_waits = set_up(&["Manual"]).jobs(project, &detection, RecordedAs::OnOpenCase);
        assert!(nothing_waits.is_empty());

        // The setup test's case is not triaged by itself.
        let test = RecordedDetection {
            is_setup_test: true,
            ..detection
        };
        let opened = both.jobs(project, &test, RecordedAs::NewCase);
        assert_eq!(names(&opened), [START_PLAYBOOKS_JOB]);
        assert_eq!(opened[0].payload["data"]["onlyInside"], true);
    }

    #[test]
    fn a_case_says_what_could_not_start_and_how_a_person_starts_it() {
        assert_eq!(
            playbook_not_started("Page *us*", TRIGGER_CASE_OPENED, None),
            "⚠️ Could not start playbook **Page \\*us\\*** when the case opened. Start it with **Run Playbook**."
        );
        assert_eq!(
            playbook_not_started(
                "Contain",
                TRIGGER_DETECTION_ADDED,
                Some("This playbook has no steps yet.")
            ),
            "⚠️ Could not start playbook **Contain** for a new detection. This playbook has no steps yet."
        );
        assert_eq!(
            playbooks_not_started(TRIAGED_AS_LIKELY_MALICIOUS),
            "⚠️ Could not start the **Triaged as Likely Malicious** playbooks of this case. See which of them it needs, and start each with **Run Playbook**."
        );
        assert_eq!(
            not_triaged("OneUptime AI"),
            "⚠️ **OneUptime AI** could not triage this case when it opened. Start it with **Triage with AI**."
        );
        assert!(not_taken_up("OneUptime AI", false).ends_with("start it with **Respond with AI**."));
        assert!(!not_taken_up("OneUptime AI", true).contains("Respond with AI"));
    }
}
