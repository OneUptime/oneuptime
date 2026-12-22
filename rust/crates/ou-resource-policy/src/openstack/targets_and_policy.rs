use super::*;

// ---- What a target entry may say ------------------------------------------------------------

/// `HOST_TARGET_ENTRY`: `^[A-Za-z0-9*][A-Za-z0-9._*-]{0,254}$`.
pub(super) fn is_host_target_entry(value: &str) -> bool {
    made_of(
        value,
        |b| b.is_ascii_alphanumeric() || b == b'*',
        |b| is_name_byte(b) || b == b'*',
        0,
        254,
    )
}

/// `ID_TARGET_ENTRY`: `^[0-9a-fA-F*][0-9a-fA-F*-]{0,63}$`.
pub(super) fn is_id_target_entry(value: &str) -> bool {
    made_of(
        value,
        |b| is_hex(b) || b == b'*',
        |b| is_hex(b) || b == b'*' || b == b'-',
        0,
        63,
    )
}

/// `describeOpenStackTargetEntryProblem`: why an entry of ONEUPTIME_AI_PROTECTED_TARGETS or
/// ONEUPTIME_AI_WRITE_TARGETS means nothing here, or `None` when it reads. A project and an
/// instance go by their IDs: a name can be reused, and a tenant can rename its instance into or
/// out of a list.
pub fn describe_openstack_target_entry_problem(entry: &str) -> Option<String> {
    let text = js_trim(entry);
    let (kind, value) = match text.find(':') {
        Some(colon) if colon > 0 => (&text[..=colon], &text[colon + 1..]),
        _ => ("", ""),
    };
    let shown = shorten(text);
    if kind != PROJECT_TARGET_PREFIX && kind != HOST_TARGET_PREFIX && kind != INSTANCE_TARGET_PREFIX
    {
        return Some(format!(
            "\"{shown}\" does not say what it is: write project:ID, host:NAME or instance:ID."
        ));
    }
    if kind == HOST_TARGET_PREFIX {
        return (!is_host_target_entry(value)).then(|| {
            format!("\"{shown}\" is not a host's name: letters, digits, dots, dashes and underscores, with * for any run of them.")
        });
    }
    (!is_id_target_entry(value)).then(|| {
        format!("\"{shown}\" is not an ID: write the ID a list prints (with * for any run of it), because a name can be reused. openstack project show NAME -f value -c id prints a project's.")
    })
}

/// `shortHostName`: a host's name without its domain, the way Nova's services write it.
pub(super) fn short_host_name(name: &str) -> &str {
    let is_address = !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    match name.find('.') {
        Some(dot) if dot > 0 && !is_address && !name.contains(':') => &name[..dot],
        _ => name,
    }
}

/// `hostEntryNames`: whether a host entry names this host - compute-01 and
/// compute-01.example.internal are one machine. A pattern with a * is read as written.
pub(super) fn host_entry_names(entry: &str, host: &str) -> bool {
    let pattern = js_trim(entry).to_lowercase();
    let name = js_trim(host).to_lowercase();
    if pattern.is_empty() || name.is_empty() {
        return false;
    }
    if pattern.contains('*') {
        return glob_matches_target(&pattern, &name)
            || glob_matches_target(&pattern, short_host_name(&name));
    }
    short_host_name(&pattern) == short_host_name(&name)
}

/// `readEntry`: the part of an entry after its kind's prefix, read without regard to case.
pub(super) fn read_entry<'a>(entry: &'a str, prefix: &str) -> Option<&'a str> {
    let text = js_trim(entry);
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &text[prefix.len()..])
}

pub(super) fn id_entry_names(pattern: &str, id: &str) -> bool {
    glob_matches_target(&pattern.to_lowercase(), &js_trim(id).to_lowercase())
}

/// `isProtectedOpenStackTarget`: does this protected entry name this target?
pub fn is_protected_openstack_target(target: &str, protected_target: &str) -> bool {
    let Some(host_entry) = read_entry(protected_target, HOST_TARGET_PREFIX) else {
        return false;
    };
    if target == SCHEDULER_CHOOSES_DESTINATION {
        return true;
    }
    [HOST_TARGET_PREFIX, DESTINATION_TARGET_PREFIX]
        .iter()
        .find_map(|prefix| target.strip_prefix(prefix))
        .is_some_and(|host| host_entry_names(host_entry, host))
}

