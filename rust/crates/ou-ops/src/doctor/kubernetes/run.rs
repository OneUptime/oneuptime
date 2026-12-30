//! Kubernetes doctor orchestration, kubectl wrapper, OTLP gRPC inspection, and report rendering.

use super::*;

/// What a run found: each finding, and whether it is a check that could
/// not run (the report's `skipped`).
#[derive(Debug, Default)]
pub(super) struct Found {
    findings: Vec<Finding>,
    skipped: Vec<bool>,
}

impl Found {
    fn add(&mut self, list: impl IntoIterator<Item = Finding>) {
        for entry in list {
            self.findings.push(entry);
            self.skipped.push(false);
        }
    }

    fn skip(&mut self, entry: Finding) {
        self.findings.push(entry);
        self.skipped.push(true);
    }

    fn has(&self, id: &str) -> bool {
        self.findings
            .iter()
            .any(|entry| entry.id.as_deref() == Some(id))
    }

    fn of_level(&self, level: Level) -> impl Iterator<Item = &Finding> {
        self.findings
            .iter()
            .filter(move |entry| entry.level == level)
    }

    /// The exit code: 1 when something is to fix, 2 when a check could not
    /// run, its own or one of OneUptime's (#13101), else 0.
    fn code(&self) -> i32 {
        if self.of_level(Level::Fix).next().is_some() {
            1
        } else if self.skipped.iter().any(|skipped| *skipped)
            || self.findings.iter().any(|entry| entry.unchecked_count > 0)
        {
            2
        } else {
            0
        }
    }
}

/// Where the run looked, as far as it knows.
#[derive(Debug, Default, Clone)]
pub(super) struct Place {
    context: Option<String>,
    namespace: Option<String>,
    release: Option<String>,
    host: Option<String>,
}

/// How a run prints its end.
pub(super) struct Printer<'a, 'c> {
    console: &'a mut Console<'c>,
    json: bool,
    quiet: bool,
    now: DateTime<Utc>,
}

impl Printer<'_, '_> {
    /// `ended`: the report with --json, what needs attention with --quiet;
    /// else nothing more than what was printed.
    fn ended(
        &mut self,
        place: &Place,
        found: &Found,
        answer: Option<&Value>,
        summary: &str,
        code: i32,
    ) -> i32 {
        if self.json {
            let version = answer
                .and_then(|answer| at(answer, &["version", "current"]))
                .and_then(Value::as_str)
                .filter(|current| !current.is_empty())
                .map(str::to_string);
            let own_skipped = found
                .findings
                .iter()
                .zip(&found.skipped)
                .filter(|(_, skipped)| **skipped)
                .map(|(entry, _)| Skipped {
                    id: report_id_of(entry.id.as_deref().unwrap_or_default()),
                    source: "host",
                    component: entry.component.clone().filter(|c| !c.is_empty()),
                    title: entry.message.clone(),
                    fix: entry.fix.clone(),
                });
            let report = Report {
                schema_version: 1,
                tool: "oneuptime-doctor",
                tool_version: Some(env!("CARGO_PKG_VERSION").to_string()),
                version,
                checked_at: self.now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
                target: Target {
                    kind: "kubernetes",
                    context: place.context.clone(),
                    namespace: place.namespace.clone(),
                    release: place.release.clone(),
                    folder: None,
                    host: place.host.clone(),
                },
                findings: found
                    .findings
                    .iter()
                    .zip(&found.skipped)
                    .filter(|(entry, skipped)| !**skipped && entry.unchecked_count == 0)
                    .map(|(entry, _)| report_finding_of(entry))
                    .collect(),
                skipped: skipped_of(answer).into_iter().chain(own_skipped).collect(),
                summary: summary.to_string(),
                exit_code: code,
            };
            self.console.say(&report.to_json());
        } else if self.quiet {
            let lines = quiet_lines_of(&found.findings, summary);
            if !lines.is_empty() {
                self.console.say(&lines.join("\n"));
            }
        }
        code
    }

    /// `stop`: a run that stops before it checks anything, on this finding.
    fn stop(&mut self, place: &Place, entry: Finding, skipped: bool) -> i32 {
        if !self.json && !self.quiet {
            self.console.say(&entry.text());
            self.console.say("");
            self.console.say(NOTHING_CHECKED);
        }
        let mut found = Found::default();
        if skipped {
            found.skip(entry);
        } else {
            found.add([entry]);
        }
        self.ended(place, &found, None, NOTHING_CHECKED, 2)
    }
}

/// `^(localhost|127\.0\.0\.1|\[::1\])(:[0-9]+)?$`: a HOST only the pod reaches.
pub(super) fn is_loopback_host(host: &str) -> bool {
    ["localhost", "127.0.0.1", "[::1]"].iter().any(|name| {
        host.strip_prefix(name).is_some_and(|rest| {
            rest.is_empty()
                || rest.strip_prefix(':').is_some_and(|port| {
                    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
                })
        })
    })
}

/// `context ".*" does not exist`.
pub(super) fn names_missing_context(why: &str) -> bool {
    why.find("context \"")
        .is_some_and(|at| why[at + 9..].contains("\" does not exist"))
}

/// Whether Kubernetes lets this kubeconfig do something: yes, no or unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CanI {
    Yes,
    No,
    Unknown,
}

/// kubectl, with the context and the namespace the run uses, and how long
/// a call may take.
pub(super) struct Kubectl<'a> {
    runner: &'a dyn Runner,
    context: Option<String>,
    namespace: String,
    /// A call's limit: [`KUBECTL_TIMEOUT`].
    limit: Duration,
    /// The limit of a command in the app pod: [`EXEC_TIMEOUT`].
    exec_limit: Duration,
}

