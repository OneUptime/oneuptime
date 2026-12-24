//! What a command does with a cloud: a read, a change and what it touches, and the dry run that
//! says so without making it.

use super::connection::{
    resolve_openstack_read_connection, resolve_openstack_write_connection, OpenStackConnection,
};
use super::session::{
    CloudSession, NoAnswer, OpenStackRuntime, OpenStackServiceCall, ServiceResponse, TimeLimit,
    MAX_OPENSTACK_RESPONSE_BYTES,
};
use super::*;
use crate::ai_agent::ingest::as_sentence;
use ou_resource_policy::openstack::OpenStackChangeReach;
use tokio::time::Instant;

/// How much of a service's own words about a refusal is said.
const MAX_API_MESSAGE_CHARS: usize = 500;

/// The text `key` of `row`, where it has one.
pub(super) fn text_of(row: &Value, key: &str) -> Option<String> {
    let text = row.get(key).and_then(Value::as_str)?;
    (!text.is_empty()).then(|| text.to_string())
}

pub(super) fn to_reach_instance(row: &Value) -> OpenStackReachInstance {
    OpenStackReachInstance {
        id: text_of(row, "id").unwrap_or_default(),
        name: text_of(row, "name"),
        project_id: text_of(row, "tenant_id").or_else(|| text_of(row, "project_id")),
        project_name: None,
        host: text_of(row, "OS-EXT-SRV-ATTR:host").or_else(|| text_of(row, "host")),
        status: text_of(row, "status"),
    }
}

/// What a change names, as the agent just read it.
#[derive(Default)]
struct ChangeFacts {
    instances: Vec<OpenStackReachInstance>,
    live_targets: Vec<OpenStackLiveTarget>,
    hosts: Vec<OpenStackReachHost>,
    /// What their host holds: everything, or only what the change does not name.
    on_host: Vec<OpenStackReachInstance>,
    agent: Option<OpenStackReachAgent>,
    /// What could not be read, and whether that leaves instances out.
    problems: Vec<String>,
    is_incomplete: bool,
}

impl ChangeFacts {
    /// Keeps why a read failed that says which instances a change touches.
    fn miss(&mut self, problem: String) {
        self.problems.push(problem);
        self.is_incomplete = true;
    }
}

/// The reads a change and its dry run make, with the read credential, in the time they have.
struct ChangeReader<'a> {
    cloud: &'a CloudSession<'a>,
    time: TimeLimit,
}

