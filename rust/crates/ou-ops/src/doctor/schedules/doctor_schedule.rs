//! Scheduled doctor host-check reporting (`DoctorSchedule.js`).

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use super::super::finding::Finding;
use super::{
    changed_line, crontab_with_block, crontab_without_block, every_minutes_of,
    is_schedulable_folder, is_schedulable_value, read_crontab, said_by, schedule_path_of,
    scheduled_path_of, shell_word, shown_short, systemd_word, write_crontab, ScheduleEffects,
    ScheduleFiles, SchedulePlace, SchedulePlaceKind, COMPOSE_FILE_NAME, CRON_DIRECTORY,
    DEFAULT_DOCTOR_SCHEDULE, DOCKER_SETTINGS, DOCTOR_CRON_FILE, DOCTOR_SCRIPT_REL,
    DOCTOR_SYSTEMD_SERVICE, DOCTOR_SYSTEMD_TIMER, SYSTEMD_DIRECTORY,
};
use crate::settings::Settings;

/// Mode reported by [`schedule_doctor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoctorScheduleMode {
    Scheduled,
    Off,
}

/// Result of [`schedule_doctor`].
#[derive(Debug, Clone, Default)]
pub struct DoctorScheduleOutcome {
    pub lines: Vec<String>,
    pub findings: Vec<Finding>,
    pub mode: Option<DoctorScheduleMode>,
}

fn every_words_of(minutes: u32) -> String {
    if minutes == 60 {
        "every hour".to_string()
    } else {
        format!("every {minutes} minutes")
    }
}

/// Parsed `DOCTOR_SCHEDULE` setting (`DoctorSchedule.js::scheduleSettingOf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorScheduleSetting {
    pub mode: Option<DoctorScheduleMode>,
    pub every: Option<(String, u32)>,
    pub problems: Vec<(String, String)>,
}

/// Parses `DOCTOR_SCHEDULE` (`DoctorSchedule.js::scheduleSettingOf`).
pub fn doctor_schedule_setting_of(settings: &Settings) -> DoctorScheduleSetting {
    let raw = settings.trimmed("DOCTOR_SCHEDULE");
    if raw.eq_ignore_ascii_case("off") {
        return DoctorScheduleSetting {
            mode: Some(DoctorScheduleMode::Off),
            every: None,
            problems: Vec::new(),
        };
    }
    let every = if raw.is_empty() {
        DEFAULT_DOCTOR_SCHEDULE.to_string()
    } else {
        raw.to_ascii_lowercase()
    };
    match every_minutes_of(&every) {
        Some(minutes) => DoctorScheduleSetting {
            mode: Some(DoctorScheduleMode::Scheduled),
            every: Some((every, minutes)),
            problems: Vec::new(),
        },
        None => DoctorScheduleSetting {
            mode: None,
            every: None,
            problems: vec![(
                format!(
                    "DOCTOR_SCHEDULE is \"{}\" in config.env, which is no schedule the doctor runs on, so npm start left its schedule as it was.",
                    shown_short(&raw, 40)
                ),
                "Set DOCTOR_SCHEDULE to 5m, 10m, 15m, 30m or 1h (or off) in config.env, and run npm start."
                    .to_string(),
            )],
        },
    }
}

fn doctor_written_for_of(text: &str) -> Option<String> {
    let first = text.split('\n').next()?;
    let rest = first.strip_prefix("# Written by npm start for ")?;
    let folder = rest.strip_suffix(", from DOCTOR_SCHEDULE in its config.env.")?;
    (!folder.is_empty()).then(|| folder.to_string())
}

fn doctor_crontab_block_of(lines: &[String], folder: &str) -> Option<(usize, usize)> {
    let begin_line = format!(
        "# BEGIN OneUptime doctor of {folder} (npm start writes this from DOCTOR_SCHEDULE in config.env)"
    );
    let end_line = format!("# END OneUptime doctor of {folder}");
    let begin = lines.iter().position(|l| l == &begin_line)?;
    let end = lines[begin..].iter().position(|l| l == &end_line)?;
    Some((begin, begin + end))
}

