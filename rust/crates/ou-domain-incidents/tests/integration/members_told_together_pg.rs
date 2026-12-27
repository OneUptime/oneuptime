//! What a grouping rule adds to an episode within ten seconds is told together (#18554), over a
//! real PostgreSQL: in one entry of the episode's feed, dated at the first, and in one message in
//! its channels, while the feed of each record says at once which episode it joined. A server that
//! stops meanwhile leaves none of them out, and the feed names none of them twice.

use crate::cut_creates_pg::service_on;
use crate::failed_starts_pg::run_sql;
use crate::grouping_rule_episodes_pg::create;
use crate::on_call_world::{Kind, OnCallWorld, Severity, TestResult, PROJECT};
use crate::quiet_alerts_pg::worker_with;
use crate::raised_episodes_pg::episode_of;
use futures::future::try_join_all;
use ou_db_pg::job_with_record::take_gathered;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_domain_incidents::policy_runs::run_starter::RunStarterRelay;
use ou_jobs::PgJobQueue;
use ou_workers::queues::QueueName;
use ou_workers::{JobProcessOutcome, PgQueueBackend, WorkerQueueBackend, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// What a rule groups into episodes.
const GROUPED: [Kind; 2] = [Kind::Incident, Kind::Alert];

const QUEUE: QueueName = QueueName::RecordCreatedFollowUp;

/// How many monitors go down at the same moment.
const AT_ONCE: usize = 50;

/// A project whose grouping rule puts every record of a kind in one episode.
struct World {
    w: OnCallWorld,
    kind: Kind,
    channels: Arc<RecordedChannels>,
    worker: WorkerRuntime,
}

impl World {
    async fn new(kind: Kind) -> TestResult<Option<Self>> {
        let Some(w) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        let rule = json!({
            "projectId": PROJECT,
            "name": "All together",
            "priority": 1,
            "isEnabled": true,
        });
        w.create_row(&format!("{}GroupingRule", kind.table()), rule)
            .await?;
        let channels = Arc::new(RecordedChannels::default());
        w.chats
            .fill(Arc::clone(&channels) as Arc<dyn WorkspaceMessaging>);
        let queue = Arc::new(PgQueueBackend::new(w.pool.clone()));
        let worker = worker_with(
            &w.pool,
            &w.service,
            queue,
            RunStarterRelay::default(),
            |deps| deps.with_workspace_messaging(Arc::new(w.chats.clone())),
        )
        .await?;
        Ok(Some(Self {
            w,
            kind,
            channels,
            worker,
        }))
    }

    /// The alert, or the incident, that `host` is down.
    fn is_down(&self, host: usize) -> Value {
        json!({
            "projectId": PROJECT,
            "title": format!("Host {host} is down"),
            self.kind.severity_column(): self.kind.severity(Severity::Low),
        })
    }

    async fn open(&self, host: usize) -> TestResult<Uuid> {
        self.w
            .create_row(self.kind.table(), self.is_down(host))
            .await
    }

    /// The jobs that wait to tell of records added: which they are, and how many seconds each job
    /// waits for more of them.
    async fn waiting(&self) -> TestResult<Vec<(BTreeSet<Uuid>, f64)>> {
        let jobs: Vec<(Vec<Uuid>, f64)> = sqlx::query_as(
            r#"SELECT ARRAY(SELECT record::uuid FROM
                            jsonb_array_elements_text("payload" #> '{data,recordIds}') AS listed (record)),
                      EXTRACT(EPOCH FROM "available_at" - "created_at")::float8
               FROM "ou_jobs"
               WHERE "status" = 'queued' AND "payload"->>'jobName' = 'EpisodeMembersAddedPost'
               ORDER BY "id""#,
        )
        .fetch_all(&self.w.pool)
        .await?;
        Ok(jobs
            .into_iter()
            .map(|(records, waits)| (records.into_iter().collect(), waits))
            .collect())
    }

    /// Runs every follow-up job that waits, each to a good end.
    async fn run_jobs(&self) -> TestResult {
        self.w.settle().await;
        run_sql(
            &self.w,
            r#"UPDATE "ou_jobs" SET "available_at" = NOW() WHERE "status" = 'queued'"#,
        )
        .await?;
        while let Some(outcome) = self
            .worker
            .process_next_job(QUEUE)
            .await
            .map_err(|error| error.to_string())?
        {
            let is_good = matches!(
                outcome,
                JobProcessOutcome::OneOff {
                    succeeded: true,
                    ..
                }
            );
            if !is_good {
                return Err(format!("{outcome:?}").into());
            }
        }
        self.w.settle().await;
        Ok(())
    }

    /// What the episode's feed says, in the order the Dashboard shows it, and how many seconds
    /// after the episode was opened each entry is dated.
    async fn feed(&self, episode: Uuid) -> TestResult<Vec<(String, f64)>> {
        let episodes = self.kind.episode();
        let (_, episode_column, _) = episodes.state_timeline();
        Ok(sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT entry."feedInfoInMarkdown",
                      EXTRACT(EPOCH FROM entry."postedAt" - episode."createdAt")::float8
               FROM "{table}Feed" entry
               JOIN "{table}" episode ON episode."_id" = entry."{episode_column}"
               WHERE episode."_id" = $1
               ORDER BY entry."postedAt""#,
            table = episodes.table(),
        )))
        .bind(episode)
        .fetch_all(&self.w.pool)
        .await?)
    }

    /// What the episode's feed says of records that were added.
    async fn told(&self, episode: Uuid) -> TestResult<Vec<String>> {
        let feed = self.feed(episode).await?;
        Ok(feed
            .into_iter()
            .map(|(said, _)| said)
            .filter(|said| says_who_was_added(said))
            .collect())
    }

    /// What the channels were told since the last look of records that were added.
    fn posted(&self) -> Vec<String> {
        self.channels
            .take()
            .into_iter()
            .map(|message| message.markdown)
            .filter(|said| says_who_was_added(said))
            .collect()
    }

    /// Each record whose own feed says that it joined an episode, with the words.
    async fn joined(&self) -> TestResult<Vec<(Uuid, String)>> {
        let (_, record_column) = self.kind.membership();
        Ok(sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "{record_column}", "feedInfoInMarkdown" FROM "{}Feed"
               WHERE "feedInfoInMarkdown" LIKE 'Added to %'"#,
            self.kind.table()
        )))
        .fetch_all(&self.w.pool)
        .await?)
    }

    /// What the feed of a record says once it joined `episode`.
    async fn joined_words(&self, episode: Uuid) -> TestResult<String> {
        Ok(sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT 'Added to **Episode ' || COALESCE("episodeNumberWithPrefix", '#' || "episodeNumber")
                      || '**: ' || "title"
               FROM "{}" WHERE "_id" = $1"#,
            self.kind.episode().table()
        )))
        .bind(episode)
        .fetch_one(&self.w.pool)
        .await?)
    }
}

