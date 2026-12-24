//! Runbook variables, placeholder parsing, per-Runner secret access checks,
//! and claim-time SSH / kubeconfig credential construction (#14102).
//!
//! Mirrors Node's `RunbookVariableReference.ts`, `RunbookVariableProblems.ts`,
//! `RunbookJobVariableFields.ts`, `RunbookVariableResolver.ts`,
//! `RunbookJobVariables` (`JobVariables.ts`), `SshHostKey.ts`, and
//! `SshHostKeyFingerprint.ts`.

use crate::governance::{redact_secret_values, RunbookStepType, RunnerJob};
use crate::kubectl_policy::js_trim;
use crate::ssh_step::SshHostKey;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use ou_config::{TextRoom, MAX_FILLED_MB};
use ou_http_kit::encode_uri_component;
use ou_http_kit::tls::is_certificate_pem;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fmt;
use url::Url;
use uuid::Uuid;

/// Maximum length of a runbook variable name (`RUNBOOK_VARIABLE_NAME_MAX_LENGTH`).
pub const RUNBOOK_VARIABLE_NAME_MAX_LENGTH: usize = 100;

/// Legacy prefix for runbook secrets before they became global runbook variables.
pub const LEGACY_RUNBOOK_SECRET_PREFIX: &str = "runbookSecrets.";

/// Wire `credentialType` for SSH credentials built from runbook variables.
pub const SSH_CREDENTIAL_TYPE: &str = "SSH";

/// Wire `credentialType` for kubeconfig credentials built from runbook variables.
pub const KUBECONFIG_CREDENTIAL_TYPE: &str = "Kubeconfig";

/// Node's refusal when a runbook step still names a removed runbook credential.
pub const REMOVED_CREDENTIAL_STEP_REFUSAL: &str =
    "This step names a runbook credential, and runbook credentials were removed, so it was not run. Open the runbook's Steps page, choose Turn into a script step on this step, and pick the secret runbook variable it signs in with.";

/// Node's refusal when an AI-composed command still names a removed runbook credential.
pub const REMOVED_CREDENTIAL_COMMAND_REFUSAL: &str =
    "OneUptime AI composed this command to run with a runbook credential, and runbook credentials were removed, so it was not run. A host or Kubernetes cluster is fixed through its own AI agent now.";

const GLOBAL_VARIABLE_PREFIX: &str = "global.variables.";
const LOCAL_VARIABLE_PREFIX: &str = "local.variables.";
const MAX_NAME_SHOWN: usize = 80;
const MAX_LISTED: usize = 5;
const SSH_FINGERPRINT_PREFIX: &str = "SHA256:";
const MAX_SSH_HOST_KEYS: usize = 16;
const MAX_SSH_HOST_KEY_TEXT_LENGTH: usize = 50_000;
const SSH_HOST_KEY_TYPES: [&str; 5] = [
    "ssh-ed25519",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "ssh-rsa",
];

// ============================================================================
// Variable Scope, References & Records
// ============================================================================

/// Where a runbook variable lives: project-wide (`global`) or runbook-scoped (`local`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunbookVariableScope {
    /// Project-wide variable (`{{global.variables.NAME}}`).
    Global,
    /// Runbook-scoped variable (`{{local.variables.NAME}}`).
    Local,
}

impl RunbookVariableScope {
    /// Wire/key prefix name (`"global"` or `"local"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Local => "local",
        }
    }
}

/// One variable reference extracted from a runbook step (`{{global.variables.NAME}}` or
/// `{{local.variables.NAME}}`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunbookVariableReference {
    /// Global or local scope.
    pub scope: RunbookVariableScope,
    /// Validated variable name.
    pub name: String,
}

impl RunbookVariableReference {
    /// Canonical lookup key (`"global:NAME"` or `"local:NAME"`).
    pub fn key(&self) -> String {
        format!("{}:{}", self.scope.as_str(), self.name)
    }

    /// Formats the canonical placeholder (`{{global.variables.NAME}}` or `{{local.variables.NAME}}`).
    pub fn format_placeholder(&self) -> String {
        let prefix = match self.scope {
            RunbookVariableScope::Global => GLOBAL_VARIABLE_PREFIX,
            RunbookVariableScope::Local => LOCAL_VARIABLE_PREFIX,
        };
        format!("{{{{{prefix}{}}}}}", self.name)
    }

    /// Where the variable's value is changed (`whereVariableIsKept`).
    pub(crate) fn kept_under(&self) -> &'static str {
        match self.scope {
            RunbookVariableScope::Local => "the runbook's Settings \u{2192} Variables",
            RunbookVariableScope::Global => "Runbooks \u{2192} Settings \u{2192} Global Variables",
        }
    }
}

/// Stored `RunbookVariable` record (including its `RunbookVariableRunner` assignments).
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunbookVariableRecord {
    /// Variable UUID.
    pub id: Uuid,
    /// Owning project ID.
    pub project_id: Uuid,
    /// Owning runbook ID for local variables (`None` for global variables).
    pub runbook_id: Option<Uuid>,
    /// Variable name (1..=100 `[A-Za-z0-9_-]`).
    pub name: String,
    /// Whether this variable holds a secret value.
    pub is_secret: bool,
    /// Plain value when `is_secret == false`.
    pub value: Option<String>,
    /// Decrypted secret value when `is_secret == true` (never printed in `Debug`).
    pub secret_value: Option<String>,
    /// Whether shared Global Runners may use this secret variable.
    pub is_available_to_global_runners: bool,
    /// Whether every Runner of the project may use this secret variable, not only those it lists:
    /// a project-global `"WorkflowVariable"`, which lists none. A global Runner is not one of them.
    #[serde(default)]
    pub allow_all_project_runners: bool,
    /// Project Runner IDs permitted to use this secret variable (`RunbookVariableRunner`).
    pub runner_ids: Vec<Uuid>,
}

/// Secret values are never printed in `{:?}` output (#13915).
impl fmt::Debug for RunbookVariableRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunbookVariableRecord")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("runbook_id", &self.runbook_id)
            .field("name", &self.name)
            .field("is_secret", &self.is_secret)
            .field(
                "value_set",
                &self.value.as_deref().is_some_and(|v| !v.is_empty()),
            )
            .field(
                "secret_value_set",
                &self.secret_value.as_deref().is_some_and(|v| !v.is_empty()),
            )
            .field(
                "is_available_to_global_runners",
                &self.is_available_to_global_runners,
            )
            .field("allow_all_project_runners", &self.allow_all_project_runners)
            .field("runner_count", &self.runner_ids.len())
            .finish_non_exhaustive()
    }
}

