//! What App Platforms environments and apps cost (`Types/Cloud/CloudPlatformCosts`):
//! each platform's costs are billed under its own services, in its
//! environment's account and Region, and an app's under its resource.

use super::accounts::{id_text, refused_by_store};
use super::numbers::sum_of;
use crate::AnalyticsApiError;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_schema_ir::find_pg_table;
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;

/// What AWS tags an Elastic Beanstalk environment's resources with: its name.
pub const ELASTIC_BEANSTALK_ENVIRONMENT_TAG: &str = "elasticbeanstalk:environment-name";

/// Elastic Beanstalk's platform (`ManagedCloudPlatform.AwsElasticBeanstalk`): its costs are
/// found by the tag AWS puts on what an environment runs, not by a service of its own.
pub const ELASTIC_BEANSTALK: &str = "aws_elastic_beanstalk";

/// The services each platform is billed under (`CLOUD_PLATFORM_BILLED_SERVICES`).
pub fn billed_services(platform: &str) -> &'static [&'static str] {
    match platform {
        "aws_ecs" => &["Amazon Elastic Container Service"],
        "aws_app_runner" => &["AWS App Runner"],
        "gcp_cloud_run" => &["Cloud Run"],
        "gcp_app_engine" => &["App Engine"],
        "azure_container_apps" => &["Azure Container Apps"],
        "azure_container_instances" => &["Container Instances"],
        "azure_app_service" => &["Azure App Service"],
        _ => &[],
    }
}

/// Every service any platform is billed under: what a read by app asks for
/// (`CLOUD_PLATFORM_ALL_BILLED_SERVICES`).
pub const CLOUD_PLATFORM_ALL_BILLED_SERVICES: [&str; 7] = [
    "Amazon Elastic Container Service",
    "AWS App Runner",
    "Cloud Run",
    "App Engine",
    "Azure Container Apps",
    "Container Instances",
    "Azure App Service",
];

/// The part of a resource's ID before its app's name, by platform.
fn app_name_segment(platform: &str) -> Option<&'static str> {
    match platform {
        "aws_app_runner" => Some("service"),
        "gcp_cloud_run" | "gcp_app_engine" => Some("services"),
        "azure_container_apps" => Some("containerapps"),
        "azure_container_instances" => Some("containergroups"),
        "azure_app_service" => Some("sites"),
        _ => None,
    }
}

/// The app a billed resource is of, by its ID (`getCloudPlatformBilledAppName`).
pub fn billed_app_name(platform: &str, resource_id: &str) -> Option<String> {
    let segment = app_name_segment(platform)?;
    if resource_id.is_empty() {
        return None;
    }
    let id = resource_id.trim();
    let path = if id.starts_with("arn:") {
        id.split(':').skip(5).collect::<Vec<_>>().join(":")
    } else {
        id.to_string()
    };
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    parts
        .windows(2)
        .find(|pair| pair[0].to_lowercase() == segment)
        .map(|pair| pair[1].to_string())
}

/// An App Platforms environment, as a breakdown names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformEnvironment {
    /// Its OneUptime ID.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its platform (`ManagedCloudPlatform`).
    pub platform: String,
    /// Its cloud.
    pub provider: String,
    /// The account's ID in its cloud.
    pub account_id: String,
    /// Its Region.
    pub region: String,
}

/// An app of an environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformApp {
    /// Its OneUptime ID.
    pub id: String,
    /// The environment it runs in.
    pub environment_id: String,
    /// Its name.
    pub name: String,
    /// What keeps two apps of one name apart: an Elastic Beanstalk environment's name.
    pub group_name: Option<String>,
}

/// The project's environments and apps (`CloudCostPlatformLists`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlatformLists {
    /// Its environments.
    pub environments: Vec<PlatformEnvironment>,
    /// Its apps.
    pub apps: Vec<PlatformApp>,
}

/// A sum of costs by account, Region, service and, for apps, resource.
#[derive(Debug, Clone, PartialEq)]
pub struct PlatformCostRow {
    /// The account's ID in its cloud.
    pub account_id: String,
    /// The Region.
    pub region: String,
    /// The service.
    pub service: String,
    /// The resource, "" when the read is not by resource.
    pub resource_id: String,
    /// What the costs came to.
    pub amount: f64,
}

/// A sum of the costs carrying a tag, by account, Region and the tag's value.
#[derive(Debug, Clone, PartialEq)]
pub struct TaggedCostRow {
    /// The account's ID in its cloud.
    pub account_id: String,
    /// The Region.
    pub region: String,
    /// The tag's value, "" for the costs without it.
    pub value: String,
    /// What the costs came to.
    pub amount: f64,
}