impl Kubectl<'_> {
    /// kubectl as it is, with no context.
    fn bare(&self, args: &[&str]) -> Finished {
        self.runner
            .run(&Command::new("kubectl", args.iter().copied()).timeout(self.limit))
    }

    /// `kube`: with the context.
    fn kube(&self, args: &[&str]) -> Finished {
        self.kube_within(args, self.limit)
    }

    /// `kube`, given at most `limit`.
    fn kube_within(&self, args: &[&str], limit: Duration) -> Finished {
        let mut full: Vec<String> = Vec::new();
        if let Some(context) = &self.context {
            full.push("--context".to_string());
            full.push(context.clone());
        }
        full.extend(args.iter().map(|arg| (*arg).to_string()));
        self.runner
            .run(&Command::new("kubectl", full).timeout(limit))
    }

    /// `kc`: with the context, in the namespace.
    fn kc(&self, args: &[&str]) -> Finished {
        self.kc_within(args, self.limit)
    }

    /// `kc` of a command run in a pod (`kubectl exec`), given at most the
    /// exec limit.
    fn kc_exec(&self, args: &[&str]) -> Finished {
        self.kc_within(args, self.exec_limit)
    }

    fn kc_within(&self, args: &[&str], limit: Duration) -> Finished {
        let mut full: Vec<&str> = vec!["-n", &self.namespace];
        full.extend_from_slice(args);
        self.kube_within(&full, limit)
    }

    /// `canI`.
    fn can_i(&self, args: &[&str]) -> CanI {
        let mut full = vec!["auth", "can-i"];
        full.extend_from_slice(args);
        full.extend_from_slice(&["-n", &self.namespace]);
        let answer = self.kube(&full);
        let said = answer.stdout.trim();
        if said.starts_with("yes") {
            CanI::Yes
        } else if said.starts_with("no") {
            CanI::No
        } else {
            CanI::Unknown
        }
    }
}

/// The words of a refusal of Kubernetes' (`refusedFinding`).
pub(super) struct Refusal<'a> {
    id: &'a str,
    what: &'a str,
    asked: &'a str,
    checks: &'a str,
}

pub(super) const EXEC_REFUSAL: Refusal<'static> = Refusal {
    id: "access-exec-refused",
    what: "exec into pods",
    asked: "create pods --subresource=exec",
    checks: EXEC_CHECKS,
};
pub(super) const LOGS_REFUSAL: Refusal<'static> = Refusal {
    id: "access-logs-refused",
    what: "read pod logs",
    asked: "get pods --subresource=log",
    checks: LOGS_CHECKS,
};
pub(super) const EVENTS_REFUSAL: Refusal<'static> = Refusal {
    id: "access-events-refused",
    what: "list events",
    asked: "list events",
    checks: EVENTS_CHECKS,
};
pub(super) const VOLUMES_REFUSAL: Refusal<'static> = Refusal {
    id: "access-volumes-refused",
    what: "list PersistentVolumeClaims",
    asked: "list persistentvolumeclaims",
    checks: PVCS_CHECKS,
};
pub(super) const JOBS_REFUSAL: Refusal<'static> = Refusal {
    id: "access-jobs-refused",
    what: "list Jobs",
    asked: "list jobs.batch",
    checks: "whether the migrate Job of an upgrade failed or runs on",
};
pub(super) const AUTOSCALERS_REFUSAL: Refusal<'static> = Refusal {
    id: "access-autoscalers-refused",
    what: "list HorizontalPodAutoscalers",
    asked: "list horizontalpodautoscalers.autoscaling",
    checks: "the HorizontalPodAutoscalers",
};
pub(super) const SERVICES_REFUSAL: Refusal<'static> = Refusal {
    id: "access-services-refused",
    what: "get Services",
    asked: "get services",
    checks: "the gateway Service's OTLP over gRPC port",
};

/// `refusedFinding`.
pub(super) fn refused_finding(
    refusal: &Refusal<'_>,
    namespace: &str,
    kubectl_words: &str,
    why: Option<&str>,
) -> Finding {
    skipped_finding(
        refusal.id,
        "access",
        format!(
            "Kubernetes does not let you {} in namespace {namespace}{}, so these were not checked: {}",
            refusal.what,
            why.map(|why| format!(" ({why})")).unwrap_or_default(),
            refusal.checks
        ),
        format!(
            "Ask your cluster's admin to let you {} in {namespace} (the Role in the chart's docs/troubleshooting.md gives all the doctor needs), then run {DOCTOR_COMMAND} again. To see what you may do: {kubectl_words} auth can-i {} -n {namespace}",
            refusal.what, refusal.asked
        ),
    )
}

/// `refusedOnce`: a check that meets a refusal it was not warned of says so
/// once.
pub(super) fn refused_once(
    found: &mut Found,
    refusal: &Refusal<'_>,
    namespace: &str,
    kubectl_words: &str,
    result: &Finished,
) {
    if !found.has(refusal.id) {
        found.skip(refused_finding(
            refusal,
            namespace,
            kubectl_words,
            Some(&why_of(result)),
        ));
    }
}

/// The skipped finding of a read that failed for another reason than a refusal.
pub(super) fn unread(id: &str, component: &str, what: String) -> Finding {
    skipped_finding(
        id,
        component,
        what,
        format!("Run {DOCTOR_COMMAND} again. If it fails the same way, kubectl's error says what stopped it."),
    )
}

/// Where the gateway Service publishes OTLP over gRPC
/// (`kubernetesOtlpGrpcServiceOf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtlpGrpcService {
    /// The Service's `otlp-grpc` port.
    pub port: u16,
    /// Its first LoadBalancer IP or hostname, or external IP, when it has one.
    pub external_address: Option<String>,
}

/// `kubernetesOtlpGrpcServiceOf`: where a `<release>-nginx` Service object
/// publishes OTLP over gRPC; `None` when it has no `otlp-grpc` port
/// (`nginx.ports.otlpGrpc: null`) or the port is no port number.
pub fn otlp_grpc_service_of(service: Option<&Value>) -> Option<OtlpGrpcService> {
    let service = service?;
    let spec = service.get("spec").filter(|spec| spec.is_object())?;
    let entry = spec
        .get("ports")
        .and_then(Value::as_array)?
        .iter()
        .find(|item| item.get("name").and_then(Value::as_str) == Some(OTLP_GRPC_PORT_NAME))?;
    let port_text = match entry.get("port") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.trim().to_string(),
        Some(other) => other.to_string(),
    };
    if port_text.is_empty()
        || port_text.len() > 5
        || !port_text.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let port = port_text.parse::<u16>().ok().filter(|port| *port != 0)?;
    let mut candidates: Vec<String> = Vec::new();
    for item in at(service, &["status", "loadBalancer", "ingress"])
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        for key in ["ip", "hostname"] {
            if let Some(text) = item.get(key).and_then(Value::as_str).map(str::trim) {
                if !text.is_empty() {
                    candidates.push(text.to_string());
                }
            }
        }
    }
    for ip in spec
        .get("externalIPs")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        if let Some(text) = ip.as_str().map(str::trim).filter(|text| !text.is_empty()) {
            candidates.push(text.to_string());
        }
    }
    Some(OtlpGrpcService {
        port,
        external_address: candidates
            .into_iter()
            .find(|candidate| is_external_host(candidate)),
    })
}

