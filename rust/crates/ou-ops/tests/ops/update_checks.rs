//! What `oneuptime update` looks at besides the backup, as `npm run update`
//! and the `npm start` after it do (#18707): that git has the release, room
//! for its images, what the old queues still hold, containers of services that
//! are off now, and that OneUptime answers at the end.

use std::fs;
use std::path::Path;

use ou_ops::in_container::APP_ANSWER_MARK;
use ou_ops::runner::Finished;
use ou_ops::update::{run as run_update, UpdateArgs};
use serde_json::json;

use crate::common::{closed_port, oneuptime_that_answers, Terminal, TestResult};
use crate::world::{context, failed, ok, World};

const QUEUES_SCRIPT: &str = "Scripts/Install/NodeQueuesInAppContainer.js";
const MARK: &str = "oneuptime-queues-answer:";

fn runs(version: &str) -> Finished {
    ok(&format!(
        "[{{\"State\":{{\"Running\":true}},\"Config\":{{\"Env\":[\"APP_VERSION={version}\"]}}}}]\n"
    ))
}

/// An install in a git checkout, with `settings` and an empty script that asks for the queues.
fn install(settings: &str) -> Result<tempfile::TempDir, std::io::Error> {
    let folder = tempfile::tempdir()?;
    let config = format!("HOST=example.com\nAPP_TAG=release\n{settings}");
    fs::write(folder.path().join("config.env"), config)?;
    fs::create_dir_all(folder.path().join("Scripts/Install"))?;
    fs::write(folder.path().join(QUEUES_SCRIPT), "ask()")?;
    Ok(folder)
}

/// `oneuptime update --to 19.1.0`, answering `input`: its exit code, and what it said and warned of.
async fn update(world: &World, folder: &Path, input: &str) -> (i32, String) {
    let mut terminal = Terminal::answering(input);
    let args = UpdateArgs {
        folder: folder.to_path_buf(),
        to: Some("19.1.0".to_string()),
        ..UpdateArgs::default()
    };
    let code = run_update(&args, &context(world, &[]), &mut terminal.console()).await;
    (code, terminal.said() + &terminal.warned())
}

/// `ONEUPTIME_HTTP_PORT` of a OneUptime that answers, on a server whose own checks one test asks for.
async fn answering() -> Result<String, std::io::Error> {
    Ok(format!(
        "ONEUPTIME_HTTP_PORT={}\nONEUPTIME_SKIP_PREFLIGHT=true\n",
        oneuptime_that_answers().await?
    ))
}

#[tokio::test]
async fn a_release_git_does_not_have_stops_the_update_before_the_backup() -> TestResult {
    let folder = install("ONEUPTIME_RUN_BACKUP=true\n")?;
    let world = World::with(&[
        ("docker inspect", runs("19.0.0")),
        ("fetch --tags", failed(1, "no network")),
        ("refs/tags/", failed(1, "")),
    ]);
    let (code, said) = update(&world, folder.path(), "").await;
    assert_eq!(code, 1, "{said}");
    assert!(
        said.contains("! git fetch --tags failed, so only the releases this checkout already has can be picked."),
        "{said}"
    );
    assert!(
        said.contains("✗ This checkout has no release 19.1.0"),
        "{said}"
    );
    for command in ["pg_dump", "git checkout", "compose pull", "compose up"] {
        assert_eq!(world.ran(command), 0, "{command}");
    }
    Ok(())
}

fn disk(device: &str, free_kib: u64) -> Finished {
    ok(&format!(
        "Filesystem 1024-blocks Used Available Capacity Mounted\n{device} 100000000 1 {free_kib} 1% /\n"
    ))
}

