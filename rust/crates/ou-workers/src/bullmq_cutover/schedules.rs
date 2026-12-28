//! The schedules that a Node.js release kept in Valkey, and what they become here (#19093).
//!
//! BullMQ keeps a schedule with the time of its next run, and moves that on before the run begins.
//! So a time that has passed when none of the release's workers is left is one that nobody ran for.
//! A workflow goes on from it ([`WorkflowSchedules`]). A job of the server itself gets one late
//! run, unless it has run since, or runs every minute anyway. What was taken over is deleted from
//! Valkey, as the times after that are this server's.

use super::node_workers::{NodeWorkers, NODE_SCHEDULE_QUEUES};
use super::taking::NodeQueue;
use super::Cutover;
use crate::cron::HandlerError;
use crate::executors::support::failed;
use crate::queues::QueueName;
use crate::run_history::has_run_since;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use fred::error::Error as ValkeyError;
use fred::interfaces::LuaInterface;
use ou_model_hooks::cron::CronExpression;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use tracing::info;

/// Answers the schedules of a queue, KEYS[1], four values each: its key, the time of its next run,
/// its name and its cron expression.
const READ_SCRIPT: &str = r"
local answer = {}
local schedules = redis.call('ZRANGE', KEYS[1], 0, -1, 'WITHSCORES')
for place = 1, #schedules, 2 do
  local kept = redis.call('HMGET', KEYS[1] .. ':' .. schedules[place], 'name', 'pattern')
  if kept[1] and kept[2] then
    for _, value in ipairs({ schedules[place], schedules[place + 1], kept[1], kept[2] }) do
      answer[#answer + 1] = value
    end
  end
end
return answer
";

/// Deletes the schedule ARGV[1] of a queue, KEYS[1], and the job of its next run wherever that
/// waits, unless that run is no longer due at ARGV[2]: a server of the release came back and moved
/// it on. ARGV[3] is what the queue's keys begin with.
const FORGET_SCRIPT: &str = r"
if tonumber(redis.call('ZSCORE', KEYS[1], ARGV[1])) ~= tonumber(ARGV[2]) then
  return 0
end
local next_run = 'repeat:' .. ARGV[1] .. ':' .. ARGV[2]
for _, sorted in ipairs({ 'delayed', 'prioritized' }) do
  redis.call('ZREM', ARGV[3] .. sorted, next_run)
end
for _, list in ipairs({ 'wait', 'paused', 'active' }) do
  redis.call('LREM', ARGV[3] .. list, 0, next_run)
end
redis.call('DEL', KEYS[1] .. ':' .. ARGV[1], ARGV[3] .. next_run, ARGV[3] .. next_run .. ':logs')
return redis.call('ZREM', KEYS[1], ARGV[1])
";

/// Where the schedules of a Node.js release go.
#[derive(Debug, Clone)]
pub struct Schedules {
    /// The scheduled jobs that this process runs: the queue and the schedule of each.
    pub jobs: BTreeMap<String, (QueueName, String)>,
    /// Those of the workflows.
    pub workflows: Arc<dyn WorkflowSchedules>,
}

/// Where this server keeps the schedules of workflows.
#[async_trait]
pub trait WorkflowSchedules: fmt::Debug + Send + Sync {
    /// Has the workflow `workflow_id` go on by `schedule`, a cron expression, by which a Node.js
    /// release was to start it next at `due_at`. Where that has passed, it runs once, unless it
    /// has run since. A workflow that is off by now, or has another schedule, does not run for it.
    async fn take_over(
        &self,
        workflow_id: &str,
        schedule: &str,
        due_at: DateTime<Utc>,
    ) -> Result<(), HandlerError>;
}

/// A schedule as BullMQ keeps it.
#[derive(Debug, Clone, PartialEq)]
struct NodeSchedule {
    key: String,
    due_at: DateTime<Utc>,
    /// The workflow's id, or the name of the job.
    name: String,
    pattern: String,
}

impl NodeSchedule {
    fn read([key, due_at, name, pattern]: &[String; 4]) -> Option<Self> {
        let due_at: f64 = due_at.parse().ok()?;
        Some(Self {
            key: key.clone(),
            due_at: DateTime::from_timestamp_millis(due_at as i64)?,
            name: name.clone(),
            pattern: pattern.clone(),
        })
    }
}

impl NodeQueue<'_> {
    async fn schedules(&self) -> Result<Vec<NodeSchedule>, ValkeyError> {
        let answer: Vec<String> = self
            .client
            .eval(READ_SCRIPT, vec![self.key("repeat")], Vec::<String>::new())
            .await?;
        let (schedules, _) = answer.as_chunks();
        Ok(schedules.iter().filter_map(NodeSchedule::read).collect())
    }

    async fn forget_schedule(&self, schedule: &NodeSchedule) -> Result<(), ValkeyError> {
        let _: i64 = self
            .client
            .eval(
                FORGET_SCRIPT,
                vec![self.key("repeat")],
                vec![
                    schedule.key.clone(),
                    schedule.due_at.timestamp_millis().to_string(),
                    self.key(""),
                ],
            )
            .await?;
        Ok(())
    }
}

