use super::*;
use crate::resource_ai::{evaluate_resource_argv, MAX_POSTURE_STRING_LENGTH};
use crate::test_support::{write_script, LogCapture};
use serde_json::json;
use std::fs;
use std::os::unix::fs::symlink;

mod failed_commands;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const HOSTS_FILES: &str = "mnt:[4026531841]";
const CONTAINERS_FILES: &str = "mnt:[4026532770]";
const NSENTER_WORDS: &str = "--target 1 --mount --uts --ipc --net --pid --";

/// What a healthy host answers, as a branch of the stand-in for nsenter.
const HEALTHY: &str = r"
'uname -sr') echo 'Linux 6.8.0-45-generic' ;;
'systemctl --no-pager --version') echo 'systemd 255 (255.4-1ubuntu8.4)'; echo '+PAM +AUDIT' ;;
hostname | 'uname -n') echo web-host-1 ;;
";

/// A host that a test makes up: what `/proc` says, and which engine's marker is there.
struct MadeUp {
    files_of_pid_1: Option<&'static str>,
    own_files: Option<&'static str>,
    pid_1: &'static str,
    marker: Option<&'static str>,
    os_release: &'static str,
}

/// An agent in a container of Docker's that is set up as the README says.
const DOCKER: MadeUp = MadeUp {
    files_of_pid_1: Some(HOSTS_FILES),
    own_files: Some(CONTAINERS_FILES),
    pid_1: "systemd",
    marker: Some("docker"),
    os_release: "NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nID=ubuntu\n",
};

/// The same with `pid: host` left out: pid 1 is the container's own.
const DOCKER_WITHOUT_PID_HOST: MadeUp = MadeUp {
    files_of_pid_1: Some(CONTAINERS_FILES),
    pid_1: "tini",
    ..DOCKER
};

/// An agent that runs on the host itself.
const NO_CONTAINER: MadeUp = MadeUp {
    own_files: Some(HOSTS_FILES),
    marker: None,
    ..DOCKER
};

struct Host {
    dir: tempfile::TempDir,
    process: HostProcess,
}

impl Host {
    /// `made_up`, whose nsenter writes down how it was started and answers with `answers`,
    /// branches of a shell's `case`, before those of a healthy host.
    fn answering(made_up: &MadeUp, answers: &str) -> Result<Self, std::io::Error> {
        let dir = tempfile::tempdir()?;
        let at = |name: &str| dir.path().join(name);
        for process in ["1/ns", "1/root/etc", "self/ns", "4242"] {
            fs::create_dir_all(at("proc").join(process))?;
        }
        for (process, files) in [("1", made_up.files_of_pid_1), ("self", made_up.own_files)] {
            if let Some(files) = files {
                symlink(files, at("proc").join(process).join("ns/mnt"))?;
            }
        }
        fs::write(at("proc/1/comm"), format!("{}\n", made_up.pid_1))?;
        fs::write(at("proc/1/root/etc/os-release"), made_up.os_release)?;
        fs::write(
            at("proc/4242/stat"),
            "4242 (oneuptime-agent) S 1 4242 4242 0",
        )?;
        if let Some(marker) = made_up.marker {
            fs::write(at(marker), "")?;
        }
        let nsenter = at("nsenter");
        let started = at("started");
        write_script(
            &nsenter,
            &format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\nwhile [ \"$1\" != -- ]; do shift; done\nshift\ncase \"$*\" in{answers}{HEALTHY}*) echo \"ran $*\" ;;\nesac\n",
                started.display()
            ),
        )?;
        let process = HostProcess {
            nsenter,
            ..HostProcess::with_paths(at("proc"), at("docker"), at("podman"), 4242)
        };
        Ok(Self { dir, process })
    }

    fn new(made_up: &MadeUp) -> Result<Self, std::io::Error> {
        Self::answering(made_up, "\n")
    }

    /// The same, with its agent run by another user than root.
    fn run_by(mut self, uid: u32) -> Self {
        self.process.uid = Some(uid);
        self
    }

