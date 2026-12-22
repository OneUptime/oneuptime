//! Bundled probe URL checks and interactive/scripted doctor follow-up fixes.

use super::*;

// ============================================================================
// DoctorFixes.js parity: probeUrlFindings, fixes_of, make_fixes
// ============================================================================

fn container_of<'a>(containers: &'a [Value], service: &str) -> Option<&'a Value> {
    containers
        .iter()
        .find(|entry| field_str(entry, "Service") == service)
}

fn published_port_of(container: &Value, container_port: u32) -> Option<u32> {
    let publishers = container.get("Publishers").and_then(Value::as_array)?;
    publishers.iter().find_map(|entry| {
        let target = number_u64(entry.get("TargetPort")) as u32;
        let published = number_u64(entry.get("PublishedPort")) as u32;
        (target == container_port && published > 0).then_some(published)
    })
}

fn ingress_runs_where_config_says(containers: &[Value], settings: &Settings) -> bool {
    let Some(ingress) = container_of(containers, INGRESS_SERVICE) else {
        return false;
    };
    let Some((_, wanted_port)) = published_ingress_of(settings.get(INGRESS_PORT_SETTING)) else {
        return false;
    };
    field_str(ingress, "State").eq_ignore_ascii_case("running")
        && published_port_of(ingress, INGRESS_CONTAINER_PORT) == Some(wanted_port)
}

/// `DoctorFixes.js::probeUrlFindings`: checks whether bundled probes in `config.env`
/// still call a loopback URL where the ingress is not published.
pub fn probe_url_findings(raw_config: &str, containers: &[Value]) -> Vec<Finding> {
    let followed = follow_ingress_port(raw_config);
    if followed.moved.is_empty() {
        return Vec::new();
    }
    let settings = Settings::parse(raw_config);
    let one = followed.moved.len() == 1;
    let ingress_there = ingress_runs_where_config_says(containers, &settings);
    let where_list: Vec<String> = followed
        .moved
        .iter()
        .map(|key| format!("{key}={}", settings.get(key).unwrap_or_default()))
        .collect();
    let where_text = listed(&where_list);
    let outcome = if ingress_there {
        if one {
            "It reaches nothing there, so it shows Disconnected and runs no monitor."
        } else {
            "They reach nothing there, so they show Disconnected and run no monitor."
        }
    } else if one {
        "Started with these settings, it would reach nothing there."
    } else {
        "Started with these settings, they would reach nothing there."
    };
    let target_url = followed.url.as_deref().unwrap_or_default();
    let ingress_at = if reads_proxy_protocol(settings.get(PROXY_PROTOCOL_SETTING)) {
        format!(
            "with {PROXY_PROTOCOL_SETTING}=true, the ingress takes this server's own requests at {target_url} alone"
        )
    } else {
        format!("{INGRESS_PORT_SETTING} publishes the ingress at {target_url}")
    };
    let level = if ingress_there {
        Level::Fix
    } else {
        Level::Warn
    };
    let message = format!(
        "The bundled {} OneUptime where the ingress is not ({where_text} in {CONFIG_FILE}): {ingress_at}. {outcome}",
        if one { "probe calls" } else { "probes call" }
    );
    let fix = if ingress_there {
        format!(
            "Run npm run doctor -- --fix to point {} at the ingress, or npm start.",
            if one { "it" } else { "them" }
        )
    } else {
        format!(
            "Run npm start: it publishes the ingress where {INGRESS_PORT_SETTING} says, and points {} at it.",
            if one { "the probe" } else { "the probes" }
        )
    };
    vec![Finding::new(
        "probe-url-not-ingress",
        level,
        message,
        Some(fix),
    )]
}

/// Settings that changed between `before` and `after` (`DoctorFixes.js::changedSettingsOf`).
pub fn changed_settings_of(before: &str, after: &str) -> Vec<(String, String)> {
    let old = Settings::parse(before);
    let new = Settings::parse(after);
    new.keys()
        .iter()
        .filter_map(|key| {
            let value = new.get(key)?;
            (old.get(key) != Some(value)).then(|| (key.clone(), value.to_string()))
        })
        .collect()
}