/// Extracts `--every <interval>` in minutes from a doctor schedule (`scheduledEveryOf`).
pub fn scheduled_every_of(text: &str) -> Option<u32> {
    for line in text.split('\n') {
        let mut rest = line;
        while let Some(pos) = rest.find("--every ") {
            rest = &rest[pos + "--every ".len()..];
            let token = rest
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .trim_matches('\'');
            if let Some(mins) = every_minutes_of(token) {
                return Some(mins);
            }
        }
    }
    None
}

struct DoctorScheduleFilesInput<'a> {
    folder: &'a str,
    node: &'a str,
    path_value: &'a str,
    docker_settings: &'a [(String, String)],
    home: &'a str,
    user: &'a str,
    every: &'a str,
    every_minutes: u32,
}

fn doctor_schedule_files_of(input: &DoctorScheduleFilesInput<'_>) -> ScheduleFiles {
    let DoctorScheduleFilesInput {
        folder,
        node,
        path_value,
        docker_settings,
        home,
        user,
        every,
        every_minutes,
    } = *input;
    let written_for =
        format!("# Written by npm start for {folder}, from DOCTOR_SCHEDULE in its config.env.");
    let rewritten = "# npm start writes it again: change that setting, and run npm start.";
    let mut environment = vec![("PATH".to_string(), path_value.to_string())];
    environment.extend(docker_settings.iter().cloned());
    let script = Path::new(folder)
        .join(DOCTOR_SCRIPT_REL)
        .display()
        .to_string();
    let command = [
        node.to_string(),
        script,
        "--report".to_string(),
        "--every".to_string(),
        every.to_string(),
        "--quiet".to_string(),
    ];
    let mut cron_parts = vec!["cd".to_string(), shell_word(folder), "&&".to_string()];
    for (k, v) in &environment {
        cron_parts.push(format!("{k}={}", shell_word(v)));
    }
    for part in &command {
        cron_parts.push(shell_word(part));
    }
    cron_parts.push(">/dev/null".to_string());
    cron_parts.push("2>&1".to_string());
    let cron_command = cron_parts.join(" ").replace('%', "'\\%'");
    let when = if every_minutes == 60 {
        "0 * * * *".to_string()
    } else {
        format!("*/{every_minutes} * * * *")
    };

    let mut systemd_env = environment;
    systemd_env.push(("HOME".to_string(), home.to_string()));
    let env_line = systemd_env
        .iter()
        .map(|(k, v)| systemd_word(&format!("{k}={v}")))
        .collect::<Vec<_>>()
        .join(" ");
    let exec_start = command
        .iter()
        .map(|c| systemd_word(c))
        .collect::<Vec<_>>()
        .join(" ");
    let on_calendar = if every_minutes == 60 {
        "hourly".to_string()
    } else {
        format!("*:0/{every_minutes}")
    };

    let systemd_service = [
        written_for.as_str(),
        rewritten,
        "[Unit]",
        &format!("Description=OneUptime doctor (npm run doctor -- --report) of {folder}"),
        "After=docker.service",
        "",
        "[Service]",
        "Type=oneshot",
        &format!("WorkingDirectory={folder}"),
        &format!("Environment={env_line}"),
        &format!("ExecStart={exec_start}"),
        "SuccessExitStatus=1",
        "",
    ]
    .join("\n");

    let systemd_timer = [
        written_for.as_str(),
        rewritten,
        "[Unit]",
        &format!(
            "Description=Check OneUptime ({folder}) {}, and tell OneUptime Health",
            every_words_of(every_minutes)
        ),
        "",
        "[Timer]",
        &format!("OnCalendar={on_calendar}"),
        "",
        "[Install]",
        "WantedBy=timers.target",
        "",
    ]
    .join("\n");

    let cron = [
        written_for.as_str(),
        rewritten,
        &format!("{when} {user} {cron_command}"),
        "",
    ]
    .join("\n");

    let crontab_block = vec![
        format!(
            "# BEGIN OneUptime doctor of {folder} (npm start writes this from DOCTOR_SCHEDULE in config.env)"
        ),
        format!("{when} {cron_command}"),
        format!("# END OneUptime doctor of {folder}"),
    ];

    ScheduleFiles {
        systemd_service,
        systemd_timer,
        cron,
        crontab_block,
    }
}

