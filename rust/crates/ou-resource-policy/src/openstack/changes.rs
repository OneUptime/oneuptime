use super::*;

// ---- Changes --------------------------------------------------------------------------------

/// The values a change's spelling held.
#[derive(Debug, Clone, Default)]
pub(super) struct ChangeValues {
    pub(super) servers: Vec<String>,
    pub(super) host: Option<String>,
    pub(super) agent: Option<String>,
    pub(super) reason: Option<String>,
    pub(super) destination: Option<String>,
}

/// The call a change is.
pub(super) struct ChangeCall {
    pub(super) service: OpenStackApiService,
    pub(super) method: &'static str,
    pub(super) paths: Vec<String>,
    pub(super) body: Value,
    pub(super) microversion: Option<&'static str>,
    /// What it does, in the policy's reason.
    pub(super) does: String,
}

/// One change OneUptime AI may make on a cloud, with the call it is (`OpenStackChangeRoute`).
#[derive(Debug)]
pub struct OpenStackChangeRoute {
    /// Its one spelling after "openstack": exact words, with {server}, {servers}, {host},
    /// {agent} and {reason} where a value goes.
    pub spelling: &'static str,
    /// Its words as a label: "server reboot --hard". The change's route.
    pub route: &'static str,
    pub tier: ResourceCommandTier,
    /// Whether [--host HOST] may follow, naming where it lands.
    pub takes_destination: bool,
    /// Whether every use always asks a person.
    pub always_asks: bool,
    build: fn(&ChangeValues) -> ChangeCall,
}

pub(super) fn server_action_path(id: &str) -> String {
    format!("/servers/{id}/action")
}

pub(super) fn first_server(values: &ChangeValues) -> &str {
    values.servers.first().map_or("", String::as_str)
}

pub(super) fn server_action(values: &ChangeValues, body: Value, does: &str) -> ChangeCall {
    ChangeCall {
        service: OpenStackApiService::Compute,
        method: "POST",
        paths: vec![server_action_path(first_server(values))],
        body,
        microversion: None,
        does: does.to_string(),
    }
}