impl ChangeReader<'_> {
    /// What `service` answers `GET path`, or why that is not known.
    async fn get(
        &self,
        service: OpenStackApiService,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Value, String> {
        let query: BTreeMap<String, String> = query
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect();
        let no_headers = BTreeMap::new();
        let call = OpenStackServiceCall {
            service,
            method: "GET",
            path,
            query: &query,
            extra_headers: &no_headers,
            microversion: None,
            body: None,
        };
        let answer = self
            .cloud
            .call(&call, self.time)
            .await
            .map_err(|no_answer| no_answer.message)?;
        if !(200..300).contains(&answer.status) {
            return Err(describe_refusal(service, "GET", path, &answer));
        }
        let name = service.display_name();
        let problem = if answer.is_cut {
            "longer than the agent reads"
        } else {
            "not JSON"
        };
        answer
            .json
            .ok_or_else(|| format!("{name}'s answer to GET {path} is {problem}."))
    }

    /// The instance `id`. Nova shows one to anybody but an administrator only in their own
    /// project, in its own code after its policy has passed, so any other read credential asks
    /// the list of all projects. That ignores a filter such a credential may not use: the row is
    /// looked for in what it answers.
    async fn instance(&self, id: &str) -> Result<Value, String> {
        let shown = self
            .get(OpenStackApiService::Compute, &format!("/servers/{id}"), &[])
            .await;
        let problem = match shown {
            Ok(mut body) => match body.get_mut("server").map(Value::take) {
                Some(row) if row.is_object() => return Ok(row),
                _ => format!("Nova's answer about {id} holds no instance."),
            },
            Err(problem) => problem,
        };
        let listed = self.instances(&[("uuid", id)]).await.ok().and_then(|rows| {
            rows.into_iter()
                .find(|row| text_of(row, "id").as_deref() == Some(id))
        });
        listed.ok_or(problem)
    }

    /// The instances of all projects that `filter` lets through, as many as one read answers.
    async fn instances(&self, filter: &[(&str, &str)]) -> Result<Vec<Value>, String> {
        let limit = OPENSTACK_MAX_LIST_LIMIT.to_string();
        let mut query = vec![("all_tenants", "1"), ("limit", limit.as_str())];
        query.extend(filter);
        let mut body = self
            .get(OpenStackApiService::Compute, "/servers/detail", &query)
            .await?;
        match body.get_mut("servers").map(Value::take) {
            Some(Value::Array(rows)) => Ok(rows),
            _ => Err("Nova's list of instances holds none.".to_string()),
        }
    }

    /// Every instance on `host`, but those of `named`, put with `facts`.
    async fn put_instances_on(&self, host: &str, named: &[String], facts: &mut ChangeFacts) {
        let rows = match self.instances(&[("host", host)]).await {
            Ok(rows) => rows,
            Err(problem) => return facts.miss(problem),
        };
        facts.is_incomplete |= rows.len() >= OPENSTACK_MAX_LIST_LIMIT;
        // Nova ignores a filter the credential may not use and answers the whole cloud, so only
        // what says it is on this host counts as on it.
        let on_host = rows.iter().map(to_reach_instance).filter(|instance| {
            instance.host.as_deref() == Some(host) && !named.contains(&instance.id)
        });
        facts.on_host.extend(on_host);
    }

    /// What nova-compute on `host` says of itself, put with `facts`.
    async fn put_host(&self, host: &str, facts: &mut ChangeFacts) {
        let query = [
            ("host", host),
            ("binary", OPENSTACK_CHANGEABLE_COMPUTE_SERVICE),
        ];
        let read = self
            .get(OpenStackApiService::Compute, "/os-services", &query)
            .await;
        let row = match read {
            Ok(body) => body.pointer("/services/0").cloned().unwrap_or_else(|| {
                facts
                    .problems
                    .push(format!("Nova has no nova-compute on a host called {host}."));
                Value::Null
            }),
            Err(problem) => {
                facts.problems.push(problem);
                Value::Null
            }
        };
        facts.hosts.push(OpenStackReachHost {
            name: host.to_string(),
            state: text_of(&row, "state"),
            status: text_of(&row, "status"),
            forced_down: row.get("forced_down").and_then(Value::as_bool),
            disabled_reason: text_of(&row, "disabled_reason"),
        });
    }

    /// What `change` names, read just now: everything a list of targets could be compared with,
    /// and for a dry run also what a person who approves it should see. It says what it could
    /// not read (`readChangeFacts`).
    async fn facts(&self, change: &OpenStackChange, for_dry_run: bool) -> ChangeFacts {
        let mut facts = ChangeFacts::default();
        for id in &change.servers {
            let row = self.instance(id).await.unwrap_or_else(|problem| {
                facts.miss(problem);
                Value::Null
            });
            let instance = OpenStackReachInstance {
                id: id.clone(),
                ..to_reach_instance(&row)
            };
            // An operator may name a host as Nova does, or as its hypervisor calls itself.
            let hypervisor = text_of(&row, "OS-EXT-SRV-ATTR:hypervisor_hostname");
            facts.live_targets.push(OpenStackLiveTarget {
                target: format!("{INSTANCE_TARGET_PREFIX}{id}"),
                project_id: instance.project_id.clone(),
                hosts: instance.host.iter().cloned().chain(hypervisor).collect(),
            });
            facts.instances.push(instance);
        }
        if let Some(host) = &change.host {
            facts.live_targets.push(OpenStackLiveTarget {
                target: format!("{HOST_TARGET_PREFIX}{host}"),
                project_id: None,
                hosts: vec![host.clone()],
            });
            if for_dry_run {
                self.put_host(host, &mut facts).await;
                self.put_instances_on(host, &[], &mut facts).await;
            }
        }
        if let Some(agent) = &change.agent {
            self.put_agent(agent, for_dry_run, &mut facts).await;
        }
        if for_dry_run && change.route == "server evacuate" {
            let hosts: BTreeSet<String> = facts
                .instances
                .iter()
                .filter_map(|instance| instance.host.clone())
                .collect();
            for host in &hosts {
                self.put_host(host, &mut facts).await;
                self.put_instances_on(host, &change.servers, &mut facts)
                    .await;
            }
        }
        facts
    }

    /// The network agent `id`, and what its host holds, put with `facts`.
    async fn put_agent(&self, id: &str, for_dry_run: bool, facts: &mut ChangeFacts) {
        let read = self
            .get(OpenStackApiService::Network, &format!("/agents/{id}"), &[])
            .await;
        let (row, problem) = match read {
            Ok(body) => (
                body.get("agent").cloned().unwrap_or_default(),
                format!("Neutron's answer about {id} names no host."),
            ),
            Err(problem) => (Value::Null, problem),
        };
        let host = text_of(&row, "host");
        facts.live_targets.push(OpenStackLiveTarget {
            target: format!("{AGENT_TARGET_PREFIX}{id}"),
            project_id: None,
            hosts: host.iter().cloned().collect(),
        });
        facts.agent = Some(OpenStackReachAgent {
            id: id.to_string(),
            binary: text_of(&row, "binary"),
            host: host.clone(),
        });
        match host {
            None => facts.miss(problem),
            Some(host) if for_dry_run => self.put_instances_on(&host, &[], facts).await,
            Some(_) => {}
        }
    }

    /// Keystone's names for the projects of `facts`, as far as it will say.
    async fn project_names(&self, facts: &ChangeFacts) -> HashMap<String, String> {
        let ids: BTreeSet<&str> = facts
            .instances
            .iter()
            .chain(&facts.on_host)
            .filter_map(|instance| instance.project_id.as_deref())
            .collect();
        let mut names = HashMap::new();
        for id in ids.into_iter().take(OPENSTACK_REACH_MAX_LISTED_PROJECTS) {
            if self.time.left().is_zero() {
                break;
            }
            let path = format!("/projects/{id}");
            let read = self.get(OpenStackApiService::Identity, &path, &[]).await;
            let name = read
                .ok()
                .and_then(|body| text_of(body.get("project")?, "name"));
            if let Some(name) = name {
                names.insert(id.to_string(), name);
            }
        }
        names
    }
}