fn collect_doctor_places(
    folder_str: &str,
    has_crontab: bool,
    effects: &dyn ScheduleEffects,
) -> Vec<SchedulePlace> {
    let mut places: Vec<SchedulePlace> = Vec::new();
    let svc = effects.read(&Path::new(SYSTEMD_DIRECTORY).join(DOCTOR_SYSTEMD_SERVICE));
    let tmr = effects.read(&Path::new(SYSTEMD_DIRECTORY).join(DOCTOR_SYSTEMD_TIMER));
    if svc.is_some() || tmr.is_some() {
        let written_folder = tmr
            .as_deref()
            .and_then(doctor_written_for_of)
            .or_else(|| svc.as_deref().and_then(doctor_written_for_of));
        places.push(SchedulePlace {
            label: format!("systemd timer {DOCTOR_SYSTEMD_TIMER}"),
            kind: SchedulePlaceKind::Systemd {
                service: svc,
                timer: tmr,
                written_folder,
            },
        });
    }
    if let Some(cron_text) = effects.read(Path::new(DOCTOR_CRON_FILE)) {
        let written_folder = doctor_written_for_of(&cron_text);
        places.push(SchedulePlace {
            label: DOCTOR_CRON_FILE.to_string(),
            kind: SchedulePlaceKind::Cron {
                text: cron_text,
                written_folder,
            },
        });
    }
    if has_crontab {
        let label = format!("the crontab of {}", effects.user());
        match read_crontab(effects, None) {
            Ok(text) => {
                let lines: Vec<String> = text
                    .strip_suffix('\n')
                    .unwrap_or(&text)
                    .split('\n')
                    .map(str::to_string)
                    .collect();
                let block =
                    doctor_crontab_block_of(&lines, folder_str).map(|(b, e)| lines[b..=e].to_vec());
                places.push(SchedulePlace {
                    label,
                    kind: SchedulePlaceKind::Crontab {
                        user: None,
                        text: Some(text),
                        error: None,
                        block,
                    },
                });
            }
            Err(error) => {
                places.push(SchedulePlace {
                    label,
                    kind: SchedulePlaceKind::Crontab {
                        user: None,
                        text: None,
                        error: Some(error),
                        block: None,
                    },
                });
            }
        }
    }
    places
}

fn remove_doctor_place(
    place: &SchedulePlace,
    begin_line: &str,
    end_line: &str,
    effects: &dyn ScheduleEffects,
) -> Option<String> {
    match &place.kind {
        SchedulePlaceKind::Systemd { .. } => {
            effects.run(
                "systemctl",
                &["disable", "--now", DOCTOR_SYSTEMD_TIMER],
                None,
            );
            for name in [DOCTOR_SYSTEMD_TIMER, DOCTOR_SYSTEMD_SERVICE] {
                let p = Path::new(SYSTEMD_DIRECTORY).join(name);
                if effects.exists(&p) {
                    if let Err(err) = effects.remove(&p) {
                        return Some(format!("{SYSTEMD_DIRECTORY} could not be written ({err})"));
                    }
                }
            }
            effects.run("systemctl", &["daemon-reload"], None);
            None
        }
        SchedulePlaceKind::Cron { .. } => effects
            .remove(Path::new(DOCTOR_CRON_FILE))
            .err()
            .map(|err| format!("{DOCTOR_CRON_FILE} could not be removed ({err})")),
        SchedulePlaceKind::Crontab { user, text, .. } => {
            let updated =
                crontab_without_block(text.as_deref().unwrap_or_default(), begin_line, end_line);
            let res = write_crontab(effects, user.as_deref(), &updated);
            (!res.succeeded()).then(|| format!("crontab said: {}", said_by(&res)))
        }
    }
}