    /// The arguments of each start of nsenter, in order.
    fn started(&self) -> Vec<String> {
        let started = fs::read_to_string(self.dir.path().join("started"));
        started
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// What was started on the host, sorted.
    fn programs(&self) -> Vec<String> {
        let mut programs: Vec<String> = self
            .started()
            .iter()
            .map(|args| {
                let program = args.strip_prefix(NSENTER_WORDS).unwrap_or(args);
                program.trim().to_string()
            })
            .collect();
        programs.sort();
        programs
    }

    async fn run(&self, command: &str) -> Result<ResourceCommandExecutionResult, String> {
        Ok(self.process.open()?.run(&guarded(command)).await)
    }

    /// A look at it by the agent of `settings`, and what the log would say.
    async fn look(
        &self,
        settings: &[(&str, &str)],
        last_note: &Mutex<String>,
    ) -> (RawProbe, Option<(Level, String)>) {
        let env = EnvSource::from_pairs(settings.iter().copied());
        let mut config = ResourceAiConfig::from_env(&env, Some(AiResourceType::Host));
        if config.resource_identifier.is_empty() {
            config.adopt_resource_identifier("web-host-1");
        }
        look(
            &self.process,
            &config,
            &env,
            Duration::from_secs(20),
            last_note,
        )
        .await
    }

    /// The same, by an agent that no setting names.
    async fn seen(&self) -> RawProbe {
        self.look(&[], &Mutex::default()).await.0
    }
}

fn guarded(command: &str) -> GuardedCommand {
    let argv: Vec<String> = command.split_whitespace().map(str::to_string).collect();
    let policy = evaluate_resource_argv(AiResourceType::Host, &argv);
    GuardedCommand {
        resource_type: AiResourceType::Host,
        program: argv.first().cloned().unwrap_or_default(),
        args: argv.get(1..).unwrap_or_default().to_vec(),
        argv,
        tier: policy.tier,
        display_command: policy.display_command.clone(),
        policy,
        timeout_in_ms: 20_000,
    }
}

/// A branch that has nsenter fail with `complaint` for `command`.
fn failing(command: &str, complaint: &str, exit_code: i32) -> String {
    format!("\n{command}) echo '{complaint}' >&2; exit {exit_code} ;;")
}

fn detail<'a>(seen: &'a RawProbe, name: &str) -> Option<&'a Value> {
    let mut details = seen.details.iter();
    details.find(|(key, _)| key == name).map(|(_, value)| value)
}

const NOT_ROOT: &str = "this agent runs as uid 1000, and only root can enter the host's namespaces: run its container as root (user: \"0:0\") with privileged: true and pid: host.";
const NO_PID_HOST: &str = "pid 1 is this container's own init (tini), not the host's: the container was started without pid: host, so commands would run inside it. Set pid: host and recreate it.";

#[test]
fn a_host_is_opened_only_when_pid_1_is_the_hosts() -> TestResult {
    let opened = |made_up: &MadeUp| Host::new(made_up).map(|host| (host.process.open(), host));
    let refused =
        |made_up: &MadeUp| opened(made_up).map(|(programs, _)| programs.err().unwrap_or_default());

    // In a container with the host's processes, whichever engine runs it: through nsenter.
    for marker in [Some("docker"), Some("podman"), None] {
        let (programs, host) = opened(&MadeUp { marker, ..DOCKER })?;
        let nsenter = Some(host.process.nsenter.clone());
        assert_eq!(programs, Ok(HostPrograms { nsenter }), "{marker:?}");
    }
    // On the host itself, as they are.
    let (programs, _) = opened(&NO_CONTAINER)?;
    assert_eq!(programs, Ok(HostPrograms { nsenter: None }));

    // Without `pid: host`: known by the engine's marker, whatever pid 1 is called ...
    assert_eq!(refused(&DOCKER_WITHOUT_PID_HOST)?, NO_PID_HOST);
    for (marker, pid_1, named) in [("podman", "my-init", " (my-init)"), ("docker", "", "")] {
        let without = MadeUp {
            marker: Some(marker),
            pid_1,
            ..DOCKER_WITHOUT_PID_HOST
        };
        assert_eq!(refused(&without)?, NO_PID_HOST.replace(" (tini)", named));
    }
    // ... by a name that only a container's pid 1 has, where the engine leaves no marker ...
    for pid_1 in CONTAINER_INIT_NAMES {
        let without = MadeUp {
            marker: None,
            pid_1,
            ..DOCKER_WITHOUT_PID_HOST
        };
        let said = NO_PID_HOST.replace("(tini)", &format!("({pid_1})"));
        assert_eq!(refused(&without)?, said);
    }
    // ... or by the agent itself being pid 1.
    let mut alone = Host::new(&NO_CONTAINER)?;
    alone.process.self_pid = 1;
    assert!(alone.process.open().is_err());

    // Root alone enters a namespace, on the host itself too. A platform without users is judged
    // by /proc alone.
    for made_up in [&DOCKER, &DOCKER_WITHOUT_PID_HOST, &NO_CONTAINER] {
        let host = Host::new(made_up)?.run_by(1000);
        assert_eq!(host.process.open(), Err(NOT_ROOT.to_string()));
    }
    let mut without_users = Host::new(&DOCKER)?;
    without_users.process.uid = None;
    assert!(without_users.process.open().is_ok());
    Ok(())
}

