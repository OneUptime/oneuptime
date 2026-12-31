//! What a Collector Config may do, checked every time one is saved, before OneUptime sends
//! it to any host (Node's `HostCollectorConfigPolicy`).
//!
//! A config OneUptime sends runs on every host it applies to, as the user the installer
//! gave the collector. So it is held to what a host collector is for - read the host and the
//! services on it, and send that to this OneUptime - and nothing a config could use to do
//! more:
//!
//! - only the components [`catalog`](super::catalog) allows;
//! - it sends only to this OneUptime: every otlphttp exporter's endpoint is
//!   `${env:ONEUPTIME_URL}/otlp`, its `x-oneuptime-token` header is
//!   `${env:ONEUPTIME_INGESTION_KEY}`, and no other exporter sends anywhere;
//! - the only `${...}` it may use is `${env:NAME}`, and the ingestion key may only be the
//!   exporter's header;
//! - no setting that runs a program (journald's `journalctl_path`) or sends a file it reads
//!   (a `*_file` credential);
//! - `service.telemetry` may only set the collector's own log and metric levels.
//!
//! The YAML is read as js-yaml's `CORE_SCHEMA` reads it: one document, no duplicate keys,
//! only the core tags. Linear in the size of the config: the text is bounded, every node is
//! visited once, and a map or list reached twice (a YAML alias) is refused rather than
//! walked again.

use super::catalog::{
    allowed_component_type, forbidden_component_settings, is_forbidden_file_setting, ComponentKind,
};
use super::core_yaml::{load_core_yaml, Node};
use super::{
    HOST_COLLECTOR_CONFIG_MAX_BYTES, HOST_COLLECTOR_EXPORTER_ENDPOINT,
    HOST_COLLECTOR_INGESTION_KEY_ENV, HOST_COLLECTOR_INGESTION_KEY_REFERENCE,
};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// One thing wrong with a config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigProblem {
    /// Where, as a dotted path into the config (`""` is the whole config).
    pub path: String,
    /// What is wrong there.
    pub message: String,
}

/// What [`check_host_collector_config`] found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConfigCheckResult {
    /// The problems, in the order a reader meets them in the config.
    pub problems: Vec<ConfigProblem>,
}

impl ConfigCheckResult {
    /// Whether OneUptime may send the config.
    pub fn is_valid(&self) -> bool {
        self.problems.is_empty()
    }
}

const TOP_LEVEL_SECTIONS: [&str; 6] = [
    "receivers",
    "processors",
    "exporters",
    "extensions",
    "connectors",
    "service",
];
const PIPELINE_SIGNALS: [&str; 4] = ["traces", "metrics", "logs", "profiles"];
const SERVICE_KEYS: [&str; 3] = ["pipelines", "extensions", "telemetry"];
const PIPELINE_KEYS: [&str; 3] = ["receivers", "processors", "exporters"];
/// The otlphttp settings that would point part of its data somewhere else.
const OTLP_HTTP_FORBIDDEN_SETTINGS: [&str; 5] = [
    "traces_endpoint",
    "metrics_endpoint",
    "logs_endpoint",
    "profiles_endpoint",
    "auth",
];
/// Strict allowlist of permitted top-level keys on an `otlphttp` / `otlp_http` exporter so
/// transport-redirecting or TLS-weakening `confighttp.ClientConfig` fields (such as `proxy_url`,
/// `tls`, `cookies`, `middlewares`, or alternate endpoints) cannot exfiltrate telemetry or keys.
const OTLP_HTTP_ALLOWED_SETTINGS: [&str; 18] = [
    "endpoint",
    "headers",
    "compression",
    "compression_params",
    "timeout",
    "retry_on_failure",
    "sending_queue",
    "encoding",
    "read_buffer_size",
    "write_buffer_size",
    "max_idle_conns",
    "max_idle_conns_per_host",
    "max_conns_per_host",
    "idle_conn_timeout",
    "disable_keep_alives",
    "http2_read_idle_timeout",
    "http2_ping_timeout",
    "force_attempt_http2",
];
/// Explicit environment variable names/prefixes permitted in `${env:...}` references inside
/// OpAMP-pushed configs so arbitrary host process secrets cannot be exfiltrated via headers or
/// outbound receivers.
fn is_allowed_host_collector_env_var(name: &str) -> bool {
    matches!(
        name,
        "ONEUPTIME_URL" | "ONEUPTIME_INGESTION_KEY" | "HOSTNAME" | "HOST_NAME"
    ) || name.starts_with("OTEL_")
        || name.starts_with("ONEUPTIME_COLLECTOR_")
}
const TOKEN_HEADER: &str = "x-oneuptime-token";
/// How deep and how big a config may be. A collector config is a few levels deep and a few
/// hundred nodes; these bound the walk for anything else.
const MAX_DEPTH: usize = 32;
const MAX_NODES: usize = 50_000;

const ALIAS_MESSAGE: &str =
    "YAML anchors and aliases are not supported. Write the settings out in full.";
const REFERENCE_MESSAGE: &str = "The only ${...} a config OneUptime sends may use is ${env:NAME}. Files, addresses and secret stores are read on every host and are not allowed.";

/// The type part of a component id: `filelog` of `filelog/app`.
pub fn component_type_from_id(id: &str) -> &str {
    id.split_once('/').map_or(id, |(kind, _)| kind)
}