/// Who a step's variables are being resolved for (`RunbookVariableAccess`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunbookVariableAccess {
    /// One of the project's own Runners took the step.
    ProjectRunner {
        /// Authenticated Runner ID.
        runner_id: Uuid,
    },
    /// A shared Global Runner took the step.
    GlobalRunner,
    /// The server itself (e.g. HTTP request steps or server-side redaction).
    Server,
}

// ============================================================================
// Variable Problems & Exact Node Error Wording
// ============================================================================

/// Why a step could not receive a variable it named (`RunbookVariableProblemReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunbookVariableProblemReason {
    /// No variable of that name in that scope.
    Missing,
    /// A `{{local.variables.NAME}}` where there is no runbook to read it from.
    NoRunbook,
    /// A field that takes a secret named a non-secret variable.
    NotSecret,
    /// A secret variable with no stored value.
    NoValue,
    /// A secret variable not assigned to the claiming Project Runner.
    NotForThisRunner,
    /// A secret variable with `isAvailableToGlobalRunners = false` on a Global Runner.
    NotForGlobalRunners,
}

/// One unresolved or unauthorized variable reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunbookVariableProblem {
    /// The variable reference that failed.
    pub reference: RunbookVariableReference,
    /// Why it failed.
    pub reason: RunbookVariableProblemReason,
}

const REASON_ORDER: [RunbookVariableProblemReason; 6] = [
    RunbookVariableProblemReason::Missing,
    RunbookVariableProblemReason::NoRunbook,
    RunbookVariableProblemReason::NotSecret,
    RunbookVariableProblemReason::NoValue,
    RunbookVariableProblemReason::NotForThisRunner,
    RunbookVariableProblemReason::NotForGlobalRunners,
];

fn quote_var_name(reference: &RunbookVariableReference) -> String {
    if reference.name.chars().count() > MAX_NAME_SHOWN {
        let prefix: String = reference.name.chars().take(MAX_NAME_SHOWN).collect();
        format!("\"{prefix}…\"")
    } else {
        format!("\"{}\"", reference.name)
    }
}

fn format_var_list(references: &[&RunbookVariableReference]) -> String {
    let shown: Vec<String> = references
        .iter()
        .take(MAX_LISTED)
        .map(|r| quote_var_name(r))
        .collect();
    let more = references.len().saturating_sub(shown.len());
    if more > 0 {
        format!("{} and {more} more", shown.join(", "))
    } else {
        shown.join(", ")
    }
}

fn describe_reason_clause(
    reason: RunbookVariableProblemReason,
    references: &[&RunbookVariableReference],
) -> String {
    let one = references.len() == 1;
    let names = format_var_list(references);
    match reason {
        RunbookVariableProblemReason::Missing => {
            let globals: Vec<&RunbookVariableReference> = references
                .iter()
                .copied()
                .filter(|r| r.scope == RunbookVariableScope::Global)
                .collect();
            let locals: Vec<&RunbookVariableReference> = references
                .iter()
                .copied()
                .filter(|r| r.scope == RunbookVariableScope::Local)
                .collect();
            let mut parts = Vec::new();
            if !globals.is_empty() {
                parts.push(format!(
                    "there is no global variable named {} (Runbooks → Settings → Global Variables)",
                    format_var_list(&globals)
                ));
            }
            if !locals.is_empty() {
                parts.push(format!(
                    "this runbook has no variable named {} (the runbook's Settings → Variables)",
                    format_var_list(&locals)
                ));
            }
            parts.join("; ")
        }
        RunbookVariableProblemReason::NoRunbook => format!(
            "{names} {}, and this step is not part of a runbook run",
            if one {
                "is a runbook's own variable"
            } else {
                "are a runbook's own variables"
            }
        ),
        RunbookVariableProblemReason::NotForThisRunner => format!(
            "this Runner may not use the secret{} {names} (add it to the Runners of {}, or pick one of {} Runners for the step)",
            if one { "" } else { "s" },
            if one { "that variable" } else { "those variables" },
            if one { "its" } else { "their" }
        ),
        RunbookVariableProblemReason::NotForGlobalRunners => format!(
            "global Runners may not use the secret{} {names} (turn on \"Global Runners can use it\" for {}, or pick one of your own Runners for the step)",
            if one { "" } else { "s" },
            if one { "it" } else { "them" }
        ),
        RunbookVariableProblemReason::NoValue => format!(
            "the secret{} {names} {} no value (replace {})",
            if one { "" } else { "s" },
            if one { "has" } else { "have" },
            if one { "its value" } else { "their values" }
        ),
        RunbookVariableProblemReason::NotSecret => format!(
            "{names} {} (keep a key, a password or a kubeconfig in a secret variable)",
            if one {
                "is not a secret variable"
            } else {
                "are not secret variables"
            }
        ),
    }
}

/// Formats variable resolution problems into Node's exact single-sentence refusal message.
pub fn describe_runbook_variable_problems(problems: &[RunbookVariableProblem]) -> String {
    let mut clauses = Vec::new();
    for reason in REASON_ORDER {
        let refs: Vec<&RunbookVariableReference> = problems
            .iter()
            .filter(|p| p.reason == reason)
            .map(|p| &p.reference)
            .collect();
        if !refs.is_empty() {
            clauses.push(describe_reason_clause(reason, &refs));
        }
    }
    if clauses.is_empty() {
        return String::new();
    }
    format!(
        "This step names variables it cannot use, so it was not run: {}.",
        clauses.join("; ")
    )
}

// ============================================================================
// Placeholder Parsing & Single-Pass Replacement
// ============================================================================

fn is_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// Whether `name` is a valid runbook variable name (`[A-Za-z0-9_-]{1,100}`).
pub fn is_valid_runbook_variable_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= RUNBOOK_VARIABLE_NAME_MAX_LENGTH
        && name.bytes().all(is_name_char)
}

/// Parses the inner text between `{{` and `}}` into a [`RunbookVariableReference`].
pub fn read_runbook_variable_reference(inner: &str) -> Option<RunbookVariableReference> {
    let text = js_trim(inner);
    let (scope, name) = if let Some(rest) = text.strip_prefix(GLOBAL_VARIABLE_PREFIX) {
        (RunbookVariableScope::Global, rest)
    } else if let Some(rest) = text.strip_prefix(LOCAL_VARIABLE_PREFIX) {
        (RunbookVariableScope::Local, rest)
    } else {
        let rest = text.strip_prefix(LEGACY_RUNBOOK_SECRET_PREFIX)?;
        (RunbookVariableScope::Global, rest)
    };

    if !is_valid_runbook_variable_name(name) {
        return None;
    }

    Some(RunbookVariableReference {
        scope,
        name: name.to_string(),
    })
}

fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

#[derive(Debug, Clone, Copy)]
struct PlaceholderSpan<'a> {
    start: usize,
    end: usize,
    inner: &'a str,
}

/// Linear-time scanner matching `/{{(.*?)}}/g` on single lines (Node's `findTemplatePlaceholders`).
fn find_template_placeholders(text: &str, limit: usize) -> Vec<PlaceholderSpan<'_>> {
    if limit == 0 || !text.contains("{{") {
        return Vec::new();
    }
    let mut found = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i + 1 < len && found.len() < limit {
        if bytes[i] == b'{' && bytes[i + 1] == b'{' {
            let content_start = i + 2;
            let mut j = content_start;
            let mut closed_at = None;
            while j < len {
                let Some(ch) = text[j..].chars().next() else {
                    break;
                };
                if is_line_terminator(ch) {
                    break;
                }
                if bytes[j] == b'}' && j + 1 < len && bytes[j + 1] == b'}' {
                    closed_at = Some(j);
                    break;
                }
                j += ch.len_utf8();
            }
            if let Some(close_start) = closed_at {
                found.push(PlaceholderSpan {
                    start: i,
                    end: close_start + 2,
                    inner: &text[content_start..close_start],
                });
                i = close_start + 2;
                continue;
            }
            // No closing `}}` on this line: skip past the opening `{{` and continue.
            i = j;
            continue;
        }
        let step = text[i..].chars().next().map_or(1, char::len_utf8);
        i += step;
    }
    found
}

/// Finds all unique runbook variable references in `text` in order of first appearance.
pub fn find_runbook_variable_references(text: &str) -> Vec<RunbookVariableReference> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for span in find_template_placeholders(text, usize::MAX) {
        if let Some(reference) = read_runbook_variable_reference(span.inner) {
            if seen.insert(reference.key()) {
                out.push(reference);
            }
        }
    }
    out
}

/// Finds all unique runbook variable references across multiple texts in order of first appearance.
pub fn find_runbook_variable_references_in(texts: &[&str]) -> Vec<RunbookVariableReference> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for text in texts {
        for reference in find_runbook_variable_references(text) {
            if seen.insert(reference.key()) {
                out.push(reference);
            }
        }
    }
    out
}

/// Parses `text` when the entire trimmed string is a single valid runbook variable reference.
pub fn parse_single_runbook_variable_reference(text: &str) -> Option<RunbookVariableReference> {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return None;
    }
    let spans = find_template_placeholders(trimmed, 2);
    if spans.len() != 1 {
        return None;
    }
    let span = spans[0];
    if span.start != 0 || span.end != trimmed.len() {
        return None;
    }
    read_runbook_variable_reference(span.inner)
}

/// Replaces recognized runbook variable references in one pass (values containing `{{...}}` are
/// never re-scanned). Unrecognized placeholders stay as written.
pub fn replace_runbook_variable_references<'a, F>(text: &str, mut get_value: F) -> String
where
    F: FnMut(&RunbookVariableReference) -> Option<&'a str>,
{
    if !text.contains("{{") {
        return text.to_string();
    }
    let spans = find_template_placeholders(text, usize::MAX);
    if spans.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for span in spans {
        out.push_str(&text[cursor..span.start]);
        if let Some(reference) = read_runbook_variable_reference(span.inner) {
            if let Some(val) = get_value(&reference) {
                out.push_str(val);
            } else {
                out.push_str(&text[span.start..span.end]);
            }
        } else {
            out.push_str(&text[span.start..span.end]);
        }
        cursor = span.end;
    }
    out.push_str(&text[cursor..]);
    out
}

// ============================================================================
// Job Variable Field Inspection (`RunbookJobVariableFields.ts`)
// ============================================================================

pub(crate) fn payload_str<'a>(payload: &'a Value, key: &str) -> &'a str {
    payload.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Whether a job's step takes runbook variables (`jobUsesRunbookVariables`).
pub fn job_uses_runbook_variables(step_type: RunbookStepType, payload: &Value) -> bool {
    match step_type {
        RunbookStepType::Bash | RunbookStepType::JavaScript => true,
        RunbookStepType::Ssh | RunbookStepType::Kubernetes => {
            payload_str(payload, "credentialId").is_empty()
        }
        RunbookStepType::Kubectl
        | RunbookStepType::ResourceCommand
        | RunbookStepType::McpProxy
        | RunbookStepType::HttpRequest
        | RunbookStepType::Ai
        | RunbookStepType::Manual => false,
    }
}

/// Returns the string fields on `job` that may reference runbook variables.
pub fn get_runbook_job_variable_texts(job: &RunnerJob) -> Vec<&str> {
    if !job_uses_runbook_variables(job.step_type, &job.payload) {
        return Vec::new();
    }
    match job.step_type {
        RunbookStepType::Ssh => vec![
            payload_str(&job.payload, "host"),
            payload_str(&job.payload, "username"),
            payload_str(&job.payload, "signIn"),
            payload_str(&job.payload, "passphrase"),
            payload_str(&job.payload, "script"),
        ],
        RunbookStepType::Kubernetes => vec![
            payload_str(&job.payload, "kubeconfig"),
            payload_str(&job.payload, "script"),
        ],
        RunbookStepType::Bash | RunbookStepType::JavaScript => vec![job.script.as_str()],
        _ => Vec::new(),
    }
}

/// Returns all unique variable references named in `job` in order of first appearance.
pub fn get_runbook_job_variable_references(job: &RunnerJob) -> Vec<RunbookVariableReference> {
    let texts = get_runbook_job_variable_texts(job);
    find_runbook_variable_references_in(&texts)
}

/// Returns the non-empty secret-only fields on `job` (`signIn`, `passphrase`, `kubeconfig`).
pub fn get_runbook_job_secret_fields(job: &RunnerJob) -> Vec<&str> {
    if !job_uses_runbook_variables(job.step_type, &job.payload) {
        return Vec::new();
    }
    let fields: Vec<&str> = match job.step_type {
        RunbookStepType::Ssh => vec![
            payload_str(&job.payload, "signIn"),
            payload_str(&job.payload, "passphrase"),
        ],
        RunbookStepType::Kubernetes => vec![payload_str(&job.payload, "kubeconfig")],
        _ => Vec::new(),
    };
    fields
        .into_iter()
        .filter(|field| !field.trim().is_empty())
        .collect()
}