/// Runs one guarded `openstack` command as calls to the cloud's own APIs.
pub async fn execute_openstack_guarded_command(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
) -> ResourceCommandExecutionResult {
    execute_with(config, env, guarded, &OpenStackRuntime::real(config)).await
}

/// A command that every check allowed, and what it is run with.
struct Prepared {
    request: OpenStackApiRequest,
    read: OpenStackConnection,
    /// What makes the change, where it is one.
    write: Option<OpenStackConnection>,
}

/// Why the executor refuses a command that every check of the guard allowed, by its own
/// settings: nothing is sent.
pub(crate) fn prepare_refusal(env: &EnvSource, guarded: &GuardedCommand) -> Option<String> {
    prepare(env, guarded).err()
}

/// What a command becomes, or why it is refused (`prepare`).
fn prepare(env: &EnvSource, guarded: &GuardedCommand) -> Result<Prepared, String> {
    let refused = refusal_prefix(Some(AiResourceType::OpenStackCloud));
    let shown = &guarded.display_command;
    // The analysis that gave the command its tier: its words are not read a second way.
    let request = match parse_openstack_argv(&guarded.argv) {
        OpenStackParseOutcome::Allowed(request) => *request,
        OpenStackParseOutcome::Denied(reason) => {
            return Err(format!(
                "{refused}: its openstack translation refuses \"{shown}\": {reason}."
            ));
        }
    };
    let (is_read, tier) = (
        guarded.tier == ResourceCommandTier::Read,
        guarded.tier.as_str(),
    );
    if is_read != (request.method == "GET") {
        let method = &request.method;
        return Err(format!("{refused}: its policy reads \"{shown}\" as {tier} and as a {method}, which never go together, so it does not run."));
    }
    let change = match &request.dry_run_of {
        Some(of) => &of.change,
        None => &request.change,
    };
    if change.is_none() && (!is_read || request.dry_run_of.is_some()) {
        return Err(format!("{refused}: \"{shown}\" is {tier}, and is none of the changes this agent makes, so it does not run."));
    }
    let with_prefix = |problem: String| format!("{refused}: {problem}");
    let mut read = resolve_openstack_read_connection(env).map_err(with_prefix)?;
    // What the command says of a region comes before what the agent was set up with: a host can
    // have the same name in two.
    if request.region_name.is_some() {
        read.region_name.clone_from(&request.region_name);
    }
    let write = if is_read {
        None
    } else {
        Some(resolve_openstack_write_connection(env, &read).map_err(with_prefix)?)
    };
    Ok(Prepared {
        request,
        read,
        write,
    })
}