fn labels_of(container: &Value) -> HashMap<String, String> {
    let mut labels = HashMap::new();
    match container.get("Labels") {
        Some(Value::Object(map)) => {
            for (k, v) in map {
                if let Some(s) = v.as_str() {
                    labels.insert(k.clone(), s.to_string());
                }
            }
        }
        Some(Value::String(raw)) => {
            let mut last: Option<String> = None;
            for part in raw.split(',') {
                if let Some((k, v)) = part.split_once('=') {
                    let valid_key = !k.is_empty()
                        && k.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
                    if valid_key {
                        labels.insert(k.to_string(), v.to_string());
                        last = Some(k.to_string());
                        continue;
                    }
                }
                if let Some(ref key) = last {
                    if let Some(val) = labels.get_mut(key) {
                        val.push(',');
                        val.push_str(part);
                    }
                }
            }
        }
        _ => {}
    }
    labels
}

fn relative_if_inside(base: &Path, target: &Path) -> String {
    if let Ok(rel) = target.strip_prefix(base) {
        if !rel.as_os_str().is_empty()
            && !rel.components().any(|c| matches!(c, Component::ParentDir))
        {
            return rel.display().to_string();
        }
    }
    target.display().to_string()
}

/// `-f <file>` Compose args derived from running containers' `config_files` label.
pub fn compose_file_args_of(containers: &[Value], cwd: &Path, env: &Environment) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for container in containers {
        if let Some(files) = labels_of(container).get(COMPOSE_FILES_LABEL) {
            if !files.is_empty() {
                *counts.entry(files.clone()).or_insert(0) += 1;
            }
        }
    }
    let Some((most_used, _)) = counts.into_iter().max_by_key(|(_, count)| *count) else {
        return Vec::new();
    };
    let files: Vec<String> = most_used
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|f| relative_if_inside(cwd, Path::new(f)))
        .collect();
    if files.len() == 1
        && files[0] == "docker-compose.yml"
        && env
            .get("COMPOSE_FILE")
            .unwrap_or_default()
            .trim()
            .is_empty()
    {
        return Vec::new();
    }
    let mut args = Vec::new();
    for file in files {
        args.push("-f".to_string());
        args.push(file);
    }
    args
}

fn services_using_of(
    rendered_output: &str,
    changes: &[(String, String)],
    settings: &Settings,
) -> Vec<String> {
    let Ok(rendered) = serde_json::from_str::<Value>(rendered_output) else {
        return Vec::new();
    };
    let Some(services) = rendered.get("services").and_then(Value::as_object) else {
        return Vec::new();
    };
    let changed_keys: Vec<&str> = changes.iter().map(|(k, _)| k.as_str()).collect();
    let is_new = |value: &str| -> bool {
        if value.len() < 8 {
            return false;
        }
        !settings
            .keys()
            .iter()
            .any(|k| !changed_keys.contains(&k.as_str()) && settings.get(k) == Some(value))
    };

    services
        .iter()
        .filter_map(|(service, def)| {
            let names: Vec<String> = match def.get("environment") {
                Some(Value::Array(list)) => list
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.split('=').next().unwrap_or_default().to_string())
                    .collect(),
                Some(Value::Object(map)) => map.keys().cloned().collect(),
                _ => Vec::new(),
            };
            let text = def.to_string();
            let matches = changes.iter().any(|(key, value)| {
                if names.iter().any(|n| n == key) {
                    return true;
                }
                if !is_new(value) {
                    return false;
                }
                let encoded = serde_json::to_string(value).unwrap_or_default();
                let inner = encoded
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .unwrap_or(&encoded);
                !inner.is_empty() && text.contains(inner)
            });
            matches.then(|| service.clone())
        })
        .collect()
}

fn services_words(services: &[String]) -> String {
    format!(
        "the {} {}",
        listed(services),
        if services.len() == 1 {
            "service"
        } else {
            "services"
        }
    )
}