/// `isOpenStackTargetInWriteScope`: may this target still be inside these write targets? It
/// answers on what the words say: an instance held to a project or a host entry, and an agent
/// held to a host entry, pass here - only the agent can read those, and
/// [`get_openstack_live_scope_refusal`] decides when it runs the change. A move's destination is
/// held to the host entries, when there are any.
pub fn is_openstack_target_in_write_scope(target: &str, write_targets: &[String]) -> bool {
    let host_entries: Vec<&str> = write_targets
        .iter()
        .filter_map(|entry| read_entry(entry, HOST_TARGET_PREFIX))
        .collect();
    let has_project_entry = write_targets
        .iter()
        .any(|entry| read_entry(entry, PROJECT_TARGET_PREFIX).is_some());
    if let Some(id) = target.strip_prefix(INSTANCE_TARGET_PREFIX) {
        return !host_entries.is_empty()
            || has_project_entry
            || write_targets.iter().any(|entry| {
                read_entry(entry, INSTANCE_TARGET_PREFIX)
                    .is_some_and(|pattern| id_entry_names(pattern, id))
            });
    }
    if target.starts_with(AGENT_TARGET_PREFIX) {
        return !host_entries.is_empty();
    }
    if let Some(host) = target.strip_prefix(HOST_TARGET_PREFIX) {
        return host_entries
            .iter()
            .any(|entry| host_entry_names(entry, host));
    }
    if let Some(host) = target.strip_prefix(DESTINATION_TARGET_PREFIX) {
        if host_entries.is_empty() {
            return true;
        }
        if target == SCHEDULER_CHOOSES_DESTINATION {
            return false;
        }
        return host_entries
            .iter()
            .any(|entry| host_entry_names(entry, host));
    }
    false
}

/// What the agent read of one thing a change touches, just before it changes it
/// (`OpenStackLiveTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStackLiveTarget {
    /// As the policy names it: instance:<id>, host:<name> or agent:<id>.
    pub target: String,
    /// `None` when what it read did not say (or it is not an instance).
    pub project_id: Option<String>,
    /// What its host goes by. Empty when what it read did not say.
    pub hosts: Vec<String>,
}

/// `getOpenStackLiveScopeRefusal`: the agent's last word on where a change lands, on what it
/// just read. Protected entries first, because they win over every other setting. What it could
/// not read is never in scope.
pub fn get_openstack_live_scope_refusal(
    display_command: &str,
    targets: &[OpenStackLiveTarget],
    protected_targets: &[String],
    write_targets: &[String],
) -> Option<String> {
    let shown = display_command;
    for live in targets {
        let id = live
            .target
            .strip_prefix(INSTANCE_TARGET_PREFIX)
            .unwrap_or_default();
        for entry in protected_targets {
            let project = read_entry(entry, PROJECT_TARGET_PREFIX);
            let host = read_entry(entry, HOST_TARGET_PREFIX);
            let instance = read_entry(entry, INSTANCE_TARGET_PREFIX);
            if let Some(project) = project.filter(|_| !id.is_empty()) {
                let Some(project_id) = live.project_id.as_deref() else {
                    return Some(format!(
                        "\"{shown}\" would change {}, and the agent could not read which project it is in, so it cannot show that it stays off {entry}. It did not run.",
                        live.target
                    ));
                };
                if id_entry_names(project, project_id) {
                    return Some(format!(
                        "\"{shown}\" would change {}, in project {project_id}, which the OpenStack AI agent protects ({entry}). {PROTECTED_WINS_NOTE}",
                        live.target
                    ));
                }
            }
            if let Some(host) = host {
                if live.hosts.is_empty() {
                    return Some(format!(
                        "\"{shown}\" would change {}, and the agent could not read which host it is on, so it cannot show that it stays off {entry}. It did not run.",
                        live.target
                    ));
                }
                if let Some(named) = live
                    .hosts
                    .iter()
                    .find(|candidate| host_entry_names(host, candidate))
                {
                    return Some(format!(
                        "\"{shown}\" would change {}, on host {named}, which the OpenStack AI agent protects ({entry}). {PROTECTED_WINS_NOTE}",
                        live.target
                    ));
                }
            }
            if let Some(instance) = instance {
                if !id.is_empty() && id_entry_names(instance, id) {
                    return Some(format!(
                        "\"{shown}\" would change {}, which the OpenStack AI agent protects ({entry}). {PROTECTED_WINS_NOTE}",
                        live.target
                    ));
                }
            }
        }
    }
    if write_targets.is_empty() {
        return None;
    }
    for live in targets {
        let id = live
            .target
            .strip_prefix(INSTANCE_TARGET_PREFIX)
            .unwrap_or_default();
        let in_scope = write_targets.iter().any(|entry| {
            read_entry(entry, PROJECT_TARGET_PREFIX).is_some_and(|project| {
                live.project_id
                    .as_deref()
                    .is_some_and(|project_id| id_entry_names(project, project_id))
            }) || read_entry(entry, HOST_TARGET_PREFIX).is_some_and(|host| {
                live.hosts
                    .iter()
                    .any(|candidate| host_entry_names(host, candidate))
            }) || read_entry(entry, INSTANCE_TARGET_PREFIX)
                .is_some_and(|instance| !id.is_empty() && id_entry_names(instance, id))
        });
        if !in_scope {
            return Some(format!(
                "\"{shown}\" would change {}{}{}, which is outside the targets the OpenStack AI agent may change (ONEUPTIME_AI_WRITE_TARGETS={}). Add it there and restart the agent, or leave this change to a person.",
                live.target,
                live.project_id
                    .as_deref()
                    .filter(|project| !project.is_empty())
                    .map_or_else(String::new, |project| format!(", in project {project}")),
                live.hosts
                    .first()
                    .filter(|host| !host.is_empty())
                    .map_or_else(String::new, |host| format!(", on host {host}")),
                write_targets.join(",")
            ));
        }
    }
    None
}