/// Every change OneUptime AI may make on a cloud, with the call each one is
/// (`OPENSTACK_CHANGE_ROUTES`). There is no other: a command that is not one of these is Denied,
/// whoever approves it.
pub static OPENSTACK_CHANGE_ROUTES: &[OpenStackChangeRoute] = &[
    OpenStackChangeRoute {
        spelling: "server start {server}",
        route: "server start",
        tier: ResourceCommandTier::SafeWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| {
            server_action(
                values,
                json!({ "os-start": null }),
                "starts one stopped instance",
            )
        },
    },
    OpenStackChangeRoute {
        spelling: "server reboot --soft {server}",
        route: "server reboot --soft",
        tier: ResourceCommandTier::SafeWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| {
            server_action(
                values,
                json!({ "reboot": { "type": "SOFT" } }),
                "asks one instance's guest to restart",
            )
        },
    },
    OpenStackChangeRoute {
        spelling: "server reboot --hard {server}",
        route: "server reboot --hard",
        tier: ResourceCommandTier::RiskyWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| {
            server_action(
                values,
                json!({ "reboot": { "type": "HARD" } }),
                "power-cycles one instance, whatever its guest is doing",
            )
        },
    },
    OpenStackChangeRoute {
        spelling: "server migrate {server}",
        route: "server migrate",
        tier: ResourceCommandTier::RiskyWrite,
        takes_destination: true,
        always_asks: false,
        build: |values| {
            server_action(
                values,
                json!({ "migrate": values.destination.as_ref().map(|host| json!({ "host": host })) }),
                "stops one instance and moves it to another host, where it waits in VERIFY_RESIZE for a person to confirm",
            )
        },
    },
    OpenStackChangeRoute {
        spelling: "server migrate live {server}",
        route: "server migrate live",
        tier: ResourceCommandTier::RiskyWrite,
        takes_destination: true,
        always_asks: false,
        build: |values| {
            server_action(
                values,
                json!({ "os-migrateLive": { "host": values.destination, "block_migration": "auto" } }),
                "moves one running instance to another host",
            )
        },
    },
    OpenStackChangeRoute {
        spelling: "server evacuate {servers}",
        route: "server evacuate",
        tier: ResourceCommandTier::RiskyWrite,
        takes_destination: true,
        always_asks: true,
        build: |values| {
            ChangeCall {
            service: OpenStackApiService::Compute,
            method: "POST",
            paths: values
                .servers
                .iter()
                .map(|id| server_action_path(id))
                .collect(),
            body: json!({
                "evacuate": values.destination.as_ref().map_or_else(|| json!({}), |host| json!({ "host": host }))
            }),
            microversion: None,
            does: format!(
                "rebuilds {} {} of a dead host on another, which loses what was on their local disks",
                values.servers.len(),
                if values.servers.len() == 1 {
                    "instance"
                } else {
                    "instances"
                }
            ),
        }
        },
    },
    OpenStackChangeRoute {
        spelling: "compute service set --enable {host} nova-compute",
        route: "compute service set --enable",
        tier: ResourceCommandTier::SafeWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| ChangeCall {
            service: OpenStackApiService::Compute,
            method: "PUT",
            paths: vec!["/os-services/enable".to_string()],
            body: json!({ "host": values.host, "binary": OPENSTACK_CHANGEABLE_COMPUTE_SERVICE }),
            microversion: Some(OPENSTACK_SERVICE_ACTION_MICROVERSION),
            does: "lets the scheduler place instances on one host again, and moves nothing"
                .to_string(),
        },
    },
    OpenStackChangeRoute {
        spelling: "compute service set --disable --disable-reason {reason} {host} nova-compute",
        route: "compute service set --disable",
        tier: ResourceCommandTier::RiskyWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| {
            ChangeCall {
            service: OpenStackApiService::Compute,
            method: "PUT",
            paths: vec!["/os-services/disable-log-reason".to_string()],
            body: json!({
                "host": values.host,
                "binary": OPENSTACK_CHANGEABLE_COMPUTE_SERVICE,
                "disabled_reason": values.reason,
            }),
            microversion: Some(OPENSTACK_SERVICE_ACTION_MICROVERSION),
            does: "stops the scheduler placing new instances on one host, and leaves those on it running"
                .to_string(),
        }
        },
    },
    OpenStackChangeRoute {
        spelling: "network agent set --enable {agent}",
        route: "network agent set --enable",
        tier: ResourceCommandTier::SafeWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| ChangeCall {
            service: OpenStackApiService::Network,
            method: "PUT",
            paths: vec![format!(
                "/agents/{}",
                values.agent.as_deref().unwrap_or_default()
            )],
            body: json!({ "agent": { "admin_state_up": true } }),
            microversion: None,
            does: "turns one Neutron agent back on".to_string(),
        },
    },
    OpenStackChangeRoute {
        spelling: "network agent set --disable {agent}",
        route: "network agent set --disable",
        tier: ResourceCommandTier::RiskyWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| ChangeCall {
            service: OpenStackApiService::Network,
            method: "PUT",
            paths: vec![format!(
                "/agents/{}",
                values.agent.as_deref().unwrap_or_default()
            )],
            body: json!({ "agent": { "admin_state_up": false } }),
            microversion: None,
            does: "turns one Neutron agent off, so what it serves is not scheduled to it"
                .to_string(),
        },
    },
];

/// The words that open a change: a command that starts with one is judged as one.
pub(super) const CHANGE_HEADS: &[&[&str]] = &[
    &["server", "start"],
    &["server", "reboot"],
    &["server", "migrate"],
    &["server", "evacuate"],
    &["compute", "service", "set"],
    &["network", "agent", "set"],
];

pub(super) fn change_routes_of(head: &[&str]) -> Vec<&'static OpenStackChangeRoute> {
    let opening = format!("{} ", head.join(" "));
    OPENSTACK_CHANGE_ROUTES
        .iter()
        .filter(|route| route.spelling.starts_with(&opening))
        .collect()
}

