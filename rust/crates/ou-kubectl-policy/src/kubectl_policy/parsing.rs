//! Kubectl argument parser, resource kind normalizer, and patch-body inspector.

use super::*;
use crate::js_json::{self, JsJson};
use std::collections::HashMap;

/// Whether JavaScript reads `c` as white space (`/\s/`, `trim()`): Unicode's,
/// without U+0085 and with U+FEFF.
pub(crate) fn is_js_space(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// JavaScript's `trim()`: its white space is Unicode's, without U+0085 and
/// with U+FEFF.
pub fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// `normalizeKubectlFlagName`: kubectl reads `_` in a flag name as `-`.
pub(crate) fn normalize_kubectl_flag_name(name: &str) -> String {
    name.replace('_', "-")
}

/// `isProtectedKubernetesNamespace`.
pub(super) fn is_protected_namespace(namespace: &str) -> bool {
    PROTECTED_KUBERNETES_NAMESPACES.contains(&js_trim(namespace).to_lowercase().as_str())
}

pub(super) fn lookup<'a, T: Copy>(table: &'a [(&'a str, T)], key: &str) -> Option<T> {
    table
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, value)| *value)
}

/// The argv split into words and flags (`ParsedArgs`).
pub(crate) struct ParsedArgs {
    pub(crate) positionals: Vec<String>,
    pub(crate) flags: HashMap<String, Vec<String>>,
    /// The first problem met.
    pub(crate) violation: Option<String>,
}

impl ParsedArgs {
    pub(super) fn has(&self, name: &str) -> bool {
        self.flags.contains_key(name)
    }

    pub(super) fn values(&self, name: &str) -> &[String] {
        self.flags.get(name).map_or(&[], Vec::as_slice)
    }

    pub(super) fn positional(&self, index: usize) -> &str {
        self.positionals.get(index).map_or("", String::as_str)
    }

    /// The first flag that has kubectl make other objects than the command
    /// names, if one is given.
    pub(crate) fn object_override_flag(&self) -> Option<&'static str> {
        OBJECT_OVERRIDE_FLAGS
            .iter()
            .copied()
            .find(|flag| self.has(flag))
    }
}

/// `lookupFlag`: a flag's arity, and why it may not be used at all.
pub(super) fn lookup_flag(name: &str, verb: Option<&str>) -> (FlagArity, Option<String>) {
    if let Some((_, _, arity)) = VERB_FLAG_OVERRIDES
        .iter()
        .find(|(overridden, flag, _)| Some(*overridden) == verb && *flag == name)
    {
        return (*arity, None);
    }
    if let Some((reason, _)) = DENIED_FLAG_GROUPS
        .iter()
        .find(|(_, flags)| flags.contains(&name))
    {
        return (
            FlagArity::Boolean,
            Some(format!("is not allowed: {reason}")),
        );
    }
    match lookup(KNOWN_FLAGS, name) {
        Some(arity) => (arity, None),
        None => (
            FlagArity::Boolean,
            Some("is not a kubectl flag OneUptime AI may use (an unknown flag could hide the verb or the resource behind its value, so it is refused rather than guessed)".to_string()),
        ),
    }
}

/// Keeps the first problem met.
pub(super) fn problem(violation: &mut Option<String>, text: String) {
    violation.get_or_insert(text);
}

pub(super) fn record(flags: &mut HashMap<String, Vec<String>>, name: &str, value: &str) {
    flags
        .entry(name.to_string())
        .or_default()
        .push(value.to_string());
}