/// `^([0-9A-Fa-f:]+|[A-Za-z0-9.-]+)$`: an address the doctor asks from here.
pub(super) fn is_external_host(text: &str) -> bool {
    !text.is_empty()
        && (text
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b':')
            || text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-'))
}

/// How the gateway takes OTLP over gRPC (`kubernetesOtlpGrpcEnvOf`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GatewayEnv {
    /// `NGINX_PROXY_PROTOCOL=true`: a connection opens with the PROXY protocol.
    pub proxy_protocol: bool,
    /// `NGINX_HTTP2` off: no HTTP/2, so no gRPC.
    pub http2_off: bool,
}

/// `kubernetesOtlpGrpcEnvOf`: `NGINX_PROXY_PROTOCOL` and `NGINX_HTTP2` of a
/// gateway Pod or Deployment object; Kubernetes keeps the last entry of a
/// variable given twice (`extraEnv`).
pub fn otlp_grpc_env_of(workload: &Value) -> GatewayEnv {
    let containers = at(workload, &["spec", "template", "spec", "containers"])
        .and_then(Value::as_array)
        .or_else(|| at(workload, &["spec", "containers"]).and_then(Value::as_array))
        .map_or(&[][..], Vec::as_slice);
    let mut proxy_protocol: Option<&str> = None;
    let mut http2: Option<&str> = None;
    for variable in containers.iter().flat_map(|container| {
        container
            .get("env")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
    }) {
        let Some(value) = variable.get("value").and_then(Value::as_str) else {
            continue;
        };
        match variable.get("name").and_then(Value::as_str) {
            Some("NGINX_PROXY_PROTOCOL") => proxy_protocol = Some(value),
            Some("NGINX_HTTP2") => http2 = Some(value),
            _ => {}
        }
    }
    let http2: String = http2
        .unwrap_or_default()
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    GatewayEnv {
        proxy_protocol: proxy_protocol.unwrap_or_default().trim() == "true",
        http2_off: ["off", "false", "no", "0"].contains(&http2.as_str()),
    }
}

/// A finding of the OTLP over gRPC check, as the doctor lists it.
pub(super) fn finding_of_otlp_grpc(said: OtlpGrpcFinding) -> Finding {
    let entry = match said.level {
        "ok" => Finding::ok(said.id, said.message),
        "fix" => Finding::fix(said.id, said.message, said.fix),
        _ => Finding::warn(said.id, said.message, said.fix),
    };
    with_component(entry, "nginx")
}

/// The finding `oneuptime in-container otlp-grpc` printed in the app pod,
/// on its `LEVEL|ID|COMPONENT|MESSAGE|FIX` line; `None` when it printed
/// none, so it could not run there.
pub(super) fn otlp_grpc_finding_said(result: &Finished) -> Option<Finding> {
    if result.error.is_some() {
        return None;
    }
    result.stdout.lines().rev().find_map(|line| {
        let mut parts = line.trim().splitn(5, '|');
        let level = parts.next()?;
        let id = parts.next()?;
        let component = parts.next()?;
        let message = parts.next()?;
        let fix = parts.next().unwrap_or_default();
        if !id.starts_with("otlp-grpc-") || message.is_empty() {
            return None;
        }
        let entry = match level {
            "ok" => Finding::ok(id, message),
            "warn" => Finding::warn(id, message, fix),
            "fix" => Finding::fix(id, message, fix),
            _ => return None,
        };
        Some(with_component(
            entry,
            if component.is_empty() {
                "nginx"
            } else {
                component
            },
        ))
    })
}

/// Mutable state carried across the sequential checks of [`run`].
struct KubeDoctorRun<'a, 'c> {
    args: &'a KubernetesDoctorArgs,
    printer: Printer<'a, 'c>,
    place: Place,
    since: String,
    given_context: Option<String>,
    kubectl_words: String,
    kubectl: Kubectl<'a>,
    namespace: String,
    release: String,
    found: Found,
    can_exec: bool,
    can_read_logs: bool,
    can_list_events: bool,
    can_list_claims: bool,
    events: Vec<Event>,
    chart_findings_said: bool,
    public_url: Option<String>,
    server_answer: Option<Value>,
    app_exec_failed: bool,
    log_lines: Vec<String>,
}

/// Runs `oneuptime doctor --kubernetes` against the given `runner`. Exits 0 when
/// nothing is to fix, 1 when something is, and 2 when a check could not run, or none could.
pub async fn run(
    args: &KubernetesDoctorArgs,
    console: &mut Console<'_>,
    runner: &dyn Runner,
    now: DateTime<Utc>,
) -> i32 {
    let json = args.json;
    let mut printer = Printer {
        console,
        json,
        quiet: !json && args.quiet,
        now,
    };
    let place = Place {
        context: args.context.clone().filter(|context| !context.is_empty()),
        namespace: args
            .namespace
            .clone()
            .filter(|namespace| !namespace.is_empty()),
        release: args.release.clone().filter(|release| !release.is_empty()),
        host: None,
    };
    let since = logs_since_of(&args.since);
    let problem = args.problem.clone().or_else(|| {
        since.is_none().then(|| OptionProblem {
            problem: format!(
                "--since {} is not a time to read the logs from.",
                args.since
            ),
            fix: Some(
                "Give how far back to read, such as --since 30m, --since 6h or --since 2d."
                    .to_string(),
            ),
        })
    });
    if let Some(problem) = problem {
        return printer.stop(
            &place,
            Finding::fix(
                "doctor-option-invalid",
                problem.problem,
                problem.fix.unwrap_or_else(|| {
                    format!("Run {DOCTOR_COMMAND} --help for the options it takes.")
                }),
            ),
            false,
        );
    }
    let since = since.unwrap_or_else(|| DEFAULT_SINCE.to_string());
    let given_context = place.context.clone();
    // The kubectl a person types in its fixes: with the context they named.
    let kubectl_words = given_context.as_deref().map_or_else(
        || "kubectl".to_string(),
        |context| format!("kubectl --context {context}"),
    );
    let kubectl = Kubectl {
        runner,
        context: None,
        namespace: String::new(),
        limit: args.kubectl_timeout,
        exec_limit: args.exec_timeout,
    };

    let mut session = KubeDoctorRun {
        args,
        printer,
        place,
        since,
        given_context,
        kubectl_words,
        kubectl,
        namespace: String::new(),
        release: String::new(),
        found: Found::default(),
        can_exec: true,
        can_read_logs: true,
        can_list_events: true,
        can_list_claims: true,
        events: Vec::new(),
        chart_findings_said: false,
        public_url: None,
        server_answer: None,
        app_exec_failed: false,
        log_lines: Vec::new(),
    };

    if let Some(code) = session.preflight_kubectl_and_cluster() {
        return code;
    }
    if let Some(code) = session.resolve_namespace() {
        return code;
    }
    if let Some(code) = session.check_namespace_permissions() {
        return code;
    }

    let pods_read = session.kubectl.kc(&["get", "pods", "-o", "json"]);
    let pods_json = json_of(&pods_read);
    let pods = items_of(pods_json.as_ref());
    session.resolve_release_and_events(pods);
    let ours: Vec<&Value> = pods
        .iter()
        .filter(|pod| is_oneuptime_pod(pod, &session.release))
        .collect();

    session.check_pods_and_nodes(&pods_read, pods, &ours);
    session.check_migrate_jobs();
    session.check_volumes_hpas_and_chart();
    let app_pod = ready_pod_of(pods, &session.release, "app");
    session
        .check_app_server_and_address(&pods_read, app_pod)
        .await;
    session.check_gateway_otlp_grpc(pods, &ours, app_pod).await;
    session.collect_component_logs(&ours);
    session.render_report()
}