/// What a breakdown by environment or app found (`CloudPlatformCostShares`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlatformShares {
    /// Each environment's or app's cost, by its ID, the costliest first.
    pub shares: Vec<(String, f64)>,
    /// What an environment is billed that is no one app's.
    pub not_one_app: f64,
    /// What is no environment's at all.
    pub other: f64,
    /// Everything the rows add up to.
    pub total: f64,
}

fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn find_environment<'a>(
    account_id: &str,
    region: &str,
    service: &str,
    environments: &'a [PlatformEnvironment],
) -> Option<&'a PlatformEnvironment> {
    let of_service: Vec<&PlatformEnvironment> = environments
        .iter()
        .filter(|environment| {
            same(&environment.account_id, account_id)
                && billed_services(&environment.platform)
                    .iter()
                    .any(|billed| same(billed, service))
        })
        .collect();
    if let Some(found) = of_service
        .iter()
        .find(|environment| same(&environment.region, region))
    {
        return Some(found);
    }
    match of_service.as_slice() {
        [only] if region.is_empty() => Some(only),
        _ => None,
    }
}

fn find_elastic_beanstalk_environment<'a>(
    row: &TaggedCostRow,
    environments: &'a [PlatformEnvironment],
) -> Option<&'a PlatformEnvironment> {
    let of_account: Vec<&PlatformEnvironment> = environments
        .iter()
        .filter(|environment| {
            environment.platform == ELASTIC_BEANSTALK
                && same(&environment.account_id, &row.account_id)
        })
        .collect();
    if let Some(found) = of_account
        .iter()
        .find(|environment| same(&environment.region, &row.region))
    {
        return Some(found);
    }
    match of_account.as_slice() {
        [only] if row.region.is_empty() => Some(only),
        _ => None,
    }
}

fn sorted_shares(amounts: BTreeMap<String, f64>) -> Vec<(String, f64)> {
    let mut shares: Vec<(String, f64)> = amounts
        .into_iter()
        .filter(|(_, amount)| amount.abs() >= 0.005)
        .collect();
    shares.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    shares
}

/// Whether any environment is an Elastic Beanstalk one: read by its tag.
pub fn has_elastic_beanstalk(environments: &[PlatformEnvironment]) -> bool {
    environments
        .iter()
        .any(|environment| environment.platform == ELASTIC_BEANSTALK)
}

/// Each environment's cost (`assignCloudCostsToEnvironments`).
pub fn assign_to_environments(
    rows: &[PlatformCostRow],
    tagged_rows: &[TaggedCostRow],
    environments: &[PlatformEnvironment],
) -> PlatformShares {
    let mut amounts: BTreeMap<String, f64> = BTreeMap::new();
    let mut assigned = 0.0;
    for row in rows {
        if let Some(environment) =
            find_environment(&row.account_id, &row.region, &row.service, environments)
        {
            *amounts.entry(environment.id.clone()).or_default() += row.amount;
            assigned += row.amount;
        }
    }
    for row in tagged_rows.iter().filter(|row| !row.value.is_empty()) {
        if let Some(environment) = find_elastic_beanstalk_environment(row, environments) {
            *amounts.entry(environment.id.clone()).or_default() += row.amount;
            assigned += row.amount;
        }
    }
    let total: f64 = sum_of(rows.iter().map(|row| row.amount));
    PlatformShares {
        shares: sorted_shares(amounts),
        not_one_app: 0.0,
        other: total - assigned,
        total,
    }
}