/// `parseArgs`: the argv split exactly as kubectl's flag parser will split
/// it, recording the first problem and reading on.
pub(crate) fn parse_args(args: &[String]) -> ParsedArgs {
    let mut parsed = ParsedArgs {
        positionals: Vec::new(),
        flags: HashMap::new(),
        violation: None,
    };
    let mut verb: Option<String> = None;
    let mut subcommand: Option<String> = None;
    let mut after_double_dash = false;
    let mut index = 0;
    while index < args.len() {
        let token = args[index].as_str();
        let next = args.get(index + 1);
        index += 1;
        if after_double_dash || !token.starts_with('-') || token == "-" {
            parsed.positionals.push(token.to_string());
            if verb.is_none() {
                verb = Some(token.to_lowercase());
            } else if subcommand.is_none() {
                subcommand = Some(token.to_lowercase());
            }
            continue;
        }
        // The command kubectl runs is found once the words name the verb,
        // and its subcommand where it takes one; until then only the
        // global flags may come.
        let command_found = verb
            .as_deref()
            .is_some_and(|verb| !SUBCOMMAND_VERBS.contains(&verb) || subcommand.is_some());
        let ordering = |name: &str, shown: &str| -> Option<String> {
            if command_found || GLOBAL_FLAGS.contains(&name) {
                return None;
            }
            let after = match &verb {
                None => "the verb".to_string(),
                Some(verb) => format!("the kubectl {verb} subcommand"),
            };
            Some(format!("the {shown} flag must come after {after}: kubectl picks the command before it parses flags and would take the word after this flag as its value"))
        };
        if token == "--" {
            if !command_found {
                problem(
                    &mut parsed.violation,
                    "\"--\" must come after the verb".to_string(),
                );
            }
            after_double_dash = true;
            continue;
        }
        if let Some(body) = token.strip_prefix("--") {
            let (raw_name, inline) = match body.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (body, None),
            };
            let name = normalize_kubectl_flag_name(raw_name);
            if name.is_empty() || name.starts_with('-') {
                problem(
                    &mut parsed.violation,
                    format!("\"{token}\" is not valid flag syntax"),
                );
                continue;
            }
            let (arity, refusal) = lookup_flag(&name, verb.as_deref());
            match (refusal, ordering(&name, &format!("--{raw_name}"))) {
                (Some(refusal), _) => problem(
                    &mut parsed.violation,
                    format!("the --{raw_name} flag {refusal}"),
                ),
                (None, Some(ordering)) => problem(&mut parsed.violation, ordering),
                (None, None) => {}
            }
            match (inline, next) {
                (Some(value), _) => record(&mut parsed.flags, &name, value),
                (None, Some(value)) if arity == FlagArity::Value => {
                    record(&mut parsed.flags, &name, value);
                    index += 1;
                }
                (None, _) => record(&mut parsed.flags, &name, ""),
            }
            continue;
        }
        // "-abc": a cluster of short flags, read letter by letter.
        let mut rest = &token[1..];
        while let Some(letter) = rest.chars().next() {
            let after_letter = &rest[letter.len_utf8()..];
            let letter_text = letter.to_string();
            let (arity, refusal) = lookup_flag(&letter_text, verb.as_deref());
            let single = format!("-{letter}");
            let place = if token == single || token.starts_with(&format!("-{letter}=")) {
                String::new()
            } else {
                format!(" (in \"{token}\")")
            };
            match (refusal, ordering(&letter_text, &format!("{single}{place}"))) {
                (Some(refusal), _) => problem(
                    &mut parsed.violation,
                    format!("the {single} flag{place} {refusal}"),
                ),
                (None, Some(ordering)) => problem(&mut parsed.violation, ordering),
                (None, None) => {}
            }
            // "-n=web"
            if let Some(value) = after_letter.strip_prefix('=') {
                record(&mut parsed.flags, &letter_text, value);
                break;
            }
            // A boolean (or optional-value) letter: the next letter is
            // another flag.
            if arity != FlagArity::Value {
                record(&mut parsed.flags, &letter_text, "");
                rest = after_letter;
                continue;
            }
            // "-nweb", "-n web", or "-n" last.
            if !after_letter.is_empty() {
                record(&mut parsed.flags, &letter_text, after_letter);
            } else if let Some(value) = next {
                record(&mut parsed.flags, &letter_text, value);
                index += 1;
            } else {
                record(&mut parsed.flags, &letter_text, "");
            }
            break;
        }
    }
    parsed
}

/// `renderDisplayCommand`: the argv as a shell would read it, after
/// "kubectl".
pub fn render_display_command(args: &[String]) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    std::iter::once("kubectl".to_string())
        .chain(args.iter().map(|arg| {
            if arg.is_empty() {
                "''".to_string()
            } else if arg.chars().all(safe) {
                arg.clone()
            } else {
                format!("'{}'", arg.replace('\'', "'\\''"))
            }
        }))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `findStreamingFlag`: a flag that streams until kubectl is killed, unless
/// switched off.
pub(super) fn find_streaming_flag(parsed: &ParsedArgs) -> Option<String> {
    STREAMING_FLAGS.iter().find_map(|name| {
        parsed.values(name).iter().find(|value| *value != "false").map(|_| {
            let shown = if name.len() == 1 {
                format!("-{name}")
            } else {
                format!("--{name}")
            };
            format!("the {shown} flag streams until kubectl is killed; OneUptime AI reads a bounded snapshot ({shown}=false is fine)")
        })
    })
}