fn command_line_of(command: &str, args: &[String]) -> String {
    std::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .map(|part| {
            if part
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '$'))
            {
                serde_json::to_string(part).unwrap_or_else(|_| part.to_string())
            } else {
                part.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn fix_failure_reason(result: &Finished) -> String {
    if result.did_time_out() {
        return format!("it took more than {} minutes", FIX_TIMEOUT.as_secs() / 60);
    }
    if let Some(error) = &result.error {
        return error.clone();
    }
    let said: Vec<&str> = result
        .stderr
        .split('\n')
        .chain(result.stdout.split('\n'))
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    said.last().map_or_else(
        || format!("it exited with code {}", result.code()),
        |line| (*line).to_string(),
    )
}

/// An actionable follow-up fix offered by `oneuptime doctor --fix` (`DoctorFixes.js`).
#[derive(Debug, Clone)]
pub enum DoctorFixKind {
    DockerCommand {
        args: Vec<String>,
    },
    ProbeUrl {
        config_path: PathBuf,
        now: DateTime<Utc>,
        recreate_args: Option<Vec<String>>,
        one: bool,
    },
}

/// One fix offered by `--fix`.
#[derive(Debug, Clone)]
pub struct DoctorFix {
    pub words: String,
    pub shown: String,
    pub question: String,
    pub done: String,
    pub failed: String,
    pub kind: DoctorFixKind,
}

/// Inputs for [`fixes_of`].
pub struct FixContext<'a> {
    pub folder: &'a Path,
    pub config_path: &'a Path,
    pub env: &'a Environment,
    pub runner: &'a dyn Runner,
    pub raw_config: &'a str,
    pub now: DateTime<Utc>,
    pub service_names: &'a [String],
    pub containers: &'a [Value],
    pub waiting: &'a [(String, Vec<String>)],
    pub config_changes: &'a [(String, String)],
    pub disk_is_low: bool,
}

impl std::fmt::Debug for FixContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixContext")
            .field("folder", &self.folder)
            .field("config_path", &self.config_path)
            .field("now", &self.now)
            .field("service_names", &self.service_names)
            .field("disk_is_low", &self.disk_is_low)
            .finish_non_exhaustive()
    }
}

fn own_image_filter_args(settings: &Settings) -> Vec<String> {
    let mut args = vec!["--filter".to_string(), "reference=oneuptime/*".to_string()];
    let registry = settings.trimmed("IMAGE_REGISTRY");
    if !registry.is_empty() {
        args.push("--filter".to_string());
        args.push(format!("reference={registry}/oneuptime/*"));
    }
    args
}

fn unused_old_images_fix(
    ctx: &FixContext<'_>,
    run_docker: &dyn Fn(Vec<String>) -> Finished,
) -> Option<DoctorFix> {
    let mut ls_args = vec!["image".to_string(), "ls".to_string()];
    ls_args.extend(own_image_filter_args(ctx.env.config()));
    ls_args.extend([
        "--format".to_string(),
        "{{.ID}} {{.Repository}}:{{.Tag}}".to_string(),
    ]);
    let images = run_docker(ls_args);
    let used = run_docker(vec![
        "ps".to_string(),
        "--all".to_string(),
        "--format".to_string(),
        "{{.Image}}".to_string(),
    ]);
    if !images.succeeded() || !used.succeeded() {
        return None;
    }
    let app_tag = {
        let t = ctx.env.config().trimmed("APP_TAG");
        if t.is_empty() {
            "release".to_string()
        } else {
            t
        }
    };
    let in_use: Vec<String> = used
        .stdout
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|img| img.strip_prefix("sha256:").unwrap_or(img).to_string())
        .collect();
    let listed_images: Vec<(String, String, String)> = images
        .stdout
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|line| {
            let mut parts = line.split_whitespace();
            let id = parts
                .next()
                .unwrap_or_default()
                .strip_prefix("sha256:")
                .unwrap_or_default()
                .to_string();
            let reference = parts.next().unwrap_or_default().to_string();
            let tag = reference
                .rsplit_once(':')
                .map_or("", |(_, t)| t)
                .to_string();
            (id, reference, tag)
        })
        .collect();
    let used_ids: Vec<String> = listed_images
        .iter()
        .filter(|(id, reference, tag)| {
            tag == &app_tag
                || in_use.iter().any(|name| {
                    name == reference
                        || (name.len() >= 12
                            && (id.starts_with(name.as_str()) || name.starts_with(id.as_str())))
                })
        })
        .map(|(id, _, _)| id.clone())
        .collect();
    let mut old: Vec<String> = Vec::new();
    for (id, reference, tag) in &listed_images {
        let name = if tag == "<none>" { id } else { reference };
        if !id.is_empty() && !used_ids.contains(id) && !old.contains(name) {
            old.push(name.clone());
        }
    }
    if old.is_empty() {
        return None;
    }
    let one = old.len() == 1;
    let mut rm_args = vec!["image".to_string(), "rm".to_string()];
    rm_args.extend(old.iter().cloned());
    let shown = command_line_of("docker", &rm_args);
    let count_words = if one {
        "image".to_string()
    } else {
        format!("{} images", old.len())
    };
    Some(DoctorFix {
        words: format!(
            "Remove the {count_words} of earlier OneUptime versions that no container uses, to free up disk"
        ),
        shown,
        question: if one { "Remove it?" } else { "Remove them?" }.to_string(),
        done: format!("Removed the {count_words} of earlier OneUptime versions."),
        failed: "Not every image was removed".to_string(),
        kind: DoctorFixKind::DockerCommand { args: rm_args },
    })
}