// ============================================================================
// SSH Private Key Detection & Host Key Fingerprinting (`SshHostKey*.ts`)
// ============================================================================

/// Returns `true` when `value` looks like an SSH private key (PEM or PuTTY format).
pub fn is_ssh_private_key(value: &str) -> bool {
    let text = value.trim();
    if text.starts_with("PuTTY-User-Key-File-") {
        return true;
    }
    if !text.starts_with("-----BEGIN ") {
        return false;
    }
    let first_line = text.split('\n').next().unwrap_or(text);
    first_line.trim().ends_with("PRIVATE KEY-----")
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SshHostKeyEntry {
    Fingerprint {
        fingerprint: String,
    },
    PublicKey {
        key_type: String,
        key_base64: String,
    },
}

#[derive(Debug, Default)]
struct ParsedSshHostKeys {
    entries: Vec<SshHostKeyEntry>,
    invalid_lines: Vec<String>,
    is_too_long: bool,
}

fn is_valid_sha256_fingerprint_body(body: &str) -> bool {
    let bytes = body.as_bytes();
    if bytes.len() != 43 {
        return false;
    }
    let head_ok = bytes[..42]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'+' || *b == b'/');
    let tail_ok = matches!(
        bytes[42],
        b'A' | b'E'
            | b'I'
            | b'M'
            | b'Q'
            | b'U'
            | b'Y'
            | b'c'
            | b'g'
            | b'k'
            | b'o'
            | b's'
            | b'w'
            | b'0'
            | b'4'
            | b'8'
    );
    head_ok && tail_ok
}

fn read_fingerprint_token(tokens: &[&str]) -> Option<String> {
    for token in tokens {
        let Some(rest) = token.strip_prefix(SSH_FINGERPRINT_PREFIX) else {
            continue;
        };
        let body = rest.strip_suffix('=').unwrap_or(rest);
        if is_valid_sha256_fingerprint_body(body) {
            return Some(format!("{SSH_FINGERPRINT_PREFIX}{body}"));
        }
    }
    None
}

fn read_ssh_key_blob_type(blob: &[u8]) -> Option<String> {
    if blob.len() < 4 {
        return None;
    }
    let len = u32::from_be_bytes([blob[0], blob[1], blob[2], blob[3]]) as usize;
    if len == 0 || len > 64 || blob.len() < 4 + len {
        return None;
    }
    let name_bytes = &blob[4..4 + len];
    if !name_bytes.iter().all(|b| (0x21..=0x7e).contains(b)) {
        return None;
    }
    String::from_utf8(name_bytes.to_vec()).ok()
}

fn decode_ssh_base64(text: &str) -> Option<Vec<u8>> {
    let trimmed = text.trim_end_matches('=');
    if trimmed.is_empty() || trimmed.len() % 4 == 1 {
        return None;
    }
    STANDARD_NO_PAD.decode(trimmed).ok()
}

fn read_public_key_tokens(tokens: &[&str]) -> Option<(String, String)> {
    if tokens.first().is_some_and(|t| t.starts_with('@')) {
        return None;
    }
    for idx in 0..tokens.len().saturating_sub(1) {
        let key_type = tokens[idx];
        if !SSH_HOST_KEY_TYPES.contains(&key_type) {
            continue;
        }
        let key_b64 = tokens[idx + 1];
        let blob = decode_ssh_base64(key_b64)?;
        if read_ssh_key_blob_type(&blob).as_deref() != Some(key_type) {
            return None;
        }
        return Some((
            key_type.to_string(),
            key_b64.trim_end_matches('=').to_string(),
        ));
    }
    None
}

fn parse_ssh_host_keys(text: &str) -> ParsedSshHostKeys {
    let mut parsed = ParsedSshHostKeys::default();
    if text.is_empty() {
        return parsed;
    }
    if text.len() > MAX_SSH_HOST_KEY_TEXT_LENGTH {
        parsed.is_too_long = true;
        return parsed;
    }
    for raw_line in text.split('\n') {
        let line = js_trim(raw_line.trim_end_matches('\r'));
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if let Some(fingerprint) = read_fingerprint_token(&tokens) {
            parsed
                .entries
                .push(SshHostKeyEntry::Fingerprint { fingerprint });
            continue;
        }
        if let Some((key_type, key_base64)) = read_public_key_tokens(&tokens) {
            parsed.entries.push(SshHostKeyEntry::PublicKey {
                key_type,
                key_base64,
            });
            continue;
        }
        parsed.invalid_lines.push(line.to_string());
    }
    if parsed.entries.len() > MAX_SSH_HOST_KEYS {
        parsed.is_too_long = true;
    }
    parsed
}

/// Validates an SSH step's `hostKey` field, returning Node's refusal message if invalid.
pub fn get_ssh_host_key_problem(text: &str) -> Option<String> {
    let parsed = parse_ssh_host_keys(text);
    if parsed.is_too_long {
        return Some(format!(
            "This SSH step's Host key names more than {MAX_SSH_HOST_KEYS} keys, so it was not run. A machine has one key of each type: name those."
        ));
    }
    if !parsed.invalid_lines.is_empty() {
        return Some(
            "This SSH step's Host key has a line that is neither a SHA256 fingerprint nor a public key, so it was not run. Open the step and put the machine's SHA256 fingerprint, or its public key as ssh-keyscan prints it, one per line."
                .to_string(),
        );
    }
    None
}

/// Computes OpenSSH `SHA256:<unpadded-base64>` fingerprint for a public-key wire blob.
pub fn ssh_host_key_fingerprint(blob: &[u8]) -> String {
    let digest = Sha256::digest(blob);
    format!("{SSH_FINGERPRINT_PREFIX}{}", STANDARD_NO_PAD.encode(digest))
}

/// Parses an SSH step's `hostKey` field into deduplicated [`SshHostKey`] entries.
pub fn get_pinned_ssh_host_keys(text: &str) -> Vec<SshHostKey> {
    let parsed = parse_ssh_host_keys(text);
    let mut keys: Vec<SshHostKey> = Vec::new();
    for entry in parsed.entries {
        let key = match entry {
            SshHostKeyEntry::Fingerprint { fingerprint } => SshHostKey {
                fingerprint,
                key_type: None,
            },
            SshHostKeyEntry::PublicKey {
                key_type,
                key_base64,
            } => {
                let Some(blob) = decode_ssh_base64(&key_base64) else {
                    continue;
                };
                SshHostKey {
                    fingerprint: ssh_host_key_fingerprint(&blob),
                    key_type: Some(key_type),
                }
            }
        };
        if !keys.iter().any(|k| k.fingerprint == key.fingerprint) {
            keys.push(key);
        }
    }
    keys
}

