//! One adapter per tool (`ToolImportAdapterRegistry`). Each reads its tool's
//! API with the person's key and returns what it read as a
//! [`ToolImportSnapshot`]; it never writes to OneUptime.
//!
//! The tools whose adapters are not ported yet are refused when a read is
//! asked for, with a message naming the issue that tracks them, so nothing
//! claims to read what it cannot.

#[cfg(test)]
pub mod fixture_api;
pub mod grafana_on_call;
#[cfg(test)]
mod grafana_on_call_fixtures;
pub mod incident_io;
#[cfg(test)]
mod incident_io_fixtures;
pub mod opsgenie;
pub mod pagerduty;
pub mod splunk_on_call;
#[cfg(test)]
mod splunk_on_call_fixtures;

use super::catalog::definition;
use super::http::ReadError;
use super::support::{ReadContext, ReadSettings};
use super::types::{ToolImportSnapshot, ToolImportSource};

/// `DEFAULT_ESCALATE_AFTER_IN_MINUTES`: how long a level waits when the tool does not say.
pub const DEFAULT_ESCALATE_AFTER_IN_MINUTES: f64 = 30.0;

/// The issue that tracks the tools not read yet.
pub const NOT_PORTED_ISSUE: &str = "https://github.com/OneUptime/oneuptime/issues/14473";

/// Whether OneUptime reads `source` (an API adapter is ported).
pub fn is_supported(source: ToolImportSource) -> bool {
    matches!(
        source,
        ToolImportSource::PagerDuty
            | ToolImportSource::OpsGenie
            | ToolImportSource::IncidentIo
            | ToolImportSource::SplunkOnCall
            | ToolImportSource::GrafanaOnCall
    )
}

/// What a person is told when they ask for a tool that is not read yet.
pub fn not_supported_message(source: ToolImportSource) -> String {
    format!(
        "OneUptime cannot import from {} yet. Importing from it is tracked in {NOT_PORTED_ISSUE}.",
        definition(source).title
    )
}

/// Reads the tool `settings` name.
pub async fn read(
    settings: &ReadSettings,
    context: &ReadContext,
) -> Result<ToolImportSnapshot, ReadError> {
    match settings.source {
        ToolImportSource::PagerDuty => pagerduty::read(settings, context).await,
        ToolImportSource::OpsGenie => opsgenie::read(settings, context).await,
        ToolImportSource::IncidentIo => incident_io::read(settings, context).await,
        ToolImportSource::SplunkOnCall => splunk_on_call::read(settings, context).await,
        ToolImportSource::GrafanaOnCall => grafana_on_call::read(settings, context).await,
        other => Err(ReadError::Read(not_supported_message(other))),
    }
}
