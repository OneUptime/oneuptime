//! Each catalog change on each kind of AWS resource, as the ONE API call it maps to, after the
//! reads that decide whether it may run and what it replaces (Node's `AwsChange` in
//! `Executors/Cloud/AwsOperations.ts`).
//!
//! - Every call of a change is signed with the change's own credentials: with
//!   `ONEUPTIME_AI_AWS_WRITE_ROLE_ARN`, a session of the write role assumed for this change alone,
//!   whose session policy allows only the catalog's permissions for it (its changes on its one
//!   resource, its reads on `*`); without it, the agent's base credentials.
//! - The principal a change acts as must be in the account the agent serves.
//! - The Region is the ARN's.
//! - A dry run's session allows the reads alone, whatever the change would write: it cannot write
//!   even by mistake, and it stops before the change's call.

use super::aws::{
    assume_aws_write_role, aws_json, aws_query, aws_rest, base_credentials,
    build_aws_session_policy, build_role_session_name, get_aws_caller_identity, AwsCaller,
    AwsCredentials, AwsEndpoint, AwsQuery, AwsRest,
};
use super::http::{read_array, read_integer, read_object, read_string, CloudHttpMethod};
use super::run::{arrow, bounds_of, CloudChangeOutcome, CloudCommandRun, CloudError, CountBounds};
use super::settings::{RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV, RESOURCE_AI_CLOUD_OPERATIONS_ENV};
use super::xml::{xml_child, xml_children, xml_find, xml_text, XmlElement};
use ou_config::EnvSource;
use ou_resource_policy::cloud_catalog::{with_cloud_article, CloudParamValue};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const ECS_TARGET_PREFIX: &str = "AmazonEC2ContainerServiceV20141113";
pub const APPLICATION_AUTOSCALING_TARGET_PREFIX: &str = "AnyScaleFrontendService";
pub const SQS_TARGET_PREFIX: &str = "AmazonSQS";
pub const APP_RUNNER_TARGET_PREFIX: &str = "AppRunner";
pub const EC2_API_VERSION: &str = "2016-11-15";
pub const RDS_API_VERSION: &str = "2014-10-31";
pub const AUTOSCALING_API_VERSION: &str = "2011-01-01";
pub const ELASTIC_BEANSTALK_API_VERSION: &str = "2010-12-01";

/// The most pages of a list the agent reads (`MAX_AWS_LIST_PAGES`).
pub const MAX_AWS_LIST_PAGES: usize = 20;

/// Lambda versions read a page (`LAMBDA_VERSIONS_PAGE_SIZE`).
pub const LAMBDA_VERSIONS_PAGE_SIZE: usize = 50;

/// The most source queues a dead-letter queue is redriven to (`MAX_REDRIVE_SOURCE_QUEUES`).
pub const MAX_REDRIVE_SOURCE_QUEUES: usize = 10;