/// `findOutputFormatProblem`: every -o/--output value must be an inline
/// format kubectl prints itself.
pub(super) fn find_output_format_problem(parsed: &ParsedArgs) -> Option<String> {
    for value in parsed.values("o").iter().chain(parsed.values("output")) {
        let lower = value.to_lowercase();
        let (format, has_argument) = match lower.split_once('=') {
            Some((format, _)) => (format, true),
            None => (lower.as_str(), false),
        };
        if FILE_OUTPUT_FORMATS.contains(&format) {
            return Some(format!("the output format \"{value}\" makes kubectl read a file on the Runner and echo it; write the template inline (-o jsonpath=..., -o go-template=..., -o custom-columns=...)"));
        }
        if OUTPUT_FORMATS_WITH_ARGUMENT.contains(&format) {
            if !has_argument {
                return Some(format!("the output format \"{value}\" needs its template inline: -o {format}=... (--template is not allowed)"));
            }
            continue;
        }
        if has_argument || !OUTPUT_FORMATS.contains(&format) {
            return Some(format!("the output format \"{value}\" is not one OneUptime AI may use (json, yaml, name, wide, jsonpath=..., go-template=..., custom-columns=...)"));
        }
    }
    None
}

/// The objects an argv names (`NamedKinds`).
pub(crate) struct NamedKinds {
    /// The kinds, normalized, without repeats, in the order first named.
    pub(super) kinds: Vec<String>,
    /// The kinds as written.
    pub(super) raw_kinds: Vec<String>,
    pub(super) named_count: usize,
    pub(super) names: Vec<String>,
}

impl NamedKinds {
    pub(super) fn has(&self, kind: &str) -> bool {
        self.kinds.iter().any(|named| named == kind)
    }

    /// The kind as written and the name of the one object named, when there
    /// is just one (`isOneNamedObject`).
    pub(crate) fn only_object(&self) -> Option<(&str, &str)> {
        match (&self.raw_kinds[..], &self.names[..], self.named_count) {
            ([kind], [name], 1) if !kind.is_empty() && !name.is_empty() => Some((kind, name)),
            _ => None,
        }
    }

    /// `isOneNamedObject`.
    pub(super) fn is_one_named_object(&self) -> bool {
        self.named_count == 1 && self.raw_kinds.len() == 1
    }

    /// `everyBuiltinKindIn`.
    pub(super) fn every_builtin_kind_in(&self, allowed: &[&str]) -> bool {
        !self.raw_kinds.is_empty()
            && self
                .raw_kinds
                .iter()
                .all(|raw| builtin_kind(raw).is_some_and(|kind| allowed.contains(&kind)))
    }

    /// `namesBuiltinNode`.
    pub(super) fn names_builtin_node(&self) -> bool {
        self.raw_kinds
            .iter()
            .any(|raw| builtin_kind(raw) == Some("node"))
    }
}

/// `lowercaseKind`: a kind in the letters that kubectl reads it in. Go lowers each letter on its
/// own, so U+0130 is an "i" to it, without the dot that [`str::to_lowercase`] keeps.
pub(crate) fn lowercase_kind(written: &str) -> String {
    written
        .chars()
        .filter_map(|letter| letter.to_lowercase().next())
        .collect()
}

/// `normalizeKind`: a written kind's head, through the aliases.
pub(crate) fn normalize_kind(token: &str) -> String {
    let lower = lowercase_kind(token);
    let head = lower
        .split('.')
        .next()
        .filter(|head| !head.is_empty())
        .unwrap_or(&lower);
    lookup(KIND_ALIASES, head).map_or_else(|| head.to_string(), str::to_string)
}

/// `builtinKind`: the built-in kind a written kind names (`TYPE`,
/// `TYPE.GROUP` or `TYPE.VERSION.GROUP`), if it names one.
pub(super) fn builtin_kind(token: &str) -> Option<&'static str> {
    let lower = lowercase_kind(token);
    let parts: Vec<&str> = lower.split('.').collect();
    let kind = lookup(KIND_ALIASES, parts[0])?;
    let group = lookup(BUILTIN_KIND_GROUPS, kind)?;
    let names_group = |from: usize| {
        parts
            .get(from..)
            .is_some_and(|rest| rest.join(".") == group)
    };
    (parts.len() == 1 || names_group(1) || (parts.len() >= 3 && names_group(2))).then_some(kind)
}