// ============================================================================
// Resolution & Claim-Time Preparation (`RunbookVariableResolver` + `JobVariables`)
// ============================================================================

/// One resolved runbook variable (never prints value in `Debug`).
#[derive(Clone)]
pub struct ResolvedRunbookVariable {
    /// Variable reference.
    pub reference: RunbookVariableReference,
    /// Whether this variable is a secret.
    pub is_secret: bool,
    /// Plaintext value (never printed in `Debug`).
    pub value: String,
}

impl fmt::Debug for ResolvedRunbookVariable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedRunbookVariable")
            .field("reference", &self.reference)
            .field("is_secret", &self.is_secret)
            .field("value_len", &self.value.len())
            .finish_non_exhaustive()
    }
}

/// Resolution output across a set of references (never prints secret values in `Debug`).
#[derive(Clone, Default)]
pub struct RunbookVariableResolution {
    /// Resolved variables indexed by [`RunbookVariableReference::key`].
    pub variables: HashMap<String, ResolvedRunbookVariable>,
    /// Unresolved or unauthorized references.
    pub problems: Vec<RunbookVariableProblem>,
    /// Resolved secret values handed out (for Runner and Server redaction).
    pub secret_values: Vec<String>,
}

impl RunbookVariableResolution {
    /// Why a step cannot have its `texts` filled in, when the values they name, each as often as
    /// it is named, come to more than [`MAX_FILLED_MB`].
    pub fn refusal_of_long_values(&self, texts: &[&str]) -> Option<String> {
        let room = TextRoom::of_megabytes(MAX_FILLED_MB);
        let mut named = texts
            .iter()
            .flat_map(|text| find_template_placeholders(text, usize::MAX))
            .filter_map(|placeholder| read_runbook_variable_reference(placeholder.inner))
            .filter_map(|reference| self.variables.get(&reference.key()));
        let too_long = named.find_map(|variable| room.take(variable.value.len()).err())?;
        Some(format!(
            "This step was not run: with the values of its variables it would come to {too_long}. Name a long value less often, or shorten it."
        ))
    }
}

impl fmt::Debug for RunbookVariableResolution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunbookVariableResolution")
            .field("resolved_count", &self.variables.len())
            .field("problems", &self.problems)
            .field("secret_count", &self.secret_values.len())
            .finish_non_exhaustive()
    }
}

fn secret_refusal(
    row: &RunbookVariableRecord,
    access: RunbookVariableAccess,
) -> Option<RunbookVariableProblemReason> {
    match access {
        RunbookVariableAccess::Server => None,
        RunbookVariableAccess::GlobalRunner => {
            if row.is_available_to_global_runners {
                None
            } else {
                Some(RunbookVariableProblemReason::NotForGlobalRunners)
            }
        }
        RunbookVariableAccess::ProjectRunner { runner_id } => {
            if row.allow_all_project_runners || row.runner_ids.contains(&runner_id) {
                None
            } else {
                Some(RunbookVariableProblemReason::NotForThisRunner)
            }
        }
    }
}

/// Resolves `references` against `records` enforcing project scope, runbook scope, and per-Runner ACLs.
pub fn resolve_runbook_variables(
    project_id: Uuid,
    runbook_id: Option<Uuid>,
    references: &[RunbookVariableReference],
    access: RunbookVariableAccess,
    records: &[RunbookVariableRecord],
) -> RunbookVariableResolution {
    let mut resolution = RunbookVariableResolution::default();
    if references.is_empty() {
        return resolution;
    }

    let mut by_key: HashMap<String, &RunbookVariableRecord> = HashMap::new();
    for rec in records {
        if rec.project_id != project_id {
            continue;
        }
        let scope = match rec.runbook_id {
            None => RunbookVariableScope::Global,
            Some(rid) if Some(rid) == runbook_id => RunbookVariableScope::Local,
            Some(_) => continue,
        };
        let key = format!("{}:{}", scope.as_str(), rec.name);
        by_key.entry(key).or_insert(rec);
    }

    for reference in references {
        if reference.scope == RunbookVariableScope::Local && runbook_id.is_none() {
            resolution.problems.push(RunbookVariableProblem {
                reference: reference.clone(),
                reason: RunbookVariableProblemReason::NoRunbook,
            });
            continue;
        }

        let key = reference.key();
        let Some(row) = by_key.get(&key).copied() else {
            resolution.problems.push(RunbookVariableProblem {
                reference: reference.clone(),
                reason: RunbookVariableProblemReason::Missing,
            });
            continue;
        };

        if row.is_secret {
            if let Some(reason) = secret_refusal(row, access) {
                resolution.problems.push(RunbookVariableProblem {
                    reference: reference.clone(),
                    reason,
                });
                continue;
            }
        }

        let value = if row.is_secret {
            row.secret_value.clone().unwrap_or_default()
        } else {
            row.value.clone().unwrap_or_default()
        };

        if row.is_secret && value.is_empty() {
            resolution.problems.push(RunbookVariableProblem {
                reference: reference.clone(),
                reason: RunbookVariableProblemReason::NoValue,
            });
            continue;
        }

        if row.is_secret && !value.is_empty() {
            resolution.secret_values.push(value.clone());
        }

        resolution.variables.insert(
            key,
            ResolvedRunbookVariable {
                reference: reference.clone(),
                is_secret: row.is_secret,
                value,
            },
        );
    }

    resolution
}

/// Outcome of preparing a claimed job's variables and SSH/kubeconfig credentials.
#[derive(Clone)]
pub enum PreparedJobVariables {
    /// Claim was refused; server must fail the claimed job with `refusal` and return `{ job: null }`.
    Refused {
        /// Exact human-readable refusal message (never contains secret values).
        refusal: String,
    },
    /// Claim succeeded with resolved script, payload, optional credential, and redaction list.
    Ready {
        /// Substituted script.
        script: String,
        /// Substituted payload.
        payload: Value,
        /// Built SSH or Kubeconfig credential, if applicable.
        credential: Option<Value>,
        /// Resolved secret values for Runner and Server redaction.
        secret_values: Vec<String>,
    },
}

