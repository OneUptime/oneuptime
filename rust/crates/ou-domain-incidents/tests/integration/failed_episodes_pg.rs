//! A grouping rule that pages for its episode instead of each alert, when PostgreSQL fails right
//! after the episode is written or while it is opened again (#17512): somebody is paged, and once.
//! Where a rule opens no episode at all, the feed of its record says so (#18217).

use super::cut_creates_pg::service_on;
use super::failed_starts_pg::{looking_away_first, run_sql};
use super::on_call_world::{
    policies_json, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, PROJECT,
};
use super::quiet_alerts_pg::on_a_deep_stack;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_domain_incidents::record_on_call::FollowUpPaging;
use ou_model_hooks::feed::RED_500;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_workers::execution::{
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, NoopBootMigrationHooks,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{
    register_queue_consumers, ExecutorDeps, JobProcessOutcome, PgQueueBackend, WorkerConfig,
    WorkerRuntime,
};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// What the create of a new episode reads and writes once the episode is written: the episode
/// itself, and what its later steps need.
const OF_A_NEW_EPISODE: [&str; 6] = [
    "",
    "StateTimeline",
    "OwnerRule",
    "OnCallRule",
    "Feed",
    "Member",
];

/// A project whose rule puts the records of a kind that have the same title into one episode.
/// The episode's policy pages Bob, and each record's own pages Ada; of alerts only the episode
/// pages. Cat owns the episodes.
struct Storm {
    w: OnCallWorld,
    records: Kind,
    episodes: Kind,
    /// The server the records are created on, whose connections a test makes fail.
    server: Arc<PgService>,
    /// Another server, which takes the jobs.
    worker: WorkerRuntime,
    policy: Uuid,
}

impl Storm {
    async fn new(records: Kind) -> TestResult<Option<Self>> {
        let Some(w) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        let policy = w.policy("Checkout team", &[(&[ADA], 30)]).await?;
        let of_episode = w.policy("Storm team", &[(&[BOB], 30)]).await?;
        let (episodes, table) = match records {
            Kind::Alert => (Kind::AlertEpisode, "Alert"),
            _ => (Kind::IncidentEpisode, "Incident"),
        };
        let only_the_episode_pages = match records {
            Kind::Alert => (r#", "suppressAlertNotifications""#, ", TRUE"),
            _ => ("", ""),
        };
        let rule = Uuid::new_v4();
        run_sql(
            &w,
            &format!(
                r#"INSERT INTO "{table}GroupingRule" ("_id", "version", "projectId", "name",
                       "priority", "isEnabled", "enableTimeWindow", "timeWindowMinutes",
                       "groupBy{table}Title", "enableReopenWindow", "reopenWindowMinutes"{})
                   VALUES ('{rule}', 1, '{PROJECT}', 'Checkout storm', 1, TRUE, TRUE, 30, TRUE,
                       TRUE, 30{});
                   INSERT INTO "{table}GroupingRuleOnCallDutyPolicy" VALUES ('{rule}', '{of_episode}');
                   INSERT INTO "{table}GroupingRuleEpisodeOwnerUser" VALUES ('{rule}', '{CAT}');
                   CREATE SCHEMA away;
                   CREATE FUNCTION away.hide() RETURNS trigger LANGUAGE plpgsql AS
                   $$ BEGIN EXECUTE format('CREATE TABLE away.%I ()', TG_ARGV[0]); RETURN NULL; END $$;
                   CREATE FUNCTION away.refuse() RETURNS trigger LANGUAGE plpgsql AS
                   $$ BEGIN RAISE EXCEPTION 'the connection was lost'; END $$"#,
                only_the_episode_pages.0, only_the_episode_pages.1
            ),
        )
        .await?;
        let server = service_on(&looking_away_first(&w.pool))?;
        let worker = worker_of(&w).await?;
        Ok(Some(Self {
            w,
            records,
            episodes,
            server,
            worker,
            policy,
        }))
    }

    /// Creates a record with its own policy, as the Dashboard and the API do.
    async fn create(&self, title: &str) -> TestResult<Uuid> {
        let data = json!({
            "projectId": PROJECT,
            "title": title,
            self.records.severity_column(): self.records.severity(Severity::Critical),
            "onCallDutyPolicies": policies_json(&[self.policy]),
        });
        self.create_on(&self.server, data).await
    }

    /// Creates a record on `server` in the project's first state, which it names: so a record can
    /// be created where no state is marked as the first, and no episode opened.
    async fn create_in_first_state(&self, server: &PgService, title: &str) -> TestResult<Uuid> {
        let data = json!({
            "projectId": PROJECT,
            "title": title,
            self.records.severity_column(): self.records.severity(Severity::Critical),
            self.records.state_column(): self.records.state(State::Created),
        });
        self.create_on(server, data).await
    }

    async fn create_on(&self, server: &PgService, data: Value) -> TestResult<Uuid> {
        let created = server
            .create(
                find_table(self.records.table()).ok_or("no table")?,
                data.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::parse_str(id.ok_or("no id")?)?)
    }

    /// The episode the rule put the record in.
    async fn episode_of(&self, record: Uuid) -> TestResult<Uuid> {
        let (_, episode_column, _) = self.episodes.state_timeline();
        let (_, record_column, _) = self.records.state_timeline();
        let table = self.episodes.table();
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{episode_column}" FROM "{table}Member" WHERE "{record_column}" = $1"#
        )))
        .bind(record)
        .fetch_one(&self.w.pool)
        .await?)
    }

    /// Has every statement of the server that names a column of `table` fail from the moment a
    /// new episode is written, until [`Self::recover`].
    async fn fail_after_the_episode(&self, table: &str) -> TestResult {
        let episodes = self.episodes.table();
        run_sql(
            &self.w,
            &format!(
                r#"CREATE CONSTRAINT TRIGGER hide AFTER INSERT ON "{episodes}"
                   DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION away.hide('{table}')"#
            ),
        )
        .await
    }

    async fn recover(&self, table: &str) -> TestResult {
        let episodes = self.episodes.table();
        run_sql(
            &self.w,
            &format!(r#"DROP TRIGGER hide ON "{episodes}"; DROP TABLE away."{table}""#),
        )
        .await
    }

    /// Runs every follow-up job, also one that waits a moment to try again what failed.
    async fn follow_up(&self) -> TestResult<Vec<JobProcessOutcome>> {
        run_sql(
            &self.w,
            r#"UPDATE "ou_jobs" SET "available_at" = NOW() WHERE "status" = 'queued'"#,
        )
        .await?;
        let mut ran = Vec::new();
        while let Some(outcome) = self
            .worker
            .process_next_job(QueueName::RecordCreatedFollowUp)
            .await
            .map_err(|err| err.to_string())?
        {
            ran.push(outcome);
        }
        Ok(ran)
    }

    /// Runs every follow-up job to a good end, and then the job that starts the runs nobody has
    /// started.
    async fn run_jobs(&self) -> TestResult {
        let ran = self.follow_up().await?;
        if !ran.iter().all(is_good) {
            return Err(format!("{ran:?}").into());
        }
        self.w.run_job(1).await
    }

    /// Queues the job of a record whose server stopped before it let its job go.
    async fn queue_unfinished(&self, record: Uuid) -> TestResult {
        let job = json!({
            "jobName": "RecordCreatedFollowUp",
            "data": { "recordType": self.records.table(), "recordId": record },
        });
        run_sql(
            &self.w,
            &format!(
                r#"INSERT INTO "ou_jobs" ("queue", "payload", "status")
                   VALUES ('RecordCreatedFollowUp', '{job}', 'queued')"#
            ),
        )
        .await
    }

    /// What the project's channels are asked to post from now on.
    fn channels(&self) -> Arc<RecordedChannels> {
        let channels = Arc::new(RecordedChannels::default());
        self.w
            .chats
            .fill(Arc::clone(&channels) as Arc<dyn WorkspaceMessaging>);
        channels
    }

    /// What the record's feed says of an episode that was not opened: each entry and its color.
    async fn not_opened(&self, record: Uuid) -> TestResult<Vec<(String, String)>> {
        let table = self.records.table();
        let noun = table.to_lowercase();
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "feedInfoInMarkdown", "displayColor" FROM "{table}Feed"
               WHERE "{noun}Id" = $1 AND "{noun}FeedEventType" = 'EpisodeNotOpened'"#
        )))
        .bind(record)
        .fetch_all(&self.w.pool)
        .await?)
    }

    /// The one entry it says so in, for `why`.
    fn not_opened_for(&self, why: &str) -> Vec<(String, String)> {
        let noun = self.records.table().to_lowercase();
        let said = format!(
            "⚠️ The **Checkout storm** grouping rule matched this {noun} but could not open an episode for it, so the {noun} is in no episode. You can add it to one from the {noun}s list.\n\n{why}"
        );
        vec![(said, RED_500.to_string())]
    }

    /// Whom the pages about the record and about its episode went to.
    async fn paged(&self, record: Uuid, episode: Uuid) -> TestResult<(Vec<String>, Vec<String>)> {
        Ok((
            self.w.people_notified(self.records, record).await?,
            self.w.people_notified(self.episodes, episode).await?,
        ))
    }

    /// The state the episode is in, and whether it is resolved.
    async fn state_of(&self, episode: Uuid) -> TestResult<(Uuid, bool)> {
        let (_, _, state) = self.episodes.state_timeline();
        let current = format!("current{}{}", state[..1].to_uppercase(), &state[1..]);
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{current}", "resolvedAt" IS NOT NULL FROM "{}" WHERE "_id" = $1"#,
            self.episodes.table()
        )))
        .bind(episode)
        .fetch_one(&self.w.pool)
        .await?)
    }

    /// The rows of the episode in `table`, by one of their columns, the first written first.
    async fn rows_of(&self, episode: Uuid, table: &str, column: &str) -> TestResult<Vec<String>> {
        let (_, episode_column, _) = self.episodes.state_timeline();
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{column}"::text FROM "{}{table}"
               WHERE "{episode_column}" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#,
            self.episodes.table()
        )))
        .bind(episode)
        .fetch_all(&self.w.pool)
        .await?)
    }

    /// How many entries of the episode's feed say that it was created: beside the one that says
    /// which rule opened it, which is of the same type.
    async fn created_entries_of(&self, episode: Uuid) -> TestResult<i64> {
        let table = self.episodes.table();
        let named = format!("{}{}", table[..1].to_lowercase(), &table[1..]);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{table}Feed"
               WHERE "{named}Id" = $1 AND "{named}FeedEventType" = 'EpisodeCreated'
                 AND "feedInfoInMarkdown" LIKE '#### Episode %'"#
        )))
        .bind(episode)
        .fetch_one(&self.w.pool)
        .await?)
    }

    /// Opens an alert's episode, whose pages go out, and resolves it.
    async fn resolved_episode(&self) -> TestResult<Uuid> {
        let first = self.create("Checkout is slow").await?;
        self.run_jobs().await?;
        let episode = self.episode_of(first).await?;
        assert_eq!(
            self.paged(first, episode).await?,
            (names(&[]), names(&["Bob"]))
        );
        self.w
            .move_to(
                self.episodes,
                episode,
                State::Resolved,
                &InteractionProps::root(),
            )
            .await?;
        assert!(self.state_of(episode).await?.1);
        Ok(episode)
    }

    /// Whether the episode is open, in the state a new one is in.
    async fn is_open(&self, episode: Uuid) -> TestResult<bool> {
        Ok(self.state_of(episode).await? == (self.episodes.state(State::Created), false))
    }
}