fn says_who_was_added(said: &str) -> bool {
    said.contains("added to episode")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn records_that_come_at_once_on_two_servers_are_told_in_one_entry_and_one_message_pg(
) -> TestResult {
    for kind in GROUPED {
        let world = ou_testkit::or_skip!(World::new(kind).await?);
        let servers = [Arc::clone(&world.w.service), service_on(&world.w.pool)?];
        let opened = try_join_all((0..AT_ONCE).map(|host| {
            let record = world.is_down(host);
            create(&servers[host % servers.len()], kind.table(), record)
        }))
        .await?;
        let mut records = BTreeSet::new();
        for id in &opened {
            records.insert(Uuid::parse_str(id)?);
        }
        world.w.settle().await;
        let first = *records.first().ok_or("no record")?;
        let episode = episode_of(&world.w, kind, first).await?;

        // One job names them all, ten seconds after the first of them, and each one's own feed
        // says already where it went.
        assert_eq!(
            world.waiting().await?,
            [(records.clone(), 10.0)],
            "{kind:?}"
        );
        let joined = world.joined().await?;
        assert_eq!(joined.len(), AT_ONCE, "{kind:?}");
        let words = world.joined_words(episode).await?;
        assert!(joined.iter().all(|(_, said)| *said == words), "{joined:?}");
        let who_joined: BTreeSet<Uuid> = joined.iter().map(|(record, _)| *record).collect();
        assert_eq!(who_joined, records, "{kind:?}");

        world.run_jobs().await?;
        let feed = world.feed(episode).await?;
        assert!(feed[1].0.contains("by grouping rule"), "{feed:?}");
        let (told, seconds_after) = &feed[2];
        let how_many = format!("**{AT_ONCE} {}s** added to episode:", kind.slug());
        assert!(told.starts_with(&how_many), "{feed:?}");
        assert!((0.0..1.0).contains(seconds_after), "{feed:?}");
        assert_eq!(world.told(episode).await?, std::slice::from_ref(told));
        assert_eq!(world.posted(), std::slice::from_ref(told));
        assert_eq!(world.joined().await?.len(), AT_ONCE, "{kind:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_that_joins_while_the_others_are_told_is_in_the_next_message_pg() -> TestResult {
    for kind in GROUPED {
        let world = ou_testkit::or_skip!(World::new(kind).await?);
        let first = world.open(1).await?;
        let second = world.open(2).await?;
        let episode = episode_of(&world.w, kind, first).await?;
        world.run_jobs().await?;
        let of_two = world.told(episode).await?;
        assert_eq!(of_two.len(), 1, "{of_two:?}");
        assert!(of_two[0].contains("Host 1 is down") && of_two[0].contains("Host 2 is down"));
        assert_eq!(world.posted(), of_two);

        // A server begins to tell of two more, and stops before anybody heard.
        let (third, fourth) = (world.open(3).await?, world.open(4).await?);
        world.w.settle().await;
        assert_eq!(
            world.waiting().await?,
            [(BTreeSet::from([third, fourth]), 10.0)]
        );
        run_sql(
            &world.w,
            r#"DELETE FROM "ou_jobs" WHERE "payload"->>'jobName' <> 'EpisodeMembersAddedPost';
               UPDATE "ou_jobs" SET "available_at" = NOW() WHERE "status" = 'queued'"#,
        )
        .await?;
        let queue = PgJobQueue::new(world.w.pool.clone());
        let begun = queue
            .claim_next(
                QUEUE.as_str(),
                "a server that stops",
                Duration::from_millis(1),
            )
            .await?
            .ok_or("no job is due")?;
        let taken = take_gathered(&world.w.pool, QUEUE.as_str(), &begun.payload).await?;
        assert!(taken.is_some());

        // One more joins meanwhile: it is told of ten seconds later, and the others before it.
        let fifth = world.open(5).await?;
        assert_eq!(world.waiting().await?, [(BTreeSet::from([fifth]), 10.0)]);
        tokio::time::sleep(Duration::from_millis(5)).await;
        let taken_back = PgQueueBackend::new(world.w.pool.clone())
            .reclaim_stalled(QUEUE, 1)
            .await?;
        assert_eq!(taken_back.len(), 1);
        world.run_jobs().await?;
        let told = world.told(episode).await?;
        assert_eq!(told.len(), 3, "{told:?}");
        assert_eq!(told[0], of_two[0]);
        assert!(told[1].contains("Host 3 is down") && told[1].contains("Host 4 is down"));
        assert!(told[2].contains("Host 5 is down") && !told[2].contains("Host 4 is down"));
        assert_eq!(world.posted(), told[1..]);

        // Another stops once the feed says it, and nobody knows whether the channels had it: they
        // are told, and the feed says nothing twice.
        run_sql(
            &world.w,
            r#"UPDATE "ou_jobs" SET "status" = 'queued'
               WHERE "id" = (SELECT max("id") FROM "ou_jobs"
                             WHERE "payload"->>'jobName' = 'EpisodeMembersAddedPost')"#,
        )
        .await?;
        world.run_jobs().await?;
        assert_eq!(world.told(episode).await?, told);
        assert_eq!(world.posted(), told[2..]);

        let who_joined: Vec<Uuid> = world.joined().await?.iter().map(|(id, _)| *id).collect();
        assert_eq!(who_joined.len(), 5, "{who_joined:?}");
        assert_eq!(
            BTreeSet::from_iter(who_joined),
            BTreeSet::from([first, second, third, fourth, fifth])
        );
    }
    Ok(())
}
