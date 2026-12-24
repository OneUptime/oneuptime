//! What `oneuptime update` and `oneuptime rollback` look at before they
//! change anything, as the npm scripts do: whether the disk has room for the
//! new images (`OldImages.js`), and whether Docker can pull them
//! (`PullImages.js`).

use std::collections::BTreeSet;

use serde_json::Value;

use crate::console::{Console, STOP, WARN};
use crate::doctor::config_checks::image_registry_findings;
use crate::doctor::finding::Level;
use crate::init::preflight::gigabytes;
use crate::install::Install;
use crate::preflight_checks::{daemon_proxy_findings, disk_at};
use crate::runner::{Command, Finished, Runner};

/// What the databases need beside the images while those download.
const ROOM_FOR_DATABASES_BYTES: u64 = 2_000_000_000;

const SKIP_DISK_CHECK_SETTING: &str = "ONEUPTIME_SKIP_DISK_CHECK";
const SKIP_PREFLIGHT_SETTING: &str = "ONEUPTIME_SKIP_PREFLIGHT";

fn is_on(install: &Install, name: &str) -> bool {
    let value = install.env.or(name, "").trim().to_ascii_lowercase();
    ["true", "1", "yes"].contains(&value.as_str())
}

/// `docker <args>` with config.env's settings, which can say where Docker is.
pub(crate) fn docker(install: &Install, runner: &dyn Runner, args: &[&str]) -> Finished {
    runner.run(
        &Command::new("docker", args.iter().copied())
            .envs(&install.env.exported())
            .cwd(install.folder.clone()),
    )
}

/// The lines of `said` that are ids, each once.
fn ids_of(said: &str) -> BTreeSet<&str> {
    said.lines()
        .map(str::trim)
        .filter(|line| {
            let id = line.strip_prefix("sha256:").unwrap_or(line);
            (12..=64).contains(&id.len())
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .collect()
}

/// How big OneUptime's own images are that this install's containers run,
/// together; `None` when Docker does not say.
fn size_of_own_images(install: &Install, runner: &dyn Runner) -> Option<u64> {
    let listed = docker(install, runner, &["compose", "ps", "--all", "--quiet"]);
    let containers = ids_of(&listed.stdout);
    if !listed.succeeded() || containers.is_empty() {
        return None;
    }
    let mut args = vec!["inspect", "--format", "{{.Image}}"];
    args.extend(containers);
    let inspected = docker(install, runner, &args);
    let mut args = vec!["image", "inspect"];
    args.extend(ids_of(&inspected.stdout));
    if args.len() == 2 {
        return None;
    }
    let images: Vec<Value> =
        serde_json::from_str(&docker(install, runner, &args).stdout).unwrap_or_default();
    let is_own = |image: &&Value| {
        ["RepoTags", "RepoDigests"]
            .iter()
            .filter_map(|names| image.get(*names)?.as_array())
            .flatten()
            .filter_map(Value::as_str)
            .any(|name| name.starts_with("oneuptime/"))
            || image
                .pointer("/Config/Labels/org.opencontainers.image.vendor")
                .and_then(Value::as_str)
                == Some("OneUptime")
    };
    let size = images
        .iter()
        .filter(is_own)
        .filter_map(|image| image.get("Size")?.as_u64())
        .sum();
    (size > 0).then_some(size)
}

/// `checkBeforeUpdate`: whether the disk where Docker keeps its images has
/// room for the next release's, which take about as much as those that run
/// now. `false`, once it has said what to do, stops the update. What Docker
/// does not say stops nothing.
pub(crate) fn has_room_for_images(
    install: &Install,
    runner: &dyn Runner,
    command: &str,
    console: &mut Console<'_>,
) -> bool {
    if is_on(install, SKIP_DISK_CHECK_SETTING) {
        return true;
    }
    let Some(size) = size_of_own_images(install, runner) else {
        return true;
    };
    let info = docker(install, runner, &["info", "--format", "{{.DockerRootDir}}"]);
    let root = info.stdout.trim();
    let Some(free) = disk_at(runner, root).map(|disk| disk.free_bytes) else {
        return true;
    };
    let needed = size + ROOM_FOR_DATABASES_BYTES;
    if free >= needed {
        return true;
    }
    console.say(&format!(
        "  {STOP} Only {} is free at {root}, where Docker keeps its images. The new release's images take about {}, as the ones that run now do, and the databases need {} besides while they download: free up {}, then run {command} again. npm run cleanup, or docker image prune --all, removes the images that no container uses. Nothing was updated or restarted, and the checkout is where it was.",
        gigabytes(free),
        gigabytes(size),
        gigabytes(ROOM_FOR_DATABASES_BYTES),
        gigabytes((needed - free).max(100_000_000)),
    ));
    console.say(&format!(
        "    To update anyway: {SKIP_DISK_CHECK_SETTING}=true {command}"
    ));
    false
}

/// `checkBeforePull`: npm start's checks of what the pull needs, the Docker
/// daemon's proxy and `IMAGE_REGISTRY`. `false`, once it has said why, stops
/// what `command` does.
pub(crate) fn can_pull(
    install: &Install,
    runner: &dyn Runner,
    process: &std::collections::HashMap<String, String>,
    command: &str,
    console: &mut Console<'_>,
) -> bool {
    if is_on(install, SKIP_PREFLIGHT_SETTING) {
        return true;
    }
    let settings = install.env.config();
    let mut findings = daemon_proxy_findings(process, settings, Some(runner), command);
    findings.extend(image_registry_findings(settings));
    for finding in &findings {
        let mark = if finding.level == Level::Fix {
            STOP
        } else {
            WARN
        };
        console.say(&format!("  {mark} {}", finding.message));
    }
    if !findings.iter().any(|finding| finding.level == Level::Fix) {
        return true;
    }
    console.say(&format!(
        "    Nothing was updated or restarted, and the checkout is where it was. Fix what is marked {STOP}, then run {command} again. To run it without these checks: {SKIP_PREFLIGHT_SETTING}=true {command}"
    ));
    false
}
