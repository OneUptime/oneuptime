//! The Ceph executor (Node's `CephExecutor.test.ts`). ceph is a script that prints what a test
//! has it print, and writes down how it was started.

use super::connection::{CephConnection, Unreadable, READ_CAPS};
use super::posture::{
    health_of, look, release_of, releases, shown_releases, LOOK_CONNECT_SECONDS, LOOK_LIMIT,
};
use super::words::{
    advice, classify, what_silence_means, without_search_for_other_keyrings, CephFailure,
};
use super::{connect_seconds, foreign_option, prepare_refusal, start_warning, told};
use crate::ai_agent::jobs::JobReport;
use crate::posture::{RawProbe, DEFAULT_PROBE_TIMEOUT};
use crate::resource_ai::job_tests::told_of_job;
use crate::resource_ai::{
    evaluate_resource_argv, redact_output, tokenize_resource_command, GuardedCommand,
    ResourceAiConfig, ResourceCommandJob, MAX_POSTURE_STRING_LENGTH,
};
use crate::spawn_sandbox::{SandboxCapture, DEFAULT_SPAWN_PATH};
use crate::test_support::write_script;
use ou_config::EnvSource;
use ou_resource_policy::{AiResourceType, ResourceCommandTier};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;
use std::time::Duration;
use std::{fs, io};

type TestResult = Result<(), Box<dyn Error>>;

const CEPH: AiResourceType = AiResourceType::CephCluster;

/// ceph, of these tests. How it connects are its first eight words, then comes the command.
const CEPH_CLI: &str = r#"#!/bin/sh
dir='@DIR@'
printf '%s\n' "$*" >> "$dir/calls"
env > "$dir/env"
shift 8
says="$dir/$1"
[ -d "$says" ] || says="$dir/any"
cat "$says/stdout"
cat "$says/stderr" >&2
[ -f "$says/hangs" ] && exec sleep 30
exit "$(cat "$says/code")"
"#;

const RELEASED: &str =
    "ceph version 19.2.3 (c92aebb279828e9c3c1f5d24613efca272649e62) squid (stable)";
const EARLIER: &str =
    "ceph version 18.2.4 (e7ad5345525c7aa95470c26863873b581076945d) reef (stable)";

const HEALTH_WARN: &str = r#"
{"status":"HEALTH_WARN","checks":{"OSD_DOWN":{"severity":"HEALTH_WARN"},"PG_DEGRADED":{"severity":"HEALTH_WARN"}},"mutes":[]}
"#;
const HEALTH_OK: &str = "\n{\"status\":\"HEALTH_OK\",\"checks\":{},\"mutes\":[]}\n";

const AUTH_REJECTED: &str = "2026-09-29T10:09:16.655+0000 ffff852a9ab8 -1 monclient(hunting): handle_auth_bad_method server allowed_methods [2] but i only support [2]\n[errno 13] RADOS permission denied (error connecting to the cluster)\n";
const CONF_MISSING: &str = "Error initializing cluster client: ObjectNotFound('RADOS object not found (error calling conf_read_file)')\n";
const CONF_INVALID: &str = "Error initializing cluster client: InvalidArgumentError('RADOS invalid argument (error calling conf_read_file)')\n";
const NO_MONITORS: &str = "unable to get monitor info from DNS SRV with service name: ceph-mon\n[errno 2] RADOS object not found (error connecting to the cluster)\n";
const MONITORS_UNRESOLVABLE: &str = "server name not found: nosuchhost.invalid (Name does not resolve)\nunable to parse addrs in 'nosuchhost.invalid'\n2026-09-29T10:09:51.449+0000 ffffb9dddab8 -1 monclient: get_monmap_and_config cannot identify monitors to contact\n[errno 22] RADOS invalid argument (error connecting to the cluster)\n";
const ACCESS_DENIED: &str = "Error EACCES: access denied\n";
const MGR_ACCESS_DENIED: &str = "Error EACCES: access denied: does your client key have mgr caps? See http://docs.ceph.com/en/latest/mgr/administrator/#client-authentication\n";
const NO_ORCHESTRATOR: &str =
    "Error ENOENT: No orchestrator configured (try `ceph orch set backend`)\n";
const UNKNOWN_COMMAND: &str = "no valid command found; 10 closest matches:\npg stat\npg getmap\nError EINVAL: invalid command\n";

const FAILURES: [CephFailure; 17] = [
    CephFailure::ConfUnreadable,
    CephFailure::ConfInvalid,
    CephFailure::KeyringMissing,
    CephFailure::KeyringUnreadable,
    CephFailure::KeyringInvalid,
    CephFailure::NoMonitors,
    CephFailure::MonitorsUnresolvable,
    CephFailure::AuthRejected,
    CephFailure::MonitorsUnreachable,
    CephFailure::NotConnected,
    CephFailure::AccessDenied,
    CephFailure::NoOrchestrator,
    CephFailure::MgrModule,
    CephFailure::NotFound,
    CephFailure::Busy,
    CephFailure::UnknownCommand,
    CephFailure::InvalidArgument,
];

/// What ceph prints of its search for a keyring in these files.
fn search_for(files: &str) -> String {
    format!("2026-09-29T10:09:14.727+0000 ffff9a1d7ab8 -1 auth: unable to find a keyring on {files}: (2) No such file or directory\n2026-09-29T10:09:14.727+0000 ffff9a1d7ab8 -1 AuthRegistry(0xffff9a59b328) no keyring found at {files}, disabling cephx\n")
}

/// The places where ceph searches for a client's keyring by itself.
fn default_search(client: &str) -> String {
    search_for(&format!("/etc/ceph/ceph.client.{client}.keyring,/etc/ceph/ceph.keyring,/etc/ceph/keyring,/etc/ceph/keyring.bin"))
}

fn keyring_missing(keyring: &str) -> String {
    let search = search_for(keyring);
    format!("{search}[errno 2] RADOS object not found (error connecting to the cluster)\n")
}

fn keyring_unreadable(keyring: &str) -> String {
    format!("2026-09-29T10:09:15.537+0000 ffffb0f36ab8 -1 auth: unable to find a keyring on {keyring}: (13) Permission denied\n2026-09-29T10:09:15.541+0000 ffffb0f36ab8 -1 monclient: keyring not found\n[errno 13] RADOS permission denied (error connecting to the cluster)\n")
}