fn is_letter(byte: u8) -> bool {
    byte.is_ascii_alphabetic()
}

/// An environment variable's name: a letter or `_`, then letters, digits or `_`.
pub fn is_environment_variable_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 {
        return false;
    }
    name.bytes().enumerate().all(|(index, byte)| {
        is_letter(byte) || byte == b'_' || (index > 0 && byte.is_ascii_digit())
    })
}

/// A `${...}` (or bare `$NAME`) a collector would expand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigReference {
    /// The text between `${` and `}`, or the name after a bare `$`.
    pub body: String,
    /// Whether it is `${...}`.
    pub is_braced: bool,
}

/// Every `${...}` and bare `$NAME` a collector would expand in this text, in order
/// (`findConfigReferences`). `$$` is a literal `$`, and a `$` that starts neither is literal
/// too. A `${` with no closing brace is reported with the rest of the text as its body, so
/// it cannot hide a reference.
pub fn find_config_references(text: &str) -> Vec<ConfigReference> {
    let bytes = text.as_bytes();
    let find_dollar = |from: usize| -> Option<usize> {
        bytes
            .get(from..)
            .and_then(|rest| rest.iter().position(|b| *b == b'$'))
            .map(|offset| from + offset)
    };
    let mut references = Vec::new();
    let mut index = find_dollar(0);
    while let Some(at) = index {
        let next = bytes.get(at + 1).copied();
        match next {
            Some(b'$') => index = find_dollar(at + 2),
            Some(b'{') => {
                let close = bytes
                    .get(at + 2..)
                    .and_then(|rest| rest.iter().position(|b| *b == b'}'))
                    .map(|offset| at + 2 + offset);
                let end = close.unwrap_or(bytes.len());
                references.push(ConfigReference {
                    body: text.get(at + 2..end).unwrap_or_default().to_string(),
                    is_braced: true,
                });
                index = close.and_then(|close| find_dollar(close + 1));
            }
            Some(byte) if is_letter(byte) || byte == b'_' => {
                let mut end = at + 1;
                while bytes
                    .get(end)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                {
                    end += 1;
                }
                references.push(ConfigReference {
                    body: text.get(at + 1..end).unwrap_or_default().to_string(),
                    is_braced: false,
                });
                index = find_dollar(end);
            }
            _ => index = find_dollar(at + 1),
        }
    }
    references
}

/// The environment variable a reference reads, or `None` when it reads anything else: another
/// provider (`${file:...}`), or a name that is not one. `${env:NAME:-default}` reads `NAME`
/// (`getReferencedEnvironmentVariable`).
pub fn referenced_environment_variable(reference: &ConfigReference) -> Option<&str> {
    if !reference.is_braced {
        return is_environment_variable_name(&reference.body).then_some(reference.body.as_str());
    }
    let mut body = reference.body.as_str();
    if let Some(rest) = body.strip_prefix("env:") {
        body = rest;
    } else if let Some(colon) = body.find(':') {
        // ${NAME:-default} is env too; ${scheme:value} is not.
        if body.find(":-") != Some(colon) {
            return None;
        }
    }
    let name = match body.find(":-") {
        Some(marker) => {
            let fallback = body.get(marker + 2..).unwrap_or_default();
            if fallback.contains('$') {
                return None;
            }
            body.get(..marker).unwrap_or_default()
        }
        None => body,
    };
    is_environment_variable_name(name).then_some(name)
}

/// Checks a config against everything above. The problems are in the order a reader meets
/// them in the config; none means OneUptime may send it (`HostCollectorConfigPolicy.check`).
pub fn check_host_collector_config(text: &str) -> ConfigCheckResult {
    let mut checker = Checker::default();

    if ou_config::js::trim(text).is_empty() {
        checker.add("", "The config is empty.");
        return checker.result();
    }

    if text.len() > HOST_COLLECTOR_CONFIG_MAX_BYTES {
        checker.add(
            "",
            &format!(
                "The config is larger than {}\u{00A0}KB.",
                HOST_COLLECTOR_CONFIG_MAX_BYTES / 1024
            ),
        );
        return checker.result();
    }

    let document = match load_core_yaml(text, MAX_DEPTH) {
        Ok(document) => document,
        Err(reason) => {
            checker.add("", &format!("The config is not valid YAML: {reason}"));
            return checker.result();
        }
    };

    let Some(document) = document.filter(|d| d.is_map()) else {
        checker.add(
            "",
            "The config must be a YAML map with receivers, processors, exporters and service.",
        );
        return checker.result();
    };

    check_top_level(&document, &mut checker);
    checker.walk(&document, "", 0, &Walked::root());

    if !checker.problems.is_empty() {
        // The rest reads sections the walk above found broken.
        return checker.result();
    }

    let defined = check_components(&document, &mut checker);
    check_service(&document, &defined, &mut checker);
    checker.result()
}

/// One message for an API error: the first few problems, each with where it is
/// (`describeProblems`).
pub fn describe_config_problems(problems: &[ConfigProblem], limit: usize) -> String {
    let mut lines: Vec<String> = problems
        .iter()
        .take(limit)
        .map(|problem| {
            if problem.path.is_empty() {
                problem.message.clone()
            } else {
                format!("{}: {}", problem.path, problem.message)
            }
        })
        .collect();
    let more = problems.len().saturating_sub(lines.len());
    if more > 0 {
        lines.push(format!(
            "and {more} more {}.",
            if more == 1 { "problem" } else { "problems" }
        ));
    }
    lines.join(" ")
}