/// A server that runs 3.5 GB of OneUptime's images, with these answers.
fn with_images(answers: &[(&str, Finished)]) -> World {
    let id = "ab".repeat(32);
    let images = format!(
        r#"[{{"Id":"sha256:{id}","Size":3000000000,"RepoTags":["oneuptime/app:19.0.0"]}},
            {{"Id":"sha256:{id}","Size":500000000,"RepoTags":["registry.example.com/oneuptime/probe:19.0.0"],"Config":{{"Labels":{{"org.opencontainers.image.vendor":"OneUptime"}}}}}},
            {{"Id":"sha256:{id}","Size":9000000000,"RepoTags":["postgres:17"]}}]"#
    );
    let mut all = answers.to_vec();
    all.extend([
        (
            "docker inspect --format {{.Image}}",
            ok(&format!("sha256:{id}\n")),
        ),
        ("docker inspect", runs("19.0.0")),
        ("docker image inspect", ok(&images)),
        ("ps --all --quiet", ok(&format!("{id}\n"))),
        ("DockerRootDir", ok("/var/lib/docker\n")),
    ]);
    World::with(&all)
}

/// What the images that run now take, 2 GB for the databases and the
/// release's files have to be free, before git fetches anything (#20761).
#[tokio::test]
async fn an_update_without_room_for_the_release_changes_nothing() -> TestResult {
    let world =
        |free_kib: u64| with_images(&[("df -Pk -- /var/lib/docker", disk("/dev/sda1", free_kib))]);
    let folder = install(&format!(
        "ONEUPTIME_RUN_BACKUP=true\n{}",
        answering().await?
    ))?;
    let small = world(4_000_000);
    let (code, said) = update(&small, folder.path(), "").await;
    assert_eq!(code, 1, "{said}");
    assert!(
        said.contains("✗ Only 4.1 GB is free at /var/lib/docker, where Docker keeps its images. The new release's images take about 3.5 GB, as the ones that run now do, its files 0.5 GB, and the databases need 2 GB besides while they download: free up 1.9 GB, then run oneuptime update again."),
        "{said}"
    );
    assert!(said.contains("ONEUPTIME_SKIP_DISK_CHECK=true oneuptime update"));
    for command in [
        "fetch",
        "ls-remote",
        "pg_dump",
        "git checkout",
        "compose pull",
    ] {
        assert_eq!(small.ran(command), 0, "{command}");
    }

    let folder = install(&answering().await?)?;
    let (code, said) = update(&world(6_000_000), folder.path(), "").await;
    assert_eq!(code, 0, "{said}");
    let folder = install(&format!(
        "ONEUPTIME_SKIP_DISK_CHECK=true\n{}",
        answering().await?
    ))?;
    let (code, said) = update(&world(4_000_000), folder.path(), "").await;
    assert_eq!(code, 0, "{said}");
    Ok(())
}

/// The release's files need room where the checkout is, and its images once
/// more when the backup is made.
#[tokio::test]
async fn an_update_looks_at_the_checkouts_disk_and_at_dockers_again_before_it_pulls() -> TestResult
{
    let folder = install(&answering().await?)?;
    let here = folder.path().display().to_string();
    let of_the_checkout = format!("df -Pk -- {here}");
    let full = with_images(&[
        (of_the_checkout.as_str(), disk("/dev/sdb1", 300_000)),
        ("df -Pk -- /var/lib/docker", disk("/dev/sda1", 5_500_000)),
    ]);
    let (code, said) = update(&full, folder.path(), "").await;
    assert_eq!(code, 1, "{said}");
    assert!(
        said.contains(&format!("✗ Only 0.3 GB is free at {here}, where this checkout is, and a release's files take about 0.5 GB: free up that much, then run oneuptime update again. Nothing was updated or restarted")),
        "{said}"
    );
    assert_eq!(full.ran("fetch") + full.ran("ls-remote"), 0);

    // 5.6 GB are enough for the images and the databases, on a disk without the files, and 5.1 GB are not.
    let filled = with_images(&[
        (of_the_checkout.as_str(), disk("/dev/sdb1", 600_000)),
        ("#2 df -Pk -- /var/lib/docker", disk("/dev/sda1", 5_000_000)),
        ("df -Pk -- /var/lib/docker", disk("/dev/sda1", 5_500_000)),
    ]);
    let (code, said) = update(&filled, folder.path(), "").await;
    assert_eq!(code, 1, "{said}");
    assert!(
        said.contains("free up 0.4 GB, then run oneuptime update again. npm run cleanup, or docker image prune --all, removes the images that no container uses. The release that ran still runs; this folder's files and config.env are the new release's now."),
        "{said}"
    );
    assert_eq!(filled.ran("compose pull"), 0);
    Ok(())
}

