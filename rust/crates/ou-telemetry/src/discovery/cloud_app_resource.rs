//! The cloud resource an App Platforms app runs as (Node's
//! `Types/Cloud/CloudAppPlatformResourceMatch` and `CloudAppService.linkPlatformResources`):
//! the App Service site, the Container App, the Cloud Run or App Engine service, the ECS or
//! App Runner service a cloud connection listed, matched to the app its telemetry names.
//!
//! A match is made only when it is sure: by the resource's own ID when the telemetry says
//! it, else by the app's name in its environment's account and region. Two that both could
//! be it are none.

use super::cloud_monitored::AzureResourceId;
use crate::pipelines::trim_js;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const APP_SERVICE_SITE: &str = "Microsoft.Web/sites";
const APP_SERVICE_SLOT: &str = "Microsoft.Web/sites/slots";
const CONTAINER_APP: &str = "Microsoft.App/containerApps";
const CLOUD_RUN_SERVICE: &str = "cloud_run_revision";
const APP_ENGINE_SERVICE: &str = "gae_app";
const ECS_SERVICE: &str = "AWS::ECS::Service";
const APP_RUNNER_SERVICE: &str = "AWS::AppRunner::Service";

/// `getCloudAppPlatformResourceKind`: the cloud that lists a platform's apps as resources,
/// and the type it lists them as; none for a platform it does not list.
pub fn platform_resource_kind(platform: &str) -> Option<(&'static str, &'static str)> {
    Some(match platform {
        "azure_app_service" => ("azure", APP_SERVICE_SITE),
        "azure_container_apps" => ("azure", CONTAINER_APP),
        "gcp_cloud_run" => ("gcp", CLOUD_RUN_SERVICE),
        "gcp_app_engine" => ("gcp", APP_ENGINE_SERVICE),
        "aws_ecs" => ("aws", ECS_SERVICE),
        "aws_app_runner" => ("aws", APP_RUNNER_SERVICE),
        _ => return None,
    })
}

/// `CLOUD_APP_PLATFORMS_WITH_RESOURCE`.
const PLATFORMS_WITH_RESOURCE: [&str; 6] = [
    "azure_app_service",
    "azure_container_apps",
    "gcp_cloud_run",
    "gcp_app_engine",
    "aws_ecs",
    "aws_app_runner",
];

/// An app, as its row names it (`CloudAppLinkSource`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppToLink {
    /// Its name.
    pub name: String,
    /// Its group: an ECS cluster, a deployment slot.
    pub group_name: String,
    /// Its platform.
    pub platform: String,
    /// The resource ID its telemetry says.
    pub provider_resource_id: String,
    /// Its environment's account.
    pub account_id: String,
    /// Its environment's region.
    pub region: String,
}

/// A resource a cloud connection listed (`CloudAppSiteCandidate`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Candidate {
    /// Its row id.
    pub id: Uuid,
    /// Its own ID.
    pub provider_resource_id: String,
    /// Its type.
    pub resource_type: String,
    /// Its account.
    pub account_id: String,
    /// Its region.
    pub region: String,
    /// When it was last seen.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// What the cloud says of it: an ECS service's task definition.
    pub properties: Option<Value>,
}

fn normalized(value: &str) -> String {
    trim_js(value).to_lowercase()
}

/// `latestOf`: the one seen last; the first listed among those seen at one time.
fn latest<'a>(candidates: impl IntoIterator<Item = &'a Candidate>) -> Option<&'a Candidate> {
    candidates.into_iter().reduce(|latest, candidate| {
        if candidate.last_seen_at > latest.last_seen_at {
            candidate
        } else {
            latest
        }
    })
}

impl AppToLink {
    /// The name of the Azure resource of `resource_type` the app's own ID names.
    fn azure_name(&self, resource_type: &str) -> Option<String> {
        AzureResourceId::parse(&self.provider_resource_id)
            .filter(|id| id.resource_type.eq_ignore_ascii_case(resource_type))
            .map(|id| trim_js(&id.name).to_string())
            .filter(|name| !name.is_empty())
    }