#[test]
fn a_namespace_the_agent_cannot_read_is_never_taken_for_the_hosts() -> TestResult {
    let nothing_there = MadeUp {
        files_of_pid_1: None,
        ..DOCKER
    };
    assert_eq!(
        Host::new(&nothing_there)?.process.open(),
        Err("this agent cannot see /proc/1/ns/mnt (ENOENT): the Host AI agent only works on Linux, in a container started with pid: host and privileged: true.".to_string())
    );
    let own_unread = MadeUp {
        own_files: None,
        ..DOCKER
    };
    assert_eq!(
        Host::new(&own_unread)?.process.open(),
        Err("this agent could not read its own mount namespace (/proc/self/ns/mnt), so it cannot tell whether pid 1 is the host's init.".to_string())
    );
    // By the kernel's own numbers: EPERM, EACCES, ENOTDIR and EIO. The last has no name here, so
    // it is told in the C library's words: glibc's "Input/output error", or musl's "I/O error".
    let unreadable = format!(
        "this agent could not read /proc/1/ns/mnt ({}), so it cannot tell whether pid 1 is the host's init: run its container with privileged: true and pid: host.",
        io::Error::from_raw_os_error(5)
    );
    for (number, said) in [
        (1, "this agent may not open pid 1's namespaces (/proc/1/ns/mnt: EPERM): run its container with privileged: true, as root, on a rootful Docker or Podman engine."),
        (13, "this agent may not open pid 1's namespaces (/proc/1/ns/mnt: EACCES): run its container with privileged: true, as root, on a rootful Docker or Podman engine."),
        (20, "this agent cannot see /proc/1/ns/mnt (ENOTDIR): the Host AI agent only works on Linux, in a container started with pid: host and privileged: true."),
        (5, unreadable.as_str()),
    ] {
        let problem = describe_unread_namespace(&io::Error::from_raw_os_error(number));
        assert_eq!(problem, said);
        assert!(problem.len() <= MAX_POSTURE_STRING_LENGTH, "{problem}");
    }
    Ok(())
}

#[tokio::test]
async fn every_command_enters_the_hosts_namespaces_under_docker_and_podman() -> TestResult {
    for marker in ["docker", "podman"] {
        let host = Host::new(&MadeUp {
            marker: Some(marker),
            ..DOCKER
        })?;
        for (command, program) in [
            ("df -h", "df -h"),
            (
                "systemctl status nginx",
                "systemctl --no-pager status nginx",
            ),
            ("journalctl -n 5", "journalctl --no-pager -n 5"),
            (
                "systemctl restart nginx",
                "systemctl --no-pager restart nginx",
            ),
        ] {
            let result = host.run(command).await?;
            assert!(result.success, "{result:?}");
            assert_eq!(result.exit_code, 0);
            assert_eq!(result.stdout.trim_end(), format!("ran {program}"));
            let started = host.started().pop();
            assert_eq!(started, Some(format!("{NSENTER_WORDS} {program}")));
        }
    }
    Ok(())
}

#[tokio::test]
async fn on_the_host_itself_a_program_starts_as_it_is() -> TestResult {
    let host = Host::new(&NO_CONTAINER)?;
    let result = host.run("uname -s").await?;
    assert!(result.success, "{result:?}");
    assert!(!result.stdout.trim().is_empty(), "{result:?}");
    assert_eq!(host.started(), Vec::<String>::new());
    Ok(())
}

