//! Node's `KubectlOutputRedactor` (and `GenericOutputRedactor`, its copy). PORT IN PROGRESS.

/// The marker every masked value is replaced with.
pub const REDACTED_MARKER: &str = "[redacted]";

/// A redactor's answer: the text with its secrets masked, and how many values it masked.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutputRedaction {
    pub text: String,
    /// How many values, blocks or tokens were masked.
    pub redaction_count: usize,
}

/// Node's `KubectlOutputRedactor.redact`.
pub fn redact_kubectl_output(text: &str) -> OutputRedaction {
    OutputRedaction {
        text: text.to_string(),
        redaction_count: 0,
    }
}