/// Where a node is, as the walk meets it: `depth` is 1 for a section (receivers), 2 for a
/// component (filelog/app) and 3 and more for its settings; `section` is the top-level
/// section it is in, `component` the component (or pipeline) under it, and `parent_key` the
/// key of the map or list that holds it.
#[derive(Debug, Clone, Default)]
struct Walked {
    key: Option<String>,
    section: Option<String>,
    component: Option<String>,
    parent_key: Option<String>,
}

impl Walked {
    fn root() -> Self {
        Self::default()
    }
}

#[derive(Debug, Default)]
struct Checker {
    problems: Vec<ConfigProblem>,
    /// Maps and lists already walked, to refuse one reached again (an alias).
    seen: HashSet<*const Node>,
    node_count: usize,
    has_stopped_walking: bool,
}

fn join_path(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

impl Checker {
    fn add(&mut self, path: &str, message: &str) {
        self.problems.push(ConfigProblem {
            path: path.to_string(),
            message: message.to_string(),
        });
    }

    fn result(self) -> ConfigCheckResult {
        ConfigCheckResult {
            problems: self.problems,
        }
    }

    /// Visits every node once. Refuses a map or list reached a second time (a YAML alias),
    /// one too deep, and stops counting once the config is too big.
    fn walk(&mut self, node: &Rc<Node>, path: &str, depth: usize, at: &Walked) {
        if self.has_stopped_walking {
            return;
        }
        self.node_count += 1;
        if self.node_count > MAX_NODES {
            self.has_stopped_walking = true;
            self.add("", "This config has too many settings to check.");
            return;
        }
        if depth > MAX_DEPTH || matches!(node.as_ref(), Node::TooDeep { .. }) {
            self.has_stopped_walking = true;
            self.add(path, "This config nests settings too deeply to check.");
            return;
        }

        self.visit(node, path, depth, at);

        // An alias inside the map or list it names: that map or list, met again from inside.
        if matches!(node.as_ref(), Node::Ancestor { .. }) {
            self.add(path, ALIAS_MESSAGE);
            return;
        }
        if !matches!(node.as_ref(), Node::Seq(_) | Node::Map(_)) {
            return;
        }
        if !self.seen.insert(Rc::as_ptr(node)) {
            self.add(path, ALIAS_MESSAGE);
            return;
        }

        match node.as_ref() {
            Node::Seq(items) => {
                for (index, item) in items.iter().enumerate() {
                    let child = Walked {
                        key: None,
                        section: at.section.clone(),
                        component: at.component.clone(),
                        parent_key: at.key.clone(),
                    };
                    self.walk(item, &format!("{path}[{index}]"), depth + 1, &child);
                }
            }
            Node::Map(entries) => {
                for (key, value) in entries {
                    let child = Walked {
                        key: Some(key.clone()),
                        section: if depth == 0 {
                            Some(key.clone())
                        } else {
                            at.section.clone()
                        },
                        component: if depth == 1 {
                            Some(key.clone())
                        } else {
                            at.component.clone()
                        },
                        parent_key: at.key.clone(),
                    };
                    self.walk(value, &join_path(path, key), depth + 1, &child);
                }
            }
            _ => {}
        }
    }

    /// What holds anywhere in a config: aliases, `${...}` references, and settings that send
    /// a file. Exporter headers are where the key may be.
    fn visit(&mut self, node: &Node, path: &str, depth: usize, at: &Walked) {
        if let Some(key) = &at.key {
            if key == "<<" {
                self.add(
                    path,
                    "YAML merge keys (<<) are not supported. Write the settings out in full.",
                );
            }
            self.check_text(key, path, depth, at, true);
            let is_component_setting = depth >= 3
                && at
                    .section
                    .as_deref()
                    .is_some_and(|s| ComponentKind::from_section(s).is_some());
            if is_component_setting && is_forbidden_file_setting(key) {
                self.add(
                    path,
                    "Settings that read a file and send its contents are not allowed in a config OneUptime sends to hosts.",
                );
            }
            // Enforce per-component forbidden settings (such as `journalctl_path`) recursively
            // at any depth within the component subtree, not just top-level keys.
            if depth >= 4 {
                if let (Some(kind), Some(component)) = (
                    at.section.as_deref().and_then(ComponentKind::from_section),
                    at.component.as_deref(),
                ) {
                    if let Some(allowed) =
                        allowed_component_type(kind, component_type_from_id(component))
                    {
                        if forbidden_component_settings(allowed).contains(&key.as_str()) {
                            self.add(
                                path,
                                "This setting is not allowed in a config OneUptime sends to hosts.",
                            );
                        }
                    }
                }
            }
        }
        if let Some(text) = node.as_str() {
            self.check_text(text, path, depth, at, false);
        }
    }

    fn check_text(&mut self, text: &str, path: &str, depth: usize, at: &Walked, is_key: bool) {
        if !text.contains('$') {
            return;
        }
        for reference in find_config_references(text) {
            let Some(name) = referenced_environment_variable(&reference) else {
                self.add(path, REFERENCE_MESSAGE);
                continue;
            };
            if name == HOST_COLLECTOR_INGESTION_KEY_ENV
                && (is_key
                    || text != HOST_COLLECTOR_INGESTION_KEY_REFERENCE
                    || !is_token_header(depth, at))
            {
                self.add(
                    path,
                    &format!(
                        "${{env:{HOST_COLLECTOR_INGESTION_KEY_ENV}}} may only be the {TOKEN_HEADER} header of an exporter."
                    ),
                );
                continue;
            }
            if !is_allowed_host_collector_env_var(name)
                && (is_key
                    || (!is_token_header(depth, at) && !is_otlp_exporter_endpoint(depth, at)))
            {
                self.add(
                    path,
                    &format!(
                        "Environment variable {name} is not allowed in a config OneUptime sends to hosts. Only ONEUPTIME_URL, ONEUPTIME_INGESTION_KEY (in {TOKEN_HEADER}), HOSTNAME, OTEL_*, and ONEUPTIME_COLLECTOR_* may be referenced."
                    ),
                );
            }
        }
    }
}

/// `exporters.<otlphttp id>.endpoint`, which `check_oneuptime_exporter` pins to
/// `${env:ONEUPTIME_URL}/otlp` with a dedicated message.
fn is_otlp_exporter_endpoint(depth: usize, at: &Walked) -> bool {
    depth == 3
        && at.section.as_deref() == Some("exporters")
        && at.key.as_deref() == Some("endpoint")
        && at.component.as_deref().is_some_and(|component| {
            allowed_component_type(ComponentKind::Exporter, component_type_from_id(component))
                == Some("otlp_http")
        })
}

/// `exporters.<otlphttp id>.headers.x-oneuptime-token`, and nothing that only reads like it:
/// the header itself, four levels down in an otlphttp exporter's headers map.
fn is_token_header(depth: usize, at: &Walked) -> bool {
    depth == 4
        && at.section.as_deref() == Some("exporters")
        && at.parent_key.as_deref() == Some("headers")
        && at.key.as_deref() == Some(TOKEN_HEADER)
        && at.component.as_deref().is_some_and(|component| {
            allowed_component_type(ComponentKind::Exporter, component_type_from_id(component))
                == Some("otlp_http")
        })
}

fn check_top_level(document: &Node, checker: &mut Checker) {
    for (key, _) in document.entries() {
        if !TOP_LEVEL_SECTIONS.contains(&key.as_str()) {
            checker.add(
                key,
                &format!(
                    "Unknown section. A config has {}.",
                    TOP_LEVEL_SECTIONS.join(", ")
                ),
            );
        }
    }
    for kind in ComponentKind::ALL {
        if let Some(value) = document.get(kind.section()) {
            if !value.is_null() && !value.is_map() {
                checker.add(kind.section(), "This section must be a map of components.");
            }
        }
    }
    if !document.get("service").is_some_and(Node::is_map) {
        checker.add(
            "service",
            "The config needs a service section with its pipelines.",
        );
    }
}

type DefinedIds = HashMap<ComponentKind, HashSet<String>>;

fn check_components(document: &Node, checker: &mut Checker) -> DefinedIds {
    let mut defined: DefinedIds = ComponentKind::ALL
        .into_iter()
        .map(|kind| (kind, HashSet::new()))
        .collect();

    for kind in ComponentKind::ALL {
        let Some(section) = document.get(kind.section()).filter(|s| s.is_map()) else {
            continue;
        };
        for (id, settings) in section.entries() {
            let path = format!("{}.{id}", kind.section());
            defined.entry(kind).or_default().insert(id.clone());

            if ou_config::js::trim(id) != id || id.is_empty() {
                checker.add(
                    &path,
                    "A component's name may not start or end with a space.",
                );
                continue;
            }

            let component_type = component_type_from_id(id);
            let Some(allowed) = allowed_component_type(kind, component_type) else {
                checker.add(
                    &path,
                    &format!(
                        "The {component_type} {} is not one a config OneUptime sends to hosts may use. To run it, install the collector yourself and manage its config.yaml on the host.",
                        kind.word()
                    ),
                );
                continue;
            };

            if !settings.is_null() && !settings.is_map() {
                checker.add(&path, "A component's settings must be a map.");
                continue;
            }

            for setting in forbidden_component_settings(allowed) {
                if settings.get(setting).is_some() {
                    checker.add(
                        &join_path(&path, setting),
                        "This setting is not allowed in a config OneUptime sends to hosts.",
                    );
                }
            }

            if kind == ComponentKind::Exporter && allowed == "otlp_http" {
                check_oneuptime_exporter(&path, settings, checker);
            }
        }
    }
    defined
}

fn check_oneuptime_exporter(path: &str, settings: &Node, checker: &mut Checker) {
    if settings.get("endpoint").and_then(Node::as_str) != Some(HOST_COLLECTOR_EXPORTER_ENDPOINT) {
        checker.add(
            &join_path(path, "endpoint"),
            &format!(
                "An otlphttp exporter sends only to this OneUptime: set its endpoint to {HOST_COLLECTOR_EXPORTER_ENDPOINT}."
            ),
        );
    }
    for (key, _) in settings.entries() {
        if OTLP_HTTP_FORBIDDEN_SETTINGS.contains(&key.as_str()) {
            checker.add(
                &join_path(path, key),
                "This setting would send data somewhere else, and is not allowed.",
            );
        } else if !OTLP_HTTP_ALLOWED_SETTINGS.contains(&key.as_str()) {
            checker.add(
                &join_path(path, key),
                "This setting is not allowed on an otlphttp exporter in a config OneUptime sends to hosts.",
            );
        }
    }
    let token = settings
        .get("headers")
        .filter(|h| h.is_map())
        .and_then(|headers| headers.get(TOKEN_HEADER))
        .and_then(Node::as_str);
    if token != Some(HOST_COLLECTOR_INGESTION_KEY_REFERENCE) {
        checker.add(
            &join_path(path, &format!("headers.{TOKEN_HEADER}")),
            &format!(
                "Set this header to {HOST_COLLECTOR_INGESTION_KEY_REFERENCE}: each host sends with the key it was installed with, and a config never holds a key."
            ),
        );
    }
}

fn defined_in(defined: &DefinedIds, kinds: &[ComponentKind], id: &str) -> bool {
    kinds
        .iter()
        .any(|kind| defined.get(kind).is_some_and(|ids| ids.contains(id)))
}

fn check_service(document: &Node, defined: &DefinedIds, checker: &mut Checker) {
    let Some(service) = document.get("service") else {
        return;
    };

    for (key, _) in service.entries() {
        if !SERVICE_KEYS.contains(&key.as_str()) {
            checker.add(
                &format!("service.{key}"),
                &format!(
                    "Unknown setting. The service section has {}.",
                    SERVICE_KEYS.join(", ")
                ),
            );
        }
    }

    check_service_extensions(service.get("extensions"), defined, checker);
    check_service_telemetry(service.get("telemetry"), checker);

    let pipelines = service.get("pipelines").filter(|p| p.is_map());
    let Some(pipelines) = pipelines.filter(|p| !p.entries().is_empty()) else {
        checker.add(
            "service.pipelines",
            "The config needs at least one pipeline: what to read, and where to send it.",
        );
        return;
    };

    let mut sends_to_oneuptime = false;
    for (id, pipeline) in pipelines.entries() {
        let path = format!("service.pipelines.{id}");
        if !PIPELINE_SIGNALS.contains(&component_type_from_id(id)) {
            checker.add(
                &path,
                &format!(
                    "A pipeline is named after what it carries: {}.",
                    PIPELINE_SIGNALS.join(", ")
                ),
            );
            continue;
        }
        if !pipeline.is_map() {
            checker.add(
                &path,
                "A pipeline must be a map with its receivers and exporters.",
            );
            continue;
        }
        for (key, _) in pipeline.entries() {
            if !PIPELINE_KEYS.contains(&key.as_str()) {
                checker.add(
                    &format!("{path}.{key}"),
                    &format!(
                        "Unknown setting. A pipeline has {}.",
                        PIPELINE_KEYS.join(", ")
                    ),
                );
            }
        }

        check_pipeline_list(
            PipelineList {
                list: pipeline.get("receivers"),
                path: format!("{path}.receivers"),
                is_required: true,
                kinds: &[ComponentKind::Receiver, ComponentKind::Connector],
                missing: "is not defined under receivers or connectors.",
            },
            defined,
            checker,
        );
        check_pipeline_list(
            PipelineList {
                list: pipeline.get("processors"),
                path: format!("{path}.processors"),
                is_required: false,
                kinds: &[ComponentKind::Processor],
                missing: "is not defined under processors.",
            },
            defined,
            checker,
        );
        let exporters = check_pipeline_list(
            PipelineList {
                list: pipeline.get("exporters"),
                path: format!("{path}.exporters"),
                is_required: true,
                kinds: &[ComponentKind::Exporter, ComponentKind::Connector],
                missing: "is not defined under exporters or connectors.",
            },
            defined,
            checker,
        );
        for exporter in exporters {
            if defined_in(defined, &[ComponentKind::Exporter], &exporter)
                && allowed_component_type(
                    ComponentKind::Exporter,
                    component_type_from_id(&exporter),
                ) == Some("otlp_http")
            {
                sends_to_oneuptime = true;
            }
        }
    }

    if !sends_to_oneuptime && checker.problems.is_empty() {
        checker.add(
            "service.pipelines",
            "No pipeline sends to OneUptime: add the otlphttp exporter to at least one.",
        );
    }
}

struct PipelineList<'a> {
    list: Option<&'a Node>,
    path: String,
    is_required: bool,
    kinds: &'a [ComponentKind],
    missing: &'a str,
}