fn keyring_invalid(keyring: &str) -> String {
    format!("2026-09-29T10:09:16.187+0000 fffface0fab8 -1 auth: failed to load {keyring}: (5) I/O error\n2026-09-29T10:09:16.187+0000 fffface0fab8 -1 monclient: keyring not found\n[errno 5] RADOS I/O error (error connecting to the cluster)\n")
}

/// Puts a ceph.conf and the agent's keyring into `dir`: the settings that name them.
pub(crate) fn settings_in(dir: &Path) -> io::Result<[(&'static str, String); 2]> {
    let conf = dir.join("ceph.conf");
    let keyring = dir.join("ceph.client.oneuptime-ai.keyring");
    fs::write(&conf, "[global]\n\tmon_host = [v2:192.0.2.11:3300/0]\n")?;
    fs::write(&keyring, "[client.oneuptime-ai]\n\tkey = none\n")?;
    Ok([
        ("CEPH_CONF", conf.display().to_string()),
        ("CEPH_KEYRING", keyring.display().to_string()),
    ])
}

/// A cluster of a test: the agent's files, and what ceph prints.
struct Cluster {
    dir: tempfile::TempDir,
    settings: [(&'static str, String); 2],
}

impl Cluster {
    fn new() -> Result<Self, Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let script = CEPH_CLI.replace("@DIR@", &dir.path().display().to_string());
        write_script(&dir.path().join("ceph"), &script)?;
        let settings = settings_in(dir.path())?;
        let cluster = Self { dir, settings };
        cluster.says("any", "", "", 0)?;
        Ok(cluster)
    }

    /// What ceph prints for `command`, by its first word, or for `any` that has nothing of its
    /// own.
    fn says(&self, command: &str, stdout: &str, stderr: &str, code: i32) -> io::Result<()> {
        let says = self.dir.path().join(command);
        fs::create_dir_all(&says)?;
        fs::write(says.join("stdout"), stdout)?;
        fs::write(says.join("stderr"), stderr)?;
        fs::write(says.join("code"), code.to_string())
    }

    fn never_answers(&self) -> io::Result<()> {
        fs::write(self.dir.path().join("any/hangs"), "")
    }

    fn program(&self) -> String {
        self.dir.path().join("ceph").display().to_string()
    }

    /// The agent's environment, with these settings on top: also what ceph must never get.
    fn env(&self, more: &[(&str, &str)]) -> EnvSource {
        let settings = self.settings.iter().map(|(name, value)| (*name, &**value));
        let agents = [
            ("ONEUPTIME_INGESTION_KEY", "ingestion-key-value"),
            ("CEPH_ARGS", "--id admin"),
        ];
        EnvSource::from_pairs(
            agents
                .into_iter()
                .chain(settings)
                .chain(more.iter().copied()),
        )
    }

    fn connection(&self) -> CephConnection {
        CephConnection::from_env(&self.env(&[]))
    }

    /// What OneUptime is told of `command`, by an agent with these settings on top.
    async fn told_with(
        &self,
        command: &str,
        more: &[(&str, &str)],
    ) -> Result<JobReport, Box<dyn Error>> {
        let env = self.env(more);
        let mut config = ResourceAiConfig::from_env(&env, Some(CEPH));
        config.resource_identifier = "ceph-prod".to_string();
        let command = guarded(command)?;
        let origin = match command.tier {
            ResourceCommandTier::Read => "AiInvestigation",
            _ => "AiRemediation",
        };
        let job = ResourceCommandJob {
            job_id: "job-1".to_string(),
            origin: origin.to_string(),
            timeout_in_ms: Some(command.timeout_in_ms),
            payload: json!({
                "resourceType": "CephCluster",
                "resourceIdentifier": "ceph-prod",
                "program": command.program,
                "args": command.args,
                "tier": command.tier.as_str(),
            }),
        };
        told_of_job(&config, &env, &job, Some(&self.program())).await
    }

    /// The same, by an agent that may change things.
    async fn told(&self, command: &str) -> Result<JobReport, Box<dyn Error>> {
        self.told_with(command, &[("ONEUPTIME_AI_ALLOW_WRITES", "true")])
            .await
    }

    async fn look(&self, more: &[(&str, &str)]) -> RawProbe {
        look(&self.env(more), &self.program(), LOOK_LIMIT).await
    }

    /// The command lines ceph was started with, in order.
    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default();
        let mut calls: Vec<String> = calls.lines().map(str::to_string).collect();
        calls.sort();
        calls
    }

    /// What stands in front of every command.
    fn connects(&self, seconds: u64) -> String {
        let [(_, conf), (_, keyring)] = &self.settings;
        format!("--conf {conf} --keyring {keyring} --id oneuptime-ai --connect-timeout {seconds}")
    }
}

/// A command as the guard lets it through, whatever the policy says of it.
fn guarded(command: &str) -> Result<GuardedCommand, String> {
    let argv = tokenize_resource_command(command)?;
    let policy = evaluate_resource_argv(CEPH, &argv);
    Ok(GuardedCommand {
        resource_type: CEPH,
        program: argv.first().cloned().unwrap_or_default(),
        args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
        argv,
        tier: policy.tier,
        display_command: policy.display_command.clone(),
        policy,
        timeout_in_ms: 30_000,
    })
}

fn details(probe: &RawProbe) -> Value {
    Value::Object(probe.details.iter().cloned().collect())
}

/// Whether this process reads what its permissions forbid, as root does.
fn reads_everything() -> bool {
    rustix::process::geteuid().is_root()
}

#[test]
fn what_is_not_set_is_as_the_compose_file_has_it() {
    let blank = [
        ("CEPH_CONF", "  "),
        ("CEPH_KEYRING", ""),
        ("CEPH_CLIENT_ID", " "),
    ];
    for env in [EnvSource::new(), EnvSource::from_pairs(blank)] {
        let connection = CephConnection::from_env(&env);
        let keyring = "/etc/ceph/ceph.client.oneuptime-ai.keyring";
        assert_eq!(connection.conf.path, "/etc/ceph/ceph.conf");
        assert_eq!(connection.keyring.path, keyring);
        assert_eq!(connection.client_id, "oneuptime-ai");
        assert_eq!(connection.conf.setting.or(connection.keyring.setting), None);
        assert_eq!(start_warning(&env), None);
    }
    // The keyring follows the client's name.
    let another =
        CephConnection::from_env(&EnvSource::from_pairs([("CEPH_CLIENT_ID", "  ai-fixes  ")]));
    assert_eq!(another.client(), "client.ai-fixes");
    assert_eq!(
        another.keyring.path,
        "/etc/ceph/ceph.client.ai-fixes.keyring"
    );
}

#[tokio::test]
async fn a_client_that_is_set_with_its_prefix_loses_it() -> TestResult {
    let cluster = Cluster::new()?;
    let prefixed = [("CEPH_CLIENT_ID", "client.oneuptime-ai")];
    assert_eq!(
        start_warning(&cluster.env(&prefixed)).as_deref(),
        Some("CEPH_CLIENT_ID=\"client.oneuptime-ai\" starts with \"client.\", which ceph --id adds itself; the agent uses \"oneuptime-ai\". Set CEPH_CLIENT_ID=oneuptime-ai.")
    );
    let told = cluster.told_with("ceph health", &prefixed).await?;
    assert!(told.success, "{told:?}");
    assert_eq!(
        cluster.calls(),
        [format!("{} health", cluster.connects(10))]
    );
    Ok(())
}

/// A setting that ceph would read another way than a person meant it is never passed on: the
/// command is refused, and OneUptime is told why. Nothing is started.
#[tokio::test]
async fn a_setting_that_ceph_would_misread_is_refused() -> TestResult {
    let cluster = Cluster::new()?;
    let long = format!("x{}", "y".repeat(128));
    let no_client = |name: &str| {
        format!("CEPH_CLIENT_ID=\"{name}\" is not a Ceph client name. Set it to the name of the client you created for the agent, without \"client.\" (e.g. oneuptime-ai for client.oneuptime-ai).")
    };
    let relative = |shown: &str| {
        format!("{shown} is not an absolute path. Set it to the file's path inside the agent's container, e.g. /etc/ceph/...")
    };
    let not_plain = |shown: &str| {
        format!("{shown} must name one file by a plain path (no commas, no $ variables, no control characters).")
    };
    let mut rows: Vec<(&str, &str, String)> = [
        "-admin",
        "admin oneuptime",
        "ai=x",
        "client.",
        "client.-x",
        "a/b",
        long.as_str(),
    ]
    .map(|name| ("CEPH_CLIENT_ID", name, no_client(name)))
    .to_vec();
    rows.extend([
        (
            "CEPH_CONF",
            "ceph.conf",
            relative("CEPH_CONF=\"ceph.conf\""),
        ),
        (
            "CEPH_KEYRING",
            "./keyring",
            relative("CEPH_KEYRING=\"./keyring\""),
        ),
        (
            "CEPH_KEYRING",
            "/etc/ceph/a.keyring,/etc/ceph/ceph.client.admin.keyring",
            not_plain("CEPH_KEYRING=\"/etc/ceph/a.keyring,/etc/ceph/ceph.client.admin.keyring\""),
        ),
        (
            "CEPH_CONF",
            "/etc/ceph/$cluster.conf",
            not_plain("CEPH_CONF=\"/etc/ceph/$cluster.conf\""),
        ),
        (
            "CEPH_CONF",
            "/etc/ceph/ceph\u{1}.conf",
            not_plain("CEPH_CONF=\"/etc/ceph/ceph\u{1}.conf\""),
        ),
    ]);
    for (setting, value, problem) in rows {
        let told = cluster
            .told_with("ceph health", &[(setting, value)])
            .await?;
        let refusal = format!("Refused by the Ceph AI agent: it cannot connect to the Ceph cluster as configured. {problem}");
        assert_eq!(told.error_message, Some(refusal), "{setting}={value}");
        assert_eq!((told.success, told.exit_code), (false, None));
        assert_eq!(told.output, "", "{setting}={value}");
        let seen = cluster.look(&[(setting, value)]).await;
        assert!(!seen.reachable);
        assert_eq!(seen.reach_error, Some(problem));
    }
    let both = [("CEPH_CLIENT_ID", "a b"), ("CEPH_CONF", "ceph.conf")];
    let both = CephConnection::from_env(&cluster.env(&both)).problem();
    let conf = relative("CEPH_CONF=\"ceph.conf\"");
    assert_eq!(both, Some(format!("{} {conf}", no_client("a b"))));
    assert_eq!(cluster.calls(), Vec::<String>::new());
    Ok(())
}

#[test]
fn a_file_the_agent_cannot_read_is_named_with_what_to_do() {
    let usual = CephConnection::from_env(&EnvSource::new());
    let conf = "The ceph.conf at /etc/ceph/ceph.conf";
    let keyring = "The keyring /etc/ceph/ceph.client.oneuptime-ai.keyring";
    let rows = [
        (Unreadable::Missing, "is not in the agent's container. Put the cluster's ceph.conf (ceph config generate-minimal-conf) in the ceph/ folder next to docker-compose.yml.", "is not in the agent's container. Create it (ceph auth get-or-create client.oneuptime-ai mon 'allow r' mgr 'allow r' osd 'allow r') and put it in the ceph/ folder next to docker-compose.yml."),
        (Unreadable::NotAFile, "is not a file (Docker mounts an empty directory when the file is missing on the host). Put the ceph.conf there and restart the agent.", "is not a file (Docker mounts an empty directory when the file is missing on the host). Put the keyring there and restart the agent."),
        (Unreadable::NotAllowed, "is not readable by the agent (UID 1000). It holds no secret: chmod 644 it.", "is not readable by the agent (UID 1000). On the host: chown 1000:1000 and chmod 600 the keyring file."),
        (Unreadable::ShutAway, "is in a directory the agent (UID 1000) cannot enter: make the mounted directory readable (chmod 755).", "is in a directory the agent (UID 1000) cannot enter: make the mounted directory readable (chmod 755)."),
    ];
    for (why, of_conf, of_keyring) in rows {
        let said = [usual.conf_problem(why), usual.keyring_problem(why)];
        let expected = [
            format!("{conf} {of_conf}"),
            format!("{keyring} {of_keyring}"),
        ];
        assert_eq!(said, expected);
        // OneUptime keeps this much of why an agent cannot reach its resource.
        assert!(said
            .iter()
            .all(|text| text.len() <= MAX_POSTURE_STRING_LENGTH));
    }
}

/// Both files are looked at before every command, so what a person puts right counts at once.
#[tokio::test]
async fn a_command_waits_for_files_that_the_agent_can_read() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let cluster = Cluster::new()?;
    let dir = cluster.dir.path();
    let path = |name: &str| dir.join(name).display().to_string();
    let empty_mount = path("a-directory");
    fs::create_dir(&empty_mount)?;
    let mut rows = vec![
        ("CEPH_CONF", path("no-such.conf"), "is not in the agent's container. Put the cluster's ceph.conf (ceph config generate-minimal-conf) where CEPH_CONF points."),
        ("CEPH_KEYRING", path("no-such.keyring"), "and put it where CEPH_KEYRING points."),
        ("CEPH_CONF", empty_mount.clone(), "is not a file (Docker mounts an empty directory when the file is missing on the host). Put the ceph.conf there and restart the agent."),
        ("CEPH_KEYRING", empty_mount, "Put the keyring there and restart the agent."),
    ];
    if !reads_everything() {
        for name in ["closed.conf", "closed.keyring"] {
            fs::write(path(name), "[global]\n")?;
            fs::set_permissions(path(name), fs::Permissions::from_mode(0o000))?;
        }
        fs::create_dir(path("closed"))?;
        fs::write(path("closed/ceph.conf"), "[global]\n")?;
        fs::set_permissions(path("closed"), fs::Permissions::from_mode(0o000))?;
        rows.extend([
            (
                "CEPH_CONF",
                path("closed.conf"),
                "is not readable by the agent (UID 1000). It holds no secret: chmod 644 it.",
            ),
            (
                "CEPH_KEYRING",
                path("closed.keyring"),
                "is not readable by the agent (UID 1000). On the host: chown 1000:1000 and chmod 600 the keyring file.",
            ),
            (
                "CEPH_CONF",
                path("closed/ceph.conf"),
                "is in a directory the agent (UID 1000) cannot enter: make the mounted directory readable (chmod 755).",
            ),
        ]);
    }
    for (setting, file, problem) in &rows {
        let put = [(*setting, file.as_str())];
        let told = cluster.told_with("ceph health", &put).await?;
        let said = told.error_message.unwrap_or_default();
        let subject = match *setting {
            "CEPH_CONF" => format!("The ceph.conf at {file} is "),
            _ => format!("The keyring {file} is "),
        };
        let refusal = format!("Refused by the Ceph AI agent: it cannot connect to the Ceph cluster as configured. {subject}");
        assert!(said.starts_with(&refusal), "{said}");
        assert!(said.ends_with(problem), "{said}");
        assert_eq!((told.exit_code, told.output.as_str()), (None, ""));
    }
    if !reads_everything() {
        fs::set_permissions(path("closed"), fs::Permissions::from_mode(0o700))?;
    }
    assert_eq!(cluster.calls(), Vec::<String>::new());

    let keyring = path("no-such.keyring");
    fs::write(&keyring, "[client.oneuptime-ai]\n")?;
    let put = [("CEPH_KEYRING", keyring.as_str())];
    assert!(cluster.told_with("ceph health", &put).await?.success);
    Ok(())
}