    /// `getCloudAppSlotName`: the App Service slot; none for the production one.
    fn slot(&self) -> Option<&str> {
        Some(trim_js(&self.group_name))
            .filter(|slot| !slot.is_empty() && !slot.eq_ignore_ascii_case("production"))
    }

    /// `getCloudAppPlatformResourceType`.
    fn resource_type(&self) -> Option<&'static str> {
        if self.platform == "azure_app_service" && self.slot().is_some() {
            return Some(APP_SERVICE_SLOT);
        }
        platform_resource_kind(&self.platform).map(|(_, resource_type)| resource_type)
    }

    /// `resolveCloudAppPlatformResource`: the resource the app runs as; none when none is
    /// sure.
    pub fn resolve<'a>(&self, candidates: &'a [Candidate]) -> Option<&'a Candidate> {
        let resource_type = self.resource_type()?;
        let candidates: Vec<&Candidate> = candidates
            .iter()
            .filter(|candidate| {
                candidate.resource_type.is_empty()
                    || normalized(&candidate.resource_type) == normalized(resource_type)
            })
            .collect();
        let own_id = normalized(&self.provider_resource_id);
        match self.platform.as_str() {
            "azure_app_service" => {
                let site = self
                    .azure_name(APP_SERVICE_SITE)
                    .unwrap_or_else(|| trim_js(&self.name).to_string())
                    .to_lowercase();
                if site.is_empty() {
                    return None;
                }
                let Some(slot) = self.slot().map(str::to_lowercase) else {
                    return self.resolve_azure(&candidates, resource_type, &site, &own_id);
                };
                let name = format!("{site}/{slot}");
                let own_id = if self.azure_name(APP_SERVICE_SITE).is_some() {
                    format!("{own_id}/slots/{slot}")
                } else if self
                    .azure_name(APP_SERVICE_SLOT)
                    .is_some_and(|own| own.to_lowercase() == name)
                {
                    own_id
                } else {
                    String::new()
                };
                self.resolve_azure(&candidates, resource_type, &name, &own_id)
            }
            "azure_container_apps" => {
                let name = self
                    .azure_name(CONTAINER_APP)
                    .unwrap_or_else(|| trim_js(&self.name).to_string())
                    .to_lowercase();
                if name.is_empty() {
                    return None;
                }
                self.resolve_azure(&candidates, resource_type, &name, &own_id)
            }
            _ => self.resolve_service(&candidates, &own_id),
        }
    }

    /// `resolveAzureResource`.
    fn resolve_azure<'a>(
        &self,
        candidates: &[&'a Candidate],
        resource_type: &str,
        name: &str,
        own_id: &str,
    ) -> Option<&'a Candidate> {
        let of_type: Vec<(&Candidate, AzureResourceId)> = candidates
            .iter()
            .filter_map(|candidate| {
                let id = AzureResourceId::parse(&candidate.provider_resource_id)?;
                id.resource_type
                    .eq_ignore_ascii_case(resource_type)
                    .then_some((*candidate, id))
            })
            .collect();
        if !own_id.is_empty() {
            if let Some(own) = latest(
                of_type
                    .iter()
                    .map(|(candidate, _)| *candidate)
                    .filter(|candidate| normalized(&candidate.provider_resource_id) == own_id),
            ) {
                return Some(own);
            }
        }
        let subscription = AzureResourceId::parse(&self.provider_resource_id)
            .map(|id| id.subscription_id)
            .filter(|id| !trim_js(id).is_empty())
            .unwrap_or_else(|| self.account_id.clone());
        let subscription = normalized(&subscription);
        let in_subscription: Vec<&Candidate> = of_type
            .iter()
            .filter(|(_, id)| {
                id.name.to_lowercase() == name
                    && (subscription.is_empty() || normalized(&id.subscription_id) == subscription)
            })
            .map(|(candidate, _)| *candidate)
            .collect();
        let region = azure_region(&self.region);
        latest(
            in_subscription.iter().copied().filter(|candidate| {
                !region.is_empty() && azure_region(&candidate.region) == region
            }),
        )
        .or_else(|| latest(in_subscription))
    }

    /// `resolveCloudAppService`.
    fn resolve_service<'a>(
        &self,
        candidates: &[&'a Candidate],
        own_id: &str,
    ) -> Option<&'a Candidate> {
        let identified: Vec<(&Candidate, ServiceIdentity)> = candidates
            .iter()
            .filter_map(|candidate| {
                Some((*candidate, ServiceIdentity::of(&self.platform, candidate)?))
            })
            .collect();
        if !own_id.is_empty() {
            if let Some(own) = latest(
                identified
                    .iter()
                    .map(|(candidate, _)| *candidate)
                    .filter(|candidate| normalized(&candidate.provider_resource_id) == own_id),
            ) {
                return Some(own);
            }
        }
        let name = normalized(&self.name);
        if name.is_empty() {
            return None;
        }
        let (account, region) = (normalized(&self.account_id), normalized(&self.region));
        let here: Vec<&(&Candidate, ServiceIdentity)> = identified
            .iter()
            .filter(|(_, identity)| {
                (account.is_empty() || identity.account == account)
                    && (region.is_empty()
                        || identity.region.is_empty()
                        || identity.region == region)
            })
            .collect();
        if self.platform != "aws_ecs" {
            return the_one(
                here.into_iter()
                    .filter(|(_, identity)| identity.name == name),
            );
        }
        // An ECS app is a task definition family in a cluster: the one service that runs it,
        // else the one of its name whose task definition is not known.
        let cluster = normalized(&self.group_name);
        if cluster.is_empty() {
            return None;
        }
        let in_cluster: Vec<&(&Candidate, ServiceIdentity)> = here
            .into_iter()
            .filter(|(_, identity)| identity.cluster == cluster)
            .collect();
        let runs_the_family = |entry: &&&(&Candidate, ServiceIdentity)| entry.1.task_family == name;
        if in_cluster.iter().any(|entry| runs_the_family(&entry)) {
            return the_one(in_cluster.iter().filter(runs_the_family).copied());
        }
        the_one(
            in_cluster
                .into_iter()
                .filter(|(_, identity)| identity.task_family.is_empty() && identity.name == name),
        )
    }
}

