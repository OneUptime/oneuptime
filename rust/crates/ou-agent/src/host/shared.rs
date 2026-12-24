//! What the reports of macOS, BSD and Windows have in common.

use super::*;
use std::sync::{mpsc, Arc};

/// How often the log repeats a problem that lasts.
const PROBLEM_REPEAT_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// What could not be read from the system, and when the log said so.
#[derive(Default)]
pub(super) struct ProblemLog(Mutex<HashMap<String, (String, Instant)>>);

impl ProblemLog {
    /// Writes a problem into the log when it is new or another one, again while it lasts, and once more when it is
    /// over. Returns whether it wrote.
    pub(super) fn note(&self, what: &str, problem: Option<String>) -> bool {
        let mut problems = self.0.lock();
        let Some(problem) = problem else {
            let over = problems.remove(what).is_some();
            if over {
                info!(what, "The agent can read this again");
            }
            return over;
        };
        let said = problems
            .get(what)
            .is_some_and(|(last, at)| *last == problem && at.elapsed() < PROBLEM_REPEAT_INTERVAL);
        if !said {
            warn!(what, reason = %problem, "The agent could not read this from the system");
            problems.insert(what.to_string(), (problem, Instant::now()));
        }
        !said
    }
}

/// Questions the system may never answer, as those for a share whose server is gone. Each has a thread of its own, so
/// that it holds up no other, and is asked again only when it has been answered.
#[derive(Default)]
pub(super) struct Questions(Arc<Mutex<HashSet<String>>>);

/// A question that was asked, until its thread ends.
struct Asked {
    what: String,
    all: Arc<Mutex<HashSet<String>>>,
}

impl Drop for Asked {
    fn drop(&mut self) {
        self.all.lock().remove(&self.what);
    }
}

impl Questions {
    /// Asks all at once. Returns the answers that came within `limit`, by what was asked.
    pub(super) fn ask<T: Send + 'static>(
        &self,
        limit: Duration,
        questions: impl IntoIterator<Item = (String, impl FnOnce() -> T + Send + 'static)>,
    ) -> HashMap<String, T> {
        let (answers, answered) = mpsc::channel();
        for (what, question) in questions {
            if !self.0.lock().insert(what.clone()) {
                continue;
            }
            let all = Arc::clone(&self.0);
            let (asked, answers) = (Asked { what, all }, answers.clone());
            std::thread::spawn(move || {
                let answer = question();
                let what = asked.what.clone();
                drop(asked);
                let _ = answers.send((what, answer));
            });
        }
        drop(answers);
        let deadline = Instant::now() + limit;
        let mut answers = HashMap::new();
        while let Ok((what, answer)) =
            answered.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            answers.insert(what, answer);
        }
        answers
    }

    /// Asks the same of each path. Returns the answers in the order of the paths, and what is wrong with the others.
    pub(super) fn ask_paths<T: Send + 'static>(
        &self,
        limit: Duration,
        paths: impl IntoIterator<Item = String>,
        question: fn(&str) -> Result<T, String>,
    ) -> (Vec<(String, T)>, Option<String>) {
        let paths: Vec<String> = paths.into_iter().collect();
        let asked = paths.iter().cloned().map(|path| {
            let asked = path.clone();
            (path, move || question(&asked))
        });
        let mut answers = self.ask(limit, asked);
        let mut known = Vec::with_capacity(paths.len());
        let mut problems = Vec::new();
        for path in paths {
            match answers.remove(&path) {
                Some(Ok(answer)) => known.push((path, answer)),
                Some(Err(reason)) => problems.push(format!("{path}: {reason}")),
                None => problems.push(format!("{path}: no answer; is its server gone?")),
            }
        }
        (known, (!problems.is_empty()).then(|| problems.join("; ")))
    }
}

/// The processor time a process had used when it was read. A later process can have the same pid, but not the same
/// start.
#[derive(Debug, Clone, Copy)]
pub(super) struct CpuReading {
    pub(super) started_ms: i64,
    pub(super) seconds: f64,
    pub(super) at: Instant,
}