#[test]
fn systemds_programs_start_no_pager() {
    let args = |program: &str, args: &str| {
        let args: Vec<String> = args.split_whitespace().map(str::to_string).collect();
        without_a_pager(program, &args).join(" ")
    };
    assert_eq!(args("systemctl", "status nginx"), "--no-pager status nginx");
    assert_eq!(args("journalctl", "-u nginx"), "--no-pager -u nginx");
    assert_eq!(
        args("systemctl", "list-units --no-pager"),
        "list-units --no-pager"
    );
    // After `--` it would be the name of a unit.
    assert_eq!(
        args("systemctl", "restart -- --no-pager"),
        "--no-pager restart -- --no-pager"
    );
    assert_eq!(args("ps", "aux"), "aux");
}

#[tokio::test]
async fn a_program_that_nsenter_did_not_start_never_ran() -> TestResult {
    let not_entered = "run the agent's container with privileged: true, pid: host and user \"0:0\", on a rootful Docker or Podman engine; the command never ran.";
    for (command, complaint, exit_code, said) in [
        ("df -h", "nsenter: failed to execute df: No such file or directory", 127, format!("df is not installed on this host (nsenter found no df on the host's PATH, {DEFAULT_SPAWN_PATH}); the command never ran.")),
        ("df -h", "nsenter: can'\\''t execute '\\''df'\\'': No such file or directory", 127, format!("df is not installed on this host (nsenter found no df on the host's PATH, {DEFAULT_SPAWN_PATH}); the command never ran.")),
        ("systemctl status nginx", "nsenter: failed to execute systemctl: No such file or directory", 127, format!("systemctl is not installed on this host (nsenter found no systemctl on the host's PATH, {DEFAULT_SPAWN_PATH}), so this host does not seem to run systemd; the command never ran.")),
        ("df -h", "nsenter: failed to execute df: Permission denied", 126, "df could not be started on the host (Permission denied); the command never ran.".to_string()),
        ("df -h", "nsenter: reassociate to namespace ns/ipc failed: Operation not permitted", 1, format!("nsenter could not enter the host's namespaces (nsenter: reassociate to namespace ns/ipc failed: Operation not permitted): {not_entered}")),
        ("df -h", "nsenter: cannot open /proc/1/ns/uts: No such file or directory", 1, "nsenter could not find the host's namespaces (nsenter: cannot open /proc/1/ns/uts: No such file or directory): the agent's container needs pid: host on a Linux host; the command never ran.".to_string()),
        ("df -h", "nsenter: something else", 1, "nsenter failed before df ran (nsenter: something else); the command never ran.".to_string()),
    ] {
        let host = Host::answering(&DOCKER, &failing("*", complaint, exit_code))?;
        let result = host.run(command).await?;
        assert_eq!(result.error, Some(said));
        assert_eq!((result.success, result.exit_code), (false, -1), "{complaint}");
        assert_eq!((result.stdout.as_str(), result.stderr.as_str()), ("", ""));
    }

    // What the program itself says is its own answer, with its exit code.
    let said = "df: /mnt/gone: No such file or directory";
    let host = Host::answering(&DOCKER, &failing("*", said, 1))?;
    let result = host.run("df -h /mnt/gone").await?;
    assert_eq!((result.success, result.exit_code), (false, 1));
    assert_eq!(result.stderr.trim(), said);
    assert_eq!(result.error, Some(format!("Exit code 1: {said}")));

    // An image without nsenter.
    let mut host = Host::new(&DOCKER)?;
    host.process.nsenter = host.dir.path().join("no-nsenter");
    let missing = format!("nsenter is not installed in this container ({} was not found). Use the oneuptime/resource-ai-agent image, which includes it", host.process.nsenter.display());
    let result = host.run("df -h").await?;
    assert_eq!(
        result.error,
        Some(format!("{missing}; the command never ran."))
    );
    assert_eq!(result.exit_code, -1);
    assert_eq!(host.seen().await.reach_error, Some(format!("{missing}.")));
    Ok(())
}