/// Another server's worker, which takes the follow-up jobs of `w`.
async fn worker_of(w: &OnCallWorld) -> TestResult<WorkerRuntime> {
    let env = EnvSource::from_pairs([("WORKER_QUEUES", "all")]);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let owners =
        OwnerNotificationDispatcher::with_default_jobs(Arc::new(InMemoryOwnerProbeRunner::new()));
    let worker = WorkerRuntime::new(
        WorkerConfig::from_env(&env),
        Arc::new(PgQueueBackend::new(w.pool.clone())),
        Arc::new(InMemoryCronLeaseStore::new()),
        cache.clone(),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(owners),
    );
    worker
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await
        .map_err(|err| err.to_string())?;
    let paging = FollowUpPaging::new(
        w.pool.clone(),
        Arc::clone(&w.service),
        RecordFeeds::default(),
        OnCallRunFeedRelay::default(),
    );
    let deps = ExecutorDeps::new(w.pool.clone(), Arc::clone(&w.service), cache)
        .with_env(env)
        .with_workspace_messaging(Arc::new(w.chats.clone()))
        .with_on_call_policy_starter(Arc::new(paging));
    register_queue_consumers(&worker, &deps);
    Ok(worker)
}

fn is_good(outcome: &JobProcessOutcome) -> bool {
    matches!(
        outcome,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    )
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(ToString::to_string).collect()
}