#[tokio::test]
async fn ceph_is_told_how_to_connect_before_the_commands_own_words() -> TestResult {
    let cluster = Cluster::new()?;
    cluster.says("any", "ok\n", "", 0)?;
    for command in [
        "ceph -s",
        "ceph osd tree --format json",
        "ceph orch ps --daemon_type mgr --refresh",
        "ceph osd set noout",
    ] {
        let told = cluster.told(command).await?;
        assert!(told.success, "{command}: {told:?}");
        assert_eq!(told.output, "[stdout]\nok\n");
    }
    let connects = cluster.connects(10);
    assert_eq!(
        cluster.calls(),
        [
            format!("{connects} -s"),
            format!("{connects} orch ps --daemon_type mgr --refresh"),
            format!("{connects} osd set noout"),
            format!("{connects} osd tree --format json"),
        ]
    );
    // Nothing of the agent's own environment, and a home that is gone with the command.
    let seen = fs::read_to_string(cluster.dir.path().join("env"))?;
    let mut seen: BTreeMap<&str, &str> = seen
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    seen.remove("PWD");
    assert_eq!(seen.keys().copied().collect::<Vec<_>>(), ["HOME", "PATH"]);
    assert_eq!(seen["PATH"], DEFAULT_SPAWN_PATH);
    assert!(!Path::new(seen["HOME"]).exists());
    Ok(())
}

