//! Whoever a case is news to hears of it, once, also when the database fails for a moment or the
//! server stops right then: a notice is queued in the transaction of what it tells of, what it
//! needs is read before it counts as told, and whom it told is kept, so that a further try goes on
//! with the others.

use super::*;
use ou_db_pg::testing::Outage;
use ou_domain_platform::security_case_ai_hold::{end_hold, AiHoldOutcome};
use ou_domain_platform::security_case_ai_response::{hand_to_people, HandOffRequest};
use ou_domain_platform::security_case_notifications::{
    approval_requested_job, run_job, step_regressed_job,
};
use sqlx::postgres::PgPoolOptions;
use sqlx::{raw_sql, AssertSqlSafe};

/// What the connections of a server that is stopped are called.
const STOPPED_SERVER: &str = "a server that is stopped";
pub(super) const STEP: &str = "contain:block-ip:35.205.11.131";

/// What somebody hears of.
#[derive(Debug, Clone, Copy)]
enum News {
    Opened,
    Raised,
    Assigned,
    TargetAtRisk,
    TaskAssigned,
    HandedOff,
    HoldEnded,
    StepRegressed,
    ApprovalRequested,
}

impl News {
    /// Those that are written with a case or a task of it.
    const OF_A_CASE: [Self; 7] = [
        Self::Opened,
        Self::Raised,
        Self::Assigned,
        Self::TargetAtRisk,
        Self::TaskAssigned,
        Self::HandedOff,
        Self::HoldEnded,
    ];

    /// Who hears of it, what the case's timeline says of that, and whether its channels have it.
    const fn told(self) -> (&'static [&'static str], &'static str, bool) {
        match self {
            Self::Opened => (
                &["eve"],
                "🔔 Notified 1 person of this new **High** case.",
                true,
            ),
            Self::Raised => (
                &["eve"],
                "🔔 Notified 1 person that this case is now **High**.",
                true,
            ),
            Self::Assigned => (
                &["ben", "eve", "fay"],
                "🔔 Notified 3 people that this case is assigned to them or to **SOC**.",
                true,
            ),
            Self::TargetAtRisk => (
                &["ana", "ben", "eve"],
                "🔔 Notified 3 people that this case is about to miss its **acknowledge** target.",
                true,
            ),
            Self::TaskAssigned => (
                &["ben"],
                "🔔 Notified 1 person of the task **Rotate the SSH keys**.",
                false,
            ),
            Self::HandedOff => (
                &["ana", "eve"],
                "🔔 Notified 2 people that OneUptime AI handed this case to people.",
                true,
            ),
            Self::HoldEnded => (
                &["ana", "eve"],
                "🔔 Notified 2 people of this new **High** case, which OneUptime AI held while it responded first.",
                true,
            ),
            Self::StepRegressed => (
                &["ana", "eve"],
                "🔔 Notified 2 people that a step of this case stopped holding.",
                false,
            ),
            Self::ApprovalRequested => (
                &["ben", "eve", "fay"],
                "🔔 Asked 3 people to approve step 1 (Add tasks) of playbook **Contain**.",
                false,
            ),
        }
    }
}

/// Has the table `from` answer to `to` alone.
async fn rename(pool: &PgPool, from: &str, to: &str) -> TestResult {
    let renames = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
    raw_sql(AssertSqlSafe(renames)).execute(pool).await?;
    Ok(())
}

