//! Comprehensive tests for `doctor/schedules.rs`, `doctor/schedules/backup.rs`,
//! and `doctor/schedules/doctor_schedule.rs`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use ou_ops::doctor::finding::{report_finding_of, Finding, Report, Skipped, Target};
use ou_ops::doctor::schedules::{
    awaits_host_reports, backup_schedule_settings_of, describe_host_checks_answer,
    doctor_schedule_setting_of, every_minutes_of, host_checks_body_of, own_cron_job_of,
    schedule_backups, schedule_doctor, schedule_path_of, scheduled_every_of, scheduled_path_of,
    scheduled_time_of, send_host_checks, shell_word, stopped_body_of, time_of, BackupScheduleMode,
    DoctorScheduleMode, ScheduleEffects, SystemScheduleEffects, BACKUP_CRON_FILE,
    BACKUP_SYSTEMD_SERVICE, BACKUP_SYSTEMD_TIMER, DOCTOR_CRON_FILE, DOCTOR_SYSTEMD_SERVICE,
    DOCTOR_SYSTEMD_TIMER, HOST_CHECKS_PATH,
};
use ou_ops::http::Answer;
use ou_ops::runner::Finished;
use ou_ops::settings::Settings;
use serde_json::json;

use crate::common::{serve, TestResult};

#[derive(Default)]
struct MockEffects {
    platform: String,
    is_root: bool,
    user: String,
    home: String,
    sudo_user: String,
    exec_path: String,
    files: RefCell<HashMap<PathBuf, String>>,
    dirs: RefCell<HashSet<PathBuf>>,
    bins: HashMap<String, String>,
    cmd_rules: RefCell<Vec<(String, Finished)>>,
    fail_writes: HashSet<PathBuf>,
    fail_removes: HashSet<PathBuf>,
    cron_running: Option<bool>,
    crontabs: RefCell<HashMap<String, String>>,
    crontab_read_error: Option<String>,
    crontab_write_error: Option<String>,
}

impl MockEffects {
    fn linux(root: bool) -> Self {
        let mut bins = HashMap::new();
        bins.insert("crontab".to_string(), "/usr/bin/crontab".to_string());
        bins.insert("docker".to_string(), "/usr/bin/docker".to_string());
        bins.insert("bash".to_string(), "/bin/bash".to_string());
        bins.insert("node".to_string(), "/usr/bin/node".to_string());
        let mut dirs = HashSet::new();
        dirs.insert(PathBuf::from("/run/systemd/system"));
        dirs.insert(PathBuf::from("/etc/cron.d"));
        let mut files = HashMap::new();
        files.insert(PathBuf::from("/usr/bin/docker"), String::new());
        files.insert(PathBuf::from("/usr/bin/node"), String::new());
        Self {
            platform: "linux".to_string(),
            is_root: root,
            user: if root { "root" } else { "ubuntu" }.to_string(),
            home: if root { "/root" } else { "/home/ubuntu" }.to_string(),
            sudo_user: String::new(),
            exec_path: "/usr/bin/node".to_string(),
            files: RefCell::new(files),
            dirs: RefCell::new(dirs),
            bins,
            cmd_rules: RefCell::new(Vec::new()),
            fail_writes: HashSet::new(),
            fail_removes: HashSet::new(),
            cron_running: Some(true),
            crontabs: RefCell::new(HashMap::new()),
            crontab_read_error: None,
            crontab_write_error: None,
        }
    }

    fn set_file(&self, path: &str, contents: &str) {
        self.files
            .borrow_mut()
            .insert(PathBuf::from(path), contents.to_string());
    }

    fn set_rule(&self, needle: &str, res: Finished) {
        self.cmd_rules.borrow_mut().push((needle.to_string(), res));
    }
}