impl KubeDoctorRun<'_, '_> {
    fn preflight_kubectl_and_cluster(&mut self) -> Option<i32> {
        // kubectl, and whether it runs.
        let version = self
            .kubectl
            .bare(&["version", "--client=true", "--output=json"]);
        if version.error.as_deref() == Some("not-found") {
            return Some(self.printer.stop(
                &self.place,
                skipped_finding(
                    "kubectl-missing",
                    "kubectl",
                    "kubectl is not on PATH, so nothing could be checked".to_string(),
                    format!("Install kubectl, with access to the cluster OneUptime runs in, then run {DOCTOR_COMMAND} again."),
                ),
                true,
            ));
        }
        if !version.succeeded() && !self.kubectl.bare(&["version", "--client"]).succeeded() {
            return Some(self.printer.stop(
                &self.place,
                skipped_finding(
                    "kubectl-not-working",
                    "kubectl",
                    format!("kubectl does not run (kubectl version --client failed: {}), so nothing could be checked", why_of(&version)),
                    format!("Run kubectl version --client and fix what it says, then run {DOCTOR_COMMAND} again."),
                ),
                true,
            ));
        }
        if self.place.context.is_none() {
            let current = self.kubectl.bare(&["config", "current-context"]);
            self.place.context = current
                .succeeded()
                .then(|| current.stdout.trim().to_string())
                .filter(|context| !context.is_empty());
        }
        self.kubectl.context.clone_from(&self.place.context);
        let cluster = match &self.place.context {
            Some(context) => format!("The cluster of context {context}"),
            None => "The cluster".to_string(),
        };

        // Whether the cluster answers at all, before anything is asked of it: within ten
        // seconds, when kubectl has a context. Without one it is in a pod and reads the pod's
        // service account - but not when a flag such as --request-timeout changes its
        // configuration: it then asks localhost, and nothing is ever checked (#22198).
        let mut ask = vec!["get", "--raw", "/version"];
        if self.place.context.is_some() {
            ask.push("--request-timeout=10s");
        }
        let reached = self.kubectl.kube(&ask);
        if !reached.succeeded() {
            let why = why_of(&reached);
            let entry = if names_missing_context(&why) {
                skipped_finding(
                    "kube-context-missing",
                    "cluster",
                    format!(
                        "kubectl has no context named {} ({why}), so nothing could be checked",
                        self.place.context.as_deref().unwrap_or("null")
                    ),
                    "kubectl config get-contexts lists the ones it has: pass one with --kube-context."
                        .to_string(),
                )
            } else if ["Unauthorized", "must be logged in", "getting credentials"]
                .iter()
                .any(|words| why.contains(words))
                || why == "error: EOF"
            {
                skipped_finding(
                    "cluster-credentials-refused",
                    "cluster",
                    format!("{cluster} did not accept your credentials ({why}), so nothing could be checked"),
                    format!("Sign in to it again, or renew the token your kubeconfig holds, and run {DOCTOR_COMMAND} again."),
                )
            } else {
                skipped_finding(
                    "cluster-unreachable",
                    "cluster",
                    format!("{cluster} cannot be reached ({why}), so nothing could be checked"),
                    format!("Check that its address is right and reachable from here (a VPN, a bastion), and run {DOCTOR_COMMAND} again."),
                )
            };
            return Some(self.printer.stop(&self.place, entry, true));
        }
        None
    }

    fn resolve_namespace(&mut self) -> Option<i32> {
        // The namespace OneUptime runs in: the one whose pods carry its label, when none was named.
        let namespace = match self.place.namespace.clone() {
            Some(namespace) => namespace,
            None => {
                let everywhere = self.kubectl.kube(&[
                    "get",
                    "pods",
                    "-A",
                    "-l",
                    "appname=oneuptime",
                    "-o",
                    "json",
                ]);
                let mut found: Vec<String> = Vec::new();
                let mut own: Option<String> = None;
                if everywhere.succeeded() {
                    for pod in items_of(json_of(&everywhere).as_ref()) {
                        let pod_namespace = text_at(pod, &["metadata", "namespace"]);
                        if !pod_namespace.is_empty()
                            && !found.iter().any(|known| known == pod_namespace)
                        {
                            found.push(pod_namespace.to_string());
                        }
                    }
                } else {
                    let minified = self.kubectl.kube(&[
                        "config",
                        "view",
                        "--minify",
                        "-o",
                        "jsonpath={..namespace}",
                    ]);
                    let own_namespace = Some(minified.stdout.trim())
                        .filter(|namespace| minified.succeeded() && !namespace.is_empty())
                        .unwrap_or("default")
                        .to_string();
                    let labelled = self.kubectl.kube(&[
                        "-n",
                        &own_namespace,
                        "get",
                        "pods",
                        "-l",
                        "appname=oneuptime",
                        "-o",
                        "json",
                    ]);
                    if !items_of(json_of(&labelled).as_ref()).is_empty() {
                        found = vec![own_namespace.clone()];
                    }
                    own = Some(own_namespace);
                }
                if found.len() > 1 {
                    found.sort();
                    return Some(self.printer.stop(
                        &self.place,
                        skipped_finding(
                            "namespace-ambiguous",
                            "cluster",
                            format!("OneUptime runs in more than one namespace ({}), so nothing was checked", found.join(", ")),
                            format!("Pass the one to check: {DOCTOR_COMMAND} --namespace <name>"),
                        ),
                        true,
                    ));
                }
                let Some(namespace) = found.into_iter().next() else {
                    let listed = own
                        .map(|own| format!(": Kubernetes did not let you list pods in every namespace ({}), and the context's namespace, {own}, runs none of OneUptime's", why_of(&everywhere)))
                        .unwrap_or_default();
                    return Some(self.printer.stop(
                        &self.place,
                        skipped_finding(
                            "namespace-not-found",
                            "cluster",
                            format!("Could not find the namespace OneUptime runs in{listed}, so nothing was checked"),
                            "Pass --namespace <name>.".to_string(),
                        ),
                        true,
                    ));
                };
                namespace
            }
        };
        self.place.namespace = Some(namespace.clone());
        self.kubectl.namespace.clone_from(&namespace);
        self.namespace = namespace;
        None
    }