/// Computes the ordered list of follow-up fixes `--fix` can offer (`DoctorFixes.js::fixesOf`).
pub fn fixes_of(ctx: &FixContext<'_>) -> Vec<DoctorFix> {
    let file_args = compose_file_args_of(ctx.containers, ctx.folder, ctx.env);
    let exported = ctx.env.exported();
    let run_docker = |args: Vec<String>| -> Finished {
        ctx.runner.run(
            &Command::new("docker", args)
                .envs(&exported)
                .cwd(ctx.folder.to_path_buf())
                .timeout(COMMAND_TIMEOUT),
        )
    };
    let mut fixes = Vec::new();
    let mut recreated: Vec<String> = Vec::new();

    // 1. Recreate services that read settings changed by config.env fixes.
    if !ctx.config_changes.is_empty() {
        let mut config_args = vec!["compose".to_string()];
        config_args.extend(file_args.iter().cloned());
        config_args.extend([
            "config".to_string(),
            "--format".to_string(),
            "json".to_string(),
        ]);
        let rendered = run_docker(config_args);
        if rendered.succeeded() {
            let services: Vec<String> =
                services_using_of(&rendered.stdout, ctx.config_changes, ctx.env.config())
                    .into_iter()
                    .filter(|s| {
                        ctx.service_names.iter().any(|n| n == s)
                            && container_of(ctx.containers, s).is_some()
                    })
                    .collect();
            if !services.is_empty() {
                let one = services.len() == 1;
                let mut up_args = vec!["compose".to_string()];
                up_args.extend(file_args.iter().cloned());
                up_args.extend(["up".to_string(), "-d".to_string(), "--no-deps".to_string()]);
                up_args.extend(services.iter().cloned());
                let shown = command_line_of("docker", &up_args);
                fixes.push(DoctorFix {
                    words: format!(
                        "Recreate {}, which {} what --fix changed in {CONFIG_FILE}, so {} with it",
                        services_words(&services),
                        if one { "uses" } else { "use" },
                        if one { "it runs" } else { "they run" }
                    ),
                    shown,
                    question: if one {
                        "Recreate it?"
                    } else {
                        "Recreate them?"
                    }
                    .to_string(),
                    done: format!("Recreated {}.", services_words(&services)),
                    failed: format!("{} could not be recreated", if one { "It" } else { "They" }),
                    kind: DoctorFixKind::DockerCommand { args: up_args },
                });
                recreated = services;
            }
        }
    }

    // 2. Point bundled probes at ingress and recreate them.
    let followed = follow_ingress_port(ctx.raw_config);
    if !followed.moved.is_empty()
        && ingress_runs_where_config_says(ctx.containers, ctx.env.config())
    {
        let probes: Vec<String> = followed
            .moved
            .iter()
            .filter_map(|k| probe_service_of_url_setting(k))
            .filter(|svc| container_of(ctx.containers, svc).is_some())
            .map(str::to_string)
            .collect();
        let one = followed.moved.len() == 1;
        let url = followed.url.as_deref().unwrap_or_default();
        let settings_words = format!(
            "{} {} {url} in {CONFIG_FILE}",
            listed(&followed.moved),
            if one { "becomes" } else { "become" }
        );
        let recreate_args = if probes.is_empty() {
            None
        } else {
            let mut args = vec!["compose".to_string()];
            args.extend(file_args.iter().cloned());
            args.extend(["up".to_string(), "-d".to_string(), "--no-deps".to_string()]);
            args.extend(probes.iter().cloned());
            Some(args)
        };
        let words = if probes.is_empty() {
            format!(
                "Point the bundled {} at the ingress: {settings_words}",
                if one { "probe" } else { "probes" }
            )
        } else {
            format!(
                "Point the bundled {} at the ingress: {settings_words}, and {} {} recreated with it",
                if one { "probe" } else { "probes" },
                services_words(&probes),
                if probes.len() == 1 { "is" } else { "are" }
            )
        };
        let shown = match &recreate_args {
            Some(args) => format!("{settings_words}, then {}", command_line_of("docker", args)),
            None => settings_words,
        };
        fixes.push(DoctorFix {
            words,
            shown,
            question: if one {
                "Point it there?"
            } else {
                "Point them there?"
            }
            .to_string(),
            done: format!(
                "Pointed the bundled {} at the ingress, at {url}.",
                if one { "probe" } else { "probes" }
            ),
            failed: format!(
                "The bundled {} not pointed at the ingress",
                if one { "probe was" } else { "probes were" }
            ),
            kind: DoctorFixKind::ProbeUrl {
                config_path: ctx.config_path.to_path_buf(),
                now: ctx.now,
                recreate_args,
                one,
            },
        });
    }

    // 3. Start stopped or missing containers (not OOMKilled, not waiting, not already recreated).
    let waiting_names: Vec<&str> = ctx
        .waiting
        .iter()
        .flat_map(|(_, others)| others.iter().map(String::as_str))
        .collect();
    let mut to_start: Vec<String> = Vec::new();
    for service in ctx.service_names {
        if waiting_names.contains(&service.as_str()) || recreated.iter().any(|r| r == service) {
            continue;
        }
        let container = container_of(ctx.containers, service);
        let startable = match container {
            None => true,
            Some(c) => {
                let state = field_str(c, "State").to_ascii_lowercase();
                let oom = match c.get("OOMKilled") {
                    Some(Value::Bool(b)) => *b,
                    Some(Value::String(s)) => s.eq_ignore_ascii_case("true"),
                    _ => false,
                };
                matches!(state.as_str(), "exited" | "created") && !oom
            }
        };
        if startable {
            if !to_start.contains(service) {
                to_start.push(service.clone());
            }
            if let Some((_, waiters)) = ctx.waiting.iter().find(|(s, _)| s == service) {
                for waiter in waiters {
                    if !to_start.contains(waiter) {
                        to_start.push(waiter.clone());
                    }
                }
            }
        }
    }
    if !to_start.is_empty() {
        let one = to_start.len() == 1;
        let with_container = to_start
            .iter()
            .filter(|s| container_of(ctx.containers, s).is_some())
            .count();
        let why = if with_container == to_start.len() {
            if one {
                "which is stopped"
            } else {
                "which are stopped"
            }
        } else if with_container == 0 {
            if one {
                "which has no container"
            } else {
                "which have no container"
            }
        } else {
            "which are stopped or have no container"
        };
        let mut up_args = vec!["compose".to_string()];
        up_args.extend(file_args.iter().cloned());
        up_args.extend([
            "up".to_string(),
            "-d".to_string(),
            "--no-recreate".to_string(),
        ]);
        up_args.extend(to_start.iter().cloned());
        let shown = command_line_of("docker", &up_args);
        fixes.push(DoctorFix {
            words: format!("Start {}, {why}", services_words(&to_start)),
            shown,
            question: if one { "Start it?" } else { "Start them?" }.to_string(),
            done: format!("Started {}.", services_words(&to_start)),
            failed: format!("{} could not be started", if one { "It" } else { "They" }),
            kind: DoctorFixKind::DockerCommand { args: up_args },
        });
    }

    // 4. Remove unused old OneUptime images when disk is low.
    if ctx.disk_is_low {
        if let Some(fix) = unused_old_images_fix(ctx, &run_docker) {
            fixes.push(fix);
        }
    }

    fixes
}