/// Each app's cost (`assignCloudCostsToApps`).
pub fn assign_to_apps(
    rows: &[PlatformCostRow],
    resource_rows: &[PlatformCostRow],
    tagged_rows: &[TaggedCostRow],
    lists: &PlatformLists,
) -> PlatformShares {
    let mut amounts: BTreeMap<String, f64> = BTreeMap::new();
    let mut to_apps = 0.0;
    let mut to_environments = 0.0;
    let apps_of = |environment_id: &str| -> Vec<&PlatformApp> {
        lists
            .apps
            .iter()
            .filter(|app| app.environment_id == environment_id)
            .collect()
    };
    for row in resource_rows {
        let Some(environment) = find_environment(
            &row.account_id,
            &row.region,
            &row.service,
            &lists.environments,
        ) else {
            continue;
        };
        to_environments += row.amount;
        let app = billed_app_name(&environment.platform, &row.resource_id).and_then(|name| {
            apps_of(&environment.id)
                .into_iter()
                .find(|candidate| same(&candidate.name, &name))
        });
        if let Some(app) = app {
            *amounts.entry(app.id.clone()).or_default() += row.amount;
            to_apps += row.amount;
        }
    }
    for row in tagged_rows.iter().filter(|row| !row.value.is_empty()) {
        let Some(environment) = find_elastic_beanstalk_environment(row, &lists.environments) else {
            continue;
        };
        to_environments += row.amount;
        let app = apps_of(&environment.id).into_iter().find(|candidate| {
            same(
                candidate.group_name.as_deref().unwrap_or_default(),
                &row.value,
            )
        });
        if let Some(app) = app {
            *amounts.entry(app.id.clone()).or_default() += row.amount;
            to_apps += row.amount;
        }
    }
    let total: f64 = sum_of(rows.iter().map(|row| row.amount));
    PlatformShares {
        shares: sorted_shares(amounts),
        not_one_app: to_environments - to_apps,
        other: total - to_environments,
        total,
    }
}