/// The channels heard of the record, and nothing of the episode that was not opened for it.
fn assert_not_posted(channels: &RecordedChannels) {
    let posted = channels.posted();
    let is_told_of = posted.iter().any(|message| message.announces_record);
    assert!(is_told_of, "{posted:?}");
    let posted = format!("{posted:?}");
    assert!(!posted.contains("could not open an episode"), "{posted}");
}

/// Whatever the server could not read or write of a new episode once it was written: the episode
/// has its first state, its owner and its entry a moment later, and its policy pages Bob once.
#[test]
fn an_episode_is_paged_for_once_whatever_fails_after_it_is_written() -> TestResult {
    on_a_deep_stack(|| async {
        for records in [Kind::Alert, Kind::Incident] {
            let storm = ou_testkit::or_skip!(Storm::new(records).await?);
            // An incident pages for itself too.
            let of_record = match records {
                Kind::Alert => names(&[]),
                _ => names(&["Ada"]),
            };
            for part in OF_A_NEW_EPISODE {
                let table = format!("{}{part}", storm.episodes.table());
                storm.fail_after_the_episode(&table).await?;
                let record = storm.create(&format!("{table} fails")).await?;
                storm.recover(&table).await?;
                let episode = storm.episode_of(record).await?;
                for run in ["once", "again"] {
                    storm.run_jobs().await?;
                    assert_eq!(
                        storm.paged(record, episode).await?,
                        (of_record.clone(), names(&["Bob"])),
                        "{table}, {run}"
                    );
                }
                assert!(storm.is_open(episode).await?, "{table}");
                let (_, _, state) = storm.episodes.state_timeline();
                assert_eq!(
                    storm.rows_of(episode, "StateTimeline", state).await?,
                    [storm.episodes.state(State::Created).to_string()],
                    "{table}"
                );
                assert_eq!(
                    storm.rows_of(episode, "OwnerUser", "userId").await?,
                    [CAT.to_string()],
                    "{table}"
                );
                let entries = storm.created_entries_of(episode).await?;
                assert_eq!(entries, 1, "{table}");
            }
        }
        Ok(())
    })
}