/// `docker compose config` with an app that reaches the Valkey at `host`.
fn config(host: &str) -> Finished {
    ok(&format!(
        r#"{{"name":"oneuptime","services":{{"app":{{"environment":{{"VALKEY_HOST":"{host}"}}}},"postgres":{{}}}}}}"#
    ))
}

/// A release from before 19.0 gets two minutes for its queued jobs; what the
/// new release does not do is said, and left behind only with a yes.
#[tokio::test]
async fn the_queues_of_a_release_from_before_19_0_are_waited_for() -> TestResult {
    let queued = |jobs: &str| {
        ok(&format!(
            "a line\n{MARK}{{\"queues\":{jobs},\"isSeparate\":false}}\n"
        ))
    };
    let world = |first: Finished, then: Finished, host: &str| {
        World::with(&[
            ("docker inspect", runs("18.7.6")),
            ("node -e ask() 0", first),
            ("node -e ask() 120", then),
            ("config --format json", config(host)),
        ])
    };
    let still = "! OneUptime still has 4 queued jobs (Notification 1 and Telemetry 3). Waiting up to 2 minutes";
    let some = r#"{"Notification":1,"Telemetry":3}"#;

    let folder = install(&answering().await?)?;
    let done = world(queued(some), queued("{}"), "valkey");
    let (code, said) = update(&done, folder.path(), "").await;
    assert_eq!(code, 0, "{said}");
    assert!(said.contains(still), "{said}");
    assert!(said.contains("✓ OneUptime has no queued jobs left to do."));

    let folder = install(&answering().await?)?;
    let left = world(queued(some), queued(some), "valkey");
    let (code, said) = update(&left, folder.path(), "n\n").await;
    assert_eq!(code, 1, "{said}");
    for line in [
        "✓ The new release goes on with 3 queued jobs (Telemetry 3).",
        "! The new release does not do 1 queued job (Notification 1): messages they were to send are not sent",
        "✗ Stopped before the new release was started",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
    assert_eq!(left.ran("compose up --remove-orphans"), 0);

    // No Valkey that the new release reads; no terminal to ask at.
    let folder = install(&answering().await?)?;
    let unread = world(queued(some), queued(some), "");
    let (code, said) = update(&unread, folder.path(), "").await;
    assert_eq!(code, 0, "{said}");
    assert!(
        said.contains(
            "! The new release does not do 4 queued jobs (Notification 1 and Telemetry 3)"
        ),
        "{said}"
    );
    assert!(said.contains("With VALKEY_HOST empty in config.env it does not read the old queues"));

    // This server keeps its jobs in PostgreSQL, and is not asked.
    let folder = install(&answering().await?)?;
    let rust = World::with(&[("docker inspect", runs("19.0.0"))]);
    let (code, said) = update(&rust, folder.path(), "").await;
    assert_eq!(code, 0, "{said}");
    assert_eq!(rust.ran("node -e"), 0);
    Ok(())
}

/// The release starts with its own script, beside the one that serves (#20787).
/// When it does not get ready, the script has said why, and the update fails.
#[tokio::test]
async fn the_release_starts_beside_the_one_that_serves() -> TestResult {
    let start = "sh Scripts/Install/StartBeside.sh docker compose up --remove-orphans -d";
    for (started, exit, last) in [
        (ok(""), 0, "✓ OneUptime is up: every part of it answers"),
        (
            failed(1, ""),
            1,
            "✗ The release did not start as it should (exit 1). Run oneuptime doctor to inspect.",
        ),
    ] {
        let folder = install(&answering().await?)?;
        fs::write(folder.path().join("Scripts/Install/StartBeside.sh"), "")?;
        let world = World::with(&[
            ("docker inspect", runs("19.0.0")),
            ("StartBeside.sh", started),
        ]);
        let (code, said) = update(&world, folder.path(), "").await;
        assert_eq!(code, exit, "{said}");
        assert!(said.contains(last), "{said}");
        let seen = world.seen.borrow();
        let ups: Vec<&String> = seen
            .iter()
            .filter(|command| command.contains("compose up"))
            .collect();
        assert_eq!(ups, [start]);
    }
    Ok(())
}

/// The container of a service that Compose no longer starts goes before the
/// release starts. The bundled Valkey's goes once the release runs without it
/// and has taken over what it holds, and stays, with the reason, until then or
/// while a service reaches it.
#[tokio::test]
async fn containers_of_services_that_are_off_now_are_taken_away() -> TestResult {
    let (app, valkey, old) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
    let listed = format!("{app} app\n{valkey} valkey\n{old} old-worker\n");
    let world = |host: &str, left: &str, removed: Finished| {
        World::with(&[
            ("docker inspect", runs("19.0.0")),
            ("config --format json", config(host)),
            ("label=com.docker.compose.project=oneuptime", ok(&listed)),
            (
                "in-container doctor",
                ok(&format!(
                    "{APP_ANSWER_MARK}{}\n",
                    json!({ "status": 200, "body": left })
                )),
            ),
            ("docker rm", removed),
        ])
    };

    let folder = install(&answering().await?)?;
    let off = world("", r#"{"leftInValkey":[]}"#, ok(""));
    let (code, said) = update(&off, folder.path(), "").await;
    assert_eq!(code, 0, "{said}");
    for line in [
        "✓ Stopped and removed the old-worker container: with config.env's settings, Compose no longer starts that service, and would have left it running. Its volumes stay.",
        "✓ Stopped and removed the valkey container: OneUptime runs without Valkey now, and has taken over what it held. Its volumes stay.",
    ] {
        assert!(said.contains(line), "{line}\nis not in\n{said}");
    }
    let seen = off.seen.borrow().clone();
    let at = |part: String| seen.iter().position(|command| command.contains(&part));
    let up = at("compose up --remove-orphans".to_string());
    assert!(at(format!("docker rm {old}")) < up, "{seen:#?}");
    assert!(up < at(format!("docker stop {valkey}")), "{seen:#?}");
    assert!(
        at(format!("docker stop {valkey}")) < at(format!("docker rm {valkey}")),
        "{seen:#?}"
    );

    // What it still holds, and a release that does not say.
    for (left, why) in [
        (
            r#"{"leftInValkey":["queues","values"]}"#,
            "has not taken over all it holds yet (records such as approvals and webhooks, and queued jobs)",
        ),
        (
            r#"{"leftInValkey":["queues"]}"#,
            "has not taken over all it holds yet (queued jobs)",
        ),
        (
            r#"{"status":"ok"}"#,
            "did not say whether it has taken over what it holds",
        ),
    ] {
        let folder = install(&answering().await?)?;
        let holds = world("", left, ok(""));
        let (code, said) = update(&holds, folder.path(), "").await;
        assert_eq!(code, 0, "{said}");
        assert_eq!(holds.ran(&valkey), 0, "{left}");
        let line = format!("! Left the valkey container as it is: OneUptime runs without Valkey now, but {why}. Do not remove it: run npm start in a few minutes, which removes it once OneUptime has.");
        assert!(said.contains(&line), "{line}\nis not in\n{said}");
    }

    let folder = install(&answering().await?)?;
    let reached = world("valkey", r#"{"leftInValkey":[]}"#, failed(1, "device busy"));
    let (code, said) = update(&reached, folder.path(), "").await;
    assert_eq!(code, 0, "{said}");
    assert_eq!(reached.ran(&valkey), 0);
    assert!(
        said.contains("! Could not stop and remove the old-worker container, whose service Compose no longer starts with config.env's settings: device busy."),
        "{said}"
    );
    assert!(
        said.contains("! Left the valkey container running: Compose no longer starts it with config.env's settings, but the app service still reaches Valkey there (VALKEY_HOST=valkey)"),
        "{said}"
    );
    Ok(())
}

#[tokio::test]
async fn an_update_is_complete_only_when_oneuptime_answers() -> TestResult {
    let world = || World::with(&[("docker inspect", runs("19.0.0"))]);
    let folder = install(&answering().await?)?;
    let (code, said) = update(&world(), folder.path(), "").await;
    assert_eq!(code, 0, "{said}");
    assert!(said.contains("✓ OneUptime is up: every part of it answers at http://127.0.0.1:"));
    assert!(said.contains("✓ OneUptime update complete (19.1.0)."));

    let port = closed_port().await?;
    let folder = install(&format!(
        "ONEUPTIME_HTTP_PORT=127.0.0.1:{port}\nONEUPTIME_SKIP_PREFLIGHT=true\n"
    ))?;
    let (code, said) = update(&world(), folder.path(), "").await;
    assert_eq!(code, 1, "{said}");
    assert!(
        said.contains(&format!("✗ The app does not answer at http://127.0.0.1:{port}/ (connection refused). Run oneuptime doctor to see why, and how to fix it.")),
        "{said}"
    );
    assert!(!said.contains("update complete"), "{said}");
    Ok(())
}

/// A new release brings settings of its own: they get this install's values, as `npm start` gives
/// them, once its images are here and before it starts.
#[tokio::test]
async fn config_env_has_what_the_new_release_wants_before_it_starts() -> TestResult {
    let port = oneuptime_that_answers().await?.replace("127.0.0.1:", "");
    let folder = tempfile::tempdir()?;
    let config = folder.path().join("config.env");
    let placeholder = "please-change-this-to-random-value";
    fs::write(
        folder.path().join("config.example.env"),
        format!("HOST=localhost\nGLOBAL_RUNNER_KEY={placeholder}\nGLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost\n"),
    )?;
    let world = |compose: Finished| {
        World::with(&[
            ("docker inspect", runs("19.0.0")),
            (
                "MemTotal",
                ok("27.1.1|16000000000|/var/lib/docker|host|[]\n"),
            ),
            ("compose version", compose),
        ])
    };
    let missing = || failed(1, "docker: 'compose' is not a docker command.");
    let settings = format!(
        "HOST=localhost\nAPP_TAG=release\nONEUPTIME_HTTP_PORT={port}\nTRUSTED_PROXY_HOPS=2\n"
    );

    // A server the new release cannot run on is said while the old one still runs.
    fs::write(&config, &settings)?;
    let old = world(missing());
    let (code, said) = update(&old, folder.path(), "").await;
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("✗ Docker Compose v2 is missing"), "{said}");
    assert!(said.contains("Nothing was restarted: the release that ran still runs. Fix what is marked ✗, then run oneuptime update again"), "{said}");
    assert_eq!(old.ran("compose pull"), 1);
    assert_eq!(old.ran("compose up"), 0);

    for (compose, skip) in [
        (ok("v2.29.1\n"), ""),
        (missing(), "ONEUPTIME_SKIP_PREFLIGHT=true\n"),
    ] {
        fs::write(&config, format!("{settings}{skip}"))?;
        let world = world(compose);
        let (code, said) = update(&world, folder.path(), "").await;
        assert_eq!(code, 0, "{said}");
        assert_eq!(
            said.contains("Not checking this server before OneUptime starts"),
            !skip.is_empty(),
            "{said}"
        );
        for line in [
            format!("✓ Pointed the bundled probe at the ingress: GLOBAL_PROBE_1_ONEUPTIME_URL is now http://localhost:{port} in config.env."),
            format!("! config.env sets TRUSTED_PROXY_HOPS=2, so OneUptime takes each visitor's address from what your proxy writes, which holds only while that proxy is the one way in. ONEUPTIME_HTTP_PORT={port} publishes OneUptime on every address of this server, around the proxy."),
        ] {
            assert!(said.contains(&line), "{line}\nis not in\n{said}");
        }
        let written = fs::read_to_string(&config)?;
        assert!(written.contains("GLOBAL_RUNNER_KEY="), "{written}");
        assert!(!written.contains(placeholder), "{written}");
        let seen = world.seen.borrow();
        let at = |part: &str| seen.iter().position(|command| command.contains(part));
        assert!(at("compose pull") < at("compose up"), "{seen:#?}");
        if skip.is_empty() {
            assert!(at("compose pull") < at("MemTotal"), "{seen:#?}");
            assert!(at("MemTotal") < at("compose up"), "{seen:#?}");
        }
    }
    Ok(())
}