fn text_of(row: &Map<String, Value>, column: &str) -> String {
    row.get(column)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The project's environments and apps `props` may read (`readPlatformLists`).
pub async fn read_platform_lists(
    pool: &PgPool,
    project_id: &str,
    props: &InteractionProps,
) -> Result<PlatformLists, AnalyticsApiError> {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    let resources = find_pg_table("CloudResource").ok_or_else(|| {
        AnalyticsApiError::Internal("CloudResource missing from Schema-IR".to_string())
    })?;
    let apps = find_pg_table("CloudApp").ok_or_else(|| {
        AnalyticsApiError::Internal("CloudApp missing from Schema-IR".to_string())
    })?;
    let sort = json!({ "name": "ASC" });

    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    query.insert(
        "cloudResourceKind".to_string(),
        Value::String("environment".to_string()),
    );
    let select = json!({
        "_id": true, "name": true, "cloudPlatform": true, "cloudProvider": true,
        "cloudAccountId": true, "cloudRegion": true,
    });
    let environment_rows = service
        .find_by(
            resources,
            query,
            select.as_object(),
            sort.as_object(),
            0,
            LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await
        .map_err(refused_by_store)?
        .rows;

    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let select = json!({ "_id": true, "name": true, "cloudResourceId": true, "groupName": true });
    let app_rows = service
        .find_by(
            apps,
            query,
            select.as_object(),
            sort.as_object(),
            0,
            LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await
        .map_err(refused_by_store)?
        .rows;

    Ok(PlatformLists {
        environments: environment_rows
            .iter()
            .filter_map(|row| {
                let platform = text_of(row, "cloudPlatform");
                if platform.is_empty() {
                    return None;
                }
                Some(PlatformEnvironment {
                    id: id_text(row.get("_id"))?,
                    name: text_of(row, "name"),
                    platform,
                    provider: text_of(row, "cloudProvider"),
                    account_id: text_of(row, "cloudAccountId"),
                    region: text_of(row, "cloudRegion"),
                })
            })
            .collect(),
        apps: app_rows
            .iter()
            .filter_map(|row| {
                Some(PlatformApp {
                    id: id_text(row.get("_id"))?,
                    environment_id: id_text(row.get("cloudResourceId"))?,
                    name: text_of(row, "name"),
                    group_name: Some(text_of(row, "groupName")).filter(|name| !name.is_empty()),
                })
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(id: &str, platform: &str, region: &str) -> PlatformEnvironment {
        PlatformEnvironment {
            id: id.to_string(),
            name: id.to_string(),
            platform: platform.to_string(),
            provider: "aws".to_string(),
            account_id: "111".to_string(),
            region: region.to_string(),
        }
    }

    fn row(service: &str, region: &str, resource: &str, amount: f64) -> PlatformCostRow {
        PlatformCostRow {
            account_id: "111".to_string(),
            region: region.to_string(),
            service: service.to_string(),
            resource_id: resource.to_string(),
            amount,
        }
    }

    #[test]
    fn an_environment_is_charged_its_platform_s_services_where_it_runs() {
        let environments = vec![
            environment("ecs-east", "aws_ecs", "us-east-1"),
            environment("runner", "aws_app_runner", "eu-west-1"),
        ];
        let rows = vec![
            row("Amazon Elastic Container Service", "us-east-1", "", 30.0),
            row("Amazon Elastic Container Service", "us-west-2", "", 5.0),
            row("AWS App Runner", "", "", 7.0),
            row("Amazon EC2", "us-east-1", "", 100.0),
        ];
        let shares = assign_to_environments(&rows, &[], &environments);
        assert_eq!(
            shares.shares,
            vec![("ecs-east".to_string(), 30.0), ("runner".to_string(), 7.0)]
        );
        assert_eq!(shares.other, 105.0);
        assert_eq!(shares.total, 142.0);
    }

    #[test]
    fn an_app_is_charged_its_resources_and_the_rest_is_its_environment_s() {
        let lists = PlatformLists {
            environments: vec![environment("runner", "aws_app_runner", "eu-west-1")],
            apps: vec![PlatformApp {
                id: "checkout".to_string(),
                environment_id: "runner".to_string(),
                name: "Checkout".to_string(),
                group_name: None,
            }],
        };
        let resource_rows = vec![
            row(
                "AWS App Runner",
                "eu-west-1",
                "arn:aws:apprunner:eu-west-1:111:service/checkout/0a1b",
                12.0,
            ),
            row("AWS App Runner", "eu-west-1", "", 3.0),
        ];
        let rows = vec![
            row("AWS App Runner", "eu-west-1", "", 15.0),
            row("S3", "eu-west-1", "", 4.0),
        ];
        let shares = assign_to_apps(&rows, &resource_rows, &[], &lists);
        assert_eq!(shares.shares, vec![("checkout".to_string(), 12.0)]);
        assert_eq!(shares.not_one_app, 3.0);
        assert_eq!(shares.other, 4.0);
        assert_eq!(
            billed_app_name("gcp_cloud_run", "projects/p/locations/l/services/api"),
            Some("api".to_string())
        );
        assert_eq!(billed_app_name("aws_ecs", "x"), None);
    }

    #[test]
    fn all_platforms_and_elastic_beanstalk_tagged_costs_are_assigned() {
        for platform in [
            "aws_ecs",
            "aws_app_runner",
            "gcp_cloud_run",
            "gcp_app_engine",
            "azure_container_apps",
            "azure_container_instances",
            "azure_app_service",
        ] {
            assert!(!billed_services(platform).is_empty(), "{platform}");
        }
        assert!(billed_services("unknown").is_empty());
        assert_eq!(
            billed_app_name(
                "azure_container_apps",
                "/subscriptions/s/containerApps/billing"
            ),
            Some("billing".to_string())
        );
        assert_eq!(
            billed_app_name(
                "azure_container_instances",
                "/subscriptions/s/containerGroups/worker"
            ),
            Some("worker".to_string())
        );
        assert_eq!(
            billed_app_name("azure_app_service", "/subscriptions/s/sites/portal"),
            Some("portal".to_string())
        );
        assert_eq!(billed_app_name("azure_app_service", ""), None);

        let eb_env = environment("eb-prod", ELASTIC_BEANSTALK, "us-east-1");
        assert!(has_elastic_beanstalk(std::slice::from_ref(&eb_env)));
        let tagged = vec![
            TaggedCostRow {
                account_id: "111".to_string(),
                region: "us-east-1".to_string(),
                value: "prod-web".to_string(),
                amount: 25.0,
            },
            TaggedCostRow {
                account_id: "111".to_string(),
                region: String::new(), // empty region matches sole EB env in account
                value: "unmatched-app".to_string(),
                amount: 5.0,
            },
            TaggedCostRow {
                account_id: "999".to_string(),
                region: "us-east-1".to_string(),
                value: "prod-web".to_string(),
                amount: 10.0,
            },
        ];
        let total_rows = vec![row("EC2", "us-east-1", "", 40.0)];
        let env_shares =
            assign_to_environments(&total_rows, &tagged, std::slice::from_ref(&eb_env));
        assert_eq!(env_shares.shares, vec![("eb-prod".to_string(), 30.0)]);
        assert_eq!(env_shares.other, 10.0);

        let lists = PlatformLists {
            environments: vec![eb_env],
            apps: vec![PlatformApp {
                id: "app-eb".to_string(),
                environment_id: "eb-prod".to_string(),
                name: "Web".to_string(),
                group_name: Some("prod-web".to_string()),
            }],
        };
        let app_shares = assign_to_apps(&total_rows, &[], &tagged, &lists);
        assert_eq!(app_shares.shares, vec![("app-eb".to_string(), 25.0)]);
        assert_eq!(app_shares.not_one_app, 5.0);
        assert_eq!(app_shares.other, 10.0);
    }
}