#[test]
fn ceph_may_connect_for_half_of_the_commands_time() {
    for (milliseconds, seconds) in [
        (120_000, 10),
        (20_000, 10),
        (10_000, 5),
        (5_000, 2),
        (3_999, 1),
        (300, 1),
        (0, 1),
    ] {
        let limit = Duration::from_millis(milliseconds);
        assert_eq!(connect_seconds(limit), seconds, "{milliseconds}");
    }
    // The look has a reason of its own before the agent gives it up.
    assert!(LOOK_LIMIT < DEFAULT_PROBE_TIMEOUT);
    assert!(Duration::from_secs(LOOK_CONNECT_SECONDS) < LOOK_LIMIT);
}

#[test]
fn an_option_of_cephs_own_is_never_a_commands_to_choose() -> TestResult {
    let rows = [
        ("health --id admin", "--id"),
        ("health --id=admin", "--id=admin"),
        ("--keyring /etc/ceph/admin.keyring health", "--keyring"),
        ("health --keyr /x", "--keyr"),
        ("health -k /x", "-k"),
        ("health -n client.admin", "-n"),
        ("health --name=client.admin", "--name=client.admin"),
        ("health --user admin", "--user"),
        ("-c /tmp/other.conf health", "-c"),
        ("health --conf=/tmp/other.conf", "--conf=/tmp/other.conf"),
        ("health --cluster backup", "--cluster"),
        ("health -m 192.0.2.9", "-m"),
        ("health --mon-host=192.0.2.9", "--mon-host=192.0.2.9"),
        ("health --mon_host 192.0.2.9", "--mon_host"),
        ("health --connect-timeout 0", "--connect-timeout"),
        ("health --admin-daemon /run/x.asok", "--admin-daemon"),
        ("health --log-file=/tmp/x", "--log-file=/tmp/x"),
        ("osd dump -o /tmp/x", "-o"),
        ("health --format=xml", "--format=xml"),
        ("health -fjson", "-fjson"),
        ("health --", "--"),
        ("health -", "-"),
        ("-sw", "-sw"),
    ];
    let env = EnvSource::new();
    for (words, option) in rows {
        let command = guarded(&format!("ceph {words}"))?;
        assert_eq!(foreign_option(&command.args), Some(option), "{words}");
        let refusal = prepare_refusal(&env, &command).unwrap_or_default();
        let why = format!("Refused by the Ceph AI agent: \"{option}\" is an option to ceph itself, and the agent alone chooses the cluster, client, keyring and files ceph uses (it passes --conf, --keyring, --id and --connect-timeout), so \"");
        assert!(refusal.starts_with(&why), "{refusal}");
        assert!(refusal.ends_with("\" does not run."), "{refusal}");
    }
    for words in [
        "health detail",
        "-s",
        "osd tree --format json",
        "osd tree --format=json-pretty",
        "df -f plain",
        "orch ps --daemon_type mgr --service-name mgr --refresh",
        "orch ps --daemon-type osd --service_name osd.all",
    ] {
        let command = guarded(&format!("ceph {words}"))?;
        assert_eq!(foreign_option(&command.args), None, "{words}");
    }
    let docker = guarded("docker ps")?;
    assert_eq!(
        prepare_refusal(&env, &docker).as_deref(),
        Some("Refused by the Ceph AI agent: this executor runs ceph for a Ceph cluster only, not \"docker\" for a CephCluster.")
    );
    Ok(())
}