impl Cutover {
    /// Takes over the schedules of a Node.js release once none of its workers is left to run them.
    pub(super) async fn take_over_schedules(&self) -> Result<(), HandlerError> {
        let (Some(valkey), Some(here)) = (self.valkey(), &self.schedules) else {
            return Ok(());
        };
        let node = NodeWorkers::on(valkey.clone());
        if node.try_running().await.map_err(failed)?.is_some() {
            return Ok(());
        }
        let now = Utc::now();
        let mut taken = Vec::new();
        let mut passed: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();
        let mut failure = None;
        for name in NODE_SCHEDULE_QUEUES {
            let queue = NodeQueue {
                client: valkey.client(),
                prefix: &self.prefix,
                name,
            };
            for schedule in queue.schedules().await.map_err(failed)? {
                let NodeSchedule {
                    name: of,
                    pattern,
                    due_at,
                    ..
                } = &schedule;
                if name == QueueName::Workflow.as_str() {
                    if let Err(error) = here.workflows.take_over(of, pattern, *due_at).await {
                        // It stays, for the next look, and keeps no other back.
                        failure = Some(error);
                        continue;
                    }
                } else if !here.jobs.contains_key(of) {
                    // Another process runs this job, or this release has it no more.
                    continue;
                } else if *due_at <= now {
                    let last = passed.entry(of.clone()).or_insert(*due_at);
                    *last = (*last).max(*due_at);
                }
                taken.push((queue, schedule));
            }
        }
        let queued = self.queue_late_runs(&here.jobs, passed).await?;
        if !taken.is_empty() {
            // By this mark, a server of the release that comes back would not read the workflows'
            // schedules from the database.
            node.try_forget_schedules().await.map_err(failed)?;
            for (queue, schedule) in &taken {
                queue.forget_schedule(schedule).await.map_err(failed)?;
            }
            info!(
                schedules = taken.len(),
                queued, "took over the schedules that a Node.js release left"
            );
        }
        failure.map_or(Ok(()), Err)
    }

    /// Queues one late run of each of the `jobs` whose time `passed` without one, for that time:
    /// how many.
    async fn queue_late_runs(
        &self,
        jobs: &BTreeMap<String, (QueueName, String)>,
        passed: BTreeMap<String, DateTime<Utc>>,
    ) -> Result<usize, HandlerError> {
        let mut queued = 0;
        for (job_name, due_at) in passed {
            let Some((queue, schedule)) = jobs.get(&job_name) else {
                continue;
            };
            let schedule = CronExpression::parse(schedule).ok();
            let every = schedule.and_then(|schedule| schedule.interval_seconds());
            if every.is_some_and(|seconds| seconds <= 60) {
                continue;
            }
            // The clock that stamped a run may be behind the one of that release.
            let since = due_at - Duration::seconds(5);
            let has_run = has_run_since(&self.deps.pool, &job_name, since);
            if has_run.await.map_err(failed)? {
                continue;
            }
            let queueing = self.queue.enqueue_late_run(*queue, &job_name, due_at);
            queued += usize::from(queueing.await.map_err(failed)?);
        }
        Ok(queued)
    }
}