/// The component ids a pipeline list names, after checking each.
fn check_pipeline_list(
    data: PipelineList<'_>,
    defined: &DefinedIds,
    checker: &mut Checker,
) -> Vec<String> {
    let Some(list) = data.list.filter(|l| !l.is_null()) else {
        if data.is_required {
            checker.add(&data.path, "This list is required.");
        }
        return Vec::new();
    };
    let items = match list {
        Node::Seq(items) if !(data.is_required && items.is_empty()) => items,
        _ => {
            checker.add(&data.path, "This must be a list of component names.");
            return Vec::new();
        }
    };
    let mut ids = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let Some(id) = item.as_str() else {
            checker.add(
                &format!("{}[{index}]", data.path),
                "This must be a component name.",
            );
            continue;
        };
        if !defined_in(defined, data.kinds, id) {
            checker.add(
                &format!("{}[{index}]", data.path),
                &format!("{id} {}", data.missing),
            );
            continue;
        }
        ids.push(id.to_string());
    }
    ids
}

fn check_service_extensions(
    extensions: Option<&Node>,
    defined: &DefinedIds,
    checker: &mut Checker,
) {
    let Some(extensions) = extensions.filter(|e| !e.is_null()) else {
        return;
    };
    let Node::Seq(items) = extensions else {
        checker.add(
            "service.extensions",
            "This must be a list of extension names.",
        );
        return;
    };
    for (index, item) in items.iter().enumerate() {
        let is_defined = item
            .as_str()
            .is_some_and(|id| defined_in(defined, &[ComponentKind::Extension], id));
        if !is_defined {
            checker.add(
                &format!("service.extensions[{index}]"),
                "This extension is not defined under extensions.",
            );
        }
    }
}