pub(super) async fn execute_with(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
    runtime: &OpenStackRuntime,
) -> ResourceCommandExecutionResult {
    let started = Instant::now();
    let Prepared {
        request,
        read,
        write,
    } = match prepare(env, guarded) {
        Ok(prepared) => prepared,
        Err(refusal) => return never_ran(refusal),
    };
    let time = TimeLimit::since(
        started,
        Duration::from_millis(guarded.timeout_in_ms.max(1_000)),
    );
    let read_cloud = match CloudSession::new(runtime, &read) {
        Ok(cloud) => cloud,
        Err(problem) => return never_ran(problem),
    };
    let run = |change| ChangeRun {
        env,
        config,
        guarded,
        change,
        read: &read,
        read_cloud: &read_cloud,
        started,
        time,
    };
    // `openstack dry-run <change>`
    let dry_run_of = request.dry_run_of.as_deref();
    if let Some(change) = dry_run_of.and_then(|inner| inner.change.as_ref()) {
        return execute_openstack_dry_run(run(change)).await;
    }
    if let (Some(change), Some(write)) = (&request.change, &write) {
        return execute_openstack_write_change(run(change), &request, write, runtime).await;
    }
    execute_openstack_read_route(&read_cloud, &request, time).await
}

/// A change to make, or to say what it would touch.
struct ChangeRun<'a> {
    env: &'a EnvSource,
    config: &'a ResourceAiConfig,
    guarded: &'a GuardedCommand,
    change: &'a OpenStackChange,
    read: &'a OpenStackConnection,
    read_cloud: &'a CloudSession<'a>,
    started: Instant,
    time: TimeLimit,
}

impl ChangeRun<'_> {
    /// Reads what the change touches, for at most `time` since the command started.
    fn reader(&self, time: Duration) -> ChangeReader<'_> {
        ChangeReader {
            cloud: self.read_cloud,
            time: TimeLimit::since(self.started, time),
        }
    }

    /// What the change touches, on the facts just read (`buildReach`).
    fn reach(
        &self,
        facts: &ChangeFacts,
        project_names: &HashMap<String, String>,
        would_be_refused: Option<String>,
    ) -> OpenStackChangeReach {
        let (kind, instances, left_behind) = if self.change.servers.is_empty() {
            (OpenStackReachKind::OnHost, &facts.on_host, [].as_slice())
        } else {
            (
                OpenStackReachKind::Changes,
                &facts.instances,
                facts.on_host.as_slice(),
            )
        };
        build_openstack_change_reach(OpenStackChangeReachInput {
            route: &self.change.route,
            kind,
            instances,
            project_names,
            hosts: &facts.hosts,
            agent: facts.agent.clone(),
            left_behind,
            is_complete: !facts.is_incomplete,
            problems: &facts.problems,
            would_be_refused,
        })
    }

    /// Why this agent would not make the change, on what it just read. The write switch and the
    /// targets its words name are the guard's, which a dry run, a read, never met.
    fn would_be_refused(&self, facts: &ChangeFacts) -> Option<String> {
        let argv: Vec<String> = std::iter::once(OPENSTACK_PROGRAM.to_string())
            .chain(self.guarded.argv.iter().skip(2).cloned())
            .collect();
        let policy = evaluate_openstack_argv(&argv);
        let protected = merge_targets(&[&self.config.protected_targets]);
        let running = facts
            .hosts
            .iter()
            .filter(|_| self.change.route == "server evacuate")
            .find(|host| host.state.as_deref() == Some("up"));
        PrepareGuard::describe_write_refusal(
            self.config,
            &policy,
            &protected,
            AiResourceType::OpenStackCloud,
        )
        .or_else(|| {
            get_openstack_live_scope_refusal(
                &policy.display_command,
                &facts.live_targets,
                &protected,
                &self.config.write_targets,
            )
        })
        .or_else(|| resolve_openstack_write_connection(self.env, self.read).err())
        .or_else(|| {
            let name = &running?.name;
            Some(format!("Nova only takes an evacuation once the instance's host is down, and nova-compute on {name} reads up. Evacuating a host that is alive would run an instance twice."))
        })
    }
}