/// An alert whose episode stays resolved pages for itself, and the next alert opens the episode
/// again: also where the last try left a row of the timeline behind.
#[test]
fn an_alert_whose_episode_could_not_be_reopened_pages_for_itself() -> TestResult {
    on_a_deep_stack(|| async {
        for refused in [
            r#"INSERT ON "AlertEpisodeStateTimeline""#,
            r#"UPDATE OF "currentAlertStateId" ON "AlertEpisode""#,
        ] {
            let storm = ou_testkit::or_skip!(Storm::new(Kind::Alert).await?);
            let episode = storm.resolved_episode().await?;
            let trigger = format!(
                "CREATE TRIGGER refuse BEFORE {refused} FOR EACH ROW EXECUTE FUNCTION away.refuse()"
            );
            run_sql(&storm.w, &trigger).await?;
            let alert = storm.create("Checkout is slow").await?;
            assert_eq!(storm.episode_of(alert).await?, episode, "{refused}");
            for run in ["once", "again"] {
                storm.run_jobs().await?;
                assert_eq!(
                    storm.paged(alert, episode).await?,
                    (names(&["Ada"]), names(&["Bob"])),
                    "{refused}, {run}"
                );
            }
            assert!(!storm.is_open(episode).await?, "{refused}");

            let (_, table) = refused.split_once(" ON ").ok_or("no table")?;
            run_sql(&storm.w, &format!("DROP TRIGGER refuse ON {table}")).await?;
            let next = storm.create("Checkout is slow").await?;
            for run in ["once", "again"] {
                storm.run_jobs().await?;
                assert_eq!(
                    storm.paged(next, episode).await?,
                    (names(&[]), names(&["Bob", "Bob"])),
                    "{refused}, {run}"
                );
            }
            assert!(storm.is_open(episode).await?, "{refused}");
            assert_eq!(
                storm
                    .rows_of(episode, "StateTimeline", "alertStateId")
                    .await?,
                [State::Created, State::Resolved, State::Created]
                    .map(|state| Kind::AlertEpisode.state(state).to_string()),
                "{refused}"
            );
        }
        Ok(())
    })
}