impl CpuReading {
    /// What the process used since an earlier reading, in percent of one processor, as `top` counts it. The first
    /// reading of a process has none.
    pub(super) fn percent_since(&self, earlier: Option<&Self>) -> f64 {
        let Some(earlier) = earlier.filter(|earlier| earlier.started_ms == self.started_ms) else {
            return 0.0;
        };
        let elapsed = self.at.saturating_duration_since(earlier.at).as_secs_f64();
        let used = self.seconds - earlier.seconds;
        if elapsed > 0.0 && used > 0.0 {
            used / elapsed * 100.0
        } else {
            0.0
        }
    }
}

/// `part` in percent of `whole`, and 0 of nothing.
pub(super) fn percent_of(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 / whole as f64 * 100.0
    }
}

/// The id of a machine, unless it has none, or one of zeros only.
pub(super) fn parse_host_id(text: &str) -> Option<String> {
    let id = text.trim();
    let is_id = !id.is_empty() && id != "00000000-0000-0000-0000-000000000000";
    is_id.then(|| id.to_lowercase())
}

/// The network part of the report: the interfaces of the machine itself that carried something, and their sums.
pub(super) fn network_metrics(
    interfaces: impl IntoIterator<Item = NetworkInterfaceMetrics>,
) -> NetworkMetrics {
    let mut metrics = NetworkMetrics::default();
    for interface in interfaces {
        let carried = [
            (&mut metrics.total_bytes_received, interface.bytes_received),
            (&mut metrics.total_bytes_sent, interface.bytes_sent),
            (
                &mut metrics.total_packets_received,
                interface.packets_received,
            ),
            (&mut metrics.total_packets_sent, interface.packets_sent),
        ];
        if is_virtual_interface(&interface.interface_name)
            || carried.iter().all(|(_, count)| *count == 0)
        {
            continue;
        }
        for (total, count) in carried {
            *total = total.saturating_add(count);
        }
        metrics.interfaces.push(interface);
    }
    metrics
}

/// The key and the version a report is sent with, and when it was made.
#[derive(Clone, Copy)]
pub(super) struct Sender<'a> {
    pub(super) secret_key: &'a str,
    pub(super) agent_version: &'a str,
    pub(super) clock: DateTime<Utc>,
}

/// Puts the report together from its parts. The log names those the system did not tell.
pub(super) fn assemble(
    sender: Sender<'_>,
    hostname: Option<&str>,
    metrics: BasicInfrastructureMetrics,
    mut processes: Vec<ServerProcess>,
    watched: Option<&WatchedProcesses>,
    problems: &ProblemLog,
) -> ServerMonitorReport {
    processes.sort_by(|a, b| {
        b.cpu_percent
            .total_cmp(&a.cpu_percent)
            .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    // A server always runs some: none means that they could not be read, not that all have stopped.
    let processes = (!processes.is_empty())
        .then(|| select_top_and_watched_processes(processes, watched, MAX_REPORTED_PROCESSES));
    for (part, missing) in [
        ("the usage of the processors", metrics.cpu_metrics.is_none()),
        ("the memory", metrics.memory_metrics.is_none()),
        ("the disks", metrics.disk_metrics.is_none()),
        ("the network", metrics.network_metrics.is_none()),
        ("the load", metrics.load_metrics.is_none()),
        ("the processes", processes.is_none()),
    ] {
        let problem = missing.then(|| "the report is sent without it".to_string());
        problems.note(part, problem);
    }
    ServerMonitorReport {
        secret_key: sender.secret_key.to_string(),
        basic_infrastructure_metrics: metrics,
        request_received_at: sender.clock.to_rfc3339_opts(SecondsFormat::Millis, true),
        only_check_request_received_at: false,
        watched_processes: processes.as_ref().and(watched).cloned(),
        processes,
        hostname: hostname
            .filter(|name| !name.is_empty())
            .unwrap_or("unknown")
            .to_string(),
        agent_version: sender.agent_version.to_string(),
    }
}
