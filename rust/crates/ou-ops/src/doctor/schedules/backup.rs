//! Scheduled daily backups (`BackupSchedule.js`).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::super::finding::Finding;
use super::{
    changed_line, crontab_with_block, crontab_without_block, is_schedulable_folder,
    is_schedulable_value, read_crontab, said_by, schedule_path_of, scheduled_path_of, shell_word,
    shown_short, systemd_word, write_crontab, ScheduleEffects, ScheduleFiles, SchedulePlace,
    SchedulePlaceKind, BACKUP_CRON_FILE, BACKUP_SCHEDULE_NAME, BACKUP_SYSTEMD_SERVICE,
    BACKUP_SYSTEMD_TIMER, CRON_DIRECTORY, DEFAULT_BACKUP_TIME, DOCKER_SETTINGS, SYSTEMD_DIRECTORY,
};
use crate::settings::Settings;

/// Parsed `HH:MM` schedule time (`BackupSchedule.js::timeOf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeOfDay {
    pub hour: u8,
    pub minute: u8,
    pub text: String,
}

/// Parses `HH:MM` or `H:MM` into a [`TimeOfDay`].
pub fn time_of(value: &str) -> Option<TimeOfDay> {
    let (h_str, m_str) = value.split_once(':')?;
    if !(1..=2).contains(&h_str.len())
        || m_str.len() != 2
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let hour: u8 = h_str.parse().ok()?;
    let minute: u8 = m_str.parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(TimeOfDay {
        hour,
        minute,
        text: format!("{hour:02}:{minute:02}"),
    })
}

/// Parsed `BACKUP_SCHEDULE` / `BACKUP_AT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupScheduleMode {
    Daily,
    Off,
    Invalid,
}

/// Result of [`schedule_backups`].
#[derive(Debug, Clone, Default)]
pub struct BackupScheduleOutcome {
    pub lines: Vec<String>,
    pub findings: Vec<Finding>,
}

/// Parsed `BACKUP_SCHEDULE` & `BACKUP_AT` settings (`scheduleSettingsOf`).
pub fn backup_schedule_settings_of(
    settings: &Settings,
) -> (BackupScheduleMode, TimeOfDay, Vec<(String, String)>) {
    let schedule = settings.trimmed("BACKUP_SCHEDULE");
    let at = settings.trimmed("BACKUP_AT");
    let mut problems = Vec::new();
    let mode = if schedule.eq_ignore_ascii_case("off") {
        BackupScheduleMode::Off
    } else if !schedule.is_empty() && !schedule.eq_ignore_ascii_case("daily") {
        problems.push((
            format!(
                "BACKUP_SCHEDULE is \"{}\" in config.env, which is neither daily nor off, so npm start left the backup schedule as it was.",
                shown_short(&schedule, 40)
            ),
            "Set BACKUP_SCHEDULE=daily (or off) in config.env, and run npm start.".to_string(),
        ));
        BackupScheduleMode::Invalid
    } else {
        BackupScheduleMode::Daily
    };
    let time = match time_of(if at.is_empty() {
        DEFAULT_BACKUP_TIME
    } else {
        &at
    }) {
        Some(t) => t,
        None => {
            problems.push((
                format!(
                    "BACKUP_AT is \"{}\" in config.env, which is no time of day, so backups run at {DEFAULT_BACKUP_TIME}.",
                    shown_short(&at, 40)
                ),
                "Set BACKUP_AT to a time such as 03:00 in config.env, and run npm start."
                    .to_string(),
            ));
            TimeOfDay {
                hour: 3,
                minute: 0,
                text: DEFAULT_BACKUP_TIME.to_string(),
            }
        }
    };
    (mode, time, problems)
}

fn backup_written_for_of(text: &str) -> Option<String> {
    let first = text.split('\n').next()?;
    let rest = first.strip_prefix("# Written by npm start for ")?;
    let folder = rest.strip_suffix(", from BACKUP_SCHEDULE and BACKUP_AT in its config.env.")?;
    (!folder.is_empty()).then(|| folder.to_string())
}