/// `openstack dry-run <change>`: every read a change makes first, and no change (`runDryRun`).
async fn execute_openstack_dry_run(run: ChangeRun<'_>) -> ResourceCommandExecutionResult {
    let reader = run.reader(run.time.whole);
    let facts = reader.facts(run.change, true).await;
    let project_names = reader.project_names(&facts).await;
    let reach = run.reach(&facts, &project_names, run.would_be_refused(&facts));
    let body = format!(
        "Nothing was changed. {}\n{}",
        describe_openstack_change_reach_counts(&reach),
        render_openstack_change_reach(&reach)
    );
    let redacted = redact_openstack_text(&body);
    let (stdout, truncated) = cap_output_bytes(&redacted, MAX_RESOURCE_OUTPUT_BYTES);
    ResourceCommandExecutionResult {
        success: true,
        exit_code: 0,
        stdout,
        stderr: String::new(),
        truncated,
        error: None,
    }
}

/// A command that did not run: the server reads a result without an exit code and without output
/// as one that changed nothing.
fn never_ran(error: String) -> ResourceCommandExecutionResult {
    ResourceCommandExecutionResult {
        success: false,
        exit_code: -1,
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        error: Some(redact_openstack_text(&error)),
    }
}

/// Makes a change (`runChange`): what it touches is read first with the read credential and
/// held to the protected and the write targets, then the call or calls that make it go out with
/// the write credential. Nothing is sent when any of that says no.
async fn execute_openstack_write_change(
    run: ChangeRun<'_>,
    request: &OpenStackApiRequest,
    write: &OpenStackConnection,
    runtime: &OpenStackRuntime,
) -> ResourceCommandExecutionResult {
    let ChangeRun {
        config,
        guarded,
        change,
        ..
    } = run;
    let refused_prefix = refusal_prefix(Some(AiResourceType::OpenStackCloud));

    // Half of its time at most to read, however many instances it names: the rest is the calls'.
    let facts = run.reader(run.time.whole / 2).facts(change, false).await;
    if let Some(problem) = facts.problems.first() {
        return never_ran(format!(
            "{refused_prefix}: it could not read what \"{}\" would touch, so it changed nothing. {problem}",
            guarded.display_command
        ));
    }
    let protected = merge_targets(&[&config.protected_targets]);
    if let Some(scope_refusal) = get_openstack_live_scope_refusal(
        &guarded.display_command,
        &facts.live_targets,
        &protected,
        &config.write_targets,
    ) {
        return never_ran(format!("{refused_prefix}: {scope_refusal}"));
    }

    let write_cloud = match CloudSession::new(runtime, write) {
        Ok(cloud) => cloud,
        Err(problem) => return never_ran(problem),
    };
    let made = make_change(&write_cloud, request, run.time).await;
    if !made.may_have_happened {
        return never_ran(
            made.failure.unwrap_or_else(|| {
                format!("Nothing was sent for \"{}\".", guarded.display_command)
            }),
        );
    }
    let reach = run.reach(&facts, &HashMap::new(), None);
    // A change reads what it names and no more. What its host holds was read when it was
    // proposed, so here that goes unsaid rather than reading as nothing.
    let mut lines = vec![match reach.kind {
        OpenStackReachKind::Changes => describe_openstack_change_reach_counts(&reach),
        OpenStackReachKind::OnHost => "This changes no instance.".to_string(),
    }];
    lines.extend(made.lines);
    if made.failure.is_none() {
        let read_again = if change.servers.is_empty() {
            "read it again"
        } else {
            "Nova works on an instance in the background, so read it again"
        };
        lines.push(format!(
            "The API took it, which is not the same as done: {read_again} to see it took effect."
        ));
    }
    lines.push(render_openstack_change_reach(&reach));

    let redacted = redact_openstack_text(&lines.join("\n"));
    let (stdout, truncated) = cap_output_bytes(&redacted, MAX_RESOURCE_OUTPUT_BYTES);
    let failure = made.failure.as_deref().map(redact_openstack_text);
    ResourceCommandExecutionResult {
        success: failure.is_none(),
        exit_code: i32::from(failure.is_some()),
        stdout,
        stderr: failure.clone().unwrap_or_default(),
        truncated,
        error: failure.map(|failure| format!("Exit code 1: {failure}")),
    }
}