#[tokio::test]
async fn a_look_says_what_the_host_is_and_what_the_agent_leaves_alone() -> TestResult {
    let host = Host::new(&DOCKER)?;
    let seen = host.seen().await;
    let details = [
        ("containerRuntime", json!("docker")),
        ("kernel", json!("Linux 6.8.0-45-generic")),
        ("systemd", json!(true)),
        ("systemdVersion", json!("255.4-1ubuntu8.4")),
        ("hostname", json!("web-host-1")),
        ("hostnameMatchesIdentity", json!(true)),
        ("os", json!("Ubuntu 24.04.1 LTS")),
    ];
    assert_eq!(
        seen,
        RawProbe {
            tool_version: Some("Linux 6.8.0-45-generic / systemd 255".to_string()),
            reachable: true,
            reach_error: None,
            details: details
                .map(|(name, value)| (name.to_string(), value))
                .to_vec(),
            protected_targets: [
                "oneuptime-*",
                "otelcol-contrib.service",
                "otelcol.service",
                "docker.service",
                "docker.socket",
                "containerd.service",
                "pid:4242",
            ]
            .map(str::to_string)
            .to_vec(),
        }
    );
    // Alone first: nothing else starts before the host is known to be entered.
    let first = host.started().into_iter().next();
    assert_eq!(first, Some(format!("{NSENTER_WORDS} uname -sr")));
    assert_eq!(
        host.programs(),
        ["hostname", "systemctl --no-pager --version", "uname -sr"]
    );

    // A host without systemd, and without the hostname program.
    let missing = |program: &str| {
        let said = format!("nsenter: failed to execute {program}: No such file or directory");
        failing(&format!("{program}*"), &said, 127)
    };
    let alpine = MadeUp {
        marker: Some("podman"),
        os_release: "PRETTY_NAME='Alpine Linux v3.20'\n",
        ..DOCKER
    };
    let answers = [missing("systemctl"), missing("hostname")].concat();
    let host = Host::answering(&alpine, &answers)?;
    let seen = host.seen().await;
    assert!(seen.reachable, "{seen:?}");
    assert_eq!(
        seen.tool_version.as_deref(),
        Some("Linux 6.8.0-45-generic / no systemd")
    );
    assert_eq!(detail(&seen, "containerRuntime"), Some(&json!("podman")));
    assert_eq!(detail(&seen, "systemd"), Some(&json!(false)));
    assert_eq!(detail(&seen, "systemdVersion"), None);
    assert_eq!(detail(&seen, "hostname"), Some(&json!("web-host-1")));
    assert_eq!(detail(&seen, "os"), Some(&json!("Alpine Linux v3.20")));
    assert!(host.programs().contains(&"uname -n".to_string()));

    // systemctl is there and gives no answer: not known.
    let host = Host::answering(&DOCKER, &failing("systemctl*", "out of memory", 1))?;
    let seen = host.seen().await;
    assert_eq!(seen.tool_version.as_deref(), Some("Linux 6.8.0-45-generic"));
    assert_eq!(detail(&seen, "systemd"), Some(&Value::Null));
    Ok(())
}

#[tokio::test]
async fn an_agent_that_cannot_enter_its_host_says_why_and_starts_nothing() -> TestResult {
    let host = Host::new(&DOCKER_WITHOUT_PID_HOST)?;
    let seen = host.seen().await;
    assert!(!seen.reachable);
    assert_eq!(
        seen.reach_error,
        Some(NO_PID_HOST.replacen("pid", "Pid", 1))
    );
    assert_eq!(seen.tool_version, None);
    let runtime = ("containerRuntime".to_string(), json!("docker"));
    assert_eq!(seen.details, [runtime]);
    assert!(seen
        .protected_targets
        .contains(&"docker.service".to_string()));
    assert_eq!(host.started(), Vec::<String>::new());

    let host = Host::new(&DOCKER)?.run_by(1000);
    let seen = host.seen().await;
    assert_eq!(seen.reach_error, Some(NOT_ROOT.replacen("this", "This", 1)));
    assert_eq!(host.started(), Vec::<String>::new());

    // Nothing else is tried once nsenter did not get in, or the host gave no answer.
    let long = "x".repeat(2_000);
    let denied = format!("nsenter: cannot open /proc/1/ns/ipc: Permission denied {long}");
    for (complaint, starts) in [
        (
            denied.as_str(),
            "nsenter could not enter the host's namespaces (nsenter: cannot open /proc/1/ns/ipc: Permission denied xxx",
        ),
        (
            "nsenter: failed to execute uname: No such file or directory",
            "uname is not installed on this host",
        ),
        (
            "uname: something broke",
            "uname -sr failed on the host (exit code 127: uname: something broke).",
        ),
        (
            long.as_str(),
            "uname -sr failed on the host (exit code 127: xxx",
        ),
    ] {
        let host = Host::answering(&DOCKER, &failing("*", complaint, 127))?;
        let seen = host.seen().await;
        assert!(!seen.reachable);
        let said = seen.reach_error.unwrap_or_default();
        assert!(said.starts_with(starts), "{said}");
        assert!(said.len() <= MAX_POSTURE_STRING_LENGTH, "{said}");
        assert_eq!(host.programs(), ["uname -sr"]);
    }
    Ok(())
}