/// `namesOnlyNodes`.
pub(super) fn names_only_nodes(tokens: &[String]) -> bool {
    tokens.iter().all(|token| match token.split_once('/') {
        None => true,
        Some((kind, _)) => builtin_kind(kind) == Some("node"),
    })
}

/// `namedKinds`.
pub(super) fn named_kinds(tokens: &[String]) -> NamedKinds {
    let mut targets = NamedKinds {
        kinds: Vec::new(),
        raw_kinds: Vec::new(),
        named_count: 0,
        names: Vec::new(),
    };
    let add_kind = |targets: &mut NamedKinds, raw: &str| {
        targets.raw_kinds.push(raw.to_string());
        let kind = normalize_kind(raw);
        if !targets.has(&kind) {
            targets.kinds.push(kind);
        }
    };
    for (index, token) in tokens.iter().enumerate() {
        if let Some((kind, name)) = token.split_once('/') {
            add_kind(&mut targets, kind);
            targets.names.push(name.to_string());
            targets.named_count += 1;
        } else if index == 0 {
            for part in token.split(',') {
                add_kind(&mut targets, part);
            }
        } else {
            targets.names.push(token.clone());
            targets.named_count += 1;
        }
    }
    targets
}

/// `readsObjectsThenPairs`: verbs whose objects are followed by KEY=VALUE
/// pairs.
fn reads_objects_then_pairs(verb: &str, subcommand: &str) -> bool {
    matches!(verb, "label" | "annotate" | "taint")
        || (verb == "set" && matches!(subcommand, "image" | "env"))
}

/// `isUpdateWord`: whether such a verb reads a word as an update, KEY=VALUE or KEY-. A word that
/// starts with `=` names an object, and so does a lone `-`, but for `set env`, which reads the
/// variables from its standard input there. kubectl goes on after an object that it does not find.
fn is_update_word(verb: &str, subcommand: &str, word: &str) -> bool {
    word.find('=').is_some_and(|at| at > 0)
        || (word.ends_with('-') && (word != "-" || (verb == "set" && subcommand == "env")))
}

/// `objectTokens`: the words that name objects.
pub(crate) fn object_tokens(verb: &str, positionals: &[String]) -> Vec<String> {
    let start = if matches!(verb, "rollout" | "set") {
        2
    } else {
        1
    };
    let words = positionals.get(start..).unwrap_or_default();
    let subcommand = positionals
        .get(1)
        .map_or(String::new(), |word| word.to_lowercase());
    if !reads_objects_then_pairs(verb, &subcommand) {
        return words.to_vec();
    }
    words
        .iter()
        .take_while(|token| !is_update_word(verb, &subcommand, token))
        .cloned()
        .collect()
}

/// `commandTargets`.
pub(crate) fn command_targets(verb: &str, positionals: &[String]) -> NamedKinds {
    if verb == "delete" {
        return named_kinds(positionals.get(1..).unwrap_or_default());
    }
    if OBJECT_VERBS.contains(&verb) {
        named_kinds(&object_tokens(verb, positionals))
    } else {
        named_kinds(&[])
    }
}

/// `describeAlwaysHumanWrite`.
pub(super) fn describe_always_human_write(
    verb: &str,
    targets: &NamedKinds,
) -> Option<&'static str> {
    lookup(ALWAYS_HUMAN_VERB_REASONS, verb).or_else(|| {
        (verb == "patch" && targets.names_builtin_node()).then_some(NODE_PATCH_ALWAYS_HUMAN_REASON)
    })
}

/// `labelKeys`: the keys a label or annotate command sets or removes.
pub(super) fn label_keys(verb: &str, positionals: &[String]) -> Vec<String> {
    let start = 1 + object_tokens(verb, positionals).len();
    positionals
        .get(start..)
        .unwrap_or_default()
        .iter()
        .filter_map(|token| match token.split_once('=') {
            Some((key, _)) => Some(key.to_string()),
            None => token.strip_suffix('-').map(str::to_string),
        })
        .collect()
}

pub(super) fn key_domain(key: &str) -> String {
    key.split_once('/')
        .map_or(String::new(), |(domain, _)| domain.to_lowercase())
}

pub(super) fn is_domain_or_subdomain(domain: &str, of: &str) -> bool {
    domain == of || domain.ends_with(&format!(".{of}"))
}

