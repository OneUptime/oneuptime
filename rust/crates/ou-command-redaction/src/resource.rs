//! Node's `ResourceOutputRedactor`. PORT IN PROGRESS.

use crate::OutputRedaction;
use ou_resource_policy::AiResourceType;

/// Node's `redactResourceCommandOutputWithCount`.
pub fn redact_resource_command_output_with_count(
    resource_type: AiResourceType,
    program: &str,
    text: &str,
) -> OutputRedaction {
    if program == "db" {
        return crate::database::redact_database_output(resource_type, program, text);
    }
    crate::generic::redact_kubectl_output(text)
}

/// Node's `redactResourceCommandOutput`: the text alone.
pub fn redact_resource_command_output(
    resource_type: AiResourceType,
    program: &str,
    text: &str,
) -> String {
    redact_resource_command_output_with_count(resource_type, program, text).text
}