#[tokio::test]
async fn a_host_that_gives_no_answer_is_told_as_one() -> TestResult {
    let host = Host::answering(&DOCKER, "\n'uname -sr') sleep 30 ;;")?;
    let config = ResourceAiConfig::from_env(&EnvSource::new(), Some(AiResourceType::Host));
    let limit = Duration::from_millis(300);
    let (seen, _) = look(
        &host.process,
        &config,
        &EnvSource::new(),
        limit,
        &Mutex::default(),
    )
    .await;
    assert_eq!(
        seen.reach_error.as_deref(),
        Some("The host did not answer uname -sr within 300ms: it may be overloaded.")
    );
    Ok(())
}

#[tokio::test]
async fn a_host_name_that_is_not_the_hosts_and_a_shared_one_are_said_once() -> TestResult {
    let host = Host::new(&DOCKER)?;
    let last = Mutex::default();
    let other = [("HOST_NAME", "db-host-2")];
    let (seen, note) = host.look(&other, &last).await;
    assert_eq!(
        detail(&seen, "hostnameMatchesIdentity"),
        Some(&json!(false))
    );
    let said = "This agent serves the host \"db-host-2\" (HOST_NAME), and this host's hostname is \"web-host-1\". That is right only if the OpenTelemetry collector reports host.name \"db-host-2\" too; otherwise set HOST_NAME to the host.name the collector reports.";
    assert_eq!(note, Some((Level::INFO, said.to_string())));
    assert_eq!(host.look(&other, &last).await.1, None);
    // By the setting that names it.
    let set_elsewhere = [("ONEUPTIME_AI_AGENT_RESOURCE_NAME", "db-host-3")];
    let (_, note) = host.look(&set_elsewhere, &last).await;
    assert!(
        note.is_some_and(
            |(_, note)| note.contains("\"db-host-3\" (ONEUPTIME_AI_AGENT_RESOURCE_NAME)")
        )
    );

    // The same name in other letters is the same name.
    let same = [("HOST_NAME", "WEB-HOST-1")];
    let (seen, note) = host.look(&same, &Mutex::default()).await;
    assert_eq!(detail(&seen, "hostnameMatchesIdentity"), Some(&json!(true)));
    assert_eq!(note, None);

    // A name that hosts share until somebody names them.
    for name in ["localhost", "localhost.localdomain"] {
        let host = Host::answering(&DOCKER, &format!("\nhostname) echo {name} ;;"))?;
        let last = Mutex::default();
        let settings = [("HOST_NAME", name)];
        let (_, note) = host.look(&settings, &last).await;
        let said = format!("This host's hostname is \"{name}\", a name every unconfigured host shares: hosts with the same name report into the same OneUptime Host. Set a unique hostname (or HOST_NAME on this agent and host.name on the collector).");
        assert_eq!(note, Some((Level::WARN, said)));
        assert_eq!(host.look(&settings, &last).await.1, None);
    }
    Ok(())
}