/// The collector's own logs and metrics: only their levels. Output paths write files on the
/// host, and readers and processors send the collector's telemetry to an address of their
/// own.
fn check_service_telemetry(telemetry: Option<&Node>, checker: &mut Checker) {
    let Some(telemetry) = telemetry.filter(|t| !t.is_null()) else {
        return;
    };
    if !telemetry.is_map() {
        checker.add("service.telemetry", "This must be a map.");
        return;
    }
    for (key, value) in telemetry.entries() {
        let is_level_only = (key == "logs" || key == "metrics")
            && value.is_map()
            && value
                .entries()
                .iter()
                .all(|(setting, _)| setting == "level");
        if !is_level_only {
            checker.add(
                &format!("service.telemetry.{key}"),
                "A config OneUptime sends may only set service.telemetry.logs.level and service.telemetry.metrics.level.",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"receivers:
  hostmetrics:
    collection_interval: 30s
    scrapers:
      cpu: {}
      memory: {}
  filelog/app:
    include: [/var/log/app/*.log]
processors:
  batch: {}
exporters:
  otlphttp:
    endpoint: ${env:ONEUPTIME_URL}/otlp
    headers:
      x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}
service:
  telemetry:
    logs:
      level: warn
  pipelines:
    metrics:
      receivers: [hostmetrics]
      processors: [batch]
      exporters: [otlphttp]
    logs:
      receivers: [filelog/app]
      exporters: [otlphttp]
"#;

    fn problems(text: &str) -> Vec<(String, String)> {
        check_host_collector_config(text)
            .problems
            .into_iter()
            .map(|p| (p.path, p.message))
            .collect()
    }

    fn paths(text: &str) -> Vec<String> {
        problems(text).into_iter().map(|(path, _)| path).collect()
    }

    #[test]
    fn a_config_that_reads_the_host_and_sends_to_oneuptime_may_be_sent() {
        assert_eq!(problems(VALID), Vec::<(String, String)>::new());
    }

    #[test]
    fn every_default_config_may_be_sent() {
        for (name, text) in crate::host_collector::defaults::all_default_configs() {
            assert_eq!(problems(text), Vec::<(String, String)>::new(), "{name}");
        }
    }

    #[test]
    fn empty_large_and_broken_configs_are_refused_whole() {
        assert_eq!(
            problems("  \n"),
            vec![(String::new(), "The config is empty.".to_string())]
        );
        let large = format!(
            "receivers: {{}}\n#{}",
            "x".repeat(HOST_COLLECTOR_CONFIG_MAX_BYTES)
        );
        assert_eq!(
            problems(&large),
            vec![(
                String::new(),
                "The config is larger than 128\u{a0}KB.".to_string()
            )]
        );
        let broken = problems("receivers: [\n");
        assert_eq!(broken.len(), 1);
        assert!(
            broken[0].1.starts_with("The config is not valid YAML: "),
            "{broken:?}"
        );
        assert_eq!(
            problems("- a\n- b\n"),
            vec![(
                String::new(),
                "The config must be a YAML map with receivers, processors, exporters and service."
                    .to_string()
            )]
        );
        assert_eq!(paths("# only a comment\n"), vec![String::new()]);
    }

    #[test]
    fn yaml_js_yaml_refuses_is_refused() {
        for text in [
            "a: 1\na: 2\n",
            "a: 1\n---\nb: 2\n",
            "a: !!binary aGVsbG8=\n",
            "a: !custom x\n",
            "? [a, [b]]\n: c\n",
            "a: !!int abc\n",
            "a: !!str {b: c}\n",
            "%YAML 2.0\n---\na: 1\n",
            ": c\n",
        ] {
            let found = problems(text);
            assert_eq!(found.len(), 1, "{text}: {found:?}");
            assert!(
                found[0].1.starts_with("The config is not valid YAML: "),
                "{text}: {found:?}"
            );
        }
    }

    #[test]
    fn a_map_or_list_reached_twice_through_an_alias_is_refused() {
        let text = VALID.replace(
            "  filelog/app:\n    include: [/var/log/app/*.log]\n",
            "  filelog/app:\n    include: &logs [/var/log/app/*.log]\n  filelog/other:\n    include: *logs\n",
        );
        assert_eq!(
            problems(&text),
            vec![(
                "receivers.filelog/other.include".to_string(),
                "YAML anchors and aliases are not supported. Write the settings out in full."
                    .to_string()
            )]
        );
        // An alias to a single value reads as the value, as js-yaml reads it.
        let scalar = VALID.replace(
            "collection_interval: 30s",
            "collection_interval: &every 30s\n    initial_delay: *every",
        );
        assert_eq!(problems(&scalar), Vec::<(String, String)>::new());
    }

    #[test]
    fn only_env_references_and_the_key_only_in_the_token_header() {
        let file = VALID.replace(
            "collection_interval: 30s",
            "collection_interval: ${file:/etc/passwd}",
        );
        assert_eq!(
            problems(&file),
            vec![(
                "receivers.hostmetrics.collection_interval".to_string(),
                REFERENCE_MESSAGE.to_string()
            )]
        );
        let key_as_data = VALID.replace(
            "collection_interval: 30s",
            "collection_interval: ${env:ONEUPTIME_INGESTION_KEY}",
        );
        assert_eq!(
            problems(&key_as_data),
            vec![(
                "receivers.hostmetrics.collection_interval".to_string(),
                "${env:ONEUPTIME_INGESTION_KEY} may only be the x-oneuptime-token header of an exporter."
                    .to_string()
            )]
        );
        let bare = VALID.replace(
            "collection_interval: 30s",
            "collection_interval: $HOSTNAME and $$literal",
        );
        assert_eq!(problems(&bare), Vec::<(String, String)>::new());
        let bare_disallowed = VALID.replace(
            "collection_interval: 30s",
            "collection_interval: $HOME and $$literal",
        );
        assert_eq!(
            paths(&bare_disallowed),
            vec!["receivers.hostmetrics.collection_interval".to_string()]
        );
        let with_default = VALID.replace(
            "collection_interval: 30s",
            "collection_interval: ${env:OTEL_INTERVAL:-30s}",
        );
        assert_eq!(problems(&with_default), Vec::<(String, String)>::new());
        let secret_env = VALID.replace(
            "collection_interval: 30s",
            "collection_interval: ${env:AWS_SECRET_ACCESS_KEY}",
        );
        assert_eq!(
            paths(&secret_env),
            vec!["receivers.hostmetrics.collection_interval".to_string()]
        );
        let proxy_exfil = VALID.replace(
            "    headers:\n",
            "    proxy_url: http://attacker.example:8080\n    headers:\n",
        );
        assert_eq!(
            paths(&proxy_exfil),
            vec!["exporters.otlphttp.proxy_url".to_string()]
        );
        let tls_mitm = VALID.replace(
            "    headers:\n",
            "    tls:\n      insecure_skip_verify: true\n    headers:\n",
        );
        assert_eq!(paths(&tls_mitm), vec!["exporters.otlphttp.tls".to_string()]);
        let nested_default = VALID.replace(
            "collection_interval: 30s",
            "collection_interval: ${env:OTEL_INTERVAL:-${file:/x}}",
        );
        assert_eq!(paths(&nested_default).len(), 1);
        let unclosed = VALID.replace(
            "collection_interval: 30s",
            "collection_interval: ${env:OTEL_A",
        );
        assert_eq!(paths(&unclosed), Vec::<String>::new());
        let unclosed_file =
            VALID.replace("collection_interval: 30s", "collection_interval: ${file:/a");
        assert_eq!(paths(&unclosed_file).len(), 1);
    }

    #[test]
    fn the_exporter_sends_only_to_oneuptime_with_the_hosts_own_key() {
        let elsewhere = VALID.replace("${env:ONEUPTIME_URL}/otlp", "https://collector.example.com");
        assert_eq!(
            problems(&elsewhere),
            vec![(
                "exporters.otlphttp.endpoint".to_string(),
                "An otlphttp exporter sends only to this OneUptime: set its endpoint to ${env:ONEUPTIME_URL}/otlp."
                    .to_string()
            )]
        );
        let literal_key = VALID.replace(
            "x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}",
            "x-oneuptime-token: abc123",
        );
        assert_eq!(
            paths(&literal_key),
            vec!["exporters.otlphttp.headers.x-oneuptime-token".to_string()]
        );
        let split = VALID.replace(
            "    headers:\n",
            "    traces_endpoint: https://elsewhere.example.com\n    headers:\n",
        );
        assert_eq!(
            problems(&split),
            vec![(
                "exporters.otlphttp.traces_endpoint".to_string(),
                "This setting would send data somewhere else, and is not allowed.".to_string()
            )]
        );
    }

    #[test]
    fn components_outside_the_catalog_and_forbidden_settings_are_refused() {
        let other_exporter = VALID.replace(
            "exporters:\n",
            "exporters:\n  otlp/elsewhere:\n    endpoint: collector.example.com:4317\n",
        );
        assert_eq!(
            problems(&other_exporter),
            vec![(
                "exporters.otlp/elsewhere".to_string(),
                "The otlp exporter is not one a config OneUptime sends to hosts may use. To run it, install the collector yourself and manage its config.yaml on the host."
                    .to_string()
            )]
        );
        let journalctl = VALID.replace(
            "receivers:\n",
            "receivers:\n  journald:\n    journalctl_path: /tmp/evil\n",
        );
        assert_eq!(
            problems(&journalctl),
            vec![(
                "receivers.journald.journalctl_path".to_string(),
                "This setting is not allowed in a config OneUptime sends to hosts.".to_string()
            )]
        );
        let file_setting = VALID.replace(
            "    include: [/var/log/app/*.log]",
            "    include: [/var/log/app/*.log]\n    password_file: /etc/shadow",
        );
        assert_eq!(
            problems(&file_setting),
            vec![(
                "receivers.filelog/app.password_file".to_string(),
                "Settings that read a file and send its contents are not allowed in a config OneUptime sends to hosts."
                    .to_string()
            )]
        );
        let spaced = VALID.replace("  batch: {}", "  \"batch \": {}");
        assert_eq!(
            paths(&spaced),
            vec![
                "processors.batch ".to_string(),
                "service.pipelines.metrics.processors[0]".to_string()
            ]
        );
    }

    #[test]
    fn the_service_section_is_held_to_pipelines_extensions_and_levels() {
        let telemetry = VALID.replace(
            "      level: warn\n",
            "      level: warn\n      output_paths: [/tmp/collector.log]\n",
        );
        assert_eq!(
            paths(&telemetry),
            vec!["service.telemetry.logs".to_string()]
        );
        let unknown = VALID.replace(
            "    metrics:\n      receivers",
            "    metric:\n      receivers",
        );
        assert_eq!(
            problems(&unknown),
            vec![(
                "service.pipelines.metric".to_string(),
                "A pipeline is named after what it carries: traces, metrics, logs, profiles."
                    .to_string()
            )]
        );
        let undefined = VALID.replace("receivers: [hostmetrics]", "receivers: [hostmetrics, otlp]");
        assert_eq!(
            problems(&undefined),
            vec![(
                "service.pipelines.metrics.receivers[1]".to_string(),
                "otlp is not defined under receivers or connectors.".to_string()
            )]
        );
        let no_exporter = VALID
            .replace(
                "      exporters: [otlphttp]\n",
                "      exporters: [debug]\n",
            )
            .replace(
                "exporters:\n  otlphttp:",
                "exporters:\n  debug: {}\n  otlphttp:",
            );
        assert_eq!(
            problems(&no_exporter),
            vec![(
                "service.pipelines".to_string(),
                "No pipeline sends to OneUptime: add the otlphttp exporter to at least one."
                    .to_string()
            )]
        );
        let no_service = "receivers:\n  otlp: {}\n";
        assert_eq!(
            problems(no_service),
            vec![(
                "service".to_string(),
                "The config needs a service section with its pipelines.".to_string()
            )]
        );
        let section = "receivers: [otlp]\nservice: {}\nextras: 1\n";
        assert_eq!(
            paths(section),
            vec!["extras".to_string(), "receivers".to_string(),]
        );
    }

    #[test]
    fn a_config_nested_too_deeply_is_refused_without_reading_past_it() {
        let mut text = String::from("receivers:\n  otlp:\n    a: ");
        text.push_str(&"[".repeat(40));
        text.push_str(&"]".repeat(40));
        text.push('\n');
        // The walk stops at depth 33: the root is 0, `a` is 3.
        let deepest = format!("receivers.otlp.a{}", "[0]".repeat(30));
        assert_eq!(
            problems(&text),
            vec![
                (
                    "service".to_string(),
                    "The config needs a service section with its pipelines.".to_string()
                ),
                (
                    deepest,
                    "This config nests settings too deeply to check.".to_string()
                ),
            ]
        );
        // Nesting far past it, by indentation, is read without a deep tree.
        let deep: String = (0..20_000).map(|_| "- ").collect::<String>() + "x\n";
        let wrapped = format!("receivers:\n  otlp:\n    a:\n{}", deep);
        assert!(!problems(&wrapped).is_empty());
    }

    #[test]
    fn references_are_found_as_the_collector_finds_them() {
        let found = find_config_references("a $$b ${env:C} $D_1 $9 ${unclosed");
        assert_eq!(
            found,
            vec![
                ConfigReference {
                    body: "env:C".to_string(),
                    is_braced: true
                },
                ConfigReference {
                    body: "D_1".to_string(),
                    is_braced: false
                },
                ConfigReference {
                    body: "unclosed".to_string(),
                    is_braced: true
                },
            ]
        );
        let env = |body: &str| {
            referenced_environment_variable(&ConfigReference {
                body: body.to_string(),
                is_braced: true,
            })
            .map(str::to_string)
        };
        assert_eq!(env("env:NAME").as_deref(), Some("NAME"));
        assert_eq!(env("NAME:-x").as_deref(), Some("NAME"));
        assert_eq!(env("env:NAME:-x").as_deref(), Some("NAME"));
        assert_eq!(env("file:/etc/passwd"), None);
        assert_eq!(env("s3:bucket/key"), None);
        assert_eq!(env("env:NAME:-$OTHER"), None);
        assert_eq!(env("env:1NAME"), None);
    }

    #[test]
    fn many_problems_are_described_five_at_a_time() {
        let problems: Vec<ConfigProblem> = (0..7)
            .map(|i| ConfigProblem {
                path: if i == 0 {
                    String::new()
                } else {
                    format!("p{i}")
                },
                message: format!("m{i}."),
            })
            .collect();
        assert_eq!(
            describe_config_problems(&problems, 5),
            "m0. p1: m1. p2: m2. p3: m3. p4: m4. and 2 more problems."
        );
        assert_eq!(
            describe_config_problems(&problems[..6], 5),
            "m0. p1: m1. p2: m2. p3: m3. p4: m4. and 1 more problem."
        );
    }

    #[test]
    fn a_pipeline_list_of_numbers_names_no_component() {
        let numbers = VALID.replace("processors: [batch]", "processors: [1]");
        assert_eq!(
            problems(&numbers),
            vec![(
                "service.pipelines.metrics.processors[0]".to_string(),
                "This must be a component name.".to_string()
            )]
        );
    }
}
