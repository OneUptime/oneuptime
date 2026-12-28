//! What a test of a cloud connection looks at (Node's `testConnection`): it signs in, and then
//! reads as the connection's first read will - the same calls of the same clients, filed as the
//! same resources - only as far as somebody waits at the form for it. So what a test counts is
//! what the reads find, and what a read fails with fails the test.
//!
//! - `aws`: who the role or the key is, how many accounts its organization has, and the
//!   resources that report to CloudWatch;
//! - `azure`: the subscriptions the app may read, and their resources of the types OneUptime
//!   reads;
//! - `gcp`: the projects, and their resources that report to Cloud Monitoring.

mod aws;
mod azure;
mod gcp;

use super::aws_read::CLOUD_READ_MAX_REQUESTS;
use super::resource_sync::top_values;
use crate::cloud_costs::records::{ReadBudget, ReadError};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Utc};
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use std::collections::BTreeMap;
use std::time::Duration;

/// How long a test looks around before it answers with what it has found.
const MAX_DURATION: Duration = Duration::from_secs(45);
/// The Regions, subscriptions or projects a test counts the resources of.
const MAX_PLACES: usize = 3;

/// What a test found (`CloudConnectionTestResult`).
#[derive(Debug, Default)]
pub struct FirstLook {
    /// The accounts, subscriptions or projects the connection reads, as its cloud shows them.
    pub accounts: Vec<String>,
    /// The same, by their ids.
    pub account_ids: Vec<String>,
    /// The resources it found, by what tells each from every other.
    resources: BTreeMap<String, MonitoredResource>,
    /// Whether the first read may find more.
    pub is_sample: bool,
    /// What it found, in words.
    pub message: String,
}

impl FirstLook {
    fn add(&mut self, resource: MonitoredResource) {
        self.resources
            .insert(resource.identity_key().to_string(), resource);
    }

    /// How many resources it found.
    pub fn resource_count(&self) -> usize {
        self.resources.len()
    }

    /// How many of each type, the most first, as a read's summary counts them.
    pub fn resource_types(&self) -> Vec<(String, i64)> {
        self.top_of(|resource| resource.resource_type.as_str())
    }

    /// How many in each Region, the most first.
    pub fn regions(&self) -> Vec<(String, i64)> {
        self.top_of(|resource| resource.region.as_str())
    }

    fn top_of(&self, value: impl Fn(&MonitoredResource) -> &str) -> Vec<(String, i64)> {
        let counted: Vec<(String, i64)> = self
            .resources
            .values()
            .map(|resource| (value(resource).to_string(), 1))
            .collect();
        top_values(&counted)
    }
}

/// Signs a connection in and looks at what its first read will find. It signs in anew, whatever
/// the reads hold of an earlier sign-in; of a connection that `is_saved`, what it finds of an AWS
/// role holds for the reads.
pub async fn first_look(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    is_saved: bool,
    now: DateTime<Utc>,
) -> Result<FirstLook, CloudError> {
    let clouds = clouds.signing_in_anew();
    let budget = ReadBudget::new(CLOUD_READ_MAX_REQUESTS, MAX_DURATION);
    match settings.provider.as_str() {
        "aws" => aws::look(&clouds, settings, is_saved, &budget).await,
        "azure" => azure::look(&clouds, settings, &budget).await,
        _ => gcp::look(&clouds, settings, now, &budget).await,
    }
}

/// What stopped a look, as the test says it.
fn stopped(error: ReadError, cloud: &str) -> CloudError {
    match error {
        ReadError::Cloud(error) => error,
        ReadError::BudgetSpent => CloudError {
            message: format!(
                "Signed in, but {cloud} did not answer within the {} seconds a test takes. Test again in a few minutes.",
                MAX_DURATION.as_secs()
            ),
            kind: FailureKind::Unavailable,
            status: None,
            body: String::new(),
        },
    }
}

/// "1 resource", "12 resources".
fn counted(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopped_maps_budget_spent_and_passes_cloud_error_through() {
        let spent = stopped(ReadError::BudgetSpent, "AWS");
        assert_eq!(spent.kind, FailureKind::Unavailable);
        assert!(spent.message.contains("AWS"));
        assert!(spent.message.contains(&MAX_DURATION.as_secs().to_string()));

        let auth = CloudError::from_status("denied", 403, String::new());
        let passed = stopped(ReadError::Cloud(auth.clone()), "GCP");
        assert_eq!(passed.message, auth.message);
        assert_eq!(passed.kind, auth.kind);

        assert_eq!(counted(1, "resource"), "1 resource");
        assert_eq!(counted(3, "resource"), "3 resources");
    }
}
