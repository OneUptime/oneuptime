//! What a test of a Google Cloud connection finds: its projects, and the resources of every type
//! that reported to Cloud Monitoring in the first of them within the last half hour.

use super::{counted, stopped, FirstLook, MAX_PLACES};
use crate::cloud_costs::gcp::{read_key, resolve_projects, sign_in};
use crate::cloud_costs::records::{organization_limit_warning, ReadBudget, ReadError};
use crate::cloud_reads::gcp_catalog::{metrics_to_ask, GcpReadMetric, OpsAgentAsk};
use crate::cloud_reads::gcp_read::{resolve_series, Monitoring, TimeSeries, CONCURRENCY};
use crate::cloud_reads::windows::{MetricWindow, GCP_METRIC_DELAY_MS};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Duration, Utc};
use futures::stream::{self, StreamExt};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};

const CLOUD: &str = "Google Cloud";
/// The time each point of a series stands for (`alignmentPeriodSeconds`).
const PERIOD_SECONDS: i64 = 300;
const MINUTE_MS: i64 = 60 * 1000;

/// The last half hour that Cloud Monitoring has points of.
fn last_half_hour(now: DateTime<Utc>) -> MetricWindow {
    let since_the_minute = now.timestamp_millis().rem_euclid(MINUTE_MS);
    let end = now - Duration::milliseconds(since_the_minute + GCP_METRIC_DELAY_MS);
    MetricWindow {
        period_seconds: PERIOD_SECONDS,
        start: end - Duration::minutes(30),
        end,
    }
}

pub(super) async fn look(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<FirstLook, CloudError> {
    let key = read_key(settings)?;
    let token = sign_in(clouds, settings, &key)
        .await
        .map_err(|error| stopped(error, CLOUD))?;
    // The projects it names, or an organization's, listed as its reads list them.
    let mut state = Map::new();
    let projects = resolve_projects(clouds, settings, &key, &mut state, now, budget)
        .await
        .map_err(|error| {
            let mut error = stopped(error, CLOUD);
            error.message = format!(
                "Signed in, but the projects of the organization could not be listed: {}",
                error.message
            );
            error
        })?;
    if projects.is_empty() {
        return Err(CloudError::settings(
            "The key names no project: list the projects to read under Projects.",
        ));
    }

    // The first metric of every resource type, as a first read asks for them.
    let window = last_half_hour(now);
    let monitoring = Monitoring {
        clouds,
        token: &token,
        budget,
    };
    let metrics = metrics_to_ask(&HashSet::new(), None, OpsAgentAsk::None);
    let asked: Vec<(&str, &GcpReadMetric)> = projects
        .iter()
        .take(MAX_PLACES)
        .flat_map(|project| {
            metrics
                .iter()
                .map(move |metric| (project.as_str(), *metric))
        })
        .collect();
    let calls: Vec<_> = asked
        .iter()
        .map(|(project, metric)| {
            monitoring.list_time_series_over(project, metric, &window, PERIOD_SECONDS, None, 1)
        })
        .collect();
    let answers: Vec<Result<Vec<TimeSeries>, ReadError>> =
        stream::iter(calls).buffered(CONCURRENCY).collect().await;

    let mut found = FirstLook {
        accounts: projects.clone(),
        account_ids: projects.clone(),
        is_sample: true,
        ..FirstLook::default()
    };
    // Whether each project answered at all, else what it answered first.
    let mut read: BTreeMap<&str, Option<CloudError>> = BTreeMap::new();
    for ((project, _), answer) in asked.iter().zip(answers) {
        match answer.map_err(|error| stopped(error, CLOUD)) {
            Ok(series) => {
                read.insert(*project, None);
                for resource in series.iter().filter_map(resolve_series) {
                    found.add(resource);
                }
            }
            // What fails the reads of every project: a refused key, an API that is off.
            Err(error)
                if matches!(
                    error.kind,
                    FailureKind::Authentication | FailureKind::Settings
                ) =>
            {
                return Err(error)
            }
            Err(error) => {
                read.entry(*project).or_insert(Some(error));
            }
        }
    }
    let count = found.resource_count();
    let answered: Vec<&str> = read
        .iter()
        .filter(|(_, error)| error.is_none())
        .map(|(project, _)| *project)
        .collect();
    let words = if count > 0 {
        let (resources, places) = (
            counted(count, "resource"),
            counted(answered.len(), "project"),
        );
        format!("Signed in and found {resources} reporting to Cloud Monitoring in {places}.")
    } else {
        let places = answered.join(", ");
        format!("Signed in to {places}, but found no resources reporting to Cloud Monitoring in the last half hour.")
    };
    let mut said = vec![words];
    for (project, error) in read {
        let Some(error) = error else {
            continue;
        };
        // Nothing was found, and this is why.
        if count == 0 {
            return Err(error);
        }
        said.push(format!(
            "Could not read project {project}: {}",
            error.message
        ));
    }
    if let Some(projects) = state
        .get("organizationAccountCount")
        .and_then(Value::as_u64)
        .and_then(|count| usize::try_from(count).ok())
    {
        said.push(match organization_limit_warning(projects, "projects") {
            Some(warning) => warning,
            None if projects == 0 => {
                "Google Cloud lists no project of the organization to the service account, so the key's own project is read."
                    .to_string()
            }
            None => format!("The organization has {}.", counted(projects, "project")),
        });
    }
    found.message = said.join(" ");
    Ok(found)
}