/// The episode is open, and only its count of reopenings could not be written: the alert stays
/// quiet, as its rule says.
#[test]
fn an_alert_stays_quiet_when_only_the_last_step_of_a_reopening_fails() -> TestResult {
    on_a_deep_stack(|| async {
        let storm = ou_testkit::or_skip!(Storm::new(Kind::Alert).await?);
        let episode = storm.resolved_episode().await?;
        run_sql(
            &storm.w,
            r#"CREATE TRIGGER refuse BEFORE UPDATE OF "reopenCount" ON "AlertEpisode"
               FOR EACH ROW EXECUTE FUNCTION away.refuse()"#,
        )
        .await?;
        let alert = storm.create("Checkout is slow").await?;
        storm.run_jobs().await?;
        let (state, _) = storm.state_of(episode).await?;
        assert_eq!(state, Kind::AlertEpisode.state(State::Created));
        assert_eq!(
            storm.paged(alert, episode).await?,
            (names(&[]), names(&["Bob", "Bob"]))
        );
        Ok(())
    })
}

/// A server stopped once it had put an alert in a resolved episode, before it opened the episode
/// again. The alert's job, which another server takes, does: or the alert pages for itself.
#[test]
fn the_job_that_goes_on_with_an_alert_pages_for_it_when_its_episode_stays_resolved() -> TestResult {
    on_a_deep_stack(|| async {
        for (is_refused, paged) in [(true, vec!["Ada"]), (false, vec![])] {
            let storm = ou_testkit::or_skip!(Storm::new(Kind::Alert).await?);
            let episode = storm.resolved_episode().await?;
            let alert = storm.create("Checkout is slow").await?;
            storm.run_jobs().await?;
            // What that server left of them.
            let resolved = Kind::Alert.state(State::Resolved);
            run_sql(
                &storm.w,
                &format!(
                    r#"DELETE FROM "AlertEpisodeStateTimeline" WHERE "_id" = (
                           SELECT "_id" FROM "AlertEpisodeStateTimeline"
                           WHERE "alertEpisodeId" = '{episode}' ORDER BY "createdAt" DESC LIMIT 1);
                       UPDATE "AlertEpisode" e
                       SET "currentAlertStateId" = '{resolved}',
                           "resolvedAt" = m."addedAt" - INTERVAL '1 second'
                       FROM "AlertEpisodeMember" m
                       WHERE m."alertId" = '{alert}' AND e."_id" = '{episode}';
                       UPDATE "Alert" SET "onCallPoliciesStartedAt" = NULL WHERE "_id" = '{alert}';
                       INSERT INTO "ou_jobs" ("queue", "payload", "status")
                       VALUES ('RecordCreatedFollowUp', '{}', 'queued')"#,
                    json!({
                        "jobName": "RecordCreatedFollowUp",
                        "data": { "recordType": "Alert", "recordId": alert },
                    })
                ),
            )
            .await?;
            if is_refused {
                run_sql(
                    &storm.w,
                    r#"CREATE TRIGGER refuse BEFORE INSERT ON "AlertEpisodeStateTimeline"
                       FOR EACH ROW EXECUTE FUNCTION away.refuse()"#,
                )
                .await?;
            }
            storm.run_jobs().await?;
            assert_eq!(
                storm.w.people_notified(Kind::Alert, alert).await?,
                paged,
                "refused: {is_refused}"
            );
            assert_eq!(storm.is_open(episode).await?, !is_refused);
        }
        Ok(())
    })
}