#[test]
fn cephs_search_for_other_keyrings_is_left_out() {
    let search = default_search("oneuptime-ai");
    let agents = "/srv/ceph/ai.keyring";
    let denied = format!("{search}{ACCESS_DENIED}");
    assert_eq!(
        without_search_for_other_keyrings(&denied, agents),
        ACCESS_DENIED
    );
    assert_eq!(without_search_for_other_keyrings(&search, agents), "");
    let usual = "/etc/ceph/ceph.client.oneuptime-ai.keyring";
    let missing = keyring_missing(agents);
    // What names the agent's own keyring is the reason, and everything else is not touched.
    for (printed, keyring) in [
        (search.as_str(), usual),
        (missing.as_str(), agents),
        ("", agents),
        ("warning: slow\n", agents),
        (AUTH_REJECTED, agents),
        ("auth: unable to find a keyring on the moon\n", agents),
    ] {
        assert_eq!(without_search_for_other_keyrings(printed, keyring), printed);
    }
}

#[test]
fn the_last_line_and_what_stands_before_it_say_why_ceph_failed() {
    let keyring = "/etc/ceph/ceph.client.oneuptime-ai.keyring";
    let of_the_agents = [
        (keyring_missing(keyring), CephFailure::KeyringMissing),
        (keyring_unreadable(keyring), CephFailure::KeyringUnreadable),
        (keyring_invalid(keyring), CephFailure::KeyringInvalid),
        // A search alone decides nothing, and one for another keyring is not the reason.
        (
            format!("{}{ACCESS_DENIED}", default_search("oneuptime-ai")),
            CephFailure::AccessDenied,
        ),
        (
            format!("{}{AUTH_REJECTED}", default_search("ghost")),
            CephFailure::AuthRejected,
        ),
    ];
    for (printed, failure) in &of_the_agents {
        assert_eq!(classify(printed, keyring), Some(*failure), "{printed}");
    }
    let rows = [
        (CONF_MISSING, Some(CephFailure::ConfUnreadable)),
        (CONF_INVALID, Some(CephFailure::ConfInvalid)),
        (NO_MONITORS, Some(CephFailure::NoMonitors)),
        (
            MONITORS_UNRESOLVABLE,
            Some(CephFailure::MonitorsUnresolvable),
        ),
        (AUTH_REJECTED, Some(CephFailure::AuthRejected)),
        ("timed out\n", Some(CephFailure::MonitorsUnreachable)),
        (
            "[errno 110] RADOS timed out (error connecting to the cluster)\n",
            Some(CephFailure::MonitorsUnreachable),
        ),
        (
            "[errno 5] RADOS I/O error (error connecting to the cluster)\n",
            Some(CephFailure::NotConnected),
        ),
        (ACCESS_DENIED, Some(CephFailure::AccessDenied)),
        (MGR_ACCESS_DENIED, Some(CephFailure::AccessDenied)),
        (
            "Error EPERM: not permitted\n",
            Some(CephFailure::AccessDenied),
        ),
        (NO_ORCHESTRATOR, Some(CephFailure::NoOrchestrator)),
        (
            "Error EOPNOTSUPP: orchestrator not available\n",
            Some(CephFailure::NoOrchestrator),
        ),
        (
            "Error ENOENT: Module not found: 'balancer'\n",
            Some(CephFailure::MgrModule),
        ),
        (
            "Error ENOTSUP: Module 'x' is not enabled\n",
            Some(CephFailure::MgrModule),
        ),
        (
            "Error ENOENT: osd.99 does not exist\n",
            Some(CephFailure::NotFound),
        ),
        (
            "Error EAGAIN: pg 1.0 has no primary osd\n",
            Some(CephFailure::Busy),
        ),
        ("Error EBUSY: in progress\n", Some(CephFailure::Busy)),
        (UNKNOWN_COMMAND, Some(CephFailure::UnknownCommand)),
        (
            "Error EINVAL: osd weight must be between 0 and 1\n",
            Some(CephFailure::InvalidArgument),
        ),
        (
            "no valid command found; 10 closest matches:\npg stat\n",
            Some(CephFailure::UnknownCommand),
        ),
        ("Error EIO: something\n", None),
        ("Traceback (most recent call last):\nKeyError: 'x'\n", None),
        ("", None),
        ("  \n", None),
    ];
    for (printed, failure) in rows {
        assert_eq!(classify(printed, keyring), failure, "{printed}");
    }
}