impl ScheduleEffects for MockEffects {
    fn platform(&self) -> &str {
        &self.platform
    }
    fn is_root(&self) -> bool {
        self.is_root
    }
    fn user(&self) -> &str {
        &self.user
    }
    fn home(&self) -> &str {
        &self.home
    }
    fn sudo_user(&self) -> &str {
        &self.sudo_user
    }
    fn exec_path(&self) -> &str {
        &self.exec_path
    }
    fn exists(&self, path: &Path) -> bool {
        self.files.borrow().contains_key(path) || self.dirs.borrow().contains(path)
    }
    fn read(&self, path: &Path) -> Option<String> {
        self.files.borrow().get(path).cloned()
    }
    fn list(&self, dir: &Path) -> Vec<String> {
        let mut names = Vec::new();
        for p in self.files.borrow().keys() {
            if p.parent() == Some(dir) {
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    names.push(name.to_string());
                }
            }
        }
        names.sort();
        names
    }
    fn write(&self, path: &Path, text: &str) -> Result<(), String> {
        if self.fail_writes.contains(path) {
            return Err("EACCES".to_string());
        }
        self.files
            .borrow_mut()
            .insert(path.to_path_buf(), text.to_string());
        Ok(())
    }
    fn remove(&self, path: &Path) -> Result<(), String> {
        if self.fail_removes.contains(path) {
            return Err("EPERM".to_string());
        }
        self.files.borrow_mut().remove(path);
        Ok(())
    }
    fn which(&self, name: &str, _path_env: &str) -> Option<String> {
        self.bins.get(name).cloned()
    }
    fn run(&self, program: &str, args: &[&str], input: Option<&str>) -> Finished {
        let joined = format!("{program} {}", args.join(" "));
        if program == "crontab" {
            let user_key = args
                .windows(2)
                .find(|w| w[0] == "-u")
                .map(|w| w[1].to_string())
                .unwrap_or_else(|| self.user.clone());
            if args.contains(&"-l") {
                if let Some(err) = &self.crontab_read_error {
                    return Finished {
                        stderr: err.clone(),
                        ..Finished::exited(1, "")
                    };
                }
                return match self.crontabs.borrow().get(&user_key) {
                    Some(text) => Finished::exited(0, text),
                    None => Finished {
                        stderr: format!("no crontab for {user_key}"),
                        ..Finished::exited(1, "")
                    },
                };
            }
            if let Some(err) = &self.crontab_write_error {
                return Finished {
                    stderr: err.clone(),
                    ..Finished::exited(1, "")
                };
            }
            if let Some(text) = input {
                self.crontabs
                    .borrow_mut()
                    .insert(user_key, text.to_string());
            }
            return Finished::exited(0, "");
        }
        for (needle, res) in self.cmd_rules.borrow().iter().rev() {
            if joined.contains(needle.as_str()) {
                return res.clone();
            }
        }
        if program == "systemctl" && args.first() == Some(&"is-enabled") {
            return Finished::exited(0, "enabled\n");
        }
        if program == "systemctl" && args.first() == Some(&"is-active") {
            return Finished::exited(0, "active\n");
        }
        Finished::exited(0, "")
    }
    fn is_cron_running(&self) -> Option<bool> {
        self.cron_running
    }
}