    fn check_namespace_permissions(&mut self) -> Option<i32> {
        // What Kubernetes lets this kubeconfig do in the namespace.
        if self.kubectl.can_i(&["list", "pods"]) == CanI::No {
            return Some(self.printer.stop(
                &self.place,
                skipped_finding(
                    "access-pods-refused",
                    "access",
                    format!("Kubernetes does not let you list pods in namespace {}, so nothing could be checked", self.namespace),
                    format!("Ask your cluster's admin for the Role in the chart's docs/troubleshooting.md, which gives all the doctor needs. To see what you may do: {} auth can-i --list -n {}", self.kubectl_words, self.namespace),
                ),
                true,
            ));
        }
        self.can_exec = self
            .kubectl
            .can_i(&["create", "pods", "--subresource=exec"])
            != CanI::No;
        self.can_read_logs = self.kubectl.can_i(&["get", "pods", "--subresource=log"]) != CanI::No;
        self.can_list_events = self.kubectl.can_i(&["list", "events"]) != CanI::No;
        self.can_list_claims = self.kubectl.can_i(&["list", "persistentvolumeclaims"]) != CanI::No;
        for (can, refusal) in [
            (self.can_exec, &EXEC_REFUSAL),
            (self.can_read_logs, &LOGS_REFUSAL),
            (self.can_list_events, &EVENTS_REFUSAL),
            (self.can_list_claims, &VOLUMES_REFUSAL),
        ] {
            if !can {
                self.found.skip(refused_finding(
                    refusal,
                    &self.namespace,
                    &self.kubectl_words,
                    None,
                ));
            }
        }
        None
    }

    fn resolve_release_and_events(&mut self, pods: &[Value]) {
        let release = match self.place.release.clone() {
            Some(release) => release,
            None => pods
                .iter()
                .filter(|pod| label_of(pod, "appname") == "oneuptime")
                .map(|pod| label_of(pod, "app"))
                .find(|app| app.ends_with("-app"))
                .map_or_else(
                    || "oneuptime".to_string(),
                    |app| app[..app.len() - "-app".len()].to_string(),
                ),
        };
        self.place.release = Some(release.clone());
        self.release = release;
        self.events = if self.can_list_events {
            events_of(json_of(&self.kubectl.kc(&["get", "events", "-o", "json"])).as_ref())
        } else {
            Vec::new()
        };
    }

    fn check_pods_and_nodes(&mut self, pods_read: &Finished, pods: &[Value], ours: &[&Value]) {
        if !pods_read.succeeded() {
            self.found.skip(skipped_finding(
                "pods-unchecked",
                "cluster",
                format!("Could not list OneUptime's pods in namespace {} ({}), so their health was not checked", self.namespace, why_of(pods_read)),
                format!("Run {} -n {} get pods and fix what it says, then run {DOCTOR_COMMAND} again.", self.kubectl_words, self.namespace),
            ));
            return;
        }
        if ours.is_empty() {
            self.found.add([with_component(
                Finding::fix(
                    "pods-missing",
                    format!("No pods found with label appname=oneuptime or app.kubernetes.io/instance={} in namespace {}", self.release, self.namespace),
                    format!("Check that the Helm release is installed: helm -n {} list", self.namespace),
                ),
                "cluster",
            )]);
            return;
        }

        // Pending pods no node was found for.
        let pending: Vec<&str> = ours
            .iter()
            .filter(|pod| {
                text_at(pod, &["status", "phase"]) == "Pending"
                    && text_at(pod, &["spec", "nodeName"]).is_empty()
            })
            .map(|pod| name_of(pod))
            .collect();
        if let Some(first) = pending.first() {
            let scheduler =
                latest_event_of(&self.events, "Pod", first, Some("FailedScheduling"), None);
            self.found.add([with_component(Finding::fix(
                "pods-pending",
                format!("Pods are Pending and not scheduled: {}{}", pending.join(", "), if scheduler.is_empty() { String::new() } else { format!(" (the scheduler says: {scheduler})") }),
                format!("Run kubectl -n {} describe pod <name> for each; common causes are too little CPU or memory in the cluster, or PersistentVolumeClaims that cannot bind. Add nodes or lower resource requests in values.yaml.", self.namespace),
            ), "scheduler")]);
        }

        // Each container's state; the log of one that stopped, while Kubernetes lets it be read.
        let namespace = self.namespace.clone();
        let kubectl_words = self.kubectl_words.clone();
        let can_read_logs = &mut self.can_read_logs;
        let found = &mut self.found;
        let kubectl = &self.kubectl;
        let mut read_crash = |pod: &str, container: &str| -> CrashRead {
            if !*can_read_logs {
                return CrashRead {
                    log: None,
                    log_why_not: Some(format!("Its log was not read: Kubernetes does not let you read pod logs in {namespace}.")),
                };
            }
            let read = kubectl.kc(&["logs", pod, "-c", container, "--previous", "--tail=200"]);
            if read.succeeded() {
                return CrashRead {
                    log: Some(read.stdout),
                    log_why_not: None,
                };
            }
            if is_refused(&read) {
                *can_read_logs = false;
                refused_once(found, &LOGS_REFUSAL, &namespace, &kubectl_words, &read);
                return CrashRead {
                    log: None,
                    log_why_not: Some("Its log was not read: Kubernetes refused it.".to_string()),
                };
            }
            CrashRead {
                log: None,
                log_why_not: Some(format!("Its log could not be read: {}", why_of(&read))),
            }
        };
        let signals = pod_signal_findings(
            pods,
            &self.events,
            self.printer.now,
            &namespace,
            self.can_list_events,
            &mut read_crash,
        );
        self.found.add(signals.findings);

        // The nodes the pods run on: the cluster's, which a kubeconfig of one namespace may not read.
        if !signals.nodes.is_empty() {
            let nodes_read = self.kubectl.kube(&["get", "nodes", "-o", "json"]);
            if nodes_read.succeeded() {
                self.found
                    .add(node_findings(json_of(&nodes_read).as_ref(), &signals.nodes));
            } else {
                self.found.add([Finding::note(
                    "nodes-unchecked",
                    format!(
                        "The nodes' conditions were not read: {}",
                        why_of(&nodes_read)
                    ),
                )]);
            }
        }
    }