#[test]
fn every_failure_says_what_to_change() {
    let usual = CephConnection::from_env(&EnvSource::new());
    for (index, failure) in FAILURES.into_iter().enumerate() {
        let of_a_read = advice(failure, &usual, false);
        assert!(of_a_read.ends_with('.') && of_a_read.len() > 20);
        // A look ends with one of the first, and OneUptime keeps this much of it.
        assert!(index > 10 || of_a_read.len() <= MAX_POSTURE_STRING_LENGTH);
    }
    assert_eq!(
        advice(CephFailure::AccessDenied, &usual, false),
        format!("client.oneuptime-ai may not read this: give it the read caps with ceph auth caps client.oneuptime-ai {READ_CAPS}.")
    );
    assert_eq!(
        advice(CephFailure::AccessDenied, &usual, true),
        "client.oneuptime-ai's caps do not allow this change: give it the fixes caps from the Ceph agent's README (ceph auth caps client.oneuptime-ai ...), or leave this change to a person."
    );
}

/// What OneUptime is told of a command that ceph did not carry out: ceph's own reason, then
/// what to change, with the exit code and all that ceph printed.
#[tokio::test]
async fn a_failed_command_says_cephs_reason_and_what_to_change() -> TestResult {
    let cluster = Cluster::new()?;
    let connection = cluster.connection();
    let keyring = &connection.keyring.path;
    let not_found = "[errno 2] RADOS object not found (error connecting to the cluster)";
    let denied = "[errno 13] RADOS permission denied (error connecting to the cluster)";
    let secret = "Error EIO: token=abcdef0123456789abcdef";
    let rows = [
        (
            "ceph health",
            "timed out\n".to_string(),
            1,
            "timed out.".to_string(),
            Some(CephFailure::MonitorsUnreachable),
        ),
        (
            "ceph health",
            AUTH_REJECTED.to_string(),
            13,
            format!("{denied}."),
            Some(CephFailure::AuthRejected),
        ),
        (
            "ceph health",
            keyring_missing(keyring),
            1,
            format!("{not_found}."),
            Some(CephFailure::KeyringMissing),
        ),
        (
            "ceph health",
            keyring_unreadable(keyring),
            13,
            format!("{denied}."),
            Some(CephFailure::KeyringUnreadable),
        ),
        (
            "ceph osd tree",
            ACCESS_DENIED.to_string(),
            13,
            "Error EACCES: access denied.".to_string(),
            Some(CephFailure::AccessDenied),
        ),
        (
            "ceph osd set noout",
            ACCESS_DENIED.to_string(),
            13,
            "Error EACCES: access denied.".to_string(),
            Some(CephFailure::AccessDenied),
        ),
        (
            "ceph orch ls",
            NO_ORCHESTRATOR.to_string(),
            2,
            "Error ENOENT: No orchestrator configured (try `ceph orch set backend`).".to_string(),
            Some(CephFailure::NoOrchestrator),
        ),
        (
            "ceph pg repair 1.0",
            "Error EAGAIN: pg 1.0 has no primary osd\n".to_string(),
            11,
            "Error EAGAIN: pg 1.0 has no primary osd.".to_string(),
            Some(CephFailure::Busy),
        ),
        (
            "ceph pg stat",
            UNKNOWN_COMMAND.to_string(),
            22,
            "Error EINVAL: invalid command.".to_string(),
            Some(CephFailure::UnknownCommand),
        ),
        // Nobody has advice for these: ceph's own reason alone, with its secrets masked.
        (
            "ceph df",
            "Traceback\nKeyError: 'pgmap'\n".to_string(),
            1,
            "KeyError: 'pgmap'".to_string(),
            None,
        ),
        (
            "ceph df",
            format!("{secret}\n"),
            5,
            redact_output(CEPH, "ceph", secret),
            None,
        ),
    ];
    for (command, printed, code, reason, failure) in rows {
        cluster.says("any", "", &printed, code)?;
        let told = cluster.told(command).await?;
        let is_change = guarded(command)?.tier != ResourceCommandTier::Read;
        let advice = failure.map(|failure| advice(failure, &connection, is_change));
        let advice = advice
            .map(|advice| format!(" {advice}"))
            .unwrap_or_default();
        let expected = format!("Exit code {code}: {reason}{advice}");
        assert_eq!(told.error_message, Some(expected), "{command}");
        assert_eq!((told.success, told.exit_code), (false, Some(code)));
        assert!(told.output.starts_with("[stderr]\n"), "{}", told.output);
        assert!(!format!("{told:?}").contains("abcdef0123456789"));
    }
    Ok(())
}

/// The search for keyrings that are not the agent's tells a person nothing: a run that went well
/// shows without it.
#[tokio::test]
async fn a_command_that_went_well_shows_what_ceph_printed() -> TestResult {
    let cluster = Cluster::new()?;
    let printed = format!("{}warning: slow\n", default_search("oneuptime-ai"));
    cluster.says("any", "HEALTH_OK\n", &printed, 0)?;
    let told = cluster.told("ceph health").await?;
    assert_eq!(
        (told.success, told.exit_code, told.error_message),
        (true, Some(0), None)
    );
    assert_eq!(
        told.output,
        "[stdout]\nHEALTH_OK\n\n[stderr]\nwarning: slow\n"
    );
    Ok(())
}