/// `normalizeAzureRegion`: "West Europe" and "westeurope" are one.
fn azure_region(region: &str) -> String {
    region
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

/// `CloudAppServiceIdentity`.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
struct ServiceIdentity {
    account: String,
    region: String,
    cluster: String,
    name: String,
    task_family: String,
}

/// `theOneOf`: the service when every row is of one; the row seen last of them.
fn the_one<'a, 'b>(
    rows: impl Iterator<Item = &'b (&'a Candidate, ServiceIdentity)>,
) -> Option<&'a Candidate>
where
    'a: 'b,
{
    let rows: Vec<&(&Candidate, ServiceIdentity)> = rows.collect();
    let services: BTreeSet<(&str, &str, &str, &str)> = rows
        .iter()
        .map(|(_, identity)| {
            (
                identity.account.as_str(),
                identity.region.as_str(),
                identity.cluster.as_str(),
                identity.name.as_str(),
            )
        })
        .collect();
    if services.len() != 1 {
        return None;
    }
    latest(rows.into_iter().map(|(candidate, _)| *candidate))
}

/// The segments of the path `id` that stand where `template` has a `*`, lower-cased; none
/// when `id` is not such a path.
fn path_parts<const N: usize>(id: &str, template: &str) -> Option<[String; N]> {
    if id.split('/').count() != template.split('/').count() {
        return None;
    }
    let mut parts = Vec::with_capacity(N);
    for (segment, expected) in id.split('/').zip(template.split('/')) {
        match expected {
            "*" if !segment.is_empty() => parts.push(normalized(segment)),
            _ if segment.eq_ignore_ascii_case(expected) => {}
            _ => return None,
        }
    }
    parts.try_into().ok()
}