/// Prepared script, payload, credential, and secret values are never printed in `{:?}` output (#13915).
impl fmt::Debug for PreparedJobVariables {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused { refusal } => f
                .debug_struct("PreparedJobVariables::Refused")
                .field("refusal", refusal)
                .finish(),
            Self::Ready {
                script,
                payload,
                credential,
                secret_values,
            } => f
                .debug_struct("PreparedJobVariables::Ready")
                .field("script_len", &script.len())
                .field("has_payload", &!payload.is_null())
                .field("has_credential", &credential.is_some())
                .field("secret_count", &secret_values.len())
                .finish_non_exhaustive(),
        }
    }
}

/// Prepares a claimed runbook job by resolving `{{global.variables.X}}` / `{{local.variables.X}}` /
/// `{{runbookSecrets.X}}` references and building SSH or Kubeconfig credentials (Node's
/// `RunbookJobVariables.prepare`).
pub fn prepare_job_variables(
    job: &RunnerJob,
    project_id: Uuid,
    runbook_id: Option<Uuid>,
    access: RunbookVariableAccess,
    records: &[RunbookVariableRecord],
) -> PreparedJobVariables {
    let references = get_runbook_job_variable_references(job);
    let resolution =
        resolve_runbook_variables(project_id, runbook_id, &references, access, records);
    let mut problems = resolution.problems.clone();

    // Every secret-only field (`signIn`, `passphrase`, `kubeconfig`) must hold one variable
    // reference, and that variable must be marked `isSecret`.
    for field in get_runbook_job_secret_fields(job) {
        let Some(reference) = parse_single_runbook_variable_reference(field) else {
            return PreparedJobVariables::Refused {
                refusal: "This step's key, password or kubeconfig is not one secret variable, so it was not run. Open the step and pick a secret variable.".to_string(),
            };
        };
        if let Some(resolved) = resolution.variables.get(&reference.key()) {
            if !resolved.is_secret {
                problems.push(RunbookVariableProblem {
                    reference,
                    reason: RunbookVariableProblemReason::NotSecret,
                });
            }
        }
    }

    if !problems.is_empty() {
        return PreparedJobVariables::Refused {
            refusal: describe_runbook_variable_problems(&problems),
        };
    }
    if let Some(refusal) = resolution.refusal_of_long_values(&get_runbook_job_variable_texts(job)) {
        return PreparedJobVariables::Refused { refusal };
    }

    let fill = |text: &str| -> String {
        replace_runbook_variable_references(text, |reference| {
            resolution
                .variables
                .get(&reference.key())
                .map(|r| r.value.as_str())
        })
    };

    let secret_of = |field: &str| -> String {
        parse_single_runbook_variable_reference(field)
            .and_then(|reference| resolution.variables.get(&reference.key()))
            .map(|r| r.value.clone())
            .unwrap_or_default()
    };

    match job.step_type {
        RunbookStepType::Ssh => {
            let host = fill(payload_str(&job.payload, "host")).trim().to_string();
            let username = fill(payload_str(&job.payload, "username"))
                .trim()
                .to_string();
            let script = fill(payload_str(&job.payload, "script"));
            let sign_in = secret_of(payload_str(&job.payload, "signIn"));
            let passphrase = secret_of(payload_str(&job.payload, "passphrase"));
            let port = job
                .payload
                .get("port")
                .and_then(Value::as_u64)
                .filter(|p| *p > 0 && *p <= u64::from(u16::MAX))
                .unwrap_or(22);

            if host.is_empty() || username.is_empty() {
                return PreparedJobVariables::Refused {
                    refusal: "This SSH step has no machine to sign in to: its host or user is empty. Open the step and fill in SSH to.".to_string(),
                };
            }

            if sign_in.is_empty() {
                return PreparedJobVariables::Refused {
                    refusal: "This SSH step has nothing to sign in with. Open the step and pick the secret variable that holds its key or password.".to_string(),
                };
            }

            let host_key_text = payload_str(&job.payload, "hostKey");
            if let Some(problem) = get_ssh_host_key_problem(host_key_text) {
                return PreparedJobVariables::Refused { refusal: problem };
            }
            let host_keys = get_pinned_ssh_host_keys(host_key_text);

            let mut cred = Map::new();
            cred.insert(
                "credentialType".to_string(),
                Value::String(SSH_CREDENTIAL_TYPE.to_string()),
            );
            cred.insert("hostname".to_string(), Value::String(host.clone()));
            cred.insert("port".to_string(), json!(port));
            cred.insert("username".to_string(), Value::String(username.clone()));
            if is_ssh_private_key(&sign_in) {
                cred.insert("privateKey".to_string(), Value::String(sign_in));
                if !passphrase.is_empty() {
                    cred.insert("passphrase".to_string(), Value::String(passphrase));
                }
            } else {
                cred.insert("password".to_string(), Value::String(sign_in));
            }
            if !host_keys.is_empty() {
                let items: Vec<Value> = host_keys
                    .into_iter()
                    .map(|k| {
                        let mut obj = Map::new();
                        obj.insert("fingerprint".to_string(), Value::String(k.fingerprint));
                        if let Some(kt) = k.key_type {
                            obj.insert("keyType".to_string(), Value::String(kt));
                        }
                        Value::Object(obj)
                    })
                    .collect();
                cred.insert("hostKeys".to_string(), Value::Array(items));
            }

            PreparedJobVariables::Ready {
                script: String::new(),
                payload: json!({
                    "host": host,
                    "username": username,
                    "port": port,
                    "script": script,
                    "command": script,
                }),
                credential: Some(Value::Object(cred)),
                secret_values: resolution.secret_values,
            }
        }
        RunbookStepType::Kubernetes => {
            let kubeconfig = secret_of(payload_str(&job.payload, "kubeconfig"));
            let script = fill(payload_str(&job.payload, "script"));
            let credential = if !kubeconfig.is_empty() {
                Some(json!({
                    "credentialType": KUBECONFIG_CREDENTIAL_TYPE,
                    "kubeconfig": kubeconfig,
                }))
            } else {
                None
            };
            PreparedJobVariables::Ready {
                script: String::new(),
                payload: json!({ "script": script }),
                credential,
                secret_values: resolution.secret_values,
            }
        }
        _ => PreparedJobVariables::Ready {
            script: fill(&job.script),
            payload: job.payload.clone(),
            credential: None,
            secret_values: resolution.secret_values,
        },
    }
}

// ============================================================================
// HTTP Request Step Variables, Secret Redaction & CA Certificates
// (`HttpStepVariables.ts`, `HttpStepCertificates.ts`, `HttpStepCaCertificate.ts`)
// ============================================================================

