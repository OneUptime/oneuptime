//! The resource each CloudWatch series a read lists is filed under, held to what the
//! TypeScript resolver the Dashboard and Node's read used answers for it
//! (`resolveCloudMonitoredResource`, `buildCloudMonitoredResourceIdentifier`,
//! `getCloudMonitoredResourceNameCandidates`): series of every resource rule, written down by
//! `Scripts/RustCodegen/GenerateCloudReadCatalog.js` with the TypeScript's answers.

use ou_domain_core::cloud_reads::monitored::{identifier_of, name_candidates, resolve_series};
use serde::Deserialize;
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Expected {
    resource_type: String,
    name: String,
    provider_resource_id: String,
    account_id: String,
    region: String,
    identity_key: String,
    telemetry_attributes: BTreeMap<String, String>,
    identifier: String,
    name_candidates: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    namespace: String,
    dimensions: BTreeMap<String, String>,
    account_id: String,
    region: String,
    resource: Option<Expected>,
}

#[test]
fn every_series_is_filed_as_the_typescript_files_it() -> TestResult {
    let fixtures: Vec<Fixture> =
        serde_json::from_str(include_str!("fixtures/aws_cloudwatch_resources.json"))?;
    assert!(fixtures.len() > 150, "{}", fixtures.len());
    let mut wrong = Vec::new();
    for fixture in &fixtures {
        let dimensions: Vec<(String, String)> = fixture
            .dimensions
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        let resolved = resolve_series(
            &fixture.namespace,
            &dimensions,
            &fixture.account_id,
            &fixture.region,
        );
        let said = format!(
            "{} {:?} in {:?}/{:?}",
            fixture.namespace, fixture.dimensions, fixture.account_id, fixture.region
        );
        match (&resolved, &fixture.resource) {
            (None, None) => {}
            (Some(resource), Some(expected)) => {
                let checks = [
                    ("type", &resource.resource_type, &expected.resource_type),
                    ("name", &resource.name, &expected.name),
                    (
                        "provider id",
                        &resource.provider_resource_id,
                        &expected.provider_resource_id,
                    ),
                    ("account", &resource.account_id, &expected.account_id),
                    ("region", &resource.region, &expected.region),
                    ("identity", &resource.identity_key, &expected.identity_key),
                ];
                for (what, got, want) in checks {
                    if got != want {
                        wrong.push(format!("{said}: {what} is {got:?}, not {want:?}"));
                    }
                }
                if resource.telemetry_attributes != expected.telemetry_attributes {
                    wrong.push(format!(
                        "{said}: attributes are {:?}, not {:?}",
                        resource.telemetry_attributes, expected.telemetry_attributes
                    ));
                }
                if identifier_of(resource) != expected.identifier {
                    wrong.push(format!(
                        "{said}: identifier is {}, not {}",
                        identifier_of(resource),
                        expected.identifier
                    ));
                }
                if name_candidates(resource) != expected.name_candidates {
                    wrong.push(format!(
                        "{said}: names are {:?}, not {:?}",
                        name_candidates(resource),
                        expected.name_candidates
                    ));
                }
            }
            (got, want) => wrong.push(format!(
                "{said}: filed under {:?}, not {:?}",
                got.as_ref().map(|resource| &resource.resource_type),
                want.as_ref().map(|resource| &resource.resource_type)
            )),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