/// `spellChange`: a route's spelling as a person writes it, upper case where a value goes.
pub(super) fn spell_change(route: &OpenStackChangeRoute) -> String {
    let spelled = route
        .spelling
        .replace("{servers}", "SERVER-ID...")
        .replace("{server}", "SERVER-ID")
        .replace("{host}", "HOST")
        .replace("{agent}", "AGENT-ID")
        .replace("{reason}", "\"REASON\"");
    format!(
        "openstack {spelled}{}",
        if route.takes_destination {
            " [--host HOST]"
        } else {
            ""
        }
    )
}

/// Every change OneUptime AI may make, spelled, for refusals (`OPENSTACK_CHANGES_SUMMARY`).
pub static OPENSTACK_CHANGES_SUMMARY: LazyLock<String> = LazyLock::new(|| {
    OPENSTACK_CHANGE_ROUTES
        .iter()
        .map(spell_change)
        .collect::<Vec<_>>()
        .join("; ")
});

/// How far into the words a spelling was read before it stopped, and what was wrong with the
/// word it stopped at, when it was a value.
#[derive(Debug, Clone)]
pub(super) struct SpellingFailure {
    pub(super) read_to: i64,
    pub(super) reason: Option<String>,
}

/// `shorten`: a word shown inside a refusal, cut so a huge argument cannot flood it.
pub(super) fn shorten(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() > 80 {
        format!("{}...", String::from_utf16_lossy(&units[..77]))
    } else {
        text.to_string()
    }
}

pub(super) fn refuse_value(
    at: usize,
    what: &str,
    rule: &ValueRule,
    word: Option<&String>,
) -> SpellingFailure {
    SpellingFailure {
        read_to: at as i64,
        reason: Some(format!(
            "{what} must be {}{}",
            rule.expected,
            word.map_or_else(String::new, |word| format!(" (got \"{}\")", shorten(word)))
        )),
    }
}

/// `readChangeSpelling`: whether these words (after "openstack") are this route's one spelling.
/// Every word is compared exactly and in order, and only [--host HOST] and then
/// [--os-region-name REGION] may follow the spelling.
pub(super) fn read_change_spelling(
    route: &OpenStackChangeRoute,
    words: &[String],
) -> Result<(ChangeValues, Option<String>), SpellingFailure> {
    let mut values = ChangeValues::default();
    let mut at = 0usize;
    for piece in route.spelling.split(' ') {
        let word = words.get(at);
        match piece {
            "{servers}" => {
                while let Some(id) = words.get(at).filter(|word| !word.starts_with('-')) {
                    if !CHANGE_ID_RULE.accepts(id) {
                        return Err(refuse_value(at, "each instance", &CHANGE_ID_RULE, Some(id)));
                    }
                    if values.servers.contains(id) {
                        return Err(SpellingFailure {
                            read_to: at as i64,
                            reason: Some(format!(
                                "\"{id}\" is named twice: name each instance once"
                            )),
                        });
                    }
                    if values.servers.len() >= OPENSTACK_MAX_INSTANCES_PER_EVACUATION {
                        return Err(SpellingFailure {
                            read_to: at as i64,
                            reason: Some(format!(
                                "one evacuation names at most {OPENSTACK_MAX_INSTANCES_PER_EVACUATION} instances: propose the rest as another command of the plan"
                            )),
                        });
                    }
                    values.servers.push(id.clone());
                    at += 1;
                }
                if values.servers.is_empty() {
                    return Err(refuse_value(
                        at,
                        "each instance",
                        &CHANGE_ID_RULE,
                        words.get(at),
                    ));
                }
            }
            "{server}" => match word.filter(|word| CHANGE_ID_RULE.accepts(word)) {
                Some(word) => {
                    values.servers.push(word.clone());
                    at += 1;
                }
                None => return Err(refuse_value(at, "the instance", &CHANGE_ID_RULE, word)),
            },
            "{agent}" => match word.filter(|word| CHANGE_ID_RULE.accepts(word)) {
                Some(word) => {
                    values.agent = Some(word.clone());
                    at += 1;
                }
                None => return Err(refuse_value(at, "the agent", &CHANGE_ID_RULE, word)),
            },
            "{host}" => match word.filter(|word| HOST_RULE.accepts(word)) {
                Some(word) => {
                    values.host = Some(word.clone());
                    at += 1;
                }
                None => return Err(refuse_value(at, "the host", &HOST_RULE, word)),
            },
            "{reason}" => match word.filter(|word| DISABLE_REASON_RULE.accepts(word)) {
                Some(word) => {
                    values.reason = Some(word.clone());
                    at += 1;
                }
                None => return Err(refuse_value(at, "the reason", &DISABLE_REASON_RULE, word)),
            },
            literal => {
                if word.map(String::as_str) != Some(literal) {
                    return Err(SpellingFailure {
                        read_to: at as i64,
                        reason: None,
                    });
                }
                at += 1;
            }
        }
    }
    let mut region_name: Option<String> = None;
    if route.takes_destination && words.get(at).map(String::as_str) == Some("--host") {
        at += 1;
        let destination = words.get(at);
        match destination.filter(|destination| HOST_RULE.accepts(destination)) {
            Some(destination) => values.destination = Some(destination.clone()),
            None => return Err(refuse_value(at, "--host", &HOST_RULE, destination)),
        }
        at += 1;
    }
    if words.get(at).map(String::as_str) == Some("--os-region-name") {
        at += 1;
        let region = words.get(at);
        match region.filter(|region| REGION_RULE.accepts(region)) {
            Some(region) => region_name = Some(region.clone()),
            None => {
                return Err(refuse_value(
                    at,
                    &format!("--{REGION_OPTION}"),
                    &REGION_RULE,
                    region,
                ))
            }
        }
        at += 1;
    }
    if at < words.len() {
        return Err(SpellingFailure {
            read_to: at as i64,
            reason: None,
        });
    }
    Ok((values, region_name))
}