// ---- Refusals -------------------------------------------------------------------------------

/// Keystone's identity data. Off-limits whoever could read it, and the commands are named only
/// so the model hears why: the allowlist alone keeps them out.
pub(super) const KEYSTONE_IDENTITY_COMMANDS: &[&str] = &[
    "user",
    "credential",
    "role",
    "implied role",
    "application credential",
    "access rule",
    "access token",
    "request token",
    "ec2 credentials",
    "token",
    "trust",
    "group",
    "mapping",
    "identity provider",
    "service provider",
    "federation",
    "federation protocol",
    "consumer",
    "policy",
    "limit",
    "registered limit",
    "keypair",
];
pub(super) const KEYSTONE_IDENTITY_REASON: &str = "Keystone's users, groups, credentials, role assignments and tokens, and everything else that says who may do what, are off-limits to OneUptime AI, to read or to change";
pub(super) const SECRET_STORE_COMMANDS: &[&str] = &["secret", "acl", "ca", "order"];
pub(super) const SECRET_STORE_REASON: &str =
    "Barbican's secrets, orders and certificates are off-limits to OneUptime AI";
pub(super) const CONSOLE_COMMANDS: &[&str] =
    &["console", "server console", "server ssh", "server exec"];
pub(super) const CONSOLE_REASON: &str = "a console hands out a guest's screen, and its log holds whatever the guest printed, so OneUptime AI never reads them; server show and server event list say how an instance is";
/// Why a change nobody listed is refused, in the truest words there are. Only for the reason:
/// anything the routes do not list is refused whether or not it is named here.
pub(super) const DELETING_WORDS: &[&str] = &["delete", "purge", "cleanup"];
pub(super) const DELETING_REASON: &str = "it deletes, and nothing OneUptime AI runs on a cloud ever deletes. If that is the fix, say so in the report, for a person to do";
pub(super) const QUOTA_COMMANDS: &[&str] = &["quota", "limits"];
pub(super) const QUOTA_REASON: &str =
    "a project's quotas are for a person to change, never OneUptime AI";
pub(super) const SECURITY_GROUP_COMMANDS: &[&str] = &["security group", "security group rule"];
pub(super) const SECURITY_GROUP_REASON: &str = "security groups decide who can reach what, so they are for a person to change, never OneUptime AI";
pub(super) const FORCED_STATE_REASON: &str = "forcing a state only changes what the database says, and hides what went wrong, so it is for a person to do, never OneUptime AI";
pub(super) const FORCED_DOWN_REASON: &str = "forcing a service down tells Nova a host is dead without anyone having checked, so it is for a person to do, never OneUptime AI";
pub(super) const WRITE_WORDS: &[&str] = &[
    "abort", "add", "attach", "confirm", "create", "detach", "evacuate", "expand", "extend",
    "failover", "freeze", "import", "lock", "migrate", "pause", "reboot", "rebuild", "remove",
    "rescue", "reset", "resize", "restore", "resume", "retype", "revert", "revoke", "set",
    "shelve", "start", "stop", "suspend", "thaw", "unlock", "unpause", "unrescue", "unset",
    "unshelve", "update",
];
/// Options that would choose another cloud, login, API version or client behaviour. The agent's
/// own settings decide all of those.
pub(super) const GLOBAL_OPTION_REASON: &str = "a command may not choose another cloud, login, API version or endpoint: the agent uses its own credential, and its settings say where. --os-region-name is the one global option, for another region";
pub(super) const GLOBAL_OPTIONS: &[&str] = &[
    "insecure",
    "verify",
    "debug",
    "verbose",
    "quiet",
    "timing",
    "log-file",
    "help",
    "version",
    "no-paging",
    "profile",
    "enable-beta-commands",
];