pub(super) fn is_reserved_key(key: &str) -> bool {
    let domain = key_domain(key);
    !domain.is_empty()
        && RESERVED_KEY_DOMAINS
            .iter()
            .any(|reserved| is_domain_or_subdomain(&domain, reserved))
}

pub(super) fn is_pod_security_key(key: &str) -> bool {
    is_domain_or_subdomain(&key_domain(key), POD_SECURITY_KEY_DOMAIN)
}

pub(super) fn is_app_armor_annotation_key(key: &str) -> bool {
    is_domain_or_subdomain(&key_domain(key), APPARMOR_ANNOTATION_KEY_DOMAIN)
}

pub(super) fn is_rbac_aggregation_key(key: &str) -> bool {
    key.to_lowercase().starts_with(RBAC_AGGREGATION_KEY_PREFIX)
}

/// The patch types a patch is read as (`PatchType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PatchType {
    Strategic,
    Merge,
    Json,
}

/// `readPatchTypes`: an unknown type could be any of them.
pub(super) fn read_patch_types(values: &[String]) -> Vec<PatchType> {
    let all = [PatchType::Strategic, PatchType::Merge, PatchType::Json];
    if values.is_empty() {
        return vec![PatchType::Strategic];
    }
    let mut types = Vec::new();
    for value in values {
        let named: &[PatchType] = match js_trim(value).to_lowercase().as_str() {
            "strategic" => &all[0..1],
            "merge" => &all[1..2],
            "json" => &all[2..3],
            _ => &all,
        };
        for patch_type in named {
            if !types.contains(patch_type) {
                types.push(*patch_type);
            }
        }
    }
    types
}

/// Where a key path stands in a pod template (`PodSpecPathStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PodSpecPathStep {
    PodSpecOrAbove,
    ContainerList,
    Container,
    EnvList,
    EnvEntry,
    ValueFrom,
}

/// `LIST_ELEMENT_STEPS`: what an element of a list step is.
pub(super) fn list_element_step(step: PodSpecPathStep) -> Option<PodSpecPathStep> {
    match step {
        PodSpecPathStep::ContainerList => Some(PodSpecPathStep::Container),
        PodSpecPathStep::EnvList => Some(PodSpecPathStep::EnvEntry),
        _ => None,
    }
}

/// `nextPodSpecPathStep` (`POD_SPEC_PATH_STEPS`).
pub(super) fn next_pod_spec_path_step(step: PodSpecPathStep, key: &str) -> Option<PodSpecPathStep> {
    if let Some(element) = list_element_step(step) {
        return Some(element);
    }
    match (step, key.to_lowercase().as_str()) {
        (PodSpecPathStep::PodSpecOrAbove, "spec" | "template" | "jobtemplate") => {
            Some(PodSpecPathStep::PodSpecOrAbove)
        }
        (PodSpecPathStep::PodSpecOrAbove, "containers") => Some(PodSpecPathStep::ContainerList),
        (PodSpecPathStep::Container, "env") => Some(PodSpecPathStep::EnvList),
        (PodSpecPathStep::EnvEntry, "valuefrom") => Some(PodSpecPathStep::ValueFrom),
        _ => None,
    }
}

/// `decodeJsonPointerSegment`.
pub(super) fn decode_json_pointer_segment(segment: &str) -> String {
    segment.replace("~1", "/").replace("~0", "~")
}

/// `describePodSpecPath`.
pub(super) fn describe_pod_spec_path(segments: &[String]) -> String {
    if segments.is_empty() {
        "the whole object".to_string()
    } else {
        format!("/{}", segments.join("/"))
    }
}