/// `getChangeTargets`: what a change names, as the targets the agent's write scope is compared
/// with.
pub(super) fn change_targets(values: &ChangeValues, is_move: bool) -> Vec<String> {
    let mut targets: Vec<String> = values
        .servers
        .iter()
        .map(|id| format!("{INSTANCE_TARGET_PREFIX}{id}"))
        .collect();
    if let Some(host) = values.host.as_ref() {
        targets.push(format!("{HOST_TARGET_PREFIX}{host}"));
    }
    if let Some(agent) = values.agent.as_ref() {
        targets.push(format!("{AGENT_TARGET_PREFIX}{agent}"));
    }
    if is_move {
        targets.push(values.destination.as_ref().map_or_else(
            || SCHEDULER_CHOOSES_DESTINATION.to_string(),
            |host| format!("{DESTINATION_TARGET_PREFIX}{host}"),
        ));
    }
    targets
}

/// What a command may do (`OpenStackAllowance`).
#[derive(Debug, Clone)]
pub(super) struct Allowance {
    pub(super) tier: ResourceCommandTier,
    pub(super) reason: String,
    pub(super) verb: String,
    pub(super) targets: Vec<String>,
    pub(super) request: OpenStackApiRequest,
    pub(super) requires_human: bool,
}

/// The judgement of one argv: what it may do, or why it may not (`OpenStackAnalysis`).
pub(super) type Analysis = Result<Allowance, String>;

