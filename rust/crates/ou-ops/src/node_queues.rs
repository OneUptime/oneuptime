//! What `oneuptime update` lets a release from before 18.8 do before the new
//! one takes its place, as npm start does (`WaitForNodeQueues.js`): the jobs in
//! its queues.

use std::collections::BTreeMap;
use std::fs;
use std::time::Duration;

use serde::Deserialize;

use crate::console::{listed, Console, OK, STOP, WARN};
use crate::init::preflight::rendered_compose_config;
use crate::install::Install;
use crate::runner::Runner;
use crate::turned_off_services::VALKEY_HOST_SETTINGS;

/// Asks a release from before 18.8, in its app container, for its queues.
const QUEUES_SCRIPT: &str = "Scripts/Install/NodeQueuesInAppContainer.js";
const QUEUES_ANSWER_MARK: &str = "oneuptime-queues-answer:";
/// How long the update waits for the queued jobs, and for the answer besides.
const WAIT_SECONDS: u64 = 120;
const ANSWERS_WITHIN_SECONDS: u64 = 60;
/// The old queues that the new release reads and does itself.
const QUEUES_TAKEN_OVER: [&str; 4] = [
    "AuditLogWrite",
    "RecordCreatedFollowUp",
    "Telemetry",
    "Workflow",
];

/// What is queued: the jobs of each queue that has any, and whether they are
/// in a Valkey of their own (`VALKEY_QUEUE_HOST`).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Queues {
    queues: BTreeMap<String, u64>,
    is_separate: bool,
    error: Option<String>,
}

impl Queues {
    /// Asks the app for its queues, once it had `wait` seconds to empty them.
    /// `None` when it is no release from before 18.8, or does not run.
    fn ask(install: &Install, runner: &dyn Runner, script: &str, wait: u64) -> Option<Self> {
        let mut command = crate::compose::compose(
            &install.folder,
            &install.env,
            &["exec", "-T", "app", "node", "-e", script].map(str::to_string),
        );
        command.args.push(wait.to_string());
        let said = runner.run(&command.timeout(Duration::from_secs(wait + ANSWERS_WITHIN_SECONDS)));
        let answer = said
            .stdout
            .lines()
            .rev()
            .find_map(|line| line.trim().strip_prefix(QUEUES_ANSWER_MARK))?;
        Some(serde_json::from_str(answer).unwrap_or_else(|_| Self {
            error: Some("its answer could not be read".to_string()),
            ..Self::default()
        }))
    }

    /// `12 queued jobs (Telemetry 11 and Workflow 1)` of the queues `is_meant` takes.
    fn described(&self, is_meant: impl Fn(&str) -> bool) -> Option<String> {
        let meant: Vec<(&String, &u64)> = self
            .queues
            .iter()
            .filter(|(name, count)| **count > 0 && is_meant(name))
            .collect();
        let count: u64 = meant.iter().map(|(_, count)| **count).sum();
        let names: Vec<String> = meant
            .iter()
            .map(|(name, count)| format!("{name} {count}"))
            .collect();
        (count > 0).then(|| {
            let jobs = if count == 1 { "job" } else { "jobs" };
            format!("{count} queued {jobs} ({})", listed(&names))
        })
    }
}

/// Whether the new release's app reads the Valkey the old queues are in.
fn reaches_valkey(install: &Install, runner: &dyn Runner) -> bool {
    let config = rendered_compose_config(runner, &install.folder, &install.env);
    let environment = config
        .as_ref()
        .and_then(|config| config.pointer("/services/app/environment"));
    VALKEY_HOST_SETTINGS.iter().any(|setting| {
        environment
            .and_then(|environment| environment.get(*setting)?.as_str())
            .is_some_and(|host| !host.trim().is_empty())
    })
}

/// Gives a release from before 18.8 up to two minutes to do what its queues
/// hold, says what the new release goes on with and what it does not do, and
/// asks before that is left behind. `false` stops the update: the release
/// that runs goes on.
pub(crate) fn wait_for_node_queues(
    install: &Install,
    runner: &dyn Runner,
    console: &mut Console<'_>,
) -> bool {
    let unseen = |console: &mut Console<'_>, why: &str| {
        console.say(&format!("  {WARN} Could not see whether OneUptime has queued jobs left to do: {why}. Going on: the new release does not do every one of them."));
        true
    };
    let Ok(script) = fs::read_to_string(install.folder.join(QUEUES_SCRIPT)) else {
        return unseen(
            console,
            &format!("{QUEUES_SCRIPT}, which asks it, is not in this folder"),
        );
    };
    let Some(mut left) = Queues::ask(install, runner, &script, 0) else {
        return true;
    };
    let queued = left.described(|_| true).filter(|_| left.error.is_none());
    if let Some(queued) = queued {
        console.say(&format!("  {WARN} OneUptime still has {queued}. Waiting up to 2 minutes for it to do them before the new release replaces it."));
        left = Queues::ask(install, runner, &script, WAIT_SECONDS).unwrap_or_else(|| Queues {
            error: Some("it stopped".to_string()),
            ..Queues::default()
        });
    }
    if let Some(error) = &left.error {
        return unseen(console, error);
    }
    if left.described(|_| true).is_none() {
        console.say(&format!("  {OK} OneUptime has no queued jobs left to do."));
        return true;
    }
    let is_read = !left.is_separate && reaches_valkey(install, runner);
    let is_taken_over = |name: &str| is_read && QUEUES_TAKEN_OVER.contains(&name);
    if let Some(queued) = left.described(is_taken_over) {
        console.say(&format!("  {OK} The new release goes on with {queued}."));
    }
    let Some(lost) = left.described(|name| !is_taken_over(name)) else {
        return true;
    };
    let why = if is_read {
        ""
    } else if left.is_separate {
        " It does not read the Valkey VALKEY_QUEUE_HOST names."
    } else {
        " With VALKEY_HOST empty in config.env it does not read the old queues: set it to the Valkey OneUptime uses now for this update, and the new release goes on with telemetry, workflow runs and what follows a new incident or alert."
    };
    console.say(&format!("  {WARN} The new release does not do {lost}: messages they were to send are not sent, and data they were to save is not saved.{why}"));
    let answer = console
        .ask("Go on with the update? [Y/n]: ")
        .unwrap_or_default();
    if ["", "y", "yes"].contains(&answer.trim().to_ascii_lowercase().as_str()) {
        return true;
    }
    console.say(&format!("  {STOP} Stopped before the new release was started: the release that runs goes on with its jobs. Run oneuptime update to look again and go on with the update."));
    false
}