fn write_doctor_place(
    place: &SchedulePlace,
    files: &ScheduleFiles,
    begin_line: &str,
    end_line: &str,
    effects: &dyn ScheduleEffects,
) -> Option<String> {
    match &place.kind {
        SchedulePlaceKind::Systemd { .. } => {
            if let Err(err) = effects.write(
                &Path::new(SYSTEMD_DIRECTORY).join(DOCTOR_SYSTEMD_SERVICE),
                &files.systemd_service,
            ) {
                return Some(format!("{SYSTEMD_DIRECTORY} could not be written ({err})"));
            }
            if let Err(err) = effects.write(
                &Path::new(SYSTEMD_DIRECTORY).join(DOCTOR_SYSTEMD_TIMER),
                &files.systemd_timer,
            ) {
                return Some(format!("{SYSTEMD_DIRECTORY} could not be written ({err})"));
            }
            for args in [
                &["daemon-reload"][..],
                &["enable", DOCTOR_SYSTEMD_TIMER][..],
                &["restart", DOCTOR_SYSTEMD_TIMER][..],
            ] {
                let res = effects.run("systemctl", args, None);
                if !res.succeeded() {
                    return Some(format!(
                        "systemctl {} said: {}",
                        args.join(" "),
                        said_by(&res)
                    ));
                }
            }
            None
        }
        SchedulePlaceKind::Cron { .. } => effects
            .write(Path::new(DOCTOR_CRON_FILE), &files.cron)
            .err()
            .map(|err| format!("{DOCTOR_CRON_FILE} could not be written ({err})")),
        SchedulePlaceKind::Crontab { user, text, .. } => {
            let updated = crontab_with_block(
                text.as_deref().unwrap_or_default(),
                begin_line,
                end_line,
                &files.crontab_block,
            );
            let res = write_crontab(effects, user.as_deref(), &updated);
            (!res.succeeded()).then(|| format!("crontab said: {}", said_by(&res)))
        }
    }
}

struct DoctorInstallContext<'a> {
    resolved: &'a Path,
    folder_str: &'a str,
    every: &'a str,
    every_minutes: u32,
    runs: &'a str,
    files: &'a ScheduleFiles,
    begin_line: &'a str,
    end_line: &'a str,
    apply: bool,
    effects: &'a dyn ScheduleEffects,
}