/// `analyzeChange`: a command that opens with a change's words - exactly one of its spellings,
/// or refused with them written out. `None` when it opens with no change's words.
pub(super) fn analyze_change(words: &[String]) -> Option<Analysis> {
    let head = CHANGE_HEADS.iter().find(|candidate| {
        candidate
            .iter()
            .enumerate()
            .all(|(index, word)| words.get(index).map(String::as_str) == Some(*word))
    })?;
    if words.iter().any(|word| word == "--down" || word == "--up") {
        return Some(Err(format!(
            "\"openstack {}\": {FORCED_DOWN_REASON}",
            shorten(&words.join(" "))
        )));
    }
    let routes = change_routes_of(head);
    let mut furthest = SpellingFailure {
        read_to: -1,
        reason: None,
    };
    for route in &routes {
        match read_change_spelling(route, words) {
            Err(failure) => {
                if failure.read_to > furthest.read_to
                    || (failure.read_to == furthest.read_to
                        && furthest.reason.is_none()
                        && failure.reason.is_some())
                {
                    furthest = failure;
                }
            }
            Ok((values, region_name)) => {
                let call = (route.build)(&values);
                let is_move = route.takes_destination;
                let requires_human = route.always_asks
                    && values.servers.len() > OPENSTACK_EVACUATION_UNATTENDED_MAX_INSTANCES;
                let change = OpenStackChange {
                    route: route.route.to_string(),
                    tier: route.tier,
                    instance_ids: values.servers.clone(),
                    service_host: values.host.clone(),
                    agent_id: values.agent.clone(),
                    is_move,
                    destination_host: values.destination.clone(),
                    requires_human,
                };
                return Some(Ok(Allowance {
                    tier: route.tier,
                    reason: format!(
                        "{}{}",
                        call.does,
                        if requires_human {
                            ", which always asks a person, in every mode"
                        } else {
                            ""
                        }
                    ),
                    verb: route.route.to_string(),
                    targets: change_targets(&values, is_move),
                    requires_human,
                    request: OpenStackApiRequest {
                        method: call.method,
                        service: call.service,
                        path: call.paths.first().cloned().unwrap_or_default(),
                        query: Vec::new(),
                        region_name,
                        output_format: None,
                        route: route.route.to_string(),
                        list_key: None,
                        limit: None,
                        headers: Vec::new(),
                        body: Some(call.body),
                        paths: call.paths,
                        microversion: call.microversion,
                        change: Some(change),
                        dry_run_of: None,
                    },
                }));
            }
        }
    }
    Some(Err(format!(
        "\"openstack {}\" is not a change OneUptime AI may make{}. A change has one spelling, in this order, so what a person approves is what runs: {}",
        shorten(&words.join(" ")),
        furthest
            .reason
            .map_or_else(String::new, |reason| format!(": {reason}")),
        routes
            .iter()
            .map(|route| spell_change(route))
            .collect::<Vec<_>>()
            .join("; ")
    )))
}

/// `analyzeDryRun`: `openstack dry-run <change>`, a read of what the change would touch.
pub(super) fn analyze_dry_run(words: &[String]) -> Analysis {
    let Some(inner) = analyze_change(words) else {
        return Err(format!(
            "{OPENSTACK_DRY_RUN_WORD} reads what one change would touch, and \"{}\" is not one. The changes: {}",
            shorten(&words.join(" ")),
            *OPENSTACK_CHANGES_SUMMARY
        ));
    };
    let inner = inner?;
    Ok(Allowance {
        tier: ResourceCommandTier::Read,
        reason: format!("reads what {} would touch, and changes nothing", inner.verb),
        verb: OPENSTACK_DRY_RUN_ROUTE.to_string(),
        targets: Vec::new(),
        requires_human: false,
        request: OpenStackApiRequest {
            method: "GET",
            service: inner.request.service,
            path: "/".to_string(),
            query: Vec::new(),
            region_name: inner.request.region_name.clone(),
            output_format: None,
            route: OPENSTACK_DRY_RUN_ROUTE.to_string(),
            list_key: None,
            limit: None,
            headers: Vec::new(),
            body: None,
            paths: Vec::new(),
            microversion: None,
            change: None,
            dry_run_of: Some(Box::new(inner.request)),
        },
    })
}

/// `getOpenStackDryRunCommand`: the dry run of a change (`openstack dry-run <change>`), or `None`
/// when the command is not a change the policy allows.
pub fn get_openstack_dry_run_command(command: &str) -> Option<String> {
    let argv = tokenize_resource_command(command).ok()?;
    if argv.first().map(String::as_str) != Some(OPENSTACK_PROGRAM) {
        return None;
    }
    analyze_change(argv.get(1..).unwrap_or_default())?.ok()?;
    let mut dry: Vec<String> = vec![
        OPENSTACK_PROGRAM.to_string(),
        OPENSTACK_DRY_RUN_WORD.to_string(),
    ];
    dry.extend(argv.into_iter().skip(1));
    Some(render_resource_display_command(&dry))
}

/// `readOpenStackChange`: what a change names, read from the words alone, or `None` when the
/// command is not a change the policy allows.
pub fn read_openstack_change(argv: &[String]) -> Option<OpenStackChange> {
    analyze_openstack_argv(argv).ok()?.request.change
}