/// `describeRefusedCommand`: why these command words are refused, in the truest words there are.
/// `words` is every word before the first one starting with "-", and `rest` all of them.
pub(super) fn describe_refused_command(words: &[String], rest: &[String]) -> String {
    let joined = shorten(&words.join(" "));
    for length in [3usize, 2, 1] {
        if words.len() < length {
            continue;
        }
        let prefix = words[..length].join(" ");
        let prefix = prefix.as_str();
        if KEYSTONE_IDENTITY_COMMANDS.contains(&prefix) {
            return KEYSTONE_IDENTITY_REASON.to_string();
        }
        if SECRET_STORE_COMMANDS.contains(&prefix) {
            return SECRET_STORE_REASON.to_string();
        }
        if CONSOLE_COMMANDS.contains(&prefix) {
            return CONSOLE_REASON.to_string();
        }
        if QUOTA_COMMANDS.contains(&prefix) {
            return QUOTA_REASON.to_string();
        }
        if SECURITY_GROUP_COMMANDS.contains(&prefix) {
            return SECURITY_GROUP_REASON.to_string();
        }
    }
    if words
        .iter()
        .any(|word| DELETING_WORDS.contains(&word.as_str()))
    {
        return format!("\"openstack {joined}\": {DELETING_REASON}");
    }
    if rest
        .iter()
        .any(|word| word == "--state" || word == "--reset-status")
    {
        return format!("\"openstack {joined}\": {FORCED_STATE_REASON}");
    }
    if words
        .iter()
        .any(|word| WRITE_WORDS.contains(&word.as_str()))
    {
        return format!(
            "\"openstack {joined}\": it would change the cloud in a way OneUptime AI may not. The changes it may make: {}. If another change is the fix, say so in the report, for a person to make",
            *OPENSTACK_CHANGES_SUMMARY
        );
    }
    format!(
        "\"openstack {joined}\" is not a command OneUptime AI may run. {}",
        *OPENSTACK_READABLE_COMMANDS_SUMMARY
    )
}

// ---- Analysis -------------------------------------------------------------------------------