/// What came of the calls of a change.
struct ChangeMade {
    /// One line per call: accepted, refused and why, or no answer.
    lines: Vec<String>,
    /// The last thing that went wrong.
    failure: Option<String>,
    /// Whether the cloud answered a call, or may have received one it did not answer.
    may_have_happened: bool,
}

/// Sends the calls of a change, one after the other, for as long as it has time.
async fn make_change(
    cloud: &CloudSession<'_>,
    request: &OpenStackApiRequest,
    time: TimeLimit,
) -> ChangeMade {
    let service = request.service.display_name();
    let mut made = ChangeMade {
        lines: Vec::new(),
        failure: None,
        may_have_happened: false,
    };
    for path in &request.paths {
        let call = OpenStackServiceCall {
            service: request.service,
            method: &request.method,
            path,
            query: &request.query,
            extra_headers: &request.headers,
            microversion: request.microversion.as_deref(),
            body: request.body.as_ref(),
        };
        match cloud.call(&call, time).await {
            Ok(answer) if (200..300).contains(&answer.status) => {
                made.may_have_happened = true;
                made.lines.push(format!(
                    "{path}: {service} accepted it (HTTP {}).",
                    answer.status
                ));
            }
            Ok(answer) => {
                made.may_have_happened = true;
                let refused = describe_refusal(request.service, &request.method, path, &answer);
                made.lines.push(format!("{path}: refused: {refused}"));
                made.failure = Some(refused);
                // A credential that may not do it may not do the next one either. Anything
                // else is about this instance, and the others of an evacuation still need a
                // home.
                if matches!(answer.status, 401 | 403) {
                    break;
                }
            }
            Err(no_answer) => {
                // It may be the cloud in trouble, so the rest are not sent.
                let mut why = no_answer.message;
                if no_answer.may_have_been_sent {
                    made.may_have_happened = true;
                    why = format!("{} The change may still be carried out: read the state of what it changes before sending it again.", as_sentence(&why));
                }
                made.lines.push(format!("{path}: no answer: {why}"));
                made.failure = Some(why);
                break;
            }
        }
    }
    made
}

/// Why a service did not do what it was asked, in its own words, and what to do about it
/// (`describeHttpFailure`).
fn describe_refusal(
    service: OpenStackApiService,
    method: &str,
    path: &str,
    answer: &ServiceResponse,
) -> String {
    let service = service.display_name();
    let is_change = method != "GET";
    let advice = match answer.status {
        401 => format!(" {service} did not accept the token of the {} credential. Check that {service}'s keystonemiddleware can validate tokens, and that the credential's access rules, where it has any, name this path.", if is_change { "write" } else { "read" }),
        403 if is_change => " The write credential may not make this change. The OpenStack agent's README says how to give it the least it needs, on each way of deploying a cloud.".to_string(),
        403 => " The read credential may not read this. The OpenStack agent's README says what each level of access sees.".to_string(),
        404 => format!(" This cloud has no such thing, or {service} here does not have this API."),
        409 if is_change => format!(" {service} will not do this while the thing it names is in the state it is in: read it again before trying anything else."),
        300 | 406 => format!(" This {service} does not speak the API version the agent asked for."),
        500.. => format!(" {service} is failing, or something in front of it is: this is itself a finding."),
        _ => String::new(),
    };
    let said = answer
        .json
        .as_ref()
        .and_then(read_api_error_message)
        .map(|said| format!(" ({said})"))
        .unwrap_or_default();
    format!(
        "{service} answered {method} {path} with HTTP {}{said}.{advice}",
        answer.status
    )
}