    fn check_migrate_jobs(&mut self) {
        let migrate_label = format!("app={}-migrate", self.release);
        let jobs_read = self
            .kubectl
            .kc(&["get", "jobs", "-l", &migrate_label, "-o", "json"]);
        if !jobs_read.succeeded() {
            if is_refused(&jobs_read) {
                refused_once(
                    &mut self.found,
                    &JOBS_REFUSAL,
                    &self.namespace,
                    &self.kubectl_words,
                    &jobs_read,
                );
            } else {
                self.found.skip(unread(
                    "migrate-jobs-unchecked",
                    "migrate",
                    format!("Could not list the migrate Jobs ({})", why_of(&jobs_read)),
                ));
            }
            return;
        }
        let given = MigrateGiven {
            now: self.printer.now,
            namespace: &self.namespace,
            release: &self.release,
            kubectl: &self.kubectl_words,
            context: self.given_context.as_deref(),
        };
        let can_read_logs = self.can_read_logs;
        let kubectl = &self.kubectl;
        // The end of the Job's log, read only for a Job that failed or runs on.
        let mut read_log = |job: &str| -> Vec<String> {
            if !can_read_logs {
                return Vec::new();
            }
            let job_log = kubectl.kc(&["logs", &format!("job/{job}"), "--tail=30"]);
            if job_log.succeeded() {
                job_log.stdout.split('\n').map(str::to_string).collect()
            } else {
                Vec::new()
            }
        };
        self.found.add(migrate_job_findings(
            json_of(&jobs_read).as_ref(),
            &given,
            &mut read_log,
        ));
    }

    fn check_volumes_hpas_and_chart(&mut self) {
        // The PersistentVolumeClaims.
        if self.can_list_claims {
            let claims_read = self.kubectl.kc(&["get", "pvc", "-o", "json"]);
            if !claims_read.succeeded() {
                if is_refused(&claims_read) {
                    refused_once(
                        &mut self.found,
                        &VOLUMES_REFUSAL,
                        &self.namespace,
                        &self.kubectl_words,
                        &claims_read,
                    );
                } else {
                    self.found.skip(unread(
                        "volumes-unchecked",
                        "storage",
                        format!(
                            "Could not list the PersistentVolumeClaims ({})",
                            why_of(&claims_read)
                        ),
                    ));
                }
            } else {
                let claims = json_of(&claims_read);
                let is_any_pending = items_of(claims.as_ref())
                    .iter()
                    .any(|claim| text_at(claim, &["status", "phase"]) == "Pending");
                let classes = if is_any_pending {
                    json_of(&self.kubectl.kube(&["get", "storageclass", "-o", "json"]))
                } else {
                    None
                };
                self.found.add(claim_findings(
                    claims.as_ref(),
                    classes.as_ref(),
                    &self.events,
                    &self.namespace,
                    &self.kubectl_words,
                ));
            }
        }

        // The HorizontalPodAutoscalers.
        let hpas_read = self.kubectl.kc(&["get", "hpa", "-o", "json"]);
        if !hpas_read.succeeded() {
            if is_refused(&hpas_read) {
                refused_once(
                    &mut self.found,
                    &AUTOSCALERS_REFUSAL,
                    &self.namespace,
                    &self.kubectl_words,
                    &hpas_read,
                );
            } else {
                self.found.skip(unread(
                    "autoscaling-unchecked",
                    "autoscaling",
                    format!(
                        "Could not list the HorizontalPodAutoscalers ({})",
                        why_of(&hpas_read)
                    ),
                ));
            }
        } else {
            self.found
                .add(autoscaling_findings(json_of(&hpas_read).as_ref()));
        }

        // What the chart found in your values: said here, and so left out of OneUptime's own answer.
        let chart_map = format!("{}-chart-findings", self.release);
        let chart_read = self
            .kubectl
            .kc(&["get", "configmap", &chart_map, "-o", "json"]);
        self.chart_findings_said = chart_read.succeeded();
        if self.chart_findings_said {
            let config_map = json_of(&chart_read).unwrap_or(Value::Null);
            self.found.add(chart_findings_of(text_at(
                &config_map,
                &["data", "findings.txt"],
            )));
        } else {
            self.found.add([Finding::note(
                "chart-configuration-unread",
                format!("No {chart_map} ConfigMap could be read: the chart is from before it (the next helm upgrade adds it), or you may not read ConfigMaps in {}.", self.namespace),
            )]);
        }
    }

