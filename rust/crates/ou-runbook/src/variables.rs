//! Runbook variables, placeholder parsing, per-Runner secret access checks,
//! and claim-time SSH / kubeconfig credential construction (#14102).
//!
//! Mirrors Node's `RunbookVariableReference.ts`, `RunbookVariableProblems.ts`,
//! `RunbookJobVariableFields.ts`, `RunbookVariableResolver.ts`,
//! `RunbookJobVariables` (`JobVariables.ts`), `SshHostKey.ts`, and
//! `SshHostKeyFingerprint.ts`.

use crate::governance::{RunbookStepType, RunnerJob};
use crate::kubectl_policy::js_trim;
use crate::ssh_step::SshHostKey;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fmt;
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

fn payload_str<'a>(payload: &'a Value, key: &str) -> &'a str {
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
            if row.runner_ids.contains(&runner_id) {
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