/// `listOptionNames`: a route's options, for refusals.
pub(super) fn list_option_names(route: &OpenStackRoute) -> String {
    let mut names: Vec<&str> = route.options.iter().map(|(name, _)| *name).collect();
    if let Some(paging) = route.paging.as_ref() {
        names.push(LIMIT_OPTION);
        if paging.marker.is_some() {
            names.push(MARKER_OPTION);
        }
    }
    if names.is_empty() {
        "it takes no options but -f and --os-region-name".to_string()
    } else {
        format!(
            "its options are {}, -f and --os-region-name",
            names
                .iter()
                .map(|name| format!("--{name}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

/// A JavaScript object's own string keys, in insertion order: a key set again keeps its place.
pub(super) fn set_entry(entries: &mut Vec<(String, String)>, key: &str, value: &str) {
    match entries.iter_mut().find(|(known, _)| known == key) {
        Some(entry) => entry.1 = value.to_string(),
        None => entries.push((key.to_string(), value.to_string())),
    }
}

/// `analyzeOpenStackArgv`: the whole judgement of one argv (program included). Both
/// `evaluate_argv` and [`parse_openstack_command`] are views of this, so the request the agent
/// sends is exactly what was tiered.
pub(super) fn analyze_openstack_argv(argv: &[String]) -> Analysis {
    if argv.is_empty() {
        return Err("Empty command.".to_string());
    }
    if argv.len() > MAX_RESOURCE_COMMAND_TOKENS {
        return Err(format!(
            "A command may have at most {MAX_RESOURCE_COMMAND_TOKENS} words."
        ));
    }
    let total: usize = argv.iter().map(|word| utf16_len(word)).sum();
    if total > MAX_COMMAND_LENGTH_CHARS {
        return Err(format!(
            "Command exceeds the {MAX_COMMAND_LENGTH_CHARS}-character limit."
        ));
    }
    if argv.iter().any(|word| word.contains(['\n', '\r', '\0'])) {
        return Err(
            "A command must be a single line: no word may hold a newline or a NUL character."
                .to_string(),
        );
    }
    if argv[0] != OPENSTACK_PROGRAM {
        return Err(format!(
            "an OpenStack command starts with \"{OPENSTACK_PROGRAM}\". {}",
            *OPENSTACK_READABLE_COMMANDS_SUMMARY
        ));
    }
    let Some(first) = argv.get(1) else {
        return Err(format!(
            "name what to read, such as openstack compute service list. {}",
            *OPENSTACK_READABLE_COMMANDS_SUMMARY
        ));
    };
    if first.starts_with('-') {
        return Err(format!(
            "the command words come right after openstack, before any option (openstack server list --os-region-name RegionTwo). {}{}",
            if *first == format!("--{REGION_OPTION}") {
                String::new()
            } else {
                format!("{GLOBAL_OPTION_REASON}. ")
            },
            *OPENSTACK_READABLE_COMMANDS_SUMMARY
        ));
    }
    if first == OPENSTACK_DRY_RUN_WORD {
        return analyze_dry_run(argv.get(2..).unwrap_or_default());
    }
    if let Some(change) = analyze_change(&argv[1..]) {
        return change;
    }
    // The longest run of words that is a route: server event list, not server.
    let mut leading: Vec<String> = Vec::new();
    for word in &argv[1..] {
        if word.starts_with('-') || leading.len() > MAX_COMMAND_WORDS {
            break;
        }
        leading.push(word.clone());
    }
    let mut found: Option<(&'static OpenStackRoute, usize)> = None;
    for length in (1..=leading.len().min(MAX_COMMAND_WORDS)).rev() {
        if let Some(route) = route_named(&leading[..length]) {
            found = Some((route, length));
            break;
        }
    }
    let Some((route, command_length)) = found else {
        return Err(describe_refused_command(&leading, &argv[1..]));
    };
    analyze_route(route, &argv[1 + command_length..])
}

/// `analyzeRoute`: the words after the command words, read against the route's closed lists.
pub(super) fn analyze_route(route: &'static OpenStackRoute, words: &[String]) -> Analysis {
    let place = format!("openstack {}", route.command);
    let mut values: Vec<(String, String)> = Vec::new();
    let mut positionals: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut query: Vec<(String, String)> = route
        .fixed_query
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut output_format: Option<OpenStackOutputFormat> = None;
    let mut region_name: Option<String> = None;
    let mut i = 0usize;
    while i < words.len() {
        let word = &words[i];
        if word == "--" {
            return Err("openstack commands never need \"--\": write the IDs, then each option as --name value".to_string());
        }
        if word == "-f" || *word == format!("--{FORMAT_OPTION}") {
            if !seen.insert(FORMAT_OPTION.to_string()) {
                return Err(format!(
                    "{word} is given more than once: give each option once"
                ));
            }
            let next = words.get(i + 1);
            let format = OpenStackOutputFormat::ALL
                .iter()
                .find(|(name, _)| next.map(String::as_str) == Some(*name))
                .map(|(_, format)| *format);
            let Some(format) = format else {
                return Err(format!(
                    "{word} must be one of table, json{}",
                    next.map_or_else(String::new, |next| format!(" (got \"{}\")", shorten(next)))
                ));
            };
            output_format = Some(format);
            i += 2;
            continue;
        }
        if let Some(name) = word.strip_prefix("--") {
            if word.contains('=') {
                return Err(format!(
                    "\"{}\" is written with an equals sign: write the value as its own word (--name value), so what is judged is what runs",
                    shorten(word)
                ));
            }
            if name == REGION_OPTION {
                if !seen.insert(name.to_string()) {
                    return Err(format!(
                        "--{name} is given more than once: give each option once"
                    ));
                }
                let next = words.get(i + 1);
                match next.filter(|next| REGION_RULE.accepts(next)) {
                    Some(next) => region_name = Some(next.clone()),
                    None => {
                        return Err(format!(
                            "--{name} must be {}{}",
                            REGION_RULE.expected,
                            next.map_or_else(String::new, |next| format!(
                                " (got \"{}\")",
                                shorten(next)
                            ))
                        ))
                    }
                }
                i += 2;
                continue;
            }
            if name.starts_with("os-") || GLOBAL_OPTIONS.contains(&name) {
                return Err(format!("--{}: {GLOBAL_OPTION_REASON}", shorten(name)));
            }
            let mut option: Option<OpenStackOption> = route
                .options
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, option)| *option);
            if option.is_none() && route.paging.is_some() && name == LIMIT_OPTION {
                option = Some(OpenStackOption {
                    takes_value: true,
                    rule: Some(LIMIT_RULE),
                    param: None,
                    sends: &[],
                    sends_headers: &[],
                });
            }
            if option.is_none() && name == MARKER_OPTION {
                if let Some(marker) = route.paging.as_ref().and_then(|paging| paging.marker) {
                    option = Some(OpenStackOption {
                        takes_value: true,
                        rule: Some(marker),
                        param: None,
                        sends: &[],
                        sends_headers: &[],
                    });
                }
            }
            let Some(option) = option else {
                return Err(format!(
                    "--{} is not an option OneUptime AI may pass to {place}: {}",
                    shorten(name),
                    list_option_names(route)
                ));
            };
            if !seen.insert(name.to_string()) {
                return Err(format!(
                    "--{name} is given more than once: give each option once"
                ));
            }
            if !option.takes_value {
                for (key, value) in option.sends {
                    set_entry(&mut query, key, value);
                }
                for (key, value) in option.sends_headers {
                    set_entry(&mut headers, key, value);
                }
                i += 1;
                continue;
            }
            let expected = option.rule.map_or("a value", |rule| rule.expected);
            let value = match words.get(i + 1) {
                Some(value) if !value.starts_with('-') => value,
                value => {
                    return Err(format!(
                        "--{name} needs a value right after it{}: {expected}",
                        value.map_or_else(String::new, |value| format!(
                            " (got the option \"{}\")",
                            shorten(value)
                        ))
                    ))
                }
            };
            if !option.rule.is_some_and(|rule| rule.accepts(value)) {
                return Err(format!(
                    "--{name} on {place} must be {expected} (got \"{}\")",
                    shorten(value)
                ));
            }
            set_entry(&mut values, name, value);
            if let Some(param) = option.param {
                if query.iter().any(|(key, _)| key == param) {
                    return Err(format!(
                        "--{name} says the same thing as another option here: give one of them"
                    ));
                }
                query.push((param.to_string(), value.clone()));
            }
            for (key, sent) in option.sends {
                set_entry(&mut query, key, sent);
            }
            i += 2;
            continue;
        }
        if word.starts_with('-') {
            return Err(format!(
                "\"{}\" is not supported on {place}: options are written with two dashes (--name value), and -f is the one short option. The agent prints every column, so there is no -c. {}",
                shorten(word),
                list_option_names(route)
            ));
        }
        let Some(positional) = route.positionals.get(positionals.len()) else {
            return Err(if route.positionals.is_empty() {
                format!(
                    "{place} takes no IDs, but \"{}\" follows it: {}",
                    shorten(word),
                    list_option_names(route)
                )
            } else {
                format!(
                    "{place} takes {}, but \"{}\" follows: write options as --name value",
                    route
                        .positionals
                        .iter()
                        .map(|positional| positional.what)
                        .collect::<Vec<_>>()
                        .join(" and "),
                    shorten(word)
                )
            });
        };
        if !positional.rule.accepts(word) {
            return Err(format!(
                "\"{}\" on {place} must be {}: {}. The agent makes one call and looks nothing up, so a name will not do: a list prints the IDs",
                shorten(word),
                positional.what,
                positional.rule.expected
            ));
        }
        positionals.push(word.clone());
        i += 1;
    }
    if let Some(missing) = route.positionals.get(positionals.len()) {
        return Err(format!(
            "{place} needs {}: {}",
            missing.what, missing.rule.expected
        ));
    }
    // Bounds: what must page, and what must say whose it is.
    let limit_value = values
        .iter()
        .find(|(name, _)| name == LIMIT_OPTION)
        .map(|(_, value)| value.clone());
    if !route.scope_options.is_empty()
        && !route.scope_options.iter().any(|name| seen.contains(*name))
    {
        return Err(format!(
            "{place} must say whose it is, because listing every one in a cloud can saturate the service: give one of {}, and --{LIMIT_OPTION}",
            route
                .scope_options
                .iter()
                .map(|name| format!("--{name}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(paging) = route.paging.as_ref().filter(|_| limit_value.is_none()) {
        let crossing = paging
            .limit_required_with
            .iter()
            .find(|name| seen.contains(**name));
        if crossing.is_some() || paging.limit_always_required {
            return Err(format!(
                "{place}{} reads across a cloud, so it always pages: add --{LIMIT_OPTION} N, up to {OPENSTACK_MAX_LIST_LIMIT}{}",
                crossing.map_or_else(String::new, |name| format!(" --{name}")),
                if paging.marker.is_some() {
                    format!(", and continue with --{MARKER_OPTION} and the last ID it printed")
                } else {
                    String::new()
                }
            ));
        }
    }
    let mut limit: Option<u32> = None;
    if route.paging.is_some() {
        let chosen = limit_value
            .as_deref()
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(OPENSTACK_DEFAULT_LIST_LIMIT);
        limit = Some(chosen);
        set_entry(&mut query, LIMIT_OPTION, &chosen.to_string());
        if let Some((_, marker)) = values.iter().find(|(name, _)| name == MARKER_OPTION) {
            set_entry(&mut query, MARKER_OPTION, marker);
        }
    }
    let mut path = route.path.to_string();
    for (positional, value) in route.positionals.iter().zip(&positionals) {
        path = path.replacen(&format!("{{{}}}", positional.name), value, 1);
    }
    Ok(Allowance {
        tier: ResourceCommandTier::Read,
        reason: format!(
            "reads {} and changes nothing{}",
            route.reads,
            if route.redacted {
                "; what it holds of secrets (user data, metadata marked secret, credentials) is redacted before anyone sees the output"
            } else {
                ""
            }
        ),
        verb: route.command.to_string(),
        targets: Vec::new(),
        requires_human: false,
        request: OpenStackApiRequest {
            method: "GET",
            service: route.service,
            path,
            query,
            region_name,
            output_format,
            route: route.command.to_string(),
            list_key: route.list_key,
            limit,
            headers,
            body: None,
            paths: Vec::new(),
            microversion: None,
            change: None,
            dry_run_of: None,
        },
    })
}

/// `parseOpenStackCommand`: the API call an openstack command becomes (program included in
/// argv), or the policy's reason it may not run. The agent's executor calls this on the argv it
/// received after the policy has passed it, and sends exactly the request it returns.
pub fn parse_openstack_command(argv: &[String]) -> Result<OpenStackApiRequest, String> {
    analyze_openstack_argv(argv).map(|allowance| allowance.request)
}

// ---- Guides ---------------------------------------------------------------------------------

pub(super) const READ_COMMAND_GUIDE: &str = "- `openstack <command> [ID...] [--name value] [--flag]` is one read of the cloud's API with the agent's own credential. An ID must be an ID: a list prints them, and a name is never looked up. No `--name=value`, no `-c`; `-f table|json` picks the output, and `--os-region-name REGION` another region.
- Lists: a list across tenants (`--all-projects`, `--project ID`) must say `--limit N` (up to 200), and continues with `--marker ID`. Others stop at 100 rows unless you say otherwise, and say when there are more.
- Instances: `openstack server list --all-projects --limit N [--host HOST] [--status ERROR] [--name NAME] [--project ID] [--availability-zone ZONE] [--changes-since TIME]`, `server show ID`, `server event list ID [--changes-since TIME]`, `server event show ID REQUEST-ID`.
- Compute: `compute service list [--host HOST] [--service nova-compute]`, `hypervisor list`, `hypervisor show ID`, `aggregate list`, `availability zone list`, `flavor list [--all]`.
- Capacity: `resource provider list [--name HOST]`, `resource provider show ID`, `resource provider usage show ID`, `resource provider inventory list ID`.
- Network: `network agent list [--host HOST]`, `network agent show ID`, `network list`, `network show ID`, `subnet list [--network ID]`, `subnet show ID`, `router list`, `router show ID`, `floating ip list [--router ID]`, `floating ip show ID`, `ip availability list`, `port show ID`, and `port list --limit N` with one of `--server ID`, `--network ID`, `--router ID`, `--device-id ID`, `--host HOST`, `--project ID`.
- Storage: `volume service list [--host HOST] [--service cinder-volume]`, `volume backend pool list`, `volume list --all-projects --limit N [--status error]`, `volume show ID`, `volume snapshot list --all-projects --limit N`, `volume backup list --all-projects --limit N`, `image list [--status STATUS]`, `image show ID`.
- What a cloud may not run, where its catalog names it: `share list --all-projects --limit N [--status error]`, `share service list`, `share pool list` (Manila); `zone list --all-projects --limit N [--status ERROR]`, `recordset list ZONE-ID --all-projects` (Designate); `container list` (Swift, this credential's own project's alone); `database instance list` (Trove, every project's: only an admin may); `metric status` (Gnocchi's backlog and processors).
- The cloud's shape: `endpoint list [--interface public] [--region REGION]`, `service list`, `region list`, `project list [--name NAME]`, `project show ID`, `domain list`.
- Nova names a service by its short host (`compute-01`) and a hypervisor by its full one (`compute-01.example.internal`), and Placement agrees with the hypervisor. A stopped `nova-compute` leaves its instances reading ACTIVE: `host_status` UNKNOWN on them, and `state` down on the service, are what says so.
- Before a change: `openstack dry-run <change>` reads which instances and projects it would touch, and changes nothing.
- Never: Keystone's users, credentials, role assignments and tokens, consoles and console logs, Barbican's secrets, `--os-cloud` and every other login or endpoint option.";

pub(super) const WRITE_COMMAND_GUIDE: &str = "- A change has one spelling, in this order: anything else is refused. An ID is an ID, in lower case, which a list prints. It goes through the agent's own write credential, as one call to the cloud's API.
- Safe (runs unattended in Automatic mode): `openstack server start SERVER-ID`, `openstack server reboot --soft SERVER-ID`, `openstack compute service set --enable HOST nova-compute`, `openstack network agent set --enable AGENT-ID`.
- Riskier (needs approval unless allowlisted or approvals are bypassed): `openstack server reboot --hard SERVER-ID`, `openstack server migrate SERVER-ID [--host HOST]`, `openstack server migrate live SERVER-ID [--host HOST]`, `openstack compute service set --disable --disable-reason \"REASON\" HOST nova-compute`, `openstack network agent set --disable AGENT-ID`.
- Always asks a person, in every mode: `openstack server evacuate SERVER-ID... [--host HOST]`. Name every instance to evacuate, up to 50 in one command (`openstack server list --all-projects --host HOST --limit 200` prints them). Nova only takes it once that host's `nova-compute` reads down.
- A cold `server migrate` leaves the instance in VERIFY_RESIZE until a person confirms it, which OneUptime AI never does, so say that in the plan. When a list of hosts is kept off limits, name the destination with `--host`: a move that leaves it to the scheduler cannot be shown to stay inside it.
- The undo of a disable is the enable of the same thing, which is safe. A start, a reboot, a move and an evacuation have no undo: omit the rollbackCommand.
- Never: anything that deletes (`server delete`, `volume delete`, `project delete`, ...), anything in Keystone (users, roles, credentials), quotas, security groups, forcing a state (`server set --state`, `volume set --state`) or forcing a service down (`--down`), and every command not named here. Say so in the report instead, for a person.";

// ---- The tool policy ------------------------------------------------------------------------

/// The openstack tool policy (`OpenStackCommandPolicy`).
#[derive(Debug)]
pub struct OpenStackCommandPolicy;

pub static OPENSTACK_COMMAND_POLICY: OpenStackCommandPolicy = OpenStackCommandPolicy;

impl ResourceToolPolicy for OpenStackCommandPolicy {
    fn name(&self) -> &'static str {
        "openstack"
    }

    fn programs(&self) -> &'static [&'static str] {
        &[OPENSTACK_PROGRAM]
    }

    fn read_command_guide(&self) -> String {
        READ_COMMAND_GUIDE.to_string()
    }

    fn write_command_guide(&self) -> String {
        WRITE_COMMAND_GUIDE.to_string()
    }

    fn allowlist_stand_ins(&self) -> &'static [&'static str] {
        &[
            "358ee736-ba74-40ba-a354-7ead413c5df6",
            "4d955c70-df91-45ae-be57-044f4bcaefec",
            OPENSTACK_CHANGEABLE_COMPUTE_SERVICE,
        ]
    }

    fn is_protected_target(&self, target: &str, protected_target: &str) -> Option<bool> {
        Some(is_protected_openstack_target(target, protected_target))
    }

    fn protected_target_note(&self) -> Option<&'static str> {
        Some(PROTECTED_WINS_NOTE)
    }

    fn is_target_in_write_scope(&self, target: &str, write_targets: &[String]) -> bool {
        is_openstack_target_in_write_scope(target, write_targets)
    }

    fn describe_target_entry_problem(&self, entry: &str) -> Option<String> {
        describe_openstack_target_entry_problem(entry)
    }

    /// An entry for an evacuation, which always asks a person, would read as pre-approving it:
    /// refused when saved.
    fn refuses_always_asking_allowlist_entries(&self) -> bool {
        true
    }

    fn evaluate_argv(&self, argv: &[String]) -> ResourceCommandPolicyResult {
        match analyze_openstack_argv(argv) {
            Err(reason) => denied_result(argv, reason),
            Ok(allowance) => ResourceCommandPolicyResult {
                tier: allowance.tier,
                reason: allowance.reason,
                program: OPENSTACK_PROGRAM.to_string(),
                args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
                verb: allowance.verb,
                display_command: render_resource_display_command(argv),
                targets: allowance.targets,
                requires_human: allowance.requires_human,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MAX_COMMAND_LENGTH_CHARS, MAX_RESOURCE_COMMAND_TOKENS};

    fn s(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    #[test]
    fn openstack_policy_bounds_query_overwrite_and_protected_targets() {
        assert_eq!(
            OPENSTACK_COMMAND_POLICY.evaluate_argv(&[]).tier,
            ResourceCommandTier::Denied
        );
        let too_many: Vec<String> = std::iter::once("openstack".to_string())
            .chain((0..=MAX_RESOURCE_COMMAND_TOKENS).map(|_| "a".to_string()))
            .collect();
        assert_eq!(
            OPENSTACK_COMMAND_POLICY.evaluate_argv(&too_many).tier,
            ResourceCommandTier::Denied
        );
        let too_long = vec![
            "openstack".to_string(),
            "a".repeat(MAX_COMMAND_LENGTH_CHARS + 1),
        ];
        assert_eq!(
            OPENSTACK_COMMAND_POLICY.evaluate_argv(&too_long).tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            OPENSTACK_COMMAND_POLICY
                .evaluate_argv(&s(&["openstack", "server\nlist"]))
                .tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            OPENSTACK_COMMAND_POLICY
                .evaluate_argv(&s(&["nova", "list"]))
                .tier,
            ResourceCommandTier::Denied
        );

        let mut query = vec![("k".to_string(), "1".to_string())];
        set_entry(&mut query, "k", "2");
        assert_eq!(query, vec![("k".to_string(), "2".to_string())]);

        assert_eq!(
            OPENSTACK_COMMAND_POLICY
                .is_protected_target("host:compute-01.prod.local", "host:compute-01"),
            Some(true)
        );
        assert_eq!(
            OPENSTACK_COMMAND_POLICY.is_protected_target("host:compute-01", "host:other-*"),
            Some(false)
        );
        assert_eq!(
            OPENSTACK_COMMAND_POLICY.is_protected_target("server:abc", "host:compute-01"),
            Some(false)
        );
        assert_eq!(
            OPENSTACK_COMMAND_POLICY
                .evaluate_argv(&s(&[
                    "openstack",
                    "server",
                    "list",
                    "--all-projects",
                    "--project",
                    "0123456789abcdef0123456789abcdef",
                    "--limit",
                    "10"
                ]))
                .tier,
            ResourceCommandTier::Read
        );
    }
}
