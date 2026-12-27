//! Sends the warnings and errors this process logs (`ou_runtime::fleet_logs`) to Valkey, as
//! Node's `FleetLogStream`: `support_bundle_probes` reads every process's there, for OneUptime
//! Health's Diagnostic Logs and the support bundle.

use crate::fleet_processes::{fleet_process_field, within_time};
use crate::support_bundle_probes::{
    truncate_fleet_text, FLEET_LOG_KEPT_FOR_HOURS, FLEET_LOG_MAX_MESSAGE_LENGTH,
    FLEET_LOG_RAISED_STREAM_PREFIX, FLEET_LOG_REPLICAS_KEY, FLEET_LOG_STREAM_PREFIX,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::{CacheStructures, ValkeyCacheBackend};
use ou_log_redaction::scrub_secrets_from_message;
use ou_runtime::fleet_logs::{
    FleetLogs, Line, NotKept, MOST_LINES, MOST_RAISED_LINES, MOST_WAITING,
};
use serde_json::json;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// How often a process sends the lines it holds (`FLEET_LOG_FLUSH_EVERY_MS`).
const SEND_EVERY: Duration = Duration::from_secs(2);
/// How often a process that logs nothing says that it runs.
const SAY_SO_EVERY: Duration = Duration::from_secs(60);
/// A key lives a little longer than the lines it keeps (`KEY_TTL_SECONDS`).
const KEY_LIFE: Duration = Duration::from_secs((FLEET_LOG_KEPT_FOR_HOURS as u64 + 1) * 60 * 60);

/// Sends one process's lines.
#[derive(Debug)]
pub struct FleetLogSender {
    valkey: Arc<ValkeyCacheBackend>,
    logs: &'static FleetLogs,
    role: String,
    replica: String,
    said_so_at: Option<Instant>,
    /// Whether the log says that the lines cannot reach Valkey.
    said_away: bool,
}

/// What sends this process's lines, once [`start`] started it.
static RUNNING: OnceLock<Arc<Mutex<FleetLogSender>>> = OnceLock::new();

/// Sends this process's lines through `sender` from now on, once per process. Returns at once.
pub fn start(sender: FleetLogSender) {
    let sender = Arc::new(Mutex::new(sender));
    if RUNNING.set(Arc::clone(&sender)).is_err() {
        return;
    }
    tokio::spawn(async move {
        let mut every = tokio::time::interval(SEND_EVERY);
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            every.tick().await;
            sender.lock().await.send().await;
        }
    });
}

/// Sends what this process logged as it stopped, within `budget`.
pub async fn send_the_last(budget: Duration) {
    if let Some(sender) = RUNNING.get() {
        let sent = tokio::time::timeout(budget, async { sender.lock().await.send().await });
        if sent.await.is_err() {
            tracing::debug!("Could not send this process's last warnings and errors in time");
        }
    }
}

impl FleetLogSender {
    /// Sends to `valkey` the lines of `logs`, which the process `replica` of the role `role`
    /// holds: those it logged as it started too.
    pub fn new(
        valkey: Arc<ValkeyCacheBackend>,
        logs: &'static FleetLogs,
        role: &str,
        replica: &str,
    ) -> Self {
        logs.send_from_now_on();
        Self {
            valkey,
            logs,
            role: role.to_string(),
            replica: replica.to_string(),
            said_so_at: None,
            said_away: false,
        }
    }

    /// Sends the lines that wait, if any do. Those Valkey does not take are counted, and said
    /// among the next.
    pub async fn send(&mut self) {
        let says_so = |at: Instant| at.elapsed() < SAY_SO_EVERY;
        if self.said_so_at.is_some_and(says_so) && !self.logs.has_waiting() {
            return;
        }
        let field = fleet_process_field(&self.role, &self.replica);
        let now = Utc::now().timestamp_millis().to_string();
        let runs = self
            .valkey
            .hash_set_with_expiry(FLEET_LOG_REPLICAS_KEY, &field, &now, KEY_LIFE);
        if let Err(why) = within_time(runs).await {
            // The lines wait until Valkey answers, as many as are held.
            self.say_away(&why);
            return;
        }
        self.said_so_at = Some(Instant::now());

        let waiting = self.logs.take_waiting();
        let mut not_kept = waiting.not_kept;
        let mut lines: Vec<String> = waiting.lines.iter().map(|line| self.sent(line)).collect();
        if not_kept.count > 0 {
            lines.push(self.sent(&not_kept_line(not_kept)));
        }
        let raised: Vec<String> = waiting.raised.iter().map(|line| self.sent(line)).collect();
        let (stream, raised_stream) = (
            format!("{FLEET_LOG_STREAM_PREFIX}:{}", self.role),
            format!("{FLEET_LOG_RAISED_STREAM_PREFIX}:{}", self.role),
        );
        let sent = within_time(async {
            for (stream, lines, most) in [
                (&stream, &lines, MOST_LINES),
                (&raised_stream, &raised, MOST_RAISED_LINES),
            ] {
                self.valkey
                    .stream_add_capped_with_expiry(stream, "line", lines, most as u64, KEY_LIFE)
                    .await?;
            }
            Ok(())
        });
        match sent.await {
            Ok(()) => self.said_away = false,
            Err(why) => {
                // Some may be there: none is sent twice.
                not_kept.add(NotKept {
                    count: waiting.lines.len(),
                    since: waiting.lines.first().map(|line| line.at),
                });
                self.logs.count_not_kept(not_kept);
                self.say_away(&why);
            }
        }
    }

    /// `line` as the streams hold it: Node's `FleetLogRecord` without its id.
    fn sent(&self, line: &Line) -> String {
        json!({
            "time": iso(line.at),
            "level": line.level,
            "role": self.role,
            "replica": self.replica,
            "reference": line.reference,
            // Its secrets are removed before it is cut: half a secret is not found.
            "message": truncate_fleet_text(
                &scrub_secrets_from_message(&line.text),
                FLEET_LOG_MAX_MESSAGE_LENGTH,
            ),
            "stack": null,
        })
        .to_string()
    }

    /// Says once that the lines cannot reach Valkey, until they can again.
    fn say_away(&mut self, why: &str) {
        if !std::mem::replace(&mut self.said_away, true) {
            tracing::warn!(
                "OneUptime Health > Diagnostic Logs cannot keep this process's warnings and errors in Valkey ({why}). This process keeps the next {MOST_WAITING} and sends them once Valkey can be reached; every line is still in its own log."
            );
        }
    }
}

/// The line that says how many were not kept (`notKeptLine`).
fn not_kept_line(not_kept: NotKept) -> Line {
    let since = not_kept
        .since
        .map_or(String::new(), |at| format!(" since {}", iso(at)));
    Line {
        at: Utc::now(),
        level: "WARN",
        text: format!(
            "Diagnostic Logs did not keep {} warning and error {} this process logged{since}: it logged more than {MOST_WAITING} in {} seconds, or Valkey could not be reached. They are in the process's own log (kubectl logs or docker compose logs).",
            not_kept.count,
            if not_kept.count == 1 { "line" } else { "lines" },
            SEND_EVERY.as_secs(),
        ),
        reference: None,
        sent_by: None,
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}