fn backup_crontab_block_of(lines: &[String], folder: &str) -> Option<(usize, usize)> {
    let begin_line = format!(
        "# BEGIN OneUptime backup of {folder} (npm start writes this from BACKUP_SCHEDULE and BACKUP_AT in config.env)"
    );
    let end_line = format!("# END OneUptime backup of {folder}");
    let begin = lines.iter().position(|l| l == &begin_line)?;
    let end = lines[begin..].iter().position(|l| l == &end_line)?;
    Some((begin, begin + end))
}

fn backup_without_blocks(text: &str) -> String {
    let mut kept = Vec::new();
    let mut in_block = false;
    for line in text.split('\n') {
        if line.starts_with("# BEGIN OneUptime backup of ")
            && line.ends_with(
                " (npm start writes this from BACKUP_SCHEDULE and BACKUP_AT in config.env)",
            )
        {
            in_block = true;
        } else if in_block && line.starts_with("# END OneUptime backup of ") {
            in_block = false;
        } else if !in_block {
            kept.push(line);
        }
    }
    kept.join("\n")
}

fn mentions_backup_command(line: &str) -> bool {
    if line.contains("backup.sh") {
        return true;
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    words
        .windows(3)
        .any(|w| w[0] == "npm" && matches!(w[1], "run" | "run-script") && w[2] == "backup")
}

fn names_folder_in_cron(line: &str, candidates: &[String]) -> bool {
    let is_delim_before =
        |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '=' | ';' | '&' | '|' | '(');
    let is_delim_after =
        |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '/' | ';' | '&' | '|' | ')');
    candidates.iter().any(|cand| {
        line.match_indices(cand.as_str()).any(|(at, _)| {
            let before_ok = at == 0 || line[..at].chars().last().is_some_and(is_delim_before);
            let after = at + cand.len();
            let after_ok =
                after >= line.len() || line[after..].chars().next().is_some_and(is_delim_after);
            before_ok && after_ok
        })
    })
}

/// Finds an operator-written cron job backing up `folder` (`ownCronJobOf`).
pub fn own_cron_job_of(text: &str, folder: &str, home: &str) -> Option<String> {
    let mut candidates = vec![folder.to_string(), format!("cd {folder}")];
    if !home.is_empty() {
        if let Ok(rel) = Path::new(folder).strip_prefix(home) {
            if let Some(rel_str) = rel.to_str().filter(|s| !s.is_empty()) {
                candidates.push(format!("~/{rel_str}"));
                candidates.push(format!("$HOME/{rel_str}"));
                candidates.push(format!("${{HOME}}/{rel_str}"));
                candidates.push(format!("cd {rel_str}"));
                candidates.push(format!("cd '{rel_str}'"));
                candidates.push(format!("cd \"{rel_str}\""));
            }
        }
    }
    for raw in backup_without_blocks(text).split('\n') {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((lhs, _)) = line.split_once('=') {
            let lhs = lhs.trim();
            if !lhs.is_empty()
                && lhs
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && lhs.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                continue;
            }
        }
        if mentions_backup_command(line) && names_folder_in_cron(line, &candidates) {
            return Some(line.to_string());
        }
    }
    None
}