fn reconcile_existing_doctor_place(
    existing: &SchedulePlace,
    ctx: &DoctorInstallContext<'_>,
    outcome: &mut DoctorScheduleOutcome,
) -> Option<SchedulePlace> {
    let up_to_date = match &existing.kind {
        SchedulePlaceKind::Systemd { service, timer, .. } => {
            service.as_deref() == Some(ctx.files.systemd_service.as_str())
                && timer.as_deref() == Some(ctx.files.systemd_timer.as_str())
        }
        SchedulePlaceKind::Cron { text, .. } => text == &ctx.files.cron,
        SchedulePlaceKind::Crontab { block, .. } => block
            .as_ref()
            .is_some_and(|b| b == &ctx.files.crontab_block),
    };
    if !up_to_date {
        let text = existing.text();
        let scheduled_every = scheduled_every_of(&text);
        let path_val = scheduled_path_of(&text);
        let missing_bins: Vec<&str> = ["docker", "node"]
            .into_iter()
            .filter(|name| {
                path_val.as_deref().is_some_and(|pv| {
                    !pv.split(':').any(|dir| {
                        !dir.is_empty() && ctx.effects.exists(&Path::new(dir).join(name))
                    })
                })
            })
            .collect();
        let ood_why = if let Some(wf) = existing.written_folder().filter(|wf| *wf != ctx.folder_str)
        {
            Some(format!("it checks {wf}, which is gone"))
        } else if scheduled_every != Some(ctx.every_minutes) {
            Some(match scheduled_every {
                Some(mins) => format!(
                    "it runs {}, and DOCTOR_SCHEDULE is {}",
                    every_words_of(mins),
                    ctx.every
                ),
                None => "an older npm start wrote it".to_string(),
            })
        } else if !missing_bins.is_empty() {
            Some(format!(
                "the PATH it runs with finds no {}",
                missing_bins.join(" and no ")
            ))
        } else if path_val.is_none()
            || !text.contains(&ctx.resolved.join(DOCTOR_SCRIPT_REL).display().to_string())
            || !text.contains("--report")
        {
            Some("an older npm start wrote it".to_string())
        } else {
            None
        };

        if ctx.apply && existing.can_write(ctx.effects) {
            if let Some(problem) = write_doctor_place(
                existing,
                ctx.files,
                ctx.begin_line,
                ctx.end_line,
                ctx.effects,
            ) {
                outcome.findings.push(Finding::warn(
                    "doctor-schedule-failed",
                    format!(
                        "The schedule of npm run doctor -- --report ({}) could not be brought up to date: {problem}.",
                        existing.label
                    ),
                    "Run npm run doctor -- --fix to try again.",
                ));
                return None;
            }
            let why = ood_why
                .unwrap_or_else(|| "node or docker has moved since npm start wrote it".to_string());
            outcome.lines.push(changed_line(&format!(
                "Checks: npm run doctor -- --report now runs {} ({}): {why}.",
                ctx.runs, existing.label
            )));
        } else if let Some(why) = ood_why {
            outcome.findings.push(Finding::warn(
                "doctor-schedule-out-of-date",
                format!(
                    "The schedule of npm run doctor -- --report ({}) is out of date: {why}.",
                    existing.label
                ),
                if existing.can_write(ctx.effects) {
                    "Run npm run doctor -- --fix, or npm start."
                } else {
                    "Run sudo npm run doctor -- --fix."
                },
            ));
            return None;
        }
    }
    Some(existing.clone())
}