/// The region, account and resource of an ARN of `service`.
fn arn<'a>(id: &'a str, service: &str) -> Option<(&'a str, &'a str, &'a str)> {
    let parts: Vec<&str> = id.splitn(6, ':').collect();
    let [scheme, partition, arn_service, region, account, resource] = parts.as_slice() else {
        return None;
    };
    (scheme.eq_ignore_ascii_case("arn")
        && !partition.is_empty()
        && arn_service.eq_ignore_ascii_case(service))
    .then_some((*region, *account, *resource))
}

/// The values of `names` in `id`, written `<namespace> <name>=<value> <name>=<value>`, as
/// a resource CloudWatch tells of without its ARN is, lower-cased.
fn dimensions<const N: usize>(id: &str, namespace: &str, names: [&str; N]) -> Option<[String; N]> {
    let mut words = id.split(' ');
    if !words.next()?.eq_ignore_ascii_case(namespace) {
        return None;
    }
    let mut values = Vec::with_capacity(N);
    for name in names {
        let (key, value) = words.next()?.split_once('=')?;
        if !key.eq_ignore_ascii_case(name) || value.is_empty() {
            return None;
        }
        values.push(normalized(value));
    }
    if words.next().is_some() {
        return None;
    }
    values.try_into().ok()
}

/// `getEcsTaskDefinitionFamily`: a task definition's family, off its ARN or its short form.
fn task_definition_family(properties: Option<&Value>) -> String {
    let Some(text) = properties
        .and_then(|properties| properties.get("TaskDefinition"))
        .and_then(Value::as_str)
        .map(trim_js)
    else {
        return String::new();
    };
    let definition = match text.rsplit_once('/') {
        Some((_, definition)) => definition,
        None if text.starts_with("arn:") => "",
        None => text,
    };
    let family = match definition.rsplit_once(':') {
        Some((family, revision))
            if !family.is_empty()
                && !revision.is_empty()
                && revision.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            family
        }
        _ => definition,
    };
    normalized(family)
}

impl ServiceIdentity {
    /// `getCloudAppServiceIdentity`.
    fn of(platform: &str, candidate: &Candidate) -> Option<Self> {
        let id = trim_js(&candidate.provider_resource_id);
        let or = |value: &str, other: &str| {
            let value = normalized(value);
            if value.is_empty() {
                normalized(other)
            } else {
                value
            }
        };
        match platform {
            "gcp_cloud_run" => {
                let [account, region, name] =
                    path_parts(id, "//run.googleapis.com/projects/*/locations/*/services/*")?;
                Some(Self {
                    account,
                    region,
                    name,
                    ..Self::default()
                })
            }
            "gcp_app_engine" => {
                let [account, name] =
                    path_parts(id, "//appengine.googleapis.com/apps/*/services/*")?;
                Some(Self {
                    account,
                    name,
                    ..Self::default()
                })
            }
            "aws_app_runner" => {
                let (region, account, name) = match arn(id, "apprunner") {
                    Some((region, account, resource)) => {
                        let [name, _] = path_parts(resource, "service/*/*")?;
                        (region, account, name)
                    }
                    None => {
                        let [name] = dimensions(id, "AWS/AppRunner", ["ServiceName"])?;
                        ("", "", name)
                    }
                };
                Some(Self {
                    account: or(account, &candidate.account_id),
                    region: or(region, &candidate.region),
                    name,
                    ..Self::default()
                })
            }
            "aws_ecs" => {
                let (region, account, [cluster, name]) = match arn(id, "ecs") {
                    Some((region, account, resource)) => {
                        (region, account, path_parts(resource, "service/*/*")?)
                    }
                    None => (
                        "",
                        "",
                        dimensions(id, "AWS/ECS", ["ClusterName", "ServiceName"])?,
                    ),
                };
                Some(Self {
                    account: or(account, &candidate.account_id),
                    region: or(region, &candidate.region),
                    cluster,
                    name,
                    task_family: task_definition_family(candidate.properties.as_ref()),
                })
            }
            _ => None,
        }
    }
}