    async fn check_app_server_and_address(
        &mut self,
        pods_read: &Finished,
        app_pod: Option<&Value>,
    ) {
        let words = ServerWords::kubernetes(
            &self.namespace,
            &self.release,
            &self.kubectl_words,
            DOCTOR_COMMAND,
        );
        if let Some(pod) = app_pod {
            let mut environment: Vec<(&str, &str)> = Vec::new();
            for container in at(pod, &["spec", "containers"])
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
            {
                for variable in container
                    .get("env")
                    .and_then(Value::as_array)
                    .map_or(&[][..], Vec::as_slice)
                {
                    let name = text_at(variable, &["name"]);
                    if let Some(value) = variable.get("value").and_then(Value::as_str) {
                        if !environment.iter().any(|(known, _)| *known == name) {
                            environment.push((name, value));
                        }
                    }
                }
            }
            let setting = |name: &str| {
                environment
                    .iter()
                    .find(|(known, _)| *known == name)
                    .map(|(_, value)| value.trim())
                    .unwrap_or_default()
            };
            let host_setting = setting("HOST");
            let protocol = if Some(setting("HTTP_PROTOCOL"))
                .filter(|p| !p.is_empty())
                .unwrap_or("http")
                == "https"
            {
                "https"
            } else {
                "http"
            };
            if !host_setting.is_empty() && !is_loopback_host(host_setting) {
                self.place.host = Some(host_setting.to_string());
                self.public_url = Some(format!("{protocol}://{host_setting}"));
            }
        }

        if pods_read.succeeded() && app_pod.is_none() {
            self.found.add([with_component(
                Finding::fix(
                    "app-pod-missing",
                    "No app pod is running, so OneUptime cannot say how it is",
                    format!(
                        "kubectl -n {} describe pod -l app={}-app, and read its events and logs.",
                        self.namespace, self.release
                    ),
                ),
                "app",
            )]);
        } else if let Some(pod) = app_pod.filter(|_| self.can_exec) {
            let pod_name = name_of(pod);
            let asked = self.kubectl.kc_exec(&[
                "exec",
                pod_name,
                "--",
                "oneuptime",
                "in-container",
                "doctor",
            ]);
            // A command that did not finish in time is OneUptime not answering in time.
            let answer = if asked.did_time_out() {
                Some(AppAnswer::Failed {
                    code: "ETIMEDOUT".to_string(),
                    key_file: None,
                })
            } else {
                app_answer_of(&asked)
            };
            match answer {
                None if is_refused(&asked) => {
                    self.can_exec = false;
                    refused_once(
                        &mut self.found,
                        &EXEC_REFUSAL,
                        &self.namespace,
                        &self.kubectl_words,
                        &asked,
                    );
                }
                None if has_no_oneuptime(&asked) => {
                    self.app_exec_failed = true;
                    self.found.skip(older_image_finding(pod, &self.release));
                }
                None => {
                    self.app_exec_failed = true;
                    let (cause, fix) =
                        app_exec_failure_of(pod, &self.release, &self.namespace, &asked);
                    self.found.skip(skipped_finding(
                        "server-unchecked",
                        "app",
                        format!("Could not run oneuptime in the app pod {pod_name}{cause}, so OneUptime could not say how its databases, migrations, queues and setup are"),
                        fix,
                    ));
                }
                Some(answer) => {
                    let chart_findings_said = self.chart_findings_said;
                    self.found.add(
                        app_server_findings(&answer, self.public_url.as_deref(), &words)
                            .into_iter()
                            .filter(|entry| {
                                !(chart_findings_said
                                    && entry
                                        .id
                                        .as_deref()
                                        .is_some_and(|id| id.starts_with("chart-configuration-")))
                            }),
                    );
                    if let AppAnswer::Answered { answer, .. } = &answer {
                        if let Some(json) = answer.json.as_ref().filter(|_| answer.status == 200) {
                            self.found.add(products_findings_with_words(
                                json.get("products"),
                                self.public_url.as_deref(),
                                &words,
                            ));
                            self.server_answer = Some(json.clone());
                        }
                    }
                }
            }
        }

        // The address people open, from this computer.
        if let (Some(base), Some(host)) = (self.public_url.as_deref(), self.place.host.clone()) {
            let proof = self
                .server_answer
                .as_ref()
                .and_then(|answer| answer.get("addressProof"))
                .and_then(Value::as_str)
                .filter(|proof| is_address_proof(proof))
                .map(str::to_string);
            let url = match &proof {
                Some(proof) => format!("{base}/status-page-api/custom-domain-readiness/{proof}"),
                None => format!("{base}/"),
            };
            let answer = request_from_here(&url).await;
            self.found.add(address_from_here_findings(
                base,
                &host,
                proof.as_deref(),
                &answer,
            ));
        }
    }

    async fn check_gateway_otlp_grpc(
        &mut self,
        pods: &[Value],
        ours: &[&Value],
        app_pod: Option<&Value>,
    ) {
        let gateway = format!("{}-nginx", self.release);
        let service_read = self.kubectl.kc(&["get", "service", &gateway, "-o", "json"]);
        if !service_read.succeeded() {
            let why = why_of(&service_read);
            // No such Service: the chart's gateway is off, so there is no port to check.
            if !(why.contains("NotFound") || why.contains("not found")) {
                if is_refused(&service_read) {
                    refused_once(
                        &mut self.found,
                        &SERVICES_REFUSAL,
                        &self.namespace,
                        &self.kubectl_words,
                        &service_read,
                    );
                } else {
                    self.found.skip(unread(
                        "otlp-grpc-unchecked",
                        "nginx",
                        format!("Could not read the Service {gateway} ({why}), so its OTLP over gRPC port was not checked"),
                    ));
                }
            }
            return;
        }
        let Some(otlp) = otlp_grpc_service_of(json_of(&service_read).as_ref()) else {
            return;
        };
        let gateway_pod = ready_pod_of(pods, &self.release, "nginx").or_else(|| {
            ours.iter()
                .copied()
                .find(|pod| component_of(pod, &self.release) == "nginx")
        });
        let gateway_env = match gateway_pod {
            Some(pod) => otlp_grpc_env_of(pod),
            None => json_of(
                &self
                    .kubectl
                    .kc(&["get", "deployment", &gateway, "-o", "json"]),
            )
            .map(|deployment| otlp_grpc_env_of(&deployment))
            .unwrap_or_default(),
        };
        let asked_at = |mode: &str, address: &str| OtlpGrpcArgs {
            mode: mode.to_string(),
            address: address.to_string(),
            port: otlp.port,
            release: self.release.clone(),
            namespace: self.namespace.clone(),
            kubectl: self.kubectl_words.clone(),
            proxy_protocol: gateway_env.proxy_protocol,
            http2_off: gateway_env.http2_off,
        };
        let mut http2_off_reported = false;
        if let Some(pod) = app_pod.filter(|_| self.can_exec && !self.app_exec_failed) {
            let pod_name = name_of(pod);
            let port = otlp.port.to_string();
            let asked = self.kubectl.kc_exec(&[
                "exec",
                pod_name,
                "--",
                "oneuptime",
                "in-container",
                "otlp-grpc",
                "cluster",
                &gateway,
                &port,
                &self.release,
                &self.namespace,
                &self.kubectl_words,
                if gateway_env.proxy_protocol {
                    "true"
                } else {
                    "false"
                },
                if gateway_env.http2_off {
                    "true"
                } else {
                    "false"
                },
            ]);
            // One that did not finish in time is said as no answer in time, as diagnose.sh says it.
            let said = if asked.did_time_out() {
                otlp_grpc_finding_of(
                    &asked_at("cluster", &gateway),
                    &OtlpGrpcAnswer::failed("ETIMEDOUT"),
                )
                .map(finding_of_otlp_grpc)
            } else {
                otlp_grpc_finding_said(&asked)
            };
            match said {
                Some(entry) => {
                    http2_off_reported = entry.id.as_deref() == Some("otlp-grpc-http2-off");
                    self.found.add([entry]);
                }
                None if is_refused(&asked) => {
                    refused_once(
                        &mut self.found,
                        &EXEC_REFUSAL,
                        &self.namespace,
                        &self.kubectl_words,
                        &asked,
                    );
                }
                None => {
                    let (cause, fix) =
                        app_exec_failure_of(pod, &self.release, &self.namespace, &asked);
                    self.found.skip(skipped_finding(
                        "otlp-grpc-unchecked",
                        "nginx",
                        format!("Could not run oneuptime in the app pod {pod_name}{cause}, so the gateway's OTLP over gRPC port ({gateway}:{}) was not checked", otlp.port),
                        fix,
                    ));
                }
            }
        }
        if let Some(external) = otlp
            .external_address
            .as_deref()
            .filter(|_| !http2_off_reported)
        {
            let answer = ask_otlp_grpc(external, otlp.port, false).await;
            self.found.add(
                otlp_grpc_finding_of(&asked_at("from-here", external), &answer)
                    .map(finding_of_otlp_grpc),
            );
        }
    }