/// `findPatchBodyProblem`: why a patch body may not be applied.
pub(super) fn find_patch_body_problem(
    body: &str,
    patch_types: &[PatchType],
    is_of_namespace: bool,
) -> Option<String> {
    // A value at depth 65 already makes the body too deep.
    let Some(parsed) = js_json::parse(body, MAX_PATCH_BODY_DEPTH + 1) else {
        return Some("kubectl patch with a body that is not JSON is never allowed for OneUptime AI: kubectl reads any other body as YAML, whose tags, anchors and merge keys can spell a field name that appears nowhere in the text (write the patch body as JSON, e.g. -p '{\"spec\":{\"replicas\":3}}')".to_string());
    };
    match find_forbidden_json_field(&parsed, "") {
        Some(ForbiddenField::TooDeep) => Some(format!("kubectl patch with a body nested more than {MAX_PATCH_BODY_DEPTH} levels deep is never allowed for OneUptime AI (no fix needs one)")),
        Some(ForbiddenField::Named(field)) if is_pod_security_key(&field) => Some(format!("kubectl patch of {field} is never allowed for OneUptime AI: Pod Security Admission reads these labels to decide whether privileged pods may run in a namespace")),
        Some(ForbiddenField::Named(field)) => Some(format!("kubectl patch that touches {field} is never allowed for OneUptime AI: it changes which identity, privileges, host access, Secrets or program a pod runs with (patch other fields, or use set image / set env / set resources)")),
        None => find_pod_spec_replacement(&parsed, patch_types).or_else(|| {
            (is_of_namespace && replaces_all_labels(&parsed)).then(|| "kubectl patch that replaces or removes the labels of a Namespace as a whole is never allowed for OneUptime AI: it drops Pod Security Admission's labels, which decide whether privileged pods may run there, without naming any of them (name the label to change, or use kubectl label)".to_string())
        }),
    }
}

/// What `findForbiddenJsonField` finds.
pub(super) enum ForbiddenField {
    Named(String),
    /// `PATCH_BODY_TOO_DEEP`.
    TooDeep,
}

/// `forbiddenFieldInName`.
pub(super) fn forbidden_field_in_name(name: &str, parent_key: &str) -> Option<String> {
    if POD_SECURITY_PATCH_KEYS.contains(&name.to_lowercase().as_str())
        || is_pod_security_key(name)
        || is_app_armor_annotation_key(name)
    {
        return Some(name.to_string());
    }
    (name.to_lowercase() == "host"
        && HOST_FIELD_HANDLER_KEYS.contains(&parent_key.to_lowercase().as_str()))
    .then(|| format!("{parent_key}.{name}"))
}

/// `jsonPointerSegments`.
pub(super) fn json_pointer_segments(pointer: &str) -> Vec<String> {
    pointer
        .split('/')
        .map(decode_json_pointer_segment)
        .collect()
}

/// `forbiddenFieldInPath`.
pub(super) fn forbidden_field_in_path(path: &str) -> Option<String> {
    let segments = json_pointer_segments(path);
    segments.iter().enumerate().find_map(|(index, segment)| {
        let parent = if index > 0 {
            segments[index - 1].as_str()
        } else {
            ""
        };
        forbidden_field_in_name(segment, parent)
    })
}

/// `fieldOfPatchKey`: the field that a key of a patch body is about. The directive
/// `$deleteFromPrimitiveList/httpGet` names it after the slash, and a map in it is merged into
/// that field.
fn field_of_patch_key(key: &str) -> &str {
    match key.split_once('/') {
        Some((_, field)) if key.starts_with('$') => field,
        _ => key,
    }
}

/// `findForbiddenJsonField`: the first field, depth first, that a patch may
/// never touch; or that the body nests too deep to read. Values the reader
/// did not keep ([`JsJson::Deep`]) are the ones nested too deep.
pub(super) fn find_forbidden_json_field(
    value: &JsJson,
    parent_key: &str,
) -> Option<ForbiddenField> {
    match value {
        JsJson::Deep => Some(ForbiddenField::TooDeep),
        JsJson::Array(items) => items
            .iter()
            .find_map(|item| find_forbidden_json_field(item, "")),
        JsJson::Object(entries) => {
            let is_operation = entries.iter().any(|(key, _)| key == "op");
            let operation_value_parent = entries
                .iter()
                .find(|(key, _)| key == "path")
                .and_then(|(_, path)| match (is_operation, path) {
                    (true, JsJson::String(path)) => json_pointer_segments(path).pop(),
                    _ => None,
                })
                .unwrap_or_default();
            for (key, child) in entries {
                let field = field_of_patch_key(key);
                let found = forbidden_field_in_name(key, parent_key)
                    .or_else(|| forbidden_field_in_name(field, parent_key))
                    .or_else(|| match child {
                        JsJson::String(path)
                            if is_operation && (key == "path" || key == "from") =>
                        {
                            forbidden_field_in_path(path)
                        }
                        _ => None,
                    })
                    .map(ForbiddenField::Named)
                    .or_else(|| {
                        let parent = if is_operation && key == "value" {
                            operation_value_parent.as_str()
                        } else {
                            field
                        };
                        find_forbidden_json_field(child, parent)
                    });
                if found.is_some() {
                    return found;
                }
            }
            None
        }
        _ => None,
    }
}