/// Maximum UTF-16 length of a runbook HTTP step's CA certificate PEM (`HTTP_STEP_CA_CERTIFICATE_MAX_LENGTH`).
pub const HTTP_STEP_CA_CERTIFICATE_MAX_LENGTH: usize = 64 * 1024;

/// Refusal when an HTTP request step referencing runbook variables is invoked outside a runbook run.
pub const HTTP_STEP_VARIABLES_OUTSIDE_RUN_MESSAGE: &str =
    "This step names runbook variables, which are read only when its runbook runs.";

/// Refusal when an HTTP request step's runbook variables could not be loaded from storage.
pub const HTTP_STEP_VARIABLES_UNREAD_MESSAGE: &str =
    "This step's variables could not be read, so it was not sent. Try again in a moment.";

const PEM_CERT_BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const PEM_CERT_END: &str = "-----END CERTIFICATE-----";

/// How an HTTP request step validates the remote server's TLS certificate
/// (`HttpStepCertificateSettings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpStepCertificateSettings {
    /// Whether TLS certificate checks are bypassed (`allowSelfSignedCertificates === true`).
    pub skips_certificate_checks: bool,
    /// Custom CA certificate PEM trusted exclusively while checks are enabled.
    pub ca_certificate: Option<String>,
}

/// What is wrong with a runbook HTTP step's CA certificate (`CaCertificateProblem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaCertificateProblem {
    /// No valid PEM certificate block, or a block failed X.509 parsing.
    NotACertificate,
    /// Contains a PEM private key header (`-----BEGIN ... PRIVATE KEY-----`).
    PrivateKey,
    /// Exceeds [`HTTP_STEP_CA_CERTIFICATE_MAX_LENGTH`] UTF-16 code units.
    TooLong,
    /// Mixes a runbook variable reference alongside other text.
    VariableAmongText,
}

/// Reads an HTTP request step's certificate verification settings (`getHttpStepCertificateSettings`).
pub fn get_http_step_certificate_settings(payload: &Value) -> HttpStepCertificateSettings {
    let skips_certificate_checks =
        payload.get("allowSelfSignedCertificates") == Some(&Value::Bool(true));
    let ca_certificate = if skips_certificate_checks {
        None
    } else {
        payload
            .get("caCertificate")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    HttpStepCertificateSettings {
        skips_certificate_checks,
        ca_certificate,
    }
}

/// Returns the single runbook variable named in `caCertificate`, or `None` when
/// `allowSelfSignedCertificates` is enabled or `caCertificate` is not a single variable reference
/// (`getHttpStepCaCertificateVariable`).
pub fn get_http_step_ca_certificate_variable(payload: &Value) -> Option<RunbookVariableReference> {
    if get_http_step_certificate_settings(payload).skips_certificate_checks {
        return None;
    }
    let raw = payload.get("caCertificate").and_then(Value::as_str)?;
    parse_single_runbook_variable_reference(raw)
}

fn contains_pem_private_key_header(text: &str) -> bool {
    let mut cursor = text;
    while let Some(pos) = cursor.find("-----BEGIN ") {
        let rest = &cursor[pos + "-----BEGIN ".len()..];
        if let Some(end) = rest.find("PRIVATE KEY-----") {
            let label = &rest[..end];
            if label
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ')
            {
                return true;
            }
        }
        cursor = rest;
    }
    false
}

fn extract_pem_certificate_blocks(text: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(PEM_CERT_BEGIN) {
        let after_start = &rest[start..];
        let Some(end_rel) = after_start.find(PEM_CERT_END) else {
            break;
        };
        let end = end_rel + PEM_CERT_END.len();
        blocks.push(&after_start[..end]);
        rest = &after_start[end..];
    }
    blocks
}

/// Validates resolved CA certificate PEM text (`getCaCertificatePemProblem`): rejects private keys,
/// >64 KiB UTF-16 text, empty text, or any unparsable PEM certificate block.
pub fn get_ca_certificate_pem_problem(pem: &str) -> Option<CaCertificateProblem> {
    if contains_pem_private_key_header(pem) {
        return Some(CaCertificateProblem::PrivateKey);
    }
    if pem.encode_utf16().count() > HTTP_STEP_CA_CERTIFICATE_MAX_LENGTH {
        return Some(CaCertificateProblem::TooLong);
    }
    let blocks = extract_pem_certificate_blocks(pem);
    if blocks.is_empty() || !blocks.iter().all(|block| is_certificate_pem(block)) {
        return Some(CaCertificateProblem::NotACertificate);
    }
    None
}

/// Validates a step's stored `caCertificate` text (`getCaCertificateProblem`): empty text and a
/// single runbook variable reference are allowed; otherwise checks private key, length,
/// variable-among-text, and PEM parsing.
pub fn get_ca_certificate_problem(text: &str) -> Option<CaCertificateProblem> {
    if js_trim(text).is_empty() || parse_single_runbook_variable_reference(text).is_some() {
        return None;
    }
    let pem_problem = get_ca_certificate_pem_problem(text);
    if !matches!(
        pem_problem,
        Some(CaCertificateProblem::PrivateKey | CaCertificateProblem::TooLong)
    ) && !find_runbook_variable_references(text).is_empty()
    {
        return Some(CaCertificateProblem::VariableAmongText);
    }
    pem_problem
}

/// Exact Node refusal message when an HTTP request step's CA certificate cannot be used at runtime
/// (`getHttpStepCaCertificateRunRefusal`).
pub fn get_http_step_ca_certificate_run_refusal(
    settings: &HttpStepCertificateSettings,
    variable: Option<&RunbookVariableReference>,
) -> Option<String> {
    if settings.skips_certificate_checks {
        return None;
    }
    if let Some(reference) = variable {
        let pem = settings.ca_certificate.as_deref().unwrap_or("");
        let problem = get_ca_certificate_pem_problem(pem)?;
        let where_kept = reference.kept_under();
        let var_label = format!("the variable \"{}\"", reference.name);
        return Some(match problem {
            CaCertificateProblem::NotACertificate | CaCertificateProblem::VariableAmongText => {
                format!(
                    "This step's CA certificate, {var_label}, is not a certificate in PEM, so the request was not sent. Under {where_kept}, replace its value with the CA's certificate, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----."
                )
            }
            CaCertificateProblem::PrivateKey => {
                format!(
                    "This step's CA certificate, {var_label}, holds a private key, so the request was not sent. Under {where_kept}, replace its value with only the certificate, and keep the key on the server."
                )
            }
            CaCertificateProblem::TooLong => {
                format!(
                    "This step's CA certificate, {var_label}, is longer than 64 KB, so the request was not sent. Under {where_kept}, replace its value with only the certificate of the CA that signed the server's certificate."
                )
            }
        });
    }
    let ca_text = settings.ca_certificate.as_deref()?;
    let problem = get_ca_certificate_problem(ca_text)?;
    Some(
        match problem {
            CaCertificateProblem::NotACertificate => {
                "This step's CA certificate is not a certificate in PEM, so the request was not sent. Under the step's More fields, paste the CA's certificate, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----."
            }
            CaCertificateProblem::PrivateKey => {
                "This step's CA certificate holds a private key, so the request was not sent. Under the step's More fields, paste only the certificate, and keep the key on the server."
            }
            CaCertificateProblem::TooLong => {
                "This step's CA certificate is longer than 64 KB, so the request was not sent. Under the step's More fields, paste only the certificate of the CA that signed the server's certificate."
            }
            CaCertificateProblem::VariableAmongText => {
                "This step's CA certificate names a runbook variable beside other text, so the request was not sent. Under the step's More fields, write only the variable that holds the certificate, or paste only the certificate."
            }
        }
        .to_string(),
    )
}

fn collect_json_strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(s) => out.push(s.as_str()),
        Value::Array(items) => {
            for item in items {
                collect_json_strings(item, out);
            }
        }
        Value::Object(map) => {
            for (key, item) in map {
                out.push(key.as_str());
                collect_json_strings(item, out);
            }
        }
        _ => {}
    }
}

