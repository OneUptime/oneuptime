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
use crate::preflight_checks::{daemon_proxy_findings, disk_at, DiskInfo};
use crate::runner::{Command, Finished, Runner};

/// What the databases need beside the images while those download.
const ROOM_FOR_DATABASES_BYTES: u64 = 2_000_000_000;

/// What git writes for one more release: about 200 MB of objects, and the
/// files that changed.
const ROOM_FOR_FILES_BYTES: u64 = 500_000_000;

/// Where the first look at the disk leaves things when it stops an update.
const NOTHING_CHANGED: &str = "Nothing was updated or restarted, and the checkout is where it was.";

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

/// `checkBeforeUpdate`, before git fetches the release: whether its images
/// have room, and its files on the disk the checkout is on. `false`, once it
/// has said what to do, stops the update.
pub(crate) fn has_room_for_release(
    install: &Install,
    runner: &dyn Runner,
    command: &str,
    console: &mut Console<'_>,
) -> bool {
    if is_on(install, SKIP_DISK_CHECK_SETTING) {
        return true;
    }
    let folder = install.folder.display().to_string();
    let checkout = disk_at(runner, &folder);
    if !has_room_for_images(
        install,
        runner,
        command,
        NOTHING_CHANGED,
        checkout.as_ref(),
        console,
    ) {
        return false;
    }
    match checkout.map(|disk| disk.free_bytes) {
        Some(free) if free < ROOM_FOR_FILES_BYTES => {
            console.say(&format!(
                "  {STOP} Only {} is free at {folder}, where this checkout is, and a release's files take about {}: free up that much, then run {command} again. {NOTHING_CHANGED}",
                gigabytes(free),
                gigabytes(ROOM_FOR_FILES_BYTES),
            ));
            say_update_anyway(command, console);
            false
        }
        _ => true,
    }
}

/// `hasRoomToPull`: whether the images still have room just before they are
/// pulled, as the backup since the first look took some. `stands` says where
/// it leaves things when they do not.
pub(crate) fn has_room_to_pull(
    install: &Install,
    runner: &dyn Runner,
    command: &str,
    stands: &str,
    console: &mut Console<'_>,
) -> bool {
    is_on(install, SKIP_DISK_CHECK_SETTING)
        || has_room_for_images(install, runner, command, stands, None, console)
}

fn say_update_anyway(command: &str, console: &mut Console<'_>) {
    console.say(&format!(
        "    To update anyway: {SKIP_DISK_CHECK_SETTING}=true {command}"
    ));
}

/// Whether the disk where Docker keeps its images has room for the next
/// release's, which take about as much as those that run now, and for its
/// files when git is about to write them on the same disk, `checkout`. What
/// Docker does not say stops nothing.
fn has_room_for_images(
    install: &Install,
    runner: &dyn Runner,
    command: &str,
    stands: &str,
    checkout: Option<&DiskInfo>,
    console: &mut Console<'_>,
) -> bool {
    let Some(size) = size_of_own_images(install, runner) else {
        return true;
    };
    let info = docker(install, runner, &["info", "--format", "{{.DockerRootDir}}"]);
    let root = info.stdout.trim();
    let Some(disk) = disk_at(runner, root) else {
        return true;
    };
    let is_same = checkout.is_some_and(|checkout| checkout.device == disk.device);
    let files = if is_same { ROOM_FOR_FILES_BYTES } else { 0 };
    let needed = size + files + ROOM_FOR_DATABASES_BYTES;
    if disk.free_bytes >= needed {
        return true;
    }
    let its_files = if is_same {
        format!(" its files {},", gigabytes(files))
    } else {
        String::new()
    };
    console.say(&format!(
        "  {STOP} Only {} is free at {root}, where Docker keeps its images. The new release's images take about {}, as the ones that run now do,{its_files} and the databases need {} besides while they download: free up {}, then run {command} again. npm run cleanup, or docker image prune --all, removes the images that no container uses. {stands}",
        gigabytes(disk.free_bytes),
        gigabytes(size),
        gigabytes(ROOM_FOR_DATABASES_BYTES),
        gigabytes((needed - disk.free_bytes).max(100_000_000)),
    ));
    say_update_anyway(command, console);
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
