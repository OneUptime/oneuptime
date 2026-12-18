//! Node's `DatabaseQueryRedactor` (packages/Common/Utils/AiRemediation/Resource): the `db`
//! program's hook. PORT PENDING: this stub passes text through unchanged.

use crate::OutputRedaction;
use ou_resource_policy::AiResourceType;

/// What a string or number literal becomes (inside its quotes for a string).
pub const DATABASE_LITERAL_PLACEHOLDER: &str = "?";

/// Node's `redactDatabaseOutput`: the `db` program's output with its query literals normalized
/// and the credentials only database output carries masked.
pub fn redact_database_output(
    _resource_type: AiResourceType,
    _program: &str,
    text: &str,
) -> OutputRedaction {
    OutputRedaction {
        text: text.to_string(),
        redaction_count: 0,
    }
}
