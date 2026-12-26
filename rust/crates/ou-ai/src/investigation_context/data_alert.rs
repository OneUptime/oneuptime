//! What the investigation of an alert about data is told of that data
//! ([`crate::investigation_facts`]): which run of a pipeline failed, what else writes the table,
//! and what it is built from.

use super::{Reads, Subject};
use crate::ai_memory::MemorySubjectKind;
use crate::investigation_facts::installed_investigation_facts;
use crate::redaction::{RedactionOptions, ToolResultSerializer};

/// The "## Data Observability" section; empty for an incident, and for an alert about no data.
pub(super) async fn section(reads: &Reads<'_>, subject: &Subject) -> Result<String, String> {
    let facts = installed_investigation_facts();
    let Some(facts) = facts.filter(|_| subject.kind == MemorySubjectKind::Alert) else {
        return Ok(String::new());
    };
    let told = facts.data_alert(subject.id, reads.audience).await?;
    // The error of a failed run may name what the run signed in with.
    let options = RedactionOptions::default();
    Ok(ToolResultSerializer::redact_and_omit_embedded_data(&told, options).text)
}