#[tokio::test]
async fn a_command_that_is_ended_says_what_that_can_mean() -> TestResult {
    let cluster = Cluster::new()?;
    let connection = cluster.connection();
    let conf = &connection.conf.path;
    let silence = format!("Killed (timeout 2000ms): ceph produced no output at all, so the Ceph cluster never answered: the monitors in {conf} (mon_host) may be unreachable from this agent (TCP 3300 and 6789), or the command waits for a mgr that is not running (pg, df, osd df, crash, orch and balancer commands need an active mgr: check ceph mgr stat).");
    let changed = "The change may already have reached the monitors, which apply it on their own: check ceph status and ceph health detail before running it again.";
    let by_a_signal = "Killed (by a signal): ceph did not come to its end.";
    let limit = Duration::from_secs(2);
    let (read, change) = (ResourceCommandTier::Read, ResourceCommandTier::RiskyWrite);
    let out_of_time = SandboxCapture {
        timed_out: true,
        ..SandboxCapture::default()
    };
    let after_output = SandboxCapture {
        stderr: "marked out osd.3.".to_string(),
        ..out_of_time.clone()
    };
    let signaled = SandboxCapture {
        signaled: true,
        ..SandboxCapture::default()
    };
    let never_started = SandboxCapture {
        spawn_error: Some((true, String::new())),
        ..SandboxCapture::default()
    };
    let not_installed = "ceph is not installed here (/usr/bin/ceph was not found).";
    for (tier, captured, expected) in [
        (read, &out_of_time, silence.clone()),
        (change, &out_of_time, format!("{silence} {changed}")),
        (read, &after_output, "Killed (timeout 2000ms)".to_string()),
        (
            change,
            &after_output,
            format!("Killed (timeout 2000ms). {changed}"),
        ),
        (read, &signaled, by_a_signal.to_string()),
        (change, &signaled, format!("{by_a_signal} {changed}")),
        (change, &never_started, not_installed.to_string()),
    ] {
        let ended = told(&connection, tier, "/usr/bin/ceph", limit, captured.clone());
        assert_eq!(ended.error, Some(expected), "{captured:?}");
        assert_eq!((ended.success, ended.exit_code), (false, -1));
    }

    // Through the sandbox: ceph is ended at its limit, and says the same.
    cluster.never_answers()?;
    let mut command = guarded("ceph pg stat")?;
    command.timeout_in_ms = 1_000;
    let (env, ceph) = (cluster.env(&[]), cluster.program());
    let ended = super::execute(&env, &command, &ceph, Duration::from_secs(1)).await;
    let means = what_silence_means(&connection);
    let expected = format!("Killed (timeout 1000ms): ceph produced no output at all, so {means}.");
    assert_eq!(ended.error, Some(expected));
    Ok(())
}

#[tokio::test]
async fn the_look_says_the_release_and_the_health_of_the_cluster() -> TestResult {
    let cluster = Cluster::new()?;
    let connection = cluster.connection();
    let how = |health: Value, checks: Value, is_mixed: Value| {
        json!({
            "clientId": "oneuptime-ai",
            "confPath": connection.conf.path,
            "keyringPath": connection.keyring.path,
            "health": health,
            "healthChecks": checks,
            "mixedVersions": is_mixed,
        })
    };
    let versions = json!({"mon": {RELEASED: 3}, "osd": {RELEASED: 12}, "overall": {RELEASED: 15}});
    // The search for keyrings is no failure.
    let search = default_search("oneuptime-ai");
    cluster.says("versions", &format!("\n{versions}"), &search, 0)?;
    cluster.says("health", HEALTH_WARN, "", 0)?;
    let seen = cluster.look(&[]).await;
    assert!(seen.reachable, "{seen:?}");
    assert_eq!(
        seen.tool_version.as_deref(),
        Some("ceph 19.2.3 squid (stable)")
    );
    assert_eq!(seen.reach_error, None);
    assert_eq!(
        details(&seen),
        how(
            json!("HEALTH_WARN"),
            json!("OSD_DOWN, PG_DEGRADED"),
            json!(false)
        )
    );
    let connects = cluster.connects(5);
    assert_eq!(
        cluster.calls(),
        [
            format!("{connects} health --format json"),
            format!("{connects} versions --format json"),
        ]
    );

    // Half way through an upgrade.
    let versions = json!({"overall": {EARLIER: 8, RELEASED: 7}});
    cluster.says("versions", &versions.to_string(), "", 0)?;
    cluster.says("health", HEALTH_OK, "", 0)?;
    let seen = cluster.look(&[]).await;
    assert_eq!(
        seen.tool_version.as_deref(),
        Some("ceph 18.2.4 reef (stable) (8 daemons), 19.2.3 squid (stable) (7 daemons)")
    );
    assert_eq!(
        details(&seen),
        how(json!("HEALTH_OK"), Value::Null, json!(true))
    );

    // ceph answered, but not as this agent knows it: the cluster is there, its facts are not.
    cluster.says("versions", "something else\n", "", 0)?;
    cluster.says("health", "something else\n", "", 0)?;
    let seen = cluster.look(&[]).await;
    assert!(seen.reachable);
    assert_eq!(seen.tool_version, None);
    assert_eq!(details(&seen), how(Value::Null, Value::Null, Value::Null));
    Ok(())
}

