//! What a test of an AWS connection finds: who the role or the access key is, how many accounts
//! its organization has, the Regions where resources report to CloudWatch, and what reports in
//! the first of them.

use super::{counted, stopped, FirstLook, MAX_PLACES};
use crate::cloud_costs::aws::{is_organization, list_organization_accounts, organizations_region};
use crate::cloud_costs::records::{organization_limit_warning, ReadBudget, ReadError};
use crate::cloud_reads::aws_catalog::{AwsNamespaceKeyMetrics, ALL_COMMERCIAL_REGIONS};
use crate::cloud_reads::aws_cloudwatch::ListedMetric;
use crate::cloud_reads::aws_read::{
    configured_regions, namespaces_for, read_pair, regions_not_read, resolve_series, Reader,
    CONCURRENCY,
};
use crate::cloud_savings::aws::{
    caller_identity, sign_in_with_options, sts_region, AssumeRoleOptions,
};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings};
use crate::cloud_savings::clouds::Clouds;
use futures::stream::{self, StreamExt};

const CLOUD: &str = "AWS";

/// The services nearly every account has resources of: asked for first, in every Region
/// (`TEST_PROBE_NAMESPACES`).
const COMMON_NAMESPACES: [&str; 4] = ["AWS/EC2", "AWS/RDS", "AWS/Lambda", "AWS/ApplicationELB"];

pub(super) async fn look(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    is_saved: bool,
    budget: &ReadBudget,
) -> Result<FirstLook, CloudError> {
    let sts = sts_region(settings);
    let options = AssumeRoleOptions {
        no_cache: true,
        keeps_verdict: is_saved,
    };
    let call = sign_in_with_options(clouds, settings, sts, "", options).await?;
    let account = caller_identity(clouds, call.keys(), sts).await?.account;

    // An organization's reads begin with the list of its accounts.
    let mut organization = None;
    if is_organization(settings) {
        let region = organizations_region(settings);
        let listed = list_organization_accounts(clouds, call.keys(), region, budget)
            .await
            .map_err(|error| {
                let mut error = stopped(error, CLOUD);
                error.message = format!(
                    "Signed in to AWS account {account}, but the accounts of its organization could not be listed: {}",
                    error.message
                );
                error
            })?;
        organization = Some(listed.len());
    }

    let reader = Reader {
        clouds,
        keys: call.keys(),
        budget,
    };
    let configured = configured_regions(settings);
    let regions: Vec<String> = if configured.is_empty() {
        ALL_COMMERCIAL_REGIONS
            .iter()
            .map(|region| (*region).to_string())
            .collect()
    } else {
        configured.clone()
    };
    let mut swept = reader
        .sweep_of(&regions, Some(&COMMON_NAMESPACES))
        .await
        .map_err(|error| stopped(error, CLOUD))?;
    let mut has_answered = true;
    if swept.active_pairs.is_empty() {
        // Nothing of the common services: the account may use others alone.
        match reader.sweep(&regions).await {
            Ok(of_every_service) => swept = of_every_service,
            // The time is up: what the other services have, the first read finds.
            Err(ReadError::BudgetSpent) => has_answered = false,
            Err(ReadError::Cloud(error)) => return Err(error),
        }
    }

    let mut found = FirstLook {
        accounts: vec![account.clone()],
        account_ids: vec![account.clone()],
        is_sample: true,
        ..FirstLook::default()
    };
    let error = count_resources(&reader, &swept.active_pairs, &account, &mut found).await;
    let count = found.resource_count();
    if let (0, Some(error)) = (count, error) {
        return Err(stopped(error, CLOUD));
    }
    let words = if count > 0 {
        let resources = counted(count, "resource");
        format!("Signed in to AWS account {account} and found {resources} reporting to CloudWatch.")
    } else if has_answered {
        format!("Signed in to AWS account {account}, but found no resources reporting to CloudWatch in the last three hours.")
    } else {
        format!("Signed in to AWS account {account}. EC2, RDS, Lambda and the load balancers have no resources reporting to CloudWatch, and the other services did not all answer in the time a test takes. The first read asks them all.")
    };
    let mut said = vec![words];
    let mut not_read: Vec<String> = swept.unreachable_regions.clone();
    if !configured.is_empty() {
        for region in &swept.disabled_regions {
            if !not_read.contains(region) {
                not_read.push(region.clone());
            }
        }
    }
    if !not_read.is_empty() {
        said.push(regions_not_read(&not_read));
    }
    if let Some(accounts) = organization {
        said.push(
            organization_limit_warning(accounts, "accounts").unwrap_or_else(|| {
                format!(
                    "The organization has {}; each is read through the role the StackSet puts in it.",
                    counted(accounts, "account")
                )
            }),
        );
    }
    found.message = said.join(" ");
    Ok(found)
}

/// Counts the resources of the first Regions that have some: a page of every service's. Answers
/// the first error of a service that could not be asked, which matters when nothing was found.
async fn count_resources(
    reader: &Reader<'_>,
    active_pairs: &[String],
    account: &str,
    found: &mut FirstLook,
) -> Option<ReadError> {
    let mut regions: Vec<&str> = Vec::new();
    for (region, _) in active_pairs.iter().filter_map(|pair| read_pair(pair)) {
        if !regions.contains(&region) {
            regions.push(region);
        }
    }
    let services: Vec<(&str, &AwsNamespaceKeyMetrics)> = regions
        .iter()
        .take(MAX_PLACES)
        .flat_map(|region| {
            namespaces_for(region)
                .into_iter()
                .map(move |namespace| (*region, namespace))
        })
        .collect();
    let asks: Vec<_> = services
        .iter()
        .map(|(region, namespace)| reader.first_listed(region, namespace))
        .collect();
    let answers: Vec<Result<Vec<ListedMetric>, ReadError>> =
        stream::iter(asks).buffered(CONCURRENCY).collect().await;
    let mut first_error = None;
    for ((region, _), answer) in services.iter().zip(answers) {
        match answer {
            Ok(listed) => {
                for metric in &listed {
                    if let Some(resource) = resolve_series(metric, account, region) {
                        found.add(resource);
                    }
                }
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    first_error
}
