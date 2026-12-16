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
use super::{
    HOST_COLLECTOR_CONFIG_MAX_BYTES, HOST_COLLECTOR_EXPORTER_ENDPOINT,
    HOST_COLLECTOR_INGESTION_KEY_ENV, HOST_COLLECTOR_INGESTION_KEY_REFERENCE,
};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use yaml_rust2::parser::{Event, Parser, Tag};
use yaml_rust2::scanner::{Marker, TScalarStyle};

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
const TOKEN_HEADER: &str = "x-oneuptime-token";
/// How deep and how big a config may be. A collector config is a few levels deep and a few
/// hundred nodes; these bound the walk for anything else.
const MAX_DEPTH: usize = 32;
const MAX_NODES: usize = 50_000;

const REFERENCE_MESSAGE: &str = "The only ${...} a config OneUptime sends may use is ${env:NAME}. Files, addresses and secret stores are read on every host and are not allowed.";

/// A node of the config as js-yaml's core schema loads it. Maps and lists reached through
/// an alias are the same `Rc`, as js-yaml hands back the same object.
#[derive(Debug)]
enum Node {
    Null,
    Str(String),
    /// A boolean or a number: neither a string nor null.
    Other,
    Seq(Vec<Rc<Node>>),
    Map(Vec<(String, Rc<Node>)>),
    /// A map or list nested past what the walk reads, left out of the tree: the walk stops
    /// at the first node past [`MAX_DEPTH`], before it would read this.
    TooDeep,
}

impl Node {
    fn is_map(&self) -> bool {
        matches!(self, Node::Map(_))
    }