/// Extracts `HH:MM` from a backup systemd timer or cron line (`scheduledTimeOf`).
pub fn scheduled_time_of(text: &str) -> Option<String> {
    for line in text.split('\n') {
        if let Some(rest) = line.strip_prefix("OnCalendar=*-*-* ") {
            if let Some(hm) = rest.strip_suffix(":00") {
                if let Some(t) = time_of(hm) {
                    return Some(t.text);
                }
            }
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 6 && parts[2] == "*" && parts[3] == "*" && parts[4] == "*" {
            if let (Ok(min), Ok(hour)) = (parts[0].parse::<u8>(), parts[1].parse::<u8>()) {
                if hour <= 23 && min <= 59 {
                    return Some(format!("{hour:02}:{min:02}"));
                }
            }
        }
    }
    None
}

fn backup_schedule_files_of(
    folder: &str,
    bash: &str,
    path_value: &str,
    docker_settings: &[(String, String)],
    home: &str,
    user: &str,
    time: &TimeOfDay,
) -> ScheduleFiles {
    let script = Path::new(folder).join("backup.sh").display().to_string();
    let written_for = format!(
        "# Written by npm start for {folder}, from BACKUP_SCHEDULE and BACKUP_AT in its config.env."
    );
    let rewritten = "# npm start writes it again: change those settings, and run npm start.";
    let mut environment = vec![("PATH".to_string(), path_value.to_string())];
    environment.extend(docker_settings.iter().cloned());

    let mut cron_parts: Vec<String> = environment
        .iter()
        .map(|(k, v)| format!("{k}={}", shell_word(v)))
        .collect();
    cron_parts.push(shell_word(bash));
    cron_parts.push(shell_word(&script));
    cron_parts.push("--scheduled".to_string());
    let cron_command = cron_parts.join(" ").replace('%', "'\\%'");
    let when = format!("{} {} * * *", time.minute, time.hour);

    let mut systemd_env = environment;
    systemd_env.push(("HOME".to_string(), home.to_string()));
    let env_line = systemd_env
        .iter()
        .map(|(k, v)| systemd_word(&format!("{k}={v}")))
        .collect::<Vec<_>>()
        .join(" ");

    let systemd_service = [
        written_for.as_str(),
        rewritten,
        "[Unit]",
        &format!("Description=OneUptime backup (npm run backup) of {folder}"),
        "After=docker.service",
        "",
        "[Service]",
        "Type=oneshot",
        &format!("Environment={env_line}"),
        &format!(
            "ExecStart={} {} --scheduled",
            systemd_word(bash),
            systemd_word(&script)
        ),
        "",
    ]
    .join("\n");

    let systemd_timer = [
        written_for.as_str(),
        rewritten,
        "[Unit]",
        &format!(
            "Description=Back up OneUptime ({folder}) every day at {}",
            time.text
        ),
        "",
        "[Timer]",
        &format!("OnCalendar=*-*-* {}:00", time.text),
        "Persistent=true",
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
            "# BEGIN OneUptime backup of {folder} (npm start writes this from BACKUP_SCHEDULE and BACKUP_AT in config.env)"
        ),
        format!("{when} {cron_command}"),
        format!("# END OneUptime backup of {folder}"),
    ];

    ScheduleFiles {
        systemd_service,
        systemd_timer,
        cron,
        crontab_block,
    }
}

fn backup_folder_of(folder: &Path, settings: &Settings, effects: &dyn ScheduleEffects) -> PathBuf {
    let dir = settings.trimmed("DATABASE_BACKUP_DIRECTORY");
    let dir = if dir.is_empty() { "./Backups" } else { &dir };
    if dir == "/Backups" && !effects.exists(Path::new("/Backups")) {
        return folder.join("Backups");
    }
    let p = Path::new(dir);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        folder.join(p)
    }
}

fn collect_backup_places(
    folder_str: &str,
    has_crontab: bool,
    effects: &dyn ScheduleEffects,
) -> Vec<SchedulePlace> {
    let mut places: Vec<SchedulePlace> = Vec::new();
    let svc = effects.read(&Path::new(SYSTEMD_DIRECTORY).join(BACKUP_SYSTEMD_SERVICE));
    let tmr = effects.read(&Path::new(SYSTEMD_DIRECTORY).join(BACKUP_SYSTEMD_TIMER));
    if svc.is_some() || tmr.is_some() {
        let written_folder = tmr
            .as_deref()
            .and_then(backup_written_for_of)
            .or_else(|| svc.as_deref().and_then(backup_written_for_of));
        places.push(SchedulePlace {
            label: format!("systemd timer {BACKUP_SYSTEMD_TIMER}"),
            kind: SchedulePlaceKind::Systemd {
                service: svc,
                timer: tmr,
                written_folder,
            },
        });
    }
    if let Some(cron_text) = effects.read(Path::new(BACKUP_CRON_FILE)) {
        let written_folder = backup_written_for_of(&cron_text);
        places.push(SchedulePlace {
            label: BACKUP_CRON_FILE.to_string(),
            kind: SchedulePlaceKind::Cron {
                text: cron_text,
                written_folder,
            },
        });
    }
    let mut crontab_users: Vec<Option<String>> = vec![None];
    let sudo_user = effects.sudo_user().trim();
    if effects.is_root() && !sudo_user.is_empty() && sudo_user != "root" {
        crontab_users.push(Some(sudo_user.to_string()));
    }
    if has_crontab {
        for user in crontab_users {
            let label = format!(
                "the crontab of {}",
                user.as_deref().unwrap_or_else(|| effects.user())
            );
            match read_crontab(effects, user.as_deref()) {
                Ok(text) => {
                    let lines: Vec<String> = text
                        .strip_suffix('\n')
                        .unwrap_or(&text)
                        .split('\n')
                        .map(str::to_string)
                        .collect();
                    let block = backup_crontab_block_of(&lines, folder_str)
                        .map(|(b, e)| lines[b..=e].to_vec());
                    places.push(SchedulePlace {
                        label,
                        kind: SchedulePlaceKind::Crontab {
                            user,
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
                            user,
                            text: None,
                            error: Some(error),
                            block: None,
                        },
                    });
                }
            }
        }
    }
    places
}