fn install_new_doctor_place(
    places: &[SchedulePlace],
    ctx: &DoctorInstallContext<'_>,
    outcome: &mut DoctorScheduleOutcome,
) -> Option<SchedulePlace> {
    let has_systemd = ctx.effects.exists(Path::new("/run/systemd/system"));
    let free_systemd = !places.iter().any(SchedulePlace::is_systemd);
    let free_cron = !places.iter().any(SchedulePlace::is_cron);
    let own_crontab = places
        .iter()
        .find(|p| matches!(&p.kind, SchedulePlaceKind::Crontab { .. }));
    let candidate = if ctx.effects.is_root() && has_systemd && free_systemd {
        Some(SchedulePlace {
            label: format!("systemd timer {DOCTOR_SYSTEMD_TIMER}"),
            kind: SchedulePlaceKind::Systemd {
                service: None,
                timer: None,
                written_folder: Some(ctx.folder_str.to_string()),
            },
        })
    } else if ctx.effects.is_root() && ctx.effects.exists(Path::new(CRON_DIRECTORY)) && free_cron {
        Some(SchedulePlace {
            label: DOCTOR_CRON_FILE.to_string(),
            kind: SchedulePlaceKind::Cron {
                text: String::new(),
                written_folder: Some(ctx.folder_str.to_string()),
            },
        })
    } else {
        own_crontab.filter(|p| p.can_write(ctx.effects)).cloned()
    };

    let Some(place) = candidate else {
        let crontab_err = own_crontab.and_then(|p| match &p.kind {
            SchedulePlaceKind::Crontab { error, .. } => error.as_deref(),
            _ => None,
        });
        outcome.findings.push(Finding::warn(
            "doctor-not-scheduled",
            match crontab_err {
                Some(err) => format!(
                    "Nothing runs npm run doctor -- --report on this server, and npm start could not schedule it: crontab -l said {err}."
                ),
                None => "Nothing runs npm run doctor -- --report on this server, and npm start cannot schedule it: there is no systemd it may use (as root) and no cron.".to_string(),
            },
            "Install cron (or run npm start as root), or run npm run doctor -- --report from a scheduler of your own; DOCTOR_SCHEDULE=off in config.env turns this off.",
        ));
        return None;
    };

    if !ctx.apply {
        outcome.findings.push(Finding::warn(
            "doctor-not-scheduled",
            "Nothing runs npm run doctor -- --report on this server, so OneUptime Health does not hear what only the server sees: its containers, its disk and its certificate.",
            format!(
                "Run npm start (or npm run doctor -- --fix) to run it {}. DOCTOR_SCHEDULE=off in config.env turns this off.",
                ctx.runs
            ),
        ));
        return None;
    }
    if let Some(problem) =
        write_doctor_place(&place, ctx.files, ctx.begin_line, ctx.end_line, ctx.effects)
    {
        outcome.findings.push(Finding::warn(
            "doctor-schedule-failed",
            format!(
                "npm run doctor -- --report could not be scheduled ({}): {problem}.",
                place.label
            ),
            "Run npm run doctor -- --fix to try again, or run npm run doctor -- --report from a scheduler of your own.",
        ));
        return None;
    }
    outcome.lines.push(changed_line(&format!(
        "Checks: npm run doctor -- --report now runs {} ({}), and tells OneUptime Health what it finds. DOCTOR_SCHEDULE=off in config.env turns it off.",
        ctx.runs, place.label
    )));
    Some(place)
}

fn verify_doctor_schedule_running(
    chosen: &SchedulePlace,
    runs: &str,
    apply: bool,
    effects: &dyn ScheduleEffects,
    outcome: &mut DoctorScheduleOutcome,
) {
    if apply && chosen.is_systemd() && chosen.can_write(effects) {
        let enabled = effects.run("systemctl", &["is-enabled", DOCTOR_SYSTEMD_TIMER], None);
        let active = effects.run("systemctl", &["is-active", DOCTOR_SYSTEMD_TIMER], None);
        if enabled.error.is_none()
            && active.error.is_none()
            && (enabled.stdout.trim() != "enabled" || active.stdout.trim() != "active")
            && effects
                .run(
                    "systemctl",
                    &["enable", "--now", DOCTOR_SYSTEMD_TIMER],
                    None,
                )
                .succeeded()
        {
            outcome.lines.push(changed_line(&format!(
                "Checks: the {} was off, and is on again: npm run doctor -- --report runs {runs}.",
                chosen.label
            )));
        }
    }

    if chosen.is_systemd() {
        let enabled = effects.run("systemctl", &["is-enabled", DOCTOR_SYSTEMD_TIMER], None);
        let active = effects.run("systemctl", &["is-active", DOCTOR_SYSTEMD_TIMER], None);
        if enabled.error.is_some() || active.error.is_some() {
            let failed = if enabled.error.is_some() {
                &enabled
            } else {
                &active
            };
            outcome.findings.push(Finding::warn(
                "doctor-schedule-not-running",
                format!(
                    "Whether the {} runs could not be checked: systemctl {}.",
                    chosen.label,
                    said_by(failed)
                ),
                format!("Run systemctl status {DOCTOR_SYSTEMD_TIMER} to see it."),
            ));
        } else if enabled.stdout.trim() != "enabled" || active.stdout.trim() != "active" {
            let e_str = {
                let s = enabled.stdout.trim();
                if s.is_empty() {
                    "not enabled"
                } else {
                    s
                }
            };
            let a_str = {
                let s = active.stdout.trim();
                if s.is_empty() {
                    "not active"
                } else {
                    s
                }
            };
            outcome.findings.push(Finding::warn(
                "doctor-schedule-not-running",
                format!(
                    "The {} is not running ({e_str}, {a_str}), so OneUptime Health does not hear what this server sees.",
                    chosen.label
                ),
                format!("Run sudo npm run doctor -- --fix, or sudo systemctl enable --now {DOCTOR_SYSTEMD_TIMER}."),
            ));
        } else {
            outcome.findings.push(Finding::ok(
                "doctor-scheduled",
                format!(
                    "npm run doctor -- --report runs {runs} ({}), and tells OneUptime Health what it finds.",
                    chosen.label
                ),
            ));
        }
    } else if effects.is_cron_running() == Some(false) {
        let subject = if chosen.is_cron() {
            chosen.label.clone()
        } else {
            format!("The schedule in {}", chosen.label)
        };
        outcome.findings.push(Finding::warn(
            "doctor-schedule-not-running",
            format!("{subject} runs npm run doctor -- --report, but cron does not run on this server, so it never does."),
            "Start cron (sudo service cron start, or crond), and have it start with the server.",
        ));
    } else {
        outcome.findings.push(Finding::ok(
            "doctor-scheduled",
            format!(
                "npm run doctor -- --report runs {runs} ({}), and tells OneUptime Health what it finds.",
                chosen.label
            ),
        ));
    }
}