impl World {
    /// A case that `news` is still to come of, with no notice of it waiting.
    async fn before(&self, news: News) -> TestResult<Uuid> {
        // A person's fifth email within half an hour would wait for the others.
        sqlx::query(r#"DELETE FROM "UserNotificationEmailRollupItem""#)
            .execute(&self.pool)
            .await?;
        let priority = match news {
            News::TargetAtRisk => self.critical,
            News::Raised | News::Assigned | News::TaskAssigned => self.medium,
            _ => self.high,
        };
        let case = json!({"title": "Suspicious login", "securityCasePriorityId": priority});
        let case = self.open(Some(self.ana), case).await?;
        if matches!(news, News::Raised) {
            // Nobody chose to hear of it at Medium; its channels do.
            self.send_queued().await?;
            self.channels.take();
        }
        self.queued_notices().await?;
        let comes_to = match news {
            // 2 of the 15 minutes to acknowledge it are left.
            News::TargetAtRisk => {
                r#"UPDATE "SecurityCase"
                   SET "createdAt" = "createdAt" - INTERVAL '13 minutes',
                       "acknowledgeDueAt" = "acknowledgeDueAt" - INTERVAL '13 minutes',
                       "containDueAt" = "containDueAt" - INTERVAL '13 minutes',
                       "nextTargetCheckAt" = "nextTargetCheckAt" - INTERVAL '13 minutes'
                   WHERE "_id" = $1"#
            }
            News::HoldEnded => {
                r#"UPDATE "SecurityCase"
                   SET "aiHoldOutcome" = 'Holding', "aiHoldUntil" = NOW() + INTERVAL '10 minutes'
                   WHERE "_id" = $1"#
            }
            _ => return Ok(case),
        };
        sqlx::query(comes_to).bind(case).execute(&self.pool).await?;
        Ok(case)
    }

    /// Has `news` come of `case`, or of a case opened now, through what writes it. Fails when it
    /// is not written.
    async fn write(&self, news: News, case: Uuid) -> TestResult<Uuid> {
        let now = Utc::now();
        let is_written = match news {
            News::Opened => {
                let new = json!({"title": "Ransomware note", "securityCasePriorityId": self.high});
                return self.open(Some(self.ana), new).await;
            }
            News::Raised => {
                let raised = json!({"securityCasePriorityId": self.high});
                self.change(self.ana, case, raised).await?;
                true
            }
            News::Assigned => {
                let assigned = json!({"assignedToTeamId": self.soc});
                self.change(self.ana, case, assigned).await?;
                true
            }
            News::TargetAtRisk => {
                let checked = check_due_cases(&self.pool, &self.service, now).await?;
                checked.alerts == 1
            }
            News::TaskAssigned => {
                let task = Map::from_iter([
                    ("projectId".to_string(), json!(self.project)),
                    ("securityCaseId".to_string(), json!(case)),
                    ("title".to_string(), json!("Rotate the SSH keys")),
                    ("assignedToUserId".to_string(), json!(self.ben)),
                ]);
                let tasks = find_table("SecurityCaseTask").ok_or("SecurityCaseTask")?;
                let props = self.props(self.ana).await?;
                self.service.create(tasks, task, &props, Vec::new()).await?;
                true
            }
            News::HandedOff => {
                hand_to_people(&HandOffRequest {
                    pool: &self.pool,
                    service: &self.service,
                    project_id: self.project,
                    case_id: case,
                    reason: "OutOfCredits",
                    by_user_id: None,
                    ai_name: "OneUptime AI",
                    now,
                })
                .await?
            }
            News::HoldEnded => {
                let outcome = AiHoldOutcome::NeedsApproval;
                let (pool, service) = (&self.pool, &self.service);
                end_hold(pool, service, self.project, case, outcome, None, false, now).await
            }
            News::StepRegressed => {
                self.step_stops_holding(case).await?;
                let job = step_regressed_job(self.project, case, STEP, "Block 35.205.11.131");
                let queue = PgJobQueue::new(self.pool.clone());
                queue.enqueue(&job).await?.is_some()
            }
            News::ApprovalRequested => {
                let run = self.run_waits_for_approval(case).await?;
                let job = approval_requested_job(self.project, case, run);
                let queue = PgJobQueue::new(self.pool.clone());
                queue.enqueue(&job).await?.is_some()
            }
        };
        is_written
            .then_some(case)
            .ok_or_else(|| "it was not written".into())
    }

    /// The case's block no longer holds, as its check found.
    pub(super) async fn step_stops_holding(&self, case: Uuid) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "SecurityCaseStepCheck" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "securityCaseId", "stepKey", "state", "evidence", "checkedAt", "stateSince")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, 'Regressed', $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(case)
        .bind(STEP)
        .bind(json!({
            "sentence": {
                "template": "{{address}} got through again {{time}}: the block is not holding.",
                "values": { "address": "35.205.11.131" },
                "times": { "time": "2026-12-16T10:15:00Z" },
            },
            "facts": [],
            "links": [],
            "data": {},
        }))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A playbook that Ana ran on the case waits for approval of its only step.
    async fn run_waits_for_approval(&self, case: Uuid) -> TestResult<Uuid> {
        let run = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybookRun" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "securityCaseId", "playbookName", "trigger", "triggeredByUserId",
                   "status", "steps", "stepResults", "currentStepIndex")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, 'Contain', 'Manual', $4,
                   'Waiting for Approval', $5, $6, 0)"#,
        )
        .bind(run)
        .bind(self.project)
        .bind(case)
        .bind(self.ana)
        .bind(json!([{
            "id": "contain",
            "action": "Add Case Tasks",
            "config": { "tasks": ["Isolate db-1"] },
            "requiresApproval": true,
        }]))
        .bind(json!([{
            "stepId": "contain",
            "action": "Add Case Tasks",
            "status": "Waiting for Approval",
        }]))
        .execute(&self.pool)
        .await?;
        Ok(run)
    }

    /// All that is written of the cases, their tasks and their timelines.
    async fn written(&self) -> TestResult<Value> {
        let written = r#"SELECT jsonb_build_array(
            (SELECT jsonb_agg(to_jsonb(c) ORDER BY c."_id") FROM "SecurityCase" c),
            (SELECT jsonb_agg(to_jsonb(t) ORDER BY t."_id") FROM "SecurityCaseTask" t),
            (SELECT jsonb_agg(to_jsonb(f) ORDER BY f."_id") FROM "SecurityCaseFeed" f))"#;
        Ok(sqlx::query_scalar(written).fetch_one(&self.pool).await?)
    }

    /// Has the worker try the notice that waits once: whether all of it was done.
    pub(super) async fn try_once(&self) -> TestResult<bool> {
        let ended = self.worker.run_next(SECURITY_CASE_NOTIFICATION_JOB).await?;
        notices_on_their_way::finish().await;
        Ok(ended.ok_or("no notice waits")?.is_ok())
    }

    /// The lines of the case's timeline that say who was told.
    async fn lines(&self, case: Uuid) -> TestResult<Vec<String>> {
        let lines = self.feed_of(case, "Notification").await?;
        Ok(lines.into_iter().map(|(line, ..)| line).collect())
    }

    /// The notice of `news` that waits is sent: everybody it is for has heard of it by now, once,
    /// as the case's timeline says, and its channels have it once.
    async fn is_heard_of(&self, news: News, case: Uuid) -> TestResult {
        let (people, line, is_posted) = news.told();
        assert_eq!(self.send_queued().await?, 1, "{news:?}");
        assert_eq!(recipients(&self.mailbox.take()), to(people), "{news:?}");
        assert_eq!(self.lines(case).await?, [line], "{news:?}");
        let posted = self.channels.take().len();
        assert_eq!(posted, usize::from(is_posted), "{news:?}");
        Ok(())
    }

    /// Has a server of its own send the notice that waits, and stops it once it has told one
    /// person. The notice waits on, as it does once the queue has it back.
    async fn stop_a_server_after_the_first(&self) -> TestResult {
        raw_sql(
            r#"CREATE FUNCTION "holds_the_next"() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                 IF EXISTS (SELECT 1 FROM "OwnerNotificationDelivery") THEN
                   PERFORM pg_sleep(600);
                 END IF;
                 RETURN NEW;
               END $$;
               CREATE TRIGGER "holds_the_next" BEFORE INSERT ON "OwnerNotificationDelivery"
                 FOR EACH ROW EXECUTE FUNCTION "holds_the_next"();"#,
        )
        .execute(&self.pool)
        .await?;
        let payload: Value = sqlx::query_scalar(
            r#"SELECT "payload" FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1"#,
        )
        .bind(SECURITY_CASE_NOTIFICATION_JOB)
        .fetch_one(&self.pool)
        .await?;
        let options = self.pool.connect_options().as_ref().clone();
        let options = options.application_name(STOPPED_SERVER);
        let (mailbox, channels) = (Arc::clone(&self.mailbox), Arc::clone(&self.channels));
        let stopped = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_stack_size(8 * 1024 * 1024)
            .enable_all()
            .build()?;
        let telling = stopped.spawn(async move {
            let pool = PgPoolOptions::new().max_connections(4);
            let pool = pool.connect_with(options).await?;
            let (_, deps) = server(&pool, &mailbox, &channels)?;
            run_job(&deps, &payload).await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        });

        let has_told_one = r#"SELECT EXISTS (
                SELECT 1 FROM "OwnerNotificationDelivery" WHERE "status" = 'Sent'
            ) AND EXISTS (
                SELECT 1 FROM "pg_stat_activity"
                WHERE "datname" = current_database() AND "application_name" = $1
                  AND "wait_event" = 'PgSleep'
            )"#;
        while !telling.is_finished()
            && !sqlx::query_scalar::<_, bool>(has_told_one)
                .bind(STOPPED_SERVER)
                .fetch_one(&self.pool)
                .await?
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Nothing the server had begun goes on.
        stopped.shutdown_background();
        let ended = telling.await;
        assert!(
            ended.is_err(),
            "it was done before it was stopped: {ended:?}"
        );
        notices_on_their_way::finish().await;
        // Nor does what it had asked PostgreSQL for.
        let still_connected = r#"SELECT COUNT(pg_terminate_backend("pid")) FROM "pg_stat_activity"
            WHERE "datname" = current_database() AND "application_name" = $1"#;
        while sqlx::query_scalar::<_, i64>(still_connected)
            .bind(STOPPED_SERVER)
            .fetch_one(&self.pool)
            .await?
            > 0
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        raw_sql(
            r#"DROP TRIGGER "holds_the_next" ON "OwnerNotificationDelivery";
               DROP FUNCTION "holds_the_next"();"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Has the database fail when it is asked for the rows of `table` whose `column` is `id`,
    /// until [`Self::says_all_again`].
    pub(super) async fn says_nothing_of(&self, table: &str, column: &str, id: Uuid) -> TestResult {
        rename(&self.pool, table, "Kept").await?;
        let hides = format!(
            r#"CREATE FUNCTION "is_said_of"(asked uuid) RETURNS boolean LANGUAGE plpgsql AS $$
               BEGIN
                 IF asked = '{id}' THEN
                   RAISE EXCEPTION 'the connection was lost';
                 END IF;
                 RETURN TRUE;
               END $$;
               CREATE VIEW "{table}" AS
                 SELECT * FROM "Kept" WHERE "is_said_of"("{column}");"#
        );
        raw_sql(AssertSqlSafe(hides)).execute(&self.pool).await?;
        Ok(())
    }

    pub(super) async fn says_all_again(&self, table: &str) -> TestResult {
        let shows = format!(r#"DROP VIEW "{table}"; DROP FUNCTION "is_said_of"(uuid);"#);
        raw_sql(AssertSqlSafe(shows)).execute(&self.pool).await?;
        rename(&self.pool, "Kept", table).await
    }
}

/// While the database does not say what a notice needs - how the project's cases are set up, and
/// then who may read them - nobody is told, and it does not count as told: the next try asks
/// again.
#[tokio::test]
async fn a_notice_whose_reads_fail_is_sent_by_the_next_try() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    for news in News::OF_A_CASE
        .into_iter()
        .chain([News::StepRegressed, News::ApprovalRequested])
    {
        let case = w.before(news).await?;
        let case = w.write(news, case).await?;
        for table in ["SecurityCaseStatus", "TeamPermission"] {
            rename(&pool, table, "Away").await?;
            let is_done = w.try_once().await?;
            rename(&pool, "Away", table).await?;
            assert!(!is_done, "{news:?} without {table}");
            assert!(w.mailbox.take().is_empty(), "{news:?} without {table}");
            assert!(w.lines(case).await?.is_empty(), "{news:?} without {table}");
        }
        w.is_heard_of(news, case).await?;
    }
    Ok(())
}