fn detect_own_backup_job(
    places: &[SchedulePlace],
    folder_str: &str,
    effects: &dyn ScheduleEffects,
) -> Option<String> {
    for place in places {
        if let SchedulePlaceKind::Crontab { text: Some(t), .. } = &place.kind {
            if own_cron_job_of(t, folder_str, effects.home()).is_some() {
                return Some(place.label.clone());
            }
        }
    }
    if let Some(etc_crontab) = effects.read(Path::new("/etc/crontab")) {
        if own_cron_job_of(&etc_crontab, folder_str, effects.home()).is_some() {
            return Some("/etc/crontab".to_string());
        }
    }
    for name in effects.list(Path::new(CRON_DIRECTORY)) {
        let p = Path::new(CRON_DIRECTORY).join(&name);
        if let Some(text) = effects.read(&p) {
            if name == BACKUP_SCHEDULE_NAME && backup_written_for_of(&text).is_some() {
                continue;
            }
            if own_cron_job_of(&text, folder_str, effects.home()).is_some() {
                return Some(p.display().to_string());
            }
        }
    }
    if effects.is_root() {
        for spool in ["/var/spool/cron/crontabs", "/var/spool/cron"] {
            for name in effects.list(Path::new(spool)) {
                if let Some(text) = effects.read(&Path::new(spool).join(&name)) {
                    if own_cron_job_of(&text, folder_str, effects.home()).is_some() {
                        return Some(format!("the crontab of {name}"));
                    }
                }
            }
        }
    }
    for place in places {
        if let SchedulePlaceKind::Systemd {
            written_folder: None,
            ..
        } = &place.kind
        {
            let units = place.text();
            if units.contains(folder_str) && mentions_backup_command(&units) {
                return Some(place.label.clone());
            }
        }
    }
    None
}