/// Checks (and with `apply`, installs/updates/removes) the scheduled doctor
/// timer/cron job on Linux (`DoctorSchedule.js::scheduleDoctor`).
pub fn schedule_doctor(
    folder: &Path,
    settings: &Settings,
    env: &HashMap<String, String>,
    apply: bool,
    effects: &dyn ScheduleEffects,
) -> DoctorScheduleOutcome {
    let resolved = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let folder_str = resolved.display().to_string();
    let mut outcome = DoctorScheduleOutcome::default();

    if !effects.exists(&resolved.join(DOCTOR_SCRIPT_REL))
        || !effects.exists(&resolved.join(COMPOSE_FILE_NAME))
    {
        return outcome;
    }

    let DoctorScheduleSetting {
        mode,
        every: every_opt,
        problems,
    } = doctor_schedule_setting_of(settings);
    for (msg, fix) in problems {
        outcome
            .findings
            .push(Finding::warn("doctor-schedule-setting-invalid", msg, fix));
    }
    let Some(mode) = mode else {
        return outcome;
    };
    outcome.mode = Some(mode);

    if effects.platform() != "linux" {
        if mode == DoctorScheduleMode::Scheduled {
            outcome.findings.push(Finding::note(
                "doctor-schedule-not-linux",
                "npm start schedules the doctor on Linux only: on this server, run npm run doctor -- --report from a scheduler of your own, so OneUptime Health hears what the server sees.",
            ));
        }
        return outcome;
    }

    let path_env = env.get("PATH").map(String::as_str).unwrap_or_default();
    let has_crontab = effects.which("crontab", path_env).is_some();
    let places = collect_doctor_places(&folder_str, has_crontab, effects);

    let ours: Vec<&SchedulePlace> = places
        .iter()
        .filter(|place| match &place.kind {
            SchedulePlaceKind::Crontab { block, .. } => block.is_some(),
            SchedulePlaceKind::Systemd { written_folder, .. }
            | SchedulePlaceKind::Cron { written_folder, .. } => match written_folder {
                None => false,
                Some(wf) => {
                    wf == &folder_str || !effects.exists(&Path::new(wf).join(DOCTOR_SCRIPT_REL))
                }
            },
        })
        .collect();

    let begin_line = format!(
        "# BEGIN OneUptime doctor of {folder_str} (npm start writes this from DOCTOR_SCHEDULE in config.env)"
    );
    let end_line = format!("# END OneUptime doctor of {folder_str}");

    if mode == DoctorScheduleMode::Off {
        let mut is_left = false;
        for place in ours {
            if apply
                && place.can_write(effects)
                && remove_doctor_place(place, &begin_line, &end_line, effects).is_none()
            {
                outcome.lines.push(changed_line(
                    "Checks: npm run doctor -- --report is no longer scheduled: DOCTOR_SCHEDULE=off in config.env.",
                ));
                continue;
            }
            is_left = true;
            outcome.findings.push(Finding::warn(
                "doctor-schedule-left-over",
                format!(
                    "npm run doctor -- --report is scheduled ({}), although DOCTOR_SCHEDULE=off in config.env.",
                    place.label
                ),
                if place.can_write(effects) {
                    "Run npm run doctor -- --fix, or npm start, to remove it."
                } else {
                    "Run sudo npm run doctor -- --fix to remove it."
                },
            ));
        }
        if !is_left {
            outcome.findings.push(Finding::note(
                "doctor-schedule-off",
                "npm run doctor -- --report is not scheduled: DOCTOR_SCHEDULE=off in config.env, so OneUptime Health does not hear what only this server sees.",
            ));
        }
        return outcome;
    }

    let Some((every, every_minutes)) = every_opt else {
        return outcome;
    };
    if !is_schedulable_folder(&folder_str) {
        outcome.findings.push(Finding::warn(
            "doctor-schedule-folder-unsupported",
            format!("npm run doctor -- --report cannot be scheduled for {folder_str}: a schedule cannot hold some of the characters in its path."),
            "Move OneUptime to a folder whose path has only letters, digits, spaces and . _ - /, or run npm run doctor -- --report from a scheduler of your own.",
        ));
        return outcome;
    }

    let docker = effects.which("docker", path_env);
    let node_bin = effects
        .which("node", path_env)
        .unwrap_or_else(|| effects.exec_path().to_string());
    let docker_settings: Vec<(String, String)> = DOCKER_SETTINGS
        .iter()
        .filter_map(|name| {
            let val = env.get(*name)?.trim();
            is_schedulable_value(val).then(|| ((*name).to_string(), val.to_string()))
        })
        .collect();
    let schedule_path = schedule_path_of(&node_bin, docker.as_deref());
    let files = doctor_schedule_files_of(&DoctorScheduleFilesInput {
        folder: &folder_str,
        node: &node_bin,
        path_value: &schedule_path,
        docker_settings: &docker_settings,
        home: effects.home(),
        user: effects.user(),
        every: &every,
        every_minutes,
    });
    let runs = every_words_of(every_minutes);

    let ctx = DoctorInstallContext {
        resolved: &resolved,
        folder_str: &folder_str,
        every: &every,
        every_minutes,
        runs: &runs,
        files: &files,
        begin_line: &begin_line,
        end_line: &end_line,
        apply,
        effects,
    };

    let chosen = match ours.first().copied() {
        Some(existing) => match reconcile_existing_doctor_place(existing, &ctx, &mut outcome) {
            Some(place) => place,
            None => return outcome,
        },
        None => match install_new_doctor_place(&places, &ctx, &mut outcome) {
            Some(place) => place,
            None => return outcome,
        },
    };

    for extra in ours.iter().skip(1).copied() {
        if apply
            && extra.can_write(effects)
            && remove_doctor_place(extra, &begin_line, &end_line, effects).is_none()
        {
            outcome.lines.push(changed_line(&format!(
                "Checks: npm run doctor -- --report was scheduled twice; the one in {} was removed.",
                extra.label
            )));
        } else {
            outcome.findings.push(Finding::warn(
                "doctor-schedule-twice",
                format!(
                    "npm run doctor -- --report is scheduled twice: in {} and in {}.",
                    chosen.label, extra.label
                ),
                if extra.can_write(effects) {
                    "Run npm run doctor -- --fix to keep one."
                } else {
                    "Run sudo npm run doctor -- --fix to keep one."
                },
            ));
        }
    }

    verify_doctor_schedule_running(&chosen, &runs, apply, effects, &mut outcome);
    outcome
}