/// Returns all text slices on an `HttpRequest` step payload that may contain runbook variable
/// references (`getHttpStepVariableTexts`).
pub fn get_http_step_variable_texts(payload: &Value) -> Vec<&str> {
    let mut texts = vec![
        payload_str(payload, "url"),
        payload_str(payload, "headersJson"),
        payload_str(payload, "body"),
    ];
    if let Some(headers) = payload.get("headers") {
        collect_json_strings(headers, &mut texts);
    }
    if get_http_step_ca_certificate_variable(payload).is_some() {
        texts.push(payload_str(payload, "caCertificate"));
    }
    texts
}

/// Returns all unique runbook variable references named in an `HttpRequest` step payload in
/// order of first appearance.
pub fn get_http_step_variable_references(payload: &Value) -> Vec<RunbookVariableReference> {
    let texts = get_http_step_variable_texts(payload);
    find_runbook_variable_references_in(&texts)
}

fn fill_json_value<'a, F>(value: &Value, get_value: &F) -> Value
where
    F: Fn(&RunbookVariableReference) -> Option<&'a str>,
{
    match value {
        Value::String(text) => Value::String(replace_runbook_variable_references(text, get_value)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|i| fill_json_value(i, get_value))
                .collect(),
        ),
        Value::Object(map) => {
            let mut filled = Map::with_capacity(map.len());
            for (k, v) in map {
                let new_key = replace_runbook_variable_references(k, get_value);
                filled.insert(new_key, fill_json_value(v, get_value));
            }
            Value::Object(filled)
        }
        other => other.clone(),
    }
}

/// Fills runbook variables in a JSON headers/body string (`fillHttpStepJsonText`): when the input
/// parses as a JSON object or array, substitutes inside every JSON string/key and re-serializes so
/// quotes and newlines stay valid JSON; otherwise substitutes as plain text.
pub fn fill_http_step_json_text<'a, F>(text: &str, get_value: F) -> String
where
    F: Fn(&RunbookVariableReference) -> Option<&'a str>,
{
    if !text.contains("{{") {
        return text.to_string();
    }
    match serde_json::from_str::<Value>(text) {
        Ok(parsed @ (Value::Object(_) | Value::Array(_))) => {
            let filled = fill_json_value(&parsed, &get_value);
            serde_json::to_string(&filled)
                .unwrap_or_else(|_| replace_runbook_variable_references(text, &get_value))
        }
        _ => replace_runbook_variable_references(text, &get_value),
    }
}

/// Fills resolved runbook variables into an `HttpRequest` step's payload (`fillHttpStepConfig`).
pub fn fill_http_step_payload<'a, F>(payload: &Value, get_value: F) -> Value
where
    F: Fn(&RunbookVariableReference) -> Option<&'a str>,
{
    let Some(obj) = payload.as_object() else {
        return payload.clone();
    };
    let mut out = obj.clone();
    if let Some(url) = obj.get("url").and_then(Value::as_str) {
        out.insert(
            "url".to_string(),
            Value::String(replace_runbook_variable_references(url, &get_value)),
        );
    }
    if let Some(headers_json) = obj
        .get("headersJson")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        out.insert(
            "headersJson".to_string(),
            Value::String(fill_http_step_json_text(headers_json, &get_value)),
        );
    }
    if let Some(headers_obj) = obj.get("headers").filter(|v| v.is_object()) {
        out.insert(
            "headers".to_string(),
            fill_json_value(headers_obj, &get_value),
        );
    }
    if let Some(body) = obj
        .get("body")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        out.insert(
            "body".to_string(),
            Value::String(fill_http_step_json_text(body, &get_value)),
        );
    }
    if let Some(ca_var) = get_http_step_ca_certificate_variable(payload) {
        if let Some(ca_value) = get_value(&ca_var) {
            out.insert(
                "caCertificate".to_string(),
                Value::String(ca_value.to_string()),
            );
        }
    }
    Value::Object(out)
}

/// `value` as the parser of URLs writes it, in a path and in a query.
fn spellings_in_a_url(value: &str) -> impl Iterator<Item = String> + '_ {
    ["http://h/", "http://h/?"]
        .into_iter()
        .filter_map(move |before| {
            let url = Url::parse(&format!("{before}{value}")).ok()?;
            url.as_str().strip_prefix(before).map(str::to_string)
        })
}

/// `text`, which an HTTP request step records, with every secret value it was given hidden
/// (`redactHttpStepSecrets`): as it is, as `encodeURIComponent` writes it, and as the step's own
/// URL holds it, since a server's answer can quote the URL it was asked for (#16983).
pub fn redact_http_step_secrets(text: &str, secret_values: &[String]) -> String {
    let forms: Vec<String> = secret_values
        .iter()
        .filter(|value| !value.is_empty())
        .flat_map(|value| {
            [value.clone(), encode_uri_component(value)]
                .into_iter()
                .chain(spellings_in_a_url(value))
        })
        .collect();
    redact_secret_values(text, &forms)
}