#[tokio::test]
async fn host_checks_helpers_send_and_system_schedule_effects() -> TestResult {
    for (raw, expected) in [
        ("5m", Some(5)),
        ("10m", Some(10)),
        ("15m", Some(15)),
        ("30m", Some(30)),
        ("1h", Some(60)),
        ("2h", None),
    ] {
        assert_eq!(every_minutes_of(raw), expected);
    }

    let report = Report {
        schema_version: 1,
        tool: "npm-run-doctor",
        tool_version: Some("18.8.0".to_string()),
        version: Some("18.8.0".to_string()),
        checked_at: "2026-12-12T12:00:00Z".to_string(),
        target: Target {
            kind: "compose",
            context: None,
            namespace: None,
            release: None,
            folder: Some("/srv/ou".to_string()),
            host: Some("ou.example.com".to_string()),
        },
        findings: vec![
            report_finding_of(&Finding::fix("f1", "host fix", "do x")),
            report_finding_of(&Finding::ok("ok1", "fine")),
        ],
        skipped: vec![Skipped {
            id: "s1".to_string(),
            source: "host",
            component: None,
            title: "skipped".to_string(),
            fix: Some("fix".to_string()),
        }],
        summary: "1 thing to fix.".to_string(),
        exit_code: 1,
    };
    let body = host_checks_body_of(&report, Some(15));
    assert_eq!(body["everyMinutes"], 15);
    assert_eq!(body["report"]["findings"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["report"]["skipped"].as_array().map(Vec::len), Some(1));
    assert_eq!(stopped_body_of()["stopped"], true);

    assert!(awaits_host_reports(Some(
        &json!({"hostChecks": [{"source": "host"}]})
    )));
    assert!(!awaits_host_reports(Some(
        &json!({"hostChecks": [{"source": "other"}]})
    )));
    assert!(!awaits_host_reports(None));

    // describe_host_checks_answer all branches
    assert!(
        describe_host_checks_answer(
            Some(&Ok(Answer {
                status: 200,
                body: String::new(),
                json: None
            })),
            "http://localhost"
        )
        .told
    );
    assert!(describe_host_checks_answer(None, "http://localhost")
        .message
        .is_some_and(|m| m.contains("no answer")));
    assert!(describe_host_checks_answer(
        Some(&Err("ECONNREFUSED".to_string())),
        "http://localhost"
    )
    .message
    .is_some_and(|m| m.contains("ECONNREFUSED")));
    assert!(describe_host_checks_answer(
        Some(&Ok(Answer {
            status: 404,
            body: String::new(),
            json: None
        })),
        "http://localhost"
    )
    .message
    .is_some_and(|m| m.contains("does not take the doctor's reports yet")));
    assert!(describe_host_checks_answer(
        Some(&Ok(Answer {
            status: 401,
            body: String::new(),
            json: None
        })),
        "http://localhost"
    )
    .message
    .is_some_and(|m| m.contains("HTTP 401")));
    assert!(describe_host_checks_answer(
        Some(&Ok(Answer {
            status: 503,
            body: String::new(),
            json: None
        })),
        "http://localhost"
    )
    .message
    .is_some_and(|m| m.contains("HTTP 503")));

    // send_host_checks: placeholder secret vs real loopback server
    let placeholder_settings = Settings::parse("ONEUPTIME_SECRET=secret\n");
    assert!(
        !send_host_checks(&placeholder_settings, stopped_body_of())
            .await
            .told
    );

    let addr =
        serve(Router::new().route(HOST_CHECKS_PATH, post(|| async { StatusCode::OK }))).await?;
    let real_settings = Settings::parse(&format!(
        "ONEUPTIME_SECRET=real-long-cluster-secret-12345\nONEUPTIME_HTTP_PORT=127.0.0.1:{}\n",
        addr.port()
    ));
    assert!(
        send_host_checks(&real_settings, stopped_body_of())
            .await
            .told
    );

    // shell_word, schedule_path_of, scheduled_path_of
    assert_eq!(shell_word("/usr/bin/node"), "/usr/bin/node");
    assert_eq!(shell_word("a b'c"), "'a b'\"'\"'c'");
    let sp = schedule_path_of("/opt/node/bin/node", Some("/opt/docker/bin/docker"));
    assert!(sp.starts_with("/opt/node/bin:/opt/docker/bin:"));
    assert_eq!(
        scheduled_path_of("Environment=PATH=/opt/bin:/usr/bin HOME=/root\n").as_deref(),
        Some("/opt/bin:/usr/bin")
    );
    assert_eq!(
        scheduled_path_of("0 3 * * * PATH='/opt/my bin:/usr/bin' /bin/bash\n").as_deref(),
        Some("/opt/my bin:/usr/bin")
    );

    // SystemScheduleEffects real host methods against tempdir
    let dir = tempfile::tempdir()?;
    let env_map: HashMap<String, String> = [
        ("USER".to_string(), "tester".to_string()),
        ("HOME".to_string(), dir.path().display().to_string()),
        ("SUDO_USER".to_string(), "alice".to_string()),
    ]
    .into_iter()
    .collect();
    let sys = SystemScheduleEffects::from_system(&env_map);
    assert!(!sys.platform().is_empty());
    assert_eq!(sys.user(), "tester");
    assert_eq!(sys.sudo_user(), "alice");
    assert!(!sys.exec_path().is_empty());
    let file_p = dir.path().join("unit.txt");
    sys.write(&file_p, "hello")?;
    assert!(sys.exists(&file_p));
    assert_eq!(sys.read(&file_p).as_deref(), Some("hello"));
    assert!(sys.list(dir.path()).contains(&"unit.txt".to_string()));
    sys.remove(&file_p)?;
    assert!(!sys.exists(&file_p));
    assert!(sys.which("sh", "/bin:/usr/bin").is_some());
    assert_eq!(sys.which("nonexistent-bin-xyz", "/bin::/usr/bin"), None);
    let _ = sys.is_cron_running();
    let res = sys.run("sh", &["-c", "cat"], Some("ping"));
    assert!(res.succeeded() && res.stdout == "ping");
    Ok(())
}

#[test]
fn backup_schedule_covers_systemd_cron_crontab_reconcile_duplicates_and_off() {
    assert_eq!(time_of("3:05").map(|t| t.text).as_deref(), Some("03:05"));
    assert_eq!(time_of("24:00"), None);
    assert_eq!(time_of("12:60"), None);
    assert_eq!(time_of("bad"), None);

    let (m_inv, _, probs) = backup_schedule_settings_of(&Settings::parse(
        "BACKUP_SCHEDULE=weekly\nBACKUP_AT=99:99\n",
    ));
    assert_eq!(m_inv, BackupScheduleMode::Invalid);
    assert_eq!(probs.len(), 2);

    assert_eq!(
        scheduled_time_of("OnCalendar=*-*-* 04:15:00\n").as_deref(),
        Some("04:15")
    );
    assert_eq!(
        scheduled_time_of("30 2 * * * root cmd\n").as_deref(),
        Some("02:30")
    );

    // own_cron_job_of: relative ~/ path, npm run backup, skips env vars and managed blocks
    let managed = "# BEGIN OneUptime backup of /home/u/ou (npm start writes this from BACKUP_SCHEDULE and BACKUP_AT in config.env)\n0 3 * * * /home/u/ou/backup.sh\n# END OneUptime backup of /home/u/ou\nPATH=/usr/bin\n0 4 * * * cd ~/ou && npm run backup\n";
    assert!(own_cron_job_of(managed, "/home/u/ou", "/home/u").is_some());

    let folder = Path::new("/srv/oneuptime");
    let env: HashMap<String, String> = [
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        (
            "DOCKER_HOST".to_string(),
            "unix:///var/run/docker.sock".to_string(),
        ),
    ]
    .into_iter()
    .collect();
    let daily = Settings::parse(
        "BACKUP_SCHEDULE=daily\nBACKUP_AT=03:30\nDATABASE_BACKUP_DIRECTORY=/Backups\n",
    );
    let off = Settings::parse("BACKUP_SCHEDULE=off\n");

    // 1. No backup.sh -> empty
    let fx = MockEffects::linux(true);
    assert!(schedule_backups(folder, &daily, &env, true, None, &fx)
        .findings
        .is_empty());

    // 2. Non-linux -> backup-schedule-not-linux
    let mut fx_mac = MockEffects::linux(false);
    fx_mac.platform = "darwin".to_string();
    fx_mac.set_file("/srv/oneuptime/backup.sh", "");
    assert_eq!(
        schedule_backups(folder, &daily, &env, true, None, &fx_mac).findings[0]
            .id
            .as_deref(),
        Some("backup-schedule-not-linux")
    );

    // 3. Unsupported folder characters
    let fx_bad_dir = MockEffects::linux(true);
    fx_bad_dir.set_file("/srv/bad$dir/backup.sh", "");
    assert_eq!(
        schedule_backups(
            Path::new("/srv/bad$dir"),
            &daily,
            &env,
            true,
            None,
            &fx_bad_dir
        )
        .findings[0]
            .id
            .as_deref(),
        Some("backup-schedule-folder-unsupported")
    );

    // 4. Fresh install via systemd (root): apply=false -> backup-not-scheduled; apply=true -> installs & verifies
    let fx_sysd = MockEffects::linux(true);
    fx_sysd.set_file("/srv/oneuptime/backup.sh", "");
    let check_only = schedule_backups(folder, &daily, &env, false, None, &fx_sysd);
    assert_eq!(
        check_only.findings[0].id.as_deref(),
        Some("backup-not-scheduled")
    );

    let installed = schedule_backups(folder, &daily, &env, true, None, &fx_sysd);
    assert!(installed
        .findings
        .iter()
        .any(|f| f.id.as_deref() == Some("backup-scheduled")));
    assert!(!installed.lines.is_empty());

    // Out-of-date time: apply=false -> backup-schedule-out-of-date; apply=true -> updates cleanly
    let later = Settings::parse("BACKUP_SCHEDULE=daily\nBACKUP_AT=05:00\n");
    let ood = schedule_backups(folder, &later, &env, false, None, &fx_sysd);
    assert_eq!(
        ood.findings[0].id.as_deref(),
        Some("backup-schedule-out-of-date")
    );
    let updated = schedule_backups(folder, &later, &env, true, None, &fx_sysd);
    assert!(updated
        .lines
        .iter()
        .any(|l| l.contains("BACKUP_AT is 05:00")));

    // Systemd timer off -> auto-re-enabled on apply=true, warned on apply=false, systemctl error warned
    fx_sysd.set_rule("is-active", Finished::exited(3, "inactive\n"));
    let not_run = schedule_backups(folder, &later, &env, false, None, &fx_sysd);
    assert_eq!(
        not_run.findings[0].id.as_deref(),
        Some("backup-schedule-not-running")
    );
    let reenabled = schedule_backups(folder, &later, &env, true, None, &fx_sysd);
    assert!(reenabled.lines.iter().any(|l| l.contains("is on again")));
    fx_sysd.set_rule("is-enabled", Finished::not_run("no systemctl"));
    let sys_err = schedule_backups(folder, &later, &env, false, None, &fx_sysd);
    assert_eq!(
        sys_err.findings[0].id.as_deref(),
        Some("backup-schedule-not-running")
    );

    // Duplicate schedule (systemd + /etc/cron.d): apply=false warns twice; apply=true removes extra
    fx_sysd.cmd_rules.borrow_mut().clear();
    fx_sysd.set_file(
        BACKUP_CRON_FILE,
        "# Written by npm start for /srv/oneuptime, from BACKUP_SCHEDULE and BACKUP_AT in its config.env.\n0 5 * * * root cmd\n",
    );
    let twice = schedule_backups(folder, &later, &env, false, None, &fx_sysd);
    assert!(twice
        .findings
        .iter()
        .any(|f| f.id.as_deref() == Some("backup-schedule-twice")));
    let dedup = schedule_backups(folder, &later, &env, true, None, &fx_sysd);
    assert!(dedup
        .lines
        .iter()
        .any(|l| l.contains("was scheduled twice")));

    // BACKUP_SCHEDULE=off & enterprise scheduled backups: apply=false -> leftover; apply=true -> removed
    let off_check = schedule_backups(folder, &off, &env, false, None, &fx_sysd);
    assert_eq!(
        off_check.findings[0].id.as_deref(),
        Some("backup-schedule-left-over")
    );
    let ent_rm = schedule_backups(folder, &later, &env, true, Some(true), &fx_sysd);
    assert!(ent_rm
        .findings
        .iter()
        .any(|f| f.id.as_deref() == Some("backup-schedule-enterprise")));
    let off_clean = schedule_backups(folder, &off, &env, true, None, &fx_sysd);
    assert_eq!(
        off_clean.findings[0].id.as_deref(),
        Some("backup-schedule-off")
    );

    // 5. /etc/cron.d install (root without systemd) + cron daemon not running
    let mut fx_crond = MockEffects::linux(true);
    fx_crond
        .dirs
        .borrow_mut()
        .remove(Path::new("/run/systemd/system"));
    fx_crond.set_file("/srv/oneuptime/backup.sh", "");
    fx_crond.cron_running = Some(false);
    let crond_res = schedule_backups(folder, &daily, &env, true, None, &fx_crond);
    assert!(crond_res
        .findings
        .iter()
        .any(|f| f.id.as_deref() == Some("backup-schedule-not-running")));

    // 6. User crontab install (non-root) + own cron job detection in /etc/crontab, /etc/cron.d, spool
    let fx_user = MockEffects::linux(false);
    fx_user.set_file("/srv/oneuptime/backup.sh", "");
    let u_res = schedule_backups(folder, &daily, &env, true, None, &fx_user);
    assert!(u_res
        .findings
        .iter()
        .any(|f| f.id.as_deref() == Some("backup-scheduled")));

    // Operator's own cron job in /etc/crontab triggers removal of managed block
    fx_user.set_file("/etc/crontab", "0 2 * * * root /srv/oneuptime/backup.sh\n");
    let own_res = schedule_backups(folder, &daily, &env, true, None, &fx_user);
    assert!(own_res
        .findings
        .iter()
        .any(|f| f.id.as_deref() == Some("backup-schedule-own-cron")));

    // Failure modes: write failure, systemctl failure, no crontab / crontab read error
    let mut fx_fail = MockEffects::linux(true);
    fx_fail.set_file("/srv/oneuptime/backup.sh", "");
    fx_fail.fail_writes.insert(PathBuf::from(format!(
        "/etc/systemd/system/{BACKUP_SYSTEMD_SERVICE}"
    )));
    let wf = schedule_backups(folder, &daily, &env, true, None, &fx_fail);
    assert_eq!(wf.findings[0].id.as_deref(), Some("backup-schedule-failed"));

    let mut fx_no_sched = MockEffects::linux(false);
    fx_no_sched.set_file("/srv/oneuptime/backup.sh", "");
    fx_no_sched.crontab_read_error = Some("permission denied".to_string());
    let ns = schedule_backups(folder, &daily, &env, true, None, &fx_no_sched);
    assert!(ns.findings[0]
        .message
        .contains("crontab -l said permission denied"));

    // Spool & unmanaged systemd detection
    let mut fx_spool = MockEffects::linux(true);
    fx_spool.sudo_user = "alice".to_string();
    fx_spool.set_file("/srv/oneuptime/backup.sh", "");
    fx_spool.set_file(
        "/var/spool/cron/crontabs/bob",
        "0 1 * * * /srv/oneuptime/backup.sh\n",
    );
    let sp_res = schedule_backups(folder, &daily, &env, false, None, &fx_spool);
    assert_eq!(
        sp_res.findings[0].id.as_deref(),
        Some("backup-schedule-own-cron")
    );

    let fx_unmanaged = MockEffects::linux(true);
    fx_unmanaged.set_file("/srv/oneuptime/backup.sh", "");
    fx_unmanaged.set_file(
        &format!("/etc/systemd/system/{BACKUP_SYSTEMD_SERVICE}"),
        "[Service]\nExecStart=/srv/oneuptime/backup.sh\n",
    );
    let um_res = schedule_backups(folder, &daily, &env, false, None, &fx_unmanaged);
    assert_eq!(
        um_res.findings[0].id.as_deref(),
        Some("backup-schedule-own-cron")
    );

    // Write failure on timer file + systemctl failure
    let mut fx_tmr_fail = MockEffects::linux(true);
    fx_tmr_fail.set_file("/srv/oneuptime/backup.sh", "");
    fx_tmr_fail.fail_writes.insert(PathBuf::from(format!(
        "/etc/systemd/system/{BACKUP_SYSTEMD_TIMER}"
    )));
    assert_eq!(
        schedule_backups(folder, &daily, &env, true, None, &fx_tmr_fail).findings[0]
            .id
            .as_deref(),
        Some("backup-schedule-failed")
    );
    let fx_sc_fail = MockEffects::linux(true);
    fx_sc_fail.set_file("/srv/oneuptime/backup.sh", "");
    fx_sc_fail.set_rule("daemon-reload", Finished::exited(1, "failed"));
    assert_eq!(
        schedule_backups(folder, &daily, &env, true, None, &fx_sc_fail).findings[0]
            .id
            .as_deref(),
        Some("backup-schedule-failed")
    );
}

#[test]
fn doctor_schedule_covers_systemd_cron_crontab_reconcile_duplicates_and_off() {
    let parsed_off = doctor_schedule_setting_of(&Settings::parse("DOCTOR_SCHEDULE=off\n"));
    assert_eq!(parsed_off.mode, Some(DoctorScheduleMode::Off));
    let parsed_bad =
        doctor_schedule_setting_of(&Settings::parse("DOCTOR_SCHEDULE=every-tuesday\n"));
    assert_eq!(parsed_bad.mode, None);
    assert_eq!(parsed_bad.problems.len(), 1);
    assert_eq!(
        scheduled_every_of("node Doctor.js --every '1h'\n"),
        Some(60)
    );
    assert_eq!(scheduled_every_of("node Doctor.js --every 15m\n"), Some(15));

    let folder = Path::new("/srv/oneuptime");
    let env: HashMap<String, String> = [
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        (
            "DOCKER_HOST".to_string(),
            "unix:///var/run/docker.sock".to_string(),
        ),
    ]
    .into_iter()
    .collect();
    let s15 = Settings::parse("DOCTOR_SCHEDULE=15m\n");
    let s1h = Settings::parse("DOCTOR_SCHEDULE=1h\n");
    let soff = Settings::parse("DOCTOR_SCHEDULE=off\n");

    // 1. Missing Doctor.js -> empty
    let fx = MockEffects::linux(true);
    assert!(schedule_doctor(folder, &s15, &env, true, &fx)
        .findings
        .is_empty());

    // 2. Invalid setting & non-Linux & unsupported folder
    fx.set_file("/srv/oneuptime/Scripts/Install/Doctor.js", "");
    fx.set_file("/srv/oneuptime/docker-compose.yml", "");
    let bad = schedule_doctor(
        folder,
        &Settings::parse("DOCTOR_SCHEDULE=nope\n"),
        &env,
        true,
        &fx,
    );
    assert_eq!(
        bad.findings[0].id.as_deref(),
        Some("doctor-schedule-setting-invalid")
    );

    let mut fx_mac = MockEffects::linux(false);
    fx_mac.platform = "darwin".to_string();
    fx_mac.set_file("/srv/oneuptime/Scripts/Install/Doctor.js", "");
    fx_mac.set_file("/srv/oneuptime/docker-compose.yml", "");
    assert_eq!(
        schedule_doctor(folder, &s15, &env, true, &fx_mac).findings[0]
            .id
            .as_deref(),
        Some("doctor-schedule-not-linux")
    );

    let fx_bad_dir = MockEffects::linux(true);
    fx_bad_dir.set_file("/srv/bad$dir/Scripts/Install/Doctor.js", "");
    fx_bad_dir.set_file("/srv/bad$dir/docker-compose.yml", "");
    assert_eq!(
        schedule_doctor(Path::new("/srv/bad$dir"), &s15, &env, true, &fx_bad_dir).findings[0]
            .id
            .as_deref(),
        Some("doctor-schedule-folder-unsupported")
    );

    // 3. Systemd install, out-of-date reconcile (15m -> 1h), inactive re-enable, duplicates, off removal
    let check_only = schedule_doctor(folder, &s15, &env, false, &fx);
    assert_eq!(
        check_only.findings[0].id.as_deref(),
        Some("doctor-not-scheduled")
    );

    let installed = schedule_doctor(folder, &s15, &env, true, &fx);
    assert_eq!(installed.mode, Some(DoctorScheduleMode::Scheduled));
    assert!(installed
        .findings
        .iter()
        .any(|f| f.id.as_deref() == Some("doctor-scheduled")));

    let ood = schedule_doctor(folder, &s1h, &env, false, &fx);
    assert_eq!(
        ood.findings[0].id.as_deref(),
        Some("doctor-schedule-out-of-date")
    );
    let updated = schedule_doctor(folder, &s1h, &env, true, &fx);
    assert!(updated.lines.iter().any(|l| l.contains("every hour")));

    // Systemd inactive -> warned on apply=false, re-enabled on apply=true, systemctl error warned
    fx.set_rule("is-active", Finished::exited(3, "inactive\n"));
    assert_eq!(
        schedule_doctor(folder, &s1h, &env, false, &fx).findings[0]
            .id
            .as_deref(),
        Some("doctor-schedule-not-running")
    );
    assert!(schedule_doctor(folder, &s1h, &env, true, &fx)
        .lines
        .iter()
        .any(|l| l.contains("is on again")));
    fx.set_rule("is-enabled", Finished::not_run("no systemctl"));
    assert_eq!(
        schedule_doctor(folder, &s1h, &env, false, &fx).findings[0]
            .id
            .as_deref(),
        Some("doctor-schedule-not-running")
    );
    fx.cmd_rules.borrow_mut().clear();

    // Duplicate schedule (systemd + /etc/cron.d)
    fx.set_file(
        DOCTOR_CRON_FILE,
        "# Written by npm start for /srv/oneuptime, from DOCTOR_SCHEDULE in its config.env.\n0 * * * * root cmd\n",
    );
    let twice = schedule_doctor(folder, &s1h, &env, false, &fx);
    assert!(twice
        .findings
        .iter()
        .any(|f| f.id.as_deref() == Some("doctor-schedule-twice")));
    let dedup = schedule_doctor(folder, &s1h, &env, true, &fx);
    assert!(dedup
        .lines
        .iter()
        .any(|l| l.contains("was scheduled twice")));

    // DOCTOR_SCHEDULE=off: apply=false -> leftover; apply=true -> removed
    let off_left = schedule_doctor(folder, &soff, &env, false, &fx);
    assert_eq!(
        off_left.findings[0].id.as_deref(),
        Some("doctor-schedule-left-over")
    );
    let off_rm = schedule_doctor(folder, &soff, &env, true, &fx);
    assert_eq!(off_rm.mode, Some(DoctorScheduleMode::Off));
    assert_eq!(
        off_rm.findings[0].id.as_deref(),
        Some("doctor-schedule-off")
    );

    // 4. /etc/cron.d install (root without systemd) + cron not running
    let mut fx_cron = MockEffects::linux(true);
    fx_cron
        .dirs
        .borrow_mut()
        .remove(Path::new("/run/systemd/system"));
    fx_cron.set_file("/srv/oneuptime/Scripts/Install/Doctor.js", "");
    fx_cron.set_file("/srv/oneuptime/docker-compose.yml", "");
    fx_cron.cron_running = Some(false);
    let cron_res = schedule_doctor(folder, &s15, &env, true, &fx_cron);
    assert!(cron_res
        .findings
        .iter()
        .any(|f| f.id.as_deref() == Some("doctor-schedule-not-running")));

    // 5. User crontab install (non-root) + remove on off + crontab error + write failures
    let fx_u = MockEffects::linux(false);
    fx_u.set_file("/srv/oneuptime/Scripts/Install/Doctor.js", "");
    fx_u.set_file("/srv/oneuptime/docker-compose.yml", "");
    assert!(schedule_doctor(folder, &s15, &env, true, &fx_u)
        .findings
        .iter()
        .any(|f| f.id.as_deref() == Some("doctor-scheduled")));
    assert_eq!(
        schedule_doctor(folder, &soff, &env, true, &fx_u).findings[0]
            .id
            .as_deref(),
        Some("doctor-schedule-off")
    );

    let mut fx_no = MockEffects::linux(false);
    fx_no.set_file("/srv/oneuptime/Scripts/Install/Doctor.js", "");
    fx_no.set_file("/srv/oneuptime/docker-compose.yml", "");
    fx_no.crontab_read_error = Some("denied".to_string());
    assert!(
        schedule_doctor(folder, &s15, &env, true, &fx_no).findings[0]
            .message
            .contains("crontab -l said denied")
    );

    let mut fx_wf = MockEffects::linux(true);
    fx_wf.set_file("/srv/oneuptime/Scripts/Install/Doctor.js", "");
    fx_wf.set_file("/srv/oneuptime/docker-compose.yml", "");
    fx_wf.fail_writes.insert(PathBuf::from(format!(
        "/etc/systemd/system/{DOCTOR_SYSTEMD_SERVICE}"
    )));
    assert_eq!(
        schedule_doctor(folder, &s15, &env, true, &fx_wf).findings[0]
            .id
            .as_deref(),
        Some("doctor-schedule-failed")
    );

    let mut fx_tf = MockEffects::linux(true);
    fx_tf.set_file("/srv/oneuptime/Scripts/Install/Doctor.js", "");
    fx_tf.set_file("/srv/oneuptime/docker-compose.yml", "");
    fx_tf.fail_writes.insert(PathBuf::from(format!(
        "/etc/systemd/system/{DOCTOR_SYSTEMD_TIMER}"
    )));
    assert_eq!(
        schedule_doctor(folder, &s15, &env, true, &fx_tf).findings[0]
            .id
            .as_deref(),
        Some("doctor-schedule-failed")
    );
}