#[tokio::test]
async fn an_agent_without_a_name_registers_as_the_hosts_hostname() -> TestResult {
    let logs = LogCapture::start()?;
    let (stop, mut shutdown) = watch::channel(false);
    let health = HealthState::new("test");
    let problems = || {
        let said = health.snapshot().ai_agent;
        said.map(|said| (said.config_problems, said.last_error))
    };
    for (answers, name) in [
        (
            "\nhostname) echo node-17.example.com ;;",
            "node-17.example.com",
        ),
        (
            "\nhostname) echo '(none)' ;;\n'uname -n') echo minimal ;;",
            "minimal",
        ),
    ] {
        let host = Host::answering(&DOCKER, answers)?;
        let served = await_hostname(&host.process, &health, &mut shutdown).await;
        assert_eq!(served.as_deref(), Some(name));
        assert_eq!(problems(), Some((Vec::new(), None)));
    }
    assert!(logs.text()?.contains(
        "HOST_NAME is not set; serving the host \"minimal\", which is this host's hostname."
    ));

    // A host that cannot be entered, and one that has no name, are asked again until the agent
    // stops: it never registers as its own container.
    let refused = Host::new(&DOCKER)?.run_by(1000);
    let nameless = "\nhostname | 'uname -n') echo '(none)' ;;";
    let nameless = Host::answering(&DOCKER, nameless)?;
    for (host, why) in [
        (&refused, NOT_ROOT),
        (
            &nameless,
            "the host has no usable hostname (uname -n printed \"(none)\").",
        ),
    ] {
        health.set_phase("starting");
        let stop_once_asked = async {
            while health.snapshot().phase != "misconfigured" {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            stop.send_replace(true);
        };
        let asking = await_hostname(&host.process, &health, &mut shutdown);
        let (served, ()) = tokio::join!(asking, stop_once_asked);
        assert_eq!(served, None);
        stop.send_replace(false);
        let unknown = "HOST_NAME is not set, and the agent could not read this host's name itself. Set it (or ONEUPTIME_AI_AGENT_RESOURCE_NAME) to the name the host's collector reports. It asks again, less and less often, until it can.";
        let text = logs.text()?;
        assert!(text.contains(unknown) && text.contains(why), "{text}");
        assert_eq!(health.snapshot().phase, "misconfigured");
        let (said, reason) = problems().ok_or("the status says nothing")?;
        assert_eq!(said, [unknown]);
        assert!(reason.is_some_and(|reason| reason.contains(why)));
    }
    assert_eq!(refused.started(), Vec::<String>::new());

    // Where nsenter does not get in, `uname -n` would not either.
    let denied = "nsenter: cannot open /proc/1/ns/uts: Permission denied";
    let host = Host::answering(&DOCKER, &failing("*", denied, 1))?;
    let problem = host.process.open()?.hostname(LOOK_COMMAND_LIMIT).await;
    assert!(
        problem.is_err_and(
            |problem| problem.starts_with("nsenter could not enter the host's namespaces")
        )
    );
    assert_eq!(host.programs(), ["hostname"]);
    Ok(())
}

#[test]
fn what_a_host_prints_is_read_as_it_prints_it() {
    let build = |build: &str| Some(build.to_string());
    for (printed, version) in [
        (
            "systemd 255 (255.4-1ubuntu8.4)\n+PAM",
            Some(("255", build("255.4-1ubuntu8.4"))),
        ),
        ("\nsystemd 219\n", Some(("219", None))),
        ("systemd 256~rc3 ()", Some(("256~rc3", None))),
        ("systemctl: broken", None),
        ("systemd is not here", None),
        ("", None),
    ] {
        let version = version.map(|(version, build)| (version.to_string(), build));
        assert_eq!(parse_systemd_version(printed), version, "{printed}");
    }
    for (text, name) in [
        (
            "NAME=x\nPRETTY_NAME=\"Debian GNU/Linux 12 (bookworm)\"\n",
            Some("Debian GNU/Linux 12 (bookworm)"),
        ),
        ("PRETTY_NAME=Plain", Some("Plain")),
        ("PRETTY_NAME=\"\"\n", None),
        ("NAME=x\n", None),
    ] {
        assert_eq!(parse_os_name(text).as_deref(), name, "{text}");
    }
    for (printed, name) in [
        ("web-1\n", Some("web-1")),
        ("(none)\n", None),
        ("two words\n", None),
        ("\n", None),
    ] {
        assert_eq!(parse_hostname(printed).as_deref(), name, "{printed}");
    }
}

#[test]
fn a_quote_is_cut_at_whole_characters() {
    assert_eq!(quote("  said  ", 80), "said");
    assert_eq!(quote("überall", 2), "üb...");
}