/// `findPodSpecReplacement`: a patch that replaces or removes a pod spec, a
/// container or what holds them.
pub(super) fn find_pod_spec_replacement(
    parsed: &JsJson,
    patch_types: &[PatchType],
) -> Option<String> {
    match parsed {
        JsJson::Array(operations) => operations.iter().find_map(|operation| match operation {
            JsJson::Object(operation) => find_json_patch_replacement(operation),
            _ => None,
        }),
        JsJson::Object(map) => {
            find_object_patch_replacement(map, PodSpecPathStep::PodSpecOrAbove, &[], patch_types)
        }
        _ => None,
    }
}

/// `findObjectPatchReplacement` for a strategic-merge or merge patch. The
/// body is never deeper than the depth Node stops at here.
pub(super) fn find_object_patch_replacement(
    map: &[(String, JsJson)],
    step: PodSpecPathStep,
    segments: &[String],
    patch_types: &[PatchType],
) -> Option<String> {
    for (key, value) in map {
        if key.starts_with('$') {
            return Some(format!("kubectl patch with the strategic-merge directive \"{key}\" at {} is never allowed for OneUptime AI: {POD_SPEC_REPLACEMENT_DROPS} ({POD_SPEC_REPLACEMENT_INSTEAD})", describe_pod_spec_path(segments)));
        }
        let Some(next) = next_pod_spec_path_step(step, key) else {
            continue;
        };
        let mut path = segments.to_vec();
        path.push(key.clone());
        let place = describe_pod_spec_path(&path);
        if *value == JsJson::Null {
            return Some(format!("kubectl patch that sets {place} to null is never allowed for OneUptime AI: {POD_SPEC_REPLACEMENT_DROPS} ({POD_SPEC_REPLACEMENT_INSTEAD})"));
        }
        let Some(element) = list_element_step(next) else {
            let JsJson::Object(child) = value else {
                return Some(format!("kubectl patch that sets {place} to something other than an object is never allowed for OneUptime AI: {POD_SPEC_REPLACEMENT_DROPS} ({POD_SPEC_REPLACEMENT_INSTEAD})"));
            };
            match find_object_patch_replacement(child, next, &path, patch_types) {
                Some(problem) => return Some(problem),
                None => continue,
            }
        };
        if patch_types.contains(&PatchType::Merge) {
            return Some(format!("kubectl patch --type=merge that sets {place} is never allowed for OneUptime AI: a merge patch replaces a list wholesale, so {POD_SPEC_REPLACEMENT_DROPS} (use a strategic-merge patch that names the container, or set image / set env / set resources)"));
        }
        let JsJson::Array(items) = value else {
            return Some(format!("kubectl patch that sets {place} to something other than a list is never allowed for OneUptime AI: {POD_SPEC_REPLACEMENT_DROPS} ({POD_SPEC_REPLACEMENT_INSTEAD})"));
        };
        for (index, item) in items.iter().enumerate() {
            let JsJson::Object(item) = item else {
                continue;
            };
            let mut item_path = path.clone();
            item_path.push(index.to_string());
            if let Some(problem) =
                find_object_patch_replacement(item, element, &item_path, patch_types)
            {
                return Some(problem);
            }
        }
    }
    None
}

/// Where a JSON pointer lands in a pod template, and whether it names a
/// position in a list (`readJsonPatchTarget`).
pub(super) fn read_json_patch_target(pointer: &str) -> Option<(PodSpecPathStep, bool)> {
    let mut step = PodSpecPathStep::PodSpecOrAbove;
    let mut is_list_position = false;
    if pointer.is_empty() {
        return Some((step, is_list_position));
    }
    for segment in pointer.split('/').skip(1).map(decode_json_pointer_segment) {
        is_list_position = list_element_step(step).is_some()
            && (segment == "-"
                || (!segment.is_empty() && segment.bytes().all(|b| b.is_ascii_digit())));
        step = next_pod_spec_path_step(step, &segment)?;
    }
    Some((step, is_list_position))
}