/// `^[0-9]{1,9}$` as a number (`integerText`).
fn integer_text(value: Option<&str>) -> Option<i64> {
    let value = value?;
    ((1..=9).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

/// An ECS cluster, service or task definition family name.
fn is_ecs_name(text: &str) -> bool {
    (1..=255).contains(&text.len())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `arn:aws:ecs:us-east-1:1:task-definition/web:41` -> (`web`, 41) (`parseTaskDefinitionArn`).
pub fn parse_task_definition_arn(value: &str) -> Option<(String, i64)> {
    let tail = value.rsplit_once('/').map_or(value, |(_, tail)| tail);
    let (family, revision) = tail.rsplit_once(':')?;
    if family.is_empty() {
        return None;
    }
    let revision = integer_text(Some(revision))?;
    is_ecs_name(family).then(|| (family.to_string(), revision))
}

/// A queue's URL (`sqsQueueUrl`).
pub fn sqs_queue_url(region: &str, account: &str, name: &str) -> String {
    format!(
        "https://sqs.{region}.{}/{account}/{name}",
        super::aws::aws_dns_suffix(region)
    )
}

/// A queue URL -> (account, name) (`parseSqsQueueUrl`).
pub fn parse_sqs_queue_url(value: &str) -> Option<(String, String)> {
    let parsed = url::Url::parse(value).ok()?;
    let parts: Vec<&str> = parsed
        .path()
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let is_queue_name = |name: &str| {
        let base = name.strip_suffix(".fifo").unwrap_or(name);
        (1..=80).contains(&base.len())
            && base
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    match parts.as_slice() {
        [account, name]
            if parsed.scheme() == "https"
                && account.len() == 12
                && account.bytes().all(|byte| byte.is_ascii_digit())
                && is_queue_name(name) =>
        {
            Some(((*account).to_string(), (*name).to_string()))
        }
        _ => None,
    }
}

/// `arn:aws-cn:...` -> `aws-cn` (`partitionOfArn`).
fn partition_of_arn(arn: &str) -> String {
    arn.split(':')
        .nth(1)
        .filter(|partition| !partition.is_empty())
        .unwrap_or("aws")
        .to_string()
}

/// Tags of the forms AWS writes them: `[{Key, Value}]` / `[{key, value}]` (`readAwsTagList`).
pub fn read_aws_tag_list(value: Option<&Value>) -> BTreeMap<String, String> {
    let mut tags = BTreeMap::new();
    for entry in value.and_then(Value::as_array).into_iter().flatten() {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let key = read_string(Some(entry), "Key")
            .filter(|key| !key.is_empty())
            .or_else(|| read_string(Some(entry), "key"));
        let value = read_string(Some(entry), "Value").or_else(|| read_string(Some(entry), "value"));
        if let Some(key) = key.filter(|key| !key.is_empty()) {
            tags.insert(key.to_string(), value.unwrap_or_default().to_string());
        }
    }
    tags
}

/// Tags from XML: `<TagList><Tag><Key/><Value/></Tag></TagList>`, `<tagSet><item><key/><value/>`
/// (`readAwsXmlTags`).
pub fn read_aws_xml_tags(list: Option<&XmlElement>) -> BTreeMap<String, String> {
    let mut tags = BTreeMap::new();
    for entry in list
        .map(|list| list.children.as_slice())
        .unwrap_or_default()
    {
        let key = xml_text(Some(entry), &["Key"]).or_else(|| xml_text(Some(entry), &["key"]));
        let value = xml_text(Some(entry), &["Value"]).or_else(|| xml_text(Some(entry), &["value"]));
        if let Some(key) = key.filter(|key| !key.is_empty()) {
            tags.insert(key, value.unwrap_or_default());
        }
    }
    tags
}

/// A string-valued map member's strings.
fn string_map(object: Option<&Map<String, Value>>) -> BTreeMap<String, String> {
    object
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| value.as_str().map(|value| (key.clone(), value.to_string())))
        .collect()
}

/// An ECS service as `DescribeServices` answers it.
struct EcsService {
    name: String,
    cluster: String,
    desired_count: i64,
    running_count: i64,
    task_definition: String,
    tags: BTreeMap<String, String>,
}

/// The client a change signs with: its credentials, who they are, and what a refusal of a
/// permission adds.
struct AwsChangeClient {
    credentials: AwsCredentials,
    who: String,
    write_resources: Vec<String>,
}

/// One change: its credentials, its calls and its checks (`AwsChange`).
pub struct AwsChange<'a> {
    run: &'a mut CloudCommandRun,
    env: &'a EnvSource,
    account_id: String,
    random_id: String,
    region: String,
    /// Who the change acts as, for the output.
    acting_as: String,
}

impl std::fmt::Debug for AwsChange<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AwsChange")
            .field("account_id", &self.account_id)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

impl<'a> AwsChange<'a> {
    pub fn new(
        run: &'a mut CloudCommandRun,
        env: &'a EnvSource,
        account_id: &str,
        random_id: &str,
    ) -> Result<Self, CloudError> {
        let region = run
            .command
            .resource
            .as_ref()
            .and_then(|resource| resource.region.clone())
            .unwrap_or_default();
        if region.is_empty() {
            return run.refuse(format!("{} names no AWS Region", run.resource_id()));
        }
        Ok(Self {
            run,
            env,
            account_id: account_id.to_string(),
            random_id: random_id.to_string(),
            region,
            acting_as: String::new(),
        })
    }

    fn partition(&self) -> String {
        partition_of_arn(self.run.resource_id())
    }

    fn resource_kind(&self) -> &str {
        self.run
            .command
            .resource
            .as_ref()
            .and_then(|resource| resource.kind)
            .unwrap_or_default()
    }

    /// The IAM actions this change's session may use (`permissions`).
    fn permissions(&self) -> Vec<&'static str> {
        let mut permissions: Vec<&'static str> = self.run.command.kind_spec.permissions.to_vec();
        if self.run.settings.required_tag.is_some() {
            match self.resource_kind() {
                "lambda-function" | "lambda-alias" => permissions.push("lambda:ListTags"),
                "sqs-queue" => permissions.push("sqs:ListQueueTags"),
                "apprunner-service" => permissions.push("apprunner:ListTagsForResource"),
                "beanstalk-environment" => permissions.push("elasticbeanstalk:ListTagsForResource"),
                _ => {}
            }
        }
        permissions
    }

    /// The client this change signs with (`client`): the write role assumed for it, with a
    /// session policy allowing its changes on `requested` only (none: its reads alone), or the
    /// base credentials. A dry run's session allows the reads alone.
    async fn client(&mut self, requested: &[String]) -> Result<AwsChangeClient, CloudError> {
        let write_resources: Vec<String> = if self.run.dry_run {
            Vec::new()
        } else {
            requested.to_vec()
        };
        let base = base_credentials(self.env, self.run)
            .await
            .map_err(|error| self.run.read_failed("for the agent's credentials", error))?;
        let role = self.run.settings.aws_write_role_arn.clone();
        let operation = self.run.command.operation.name;
        let (credentials, who) = if let Some(role) = role {
            let policy = build_aws_session_policy(&self.permissions(), &write_resources);
            let session = build_role_session_name(
                &if self.run.dry_run {
                    format!("dry-run-{operation}")
                } else {
                    operation.to_string()
                },
                &self.random_id,
            );
            let sts_region =
                super::posture::agent_aws_region(self.env).unwrap_or_else(|| self.region.clone());
            let assumed =
                assume_aws_write_role(self.run, &base, &role, &session, &policy, Some(&sts_region))
                    .await
                    .map_err(|error| {
                        self.run.read_failed(
                            &format!("for a session of the write role {role} (STS AssumeRole)"),
                            error,
                        )
                    })?;
            if assumed.account != self.account_id {
                return self.run.refuse(format!(
                    "the write role {role} acts in account {}, but the agent serves account {}, so nothing was changed. Set {RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV} to a role of account {}.",
                    assumed.account, self.account_id, self.account_id
                ));
            }
            self.acting_as = if self.run.dry_run {
                format!(
                    "{} (the write role, with a session policy that only reads: a dry run)",
                    assumed.assumed_role_arn
                )
            } else {
                format!(
                    "{} (the write role, with a session policy for this change alone)",
                    assumed.assumed_role_arn
                )
            };
            let mut credentials = assumed.credentials;
            credentials.source = format!("the write role session {}", assumed.assumed_role_arn);
            (credentials, format!("The write role {role}"))
        } else {
            let identity = get_aws_caller_identity(
                self.run,
                &base,
                super::posture::agent_aws_region(self.env).as_deref(),
            )
            .await
            .map_err(|error| {
                self.run
                    .read_failed("who the agent is (STS GetCallerIdentity)", error)
            })?;
            if identity.account != self.account_id {
                return self.run.refuse(format!(
                    "the agent's AWS credentials are for account {}, but it serves account {}, so nothing was changed",
                    identity.account, self.account_id
                ));
            }
            self.acting_as = format!(
                "{} (the agent's own credentials, as {RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV} is not set)",
                identity.arn
            );
            let who = format!("The agent's identity ({})", base.source);
            let mut credentials = base;
            credentials.source = format!("{} ({})", identity.arn, credentials.source);
            (credentials, who)
        };
        Ok(AwsChangeClient {
            credentials,
            who,
            write_resources,
        })
    }

    /// What a refusal of a permission adds for this change.
    fn missing_permission(&self, client: &AwsChangeClient, permission: &str) -> String {
        let operation = self.run.command.operation.name;
        format!(
            "{} lacks {permission}{}: the setup command grants it when {operation} is in {RESOURCE_AI_CLOUD_OPERATIONS_ENV} (cloud {operation} on {} needs {}).",
            client.who,
            if client.write_resources.is_empty() {
                String::new()
            } else {
                format!(" on {}", client.write_resources.join(", "))
            },
            with_cloud_article(self.run.kind_name()),
            self.permissions().join(", ")
        )
    }

    fn api_call(&self, detail: &str) -> String {
        format!(
            "API call: {}{}, in {}, as {}.",
            self.run.command.kind_spec.api_call,
            if detail.is_empty() {
                String::new()
            } else {
                format!(" ({detail})")
            },
            self.region,
            self.acting_as
        )
    }

    async fn query(
        &self,
        client: &AwsChangeClient,
        endpoint_prefix: &str,
        action: &str,
        version: &str,
        params: Vec<(&str, &str)>,
        permission: &str,
    ) -> Result<XmlElement, CloudError> {
        let missing = |permission: &str| self.missing_permission(client, permission);
        let host = super::aws::aws_host(endpoint_prefix, &self.region);
        aws_query(
            self.run,
            &AwsCaller {
                credentials: &client.credentials,
                describe_missing_permission: &missing,
            },
            AwsQuery {
                signing_name: endpoint_prefix,
                region: &self.region,
                host: &host,
                action,
                version,
                params,
                permission,
            },
        )
        .await
    }

    async fn json(
        &self,
        client: &AwsChangeClient,
        endpoint_prefix: &str,
        target: &str,
        json_version: &str,
        body: &Value,
        permission: &str,
    ) -> Result<Map<String, Value>, CloudError> {
        let missing = |permission: &str| self.missing_permission(client, permission);
        aws_json(
            self.run,
            &AwsCaller {
                credentials: &client.credentials,
                describe_missing_permission: &missing,
            },
            AwsEndpoint {
                prefix: endpoint_prefix,
                region: &self.region,
            },
            target,
            json_version,
            body,
            permission,
        )
        .await
    }

    async fn rest(
        &self,
        client: &AwsChangeClient,
        method: CloudHttpMethod,
        segments: &[&str],
        query: &[(String, String)],
        body: Option<&Value>,
        permission: &str,
    ) -> Result<Map<String, Value>, CloudError> {
        let missing = |permission: &str| self.missing_permission(client, permission);
        aws_rest(
            self.run,
            &AwsCaller {
                credentials: &client.credentials,
                describe_missing_permission: &missing,
            },
            AwsEndpoint {
                prefix: "lambda",
                region: &self.region,
            },
            AwsRest {
                method,
                segments,
                query,
                body,
            },
            permission,
        )
        .await
    }

    /// The change call: `replaced` first, then the call, its failure read as a change's.
    fn begin(&mut self, replaced: &[(&str, String)]) -> Result<(), CloudError> {
        self.run.begin_change(
            replaced
                .iter()
                .map(|(key, value)| ((*key).to_string(), value.clone()))
                .collect(),
        )
    }

    fn read_failed(&self, what: &str) -> impl Fn(CloudError) -> CloudError + '_ {
        let what = what.to_string();
        move |error| self.run.read_failed(&what, error)
    }

    fn change_failed(&self) -> impl Fn(CloudError) -> CloudError + '_ {
        move |error| self.run.change_failed(error)
    }

    /// The change this command is (`AwsCloud.change`).
    pub async fn run(mut self) -> Result<CloudChangeOutcome, CloudError> {
        let key = format!(
            "{}/{}",
            self.run.command.operation.name,
            self.resource_kind()
        );
        match key.as_str() {
            "restart-service/ecs-service" => self.restart_ecs_service().await,
            "scale-out/ecs-service" | "scale-in/ecs-service" => self.scale_ecs_service().await,
            "roll-back-service/ecs-service" => self.roll_back_ecs_service().await,
            "scale-out/autoscaling-group" | "scale-in/autoscaling-group" => {
                self.scale_auto_scaling_group().await
            }
            "start-instance/ec2-instance"
            | "stop-instance/ec2-instance"
            | "reboot-instance/ec2-instance" => self.change_ec2_instance().await,
            "start-instance/rds-instance"
            | "reboot-instance/rds-instance"
            | "fail-over-database/rds-instance" => self.change_rds_instance().await,
            "fail-over-database/rds-cluster" => self.fail_over_rds_cluster().await,
            "set-concurrency/lambda-function" => self.set_lambda_concurrency().await,
            "roll-back-service/lambda-alias" => self.roll_back_lambda_alias().await,
            "redrive-queue/sqs-queue" => self.redrive_queue().await,
            "restart-service/apprunner-service" => self.restart_app_runner_service().await,
            "restart-service/beanstalk-environment" => self.restart_beanstalk_environment().await,
            _ => self.run.refuse(format!(
                "the AWS Cloud AI agent has no implementation of cloud {} for {}",
                self.run.command.operation.name,
                with_cloud_article(self.run.kind_name())
            )),
        }
    }

    // ---- ECS ----------------------------------------------------------------------------------

    async fn describe_ecs_service(
        &self,
        client: &AwsChangeClient,
    ) -> Result<EcsService, CloudError> {
        let cluster = self.run.part("cluster");
        let name = self.run.part("name");
        let answer = self
            .json(
                client,
                "ecs",
                &format!("{ECS_TARGET_PREFIX}.DescribeServices"),
                "1.1",
                &json!({"cluster": cluster, "services": [name], "include": ["TAGS"]}),
                "ecs:DescribeServices",
            )
            .await
            .map_err(self.read_failed(&format!(
                "about the ECS service {name} (ecs:DescribeServices)"
            )))?;
        let service = read_array(Some(&answer), "services")
            .iter()
            .filter_map(Value::as_object)
            .find(|entry| read_string(Some(entry), "serviceName") == Some(name.as_str()));
        let Some(service) = service else {
            let failure = read_array(Some(&answer), "failures")
                .iter()
                .filter_map(Value::as_object)
                .next();
            let reason = read_string(failure, "reason").filter(|reason| !reason.is_empty());
            return self.run.refuse(format!(
                "ECS has no service {name} in cluster {cluster}{}, so nothing was changed",
                reason.map_or_else(String::new, |reason| format!(" ({reason})"))
            ));
        };
        let status = read_string(Some(service), "status").unwrap_or_default();
        if status != "ACTIVE" {
            return self.run.refuse(format!(
                "the ECS service {name} is {}, so nothing was changed",
                if status.is_empty() {
                    "not active"
                } else {
                    status
                }
            ));
        }
        Ok(EcsService {
            name,
            cluster,
            desired_count: read_integer(Some(service), "desiredCount").unwrap_or(0),
            running_count: read_integer(Some(service), "runningCount").unwrap_or(0),
            task_definition: read_string(Some(service), "taskDefinition")
                .unwrap_or_default()
                .to_string(),
            tags: read_aws_tag_list(service.get("tags")),
        })
    }

    async fn update_ecs_service(
        &mut self,
        client: &AwsChangeClient,
        replaced: &[(&str, String)],
        change: Map<String, Value>,
    ) -> Result<Map<String, Value>, CloudError> {
        self.begin(replaced)?;
        let mut body = Map::new();
        body.insert("cluster".into(), Value::String(self.run.part("cluster")));
        body.insert("service".into(), Value::String(self.run.part("name")));
        body.extend(change);
        self.json(
            client,
            "ecs",
            &format!("{ECS_TARGET_PREFIX}.UpdateService"),
            "1.1",
            &Value::Object(body),
            "ecs:UpdateService",
        )
        .await
        .map_err(self.change_failed())
    }

    /// The id of the deployment an UpdateService answer started, or "" (`primaryDeployment`).
    fn primary_deployment(answer: &Map<String, Value>) -> String {
        read_array(read_object(Some(answer), "service"), "deployments")
            .iter()
            .filter_map(Value::as_object)
            .find(|entry| read_string(Some(entry), "status") == Some("PRIMARY"))
            .and_then(|entry| read_string(Some(entry), "id"))
            .unwrap_or_default()
            .to_string()
    }

    async fn restart_ecs_service(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let client = self.client(&[self.run.resource_id().to_string()]).await?;
        let service = self.describe_ecs_service(&client).await?;
        self.run.check_required_tag(Some(&service.tags))?;
        let mut change = Map::new();
        change.insert("forceNewDeployment".into(), Value::Bool(true));
        let answer = self.update_ecs_service(&client, &[], change).await?;
        let deployment = Self::primary_deployment(&answer);
        let revision = parse_task_definition_arn(&service.task_definition);
        let mut lines = vec![
            format!(
                "Started a new deployment of the ECS service {} in cluster {}: its tasks (desired count {}) are replaced, on the task definition it runs now{}.",
                service.name,
                service.cluster,
                service.desired_count,
                revision.map_or_else(String::new, |(family, revision)| format!(", {family}:{revision}"))
            ),
            self.api_call("forceNewDeployment=true"),
        ];
        if !deployment.is_empty() {
            lines.push(format!("Deployment: {deployment}."));
        }
        Ok(CloudChangeOutcome { lines })
    }

    async fn scale_ecs_service(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let client = self.client(&[self.run.resource_id().to_string()]).await?;
        let service = self.describe_ecs_service(&client).await?;
        self.run.check_required_tag(Some(&service.tags))?;
        let resource_id = format!("service/{}/{}", service.cluster, service.name);
        let targets = self
            .json(
                &client,
                "application-autoscaling",
                &format!("{APPLICATION_AUTOSCALING_TARGET_PREFIX}.DescribeScalableTargets"),
                "1.1",
                &json!({
                    "ServiceNamespace": "ecs",
                    "ResourceIds": [resource_id],
                    "ScalableDimension": "ecs:service:DesiredCount",
                }),
                "application-autoscaling:DescribeScalableTargets",
            )
            .await
            .map_err(self.read_failed(
                "for the ECS service's scaling limits (application-autoscaling:DescribeScalableTargets)",
            ))?;
        let target = read_array(Some(&targets), "ScalableTargets")
            .iter()
            .filter_map(Value::as_object)
            .find(|entry| read_string(Some(entry), "ResourceId") == Some(resource_id.as_str()));
        let bounds: CountBounds = match target {
            Some(target) => bounds_of(
                service.desired_count,
                "desired count",
                read_integer(Some(target), "MinCapacity"),
                Some("the minimum of its scalable target in Application Auto Scaling"),
                read_integer(Some(target), "MaxCapacity"),
                Some("the maximum of its scalable target in Application Auto Scaling"),
            ),
            None => bounds_of(
                service.desired_count,
                "desired count",
                None,
                None,
                None,
                None,
            ),
        };
        let count = self.run.check_count(&bounds)?;
        let mut change = Map::new();
        change.insert("desiredCount".into(), json!(count));
        self.update_ecs_service(
            &client,
            &[("count", service.desired_count.to_string())],
            change,
        )
        .await?;
        let mut lines = vec![
            format!(
                "ECS service {} in cluster {}: desired count {} (it runs {} now).",
                service.name,
                service.cluster,
                arrow(service.desired_count, count),
                service.running_count
            ),
            self.api_call(&format!("desiredCount={count}")),
        ];
        if let Some(target) = target {
            let shown = |key: &str| {
                read_integer(Some(target), key)
                    .map_or_else(|| "?".to_string(), |value| value.to_string())
            };
            lines.push(format!(
                "Application Auto Scaling scales it within {}-{} and may change the count again.",
                shown("MinCapacity"),
                shown("MaxCapacity")
            ));
        }
        Ok(CloudChangeOutcome { lines })
    }

    /// The service's family's ACTIVE revisions, newest first (`listTaskDefinitionRevisions`).
    async fn list_task_definition_revisions(
        &self,
        client: &AwsChangeClient,
        family: &str,
    ) -> Result<Vec<i64>, CloudError> {
        let mut revisions: Vec<i64> = Vec::new();
        let mut next_token: Option<String> = None;
        for _ in 0..MAX_AWS_LIST_PAGES {
            let mut body = json!({
                "familyPrefix": family,
                "status": "ACTIVE",
                "sort": "DESC",
                "maxResults": 100,
            });
            if let (Some(token), Some(object)) = (&next_token, body.as_object_mut()) {
                object.insert("nextToken".into(), Value::String(token.clone()));
            }
            let answer = self
                .json(
                    client,
                    "ecs",
                    &format!("{ECS_TARGET_PREFIX}.ListTaskDefinitions"),
                    "1.1",
                    &body,
                    "ecs:ListTaskDefinitions",
                )
                .await
                .map_err(self.read_failed(&format!(
                    "for the revisions of task definition family {family} (ecs:ListTaskDefinitions)"
                )))?;
            for arn in read_array(Some(&answer), "taskDefinitionArns") {
                // familyPrefix also matches web-worker for web.
                if let Some((parsed_family, revision)) =
                    arn.as_str().and_then(parse_task_definition_arn)
                {
                    if parsed_family == family {
                        revisions.push(revision);
                    }
                }
            }
            next_token = read_string(Some(&answer), "nextToken")
                .filter(|token| !token.is_empty())
                .map(str::to_string);
            if next_token.is_none() {
                break;
            }
        }
        revisions.sort_by(|left, right| right.cmp(left));
        Ok(revisions)
    }

    async fn roll_back_ecs_service(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let client = self.client(&[self.run.resource_id().to_string()]).await?;
        let service = self.describe_ecs_service(&client).await?;
        self.run.check_required_tag(Some(&service.tags))?;
        let Some((family, current)) = parse_task_definition_arn(&service.task_definition) else {
            return self.run.refuse(format!(
                "the ECS service {} runs a task definition the agent cannot read ({}), so nothing was changed",
                service.name,
                if service.task_definition.is_empty() {
                    "none"
                } else {
                    &service.task_definition
                }
            ));
        };
        let revisions = self
            .list_task_definition_revisions(&client, &family)
            .await?;
        let target = match self.run.command.flags.get("to") {
            Some(to) => {
                let word = to.to_string();
                let (to_family, revision) = match word.rsplit_once(':') {
                    Some((to_family, revision)) => (to_family.to_string(), integer_text(Some(revision))),
                    None => (family.clone(), integer_text(Some(&word))),
                };
                let Some(revision) = revision.filter(|_| to_family == family) else {
                    return self.run.refuse(format!(
                        "--to {word} is not a revision of the service's own task definition family, {family} (write it as {family}:REVISION), so nothing was changed"
                    ));
                };
                if revision == current {
                    return self.run.refuse(format!(
                        "the ECS service {} already runs {family}:{revision}, so nothing was changed",
                        service.name
                    ));
                }
                if !revisions.contains(&revision) {
                    return self.run.refuse(format!(
                        "{family}:{revision} is not an ACTIVE revision of the family (it was deregistered, or never existed), so nothing was changed"
                    ));
                }
                revision
            }
            None => match revisions.iter().find(|revision| **revision < current) {
                Some(earlier) => *earlier,
                None => {
                    return self.run.refuse(format!(
                        "the task definition family {family} has no ACTIVE revision before {family}:{current}, the one the service runs, so there is nothing to roll back to"
                    ))
                }
            },
        };
        let mut change = Map::new();
        change.insert(
            "taskDefinition".into(),
            Value::String(format!("{family}:{target}")),
        );
        let answer = self
            .update_ecs_service(
                &client,
                &[("version", format!("{family}:{current}"))],
                change,
            )
            .await?;
        let deployment = Self::primary_deployment(&answer);
        let mut lines = vec![
            format!(
                "ECS service {} in cluster {}: task definition {}; its tasks are replaced one by one.",
                service.name,
                service.cluster,
                arrow(format!("{family}:{current}"), format!("{family}:{target}"))
            ),
            self.api_call(&format!("taskDefinition={family}:{target}")),
        ];
        if !deployment.is_empty() {
            lines.push(format!("Deployment: {deployment}."));
        }
        Ok(CloudChangeOutcome { lines })
    }

    // ---- Auto Scaling ---------------------------------------------------------------------------

    async fn scale_auto_scaling_group(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let client = self.client(&[self.run.resource_id().to_string()]).await?;
        let name = self.run.part("name");
        let root = self
            .query(
                &client,
                "autoscaling",
                "DescribeAutoScalingGroups",
                AUTOSCALING_API_VERSION,
                vec![("AutoScalingGroupNames.member.1", &name)],
                "autoscaling:DescribeAutoScalingGroups",
            )
            .await
            .map_err(self.read_failed(&format!(
                "about the Auto Scaling group {name} (autoscaling:DescribeAutoScalingGroups)"
            )))?;
        let group = xml_children(xml_find(Some(&root), "AutoScalingGroups"), "member")
            .into_iter()
            .find(|member| {
                xml_text(Some(member), &["AutoScalingGroupName"]).as_deref() == Some(name.as_str())
            });
        let Some(group) = group else {
            return self.run.refuse(format!(
                "there is no Auto Scaling group {name} in {}, so nothing was changed",
                self.region
            ));
        };
        if xml_text(Some(group), &["AutoScalingGroupARN"]).as_deref()
            != Some(self.run.resource_id())
        {
            return self.run.refuse(format!(
                "the Auto Scaling group named {name} is not the one {} names (it was deleted and created again), so nothing was changed",
                self.run.resource_id()
            ));
        }
        if let Some(status) = xml_text(Some(group), &["Status"]).filter(|status| !status.is_empty())
        {
            return self.run.refuse(format!(
                "the Auto Scaling group {name} is {status}, so nothing was changed"
            ));
        }
        self.run
            .check_required_tag(Some(&read_aws_xml_tags(xml_child(Some(group), "Tags"))))?;
        let read = |key: &str| integer_text(xml_text(Some(group), &[key]).as_deref());
        let (Some(desired), Some(minimum), Some(maximum)) =
            (read("DesiredCapacity"), read("MinSize"), read("MaxSize"))
        else {
            return self.run.refuse(format!(
                "AWS described the Auto Scaling group {name} without its sizes, so nothing was changed"
            ));
        };
        let count = self.run.check_count(&CountBounds {
            current: desired,
            unit: "desired capacity".to_string(),
            minimum,
            minimum_source: "its MinSize".to_string(),
            maximum,
            maximum_source: "its MaxSize".to_string(),
            maximum_is_platform_limit: true,
        })?;
        self.begin(&[("count", desired.to_string())])?;
        let count_text = count.to_string();
        self.query(
            &client,
            "autoscaling",
            "SetDesiredCapacity",
            AUTOSCALING_API_VERSION,
            vec![
                ("AutoScalingGroupName", &name),
                ("DesiredCapacity", &count_text),
                ("HonorCooldown", "false"),
            ],
            "autoscaling:SetDesiredCapacity",
        )
        .await
        .map_err(self.change_failed())?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "Auto Scaling group {name}: desired capacity {} (MinSize {minimum}, MaxSize {maximum}).",
                    arrow(desired, count)
                ),
                self.api_call(&format!("DesiredCapacity={count}, HonorCooldown=false")),
                "Its scaling policies may change the capacity again within MinSize and MaxSize.".to_string(),
            ],
        })
    }

    // ---- EC2 ------------------------------------------------------------------------------------

    async fn change_ec2_instance(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let operation = self.run.command.operation.name;
        let instance_id = self.run.part("instanceId");
        let client = self.client(&[self.run.resource_id().to_string()]).await?;
        let root = self
            .query(
                &client,
                "ec2",
                "DescribeInstances",
                EC2_API_VERSION,
                vec![("InstanceId.1", &instance_id)],
                "ec2:DescribeInstances",
            )
            .await
            .map_err(self.read_failed(&format!(
                "about the EC2 instance {instance_id} (ec2:DescribeInstances)"
            )))?;
        let mut found: Option<(String, BTreeMap<String, String>)> = None;
        'reservations: for reservation in
            xml_children(xml_child(Some(&root), "reservationSet"), "item")
        {
            for instance in xml_children(xml_child(Some(reservation), "instancesSet"), "item") {
                if xml_text(Some(instance), &["instanceId"]).as_deref()
                    == Some(instance_id.as_str())
                {
                    found = Some((
                        xml_text(Some(instance), &["instanceState", "name"]).unwrap_or_default(),
                        read_aws_xml_tags(xml_child(Some(instance), "tagSet")),
                    ));
                    break 'reservations;
                }
            }
        }
        let Some((state, tags)) = found else {
            return self.run.refuse(format!(
                "there is no EC2 instance {instance_id} in {}, so nothing was changed",
                self.region
            ));
        };
        self.run.check_required_tag(Some(&tags))?;
        let needs = if operation == "start-instance" {
            "stopped"
        } else {
            "running"
        };
        if state != needs {
            return self.run.refuse(format!(
                "the EC2 instance {instance_id} is {}, and cloud {operation} needs it {needs}, so nothing was changed",
                if state.is_empty() {
                    "in an unknown state"
                } else {
                    &state
                }
            ));
        }
        let action = match operation {
            "start-instance" => "StartInstances",
            "stop-instance" => "StopInstances",
            _ => "RebootInstances",
        };
        if operation == "reboot-instance" {
            self.begin(&[])?;
        } else {
            self.begin(&[("state", state.clone())])?;
        }
        let answer = self
            .query(
                &client,
                "ec2",
                action,
                EC2_API_VERSION,
                vec![("InstanceId.1", &instance_id)],
                &format!("ec2:{action}"),
            )
            .await
            .map_err(self.change_failed())?;
        let now = xml_text(xml_find(Some(&answer), "currentState"), &["name"])
            .filter(|now| !now.is_empty());
        Ok(CloudChangeOutcome {
            lines: vec![
                if operation == "reboot-instance" {
                    format!(
                        "EC2 instance {instance_id}: rebooting (it stays on the same host and keeps its addresses)."
                    )
                } else {
                    format!(
                        "EC2 instance {instance_id}: {}.",
                        arrow(
                            &state,
                            now.unwrap_or_else(|| if operation == "start-instance" {
                                "pending".to_string()
                            } else {
                                "stopping".to_string()
                            })
                        )
                    )
                },
                self.api_call(&format!("InstanceId={instance_id}")),
            ],
        })
    }

    // ---- RDS ------------------------------------------------------------------------------------

    async fn change_rds_instance(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let operation = self.run.command.operation.name;
        let name = self.run.part("name");
        let client = self.client(&[self.run.resource_id().to_string()]).await?;
        let root = self
            .query(
                &client,
                "rds",
                "DescribeDBInstances",
                RDS_API_VERSION,
                vec![("DBInstanceIdentifier", &name)],
                "rds:DescribeDBInstances",
            )
            .await
            .map_err(self.read_failed(&format!(
                "about the RDS instance {name} (rds:DescribeDBInstances)"
            )))?;
        let instance = xml_children(xml_find(Some(&root), "DBInstances"), "DBInstance")
            .into_iter()
            .find(|entry| {
                xml_text(Some(entry), &["DBInstanceIdentifier"])
                    .unwrap_or_default()
                    .to_lowercase()
                    == name.to_lowercase()
            });
        let Some(instance) = instance else {
            return self.run.refuse(format!(
                "there is no RDS instance {name} in {}, so nothing was changed",
                self.region
            ));
        };
        let text = |key: &str| xml_text(Some(instance), &[key]).unwrap_or_default();
        let status = text("DBInstanceStatus");
        let multi_az = text("MultiAZ") == "true";
        let availability_zone = text("AvailabilityZone");
        let secondary = text("SecondaryAvailabilityZone");
        let cluster = text("DBClusterIdentifier");
        self.run
            .check_required_tag(Some(&read_aws_xml_tags(xml_child(
                Some(instance),
                "TagList",
            ))))?;
        if !cluster.is_empty() {
            return self.run.refuse(format!(
                "the RDS instance {name} belongs to the cluster {cluster}: {}, so nothing was changed",
                match operation {
                    "fail-over-database" => "fail the cluster over instead (cloud fail-over-database on the cluster's ARN)",
                    "start-instance" => "start the cluster instead",
                    _ => "it is restarted as part of its cluster",
                }
            ));
        }
        let shown_status = if status.is_empty() {
            "in an unknown state".to_string()
        } else {
            status.clone()
        };
        if operation == "start-instance" {
            if status != "stopped" {
                return self.run.refuse(format!(
                    "the RDS instance {name} is {shown_status}, and cloud start-instance needs it stopped, so nothing was changed"
                ));
            }
            self.begin(&[("state", status.clone())])?;
            self.query(
                &client,
                "rds",
                "StartDBInstance",
                RDS_API_VERSION,
                vec![("DBInstanceIdentifier", &name)],
                "rds:StartDBInstance",
            )
            .await
            .map_err(self.change_failed())?;
            return Ok(CloudChangeOutcome {
                lines: vec![
                    format!("RDS instance {name}: {}.", arrow("stopped", "starting")),
                    self.api_call(&format!("DBInstanceIdentifier={name}")),
                ],
            });
        }
        if status != "available" {
            return self.run.refuse(format!(
                "the RDS instance {name} is {shown_status}, and cloud {operation} needs it available, so nothing was changed"
            ));
        }
        let failover = operation == "fail-over-database";
        if failover && !multi_az {
            return self.run.refuse(format!(
                "the RDS instance {name} is not Multi-AZ, so it has no standby to fail over to, and nothing was changed"
            ));
        }
        if failover && !availability_zone.is_empty() {
            self.begin(&[("primary", availability_zone.clone())])?;
        } else {
            self.begin(&[])?;
        }
        let force = if failover { "true" } else { "false" };
        self.query(
            &client,
            "rds",
            "RebootDBInstance",
            RDS_API_VERSION,
            vec![("DBInstanceIdentifier", &name), ("ForceFailover", force)],
            "rds:RebootDBInstance",
        )
        .await
        .map_err(self.change_failed())?;
        Ok(CloudChangeOutcome {
            lines: vec![
                if failover {
                    format!(
                        "RDS instance {name}: failing over from its primary in {} to its standby{} (a reboot with failover).",
                        if availability_zone.is_empty() {
                            "its Availability Zone"
                        } else {
                            &availability_zone
                        },
                        if secondary.is_empty() {
                            String::new()
                        } else {
                            format!(" in {secondary}")
                        }
                    )
                } else {
                    format!("RDS instance {name}: rebooting in place, without failover.")
                },
                self.api_call(&format!(
                    "DBInstanceIdentifier={name}, ForceFailover={force}"
                )),
            ],
        })
    }

    async fn fail_over_rds_cluster(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.run.part("name");
        let client = self.client(&[self.run.resource_id().to_string()]).await?;
        let root = self
            .query(
                &client,
                "rds",
                "DescribeDBClusters",
                RDS_API_VERSION,
                vec![("DBClusterIdentifier", &name)],
                "rds:DescribeDBClusters",
            )
            .await
            .map_err(self.read_failed(&format!(
                "about the cluster {name} (rds:DescribeDBClusters)"
            )))?;
        let cluster = xml_children(xml_find(Some(&root), "DBClusters"), "DBCluster")
            .into_iter()
            .find(|entry| {
                xml_text(Some(entry), &["DBClusterIdentifier"])
                    .unwrap_or_default()
                    .to_lowercase()
                    == name.to_lowercase()
            });
        let Some(cluster) = cluster else {
            return self.run.refuse(format!(
                "there is no RDS cluster {name} in {}, so nothing was changed",
                self.region
            ));
        };
        self.run
            .check_required_tag(Some(&read_aws_xml_tags(xml_child(
                Some(cluster),
                "TagList",
            ))))?;
        let status = xml_text(Some(cluster), &["Status"]).unwrap_or_default();
        if status != "available" {
            return self.run.refuse(format!(
                "the cluster {name} is {}, and a failover needs it available, so nothing was changed",
                if status.is_empty() {
                    "in an unknown state"
                } else {
                    &status
                }
            ));
        }
        let members = xml_children(
            xml_child(Some(cluster), "DBClusterMembers"),
            "DBClusterMember",
        );
        let is_writer = |member: &XmlElement| {
            xml_text(Some(member), &["IsClusterWriter"]).as_deref() == Some("true")
        };
        let writer = members
            .iter()
            .find(|member| is_writer(member))
            .and_then(|member| xml_text(Some(member), &["DBInstanceIdentifier"]))
            .unwrap_or_default();
        let readers: Vec<String> = members
            .iter()
            .filter(|member| !is_writer(member))
            .filter_map(|member| xml_text(Some(member), &["DBInstanceIdentifier"]))
            .filter(|reader| !reader.is_empty())
            .collect();
        if readers.is_empty() {
            return self.run.refuse(format!(
                "the cluster {name} has no reader instance to fail over to, so nothing was changed"
            ));
        }
        if writer.is_empty() {
            self.begin(&[])?;
        } else {
            self.begin(&[("primary", writer.clone())])?;
        }
        self.query(
            &client,
            "rds",
            "FailoverDBCluster",
            RDS_API_VERSION,
            vec![("DBClusterIdentifier", &name)],
            "rds:FailoverDBCluster",
        )
        .await
        .map_err(self.change_failed())?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "Cluster {name}: failing over \u{2014} its writer{} hands over to one of its readers ({}).",
                    if writer.is_empty() {
                        String::new()
                    } else {
                        format!(", {writer},")
                    },
                    readers.join(", ")
                ),
                self.api_call(&format!("DBClusterIdentifier={name}")),
            ],
        })
    }

    // ---- Lambda ---------------------------------------------------------------------------------

    fn function_arn(&self) -> String {
        let account = self
            .run
            .command
            .resource
            .as_ref()
            .map_or(self.account_id.clone(), |resource| {
                resource.account_id.clone()
            });
        format!(
            "arn:{}:lambda:{}:{account}:function:{}",
            self.partition(),
            self.region,
            self.run.part("functionName")
        )
    }

    /// The function's tags, when a tag is required (`checkLambdaTag`, lambda:ListTags).
    async fn check_lambda_tag(&self, client: &AwsChangeClient) -> Result<(), CloudError> {
        if self.run.settings.required_tag.is_none() {
            return self.run.check_required_tag(Some(&BTreeMap::new()));
        }
        let function_arn = self.function_arn();
        let answer = self
            .rest(
                client,
                CloudHttpMethod::Get,
                &["2017-03-31", "tags", &function_arn],
                &[],
                None,
                "lambda:ListTags",
            )
            .await
            .map_err(self.read_failed("for the tags of the Lambda function (lambda:ListTags)"))?;
        self.run
            .check_required_tag(Some(&string_map(read_object(Some(&answer), "Tags"))))
    }

    async fn set_lambda_concurrency(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.run.part("functionName");
        let client = self.client(&[self.run.resource_id().to_string()]).await?;
        self.check_lambda_tag(&client).await?;
        let answer = self
            .rest(
                &client,
                CloudHttpMethod::Get,
                &["2019-09-30", "functions", &name, "concurrency"],
                &[],
                None,
                "lambda:GetFunctionConcurrency",
            )
            .await
            .map_err(self.read_failed(
                "for the Lambda function's reserved concurrency (lambda:GetFunctionConcurrency)",
            ))?;
        let current = read_integer(Some(&answer), "ReservedConcurrentExecutions");
        let value = self.run.command.flags.get("value").cloned();
        let shown_current =
            current.map_or_else(|| "none".to_string(), |current| current.to_string());
        if current == Some(0) {
            return self.run.refuse(format!(
                "the Lambda function {name} has a reserved concurrency of 0, which stops it on purpose: lifting that is left to a person, so nothing was changed"
            ));
        }
        let Some(value) = value.filter(|value| value.to_string() != shown_current) else {
            return self.run.refuse(format!(
                "the Lambda function {name}'s reserved concurrency is already {shown_current}, so nothing was changed"
            ));
        };
        self.begin(&[("value", shown_current.clone())])?;
        if value == CloudParamValue::Word("none".to_string()) {
            self.rest(
                &client,
                CloudHttpMethod::Delete,
                &["2017-03-31", "functions", &name, "concurrency"],
                &[],
                None,
                "lambda:DeleteFunctionConcurrency",
            )
            .await
            .map_err(self.change_failed())?;
            return Ok(CloudChangeOutcome {
                lines: vec![
                    format!(
                        "Lambda function {name}: reserved concurrency {} (it now draws on the account's unreserved concurrency).",
                        arrow(&shown_current, "none")
                    ),
                    self.api_call("DeleteFunctionConcurrency"),
                ],
            });
        }
        let number = match &value {
            CloudParamValue::Number(number) => json!(number),
            CloudParamValue::Word(word) => json!(word),
        };
        self.rest(
            &client,
            CloudHttpMethod::Put,
            &["2017-03-31", "functions", &name, "concurrency"],
            &[],
            Some(&json!({ "ReservedConcurrentExecutions": number })),
            "lambda:PutFunctionConcurrency",
        )
        .await
        .map_err(self.change_failed())?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "Lambda function {name}: reserved concurrency {}.",
                    arrow(&shown_current, &value)
                ),
                self.api_call(&format!("ReservedConcurrentExecutions={value}")),
            ],
        })
    }

    /// The function's published version numbers (never `$LATEST`), ascending, and whether every
    /// page was read (`listLambdaVersions`).
    async fn list_lambda_versions(
        &self,
        client: &AwsChangeClient,
    ) -> Result<(Vec<i64>, bool), CloudError> {
        let name = self.run.part("functionName");
        let mut versions: Vec<i64> = Vec::new();
        let mut marker: Option<String> = None;
        for _ in 0..MAX_AWS_LIST_PAGES {
            let mut query = vec![(
                "MaxItems".to_string(),
                LAMBDA_VERSIONS_PAGE_SIZE.to_string(),
            )];
            if let Some(marker) = &marker {
                query.push(("Marker".to_string(), marker.clone()));
            }
            let answer = self
                .rest(
                    client,
                    CloudHttpMethod::Get,
                    &["2015-03-31", "functions", &name, "versions"],
                    &query,
                    None,
                    "lambda:ListVersionsByFunction",
                )
                .await
                .map_err(self.read_failed(&format!(
                    "for the versions of the Lambda function {name} (lambda:ListVersionsByFunction)"
                )))?;
            for entry in read_array(Some(&answer), "Versions") {
                if let Some(version) = entry
                    .as_object()
                    .and_then(|entry| integer_text(read_string(Some(entry), "Version")))
                {
                    versions.push(version);
                }
            }
            marker = read_string(Some(&answer), "NextMarker")
                .filter(|marker| !marker.is_empty())
                .map(str::to_string);
            if marker.is_none() {
                versions.sort_unstable();
                return Ok((versions, true));
            }
        }
        versions.sort_unstable();
        Ok((versions, false))
    }

    async fn roll_back_lambda_alias(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.run.part("functionName");
        let alias_name = self.run.part("alias");
        let client = self
            .client(&[self.run.resource_id().to_string(), self.function_arn()])
            .await?;
        self.check_lambda_tag(&client).await?;
        let alias = self
            .rest(
                &client,
                CloudHttpMethod::Get,
                &["2015-03-31", "functions", &name, "aliases", &alias_name],
                &[],
                None,
                "lambda:GetAlias",
            )
            .await
            .map_err(self.read_failed(&format!(
                "about the Lambda alias {alias_name} (lambda:GetAlias)"
            )))?;
        let current = read_string(Some(&alias), "FunctionVersion")
            .unwrap_or_default()
            .to_string();
        let weights = read_object(
            read_object(Some(&alias), "RoutingConfig"),
            "AdditionalVersionWeights",
        )
        .cloned();
        let (versions, complete) = self.list_lambda_versions(&client).await?;
        let target = match self.run.command.flags.get("to") {
            Some(to) => {
                let word = to.to_string();
                let (owner, version) = match word.rsplit_once(':') {
                    Some((owner, version)) => (owner.to_string(), integer_text(Some(version))),
                    None => (name.clone(), integer_text(Some(&word))),
                };
                let Some(version) = version.filter(|_| owner == name) else {
                    return self.run.refuse(format!(
                        "--to {word} is not a published version of the alias's own function, {name} (write the version number, such as --to 6), so nothing was changed"
                    ));
                };
                if version.to_string() == current {
                    return self.run.refuse(format!(
                        "the Lambda alias {alias_name} already points at version {version}, so nothing was changed"
                    ));
                }
                if !versions.contains(&version) {
                    return self.run.refuse(format!(
                        "the Lambda function {name} has no version {version}{}, so nothing was changed",
                        if complete {
                            ""
                        } else {
                            " among the versions the agent read"
                        }
                    ));
                }
                version
            }
            None => {
                let Some(current_number) = integer_text(Some(&current)) else {
                    return self.run.refuse(format!(
                        "the Lambda alias {alias_name} points at {}, which has no version before it: name the version to move to with --to, so nothing was changed",
                        if current.is_empty() { "no version" } else { &current }
                    ));
                };
                if !complete && !versions.iter().any(|version| *version >= current_number) {
                    return self.run.refuse(format!(
                        "the Lambda function {name} has more versions than the agent reads, so it cannot tell which one came before {current_number}: name it with --to, so nothing was changed"
                    ));
                }
                match versions.iter().rfind(|version| **version < current_number) {
                    Some(previous) => *previous,
                    None => {
                        return self.run.refuse(format!(
                            "the Lambda function {name} has no published version before {current_number}, so there is nothing to roll back to"
                        ))
                    }
                }
            }
        };
        let mut body = json!({
            "FunctionVersion": target.to_string(),
            "RoutingConfig": { "AdditionalVersionWeights": {} },
        });
        if let (Some(revision), Some(object)) = (
            read_string(Some(&alias), "RevisionId").filter(|revision| !revision.is_empty()),
            body.as_object_mut(),
        ) {
            object.insert("RevisionId".into(), Value::String(revision.to_string()));
        }
        if current.is_empty() {
            self.begin(&[])?;
        } else {
            self.begin(&[("version", current.clone())])?;
        }
        self.rest(
            &client,
            CloudHttpMethod::Put,
            &["2015-03-31", "functions", &name, "aliases", &alias_name],
            &[],
            Some(&body),
            "lambda:UpdateAlias",
        )
        .await
        .map_err(self.change_failed())?;
        let split: Vec<String> = weights
            .iter()
            .flatten()
            .map(|(version, weight)| {
                format!(
                    "{version} at {}%",
                    weight.as_f64().map_or_else(
                        || "?".to_string(),
                        |weight| ((weight * 100.0).round() as i64).to_string()
                    )
                )
            })
            .collect();
        let mut lines = vec![
            format!(
                "Lambda alias {alias_name} of function {name}: version {}, for all of its traffic.",
                arrow(&current, target)
            ),
            self.api_call(&format!("FunctionVersion={target}")),
        ];
        if !split.is_empty() {
            lines.push(format!(
                "It also sent traffic to {}; that routing was cleared, and undoing this change does not bring it back.",
                split.join(", ")
            ));
        }
        Ok(CloudChangeOutcome { lines })
    }

    // ---- SQS ------------------------------------------------------------------------------------

    async fn sqs(
        &self,
        client: &AwsChangeClient,
        action: &str,
        body: &Value,
    ) -> Result<Map<String, Value>, CloudError> {
        self.json(
            client,
            "sqs",
            &format!("{SQS_TARGET_PREFIX}.{action}"),
            "1.0",
            body,
            &format!("sqs:{action}"),
        )
        .await
    }

    async fn redrive_queue(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.run.part("queueName");
        let account = self
            .run
            .command
            .resource
            .as_ref()
            .map_or_else(String::new, |resource| resource.account_id.clone());
        let queue_url = sqs_queue_url(&self.region, &account, &name);
        // Reads first, with a session that may change nothing.
        let reader = self.client(&[]).await?;
        if self.run.settings.required_tag.is_some() {
            let tagged = self
                .sqs(&reader, "ListQueueTags", &json!({ "QueueUrl": queue_url }))
                .await
                .map_err(self.read_failed(&format!(
                    "for the tags of the queue {name} (sqs:ListQueueTags)"
                )))?;
            self.run
                .check_required_tag(Some(&string_map(read_object(Some(&tagged), "Tags"))))?;
        } else {
            self.run.check_required_tag(Some(&BTreeMap::new()))?;
        }
        let attributes = self
            .sqs(
                &reader,
                "GetQueueAttributes",
                &json!({
                    "QueueUrl": queue_url,
                    "AttributeNames": ["ApproximateNumberOfMessages", "QueueArn"],
                }),
            )
            .await
            .map_err(
                self.read_failed(&format!("about the queue {name} (sqs:GetQueueAttributes)")),
            )?;
        let messages = read_integer(
            read_object(Some(&attributes), "Attributes"),
            "ApproximateNumberOfMessages",
        );
        if messages == Some(0) {
            return self.run.refuse(format!(
                "the queue {name} holds no messages, so there is nothing to redrive"
            ));
        }
        let mut sources: Vec<String> = Vec::new();
        let mut next_token: Option<String> = None;
        for _ in 0..MAX_AWS_LIST_PAGES {
            let mut body = json!({ "QueueUrl": queue_url, "MaxResults": 100 });
            if let (Some(token), Some(object)) = (&next_token, body.as_object_mut()) {
                object.insert("NextToken".into(), Value::String(token.clone()));
            }
            let answer = self
                .sqs(&reader, "ListDeadLetterSourceQueues", &body)
                .await
                .map_err(self.read_failed(&format!(
                    "which queues send their failed messages to {name} (sqs:ListDeadLetterSourceQueues)"
                )))?;
            for url in read_array(Some(&answer), "queueUrls")
                .iter()
                .chain(read_array(Some(&answer), "QueueUrls"))
            {
                if let Some(url) = url.as_str() {
                    if !sources.iter().any(|known| known == url) {
                        sources.push(url.to_string());
                    }
                }
            }
            next_token = read_string(Some(&answer), "NextToken")
                .filter(|token| !token.is_empty())
                .map(str::to_string);
            if next_token.is_none() || sources.len() > MAX_REDRIVE_SOURCE_QUEUES {
                break;
            }
        }
        if sources.is_empty() {
            return self.run.refuse(format!(
                "the queue {name} is no queue's dead-letter queue, so it has nowhere to send its messages back to, and nothing was changed"
            ));
        }
        if sources.len() > MAX_REDRIVE_SOURCE_QUEUES {
            return self.run.refuse(format!(
                "the queue {name} is the dead-letter queue of more than {MAX_REDRIVE_SOURCE_QUEUES} queues: redriving it is left to a person, so nothing was changed"
            ));
        }
        let mut source_arns: Vec<String> = Vec::new();
        for url in &sources {
            match parse_sqs_queue_url(url) {
                Some((source_account, source_name)) if source_account == self.account_id => {
                    source_arns.push(format!(
                        "arn:{}:sqs:{}:{source_account}:{source_name}",
                        self.partition(),
                        self.region
                    ));
                }
                _ => {
                    return self.run.refuse(format!(
                        "a queue that sends its failed messages to {name} is not one of this account's ({}), so nothing was changed",
                        ou_resource_policy::core::utf16_prefix(url, 200)
                    ))
                }
            }
        }
        // Then the change, with a session that may change these queues only.
        let mut write_resources = vec![self.run.resource_id().to_string()];
        write_resources.extend(source_arns.iter().cloned());
        let writer = self.client(&write_resources).await?;
        let mut task = json!({ "SourceArn": self.run.resource_id() });
        if let ([destination], Some(object)) = (source_arns.as_slice(), task.as_object_mut()) {
            object.insert("DestinationArn".into(), Value::String(destination.clone()));
        }
        self.begin(&[])?;
        let answer = self
            .sqs(&writer, "StartMessageMoveTask", &task)
            .await
            .map_err(self.change_failed())?;
        let handle = read_string(Some(&answer), "TaskHandle").filter(|handle| !handle.is_empty());
        let mut lines = vec![
            format!(
                "Queue {name}: started moving its{} messages back to {}; SQS moves them in the background.",
                messages.map_or_else(String::new, |messages| format!(" ~{messages}")),
                match source_arns.as_slice() {
                    [only] => only.clone(),
                    many => format!("the queues they came from ({})", many.join(", ")),
                }
            ),
            self.api_call(&match source_arns.as_slice() {
                [only] => format!("SourceArn={}, DestinationArn={only}", self.run.resource_id()),
                _ => format!("SourceArn={}", self.run.resource_id()),
            }),
        ];
        if let Some(handle) = handle {
            lines.push(format!("Move task: {handle}"));
        }
        Ok(CloudChangeOutcome { lines })
    }

    // ---- App Runner -----------------------------------------------------------------------------

    async fn app_runner(
        &self,
        client: &AwsChangeClient,
        operation: &str,
        body: &Value,
    ) -> Result<Map<String, Value>, CloudError> {
        self.json(
            client,
            "apprunner",
            &format!("{APP_RUNNER_TARGET_PREFIX}.{operation}"),
            "1.0",
            body,
            &format!("apprunner:{operation}"),
        )
        .await
    }

    /// App Runner has no restart: StartDeployment deploys the latest version of the service's
    /// source. That is the version it runs only while the service deploys every new version on
    /// its own (automatic deployments), so the agent redeploys only such a service
    /// (`restartAppRunnerService`).
    async fn restart_app_runner_service(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.run.part("name");
        let resource_id = self.run.resource_id().to_string();
        let client = self.client(std::slice::from_ref(&resource_id)).await?;
        let answer = self
            .app_runner(
                &client,
                "DescribeService",
                &json!({ "ServiceArn": resource_id }),
            )
            .await
            .map_err(self.read_failed(&format!(
                "about the App Runner service {name} (apprunner:DescribeService)"
            )))?;
        let service = read_object(Some(&answer), "Service");
        if service.is_none() || read_string(service, "ServiceArn") != Some(resource_id.as_str()) {
            return self.run.refuse(format!(
                "App Runner has no service {resource_id}, so nothing was changed"
            ));
        }
        if self.run.settings.required_tag.is_none() {
            self.run.check_required_tag(Some(&BTreeMap::new()))?;
        } else {
            let tags = self
                .app_runner(
                    &client,
                    "ListTagsForResource",
                    &json!({ "ResourceArn": resource_id }),
                )
                .await
                .map_err(self.read_failed(
                    "for the tags of the App Runner service (apprunner:ListTagsForResource)",
                ))?;
            self.run
                .check_required_tag(Some(&read_aws_tag_list(tags.get("Tags"))))?;
        }
        let status = read_string(service, "Status").unwrap_or_default();
        if status != "RUNNING" {
            return self.run.refuse(format!(
                "the App Runner service {name} is {}, and a redeploy needs it RUNNING, so nothing was changed",
                if status.is_empty() {
                    "in an unknown state"
                } else {
                    status
                }
            ));
        }
        let source = read_object(service, "SourceConfiguration");
        if source.and_then(|source| source.get("AutoDeploymentsEnabled"))
            != Some(&Value::Bool(true))
        {
            return self.run.refuse(format!(
                "the App Runner service {name} deploys a new version of its source only when someone asks (automatic deployments are off), so a redeploy could start a version newer than the one it runs: a person redeploys it, and nothing was changed"
            ));
        }
        let image = read_string(read_object(source, "ImageRepository"), "ImageIdentifier")
            .filter(|image| !image.is_empty());
        let code = read_object(source, "CodeRepository");
        let branch = read_string(read_object(code, "SourceCodeVersion"), "Value")
            .filter(|branch| !branch.is_empty());
        let what = match (image, code) {
            (Some(image), _) => format!("the image {image}"),
            (None, Some(code)) => format!(
                "the latest commit of {}{}",
                read_string(Some(code), "RepositoryUrl")
                    .filter(|url| !url.is_empty())
                    .unwrap_or("its repository"),
                branch.map_or_else(String::new, |branch| format!(" ({branch})"))
            ),
            (None, None) => "its source".to_string(),
        };
        self.begin(&[])?;
        let started = self
            .app_runner(
                &client,
                "StartDeployment",
                &json!({ "ServiceArn": resource_id }),
            )
            .await
            .map_err(self.change_failed())?;
        let operation_id = read_string(Some(&started), "OperationId").filter(|id| !id.is_empty());
        let mut lines = vec![
            format!(
                "App Runner service {name}: redeploying {what}, the version it runs now (automatic deployments are on, so the latest version of its source is the one running). App Runner replaces its instances one by one, and keeps the version it runs if the new deployment fails."
            ),
            self.api_call(&format!("ServiceArn={resource_id}")),
        ];
        if let Some(operation_id) = operation_id {
            lines.push(format!("Operation: {operation_id}."));
        }
        Ok(CloudChangeOutcome { lines })
    }

    // ---- Elastic Beanstalk ----------------------------------------------------------------------

    /// Restarts the app server on each of the environment's instances, on the version it runs
    /// (`restartBeanstalkEnvironment`): nothing it runs or is set to changes.
    async fn restart_beanstalk_environment(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let application = self.run.part("application");
        let name = self.run.part("name");
        let resource_id = self.run.resource_id().to_string();
        let client = self.client(std::slice::from_ref(&resource_id)).await?;
        let root = self
            .query(
                &client,
                "elasticbeanstalk",
                "DescribeEnvironments",
                ELASTIC_BEANSTALK_API_VERSION,
                vec![
                    ("ApplicationName", &application),
                    ("EnvironmentNames.member.1", &name),
                    ("IncludeDeleted", "false"),
                ],
                "elasticbeanstalk:DescribeEnvironments",
            )
            .await
            .map_err(self.read_failed(&format!(
                "about the Elastic Beanstalk environment {name} (elasticbeanstalk:DescribeEnvironments)"
            )))?;
        let environment = xml_children(xml_find(Some(&root), "Environments"), "member")
            .into_iter()
            .find(|member| {
                xml_text(Some(member), &["EnvironmentName"]).as_deref() == Some(name.as_str())
                    && xml_text(Some(member), &["ApplicationName"]).as_deref()
                        == Some(application.as_str())
            });
        let Some(environment) = environment else {
            return self.run.refuse(format!(
                "there is no Elastic Beanstalk environment {name} of the application {application} in {}, so nothing was changed",
                self.region
            ));
        };
        if let Some(arn) =
            xml_text(Some(environment), &["EnvironmentArn"]).filter(|arn| !arn.is_empty())
        {
            if arn != resource_id {
                return self.run.refuse(format!(
                    "the Elastic Beanstalk environment named {name} is not the one {resource_id} names, so nothing was changed"
                ));
            }
        }
        if self.run.settings.required_tag.is_none() {
            self.run.check_required_tag(Some(&BTreeMap::new()))?;
        } else {
            let tags = self
                .query(
                    &client,
                    "elasticbeanstalk",
                    "ListTagsForResource",
                    ELASTIC_BEANSTALK_API_VERSION,
                    vec![("ResourceArn", &resource_id)],
                    "elasticbeanstalk:ListTagsForResource",
                )
                .await
                .map_err(self.read_failed(
                    "for the tags of the Elastic Beanstalk environment (elasticbeanstalk:ListTagsForResource)",
                ))?;
            self.run
                .check_required_tag(Some(&read_aws_xml_tags(xml_find(
                    Some(&tags),
                    "ResourceTags",
                ))))?;
        }
        let status = xml_text(Some(environment), &["Status"]).unwrap_or_default();
        if status != "Ready" {
            return self.run.refuse(format!(
                "the Elastic Beanstalk environment {name} is {}, and a restart needs it Ready, so nothing was changed",
                if status.is_empty() {
                    "in an unknown state"
                } else {
                    &status
                }
            ));
        }
        let version =
            xml_text(Some(environment), &["VersionLabel"]).filter(|version| !version.is_empty());
        self.begin(&[])?;
        self.query(
            &client,
            "elasticbeanstalk",
            "RestartAppServer",
            ELASTIC_BEANSTALK_API_VERSION,
            vec![("EnvironmentName", &name)],
            "elasticbeanstalk:RestartAppServer",
        )
        .await
        .map_err(self.change_failed())?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "Elastic Beanstalk environment {name} (application {application}): restarting the app server on each of its instances, on the version it runs now{}. Requests may fail while the app servers restart.",
                    version.map_or_else(String::new, |version| format!(", {version}"))
                ),
                self.api_call(&format!("EnvironmentName={name}")),
            ],
        })
    }
}