/// What a service's error answer says (`readApiErrorMessage`): Nova and Cinder wrap it in the
/// error's own name, Neutron in NeutronError, Keystone in error and Placement in errors.
pub(super) fn read_api_error_message(body: &Value) -> Option<String> {
    let said = |of: &Value, key: &str| of.get(key).and_then(Value::as_str).map(str::to_string);
    let text = match body.pointer("/errors/0") {
        Some(first) => [said(first, "title"), said(first, "detail")]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(": "),
        None => body
            .as_object()?
            .values()
            .find_map(|value| said(value, "message"))
            .or_else(|| said(body, "message"))?,
    };
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return None;
    }
    Some(match flat.char_indices().nth(MAX_API_MESSAGE_CHARS) {
        Some((end, _)) => format!("{}...", &flat[..end]),
        None => flat,
    })
}

async fn execute_openstack_read_route(
    cloud: &CloudSession<'_>,
    parsed: &OpenStackApiRequest,
    time: TimeLimit,
) -> ResourceCommandExecutionResult {
    let call = OpenStackServiceCall {
        service: parsed.service,
        method: &parsed.method,
        path: &parsed.path,
        query: &parsed.query,
        extra_headers: &parsed.headers,
        microversion: parsed.microversion.as_deref(),
        body: None,
    };
    let resp = match cloud.call(&call, time).await {
        Ok(answer) => answer,
        Err(NoAnswer {
            message,
            may_have_been_sent,
        }) => {
            let result = never_ran(message);
            // The cloud was asked, which the output says: a result without any reads as a
            // command that never ran.
            let stderr = result.error.clone().filter(|_| may_have_been_sent);
            return ResourceCommandExecutionResult {
                stderr: stderr.unwrap_or_default(),
                ..result
            };
        }
    };
    if resp.is_cut {
        let service = parsed.service.display_name();
        let limit = MAX_OPENSTACK_RESPONSE_BYTES / (1024 * 1024);
        let message = format!("{service}'s answer is longer than the {limit} MiB the agent reads. Ask for less, e.g. with --limit.");
        return ResourceCommandExecutionResult {
            success: false,
            exit_code: 1,
            stdout: String::new(),
            stderr: message.clone(),
            truncated: false,
            error: Some(format!("Exit code 1: {message}")),
        };
    }

    if !(200..300).contains(&resp.status) {
        let msg = format!(
            "{} returned HTTP {}: {}",
            parsed.service.display_name(),
            resp.status,
            redact_openstack_text(resp.body_text.trim())
        );
        return ResourceCommandExecutionResult {
            success: false,
            exit_code: 1,
            stdout: String::new(),
            stderr: msg.clone(),
            truncated: false,
            error: Some(msg),
        };
    }

    let rendered = if let Some(json_body) = resp.json {
        let masked_body = mask_secret_fields(&json_body, 0);
        if let Some(list_key) = &parsed.list_key {
            let rows = masked_body
                .as_array()
                .cloned()
                .or_else(|| masked_body.get(list_key).and_then(Value::as_array).cloned())
                .unwrap_or_default();
            let projected = project_list_rows(&parsed.route, &rows);
            let masked_projected = mask_secret_fields(&Value::Array(projected), 0);
            match parsed.format {
                OpenStackOutputFormat::Json => {
                    serde_json::to_string_pretty(&masked_projected).unwrap_or_default()
                }
                OpenStackOutputFormat::Table => {
                    let arr = masked_projected.as_array().cloned().unwrap_or_default();
                    render_table(&arr)
                }
            }
        } else {
            let unwrapped = unwrap_object_answer(&masked_body);
            let masked_unwrapped = mask_secret_fields(&unwrapped, 0);
            serde_json::to_string_pretty(&masked_unwrapped).unwrap_or_default()
        }
    } else {
        resp.body_text
    };

    let redacted = redact_openstack_text(&rendered);
    let (capped, truncated) = cap_output_bytes(&redacted, MAX_RESOURCE_OUTPUT_BYTES);
    ResourceCommandExecutionResult {
        success: true,
        exit_code: 0,
        stdout: capped,
        stderr: String::new(),
        truncated,
        error: None,
    }
}

/// Formats a [`ResourceCommandExecutionResult`] into the `[stdout]` / `[stderr]`
/// wire envelope expected by the server and E2E record rig.
pub fn format_resource_output(result: &ResourceCommandExecutionResult) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !result.stdout.is_empty() {
        parts.push(format!("[stdout]\n{}", result.stdout));
    }
    if !result.stderr.is_empty() {
        parts.push(format!("[stderr]\n{}", result.stderr));
    }
    parts.join("\n")
}

#[cfg(test)]
mod tests;
