//! What a telemetry scan did not read, in the sentences of `ScanWarnings.ts`. The Dashboard
//! finds a warning's translation by its exact words: one worded otherwise stays in English for
//! everybody.

use super::{TelemetrySampleSource, TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE};

/// Findings are read by everyone with access to Data Security, such conversations are not.
pub(super) const RESTRICTED_CONVERSATIONS: &str =
    "Not read: this service holds a company AI tool's conversations, which only Project Owners and Project Admins may read, and findings are read by everyone with access to Data Security.";

/// A read of some of a service's metrics failed.
pub(super) const SOME_METRICS_UNREAD: &str =
    "Could not read some of this service's metrics in this scan; the next scan reads them again.";

/// The scan was out of time or bytes before it came to all of a service's metrics.
pub(super) const METRICS_OUT_OF_BUDGET: &str =
    "The scan read as much as it may this time: some of this service's metrics were not read.";

/// The scan was out of bytes before it had looked at all it read for a store.
pub(super) const SAMPLE_OUT_OF_BUDGET: &str =
    "The scan read as much as it may this time: part of this sample was not classified.";

/// The records of `source` could not be read.
pub(super) const fn unread(source: TelemetrySampleSource) -> &'static str {
    match source {
        TelemetrySampleSource::Logs => {
            "Could not read this service's logs in this scan; the next scan reads them again."
        }
        TelemetrySampleSource::Traces => {
            "Could not read this service's spans in this scan; the next scan reads them again."
        }
        TelemetrySampleSource::Exceptions => {
            "Could not read this service's exceptions in this scan; the next scan reads them again."
        }
        TelemetrySampleSource::AiConversations => {
            "Could not read this service's AI calls in this scan; the next scan reads them again."
        }
        TelemetrySampleSource::RumLogs => {
            "Could not read this RUM application's logs in this scan; the next scan reads them again."
        }
        TelemetrySampleSource::RumSpans => {
            "Could not read this RUM application's spans in this scan; the next scan reads them again."
        }
        TelemetrySampleSource::RumSessions => {
            "Could not read this RUM application's sessions in this scan; the next scan reads them again."
        }
        TelemetrySampleSource::Metrics => {
            "Could not read this service's metrics in this scan; the next scan reads them again."
        }
    }
}

/// The service, or the RUM application, that a store belongs to was deleted.
pub(super) const fn owner_gone(is_rum_application: bool) -> &'static str {
    if is_rum_application {
        "No RUM application with this ID exists any more; its telemetry is kept until its retention ends."
    } else {
        "No service with this ID exists any more; its telemetry is kept until its retention ends."
    }
}

/// A store has more attributes than a scan keeps apart.
pub(super) fn too_many_attributes() -> String {
    format!("More than {TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE} different attributes: the ones after them were not read.")
}