/// `isInContainerOrPodMetadata`: whether a JSON-patch path goes on into a
/// container or a pod template's metadata.
pub(super) fn is_in_container_or_pod_metadata(pointer: &str) -> bool {
    let mut step = PodSpecPathStep::PodSpecOrAbove;
    let mut holder = String::new();
    for segment in json_pointer_segments(pointer).iter().skip(1) {
        let key = segment.to_lowercase();
        let Some(next) = next_pod_spec_path_step(step, &key) else {
            return step != PodSpecPathStep::PodSpecOrAbove
                || (holder == "template" && key == "metadata");
        };
        step = next;
        holder = key;
    }
    false
}

/// `LABELS_PATH`.
const LABELS_PATH: [&str; 2] = ["metadata", "labels"];

/// `replacesAllLabels`: whether a patch replaces or removes an object's labels as a whole.
pub(super) fn replaces_all_labels(parsed: &JsJson) -> bool {
    let JsJson::Array(operations) = parsed else {
        return replaces_member(parsed, &LABELS_PATH);
    };
    operations.iter().any(|operation| {
        let JsJson::Object(operation) = operation else {
            return false;
        };
        let text = |name: &str| {
            operation.iter().find_map(|(key, value)| match value {
                JsJson::String(text) if key == name => Some(text.as_str()),
                _ => None,
            })
        };
        text("op") != Some("test")
            && (text("path").is_some_and(is_pointer_to_labels)
                || (text("op") == Some("move") && text("from").is_some_and(is_pointer_to_labels)))
    })
}

/// `replacesMember`. `$patch` and `$retainKeys` are about the whole object that they are in, any
/// other directive is about its field: the finalizers, say.
fn replaces_member(value: &JsJson, path: &[&str]) -> bool {
    let JsJson::Object(members) = value else {
        return true;
    };
    members.iter().any(|(key, member)| {
        let field = field_of_patch_key(key);
        if key.starts_with('$') && field == key {
            return true;
        }
        let Some((name, rest)) = path.split_first() else {
            return false;
        };
        field.to_lowercase() == *name && (field != key || replaces_member(member, rest))
    })
}

/// `isPointerToLabels`: whether a JSON pointer names the labels or what holds them.
fn is_pointer_to_labels(pointer: &str) -> bool {
    json_pointer_segments(pointer)
        .iter()
        .skip(1)
        .enumerate()
        .all(|(index, segment)| {
            LABELS_PATH
                .get(index)
                .is_some_and(|key| segment.to_lowercase() == *key)
        })
}

/// `describeJsonPointer`.
pub(super) fn describe_json_pointer(pointer: &str) -> &str {
    if pointer.is_empty() {
        "the whole object"
    } else {
        pointer
    }
}

/// `findJsonPatchReplacement`: a JSON-patch operation that replaces or
/// removes a pod spec, a container or what holds them, or that copies or
/// moves something into a container or a pod template's metadata.
pub(super) fn find_json_patch_replacement(operation: &[(String, JsJson)]) -> Option<String> {
    let field = |name: &str| {
        operation
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    };
    let op = field("op");
    let op_text = op.map_or_else(|| "undefined".to_string(), js_json::js_string);
    let is_op = |name: &str| matches!(op, Some(JsJson::String(op)) if op == name);
    if is_op("test") {
        return None;
    }
    if let Some(JsJson::String(path)) = field("path") {
        if let Some((_, is_list_position)) = read_json_patch_target(path) {
            if !(is_op("add") && is_list_position) {
                return Some(format!("kubectl patch with a JSON-patch \"{op_text}\" of {} is never allowed for OneUptime AI: {POD_SPEC_REPLACEMENT_DROPS} ({POD_SPEC_REPLACEMENT_INSTEAD})", describe_json_pointer(path)));
            }
        }
    }
    match field("from") {
        Some(JsJson::String(from)) if !is_op("add") && read_json_patch_target(from).is_some() => {
            return Some(format!("kubectl patch with a JSON-patch \"{op_text}\" from {} is never allowed for OneUptime AI: {POD_SPEC_REPLACEMENT_DROPS} ({POD_SPEC_REPLACEMENT_INSTEAD})", describe_json_pointer(from)));
        }
        _ => {}
    }
    match field("path") {
        Some(JsJson::String(path))
            if (is_op("copy") || is_op("move")) && is_in_container_or_pod_metadata(path) =>
        {
            Some(format!("kubectl patch with a JSON-patch \"{op_text}\" to {path} is never allowed for OneUptime AI: the patch does not say what it puts there, which can be a probe's host, an AppArmor annotation or another field that decides what a pod may reach or do (write the value itself with add or replace)"))
        }
        _ => None,
    }
}