fn is_yes(answer: &str) -> bool {
    let lower = answer.trim().to_ascii_lowercase();
    lower == "y" || lower == "yes"
}

/// Presents each fix, asks unless `yes`, runs it on yes, and logs each outcome
/// (`DoctorFixes.js::makeFixes`). Returns how many fixes were applied.
#[allow(clippy::too_many_arguments)]
pub fn make_fixes(
    fixes: &[DoctorFix],
    yes: bool,
    interactive: bool,
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
    console: &mut Console<'_>,
    said: &mut Vec<String>,
) -> usize {
    if fixes.is_empty() {
        return 0;
    }
    let mut emit = |line: String| {
        said.push(line);
    };
    let mut made = 0usize;
    let mut unasked = 0usize;
    let exported = env.exported();

    emit(String::new());
    emit(if yes {
        "What --fix makes now, as --yes says:".to_string()
    } else {
        "What --fix can make now, each only when you say yes:".to_string()
    });

    for fix in fixes {
        emit(format!("  {}:", fix.words));
        emit(format!("      {}", fix.shown));
        if !yes {
            if !interactive {
                unasked += 1;
                continue;
            }
            match console.ask(&format!("  {} [y/N] ", fix.question)) {
                Some(answer) => {
                    if !is_yes(&answer) {
                        emit(format!("  {NOTE} Left as it is."));
                        continue;
                    }
                }
                None => {
                    unasked += 1;
                    continue;
                }
            }
        }

        let outcome: Result<(), String> = match &fix.kind {
            DoctorFixKind::DockerCommand { args } => {
                let res = runner.run(
                    &Command::new("docker", args.clone())
                        .envs(&exported)
                        .cwd(folder.to_path_buf())
                        .timeout(FIX_TIMEOUT),
                );
                if res.succeeded() {
                    Ok(())
                } else {
                    Err(fix_failure_reason(&res))
                }
            }
            DoctorFixKind::ProbeUrl {
                config_path,
                now,
                recreate_args,
                one,
            } => {
                let write_res = fs::read_to_string(config_path)
                    .map_err(|e| e.to_string())
                    .and_then(|current| {
                        let moved = follow_ingress_port(&current);
                        if !moved.moved.is_empty() {
                            rewrite_config(config_path, &moved.contents, *now)
                                .map(|_| ())
                                .map_err(|e| e.to_string())
                        } else {
                            Ok(())
                        }
                    });
                match write_res {
                    Err(reason) => Err(reason),
                    Ok(()) => match recreate_args {
                        None => Ok(()),
                        Some(args) => {
                            let res = runner.run(
                                &Command::new("docker", args.clone())
                                    .envs(&exported)
                                    .cwd(folder.to_path_buf())
                                    .timeout(FIX_TIMEOUT),
                            );
                            if res.succeeded() {
                                Ok(())
                            } else {
                                Err(format!(
                                    "{CONFIG_FILE} points {} at the ingress, but {}",
                                    if *one { "it" } else { "them" },
                                    fix_failure_reason(&res)
                                ))
                            }
                        }
                    },
                }
            }
        };

        match outcome {
            Ok(()) => {
                made += 1;
                emit(format!("  {OK} {}", fix.done));
            }
            Err(reason) => {
                emit(format!("  {STOP} {}: {reason}.", fix.failed));
            }
        }
    }

    if unasked > 0 {
        emit(
            "No one can answer here, so none was made: run npm run doctor -- --fix --yes to make them."
                .to_string(),
        );
    }
    if made > 0 {
        emit("Run npm run doctor again to see what is left.".to_string());
    }
    made
}