/// While the queue cannot take the notice, nothing is written that is news to somebody: whoever
/// writes it is told so or does it again, and then it is heard of.
#[tokio::test]
async fn nothing_is_written_of_a_case_that_nobody_would_hear_of() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    for news in News::OF_A_CASE {
        let case = w.before(news).await?;
        let before = w.written().await?;
        let outage = Outage::of_writes(&pool, &["ou_jobs"]).await?;
        let written = w.write(news, case).await;
        outage.end(&pool).await?;
        assert!(written.is_err(), "{news:?}");
        assert_eq!(w.written().await?, before, "{news:?}");

        let case = w.write(news, case).await?;
        w.is_heard_of(news, case).await?;
    }
    Ok(())
}

/// The server is stopped when it has told the first of three people: the next one tells the other
/// two.
#[tokio::test]
async fn a_server_stopped_between_two_people_leaves_nobody_out() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let case = w.before(News::Assigned).await?;
    w.write(News::Assigned, case).await?;
    w.stop_a_server_after_the_first().await?;
    assert_eq!(w.mailbox.0.lock().len(), 1);
    assert!(w.lines(case).await?.is_empty());
    w.is_heard_of(News::Assigned, case).await
}

/// The database says of three people that they may read the case, and nothing of the fourth: the
/// three hear of it at once, and the fourth is asked about again.
#[tokio::test]
async fn a_person_the_database_says_nothing_of_is_asked_about_again() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let case = w.before(News::Assigned).await?;
    let assigned = Map::from_iter([
        ("assignedToTeamId".to_string(), json!(w.soc)),
        ("assignedToUserId".to_string(), json!(w.ana)),
    ]);
    let cases = find_table("SecurityCase").ok_or("SecurityCase")?;
    w.service
        .update_one_by_id(cases, case, assigned, None, &InteractionProps::root())
        .await?;

    w.says_nothing_of("TeamMember", "userId", w.ana).await?;
    let is_done = w.try_once().await?;
    w.says_all_again("TeamMember").await?;
    assert!(!is_done);
    assert_eq!(recipients(&w.mailbox.take()), to(&["ben", "eve", "fay"]));

    assert!(w.try_once().await?);
    assert_eq!(recipients(&w.mailbox.take()), to(&["ana"]));
    assert_eq!(
        w.lines(case).await?,
        [
            "🔔 Notified 3 people that this case is assigned to them or to **SOC**.",
            "🔔 Notified 1 person that this case is assigned to them or to **SOC**.",
        ]
    );
    assert_eq!(w.channels.take().len(), 1);
    Ok(())
}