fn remove_backup_place(
    place: &SchedulePlace,
    begin_line: &str,
    end_line: &str,
    effects: &dyn ScheduleEffects,
) -> Option<String> {
    match &place.kind {
        SchedulePlaceKind::Systemd { .. } => {
            effects.run(
                "systemctl",
                &["disable", "--now", BACKUP_SYSTEMD_TIMER],
                None,
            );
            for name in [BACKUP_SYSTEMD_TIMER, BACKUP_SYSTEMD_SERVICE] {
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
            .remove(Path::new(BACKUP_CRON_FILE))
            .err()
            .map(|err| format!("{BACKUP_CRON_FILE} could not be removed ({err})")),
        SchedulePlaceKind::Crontab { user, text, .. } => {
            let updated =
                crontab_without_block(text.as_deref().unwrap_or_default(), begin_line, end_line);
            let res = write_crontab(effects, user.as_deref(), &updated);
            (!res.succeeded()).then(|| format!("crontab said: {}", said_by(&res)))
        }
    }
}

fn write_backup_place(
    place: &SchedulePlace,
    files: &ScheduleFiles,
    begin_line: &str,
    end_line: &str,
    effects: &dyn ScheduleEffects,
) -> Option<String> {
    match &place.kind {
        SchedulePlaceKind::Systemd { .. } => {
            if let Err(err) = effects.write(
                &Path::new(SYSTEMD_DIRECTORY).join(BACKUP_SYSTEMD_SERVICE),
                &files.systemd_service,
            ) {
                return Some(format!("{SYSTEMD_DIRECTORY} could not be written ({err})"));
            }
            if let Err(err) = effects.write(
                &Path::new(SYSTEMD_DIRECTORY).join(BACKUP_SYSTEMD_TIMER),
                &files.systemd_timer,
            ) {
                return Some(format!("{SYSTEMD_DIRECTORY} could not be written ({err})"));
            }
            for args in [
                &["daemon-reload"][..],
                &["enable", BACKUP_SYSTEMD_TIMER][..],
                &["restart", BACKUP_SYSTEMD_TIMER][..],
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
            .write(Path::new(BACKUP_CRON_FILE), &files.cron)
            .err()
            .map(|err| format!("{BACKUP_CRON_FILE} could not be written ({err})")),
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

struct BackupInstallContext<'a> {
    resolved: &'a Path,
    folder_str: &'a str,
    wanted_time: &'a TimeOfDay,
    runs_at: &'a str,
    backup_log: &'a str,
    files: &'a ScheduleFiles,
    begin_line: &'a str,
    end_line: &'a str,
    apply: bool,
    effects: &'a dyn ScheduleEffects,
}

fn reconcile_existing_backup_place(
    existing: &SchedulePlace,
    ctx: &BackupInstallContext<'_>,
    outcome: &mut BackupScheduleOutcome,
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
        let scheduled_at = scheduled_time_of(&text);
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
            Some(format!("it backs up {wf}, which is gone"))
        } else if scheduled_at.as_deref() != Some(ctx.wanted_time.text.as_str()) {
            Some(match scheduled_at {
                Some(at) => format!("it runs at {at}, and BACKUP_AT is {}", ctx.wanted_time.text),
                None => "an older npm start wrote it".to_string(),
            })
        } else if !missing_bins.is_empty() {
            Some(format!(
                "the PATH it runs with finds no {}",
                missing_bins.join(" and no ")
            ))
        } else if path_val.is_none()
            || !text.contains(&ctx.resolved.join("backup.sh").display().to_string())
            || !text.contains("--scheduled")
        {
            Some("an older npm start wrote it".to_string())
        } else {
            None
        };

        if ctx.apply && existing.can_write(ctx.effects) {
            if let Some(problem) = write_backup_place(
                existing,
                ctx.files,
                ctx.begin_line,
                ctx.end_line,
                ctx.effects,
            ) {
                outcome.findings.push(Finding::warn(
                    "backup-schedule-failed",
                    format!(
                        "The schedule of npm run backup ({}) could not be brought up to date: {problem}.",
                        existing.label
                    ),
                    "Run npm run doctor -- --fix to try again.",
                ));
                return None;
            }
            let why = ood_why
                .unwrap_or_else(|| "node or docker has moved since npm start wrote it".to_string());
            outcome.lines.push(changed_line(&format!(
                "Backups: npm run backup now runs {} ({}): {why}.",
                ctx.runs_at, existing.label
            )));
        } else if let Some(why) = ood_why {
            outcome.findings.push(Finding::warn(
                "backup-schedule-out-of-date",
                format!(
                    "The schedule of npm run backup ({}) is out of date: {why}.",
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

fn install_new_backup_place(
    places: &[SchedulePlace],
    ctx: &BackupInstallContext<'_>,
    outcome: &mut BackupScheduleOutcome,
) -> Option<SchedulePlace> {
    let has_systemd = ctx.effects.exists(Path::new("/run/systemd/system"));
    let free_systemd = !places.iter().any(SchedulePlace::is_systemd);
    let free_cron = !places.iter().any(SchedulePlace::is_cron);
    let own_crontab = places
        .iter()
        .find(|p| matches!(&p.kind, SchedulePlaceKind::Crontab { user: None, .. }));
    let candidate = if ctx.effects.is_root() && has_systemd && free_systemd {
        Some(SchedulePlace {
            label: format!("systemd timer {BACKUP_SYSTEMD_TIMER}"),
            kind: SchedulePlaceKind::Systemd {
                service: None,
                timer: None,
                written_folder: Some(ctx.folder_str.to_string()),
            },
        })
    } else if ctx.effects.is_root() && ctx.effects.exists(Path::new(CRON_DIRECTORY)) && free_cron {
        Some(SchedulePlace {
            label: BACKUP_CRON_FILE.to_string(),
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
            "backup-not-scheduled",
            match crontab_err {
                Some(err) => format!(
                    "Nothing runs npm run backup on this server, and npm start could not schedule it: crontab -l said {err}."
                ),
                None => "Nothing runs npm run backup on this server, and npm start cannot schedule it: there is no systemd it may use (as root) and no cron.".to_string(),
            },
            "Install cron (or run npm start as root), or run npm run backup every day from a scheduler of your own; BACKUP_SCHEDULE=off in config.env says you back it up another way.",
        ));
        return None;
    };

    if !ctx.apply {
        outcome.findings.push(Finding::warn(
            "backup-not-scheduled",
            "Nothing runs npm run backup on this server, so it is not backed up.",
            format!(
                "Run npm run doctor -- --fix (or npm start) to run it {}. Set BACKUP_SCHEDULE=off in config.env if you back it up another way.",
                ctx.runs_at
            ),
        ));
        return None;
    }
    if let Some(problem) =
        write_backup_place(&place, ctx.files, ctx.begin_line, ctx.end_line, ctx.effects)
    {
        outcome.findings.push(Finding::warn(
            "backup-schedule-failed",
            format!(
                "npm run backup could not be scheduled ({}): {problem}.",
                place.label
            ),
            "Run npm run doctor -- --fix to try again, or run npm run backup every day yourself.",
        ));
        return None;
    }
    outcome.lines.push(changed_line(&format!(
        "Backups: npm run backup now runs {} ({}), and writes what it did to {}. BACKUP_SCHEDULE=off in config.env turns it off.",
        ctx.runs_at, place.label, ctx.backup_log
    )));
    Some(place)
}

fn verify_backup_schedule_running(
    chosen: &SchedulePlace,
    runs_at: &str,
    apply: bool,
    effects: &dyn ScheduleEffects,
    outcome: &mut BackupScheduleOutcome,
) {
    if apply && chosen.is_systemd() && chosen.can_write(effects) {
        let enabled = effects.run("systemctl", &["is-enabled", BACKUP_SYSTEMD_TIMER], None);
        let active = effects.run("systemctl", &["is-active", BACKUP_SYSTEMD_TIMER], None);
        if enabled.error.is_none()
            && active.error.is_none()
            && (enabled.stdout.trim() != "enabled" || active.stdout.trim() != "active")
            && effects
                .run(
                    "systemctl",
                    &["enable", "--now", BACKUP_SYSTEMD_TIMER],
                    None,
                )
                .succeeded()
        {
            outcome.lines.push(changed_line(&format!(
                "Backups: the {} was off, and is on again: npm run backup runs {runs_at}.",
                chosen.label
            )));
        }
    }

    if chosen.is_systemd() {
        let enabled = effects.run("systemctl", &["is-enabled", BACKUP_SYSTEMD_TIMER], None);
        let active = effects.run("systemctl", &["is-active", BACKUP_SYSTEMD_TIMER], None);
        if enabled.error.is_some() || active.error.is_some() {
            let failed = if enabled.error.is_some() {
                &enabled
            } else {
                &active
            };
            outcome.findings.push(Finding::warn(
                "backup-schedule-not-running",
                format!(
                    "Whether the {} runs could not be checked: systemctl {}.",
                    chosen.label,
                    said_by(failed)
                ),
                format!("Run systemctl status {BACKUP_SYSTEMD_TIMER} to see it."),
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
                "backup-schedule-not-running",
                format!(
                    "The {} is not running ({e_str}, {a_str}), so npm run backup does not run.",
                    chosen.label
                ),
                format!("Run sudo npm run doctor -- --fix, or sudo systemctl enable --now {BACKUP_SYSTEMD_TIMER}."),
            ));
        } else {
            outcome.findings.push(Finding::ok(
                "backup-scheduled",
                format!("npm run backup runs {runs_at} ({}).", chosen.label),
            ));
        }
    } else if effects.is_cron_running() == Some(false) {
        let subject = if chosen.is_cron() {
            chosen.label.clone()
        } else {
            format!("The schedule in {}", chosen.label)
        };
        outcome.findings.push(Finding::warn(
            "backup-schedule-not-running",
            format!("{subject} runs npm run backup, but cron does not run on this server, so it never does."),
            "Start cron (sudo service cron start, or crond), and have it start with the server.",
        ));
    } else {
        outcome.findings.push(Finding::ok(
            "backup-scheduled",
            format!("npm run backup runs {runs_at} ({}).", chosen.label),
        ));
    }
}

/// Checks (and with `apply`, installs/updates/removes) the daily `backup.sh`
/// schedule on Linux (`BackupSchedule.js::scheduleBackups`).
pub fn schedule_backups(
    folder: &Path,
    settings: &Settings,
    env: &HashMap<String, String>,
    apply: bool,
    are_scheduled_backups_on: Option<bool>,
    effects: &dyn ScheduleEffects,
) -> BackupScheduleOutcome {
    let resolved = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let folder_str = resolved.display().to_string();
    let mut outcome = BackupScheduleOutcome::default();

    if !effects.exists(&resolved.join("backup.sh")) {
        return outcome;
    }

    let (mode, wanted_time, problems) = backup_schedule_settings_of(settings);
    for (msg, fix) in problems {
        outcome
            .findings
            .push(Finding::warn("backup-schedule-setting-invalid", msg, fix));
    }
    if mode == BackupScheduleMode::Invalid {
        return outcome;
    }
    if effects.platform() != "linux" {
        outcome.findings.push(Finding::note(
            "backup-schedule-not-linux",
            "npm start schedules backups on Linux only: on this server, run npm run backup every day yourself.",
        ));
        return outcome;
    }

    let path_env = env.get("PATH").map(String::as_str).unwrap_or_default();
    let has_crontab = effects.which("crontab", path_env).is_some();
    let places = collect_backup_places(&folder_str, has_crontab, effects);

    let ours: Vec<&SchedulePlace> = places
        .iter()
        .filter(|place| match &place.kind {
            SchedulePlaceKind::Crontab { block, .. } => block.is_some(),
            SchedulePlaceKind::Systemd { written_folder, .. }
            | SchedulePlaceKind::Cron { written_folder, .. } => match written_folder {
                None => false,
                Some(wf) => wf == &folder_str || !effects.exists(&Path::new(wf).join("backup.sh")),
            },
        })
        .collect();
    let own_where = detect_own_backup_job(&places, &folder_str, effects);

    let begin_line = format!(
        "# BEGIN OneUptime backup of {folder_str} (npm start writes this from BACKUP_SCHEDULE and BACKUP_AT in config.env)"
    );
    let end_line = format!("# END OneUptime backup of {folder_str}");

    let none_reason = if mode == BackupScheduleMode::Off {
        Some((
            "Backups: npm run backup is no longer scheduled: BACKUP_SCHEDULE=off in config.env."
                .to_string(),
            "npm run backup is scheduled ({where}), although BACKUP_SCHEDULE=off in config.env."
                .to_string(),
            Finding::note(
                "backup-schedule-off",
                "npm run backup is not scheduled: BACKUP_SCHEDULE=off in config.env. Back this server up some other way.",
            ),
        ))
    } else if are_scheduled_backups_on == Some(true) {
        Some((
            "Backups: the Enterprise Edition's scheduled backups are on, so npm run backup is no longer scheduled as well."
                .to_string(),
            "npm run backup is scheduled ({where}), and the Enterprise Edition's scheduled backups are on too, so the server is backed up twice."
                .to_string(),
            Finding::ok(
                "backup-schedule-enterprise",
                "The Enterprise Edition's scheduled backups are on, so npm run backup is not scheduled as well.",
            ),
        ))
    } else {
        own_where.as_ref().map(|where_str| {
            (
                format!(
                    "Backups: a cron job of your own runs npm run backup (in {where_str}), so npm start's schedule of it was removed."
                ),
                format!(
                    "npm run backup is scheduled ({{where}}), and a cron job of your own runs it too (in {where_str}), so the server is backed up twice."
                ),
                Finding::ok(
                    "backup-schedule-own-cron",
                    format!(
                        "A cron job of your own backs this server up (in {where_str}), so npm start schedules none."
                    ),
                ),
            )
        })
    };

    if let Some((removed_msg, kept_tpl, ok_finding)) = none_reason {
        let mut is_left = false;
        for place in ours {
            if apply
                && place.can_write(effects)
                && remove_backup_place(place, &begin_line, &end_line, effects).is_none()
            {
                outcome.lines.push(changed_line(&removed_msg));
                continue;
            }
            is_left = true;
            outcome.findings.push(Finding::warn(
                "backup-schedule-left-over",
                kept_tpl.replace("{where}", &place.label),
                if place.can_write(effects) {
                    "Run npm run doctor -- --fix, or npm start, to remove it."
                } else {
                    "Run sudo npm run doctor -- --fix to remove it."
                },
            ));
        }
        if !is_left {
            outcome.findings.push(ok_finding);
        }
        return outcome;
    }

    if !is_schedulable_folder(&folder_str) {
        outcome.findings.push(Finding::warn(
            "backup-schedule-folder-unsupported",
            format!("npm run backup cannot be scheduled for {folder_str}: a schedule cannot hold some of the characters in its path."),
            "Move OneUptime to a folder whose path has only letters, digits, spaces and . _ - /, or run npm run backup every day yourself.",
        ));
        return outcome;
    }

    let docker = effects.which("docker", path_env);
    let bash = effects
        .which("bash", path_env)
        .unwrap_or_else(|| "/bin/bash".to_string());
    let docker_settings: Vec<(String, String)> = DOCKER_SETTINGS
        .iter()
        .filter_map(|name| {
            let val = env.get(*name)?.trim();
            is_schedulable_value(val).then(|| ((*name).to_string(), val.to_string()))
        })
        .collect();
    let files = backup_schedule_files_of(
        &folder_str,
        &bash,
        &schedule_path_of(effects.exec_path(), docker.as_deref()),
        &docker_settings,
        effects.home(),
        effects.user(),
        &wanted_time,
    );
    let runs_at = format!("every day at {}, this server's time", wanted_time.text);
    let backup_log = backup_folder_of(&resolved, settings, effects)
        .join("backup.log")
        .display()
        .to_string();

    let ctx = BackupInstallContext {
        resolved: &resolved,
        folder_str: &folder_str,
        wanted_time: &wanted_time,
        runs_at: &runs_at,
        backup_log: &backup_log,
        files: &files,
        begin_line: &begin_line,
        end_line: &end_line,
        apply,
        effects,
    };

    let chosen = match ours.first().copied() {
        Some(existing) => match reconcile_existing_backup_place(existing, &ctx, &mut outcome) {
            Some(place) => place,
            None => return outcome,
        },
        None => match install_new_backup_place(&places, &ctx, &mut outcome) {
            Some(place) => place,
            None => return outcome,
        },
    };

    for extra in ours.iter().skip(1).copied() {
        if apply
            && extra.can_write(effects)
            && remove_backup_place(extra, &begin_line, &end_line, effects).is_none()
        {
            outcome.lines.push(changed_line(&format!(
                "Backups: npm run backup was scheduled twice; the one in {} was removed.",
                extra.label
            )));
        } else {
            outcome.findings.push(Finding::warn(
                "backup-schedule-twice",
                format!(
                    "npm run backup is scheduled twice: in {} and in {}.",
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

    verify_backup_schedule_running(&chosen, &runs_at, apply, effects, &mut outcome);
    outcome
}