/// `CloudAppService.findProjectIdsWithPlatformResourceApps`: the projects that hold an app of
/// a platform whose apps run as a resource a cloud connection reads, for the hourly link.
pub async fn project_ids_with_platform_resource_apps(
    pool: &PgPool,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let projects: Vec<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId" FROM "CloudApp"
           WHERE "cloudPlatform" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(PLATFORMS_WITH_RESOURCE.to_vec())
    .fetch_all(pool)
    .await?;
    Ok(projects.into_iter().flatten().collect())
}

/// `CloudAppService.linkPlatformResourcesSafely`: [`link_platform_resources`] where a failure
/// must not fail what called it - an ingest batch, a cloud connection's read, the hourly
/// sweep. It is logged, and the next sweep links again. How many changed.
pub async fn link_platform_resources_safely(
    pool: &PgPool,
    project_id: Uuid,
    app_ids: Option<&[Uuid]>,
) -> usize {
    match link_platform_resources(pool, project_id, app_ids).await {
        Ok(changed) => changed,
        Err(error) => {
            tracing::error!(
                "CloudApp: could not tie the apps of project {project_id} to the cloud resources they run as: {error}"
            );
            0
        }
    }
}

/// `CloudAppService.linkPlatformResources`: ties the project's apps - all of them, or the
/// ones named - to the resources they run as, and unties one that runs as none now. How
/// many changed.
pub async fn link_platform_resources(
    pool: &PgPool,
    project_id: Uuid,
    app_ids: Option<&[Uuid]>,
) -> Result<usize, sqlx::Error> {
    let platforms: Vec<&str> = PLATFORMS_WITH_RESOURCE.to_vec();
    let rows = sqlx::query(
        r#"SELECT a."_id", a."name", a."groupName", a."cloudPlatform", a."providerResourceId",
                  a."platformCloudResourceId", e."cloudAccountId", e."cloudRegion"
           FROM "CloudApp" a
           LEFT JOIN "CloudResource" e
             ON e."_id" = a."cloudResourceId" AND e."projectId" = a."projectId"
                AND e."deletedAt" IS NULL
           WHERE a."projectId" = $1 AND a."deletedAt" IS NULL AND a."cloudPlatform" = ANY($2)
             AND ($3::uuid[] IS NULL OR a."_id" = ANY($3))"#,
    )
    .bind(project_id)
    .bind(&platforms)
    .bind(app_ids)
    .fetch_all(pool)
    .await?;
    let mut apps = Vec::with_capacity(rows.len());
    for row in &rows {
        let text = |column: &str| -> Result<String, sqlx::Error> {
            Ok(row
                .try_get::<Option<String>, _>(column)?
                .unwrap_or_default())
        };
        apps.push((
            row.try_get::<Uuid, _>("_id")?,
            row.try_get::<Option<Uuid>, _>("platformCloudResourceId")?,
            AppToLink {
                name: text("name")?,
                group_name: text("groupName")?,
                platform: text("cloudPlatform")?,
                provider_resource_id: text("providerResourceId")?,
                account_id: text("cloudAccountId")?,
                region: text("cloudRegion")?,
            },
        ));
    }
    let types: BTreeMap<&str, &str> = apps
        .iter()
        .filter_map(|(_, _, app)| {
            let (provider, _) = platform_resource_kind(&app.platform)?;
            Some((app.resource_type()?, provider))
        })
        .collect();
    if types.is_empty() {
        return Ok(0);
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "providerResourceId", "cloudResourceType", "cloudAccountId",
                  "cloudRegion", "lastSeenAt",
                  CASE WHEN "cloudResourceType" = 'AWS::ECS::Service' THEN "cloudProperties" END AS "properties"
           FROM "CloudResource"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = false
             AND "cloudResourceKind" = 'resource' AND "providerResourceId" <> ''
             AND ("cloudResourceType", "cloudProvider") IN (
               SELECT * FROM UNNEST($2::text[], $3::text[])
             )"#,
    )
    .bind(project_id)
    .bind(types.keys().copied().collect::<Vec<&str>>())
    .bind(types.values().copied().collect::<Vec<&str>>())
    .fetch_all(pool)
    .await?;
    let mut candidates = Vec::with_capacity(rows.len());
    for row in &rows {
        let text = |column: &str| -> Result<String, sqlx::Error> {
            Ok(row
                .try_get::<Option<String>, _>(column)?
                .unwrap_or_default())
        };
        candidates.push(Candidate {
            id: row.try_get("_id")?,
            provider_resource_id: text("providerResourceId")?,
            resource_type: text("cloudResourceType")?,
            account_id: text("cloudAccountId")?,
            region: text("cloudRegion")?,
            last_seen_at: row.try_get("lastSeenAt")?,
            properties: row.try_get("properties")?,
        });
    }
    let mut changed = 0;
    for (app_id, kept, app) in &apps {
        let resource_id = app.resolve(&candidates).map(|candidate| candidate.id);
        if resource_id == *kept {
            continue;
        }
        sqlx::query(
            r#"UPDATE "CloudApp" SET "platformCloudResourceId" = $1
               WHERE "projectId" = $2 AND "_id" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(resource_id)
        .bind(project_id)
        .bind(app_id)
        .execute(pool)
        .await?;
        changed += 1;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn app(platform: &str, name: &str, group: &str, id: &str) -> AppToLink {
        AppToLink {
            name: name.to_string(),
            group_name: group.to_string(),
            platform: platform.to_string(),
            provider_resource_id: id.to_string(),
            account_id: String::new(),
            region: String::new(),
        }
    }

    fn candidate(number: u128, resource_type: &str, id: &str) -> Candidate {
        Candidate {
            id: Uuid::from_u128(number),
            provider_resource_id: id.to_string(),
            resource_type: resource_type.to_string(),
            ..Candidate::default()
        }
    }

    fn resolved(app: &AppToLink, candidates: &[Candidate]) -> Option<u128> {
        app.resolve(candidates).map(|found| found.id.as_u128())
    }

    const SITES: &str = "/subscriptions/SUB-1/resourceGroups/shop/providers/Microsoft.Web/sites";

    #[test]
    fn an_app_service_app_is_its_site_or_its_slot() {
        let sites = [
            candidate(1, APP_SERVICE_SITE, &format!("{SITES}/checkout")),
            candidate(
                2,
                APP_SERVICE_SLOT,
                &format!("{SITES}/checkout/slots/staging"),
            ),
            candidate(
                3,
                APP_SERVICE_SITE,
                "/subscriptions/sub-2/resourceGroups/shop/providers/Microsoft.Web/sites/checkout",
            ),
        ];
        let own = format!("{}/Checkout", SITES.to_lowercase());
        let platform = "azure_app_service";
        assert_eq!(resolved(&app(platform, "x", "", &own), &sites), Some(1));
        assert_eq!(
            resolved(&app(platform, "x", "staging", &own), &sites),
            Some(2)
        );
        assert_eq!(
            resolved(&app(platform, "x", "production", &own), &sites),
            Some(1)
        );
        // By its name, in its environment's subscription alone.
        let named = AppToLink {
            account_id: "SUB-2".to_string(),
            ..app(platform, "checkout", "", "")
        };
        assert_eq!(resolved(&named, &sites), Some(3));
        let elsewhere = AppToLink {
            account_id: "sub-9".to_string(),
            ..app(platform, "checkout", "", "")
        };
        assert_eq!(resolved(&elsewhere, &sites), None);
    }

    #[test]
    fn an_ecs_app_is_the_one_service_that_runs_its_task_definition() {
        let service = |number: u128, name: &str, definition: Option<&str>| Candidate {
            properties: definition.map(|definition| json!({ "TaskDefinition": definition })),
            ..candidate(
                number,
                ECS_SERVICE,
                &format!("arn:aws:ecs:us-east-1:123456789012:service/production/{name}"),
            )
        };
        let family = "arn:aws:ecs:us-east-1:123456789012:task-definition/checkout:42";
        let checkout = app("aws_ecs", "checkout", "production", "");
        assert_eq!(
            resolved(
                &checkout,
                &[
                    service(1, "web", Some(family)),
                    service(2, "checkout", Some("billing:7")),
                ]
            ),
            Some(1)
        );
        // Two services run it: neither is surely the app's.
        assert_eq!(
            resolved(
                &checkout,
                &[
                    service(1, "web", Some(family)),
                    service(2, "worker", Some("checkout:41")),
                ]
            ),
            None
        );
        // By its name, only while the service's task definition is not known.
        assert_eq!(
            resolved(&checkout, &[service(1, "checkout", None)]),
            Some(1)
        );
        assert_eq!(
            resolved(
                &app("aws_ecs", "checkout", "", ""),
                &[service(1, "web", Some(family))]
            ),
            None
        );
    }

    #[test]
    fn a_cloud_run_app_is_its_service_in_its_project_and_region() {
        let service = |number: u128, project: &str, location: &str| {
            candidate(
                number,
                CLOUD_RUN_SERVICE,
                &format!(
                    "//run.googleapis.com/projects/{project}/locations/{location}/services/checkout"
                ),
            )
        };
        let checkout = AppToLink {
            account_id: "shop".to_string(),
            region: "europe-west1".to_string(),
            ..app("gcp_cloud_run", "checkout", "", "")
        };
        let services = [
            service(1, "shop", "us-central1"),
            service(2, "shop", "europe-west1"),
            service(3, "other", "europe-west1"),
        ];
        assert_eq!(resolved(&checkout, &services), Some(2));
        let anywhere = app("gcp_cloud_run", "checkout", "", "");
        assert_eq!(resolved(&anywhere, &services), None);
        assert_eq!(
            resolved(&app("aws_elastic_beanstalk", "x", "", ""), &services),
            None
        );
    }

    #[test]
    fn container_apps_app_engine_app_runner_and_ecs_dimensions_resolve_and_edge_cases() {
        let t1 = Utc::now();
        let t2 = t1 + chrono::Duration::seconds(30);

        // Azure App Service slot with own slot ID, and empty site name -> None.
        let slot_id = format!("{SITES}/checkout/slots/canary");
        let slot_cand = Candidate {
            last_seen_at: Some(t2),
            region: "West Europe".to_string(),
            ..candidate(10, APP_SERVICE_SLOT, &slot_id)
        };
        assert_eq!(
            resolved(
                &app("azure_app_service", "checkout", "canary", &slot_id),
                std::slice::from_ref(&slot_cand)
            ),
            Some(10)
        );
        assert_eq!(
            resolved(&app("azure_app_service", "", "", ""), &[slot_cand]),
            None
        );

        // Azure Container Apps by region preference & latest last_seen_at.
        let ca_path =
            "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.App/containerApps/api";
        let ca1 = Candidate {
            region: "East US".to_string(),
            last_seen_at: Some(t1),
            ..candidate(21, CONTAINER_APP, ca_path)
        };
        let ca2 = Candidate {
            region: "West Europe".to_string(),
            last_seen_at: Some(t2),
            ..candidate(22, CONTAINER_APP, ca_path)
        };
        let ca_app = AppToLink {
            account_id: "sub-1".to_string(),
            region: "westeurope".to_string(),
            ..app("azure_container_apps", "api", "", "")
        };
        assert_eq!(resolved(&ca_app, &[ca1, ca2]), Some(22));
        assert_eq!(
            resolved(&app("azure_container_apps", "", "", ""), &[]),
            None
        );

        // GCP App Engine.
        let gae = candidate(
            31,
            APP_ENGINE_SERVICE,
            "//appengine.googleapis.com/apps/my-proj/services/default",
        );
        let gae_app = AppToLink {
            account_id: "my-proj".to_string(),
            ..app("gcp_app_engine", "default", "", "")
        };
        assert_eq!(resolved(&gae_app, std::slice::from_ref(&gae)), Some(31));
        assert_eq!(
            resolved(
                &app("gcp_app_engine", "", "", &gae.provider_resource_id),
                &[gae]
            ),
            Some(31)
        );
        assert_eq!(resolved(&app("gcp_app_engine", "", "", ""), &[]), None);

        // AWS App Runner (ARN + CloudWatch dimensions).
        let ar_arn = candidate(
            41,
            APP_RUNNER_SERVICE,
            "arn:aws:apprunner:us-east-1:111111111111:service/web/abc123",
        );
        let ar_dim = Candidate {
            account_id: "111111111111".to_string(),
            region: "us-east-1".to_string(),
            last_seen_at: Some(t2),
            ..candidate(42, APP_RUNNER_SERVICE, "AWS/AppRunner ServiceName=web")
        };
        let ar_app = AppToLink {
            account_id: "111111111111".to_string(),
            region: "us-east-1".to_string(),
            ..app("aws_app_runner", "web", "", "")
        };
        assert_eq!(resolved(&ar_app, &[ar_arn, ar_dim]), Some(42));

        // AWS ECS CloudWatch dimensions + malformed dimensions/ARNs.
        let ecs_dim = Candidate {
            account_id: "111111111111".to_string(),
            region: "us-east-1".to_string(),
            properties: Some(json!({ "TaskDefinition": "arn:aws:ecs:no-slash" })),
            ..candidate(
                51,
                ECS_SERVICE,
                "AWS/ECS ClusterName=prod ServiceName=worker",
            )
        };
        let ecs_app = AppToLink {
            account_id: "111111111111".to_string(),
            region: "us-east-1".to_string(),
            ..app("aws_ecs", "worker", "prod", "")
        };
        assert_eq!(resolved(&ecs_app, &[ecs_dim]), Some(51));
        assert_eq!(dimensions("WRONG k=v", "AWS/ECS", ["k"]), None);
        assert_eq!(dimensions("AWS/ECS bad=v", "AWS/ECS", ["k"]), None);
        assert_eq!(dimensions("AWS/ECS k=v extra=1", "AWS/ECS", ["k"]), None);
        assert_eq!(path_parts::<1>("a/b", "a/b/c"), None);
        assert_eq!(path_parts::<1>("a/b", "x/*"), None);
    }

    #[tokio::test]
    async fn link_platform_resources_links_and_unlinks_apps_on_live_postgres(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let app_id = Uuid::new_v4();
        let res_id = Uuid::new_v4();

        // Empty project returns 0.
        assert_eq!(link_platform_resources(&pool, project_id, None).await?, 0);

        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResource"
               ("_id", "projectId", "name", "slug", "resourceIdentifier", "cloudProvider", "cloudResourceKind", "cloudResourceType",
                "providerResourceId", "cloudAccountId", "cloudRegion", "isArchived",
                "lastSeenAt", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'checkout', 'checkout', 'gcp:checkout', 'gcp', 'resource', 'cloud_run_revision',
                       '//run.googleapis.com/projects/shop/locations/us-central1/services/checkout',
                       'shop', 'us-central1', FALSE, NOW(), 1, NOW(), NOW())"#,
        )
        .bind(res_id)
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudApp"
               ("_id", "projectId", "cloudResourceId", "appKey", "name", "cloudPlatform", "providerResourceId",
                "lastSeenAt", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'gcp_cloud_run:checkout', 'checkout', 'gcp_cloud_run',
                       '//run.googleapis.com/projects/shop/locations/us-central1/services/checkout',
                       NOW(), 1, NOW(), NOW())"#,
        )
        .bind(app_id)
        .bind(project_id)
        .bind(res_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        let projects = project_ids_with_platform_resource_apps(&pool).await?;
        assert!(projects.contains(&project_id));

        assert_eq!(
            link_platform_resources_safely(&pool, project_id, Some(&[app_id])).await,
            1
        );
        // Second call sees no change.
        assert_eq!(
            link_platform_resources_safely(&pool, project_id, None).await,
            0
        );
        Ok(())
    }
}