#[tokio::test]
async fn the_look_says_why_the_cluster_cannot_be_read() -> TestResult {
    let cluster = Cluster::new()?;
    let connection = cluster.connection();
    let why = |failure| advice(failure, &connection, false);
    let secret = "Error EIO: token=abcdef0123456789abcdef";
    let masked = redact_output(CEPH, "ceph", secret);
    let versions = json!({"overall": {RELEASED: 15}}).to_string();
    let rows = [
        ("any", AUTH_REJECTED, 13, why(CephFailure::AuthRejected)),
        (
            "any",
            "timed out\n",
            1,
            why(CephFailure::MonitorsUnreachable),
        ),
        ("any", ACCESS_DENIED, 13, why(CephFailure::AccessDenied)),
        (
            "any",
            secret,
            5,
            format!("ceph versions failed (exit code 5): {masked}"),
        ),
        (
            "any",
            "",
            7,
            "ceph versions failed (exit code 7).".to_string(),
        ),
        // One of the two answers, the other does not.
        (
            "health",
            MGR_ACCESS_DENIED,
            13,
            why(CephFailure::AccessDenied),
        ),
    ];
    let connects = json!({
        "clientId": "oneuptime-ai",
        "confPath": connection.conf.path,
        "keyringPath": connection.keyring.path,
    });
    for (command, printed, code, reason) in rows {
        if command == "health" {
            cluster.says("versions", &versions, "", 0)?;
        }
        cluster.says(command, "", printed, code)?;
        let seen = cluster.look(&[]).await;
        assert!(!seen.reachable, "{seen:?}");
        assert_eq!(seen.reach_error, Some(reason));
        assert_eq!(seen.tool_version, None);
        assert_eq!(details(&seen), connects);
    }

    // Not a word in time.
    let silent = Cluster::new()?;
    silent.never_answers()?;
    let (env, limit) = (silent.env(&[]), Duration::from_millis(300));
    let conf = &silent.connection().conf.path;
    assert_eq!(
        look(&env, &silent.program(), limit).await.reach_error,
        Some(format!("The Ceph cluster did not answer ceph versions within 300ms: check mon_host in {conf} and the network to the monitors (TCP 3300 and 6789)."))
    );

    // Without ceph, and without its keyring: nothing is started for the latter.
    let nowhere = silent.dir.path().join("no-such-ceph").display().to_string();
    assert_eq!(
        look(&env, &nowhere, limit).await.reach_error,
        Some(format!(
            "ceph is not installed here ({nowhere} was not found)."
        ))
    );
    let fresh = Cluster::new()?;
    let missing = fresh.dir.path().join("no.keyring").display().to_string();
    let seen = fresh.look(&[("CEPH_KEYRING", missing.as_str())]).await;
    let reason = seen.reach_error.unwrap_or_default();
    let start = format!("The keyring {missing} is not in the agent's container. ");
    assert!(reason.starts_with(&start), "{reason}");
    assert_eq!(fresh.calls(), Vec::<String>::new());
    Ok(())
}

#[test]
fn releases_and_health_are_read_defensively() {
    let quincy = "ceph version 17.2.7 (abcdef1234567) quincy (stable)";
    let without_overall = json!({"mon": {quincy: 3}, "osd": {quincy: 5}}).to_string();
    let quincy = "17.2.7 quincy (stable)".to_string();
    assert_eq!(releases(&without_overall), [(quincy, 8)]);
    let one_each = releases(&json!({"overall": {EARLIER: 1, RELEASED: 1}}).to_string());
    assert_eq!(
        shown_releases(&one_each).as_deref(),
        Some("ceph 18.2.4 reef (stable) (1 daemon), 19.2.3 squid (stable) (1 daemon)")
    );
    for (version, release) in [
        (
            "ceph version 19.2.3 (c92aebb2) squid (stable)",
            "19.2.3 squid (stable)",
        ),
        ("ceph version 19.2.3-dev", "19.2.3-dev"),
        ("  unknown  ", "unknown"),
    ] {
        assert_eq!(release_of(version), release);
    }
    assert_eq!(release_of(&"x".repeat(500)), "x".repeat(96));
    for answer in [
        "",
        "not json",
        "[]",
        "null",
        r#"{"overall":{}}"#,
        r#"{"overall":{"ceph version 19.2.3":"many"}}"#,
        r#"{"overall":{"ceph version 19.2.3":-1}}"#,
    ] {
        assert!(releases(answer).is_empty(), "{answer}");
    }
    assert_eq!(shown_releases(&[]), None);

    let codes = r#"{"status":"HEALTH_ERR","checks":{"MON_DOWN":{},"bad code":{},"__proto__":{}}}"#;
    assert_eq!(
        health_of(codes),
        Some(("HEALTH_ERR".to_string(), Some("MON_DOWN".to_string())))
    );
    for answer in [
        "",
        "HEALTH_OK",
        r#"{"status":"fine"}"#,
        r#"{"status":42}"#,
        "{}",
        "[1]",
    ] {
        assert_eq!(health_of(answer), None, "{answer}");
    }
}

/// Whether `text` holds what the guide quotes, where `...` stands for what differs.
fn holds(text: &str, quoted: &str) -> bool {
    let mut rest = text;
    quoted
        .split("...")
        .map(str::trim)
        .all(|part| match rest.split_once(part) {
            Some((_, after)) => {
                rest = after;
                true
            }
            None => false,
        })
}

/// A person looks a message up in the guide's table (`agents/CephAgent/README.md`): the agent
/// says each of them as it stands there.
#[tokio::test]
async fn the_agent_says_every_message_its_guide_explains() -> TestResult {
    let guide = "../../../agents/CephAgent/README.md";
    let guide = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(guide))?;
    let rows = guide
        .lines()
        .skip_while(|line| !line.starts_with("| What you see "))
        .skip(2)
        .take_while(|line| line.starts_with('|'));
    let seen: Vec<&str> = rows.filter_map(|row| row.split('|').nth(1)).collect();
    let quoted: Vec<&str> = seen
        .iter()
        .flat_map(|seen| seen.split('`').skip(1).step_by(2))
        .collect();
    assert!(quoted.len() >= 12, "{quoted:?}");

    let usual = CephConnection::from_env(&EnvSource::new());
    let unreadable = [
        Unreadable::Missing,
        Unreadable::NotAFile,
        Unreadable::NotAllowed,
    ];
    let mut said: Vec<String> = unreadable
        .into_iter()
        .flat_map(|why| [usual.conf_problem(why), usual.keyring_problem(why)])
        .collect();
    for failure in FAILURES {
        said.extend([false, true].map(|is_change| advice(failure, &usual, is_change)));
    }
    let (read, limit) = (ResourceCommandTier::Read, Duration::from_secs(30));
    let no_answer = SandboxCapture {
        stderr: "timed out\n".to_string(),
        exit_code: Some(1),
        ..SandboxCapture::default()
    };
    let killed = SandboxCapture {
        timed_out: true,
        ..SandboxCapture::default()
    };
    for captured in [no_answer, killed] {
        said.extend(told(&usual, read, "ceph", limit, captured).error);
    }
    let cluster = Cluster::new()?;
    let read_only = cluster.told_with("ceph osd set noout", &[]).await?;
    said.extend(read_only.error_message);
    for quoted in quoted {
        let is_said = said.iter().any(|text| holds(text, quoted));
        assert!(is_said, "the agent never says {quoted:?}");
    }
    Ok(())
}