    fn is_null(&self) -> bool {
        matches!(self, Node::Null)
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Node::Str(text) => Some(text),
            _ => None,
        }
    }

    fn entries(&self) -> &[(String, Rc<Node>)] {
        match self {
            Node::Map(entries) => entries,
            _ => &[],
        }
    }

    /// `map[key]`: `None` when the map has no such key (JavaScript's `undefined`).
    fn get(&self, key: &str) -> Option<&Node> {
        self.entries()
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_ref())
    }
}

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

    let document = match load_core_yaml(text) {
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
        if depth > MAX_DEPTH || matches!(node.as_ref(), Node::TooDeep) {
            self.has_stopped_walking = true;
            self.add(path, "This config nests settings too deeply to check.");
            return;
        }

        self.visit(node, path, depth, at);

        if !matches!(node.as_ref(), Node::Seq(_) | Node::Map(_)) {
            return;
        }
        if !self.seen.insert(Rc::as_ptr(node)) {
            self.add(
                path,
                "YAML anchors and aliases are not supported. Write the settings out in full.",
            );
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
            }
        }
    }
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
    for setting in OTLP_HTTP_FORBIDDEN_SETTINGS {
        if settings.get(setting).is_some() {
            checker.add(
                &join_path(path, setting),
                "This setting would send data somewhere else, and is not allowed.",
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

// ---------------------------------------------------------------------------------------
// Reading the YAML as js-yaml's CORE_SCHEMA reads it.
// ---------------------------------------------------------------------------------------

const CORE_TAG_PREFIX: &str = "tag:yaml.org,2002:";

/// What a tag asks a node to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagKind {
    /// No tag: resolved from the scalar's text.
    Implicit,
    /// `!`: a string, unresolved.
    NonSpecific,
    Str,
    Int,
    Float,
    Bool,
    Null,
    Seq,
    Map,
}

fn tag_kind(tag: Option<&Tag>) -> Result<TagKind, String> {
    let Some(tag) = tag else {
        return Ok(TagKind::Implicit);
    };
    let full = format!("{}{}", tag.handle, tag.suffix);
    if full == "!" {
        return Ok(TagKind::NonSpecific);
    }
    let kind = match full.strip_prefix(CORE_TAG_PREFIX) {
        Some("str") => TagKind::Str,
        Some("int") => TagKind::Int,
        Some("float") => TagKind::Float,
        Some("bool") => TagKind::Bool,
        Some("null") => TagKind::Null,
        Some("seq") => TagKind::Seq,
        Some("map") => TagKind::Map,
        _ => return Err(format!("unknown tag !<{full}>")),
    };
    Ok(kind)
}

fn is_core_null(text: &str) -> bool {
    matches!(text, "" | "~" | "null" | "Null" | "NULL")
}

fn is_core_bool(text: &str) -> bool {
    matches!(text, "true" | "True" | "TRUE" | "false" | "False" | "FALSE")
}

/// js-yaml's `resolveYamlInteger`: decimal, `0b`, `0x` and `0o`, with `_` between digits.
fn is_core_int(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    if matches!(bytes.first(), Some(b'-' | b'+')) {
        index = 1;
    }
    let Some(&first) = bytes.get(index) else {
        return false;
    };
    let digits_of = |from: usize, is_digit: &dyn Fn(u8) -> bool| -> bool {
        let rest = bytes.get(from..).unwrap_or_default();
        let has_digits = rest.iter().any(|b| *b != b'_');
        has_digits && rest.iter().all(|b| *b == b'_' || is_digit(*b)) && rest.last() != Some(&b'_')
    };
    if first == b'0' {
        if index + 1 == bytes.len() {
            return true;
        }
        match bytes.get(index + 1) {
            Some(b'b') => return digits_of(index + 2, &|b| b == b'0' || b == b'1'),
            Some(b'x') => return digits_of(index + 2, &|b| b.is_ascii_hexdigit()),
            Some(b'o') => return digits_of(index + 2, &|b| (b'0'..=b'7').contains(&b)),
            _ => index += 1,
        }
    }
    if bytes.get(index) == Some(&b'_') {
        return false;
    }
    digits_of(index, &|b| b.is_ascii_digit())
}

/// js-yaml's `resolveYamlFloat`.
fn is_core_float(text: &str) -> bool {
    if text.ends_with('_') {
        return false;
    }
    if matches!(
        text,
        ".inf"
            | ".Inf"
            | ".INF"
            | "+.inf"
            | "+.Inf"
            | "+.INF"
            | "-.inf"
            | "-.Inf"
            | "-.INF"
            | ".nan"
            | ".NaN"
            | ".NAN"
    ) {
        return true;
    }
    let bytes = text.as_bytes();
    let mut index = 0;
    let digits = |from: &mut usize, allow_underscore: bool| -> usize {
        let start = *from;
        while bytes
            .get(*from)
            .is_some_and(|b| b.is_ascii_digit() || (allow_underscore && *b == b'_'))
        {
            *from += 1;
        }
        *from - start
    };
    let exponent = |from: &mut usize| -> bool {
        if !matches!(bytes.get(*from), Some(b'e' | b'E')) {
            return true;
        }
        *from += 1;
        if matches!(bytes.get(*from), Some(b'-' | b'+')) {
            *from += 1;
        }
        digits(from, false) > 0
    };
    // \.[0-9_]+([eE][-+]?[0-9]+)?
    if bytes.first() == Some(&b'.') {
        index = 1;
        return digits(&mut index, true) > 0 && exponent(&mut index) && index == bytes.len();
    }
    // [-+]?[0-9][0-9_]*(\.[0-9_]*)?([eE][-+]?[0-9]+)?
    if matches!(bytes.first(), Some(b'-' | b'+')) {
        index = 1;
    }
    if !bytes.get(index).is_some_and(u8::is_ascii_digit) {
        return false;
    }
    digits(&mut index, true);
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        digits(&mut index, true);
    }
    exponent(&mut index) && index == bytes.len()
}

/// A scalar as the core schema resolves it, and the text a key made of it reads as.
fn resolve_scalar(
    text: String,
    style: TScalarStyle,
    tag: TagKind,
) -> Result<(Node, String), String> {
    let plain = style == TScalarStyle::Plain;
    // A node with only a tag or an anchor arrives as an empty plain scalar: it has no content,
    // which js-yaml hands its tag as `null`.
    let empty = plain && text.is_empty();
    let node = match tag {
        TagKind::NonSpecific if empty => Node::Null,
        TagKind::Str | TagKind::NonSpecific => Node::Str(text.clone()),
        TagKind::Implicit if !plain => Node::Str(text.clone()),
        TagKind::Implicit => {
            if is_core_null(&text) {
                Node::Null
            } else if is_core_bool(&text) || is_core_int(&text) || is_core_float(&text) {
                Node::Other
            } else {
                Node::Str(text.clone())
            }
        }
        TagKind::Null if empty || matches!(text.as_str(), "~" | "null" | "Null" | "NULL") => {
            Node::Null
        }
        TagKind::Bool if is_core_bool(&text) => Node::Other,
        TagKind::Int if is_core_int(&text) => Node::Other,
        TagKind::Float if is_core_float(&text) || is_core_int(&text) => Node::Other,
        TagKind::Seq if empty => Node::Seq(Vec::new()),
        TagKind::Map if empty => Node::Map(Vec::new()),
        TagKind::Seq | TagKind::Map => {
            return Err("a scalar cannot carry a collection's tag".to_string());
        }
        _ => {
            return Err(format!(
                "cannot resolve the value {text:?} with its explicit tag"
            ))
        }
    };
    let key = match &node {
        Node::Null => "null".to_string(),
        Node::Other if is_core_bool(&text) => text.to_lowercase(),
        _ => text,
    };
    Ok((node, key))
}

/// A map or list being read, with what it has so far.
#[derive(Debug)]
enum Frame {
    Seq {
        anchor: usize,
        items: Vec<Rc<Node>>,
    },
    Map {
        anchor: usize,
        entries: Vec<(String, Rc<Node>)>,
        keys: HashSet<String>,
        /// The key read, waiting for its value.
        key: Option<String>,
    },
    /// A map or list past the depth the walk reads: its events are read and dropped.
    Skipped {
        anchor: usize,
    },
}

/// js-yaml's `PATTERN_NON_PRINTABLE`, for text that has no lone surrogates.
fn is_non_printable(ch: char) -> bool {
    matches!(
        ch,
        '\u{0}'..='\u{8}'
            | '\u{b}'
            | '\u{c}'
            | '\u{e}'..='\u{1f}'
            | '\u{7f}'..='\u{84}'
            | '\u{86}'..='\u{9f}'
            | '\u{fffe}'
            | '\u{ffff}'
    )
}

/// `(line:column)` of the byte at `index`.
fn position_of(text: &str, index: usize) -> String {
    let before = &text[..index];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .count()
        + 1;
    format!("({line}:{column})")
}

fn at(mark: &Marker) -> String {
    format!("({}:{})", mark.line(), mark.col() + 1)
}

/// The single document of `text` as js-yaml's `load` with `CORE_SCHEMA` reads it, or `None`
/// for an empty stream; the reason it is not valid YAML otherwise.
fn load_core_yaml(text: &str) -> Result<Option<Rc<Node>>, String> {
    // js-yaml drops a leading byte order mark, refuses a null byte anywhere, and refuses the
    // characters YAML does not print (js-yaml in a scalar's text; here anywhere).
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Some(index) = text.find('\0') {
        return Err(format!(
            "null byte is not allowed in input {}",
            position_of(text, index)
        ));
    }
    if let Some(index) = text.find(is_non_printable) {
        return Err(format!(
            "the stream contains non-printable characters {}",
            position_of(text, index)
        ));
    }
    let mut parser = Parser::new_from_str(text);
    let mut stack: Vec<Frame> = Vec::new();
    let mut anchors: HashMap<usize, Rc<Node>> = HashMap::new();
    let mut root: Option<Rc<Node>> = None;
    let mut documents = 0usize;
    // Only scalars may be keys: whether the node just finished is one, and its key text.
    let mut scalar_key: Option<String>;

    loop {
        let (event, mark) = parser
            .next_token()
            .map_err(|err| format!("{} {}", err.info(), at(err.marker())))?;
        let is_sequence_start = matches!(event, Event::SequenceStart(..));
        let finished: Rc<Node>;
        let finished_anchor: usize;
        match event {
            Event::StreamStart | Event::Nothing | Event::DocumentEnd => continue,
            Event::StreamEnd => break,
            Event::DocumentStart => {
                documents += 1;
                if documents > 1 {
                    return Err(format!(
                        "expected a single document in the stream, but found more {}",
                        at(&mark)
                    ));
                }
                continue;
            }
            Event::SequenceStart(anchor, tag) | Event::MappingStart(anchor, tag) => {
                let is_seq = is_sequence_start;
                let kind = tag_kind(tag.as_ref()).map_err(|e| format!("{e} {}", at(&mark)))?;
                let fits = match kind {
                    TagKind::Implicit | TagKind::NonSpecific => true,
                    TagKind::Seq => is_seq,
                    TagKind::Map => !is_seq,
                    _ => false,
                };
                if !fits {
                    return Err(format!("unacceptable node kind for its tag {}", at(&mark)));
                }
                if let Some(Frame::Map { key: None, .. }) = stack.last() {
                    return Err(format!(
                        "a key must be a single value, not a map or a list {}",
                        at(&mark)
                    ));
                }
                let is_skipped = matches!(stack.last(), Some(Frame::Skipped { .. }));
                // The root is depth 0: a collection at MAX_DEPTH + 1 is never walked into.
                stack.push(if is_skipped || stack.len() > MAX_DEPTH {
                    Frame::Skipped { anchor }
                } else if is_seq {
                    Frame::Seq {
                        anchor,
                        items: Vec::new(),
                    }
                } else {
                    Frame::Map {
                        anchor,
                        entries: Vec::new(),
                        keys: HashSet::new(),
                        key: None,
                    }
                });
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => {
                let Some(frame) = stack.pop() else {
                    return Err(format!("unexpected end of a collection {}", at(&mark)));
                };
                let (node, anchor) = match frame {
                    Frame::Seq { anchor, items } => (Node::Seq(items), anchor),
                    Frame::Map {
                        anchor,
                        entries,
                        key,
                        ..
                    } => {
                        if key.is_some() {
                            return Err(format!("a key has no value {}", at(&mark)));
                        }
                        (Node::Map(entries), anchor)
                    }
                    Frame::Skipped { anchor } => (Node::TooDeep, anchor),
                };
                finished = Rc::new(node);
                finished_anchor = anchor;
                scalar_key = None;
            }
            Event::Scalar(text, style, anchor, tag) => {
                let kind = tag_kind(tag.as_ref()).map_err(|e| format!("{e} {}", at(&mark)))?;
                let (node, key) =
                    resolve_scalar(text, style, kind).map_err(|e| format!("{e} {}", at(&mark)))?;
                finished = Rc::new(node);
                finished_anchor = anchor;
                scalar_key = Some(key);
            }
            Event::Alias(anchor) => {
                let Some(node) = anchors.get(&anchor).cloned() else {
                    return Err(format!("unidentified alias {}", at(&mark)));
                };
                scalar_key = match node.as_ref() {
                    Node::Str(text) => Some(text.clone()),
                    Node::Null => Some("null".to_string()),
                    // A number or a boolean as a key, through an alias: refused below as js-yaml
                    // would read it under another name.
                    _ => None,
                };
                finished = node;
                finished_anchor = 0;
            }
        }

        if finished_anchor != 0 {
            anchors.insert(finished_anchor, Rc::clone(&finished));
        }

        match stack.last_mut() {
            None => root = Some(finished),
            Some(Frame::Skipped { .. }) => {}
            Some(Frame::Seq { items, .. }) => items.push(finished),
            Some(Frame::Map {
                entries, keys, key, ..
            }) => match key.take() {
                None => {
                    let Some(text) = scalar_key else {
                        return Err(format!(
                            "a key must be a single value, not a map or a list {}",
                            at(&mark)
                        ));
                    };
                    if !keys.insert(text.clone()) {
                        return Err(format!("duplicated mapping key {}", at(&mark)));
                    }
                    *key = Some(text);
                }
                Some(name) => entries.push((name, finished)),
            },
        }
    }

    Ok(root)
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
            "? [a, b]\n: c\n",
            "a: !!int abc\n",
            "a: !!str {b: c}\n",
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
            "collection_interval: $HOME and $$literal",
        );
        assert_eq!(problems(&bare), Vec::<(String, String)>::new());
        let with_default = VALID.replace(
            "collection_interval: 30s",
            "collection_interval: ${env:INTERVAL:-30s}",
        );
        assert_eq!(problems(&with_default), Vec::<(String, String)>::new());
        let nested_default = VALID.replace(
            "collection_interval: 30s",
            "collection_interval: ${env:INTERVAL:-${file:/x}}",
        );
        assert_eq!(paths(&nested_default).len(), 1);
        let unclosed = VALID.replace("collection_interval: 30s", "collection_interval: ${env:A");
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
    fn scalars_resolve_as_the_core_schema_resolves_them() {
        for text in ["0", "-12", "1_000", "0x1F", "0o17", "0b101", "012"] {
            assert!(is_core_int(text), "{text}");
        }
        for text in ["_1", "1_", "0x", "0b2", "abc", "", "+"] {
            assert!(!is_core_int(text), "{text}");
        }
        for text in ["1.5", "-1.5e3", ".5", ".inf", "-.Inf", ".NaN", "1e5", "3."] {
            assert!(is_core_float(text), "{text}");
        }
        for text in ["1.5.2", "e5", ".", "1e", "30s"] {
            assert!(!is_core_float(text), "{text}");
        }
        // A pipeline list of numbers names no component.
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