/// While an episode cannot be saved it is tried again, and the feed of its record says nothing.
/// Once nothing tries any more, it says which rule opened none and what to do: in no words of the
/// database, and in no channel.
#[test]
fn the_feed_says_that_no_episode_was_opened_once_nothing_tries_again() -> TestResult {
    on_a_deep_stack(|| async {
        for records in [Kind::Alert, Kind::Incident] {
            let storm = ou_testkit::or_skip!(Storm::new(records).await?);
            let channels = storm.channels();
            let refuse = format!(
                r#"CREATE TRIGGER refuse BEFORE INSERT ON "{}"
                   FOR EACH ROW EXECUTE FUNCTION away.refuse()"#,
                storm.episodes.table()
            );
            run_sql(&storm.w, &refuse).await?;
            let record = storm.create("Checkout is slow").await?;
            for run in 1..=5 {
                let said = storm.not_opened(record).await?;
                assert!(said.is_empty(), "{records:?}, before run {run}: {said:?}");
                let ran = storm.follow_up().await?;
                let failed = ran.iter().filter(|outcome| !is_good(outcome)).count();
                assert_eq!(failed, 1, "{records:?}, run {run}: {ran:?}");
            }
            storm.run_jobs().await?;
            assert_eq!(
                storm.not_opened(record).await?,
                storm.not_opened_for("OneUptime could not save the episode."),
                "{records:?}"
            );
            assert_not_posted(&channels);
        }
        Ok(())
    })
}

/// No try does better in a project where no state is marked as the first: the feed says so at once,
/// and what to do about it. The job of a server that stopped right then does not say it again.
#[test]
fn the_feed_says_at_once_why_an_episode_was_refused() -> TestResult {
    on_a_deep_stack(|| async {
        for records in [Kind::Alert, Kind::Incident] {
            let storm = ou_testkit::or_skip!(Storm::new(records).await?);
            let channels = storm.channels();
            let (table, noun) = (records.table(), records.table().to_lowercase());
            let unmark = format!(r#"UPDATE "{table}State" SET "isCreatedState" = FALSE"#);
            run_sql(&storm.w, &unmark).await?;
            let record = storm
                .create_in_first_state(&storm.w.service, "Checkout is slow")
                .await?;
            let said = storm.not_opened_for(&format!(
                "Created {noun} state not found for this project. Please add created {noun} state from settings."
            ));
            assert_eq!(storm.not_opened(record).await?, said, "{records:?}");
            storm.run_jobs().await?;
            storm.queue_unfinished(record).await?;
            storm.run_jobs().await?;
            assert_eq!(storm.not_opened(record).await?, said, "{records:?}, again");
            assert_not_posted(&channels);
        }
        Ok(())
    })
}

/// What a later try puts right is not said: that the episode could not be saved, or that it was
/// refused while another step of the same create, its owner rules, was left to do.
#[test]
fn an_episode_that_a_later_try_opens_leaves_no_such_entry() -> TestResult {
    on_a_deep_stack(|| async {
        for records in [Kind::Alert, Kind::Incident] {
            let storm = ou_testkit::or_skip!(Storm::new(records).await?);
            let (table, episodes) = (records.table(), storm.episodes.table());
            let unsaved = (
                format!(
                    r#"CREATE TRIGGER refuse BEFORE INSERT ON "{episodes}"
                       FOR EACH ROW EXECUTE FUNCTION away.refuse()"#
                ),
                format!(r#"DROP TRIGGER refuse ON "{episodes}""#),
            );
            let refused = (
                format!(
                    r#"UPDATE "{table}State" SET "isCreatedState" = FALSE;
                       CREATE TABLE away."{table}OwnerRule" ()"#
                ),
                format!(
                    r#"UPDATE "{table}State" SET "isCreatedState" = ("order" = 1);
                       DROP TABLE away."{table}OwnerRule""#
                ),
            );
            for (title, (fail, recover)) in [("Unsaved", unsaved), ("Refused", refused)] {
                run_sql(&storm.w, &fail).await?;
                let record = storm.create_in_first_state(&storm.server, title).await?;
                run_sql(&storm.w, &recover).await?;
                for when in ["after the first try", "after the next"] {
                    let said = storm.not_opened(record).await?;
                    assert!(said.is_empty(), "{records:?}, {title}, {when}: {said:?}");
                    storm.run_jobs().await?;
                }
                let episode = storm.episode_of(record).await?;
                assert!(storm.is_open(episode).await?, "{records:?}, {title}");
            }
        }
        Ok(())
    })
}