    fn collect_component_logs(&mut self, ours: &[&Value]) {
        // --since and --component read the logs too, as diagnose.sh's.
        let wants_logs = self.args.logs || self.args.component.is_some();
        if !(wants_logs && self.can_read_logs && !ours.is_empty()) {
            return;
        }
        let mut known: Vec<String> = Vec::new();
        for pod in ours {
            let component = component_of(pod, &self.release);
            if !known.contains(&component) {
                known.push(component);
            }
        }
        known.sort();
        let component_given = self.args.component.as_deref().filter(|c| !c.is_empty());
        let components: Vec<&String> = known
            .iter()
            .filter(|component| component_given.is_none_or(|given| given == component.as_str()))
            .collect();
        self.log_lines.push(String::new());
        self.log_lines.push(format!(
            "Errors logged {}{}:",
            logs_window_words(&self.since),
            component_given
                .map(|component| format!(" by {component}"))
                .unwrap_or_default()
        ));
        if components.is_empty() {
            let known_words = if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            };
            let component = component_given.unwrap_or_default();
            self.log_lines.push(format!(
                "  \u{2022} No OneUptime pod is of component {component}. Its components: {known_words}."
            ));
            self.found.skip(skipped_finding(
                "logs-component-unknown",
                "logs",
                format!("No OneUptime pod is of component {component}, so no log was read"),
                format!("Run it again with --component and one of: {known_words}."),
            ));
        }
        let since_flag = format!("--since={}", self.since);
        for component in components {
            let mut pods_read_count = 0;
            let mut count = 0;
            let mut last: Vec<LoggedError> = Vec::new();
            for pod in ours
                .iter()
                .filter(|pod| component_of(pod, &self.release) == *component)
            {
                let reads = log_reads_of(pod);
                if !reads.is_empty() {
                    pods_read_count += 1;
                }
                for entry in reads {
                    let mut log_args = vec![
                        "logs",
                        name_of(pod),
                        "-c",
                        &entry.container,
                        "--timestamps",
                        &since_flag,
                    ];
                    if entry.previous {
                        log_args.push("--previous");
                    }
                    let read = self.kubectl.kc(&log_args);
                    if !read.succeeded() {
                        // The kubelet keeps one run before the last, while the pod lives.
                        let why = why_of(&read);
                        if !(entry.previous && why.contains("not found")) {
                            self.log_lines.push(format!(
                                "  \u{2022} Could not read the log of {}: {why}",
                                entry.who
                            ));
                        }
                        continue;
                    }
                    let (logged, errors) =
                        log_errors_of(&read.stdout, LOG_ERRORS_SHOWN, &entry.who);
                    count += logged;
                    last.extend(errors);
                }
            }
            let pod_words = format!(
                "{pods_read_count} {}",
                if pods_read_count == 1 { "pod" } else { "pods" }
            );
            if count == 0 {
                self.log_lines
                    .push(format!("  \u{2713} {component} ({pod_words}): no errors"));
                continue;
            }
            self.log_lines.push(format!(
                "  ! {component} ({pod_words}): {}{}:",
                if count == 1 {
                    "1 error".to_string()
                } else {
                    format!("{count} errors")
                },
                if count > LOG_ERRORS_SHOWN {
                    format!(", the last {LOG_ERRORS_SHOWN}")
                } else {
                    String::new()
                }
            ));
            last.sort_by(|a, b| a.key.cmp(&b.key));
            let shown_from = last.len().saturating_sub(LOG_ERRORS_SHOWN);
            for entry in &last[shown_from..] {
                self.log_lines
                    .push(format!("        {}  {}", entry.who, entry.text));
            }
        }
        self.log_lines.push(format!(
            "  To read the logs whole: {} logs -n {} -l appname=oneuptime --all-containers --prefix --timestamps {since_flag} --tail=-1",
            self.kubectl_words, self.namespace
        ));
    }

    fn render_report(&mut self) -> i32 {
        let code = self.found.code();
        if self.printer.json || self.printer.quiet {
            let summary = summary_of(&self.found.findings);
            return self.printer.ended(
                &self.place,
                &self.found,
                self.server_answer.as_ref(),
                &summary,
                code,
            );
        }
        self.printer.console.say(&format!(
            "Checking OneUptime on Kubernetes: namespace {}, release {}{}.",
            self.namespace,
            self.release,
            self.place
                .context
                .as_deref()
                .map(|context| format!(", context {context}"))
                .unwrap_or_default()
        ));
        let problems: Vec<&Finding> = self
            .found
            .of_level(Level::Fix)
            .chain(self.found.of_level(Level::Warn))
            .collect();
        let shown_findings = problems
            .iter()
            .copied()
            .chain(self.found.of_level(Level::Note))
            .chain(self.found.of_level(Level::Ok).filter(|_| self.args.all));
        for entry in shown_findings {
            self.printer.console.say(&entry.text());
        }
        for line in &self.log_lines {
            self.printer.console.say(line);
        }
        self.printer.console.say("");
        self.printer.console.say(&summary_of(&self.found.findings));
        if !problems.is_empty() {
            self.printer.console.say(&format!(
                "The Kubernetes guide has more: {KUBERNETES_DOCS_URL}"
            ));
        }
        code
    }
}
