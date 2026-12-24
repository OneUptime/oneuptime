//! Everything that reports to OneUptime by itself: how long it may take until its next report comes
//! once OneUptime is back from an outage, and how long OneUptime waits for that (#18698). What needs
//! longer is called offline although it runs.
//!
//! All of these ask again until they are answered. Whoever reports at times of its own and sends
//! nothing twice, as a cron job, an e-mail or a device that pushes, is waited for by how long it
//! was silent: the tests of `ComesBack` in `ou-workers` go through those.

use std::path::Path;
use std::time::Duration;

use chrono::Duration as ChronoDuration;
use ou_agent::host::{DEFAULT_HOST_REPORT_INTERVAL, LONGEST_PAUSE};
use ou_agent::resource_ai::ResourceAiConfig;
use ou_config::EnvSource;
use ou_probe::daemon::ALIVE_INTERVAL;
use ou_probe::LONGEST_REGISTRATION_WAIT;
use ou_runbook::runner_runtime::{DEFAULT_HEARTBEAT_INTERVAL_MS, MAX_POLL_BACKOFF_MS};
use ou_workers::receiving_coverage::ComesBack;

use crate::support::TestResult;

/// What the agent and the probe of this repository say as their release.
const THIS_RELEASE: &str = env!("CARGO_PKG_VERSION");

/// Who reports, how long that takes at most, and how OneUptime waits for it.
type Reporter = (String, Duration, ComesBack);

/// The agents that are a set-up OpenTelemetry collector, by a part of the path of their files.
const COLLECTORS: [&str; 12] = [
    "agents/CephAgent",
    "agents/DatabaseAgent",
    "agents/DockerAgent",
    "agents/DockerSwarmAgent",
    "agents/OpenStackAgent",
    "agents/PodmanAgent",
    "agents/ProxmoxAgent",
    "agents/StorageArrayAgent",
    "agents/VMwareAgent",
    "agents/XcpNgAgent",
    "HelmChart/Public/kubernetes-agent/templates",
    "rust/crates/ou-ingest/src/host_collector/defaults",
];

/// The collectors, by the file that sets each up. One waits for its `max_interval` between two
/// tries, and for up to half as long again, which it adds at random.
fn collectors() -> TestResult<Vec<Reporter>> {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut reporters = Vec::new();
    for part in COLLECTORS {
        let found_before = reporters.len();
        let mut folders = vec![repository.join(part)];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder)? {
                let path = entry?.path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                if path.extension().is_none_or(|kind| kind != "yaml") {
                    continue;
                }
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let file = format!("{part}: {name}");
                for retry in std::fs::read_to_string(&path)?
                    .split("retry_on_failure:")
                    .skip(1)
                {
                    let longest: u64 = retry
                        .split_once("max_interval: ")
                        .and_then(|(_, longest)| longest.split_once('s'))
                        .ok_or_else(|| format!("{file} does not say how long it waits"))?
                        .0
                        .parse()?;
                    let pause = Duration::from_secs(longest) * 3 / 2;
                    reporters.push((file.clone(), pause, ComesBack::SOON));
                }
            }
        }
        assert!(reporters.len() > found_before, "{part} has no collector");
    }
    Ok(reporters)
}

#[test]
fn whoever_reports_by_itself_is_back_before_oneuptime_takes_it_for_silent() -> TestResult {
    let secs = Duration::from_secs;
    let this_one = ComesBack::of_release(Some(THIS_RELEASE));
    let before = ComesBack::of_release(Some("18.7.6"));
    let ai_agent = ResourceAiConfig::from_env(&EnvSource::from_pairs([("NAME", "none")]), None);
    // The agent of the releases before 18.8 pauses for five minutes, then waits for its next turn,
    // and a request may hang before all that. A probe of these waits for as long to register.
    let old_agent = secs(300 + 30 + 20);
    let old_probe = secs(300 + 45);
    let named = [
        (
            "the infrastructure agent",
            LONGEST_PAUSE + DEFAULT_HOST_REPORT_INTERVAL,
            this_one,
        ),
        ("the infrastructure agent of 18.7.6", old_agent, before),
        (
            "an infrastructure agent that does not say its release",
            old_agent,
            ComesBack::of_release(None),
        ),
        ("a probe", ALIVE_INTERVAL, this_one),
        (
            "a probe that was started in the outage",
            LONGEST_REGISTRATION_WAIT,
            this_one,
        ),
        ("one of 18.7.6 that was", old_probe, before),
        ("an AI agent", ai_agent.heartbeat_interval, ComesBack::SOON),
        (
            "a Runner",
            Duration::from_millis(DEFAULT_HEARTBEAT_INTERVAL_MS.max(MAX_POLL_BACKOFF_MS)),
            ComesBack::SOON,
        ),
    ];
    let named = named.map(|(who, pause, comes_back)| (who.to_string(), pause, comes_back));
    for (who, pause, comes_back) in named.into_iter().chain(collectors()?) {
        let ComesBack::Within(waited_for) = comes_back else {
            return Err(format!("{who} asks until it is answered").into());
        };
        let pause = ChronoDuration::from_std(pause)?;
        assert!(
            pause < waited_for,
            "{who} may need {pause}, and is waited for {waited_for}"
        );
    }
    Ok(())
}
