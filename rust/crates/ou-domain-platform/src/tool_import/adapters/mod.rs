//! One adapter per tool (`ToolImportAdapterRegistry`). Each reads its tool's
//! API with the person's key and returns what it read as a
//! [`ToolImportSnapshot`]; it never writes to OneUptime. Uptime Kuma has no
//! API: the file the person uploads is read at once ([`uptime_kuma::read_file`]).

pub mod atlassian_statuspage;
#[cfg(test)]
mod atlassian_statuspage_fixtures;
pub mod better_stack;
#[cfg(test)]
mod better_stack_fixtures;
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
pub mod pingdom;
#[cfg(test)]
mod pingdom_fixtures;
pub mod splunk_on_call;
#[cfg(test)]
mod splunk_on_call_fixtures;
pub mod status_cake;
#[cfg(test)]
mod status_cake_fixtures;
pub mod uptime_kuma;
#[cfg(test)]
mod uptime_kuma_fixtures;
pub mod uptime_robot;
#[cfg(test)]
mod uptime_robot_fixtures;

use super::http::ReadError;
use super::support::{ReadContext, ReadSettings};
use super::types::{ToolImportSnapshot, ToolImportSource};

/// `DEFAULT_ESCALATE_AFTER_IN_MINUTES`: how long a level waits when the tool does not say.
pub const DEFAULT_ESCALATE_AFTER_IN_MINUTES: f64 = 30.0;

/// What a read of a tool read from a file is told (`validateReadRequest`).
pub const READ_FROM_A_FILE_MESSAGE: &str =
    "Uptime Kuma is read from a file. Choose the file to read.";

/// Reads the tool `settings` name (`getAdapter(source).read`).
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
        ToolImportSource::UptimeRobot => uptime_robot::read(settings, context).await,
        ToolImportSource::AtlassianStatuspage => {
            atlassian_statuspage::read(settings, context).await
        }
        ToolImportSource::BetterStack => better_stack::read(settings, context).await,
        ToolImportSource::Pingdom => pingdom::read(settings, context).await,
        ToolImportSource::StatusCake => status_cake::read(settings, context).await,
        ToolImportSource::UptimeKuma => Err(ReadError::Read(READ_FROM_A_FILE_MESSAGE.into())),
    }
}
