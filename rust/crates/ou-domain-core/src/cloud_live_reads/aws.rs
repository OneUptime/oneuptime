//! The live reads of an AWS account (Node's `LiveRead/AwsLiveRead.ts`), through the connection's
//! read-only role (or access key), each signed with Signature Version 4 like every other AWS call
//! of a connection:
//!
//! - `describe`: ECS DescribeServices; EC2 DescribeInstances and DescribeInstanceStatus; RDS
//!   DescribeDBInstances or DescribeDBClusters; Auto Scaling DescribeAutoScalingGroups; Lambda
//!   GetFunctionConfiguration, GetFunctionConcurrency and GetAlias (REST: GET); SQS
//!   GetQueueAttributes (AWS JSON 1.0); ELB DescribeTargetGroups or DescribeLoadBalancers. Any
//!   other resource: OneUptime's stored copy, said to be not live.
//! - `recent-events`: ECS service events; RDS DescribeEvents; Auto Scaling
//!   DescribeScalingActivities; for anything else CloudTrail LookupEvents of the resource's ARN,
//!   then its name. Of a CloudTrail event only the call, the caller, the time and its error code
//!   are read - never its request, which can carry anything.
//! - `target-health`: ELB DescribeTargetHealth of the target group, or of each target group of
//!   the load balancer.
//! - `quota-usage`: Service Quotas ListServiceQuotas for the resource's service in its Region,
//!   with each quota's usage metric from CloudWatch GetMetricData (its Maximum over the last
//!   hour), highest usage first.
//! - `read-logs`: CloudWatch Logs FilterLogEvents on the resource's log groups: a Lambda
//!   function's, the awslogs group of an ECS service's containers (DescribeTaskDefinition), an
//!   RDS database's exported logs (DescribeLogGroups), or a log group named by its ARN. Newest
//!   lines first ([`AwsLiveRead::read_newest_log_events`]).
//!
//! EC2, RDS, Auto Scaling and ELB answer in XML ([`super::aws_xml`]); the others in JSON. Every
//! call names the IAM action it needs, so a refusal says which one the role is missing. A task
//! definition's environment, a function's environment and a queue's policy are never read into
//! the answer.

use super::aws_xml::{parse_aws_xml, xml_find, xml_list, xml_text, AwsXmlElement};
use super::format::{
    format_number, js_number, live_entries, live_header, live_text, live_time, live_time_of_millis,
    live_usage, slice_whole, utf16_len, LiveReadText, LIVE_READ_MAX_LOG_LINE_LENGTH,
};
use super::{called, LiveReadFailure, LiveReadTarget, NotFoundRecogniser};
use crate::cloud_costs::aws::{read_rest, send_json, JsonCall};
use crate::cloud_costs::records::ReadBudget;
use crate::cloud_reads::aws_cloudwatch::{CloudWatch, Dimension, MetricQuery};
use crate::cloud_savings::aws::{error_code, read_query, AwsKeys};
use crate::cloud_savings::cloud::{CloudError, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_resource_policy::cloud_catalog::{
    get_cloud_integer_flag, get_cloud_resource_kind, CloudParamValue, CloudProvider,
    CLOUD_DEFAULT_EVENT_HOURS, CLOUD_DEFAULT_LOG_MINUTES, CLOUD_DEFAULT_ROW_LIMIT,
};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::LazyLock;

const PROVIDER_TITLE: &str = "AWS";
pub const AWS_LIVE_READ_SETUP_HINT: &str = "Run the AWS connection's setup command again: it adds the read permissions OneUptime AI's live reads use.";
const ECS_TARGET_PREFIX: &str = "AmazonEC2ContainerServiceV20141113";
const CLOUDTRAIL_LOOKUP_TARGET: &str =
    "com.amazonaws.cloudtrail.v20131101.CloudTrail_20131101.LookupEvents";
const SERVICE_QUOTAS_TARGET: &str = "ServiceQuotasV20190624.ListServiceQuotas";
const LOGS_TARGET_PREFIX: &str = "Logs_20140328";
const SQS_GET_ATTRIBUTES_TARGET: &str = "AmazonSQS.GetQueueAttributes";
const EC2_VERSION: &str = "2016-11-15";
const RDS_VERSION: &str = "2014-10-31";
const AUTOSCALING_VERSION: &str = "2011-01-01";
const ELB_VERSION: &str = "2015-12-01";
const HOUR_MS: i64 = 60 * 60 * 1000;
/// What lists are cut to in a describe (which takes no --limit).
const DESCRIBE_MAX_EVENTS: usize = 5;
const DESCRIBE_MAX_ITEMS: usize = 20;
const DESCRIBE_MAX_INSTANCES: usize = 50;
const MAX_TAGS: usize = 20;
const MAX_TARGETS_PER_GROUP: usize = 100;
const MAX_TARGET_GROUPS: usize = 10;
/// Pages of one listing a read asks for at most.
const MAX_EVENT_PAGES: usize = 3;
const MAX_TRAIL_PAGES: usize = 4;
const MAX_QUOTA_PAGES: usize = 3;
/// The most log groups one read-logs reads (an RDS database exports several).
const MAX_LOG_GROUPS: usize = 5;
/// FilterLogEvents' own largest page.
const LOG_PAGE_EVENTS: u32 = 10000;
/// The narrowest stretch of a log the newest lines are looked for in.
const MIN_LOG_WINDOW_MS: f64 = 1000.0;
/// The longest CloudTrailEvent document read for its error code.
const MAX_TRAIL_EVENT_LENGTH: usize = 256 * 1024;

/// The live describes, by kind, for the stored copy's note.
const LIVE_DESCRIBE_KINDS: &str = "ECS services, EC2 instances, RDS instances and Aurora clusters, Auto Scaling groups, Lambda functions and aliases, SQS queues, target groups and load balancers";

/// What a --filter may hold (the catalog's SearchText), kept as a second guard.
const SEARCH_TEXT_CHARACTERS: &str =
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789 _.:/@=,+#()-";

/// Words of a stored copy's property path never shown: an environment, a secret, a key
/// (`HIDDEN_PROPERTY_REGEX`, read without regard to case).
const HIDDEN_PROPERTY_WORDS: &[&str] = &[
    "environment",
    "secret",
    "passw",
    "token",
    "credential",
    "privatekey",
    "private_key",
    "apikey",
    "api_key",
    "userdata",
    "user_data",
];

/// AWS's error codes that mean "no such resource", beyond a 404 and the *NotFound* family.
const NOT_FOUND_CODES: &[&str] = &[
    "ResourceNotFoundException",
    "NoSuchResourceException",
    "QueueDoesNotExist",
    "AWS.SimpleQueueService.NonExistentQueue",
];

/// CloudTrail events that are machinery, not a change worth naming next to an incident: by
/// service (`NOISY_SOURCES`), or by service and operation (`NOISY_OPERATIONS`), as Node's
/// `AwsChanges` reads them.
const NOISY_SOURCES: &[&str] = &[
    "sts.amazonaws.com",
    "signin.amazonaws.com",
    "sso.amazonaws.com",
    "kms.amazonaws.com",
    "notifications.amazonaws.com",
    "health.amazonaws.com",
    "cloudshell.amazonaws.com",
];
const NOISY_OPERATIONS: &[&str] = &[
    "ecs:SubmitTaskStateChange",
    "ecs:SubmitContainerStateChange",
    "ecs:SubmitAttachmentStateChanges",
    "ecs:RegisterContainerInstance",
    "ssm:UpdateInstanceInformation",
    "ssm:UpdateInstanceAssociationStatus",
    "logs:CreateLogStream",
    "logs:CreateLogGroup",
    "logs:PutRetentionPolicy",
    "ec2:CreateNetworkInterface",
    "ec2:DeleteNetworkInterface",
    "ec2:AttachNetworkInterface",
    "ec2:DetachNetworkInterface",
    "ec2:CreateTags",
    "ec2:DeleteTags",
    "cloudtrail:LookupEvents",
];

/// The Service Quotas service codes a resource's service is counted under: an Auto Scaling
/// group's instances are EC2's, an ECS service's tasks are ECS's and Fargate's. Any other service
/// is asked by its own code (`QUOTA_SERVICE_CODES`).
fn quota_service_codes(service: &str) -> Vec<String> {
    let codes: &[&str] = match service {
        "ec2" | "autoscaling" => &["ec2"],
        "ecs" => &["ecs", "fargate"],
        "lambda" => &["lambda"],
        "rds" => &["rds"],
        "elasticloadbalancing" => &["elasticloadbalancing"],
        "sqs" => &["sqs"],
        other => return vec![other.to_string()],
    };
    codes.iter().map(|code| (*code).to_string()).collect()
}

/// `awsOperationOf`: "ec2.amazonaws.com" and "RunInstances" are "ec2:RunInstances".
pub fn aws_operation_of(event_source: &str, event_name: &str) -> String {
    let service = event_source
        .split('.')
        .next()
        .filter(|service| !service.is_empty())
        .unwrap_or(event_source);
    format!("{service}:{event_name}")
}

/// `isAwsChangeNoise`: an event that is machinery, not a change.
pub fn is_aws_change_noise(event_source: &str, event_name: &str) -> bool {
    NOISY_SOURCES.contains(&event_source.to_lowercase().as_str())
        || NOISY_OPERATIONS.contains(&aws_operation_of(event_source, event_name).as_str())
}

/// `AWS_REGION_NAME`: `^[a-z]{2}(?:-gov|-iso|-isob)?-[a-z]{2,12}-[0-9]{1,2}$`.
fn is_aws_region_name(text: &str) -> bool {
    let made_of = |part: &str, least: usize, most: usize, allowed: fn(&u8) -> bool| {
        (least..=most).contains(&part.len()) && part.bytes().all(|b| allowed(&b))
    };
    let read = |area: &str, direction: &str, number: &str| {
        made_of(area, 2, 2, u8::is_ascii_lowercase)
            && made_of(direction, 2, 12, u8::is_ascii_lowercase)
            && made_of(number, 1, 2, u8::is_ascii_digit)
    };
    let parts: Vec<&str> = text.split('-').collect();
    match parts.as_slice() {
        [area, direction, number] => read(area, direction, number),
        [area, special, direction, number] => {
            matches!(*special, "gov" | "iso" | "isob") && read(area, direction, number)
        }
        _ => false,
    }
}

/// `getAwsHost`: a service's host in a Region.
fn aws_host(service: &str, region: &str) -> String {
    let region = region.trim();
    let domain = if region.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    format!("{service}.{region}.{domain}")
}

/// `LOG_GROUP_NAME_REGEX`: what a CloudWatch Logs group's name may hold (AWS's own rule).
fn is_log_group_name(name: &str) -> bool {
    (1..=512).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./#-".contains(&b))
}

/// `HIDDEN_PROPERTY_REGEX`: a property path that names an environment, a secret or a key.
fn is_hidden_property(path: &str) -> bool {
    let path = path.to_lowercase();
    HIDDEN_PROPERTY_WORDS.iter().any(|word| path.contains(word))
}

/// JavaScript's `String.prototype.trim`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

/// JavaScript's `Math.round`: halves up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// JavaScript's `<` of two strings: by UTF-16 code unit.
fn js_compare(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// An object's keys in `Object.keys` order: array indexes first, ascending, then the others.
fn js_keys(map: &Map<String, Value>) -> Vec<&String> {
    let index_of = |key: &str| -> Option<u64> {
        let is_canonical = !key.is_empty()
            && key.bytes().all(|b| b.is_ascii_digit())
            && (key == "0" || !key.starts_with('0'));
        key.parse::<u64>()
            .ok()
            .filter(|index| is_canonical && *index < u64::from(u32::MAX))
    };
    let mut indexes: Vec<(u64, &String)> = map
        .keys()
        .filter_map(|key| index_of(key).map(|index| (index, key)))
        .collect();
    indexes.sort_by_key(|(index, _)| *index);
    let mut keys: Vec<&String> = indexes.into_iter().map(|(_, key)| key).collect();
    keys.extend(map.keys().filter(|key| index_of(key).is_none()));
    keys
}

static EMPTY_OBJECT: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);

/// `readObject`: an object read off the cloud's JSON; an empty one for anything else.
fn read_object(value: Option<&Value>) -> &Map<String, Value> {
    value.and_then(Value::as_object).unwrap_or(&EMPTY_OBJECT)
}

/// `readArray`: an array read off the cloud's JSON; none for anything else.
fn read_array(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// `readText`: a string, trimmed; "" for anything else.
fn read_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => js_trim(text).to_string(),
        _ => String::new(),
    }
}

/// `readNumber`: a number off AWS's JSON or XML text; `None` when it is none.
fn read_number(value: Option<&Value>) -> Option<f64> {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !js_trim(text).is_empty() => js_trim(text).parse::<f64>().ok(),
        _ => None,
    };
    number.filter(|number| number.is_finite())
}

/// `Date.parse`: epoch milliseconds, `NaN` when the text is no time.
fn js_date_parse(text: &str) -> f64 {
    super::format::parse_live_time(text).map_or(f64::NAN, |ms| ms as f64)
}

/// `readAwsTimestamp`: a JSON answer's epoch seconds, or a time's text, as epoch milliseconds;
/// `NaN` when it is neither.
fn read_aws_timestamp(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().map_or(f64::NAN, |seconds| seconds * 1000.0),
        Some(Value::String(text)) => js_date_parse(text),
        _ => f64::NAN,
    }
}

/// `liveTime` of epoch milliseconds that may be no time.
fn live_time_ms(ms: f64, milliseconds: bool) -> String {
    if ms.is_finite() {
        live_time_of_millis(ms.trunc() as i64, milliseconds)
    } else {
        String::new()
    }
}

/// `toISOString`.
fn iso(at: &DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn is_not_found_code(code: &str) -> bool {
    code.ends_with("NotFound")
        || code.ends_with("NotFoundFault")
        || code.ends_with("NotFoundException")
        || code.ends_with(".NotFound")
        || NOT_FOUND_CODES.contains(&code)
}

/// `notFoundIn`: a failure that says the resource is not there, as the sentence to say ("AWS has
/// no ECS cluster prod in us-east-1 ..."); `None` for any other.
fn not_found_in(what: String) -> impl Fn(&CloudError) -> Option<String> + Send + Sync {
    move |error: &CloudError| {
        let code = error_code(&error.body);
        if error.status != Some(404) && !is_not_found_code(&code) {
            return None;
        }
        Some(format!(
            "AWS has no {what}{}: it may have been deleted or renamed since OneUptime listed it.",
            if code.is_empty() {
                String::new()
            } else {
                format!(" ({})", live_text(&code, 100, false))
            }
        ))
    }
}

/// `lastSegment`: "web:42" of ".../task-definition/web:42".
fn last_segment(value: &str) -> &str {
    match value.rfind('/') {
        Some(slash) => &value[slash + 1..],
        None => value,
    }
}

/// `parseJsonText`: a JSON document AWS returns as a string (a queue's redrive policy), or an
/// empty object.
fn parse_json_text(value: Option<&Value>, max_length: usize) -> Map<String, Value> {
    let Some(Value::String(text)) = value else {
        return Map::new();
    };
    if utf16_len(text) > max_length {
        return Map::new();
    }
    let trimmed = js_trim(text);
    if !trimmed.starts_with('{') {
        return Map::new();
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(object)) => object,
        _ => Map::new(),
    }
}

/// `toAwsFilterPattern`: a --filter as a CloudWatch Logs filter pattern - one quoted term,
/// holding only the characters the catalog lets the text hold (a second guard: the catalog
/// already refused anything else).
pub fn to_aws_filter_pattern(text: &str) -> String {
    let kept: String = text
        .chars()
        .filter(|c| SEARCH_TEXT_CHARACTERS.contains(*c))
        .collect();
    format!("\"{}\"", js_trim(&kept))
}

/// `readXmlAnswer`: an answer's XML, read; "XML OneUptime could not read" when the reader
/// refused it.
fn read_xml_answer(text: &str, action: &str) -> Result<AwsXmlElement, LiveReadFailure> {
    parse_aws_xml(text).map_err(|error| {
        LiveReadFailure::Cloud(CloudError {
            message: format!("AWS {action} answered with XML OneUptime could not read: {error}"),
            kind: FailureKind::Other,
            status: None,
            body: String::new(),
        })
    })
}

/// One CloudWatch Logs event.
#[derive(Debug, Clone)]
struct AwsLogEvent {
    time_ms: f64,
    group: String,
    stream: String,
    message: String,
    id: String,
}

/// A log group, and the Region it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AwsLogGroup {
    name: String,
    region: String,
}

/// One quota of Service Quotas, with its usage once read.
#[derive(Debug, Clone)]
struct AwsQuota {
    service_code: String,
    code: String,
    name: String,
    value: f64,
    unit: String,
    usage: Option<f64>,
    metric: Option<MetricQuery>,
}

/// One target group's target health: its lines, how many targets it has, and how many are in
/// each state.
struct TargetHealth {
    lines: Vec<String>,
    total: usize,
    summary: String,
}

/// One read of an AWS account.
struct AwsLiveRead<'a> {
    clouds: &'a Clouds,
    keys: &'a AwsKeys,
    target: &'a LiveReadTarget,
    budget: &'a ReadBudget,
    at: DateTime<Utc>,
    notes: Vec<String>,
}

/// One live read of the command's resource, signed with `keys`: the text the model reads.
pub async fn read(
    clouds: &Clouds,
    keys: &AwsKeys,
    target: &LiveReadTarget,
    budget: &ReadBudget,
    at: DateTime<Utc>,
) -> Result<String, LiveReadFailure> {
    let mut reader = AwsLiveRead {
        clouds,
        keys,
        target,
        budget,
        at,
        notes: Vec::new(),
    };
    match target.command.operation.name {
        "describe" => reader.describe().await,
        "recent-events" => reader.recent_events().await,
        "target-health" => reader.target_health().await,
        "quota-usage" => reader.quota_usage().await,
        "read-logs" => reader.read_logs().await,
        other => Err(LiveReadFailure::Refused(format!(
            "cloud {other} is not one of the reads OneUptime makes on AWS."
        ))),
    }
}

impl AwsLiveRead<'_> {
    // ---- calls ------------------------------------------------------------------------------

    fn id(&self) -> &str {
        &self.target.resource.id
    }

    fn part(&self, name: &str) -> &str {
        self.target.resource.part(name)
    }

    fn kind(&self) -> Option<&'static str> {
        self.target.resource.kind
    }

    /// How the answer names the resource: "ECS service", "log group", "resource".
    fn kind_name(&self) -> &'static str {
        if let Some(known) = get_cloud_resource_kind(CloudProvider::Aws, self.kind()) {
            return known.display_name;
        }
        if self.part("service") == "lambda" && !self.part("functionName").is_empty() {
            return "Lambda function version";
        }
        if !self.log_group_of_arn().is_empty() {
            return "log group";
        }
        "resource"
    }

    /// The Region the resource is in, or `None` for a global one.
    fn region_or_none(&self) -> Option<String> {
        let region = self
            .target
            .resource
            .region
            .clone()
            .filter(|region| !region.is_empty())
            .or_else(|| self.target.inventory.as_ref().map(|row| row.region.clone()))
            .unwrap_or_default();
        is_aws_region_name(&region).then_some(region)
    }

    fn require_region(&self) -> Result<String, LiveReadFailure> {
        self.region_or_none().ok_or_else(|| {
            LiveReadFailure::Refused(format!(
                "{} names no AWS Region, and cloud {} reads one Region.",
                live_text(self.id(), 200, false),
                self.target.command.operation.name
            ))
        })
    }

    fn integer_flag(&self, name: &str, fallback: u32) -> u32 {
        get_cloud_integer_flag(&self.target.command, name).unwrap_or(fallback)
    }

    fn text_flag(&self, name: &str) -> String {
        match self.target.command.flags.get(name) {
            Some(CloudParamValue::Word(word)) => word.clone(),
            _ => String::new(),
        }
    }

    /// A Query protocol call (EC2, RDS, Auto Scaling, ELB): its XML answer.
    async fn query(
        &self,
        service: &str,
        action: &str,
        version: &str,
        region: &str,
        fields: &[(&str, String)],
        not_found: NotFoundRecogniser<'_>,
    ) -> Result<AwsXmlElement, LiveReadFailure> {
        let url = self.clouds.endpoints.aws(service, region);
        let mut all: Vec<(&str, String)> = vec![
            ("Action", action.to_string()),
            ("Version", version.to_string()),
        ];
        all.extend(fields.iter().cloned());
        let step = format!("{action} request in {region}");
        let result = read_query(
            self.clouds,
            self.keys,
            &url,
            service,
            region,
            &step,
            &all,
            self.budget,
        )
        .await;
        let text = called(&format!("{service}:{action}"), not_found, result)?;
        read_xml_answer(&text, action)
    }

    /// A JSON protocol call (ECS, SQS, CloudTrail, Service Quotas, CloudWatch Logs).
    #[allow(clippy::too_many_arguments)]
    async fn json(
        &self,
        service: &str,
        region: &str,
        target: &str,
        json_version: &str,
        body: &Value,
        permission: &str,
        not_found: NotFoundRecogniser<'_>,
    ) -> Result<Value, LiveReadFailure> {
        let action = target
            .rsplit('.')
            .next()
            .filter(|action| !action.is_empty())
            .unwrap_or(target);
        let step = format!("{action} request in {region}");
        let result = send_json(
            self.clouds,
            self.keys,
            JsonCall {
                service,
                region,
                target,
                step: &step,
                json_version,
                provider_title: PROVIDER_TITLE,
            },
            body,
            self.budget,
        )
        .await;
        called(permission, not_found, result)
    }

    /// A REST call (Lambda): a GET, signed with the same Signature Version 4 signer, the query in
    /// the signature, asked again when throttled.
    #[allow(clippy::too_many_arguments)]
    async fn rest_get(
        &self,
        service: &str,
        region: &str,
        path: &str,
        query: &[(&str, String)],
        permission: &str,
        step: &str,
        not_found: NotFoundRecogniser<'_>,
    ) -> Result<Value, LiveReadFailure> {
        let result = read_rest(
            self.clouds,
            self.keys,
            service,
            region,
            path,
            query,
            step,
            PROVIDER_TITLE,
            self.budget,
        )
        .await;
        called(permission, not_found, result)
    }

    fn header(&self, calls: &[&str], subject: &str) -> LiveReadText {
        LiveReadText::new(live_header("AWS", &self.at, calls, subject))
    }

    fn finish(&self, mut text: LiveReadText) -> String {
        for note in &self.notes {
            text.note(note);
        }
        text.text()
    }

    /// `readOptionalPart`: a part of a read the rest does not depend on (an EC2 instance's
    /// status checks next to its state) - its value, or, when the connection may not make the
    /// call, the budget ran out or AWS failed, `None` and a note saying why, so the read still
    /// answers with what it could read.
    fn optional_part<T>(
        &mut self,
        what: &str,
        read: Result<T, LiveReadFailure>,
    ) -> Result<Option<T>, LiveReadFailure> {
        match read {
            Ok(value) => Ok(Some(value)),
            Err(LiveReadFailure::BudgetSpent) => {
                self.notes.push(format!(
                    "{what} not read: the read reached its request limit first."
                ));
                Ok(None)
            }
            Err(LiveReadFailure::Permission { permission, .. }) => {
                self.notes.push(format!(
                    "{what} not read: the connection may not call {}. {AWS_LIVE_READ_SETUP_HINT}",
                    permission
                        .as_deref()
                        .filter(|permission| !permission.is_empty())
                        .unwrap_or("the API it needs")
                ));
                Ok(None)
            }
            Err(LiveReadFailure::Cloud(error)) => {
                self.notes
                    .push(format!("{what} not read: {}", error.message));
                Ok(None)
            }
            Err(other) => Err(other),
        }
    }

    // ---- describe ---------------------------------------------------------------------------

    async fn describe(&mut self) -> Result<String, LiveReadFailure> {
        match self.kind() {
            Some("ecs-service") => self.describe_ecs_service().await,
            Some("ec2-instance") => self.describe_ec2_instance().await,
            Some("rds-instance") => self.describe_rds_instance().await,
            Some("rds-cluster") => self.describe_rds_cluster().await,
            Some("autoscaling-group") => self.describe_auto_scaling_group().await,
            Some("lambda-function" | "lambda-alias") => self.describe_lambda().await,
            Some("sqs-queue") => self.describe_sqs_queue().await,
            Some("elb-target-group") => self.describe_target_group().await,
            Some("elb-load-balancer") => self.describe_load_balancer().await,
            // A Lambda function's version ARN (function:name:3) is read like its function.
            _ if self.part("service") == "lambda" && !self.part("functionName").is_empty() => {
                self.describe_lambda().await
            }
            _ => self.describe_stored_copy(),
        }
    }

    async fn read_ecs_service(&self, region: &str) -> Result<Value, LiveReadFailure> {
        let cluster = self.part("cluster").to_string();
        let name = self.part("name").to_string();
        let not_found = not_found_in(format!("ECS cluster {cluster} in {region}"));
        let answer = self
            .json(
                "ecs",
                region,
                &format!("{ECS_TARGET_PREFIX}.DescribeServices"),
                "1.1",
                &json!({ "cluster": cluster, "services": [name] }),
                "ecs:DescribeServices",
                Some(&not_found),
            )
            .await?;
        let service = read_array(answer.get("services"))
            .iter()
            .find(|candidate| read_text(candidate.get("serviceName")) == name)
            .cloned();
        match service {
            Some(service) => Ok(service),
            None => {
                let reason = read_text(
                    read_array(answer.get("failures"))
                        .first()
                        .and_then(|failure| failure.get("reason")),
                );
                Err(LiveReadFailure::NotFound(format!(
                    "AWS has no ECS service {name} in cluster {cluster} ({region}){}: it may have been deleted or renamed since OneUptime listed it.",
                    if reason.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", live_text(&reason, 100, false))
                    }
                )))
            }
        }
    }

    /// `ecsEvents`: a service's events with a time and words, newest first.
    fn ecs_events(service: &Value) -> Vec<(f64, String)> {
        let mut events: Vec<(f64, String)> = read_array(service.get("events"))
            .iter()
            .map(|event| {
                (
                    read_aws_timestamp(event.get("createdAt")),
                    read_text(event.get("message")),
                )
            })
            .filter(|(time, message)| time.is_finite() && !message.is_empty())
            .collect();
        events.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
        events
    }

    /// `ecsDeployment`: "PRIMARY ecs-svc/1: task definition web:42, desired 4, running 3, ...".
    fn ecs_deployment(deployment: &Value) -> String {
        let count = |key: &str| format_number(read_number(deployment.get(key)).unwrap_or(0.0));
        let mut parts = vec![
            format!(
                "task definition {}",
                last_segment(&read_text(deployment.get("taskDefinition")))
            ),
            format!("desired {}", count("desiredCount")),
            format!("running {}", count("runningCount")),
            format!("pending {}", count("pendingCount")),
        ];
        if let Some(failed) =
            read_number(deployment.get("failedTasks")).filter(|failed| *failed != 0.0)
        {
            parts.push(format!("failed tasks {}", format_number(failed)));
        }
        let rollout = read_text(deployment.get("rolloutState"));
        let rollout_reason = read_text(deployment.get("rolloutStateReason"));
        if !rollout.is_empty() {
            parts.push(format!(
                "rollout {rollout}{}",
                if rollout_reason.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", live_text(&rollout_reason, 300, false))
                }
            ));
        }
        let created = live_time_ms(read_aws_timestamp(deployment.get("createdAt")), false);
        let updated = live_time_ms(read_aws_timestamp(deployment.get("updatedAt")), false);
        if !created.is_empty() {
            parts.push(format!("created {created}"));
        }
        if !updated.is_empty() {
            parts.push(format!("updated {updated}"));
        }
        let status = read_text(deployment.get("status"));
        format!(
            "{} {}: {}",
            if status.is_empty() {
                "deployment"
            } else {
                status.as_str()
            },
            read_text(deployment.get("id")),
            parts.join(", ")
        )
    }

    async fn describe_ecs_service(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let service = self.read_ecs_service(&region).await?;
        let mut text = self.header(
            &["ECS DescribeServices"],
            &format!("ECS service {}", self.id()),
        );
        let count = |key: &str| format_number(read_number(service.get(key)).unwrap_or(0.0));
        text.fact_value("status", service.get("status"));
        text.fact(
            "tasks",
            &format!(
                "desired {}, running {}, pending {}",
                count("desiredCount"),
                count("runningCount"),
                count("pendingCount")
            ),
        );
        text.fact_value("task definition", service.get("taskDefinition"));
        let launch_type = read_text(service.get("launchType"));
        let launch_type = if launch_type.is_empty() {
            read_array(service.get("capacityProviderStrategy"))
                .iter()
                .map(|strategy| {
                    format!(
                        "{} weight {}",
                        read_text(strategy.get("capacityProvider")),
                        format_number(read_number(strategy.get("weight")).unwrap_or(0.0))
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            launch_type
        };
        text.fact("launch type", &launch_type);
        text.fact_value("platform version", service.get("platformVersion"));
        text.fact_value("scheduling", service.get("schedulingStrategy"));
        let breaker = read_object(
            read_object(service.get("deploymentConfiguration")).get("deploymentCircuitBreaker"),
        );
        if let Some(Value::Bool(enabled)) = breaker.get("enable") {
            text.fact(
                "deployment circuit breaker",
                &if *enabled {
                    format!(
                        "on{}",
                        if breaker.get("rollback") == Some(&Value::Bool(true)) {
                            ", rolls back a failed deployment"
                        } else {
                            ""
                        }
                    )
                } else {
                    "off".to_string()
                },
            );
        }
        if let Some(grace) = read_number(service.get("healthCheckGracePeriodSeconds")) {
            text.fact(
                "health check grace period",
                &format!("{}s", format_number(grace)),
            );
        }
        let load_balancers = read_array(service.get("loadBalancers"));
        text.list(
            "load balancers",
            &load_balancers
                .iter()
                .take(DESCRIBE_MAX_ITEMS)
                .map(|balancer| {
                    let target_group = read_text(balancer.get("targetGroupArn"));
                    format!(
                        "{} to container {}:{}",
                        if target_group.is_empty() {
                            read_text(balancer.get("loadBalancerName"))
                        } else {
                            target_group
                        },
                        read_text(balancer.get("containerName")),
                        format_number(read_number(balancer.get("containerPort")).unwrap_or(0.0))
                    )
                })
                .collect::<Vec<_>>(),
            Some(load_balancers.len()),
            None,
            None,
        );
        let deployments = read_array(service.get("deployments"));
        text.list(
            "deployments",
            &deployments
                .iter()
                .take(DESCRIBE_MAX_ITEMS)
                .map(Self::ecs_deployment)
                .collect::<Vec<_>>(),
            Some(deployments.len()),
            None,
            None,
        );
        let events = Self::ecs_events(&service);
        text.list(
            "newest events",
            &events
                .iter()
                .take(DESCRIBE_MAX_EVENTS)
                .map(|(time, message)| format!("{} {message}", live_time_ms(*time, false)))
                .collect::<Vec<_>>(),
            Some(events.len()),
            None,
            None,
        );
        Ok(self.finish(text))
    }

    async fn describe_ec2_instance(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let instance_id = self.part("instanceId").to_string();
        let not_found = not_found_in(format!("EC2 instance {instance_id} in {region}"));
        let root = self
            .query(
                "ec2",
                "DescribeInstances",
                EC2_VERSION,
                &region,
                &[("InstanceId.1", instance_id.clone())],
                Some(&not_found),
            )
            .await?;
        let mut instance: Option<&AwsXmlElement> = None;
        if let Some(reservations) = xml_find(Some(&root), "reservationSet") {
            for reservation in &reservations.children {
                for candidate in xml_list(Some(reservation), "instancesSet") {
                    if xml_text(Some(candidate), "instanceId") == instance_id {
                        instance = Some(candidate);
                    }
                }
            }
        }
        let Some(instance) = instance else {
            return Err(LiveReadFailure::NotFound(format!(
                "AWS has no EC2 instance {instance_id} in {region}: it may have been terminated since OneUptime listed it."
            )));
        };
        let status_read = self
            .query(
                "ec2",
                "DescribeInstanceStatus",
                EC2_VERSION,
                &region,
                &[
                    ("InstanceId.1", instance_id.clone()),
                    ("IncludeAllInstances", "true".to_string()),
                ],
                None,
            )
            .await;
        let status: Option<AwsXmlElement> = self
            .optional_part("Status checks", status_read)?
            .and_then(|answer| {
                xml_list(Some(&answer), "instanceStatusSet")
                    .iter()
                    .find(|item| xml_text(Some(item), "instanceId") == instance_id)
                    .cloned()
            });
        let mut tags: Map<String, Value> = Map::new();
        for tag in xml_list(Some(instance), "tagSet") {
            let key = xml_text(Some(tag), "key");
            if !key.is_empty() {
                tags.insert(key, Value::from(xml_text(Some(tag), "value")));
            }
        }
        let calls: &[&str] = if status.is_some() {
            &["EC2 DescribeInstances", "DescribeInstanceStatus"]
        } else {
            &["EC2 DescribeInstances"]
        };
        let mut text = self.header(calls, &format!("EC2 instance {}", self.id()));
        let at = |path: &str| xml_text(Some(instance), path);
        text.fact_value("name", tags.get("Name"));
        let reason = at("stateReason/message");
        text.fact(
            "state",
            &format!(
                "{}{}",
                at("instanceState/name"),
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" ({reason})")
                }
            ),
        );
        text.fact("state changed", &at("reason"));
        text.fact("instance type", &at("instanceType"));
        text.fact("availability zone", &at("placement/availabilityZone"));
        text.fact("launched", &live_time(&at("launchTime"), false));
        text.fact("lifecycle", &at("instanceLifecycle"));
        text.fact("private IP", &at("privateIpAddress"));
        text.fact("public IP", &at("ipAddress"));
        text.fact("image", &at("imageId"));
        text.fact("platform", &at("platformDetails"));
        text.fact("architecture", &at("architecture"));
        text.fact("VPC", &at("vpcId"));
        text.fact("subnet", &at("subnetId"));
        text.fact("detailed monitoring", &at("monitoring/state"));
        if let Some(status) = status.as_ref() {
            let check = |path: &str| {
                let failing: Vec<String> = xml_list(Some(status), &format!("{path}/details"))
                    .iter()
                    .filter(|detail| xml_text(Some(detail), "status") != "passed")
                    .map(|detail| {
                        let since = live_time(&xml_text(Some(detail), "impairedSince"), false);
                        format!(
                            "{} {}{}",
                            xml_text(Some(detail), "name"),
                            xml_text(Some(detail), "status"),
                            if since.is_empty() {
                                String::new()
                            } else {
                                format!(" since {since}")
                            }
                        )
                    })
                    .collect();
                let state = xml_text(Some(status), &format!("{path}/status"));
                format!(
                    "{}{}",
                    if state.is_empty() {
                        "unknown".to_string()
                    } else {
                        state
                    },
                    if failing.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", failing.join(", "))
                    }
                )
            };
            text.fact(
                "status checks",
                &format!(
                    "system {}, instance {}{}",
                    check("systemStatus"),
                    check("instanceStatus"),
                    if xml_text(Some(status), "attachedEbsStatus/status").is_empty() {
                        String::new()
                    } else {
                        format!(", attached EBS {}", check("attachedEbsStatus"))
                    }
                ),
            );
            text.list(
                "scheduled events",
                &xml_list(Some(status), "eventsSet")
                    .iter()
                    .map(|event| {
                        let not_before = xml_text(Some(event), "notBefore");
                        format!(
                            "{}: {}{}",
                            xml_text(Some(event), "code"),
                            xml_text(Some(event), "description"),
                            if not_before.is_empty() {
                                String::new()
                            } else {
                                format!(", not before {}", live_time(&not_before, false))
                            }
                        )
                    })
                    .collect::<Vec<_>>(),
                None,
                None,
                None,
            );
        }
        text.list(
            "tags",
            &live_entries(Some(&tags), MAX_TAGS),
            Some(tags.len()),
            None,
            None,
        );
        Ok(self.finish(text))
    }

    /// `leafValues`: the leaf values of an element as "name: value" items (pending modified
    /// values).
    fn leaf_values(element: Option<&AwsXmlElement>) -> Vec<String> {
        element
            .map(|element| element.children.as_slice())
            .unwrap_or_default()
            .iter()
            .filter(|child| child.children.is_empty() && !child.text.is_empty())
            .map(|child| format!("{}: {}", child.name, child.text))
            .collect()
    }

    fn texts(items: &[AwsXmlElement]) -> Vec<String> {
        items.iter().map(|item| item.text.clone()).collect()
    }

    async fn describe_rds_instance(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let name = self.part("name").to_string();
        let not_found = not_found_in(format!("RDS instance {name} in {region}"));
        let root = self
            .query(
                "rds",
                "DescribeDBInstances",
                RDS_VERSION,
                &region,
                &[("DBInstanceIdentifier", name.clone())],
                Some(&not_found),
            )
            .await?;
        let Some(instance) =
            xml_find(Some(&root), "DBInstances").and_then(|found| found.children.first())
        else {
            return Err(LiveReadFailure::NotFound(format!(
                "AWS has no RDS instance {name} in {region}: it may have been deleted since OneUptime listed it."
            )));
        };
        let at = |path: &str| xml_text(Some(instance), path);
        let mut text = self.header(
            &["RDS DescribeDBInstances"],
            &format!("RDS instance {}", self.id()),
        );
        text.fact("status", &at("DBInstanceStatus"));
        text.fact("class", &at("DBInstanceClass"));
        text.fact(
            "engine",
            &format!("{} {}", at("Engine"), at("EngineVersion")),
        );
        text.fact("Multi-AZ", &at("MultiAZ"));
        text.fact("availability zone", &at("AvailabilityZone"));
        text.fact(
            "standby availability zone",
            &at("SecondaryAvailabilityZone"),
        );
        let address = at("Endpoint/Address");
        text.fact(
            "endpoint",
            &if address.is_empty() {
                String::new()
            } else {
                format!("{address}:{}", at("Endpoint/Port"))
            },
        );
        let allocated = at("AllocatedStorage");
        text.fact(
            "storage",
            &if allocated.is_empty() {
                String::new()
            } else {
                let iops = at("Iops");
                let max = at("MaxAllocatedStorage");
                format!(
                    "{} {allocated} GiB{}{}",
                    at("StorageType"),
                    if iops.is_empty() {
                        String::new()
                    } else {
                        format!(", {iops} IOPS")
                    },
                    if max.is_empty() {
                        String::new()
                    } else {
                        format!(", grows to {max} GiB")
                    }
                )
            },
        );
        text.fact("cluster", &at("DBClusterIdentifier"));
        text.fact("replica of", &at("ReadReplicaSourceDBInstanceIdentifier"));
        text.list(
            "read replicas",
            &Self::texts(xml_list(Some(instance), "ReadReplicaDBInstanceIdentifiers")),
            None,
            None,
            None,
        );
        text.list(
            "status details",
            &xml_list(Some(instance), "StatusInfos")
                .iter()
                .map(|info| {
                    let message = xml_text(Some(info), "Message");
                    format!(
                        "{}: {}{}{}",
                        xml_text(Some(info), "StatusType"),
                        xml_text(Some(info), "Status"),
                        if xml_text(Some(info), "Normal") == "false" {
                            " (not normal)"
                        } else {
                            ""
                        },
                        if message.is_empty() {
                            String::new()
                        } else {
                            format!(" - {message}")
                        }
                    )
                })
                .collect::<Vec<_>>(),
            None,
            None,
            None,
        );
        text.list(
            "pending changes",
            &Self::leaf_values(xml_find(Some(instance), "PendingModifiedValues")),
            None,
            None,
            None,
        );
        text.fact("created", &live_time(&at("InstanceCreateTime"), false));
        text.fact(
            "latest restorable time",
            &live_time(&at("LatestRestorableTime"), false),
        );
        text.fact("maintenance window", &at("PreferredMaintenanceWindow"));
        text.fact("deletion protection", &at("DeletionProtection"));
        Ok(self.finish(text))
    }

    async fn describe_rds_cluster(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let name = self.part("name").to_string();
        let not_found = not_found_in(format!("Aurora cluster {name} in {region}"));
        let root = self
            .query(
                "rds",
                "DescribeDBClusters",
                RDS_VERSION,
                &region,
                &[("DBClusterIdentifier", name.clone())],
                Some(&not_found),
            )
            .await?;
        let Some(cluster) =
            xml_find(Some(&root), "DBClusters").and_then(|found| found.children.first())
        else {
            return Err(LiveReadFailure::NotFound(format!(
                "AWS has no Aurora cluster {name} in {region}: it may have been deleted since OneUptime listed it."
            )));
        };
        let at = |path: &str| xml_text(Some(cluster), path);
        let mut text = self.header(
            &["RDS DescribeDBClusters"],
            &format!("Aurora cluster {}", self.id()),
        );
        text.fact("status", &at("Status"));
        let mode = at("EngineMode");
        text.fact(
            "engine",
            &format!(
                "{} {}{}",
                at("Engine"),
                at("EngineVersion"),
                if mode.is_empty() {
                    String::new()
                } else {
                    format!(" ({mode})")
                }
            ),
        );
        text.fact("Multi-AZ", &at("MultiAZ"));
        text.fact("writer endpoint", &at("Endpoint"));
        text.fact("reader endpoint", &at("ReaderEndpoint"));
        text.fact("port", &at("Port"));
        text.list(
            "members",
            &xml_list(Some(cluster), "DBClusterMembers")
                .iter()
                .map(|member| {
                    let tier = xml_text(Some(member), "PromotionTier");
                    format!(
                        "{}: {}{}",
                        xml_text(Some(member), "DBInstanceIdentifier"),
                        if xml_text(Some(member), "IsClusterWriter") == "true" {
                            "writer"
                        } else {
                            "reader"
                        },
                        if tier.is_empty() {
                            String::new()
                        } else {
                            format!(", promotion tier {tier}")
                        }
                    )
                })
                .collect::<Vec<_>>(),
            None,
            None,
            None,
        );
        let scaling = at("ServerlessV2ScalingConfiguration/MinCapacity");
        if !scaling.is_empty() {
            text.fact(
                "Serverless v2 capacity",
                &format!(
                    "{scaling} to {} ACUs",
                    at("ServerlessV2ScalingConfiguration/MaxCapacity")
                ),
            );
        }
        text.fact("capacity", &at("Capacity"));
        text.list(
            "availability zones",
            &Self::texts(xml_list(Some(cluster), "AvailabilityZones")),
            None,
            None,
            None,
        );
        text.list(
            "pending changes",
            &Self::leaf_values(xml_find(Some(cluster), "PendingModifiedValues")),
            None,
            None,
            None,
        );
        text.fact("created", &live_time(&at("ClusterCreateTime"), false));
        text.fact(
            "latest restorable time",
            &live_time(&at("LatestRestorableTime"), false),
        );
        Ok(self.finish(text))
    }

    async fn describe_auto_scaling_group(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let name = self.part("name").to_string();
        let root = self
            .query(
                "autoscaling",
                "DescribeAutoScalingGroups",
                AUTOSCALING_VERSION,
                &region,
                &[("AutoScalingGroupNames.member.1", name.clone())],
                None,
            )
            .await?;
        let Some(group) = xml_find(Some(&root), "AutoScalingGroups").and_then(|found| {
            found
                .children
                .iter()
                .find(|candidate| xml_text(Some(candidate), "AutoScalingGroupName") == name)
        }) else {
            return Err(LiveReadFailure::NotFound(format!(
                "AWS has no Auto Scaling group {name} in {region}: it may have been deleted since OneUptime listed it."
            )));
        };
        let at = |path: &str| xml_text(Some(group), path);
        let mut text = self.header(
            &["Auto Scaling DescribeAutoScalingGroups"],
            &format!("Auto Scaling group {}", self.id()),
        );
        text.fact(
            "capacity",
            &format!(
                "desired {}, minimum {}, maximum {}",
                at("DesiredCapacity"),
                at("MinSize"),
                at("MaxSize")
            ),
        );
        text.fact("status", &at("Status"));
        let health_check = at("HealthCheckType");
        text.fact(
            "health check",
            &if health_check.is_empty() {
                String::new()
            } else {
                format!(
                    "{health_check}, grace period {}s",
                    at("HealthCheckGracePeriod")
                )
            },
        );
        let template = at("LaunchTemplate/LaunchTemplateName");
        text.fact(
            "launch template",
            &if template.is_empty() {
                at("MixedInstancesPolicy/LaunchTemplate/LaunchTemplateSpecification/LaunchTemplateName")
            } else {
                format!("{template} version {}", at("LaunchTemplate/Version"))
            },
        );
        text.fact("launch configuration", &at("LaunchConfigurationName"));
        text.list(
            "availability zones",
            &Self::texts(xml_list(Some(group), "AvailabilityZones")),
            None,
            None,
            None,
        );
        let target_groups = xml_list(Some(group), "TargetGroupARNs");
        text.list(
            "target groups",
            &Self::texts(&target_groups[..target_groups.len().min(DESCRIBE_MAX_ITEMS)]),
            Some(target_groups.len()),
            None,
            None,
        );
        let instances = xml_list(Some(group), "Instances");
        text.list(
            "instances",
            &instances
                .iter()
                .take(DESCRIBE_MAX_INSTANCES)
                .map(|instance| {
                    format!(
                        "{} ({}): {}, {}{}",
                        xml_text(Some(instance), "InstanceId"),
                        xml_text(Some(instance), "AvailabilityZone"),
                        xml_text(Some(instance), "LifecycleState"),
                        xml_text(Some(instance), "HealthStatus"),
                        if xml_text(Some(instance), "ProtectedFromScaleIn") == "true" {
                            ", protected from scale-in"
                        } else {
                            ""
                        }
                    )
                })
                .collect::<Vec<_>>(),
            Some(instances.len()),
            None,
            None,
        );
        text.list(
            "suspended processes",
            &xml_list(Some(group), "SuspendedProcesses")
                .iter()
                .map(|process| {
                    let reason = xml_text(Some(process), "SuspensionReason");
                    format!(
                        "{}{}",
                        xml_text(Some(process), "ProcessName"),
                        if reason.is_empty() {
                            String::new()
                        } else {
                            format!(" ({reason})")
                        }
                    )
                })
                .collect::<Vec<_>>(),
            None,
            None,
            None,
        );
        text.fact("created", &live_time(&at("CreatedTime"), false));
        Ok(self.finish(text))
    }

    /// `lambdaQualifier`: the version or alias a Lambda ARN names after the function, or "".
    fn lambda_qualifier(&self) -> String {
        let alias = self.part("alias");
        if !alias.is_empty() {
            return alias.to_string();
        }
        let marker = format!(":function:{}:", self.part("functionName"));
        match self.id().find(&marker) {
            Some(index) => self.id()[index + marker.len()..].to_string(),
            None => String::new(),
        }
    }

    async fn read_lambda_configuration(&self, region: &str) -> Result<Value, LiveReadFailure> {
        let function_name = self.part("functionName").to_string();
        let qualifier = self.lambda_qualifier();
        let not_found = not_found_in(format!(
            "Lambda function {function_name}{} in {region}",
            if qualifier.is_empty() {
                String::new()
            } else {
                format!(":{qualifier}")
            }
        ));
        let query: Vec<(&str, String)> = if qualifier.is_empty() {
            Vec::new()
        } else {
            vec![("Qualifier", qualifier.clone())]
        };
        self.rest_get(
            "lambda",
            region,
            &format!("/2015-03-31/functions/{function_name}/configuration"),
            &query,
            "lambda:GetFunctionConfiguration",
            "GetFunctionConfiguration request",
            Some(&not_found),
        )
        .await
    }

    async fn describe_lambda(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let function_name = self.part("functionName").to_string();
        let alias = self.part("alias").to_string();
        let configuration = self.read_lambda_configuration(&region).await?;
        let mut calls: Vec<&str> = vec!["Lambda GetFunctionConfiguration"];
        let alias_answer = if alias.is_empty() {
            None
        } else {
            let not_found = not_found_in(format!(
                "Lambda alias {alias} of {function_name} in {region}"
            ));
            Some(
                self.rest_get(
                    "lambda",
                    &region,
                    &format!("/2015-03-31/functions/{function_name}/aliases/{alias}"),
                    &[],
                    "lambda:GetAlias",
                    "GetAlias request",
                    Some(&not_found),
                )
                .await?,
            )
        };
        if alias_answer.is_some() {
            calls.push("GetAlias");
        }
        let concurrency_read = self
            .rest_get(
                "lambda",
                &region,
                &format!("/2019-09-30/functions/{function_name}/concurrency"),
                &[],
                "lambda:GetFunctionConcurrency",
                "GetFunctionConcurrency request",
                None,
            )
            .await;
        let concurrency = self.optional_part("Reserved concurrency", concurrency_read)?;
        if concurrency.is_some() {
            calls.push("GetFunctionConcurrency");
        }
        let mut text = self.header(
            &calls,
            &format!(
                "{} {}",
                if alias.is_empty() {
                    "Lambda function"
                } else {
                    "Lambda alias"
                },
                self.id()
            ),
        );
        if let Some(alias_answer) = alias_answer.as_ref() {
            let weights = read_object(
                read_object(alias_answer.get("RoutingConfig")).get("AdditionalVersionWeights"),
            );
            text.fact_value(
                "alias points to version",
                alias_answer.get("FunctionVersion"),
            );
            text.fact(
                "alias also routes",
                &js_keys(weights)
                    .into_iter()
                    .take(DESCRIBE_MAX_ITEMS)
                    .map(|version| {
                        let weight = read_number(weights.get(version)).unwrap_or(0.0);
                        format!(
                            "{}% to version {version}",
                            js_number(js_round(weight * 1000.0) / 10.0)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            text.fact_value("alias description", alias_answer.get("Description"));
        }
        let field = |key: &str| read_text(configuration.get(key));
        let state_reason = field("StateReason");
        text.fact(
            "state",
            &format!(
                "{}{}",
                field("State"),
                if state_reason.is_empty() {
                    String::new()
                } else {
                    let code = field("StateReasonCode");
                    format!(
                        " ({}: {state_reason})",
                        if code.is_empty() {
                            "reason"
                        } else {
                            code.as_str()
                        }
                    )
                }
            ),
        );
        let update_reason = field("LastUpdateStatusReason");
        text.fact(
            "last update",
            &format!(
                "{}{}",
                field("LastUpdateStatus"),
                if update_reason.is_empty() {
                    String::new()
                } else {
                    format!(" ({update_reason})")
                }
            ),
        );
        let runtime = field("Runtime");
        text.fact(
            "runtime",
            &if !runtime.is_empty() {
                runtime
            } else if field("PackageType") == "Image" {
                "container image".to_string()
            } else {
                String::new()
            },
        );
        text.fact_value("handler", configuration.get("Handler"));
        text.fact_value("version", configuration.get("Version"));
        text.fact("last modified", &live_time(&field("LastModified"), false));
        let memory = read_number(configuration.get("MemorySize"));
        let timeout = read_number(configuration.get("Timeout"));
        let storage = read_number(read_object(configuration.get("EphemeralStorage")).get("Size"));
        text.fact(
            "memory",
            &memory.map_or_else(String::new, |memory| {
                format!("{} MB", format_number(memory))
            }),
        );
        text.fact(
            "timeout",
            &timeout.map_or_else(String::new, |timeout| {
                format!("{}s", format_number(timeout))
            }),
        );
        text.fact(
            "ephemeral storage",
            &storage.map_or_else(String::new, |storage| {
                format!("{} MB", format_number(storage))
            }),
        );
        text.fact(
            "architectures",
            &read_array(configuration.get("Architectures"))
                .iter()
                .map(|architecture| read_text(Some(architecture)))
                .collect::<Vec<_>>()
                .join(", "),
        );
        text.fact(
            "code size",
            &read_number(configuration.get("CodeSize"))
                .map_or_else(String::new, |size| format!("{} bytes", format_number(size))),
        );
        let layers = read_array(configuration.get("Layers")).len();
        if layers > 0 {
            text.fact("layers", &layers.to_string());
        }
        let logging = read_object(configuration.get("LoggingConfig"));
        let log_group = read_text(logging.get("LogGroup"));
        let log_format = read_text(logging.get("LogFormat"));
        text.fact(
            "log group",
            &if log_group.is_empty() {
                String::new()
            } else if log_format.is_empty() {
                log_group
            } else {
                format!("{log_group} ({log_format})")
            },
        );
        let vpc = read_object(configuration.get("VpcConfig"));
        let vpc_id = read_text(vpc.get("VpcId"));
        text.fact(
            "VPC",
            &if vpc_id.is_empty() {
                String::new()
            } else {
                format!(
                    "{vpc_id}, {} subnets",
                    read_array(vpc.get("SubnetIds")).len()
                )
            },
        );
        text.fact_value(
            "dead-letter target",
            read_object(configuration.get("DeadLetterConfig")).get("TargetArn"),
        );
        text.fact_value(
            "tracing",
            read_object(configuration.get("TracingConfig")).get("Mode"),
        );
        if let Some(concurrency) = concurrency.as_ref() {
            text.fact(
                "reserved concurrency",
                &read_number(concurrency.get("ReservedConcurrentExecutions")).map_or_else(
                    || "none (it runs on the account's unreserved concurrency)".to_string(),
                    format_number,
                ),
            );
        }
        Ok(self.finish(text))
    }

    async fn describe_sqs_queue(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let queue_name = self.part("queueName").to_string();
        let account_id = if self.target.resource.account_id.is_empty() {
            self.target.account_id.clone()
        } else {
            self.target.resource.account_id.clone()
        };
        let not_found = not_found_in(format!("SQS queue {queue_name} in {region}"));
        let answer = self
            .json(
                "sqs",
                &region,
                SQS_GET_ATTRIBUTES_TARGET,
                "1.0",
                &json!({
                    "QueueUrl": format!("https://{}/{account_id}/{queue_name}", aws_host("sqs", &region)),
                    "AttributeNames": ["All"],
                }),
                "sqs:GetQueueAttributes",
                Some(&not_found),
            )
            .await?;
        let attributes = read_object(answer.get("Attributes"));
        let attribute = |key: &str| read_text(attributes.get(key));
        let seconds = |key: &str| {
            read_number(attributes.get(key))
                .map_or_else(String::new, |value| format!("{}s", format_number(value)))
        };
        let timestamp = |key: &str| {
            read_number(attributes.get(key))
                .map_or_else(String::new, |value| live_time_ms(value * 1000.0, false))
        };
        let or_zero = |key: &str| {
            let value = attribute(key);
            if value.is_empty() {
                "0".to_string()
            } else {
                value
            }
        };
        let mut text = self.header(
            &["SQS GetQueueAttributes"],
            &format!("SQS queue {}", self.id()),
        );
        text.fact(
            "messages",
            &format!(
                "visible {}, in flight {}, delayed {}",
                or_zero("ApproximateNumberOfMessages"),
                or_zero("ApproximateNumberOfMessagesNotVisible"),
                or_zero("ApproximateNumberOfMessagesDelayed")
            ),
        );
        text.fact("visibility timeout", &seconds("VisibilityTimeout"));
        text.fact("retention", &seconds("MessageRetentionPeriod"));
        text.fact("delivery delay", &seconds("DelaySeconds"));
        text.fact("receive wait", &seconds("ReceiveMessageWaitTimeSeconds"));
        let largest = attribute("MaximumMessageSize");
        text.fact(
            "largest message",
            &if largest.is_empty() {
                String::new()
            } else {
                format!("{largest} bytes")
            },
        );
        if attribute("FifoQueue") == "true" {
            text.fact(
                "FIFO",
                &format!(
                    "yes{}",
                    if attribute("ContentBasedDeduplication") == "true" {
                        ", content-based deduplication"
                    } else {
                        ""
                    }
                ),
            );
        }
        let redrive = parse_json_text(attributes.get("RedrivePolicy"), 10000);
        let dead_letter = read_text(redrive.get("deadLetterTargetArn"));
        text.fact(
            "dead-letter queue",
            &if dead_letter.is_empty() {
                String::new()
            } else {
                format!(
                    "{dead_letter} after {} receives",
                    format_number(read_number(redrive.get("maxReceiveCount")).unwrap_or(0.0))
                )
            },
        );
        let allow = parse_json_text(attributes.get("RedriveAllowPolicy"), 10000);
        let permission = read_text(allow.get("redrivePermission"));
        let sources = read_array(allow.get("sourceQueueArns")).len();
        text.fact(
            "may be a dead-letter queue for",
            &if permission.is_empty() {
                String::new()
            } else {
                format!(
                    "{permission}{}",
                    if sources > 0 {
                        format!(" ({sources} queues)")
                    } else {
                        String::new()
                    }
                )
            },
        );
        text.fact(
            "encryption",
            if !attribute("KmsMasterKeyId").is_empty() {
                "a KMS key"
            } else if attribute("SqsManagedSseEnabled") == "true" {
                "SQS-managed"
            } else {
                ""
            },
        );
        text.fact("created", &timestamp("CreatedTimestamp"));
        text.fact("last changed", &timestamp("LastModifiedTimestamp"));
        Ok(self.finish(text))
    }

    async fn read_target_groups(
        &self,
        region: &str,
        fields: &[(&str, String)],
        what: String,
    ) -> Result<Vec<AwsXmlElement>, LiveReadFailure> {
        let not_found = not_found_in(what);
        let root = self
            .query(
                "elasticloadbalancing",
                "DescribeTargetGroups",
                ELB_VERSION,
                region,
                fields,
                Some(&not_found),
            )
            .await?;
        Ok(xml_find(Some(&root), "TargetGroups")
            .map(|found| found.children.clone())
            .unwrap_or_default())
    }

    async fn describe_target_group(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let name = self.part("name").to_string();
        let groups = self
            .read_target_groups(
                &region,
                &[("TargetGroupArns.member.1", self.id().to_string())],
                format!("target group {name} in {region}"),
            )
            .await?;
        let Some(group) = groups.first() else {
            return Err(LiveReadFailure::NotFound(format!(
                "AWS has no target group {name} in {region}: it may have been deleted since OneUptime listed it."
            )));
        };
        let at = |path: &str| xml_text(Some(group), path);
        let mut text = self.header(
            &["ELB DescribeTargetGroups"],
            &format!("target group {}", self.id()),
        );
        text.fact("name", &at("TargetGroupName"));
        let protocol_version = at("ProtocolVersion");
        text.fact(
            "protocol",
            &format!(
                "{} {}{}",
                at("Protocol"),
                at("Port"),
                if protocol_version.is_empty() {
                    String::new()
                } else {
                    format!(" ({protocol_version})")
                }
            ),
        );
        text.fact("target type", &at("TargetType"));
        text.fact("VPC", &at("VpcId"));
        let path = at("HealthCheckPath");
        let http_code = at("Matcher/HttpCode");
        let grpc_code = at("Matcher/GrpcCode");
        text.fact(
            "health check",
            &format!(
                "{}{} port {}{} every {}s, timeout {}s, healthy after {}, unhealthy after {}{}",
                if at("HealthCheckEnabled") == "false" {
                    "off; "
                } else {
                    ""
                },
                at("HealthCheckProtocol"),
                at("HealthCheckPort"),
                if path.is_empty() {
                    String::new()
                } else {
                    format!(" {path}")
                },
                at("HealthCheckIntervalSeconds"),
                at("HealthCheckTimeoutSeconds"),
                at("HealthyThresholdCount"),
                at("UnhealthyThresholdCount"),
                if !http_code.is_empty() {
                    format!(", expects {http_code}")
                } else if !grpc_code.is_empty() {
                    format!(", expects gRPC {grpc_code}")
                } else {
                    String::new()
                }
            ),
        );
        text.list(
            "load balancers",
            &Self::texts(xml_list(Some(group), "LoadBalancerArns")),
            None,
            None,
            None,
        );
        Ok(self.finish(text))
    }

    async fn describe_load_balancer(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let name = self.part("name").to_string();
        let not_found = not_found_in(format!("load balancer {name} in {region}"));
        let root = self
            .query(
                "elasticloadbalancing",
                "DescribeLoadBalancers",
                ELB_VERSION,
                &region,
                &[("LoadBalancerArns.member.1", self.id().to_string())],
                Some(&not_found),
            )
            .await?;
        let Some(balancer) =
            xml_find(Some(&root), "LoadBalancers").and_then(|found| found.children.first())
        else {
            return Err(LiveReadFailure::NotFound(format!(
                "AWS has no load balancer {name} in {region}: it may have been deleted since OneUptime listed it."
            )));
        };
        let at = |path: &str| xml_text(Some(balancer), path);
        let mut text = self.header(
            &["ELB DescribeLoadBalancers"],
            &format!("load balancer {}", self.id()),
        );
        text.fact("name", &at("LoadBalancerName"));
        text.fact("type", &at("Type"));
        text.fact("scheme", &at("Scheme"));
        let reason = at("State/Reason");
        text.fact(
            "state",
            &format!(
                "{}{}",
                at("State/Code"),
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" ({reason})")
                }
            ),
        );
        text.fact("DNS name", &at("DNSName"));
        text.fact("VPC", &at("VpcId"));
        text.fact("IP address type", &at("IpAddressType"));
        text.list(
            "availability zones",
            &xml_list(Some(balancer), "AvailabilityZones")
                .iter()
                .map(|zone| {
                    let subnet = xml_text(Some(zone), "SubnetId");
                    format!(
                        "{}{}",
                        xml_text(Some(zone), "ZoneName"),
                        if subnet.is_empty() {
                            String::new()
                        } else {
                            format!(" ({subnet})")
                        }
                    )
                })
                .collect::<Vec<_>>(),
            None,
            None,
            None,
        );
        text.fact("created", &live_time(&at("CreatedTime"), false));
        Ok(self.finish(text))
    }

    /// Not live: what the account's inventory last listed of the resource.
    fn describe_stored_copy(&self) -> Result<String, LiveReadFailure> {
        let Some(inventory) = self.target.inventory.as_ref() else {
            return Err(LiveReadFailure::Refused(format!(
                "cloud describe reads {LIVE_DESCRIBE_KINDS} live on AWS, and OneUptime holds no stored copy of {} either: the account's inventory does not list it.",
                live_text(self.id(), 200, false)
            )));
        };
        let listed_at = inventory
            .inventoried_at
            .map(|at| live_time_of_millis(at.timestamp_millis(), false))
            .unwrap_or_default();
        let mut text = LiveReadText::new(format!(
            "NOT LIVE: OneUptime's stored copy of {}{}, as the account's inventory {}. cloud describe reads only {LIVE_DESCRIBE_KINDS} live on AWS.",
            live_text(self.id(), 1000, false),
            if inventory.resource_type.is_empty() {
                String::new()
            } else {
                format!(" ({})", live_text(&inventory.resource_type, 200, false))
            },
            if listed_at.is_empty() {
                "holds it (it has not been listed)".to_string()
            } else {
                format!("listed it at {listed_at}")
            }
        ));
        // The inventory keeps no property that can hold a secret; a path that names an
        // environment, a secret or a key is left out here as well, so the copy never depends on
        // that alone.
        let properties: Map<String, Value> = inventory
            .properties
            .iter()
            .filter(|(path, _)| !is_hidden_property(path))
            .map(|(path, value)| (path.clone(), value.clone()))
            .collect();
        text.fact("name", &inventory.name);
        text.fact("region", &inventory.region);
        text.list(
            "properties",
            &live_entries(Some(&properties), 50),
            Some(properties.len()),
            None,
            None,
        );
        text.list(
            "tags",
            &live_entries(Some(&inventory.tags), MAX_TAGS),
            Some(inventory.tags.len()),
            None,
            None,
        );
        Ok(text.text())
    }

    // ---- recent-events ----------------------------------------------------------------------

    async fn recent_events(&mut self) -> Result<String, LiveReadFailure> {
        let hours = self.integer_flag("hours", CLOUD_DEFAULT_EVENT_HOURS);
        let limit = self.integer_flag("limit", CLOUD_DEFAULT_ROW_LIMIT) as usize;
        let start = self.at - ChronoDuration::milliseconds(i64::from(hours) * HOUR_MS);
        let span = format!(
            "in the last {hours} hour{}",
            if hours == 1 { "" } else { "s" }
        );
        match self.kind() {
            Some("ecs-service") => self.ecs_service_events(start, limit, &span).await,
            Some("rds-instance" | "rds-cluster") => self.rds_events(start, limit, &span).await,
            Some("autoscaling-group") => self.scaling_activities(start, limit, &span).await,
            _ => self.trail_events(start, limit, &span).await,
        }
    }

    async fn ecs_service_events(
        &mut self,
        start: DateTime<Utc>,
        limit: usize,
        span: &str,
    ) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let service = self.read_ecs_service(&region).await?;
        let start_ms = start.timestamp_millis() as f64;
        let events: Vec<(f64, String)> = Self::ecs_events(&service)
            .into_iter()
            .filter(|(time, _)| *time >= start_ms)
            .collect();
        let mut text = self.header(
            &["ECS DescribeServices"],
            &format!(
                "what ECS did to ECS service {} {span}, newest first",
                self.id()
            ),
        );
        text.list(
            "events",
            &events
                .iter()
                .take(limit)
                .map(|(time, message)| format!("{} {message}", live_time_ms(*time, false)))
                .collect::<Vec<_>>(),
            Some(events.len()),
            Some(&format!("none {span}")),
            None,
        );
        text.list(
            "deployments now",
            &read_array(service.get("deployments"))
                .iter()
                .take(DESCRIBE_MAX_ITEMS)
                .map(Self::ecs_deployment)
                .collect::<Vec<_>>(),
            None,
            None,
            None,
        );
        Ok(self.finish(text))
    }

    async fn rds_events(
        &mut self,
        start: DateTime<Utc>,
        limit: usize,
        span: &str,
    ) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let name = self.part("name").to_string();
        let is_cluster = self.kind() == Some("rds-cluster");
        let mut events: Vec<(f64, String)> = Vec::new();
        let mut marker = String::new();
        for _ in 0..MAX_EVENT_PAGES {
            let mut fields: Vec<(&str, String)> = vec![
                ("SourceIdentifier", name.clone()),
                (
                    "SourceType",
                    if is_cluster {
                        "db-cluster"
                    } else {
                        "db-instance"
                    }
                    .to_string(),
                ),
                ("StartTime", iso(&start)),
                ("EndTime", iso(&self.at)),
                ("MaxRecords", "100".to_string()),
            ];
            if !marker.is_empty() {
                fields.push(("Marker", marker.clone()));
            }
            let root = self
                .query("rds", "DescribeEvents", RDS_VERSION, &region, &fields, None)
                .await?;
            for event in xml_find(Some(&root), "Events")
                .map(|found| found.children.as_slice())
                .unwrap_or_default()
            {
                let time = js_date_parse(&xml_text(Some(event), "Date"));
                let categories = Self::texts(xml_list(Some(event), "EventCategories")).join(", ");
                if time.is_finite() {
                    events.push((
                        time,
                        format!(
                            "{}{} {}",
                            live_time_ms(time, false),
                            if categories.is_empty() {
                                String::new()
                            } else {
                                format!(" [{categories}]")
                            },
                            xml_text(Some(event), "Message")
                        ),
                    ));
                }
            }
            let next = xml_text(xml_find(Some(&root), "DescribeEventsResult"), "Marker");
            if next.is_empty() || next == marker {
                break;
            }
            marker = next;
        }
        events.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
        let mut text = self.header(
            &["RDS DescribeEvents"],
            &format!(
                "RDS events of {} {} {span}, newest first",
                if is_cluster {
                    "Aurora cluster"
                } else {
                    "RDS instance"
                },
                self.id()
            ),
        );
        text.list(
            "events",
            &events
                .iter()
                .take(limit)
                .map(|(_, line)| line.clone())
                .collect::<Vec<_>>(),
            Some(events.len()),
            Some(&format!("none {span}")),
            None,
        );
        Ok(self.finish(text))
    }

    async fn scaling_activities(
        &mut self,
        start: DateTime<Utc>,
        limit: usize,
        span: &str,
    ) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let start_ms = start.timestamp_millis() as f64;
        let mut activities: Vec<String> = Vec::new();
        let mut token = String::new();
        let mut reached_start = false;
        let mut page = 0;
        while page < MAX_EVENT_PAGES && activities.len() < limit && !reached_start {
            page += 1;
            let mut fields: Vec<(&str, String)> = vec![
                ("AutoScalingGroupName", self.part("name").to_string()),
                ("MaxRecords", limit.min(100).to_string()),
            ];
            if !token.is_empty() {
                fields.push(("NextToken", token.clone()));
            }
            let root = self
                .query(
                    "autoscaling",
                    "DescribeScalingActivities",
                    AUTOSCALING_VERSION,
                    &region,
                    &fields,
                    None,
                )
                .await?;
            // Newest first, as Auto Scaling lists them.
            for activity in xml_find(Some(&root), "Activities")
                .map(|found| found.children.as_slice())
                .unwrap_or_default()
            {
                let started = js_date_parse(&xml_text(Some(activity), "StartTime"));
                if started.is_finite() && started < start_ms {
                    reached_start = true;
                    break;
                }
                if activities.len() >= limit {
                    break;
                }
                let message = xml_text(Some(activity), "StatusMessage");
                let cause = xml_text(Some(activity), "Cause");
                activities.push(format!(
                    "{} {}: {}{}{}",
                    live_time_ms(started, false),
                    xml_text(Some(activity), "StatusCode"),
                    xml_text(Some(activity), "Description"),
                    if message.is_empty() {
                        String::new()
                    } else {
                        format!(" ({message})")
                    },
                    if cause.is_empty() {
                        String::new()
                    } else {
                        format!(". Cause: {cause}")
                    }
                ));
            }
            let next = xml_text(
                xml_find(Some(&root), "DescribeScalingActivitiesResult"),
                "NextToken",
            );
            if next.is_empty() || next == token {
                break;
            }
            token = next;
        }
        let mut text = self.header(
            &["Auto Scaling DescribeScalingActivities"],
            &format!(
                "scaling activities of Auto Scaling group {} {span}, newest first",
                self.id()
            ),
        );
        text.list(
            "activities",
            &activities,
            None,
            Some(&format!("none {span}")),
            None,
        );
        Ok(self.finish(text))
    }

    /// `trailNames`: the names a resource's CloudTrail events may give it - its ARN, then its
    /// short name.
    fn trail_names(&self) -> Vec<String> {
        let short = ["instanceId", "functionName", "queueName", "name"]
            .iter()
            .map(|part| self.part(part).to_string())
            .find(|part| !part.is_empty())
            .or_else(|| {
                self.target
                    .inventory
                    .as_ref()
                    .map(|row| row.name.clone())
                    .filter(|name| !name.is_empty())
            })
            .unwrap_or_else(|| {
                last_segment(self.id().rsplit(':').next().unwrap_or_default()).to_string()
            });
        if !short.is_empty() && short != self.id() {
            vec![self.id().to_string(), short]
        } else {
            vec![self.id().to_string()]
        }
    }

    async fn trail_events(
        &mut self,
        start: DateTime<Utc>,
        limit: usize,
        span: &str,
    ) -> Result<String, LiveReadFailure> {
        // A global resource's events are recorded in us-east-1.
        let region = self
            .region_or_none()
            .unwrap_or_else(|| "us-east-1".to_string());
        let mut kept: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut looked_up_by = String::new();
        let start_seconds = start.timestamp_millis().div_euclid(1000);
        let end_ms = self.at.timestamp_millis();
        let end_seconds = end_ms.div_euclid(1000) + i64::from(end_ms.rem_euclid(1000) != 0);
        for name in self.trail_names() {
            looked_up_by = name.clone();
            let mut token = String::new();
            let mut page = 0;
            while page < MAX_TRAIL_PAGES && kept.len() < limit {
                page += 1;
                let mut body = json!({
                    "LookupAttributes": [{ "AttributeKey": "ResourceName", "AttributeValue": name }],
                    "StartTime": start_seconds,
                    "EndTime": end_seconds,
                    "MaxResults": 50,
                });
                if !token.is_empty() {
                    body["NextToken"] = Value::from(token.as_str());
                }
                let answer = self
                    .json(
                        "cloudtrail",
                        &region,
                        CLOUDTRAIL_LOOKUP_TARGET,
                        "1.1",
                        &body,
                        "cloudtrail:LookupEvents",
                        None,
                    )
                    .await?;
                for event in read_array(answer.get("Events")) {
                    if let Some(line) = Self::trail_event(event, &mut seen) {
                        if kept.len() < limit {
                            kept.push(line);
                        }
                    }
                }
                let next = read_text(answer.get("NextToken"));
                if next.is_empty() || next == token {
                    break;
                }
                token = next;
            }
            if !kept.is_empty() {
                break;
            }
        }
        let mut text = self.header(
            &["CloudTrail LookupEvents"],
            &format!(
                "what was done to {} {span} (CloudTrail management events naming {}), newest first",
                self.id(),
                live_text(&looked_up_by, 300, false)
            ),
        );
        text.list("events", &kept, None, Some(&format!("none {span}")), None);
        Ok(self.finish(text))
    }

    /// `trailEvent`: one CloudTrail event as a line, or `None` for a read (Describe, Get, List)
    /// or machinery. Of its document only `readOnly` and the error code are read.
    fn trail_event(event: &Value, seen: &mut HashSet<String>) -> Option<String> {
        let id = read_text(event.get("EventId"));
        let name = read_text(event.get("EventName"));
        let source = read_text(event.get("EventSource"));
        if name.is_empty()
            || (!id.is_empty() && seen.contains(&id))
            || is_aws_change_noise(&source, &name)
        {
            return None;
        }
        if !id.is_empty() {
            seen.insert(id);
        }
        let document = parse_json_text(event.get("CloudTrailEvent"), MAX_TRAIL_EVENT_LENGTH);
        if document.get("readOnly") == Some(&Value::Bool(true)) {
            return None;
        }
        let error_code = read_text(document.get("errorCode"));
        let user = read_text(event.get("Username"));
        Some(format!(
            "{} {}{}{}",
            live_time_ms(read_aws_timestamp(event.get("EventTime")), false),
            aws_operation_of(&source, &name),
            if user.is_empty() {
                String::new()
            } else {
                format!(" by {user}")
            },
            if error_code.is_empty() {
                String::new()
            } else {
                format!(", failed: {error_code}")
            }
        ))
    }

    // ---- target-health ----------------------------------------------------------------------

    async fn read_target_health(
        &self,
        region: &str,
        target_group_arn: &str,
    ) -> Result<TargetHealth, LiveReadFailure> {
        let not_found = not_found_in(format!(
            "target group {} in {region}",
            last_segment(target_group_arn)
        ));
        let root = self
            .query(
                "elasticloadbalancing",
                "DescribeTargetHealth",
                ELB_VERSION,
                region,
                &[("TargetGroupArn", target_group_arn.to_string())],
                Some(&not_found),
            )
            .await?;
        let descriptions = xml_find(Some(&root), "TargetHealthDescriptions")
            .map(|found| found.children.as_slice())
            .unwrap_or_default();
        let state_of = |description: &AwsXmlElement| {
            let state = xml_text(Some(description), "TargetHealth/State");
            if state.is_empty() {
                "unknown".to_string()
            } else {
                state
            }
        };
        let mut counts: Vec<(String, usize)> = Vec::new();
        for description in descriptions {
            let state = state_of(description);
            match counts.iter_mut().find(|(known, _)| *known == state) {
                Some((_, count)) => *count += 1,
                None => counts.push((state, 1)),
            }
        }
        counts.sort_by(|a, b| js_compare(&a.0, &b.0));
        Ok(TargetHealth {
            total: descriptions.len(),
            summary: counts
                .iter()
                .map(|(state, count)| format!("{state} {count}"))
                .collect::<Vec<_>>()
                .join(", "),
            lines: descriptions
                .iter()
                .take(MAX_TARGETS_PER_GROUP)
                .map(|description| {
                    let at = |path: &str| xml_text(Some(description), path);
                    let port = at("Target/Port");
                    let zone = at("Target/AvailabilityZone");
                    let reason = at("TargetHealth/Reason");
                    let why = at("TargetHealth/Description");
                    format!(
                        "{}{}{}: {}{}{}",
                        at("Target/Id"),
                        if port.is_empty() {
                            String::new()
                        } else {
                            format!(":{port}")
                        },
                        if zone.is_empty() {
                            String::new()
                        } else {
                            format!(" ({zone})")
                        },
                        state_of(description),
                        if reason.is_empty() {
                            String::new()
                        } else {
                            format!(" - {reason}")
                        },
                        if why.is_empty() {
                            String::new()
                        } else {
                            format!(": {why}")
                        }
                    )
                })
                .collect(),
        })
    }

    async fn target_health(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        if self.kind() == Some("elb-target-group") {
            let health = self.read_target_health(&region, self.id()).await?;
            let mut text = self.header(
                &["ELB DescribeTargetHealth"],
                &format!("target health of target group {}", self.id()),
            );
            text.fact(
                "summary",
                &if health.total > 0 {
                    format!("{} targets: {}", health.total, health.summary)
                } else {
                    String::new()
                },
            );
            text.list(
                "targets",
                &health.lines,
                Some(health.total),
                Some("none registered"),
                None,
            );
            return Ok(self.finish(text));
        }
        let groups = self
            .read_target_groups(
                &region,
                &[("LoadBalancerArn", self.id().to_string())],
                format!("load balancer {} in {region}", self.part("name")),
            )
            .await?;
        let mut text = self.header(
            &["ELB DescribeTargetGroups", "DescribeTargetHealth"],
            &format!("target health of load balancer {}", self.id()),
        );
        if groups.is_empty() {
            text.line("target groups: none (the load balancer forwards to no target group)");
        }
        for group in groups.iter().take(MAX_TARGET_GROUPS) {
            let arn = xml_text(Some(group), "TargetGroupArn");
            let health = self.read_target_health(&region, &arn).await?;
            text.list(
                &format!(
                    "target group {} ({}{})",
                    live_text(&xml_text(Some(group), "TargetGroupName"), 100, false),
                    live_text(
                        &format!(
                            "{} {}",
                            xml_text(Some(group), "Protocol"),
                            xml_text(Some(group), "Port")
                        ),
                        50,
                        false
                    ),
                    if health.total > 0 {
                        format!("; {}", live_text(&health.summary, 200, false))
                    } else {
                        String::new()
                    }
                ),
                &health.lines,
                Some(health.total),
                Some("no targets registered"),
                None,
            );
        }
        if groups.len() > MAX_TARGET_GROUPS {
            self.notes.push(format!(
                "The load balancer has {} target groups; the first {MAX_TARGET_GROUPS} were read.",
                groups.len()
            ));
        }
        Ok(self.finish(text))
    }

    // ---- quota-usage ------------------------------------------------------------------------

    async fn list_quotas(
        &self,
        region: &str,
        service_code: &str,
    ) -> Result<Vec<AwsQuota>, LiveReadFailure> {
        let mut quotas: Vec<AwsQuota> = Vec::new();
        let mut token = String::new();
        let not_found = {
            let (service_code, region) = (service_code.to_string(), region.to_string());
            move |error: &CloudError| {
                (error_code(&error.body) == "NoSuchResourceException").then(|| {
                    format!(
                        "Service Quotas has no quotas for the service {service_code} in {region}."
                    )
                })
            }
        };
        for _ in 0..MAX_QUOTA_PAGES {
            let mut body = json!({ "ServiceCode": service_code, "MaxResults": 100 });
            if !token.is_empty() {
                body["NextToken"] = Value::from(token.as_str());
            }
            let answer = self
                .json(
                    "servicequotas",
                    region,
                    SERVICE_QUOTAS_TARGET,
                    "1.1",
                    &body,
                    "servicequotas:ListServiceQuotas",
                    Some(&not_found),
                )
                .await?;
            for quota in read_array(answer.get("Quotas")) {
                let Some(value) = read_number(quota.get("Value")) else {
                    continue;
                };
                let metric = read_object(quota.get("UsageMetric"));
                let dimensions = read_object(metric.get("MetricDimensions"));
                let namespace = read_text(metric.get("MetricNamespace"));
                let metric_name = read_text(metric.get("MetricName"));
                let mut names: Vec<&String> = dimensions.keys().collect();
                names.sort_by(|a, b| js_compare(a, b));
                let service = read_text(quota.get("ServiceCode"));
                quotas.push(AwsQuota {
                    service_code: if service.is_empty() {
                        service_code.to_string()
                    } else {
                        service
                    },
                    code: read_text(quota.get("QuotaCode")),
                    name: read_text(quota.get("QuotaName")),
                    value,
                    unit: read_text(quota.get("Unit")),
                    usage: None,
                    metric: (!namespace.is_empty() && !metric_name.is_empty()).then(|| {
                        MetricQuery {
                            // Numbered across every service code once all are listed.
                            id: String::new(),
                            namespace,
                            metric_name,
                            dimensions: names
                                .into_iter()
                                .map(|name| Dimension {
                                    name: name.clone(),
                                    value: read_text(dimensions.get(name)),
                                })
                                .collect(),
                            statistic: "Maximum".to_string(),
                            period_seconds: 300,
                            unit: None,
                        }
                    }),
                });
            }
            let next = read_text(answer.get("NextToken"));
            if next.is_empty() || next == token {
                break;
            }
            token = next;
        }
        Ok(quotas)
    }

    async fn quota_usage(&mut self) -> Result<String, LiveReadFailure> {
        let region = self.require_region()?;
        let limit = self.integer_flag("limit", CLOUD_DEFAULT_ROW_LIMIT) as usize;
        let codes = quota_service_codes(self.part("service"));
        let mut quotas: Vec<AwsQuota> = Vec::new();
        for code in &codes {
            for mut quota in self.list_quotas(&region, code).await? {
                if let Some(metric) = quota.metric.as_mut() {
                    metric.id = format!("q{}", quotas.len());
                }
                quotas.push(quota);
            }
        }
        let queries: Vec<MetricQuery> = quotas
            .iter()
            .filter_map(|quota| quota.metric.clone())
            .collect();
        let mut calls: Vec<&str> = vec!["Service Quotas ListServiceQuotas"];
        if !queries.is_empty() {
            let read = CloudWatch {
                clouds: self.clouds,
                keys: self.keys,
                region: &region,
                budget: self.budget,
            }
            .get_metric_data(
                &queries,
                self.at - ChronoDuration::milliseconds(HOUR_MS),
                self.at,
            )
            .await;
            let read = called("cloudwatch:GetMetricData", None, read);
            if let Some(results) = self.optional_part("Quota usage", read)? {
                calls.push("CloudWatch GetMetricData");
                for quota in &mut quotas {
                    let Some(id) = quota.metric.as_ref().map(|metric| metric.id.clone()) else {
                        continue;
                    };
                    let used = results
                        .iter()
                        .filter(|result| result.id == id)
                        .flat_map(|result| result.values.iter().copied())
                        .fold(f64::NEG_INFINITY, f64::max);
                    if used.is_finite() {
                        quota.usage = Some(used);
                    }
                }
            }
        }
        let ratio = |quota: &AwsQuota| match quota.usage {
            Some(usage) if quota.value > 0.0 => usage / quota.value,
            _ => -1.0,
        };
        quotas.sort_by(|a, b| {
            ratio(b)
                .partial_cmp(&ratio(a))
                .unwrap_or(Ordering::Equal)
                .then_with(|| js_compare(&a.name, &b.name))
        });
        let mut text = self.header(
            &calls,
            &format!(
                "the {} service quotas in {region}, for {} {}, highest usage first",
                codes.join(" and "),
                self.kind_name(),
                self.id()
            ),
        );
        text.list(
            "quotas",
            &quotas
                .iter()
                .take(limit)
                .map(|quota| {
                    let label = format!("{} ({} {})", quota.name, quota.service_code, quota.code);
                    match quota.usage {
                        Some(usage) => format!(
                            "{label}: {}",
                            live_usage(usage, quota.value, Some(quota.unit.as_str()))
                        ),
                        None => format!(
                            "{label}: limit {}{}{}",
                            format_number(quota.value),
                            if !quota.unit.is_empty() && quota.unit != "None" {
                                format!(" {}", quota.unit)
                            } else {
                                String::new()
                            },
                            if quota.metric.is_some() {
                                ", no usage in the last hour"
                            } else {
                                ", usage not reported"
                            }
                        ),
                    }
                })
                .collect::<Vec<_>>(),
            Some(quotas.len()),
            Some(&format!(
                "none: Service Quotas lists no applied quotas for {} in {region}",
                codes.join(" or ")
            )),
            None,
        );
        Ok(self.finish(text))
    }

    // ---- read-logs --------------------------------------------------------------------------

    async fn lambda_log_groups(&mut self) -> Result<Vec<AwsLogGroup>, LiveReadFailure> {
        let region = self.require_region()?;
        let fallback = format!("/aws/lambda/{}", self.part("functionName"));
        let read = self.read_lambda_configuration(&region).await;
        let configuration = self.optional_part("The function's own log group setting", read)?;
        let configured = read_text(
            read_object(
                configuration
                    .as_ref()
                    .and_then(|configuration| configuration.get("LoggingConfig")),
            )
            .get("LogGroup"),
        );
        Ok(vec![AwsLogGroup {
            name: if is_log_group_name(&configured) {
                configured
            } else {
                fallback
            },
            region,
        }])
    }

    async fn ecs_log_groups(&self) -> Result<Vec<AwsLogGroup>, LiveReadFailure> {
        let region = self.require_region()?;
        let service = self.read_ecs_service(&region).await?;
        let task_definition = read_text(service.get("taskDefinition"));
        if task_definition.is_empty() {
            return Err(LiveReadFailure::Refused(format!(
                "ECS service {} names no task definition, so it has no log groups to read.",
                self.part("name")
            )));
        }
        let not_found = not_found_in(format!(
            "task definition {} in {region}",
            last_segment(&task_definition)
        ));
        let answer = self
            .json(
                "ecs",
                &region,
                &format!("{ECS_TARGET_PREFIX}.DescribeTaskDefinition"),
                "1.1",
                &json!({ "taskDefinition": task_definition }),
                "ecs:DescribeTaskDefinition",
                Some(&not_found),
            )
            .await?;
        let mut groups: Vec<AwsLogGroup> = Vec::new();
        // Only each container's log configuration is read: never its environment or secrets.
        for container in
            read_array(read_object(answer.get("taskDefinition")).get("containerDefinitions"))
        {
            let logging = read_object(container.get("logConfiguration"));
            let options = read_object(logging.get("options"));
            let name = read_text(options.get("awslogs-group"));
            let group_region = read_text(options.get("awslogs-region"));
            let group_region = if group_region.is_empty() {
                region.clone()
            } else {
                group_region
            };
            if read_text(logging.get("logDriver")) != "awslogs"
                || !is_log_group_name(&name)
                || !is_aws_region_name(&group_region)
            {
                continue;
            }
            let group = AwsLogGroup {
                name,
                region: group_region,
            };
            if !groups.contains(&group) {
                groups.push(group);
            }
        }
        if groups.is_empty() {
            return Err(LiveReadFailure::Refused(format!(
                "ECS service {}'s task definition {} sends no container's logs to CloudWatch Logs (the awslogs log driver), so there are no log lines to read here.",
                self.part("name"),
                last_segment(&task_definition)
            )));
        }
        Ok(groups)
    }

    async fn rds_log_groups(&mut self) -> Result<Vec<AwsLogGroup>, LiveReadFailure> {
        let region = self.require_region()?;
        let is_cluster = self.kind() == Some("rds-cluster");
        let prefix = format!(
            "/aws/rds/{}/{}/",
            if is_cluster { "cluster" } else { "instance" },
            self.part("name")
        );
        let answer = self
            .json(
                "logs",
                &region,
                &format!("{LOGS_TARGET_PREFIX}.DescribeLogGroups"),
                "1.1",
                &json!({ "logGroupNamePrefix": prefix, "limit": 50 }),
                "logs:DescribeLogGroups",
                None,
            )
            .await?;
        let mut names: Vec<String> = read_array(answer.get("logGroups"))
            .iter()
            .map(|group| read_text(group.get("logGroupName")))
            .filter(|name| name.starts_with(&prefix) && is_log_group_name(name))
            .collect();
        // The error logs first: they say what broke.
        let weight = |name: &str| -> u8 {
            u8::from(!(name.ends_with("/error") || name.ends_with("/postgresql")))
        };
        names.sort_by(|a, b| weight(a).cmp(&weight(b)).then_with(|| js_compare(a, b)));
        if names.is_empty() {
            return Err(LiveReadFailure::Refused(format!(
                "The {} {} exports no logs to CloudWatch Logs (no log group starts with {prefix}), so there are no log lines to read here. Turn on its log exports to read them.",
                if is_cluster { "Aurora cluster" } else { "RDS instance" },
                self.part("name")
            )));
        }
        if names.len() > MAX_LOG_GROUPS {
            self.notes.push(format!(
                "The database exports {} logs; the first {MAX_LOG_GROUPS} were read: {}.",
                names.len(),
                names[..MAX_LOG_GROUPS].join(", ")
            ));
        }
        Ok(names
            .into_iter()
            .take(MAX_LOG_GROUPS)
            .map(|name| AwsLogGroup {
                name,
                region: region.clone(),
            })
            .collect())
    }

    /// `logGroupOfArn`: the log group a CloudWatch Logs ARN names
    /// (`arn:aws:logs:...:log-group:NAME[:*]`), or "".
    fn log_group_of_arn(&self) -> String {
        if self.part("service") != "logs" {
            return String::new();
        }
        const MARKER: &str = ":log-group:";
        let Some(index) = self.id().find(MARKER) else {
            return String::new();
        };
        let name = &self.id()[index + MARKER.len()..];
        let name = name.strip_suffix(":*").unwrap_or(name);
        if is_log_group_name(name) {
            name.to_string()
        } else {
            String::new()
        }
    }

    async fn log_groups(&mut self) -> Result<Vec<AwsLogGroup>, LiveReadFailure> {
        let group_of_arn = self.log_group_of_arn();
        if !group_of_arn.is_empty() {
            return Ok(vec![AwsLogGroup {
                name: group_of_arn,
                region: self.require_region()?,
            }]);
        }
        match self.kind() {
            Some("lambda-function" | "lambda-alias") => self.lambda_log_groups().await,
            _ if self.part("service") == "lambda" && !self.part("functionName").is_empty() => {
                self.lambda_log_groups().await
            }
            Some("ecs-service") => self.ecs_log_groups().await,
            Some("rds-instance" | "rds-cluster") => self.rds_log_groups().await,
            _ => Err(LiveReadFailure::Refused(format!(
                "cloud read-logs reads the CloudWatch Logs of a Lambda function, an ECS service, an RDS instance or Aurora cluster, or a log group named by its ARN (arn:aws:logs:REGION:ACCOUNT:log-group:NAME) on AWS; {} is none of those.",
                live_text(self.id(), 200, false)
            ))),
        }
    }

    /// `filterLogPage`: one FilterLogEvents page of a group in `[start_ms, end_ms]`, oldest
    /// first, and whether more follow.
    async fn filter_log_page(
        &self,
        group: &AwsLogGroup,
        start_ms: f64,
        end_ms: f64,
        pattern: &str,
    ) -> Result<(Vec<AwsLogEvent>, bool), LiveReadFailure> {
        let mut body = json!({
            "logGroupName": group.name,
            "startTime": start_ms.floor() as i64,
            "endTime": end_ms.ceil() as i64,
            "limit": LOG_PAGE_EVENTS,
        });
        if !pattern.is_empty() {
            body["filterPattern"] = Value::from(pattern);
        }
        let not_found = not_found_in(format!("log group {} in {}", group.name, group.region));
        let answer = self
            .json(
                "logs",
                &group.region,
                &format!("{LOGS_TARGET_PREFIX}.FilterLogEvents"),
                "1.1",
                &body,
                "logs:FilterLogEvents",
                Some(&not_found),
            )
            .await?;
        let mut events: Vec<AwsLogEvent> = read_array(answer.get("events"))
            .iter()
            .map(|event| AwsLogEvent {
                time_ms: read_number(event.get("timestamp")).unwrap_or(f64::NAN),
                group: group.name.clone(),
                stream: read_text(event.get("logStreamName")),
                // Cut here: a CloudWatch event can be 256 KB, and only its start is shown.
                message: match event.get("message") {
                    Some(Value::String(message)) => {
                        slice_whole(message, LIVE_READ_MAX_LOG_LINE_LENGTH * 2).to_string()
                    }
                    _ => String::new(),
                },
                id: read_text(event.get("eventId")),
            })
            .filter(|event| event.time_ms.is_finite())
            .collect();
        events.sort_by(|a, b| a.time_ms.partial_cmp(&b.time_ms).unwrap_or(Ordering::Equal));
        Ok((events, !read_text(answer.get("nextToken")).is_empty()))
    }

    /// `readNewestLogEvents`: the newest `limit` lines of one group in `[start_ms, end_ms]`.
    ///
    /// FilterLogEvents lists a stretch oldest first, a page at a time, so the stretch is read
    /// once whole; when it holds more than a page, it is read again from its end, in windows
    /// sized by how dense the first page was (narrowed when one still holds more than a page,
    /// widened as they come back short), until `limit` lines are found or the first page's end
    /// is reached. Not complete when the request budget stopped the read, or a one-second window
    /// held more than a page.
    async fn read_newest_log_events(
        &self,
        group: &AwsLogGroup,
        start_ms: f64,
        end_ms: f64,
        pattern: &str,
        limit: usize,
    ) -> Result<(Vec<AwsLogEvent>, bool), LiveReadFailure> {
        let mut found: Vec<AwsLogEvent> = Vec::new();
        let mut complete = true;
        match self
            .read_newest_pages(
                group,
                start_ms,
                end_ms,
                pattern,
                limit,
                &mut found,
                &mut complete,
            )
            .await
        {
            Ok(()) => {}
            Err(LiveReadFailure::BudgetSpent) => complete = false,
            Err(other) => return Err(other),
        }
        Ok((Self::newest(found, limit), complete))
    }

    #[allow(clippy::too_many_arguments)]
    async fn read_newest_pages(
        &self,
        group: &AwsLogGroup,
        start_ms: f64,
        end_ms: f64,
        pattern: &str,
        limit: usize,
        found: &mut Vec<AwsLogEvent>,
        complete: &mut bool,
    ) -> Result<(), LiveReadFailure> {
        let (first, more) = self
            .filter_log_page(group, start_ms, end_ms, pattern)
            .await?;
        let first_count = first.len();
        let covered_until = first.last().map_or(start_ms, |event| event.time_ms);
        found.extend(first);
        if !more {
            return Ok(());
        }
        let density = first_count as f64 / (covered_until - start_ms).max(1.0);
        let rest = end_ms - covered_until;
        let mut width = MIN_LOG_WINDOW_MS.max(rest.min(if density > 0.0 {
            ((2 * limit) as f64 / density).ceil()
        } else {
            rest
        }));
        let mut window_end = end_ms;
        let mut newer = 0usize;
        while window_end > covered_until && newer < limit {
            let window_start = covered_until.max(window_end - width);
            let (page, page_more) = self
                .filter_log_page(group, window_start, window_end, pattern)
                .await?;
            if page_more && window_end - window_start > MIN_LOG_WINDOW_MS {
                width = MIN_LOG_WINDOW_MS.max(((window_end - window_start) / 4.0).floor());
                continue;
            }
            if page_more {
                *complete = false;
            }
            newer += page.len();
            found.extend(page);
            window_end = window_start;
            width *= 2.0;
        }
        Ok(())
    }

    /// `newest`: the newest `limit` of some events, newest first, each once.
    fn newest(mut events: Vec<AwsLogEvent>, limit: usize) -> Vec<AwsLogEvent> {
        events.sort_by(|a, b| b.time_ms.partial_cmp(&a.time_ms).unwrap_or(Ordering::Equal));
        let mut seen: HashSet<String> = HashSet::new();
        events
            .into_iter()
            .filter(|event| {
                let key = if event.id.is_empty() {
                    format!(
                        "{}|{}|{}|{}",
                        event.group,
                        event.stream,
                        js_number(event.time_ms),
                        event.message
                    )
                } else {
                    event.id.clone()
                };
                seen.insert(key)
            })
            .take(limit)
            .collect()
    }

    async fn read_logs(&mut self) -> Result<String, LiveReadFailure> {
        let minutes = self.integer_flag("minutes", CLOUD_DEFAULT_LOG_MINUTES);
        let limit = self.integer_flag("limit", CLOUD_DEFAULT_ROW_LIMIT) as usize;
        let filter = self.text_flag("filter");
        let groups = self.log_groups().await?;
        let end_ms = self.at.timestamp_millis() as f64;
        let start_ms = end_ms - f64::from(minutes) * 60.0 * 1000.0;
        let pattern = if filter.is_empty() {
            String::new()
        } else {
            to_aws_filter_pattern(&filter)
        };
        let mut events: Vec<AwsLogEvent> = Vec::new();
        let mut complete = true;
        for group in &groups {
            let (read, read_complete) = self
                .read_newest_log_events(group, start_ms, end_ms, &pattern, limit)
                .await?;
            events.extend(read);
            complete = complete && read_complete;
        }
        let newest = Self::newest(events, limit);
        let span = format!(
            "the last {minutes} minute{}",
            if minutes == 1 { "" } else { "s" }
        );
        let mut text = self.header(
            &["CloudWatch Logs FilterLogEvents"],
            &format!(
                "log lines of {} {} from {}, {span}{}, newest first",
                self.kind_name(),
                self.id(),
                groups
                    .iter()
                    .map(|group| group.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                if filter.is_empty() {
                    String::new()
                } else {
                    format!(", containing \"{filter}\"")
                }
            ),
        );
        text.list(
            "lines",
            &newest
                .iter()
                .map(|event| {
                    let place = [
                        if groups.len() > 1 {
                            event.group.clone()
                        } else {
                            String::new()
                        },
                        live_text(&event.stream, 80, false),
                    ]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                    format!(
                        "{}{} {}",
                        live_time_ms(event.time_ms, true),
                        if place.is_empty() {
                            String::new()
                        } else {
                            format!(" [{place}]")
                        },
                        live_text(&event.message, LIVE_READ_MAX_LOG_LINE_LENGTH, true)
                    )
                })
                .collect::<Vec<_>>(),
            None,
            Some(&format!(
                "none in {span}{}",
                if filter.is_empty() {
                    String::new()
                } else {
                    format!(" containing \"{filter}\"")
                }
            )),
            Some(LIVE_READ_MAX_LOG_LINE_LENGTH + 200),
        );
        if !complete {
            self.notes.push("The read stopped at its request limit, or a second of the log held more lines than one page: lines may be missing between the ones shown. Narrow --minutes or add --filter to read fewer.".to_string());
        }
        Ok(self.finish(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filter_is_one_quoted_term_of_the_characters_a_search_may_hold() {
        assert_eq!(
            to_aws_filter_pattern("pool exhausted"),
            "\"pool exhausted\""
        );
        assert_eq!(to_aws_filter_pattern(" a\"b\\c{d} "), "\"abcd\"");
        assert_eq!(
            aws_operation_of("ec2.amazonaws.com", "RunInstances"),
            "ec2:RunInstances"
        );
        assert!(is_aws_change_noise("STS.amazonaws.com", "AssumeRole"));
        assert!(is_aws_change_noise("ec2.amazonaws.com", "CreateTags"));
        assert!(!is_aws_change_noise("ecs.amazonaws.com", "UpdateService"));
        assert!(is_aws_region_name("us-east-1"));
        assert!(is_aws_region_name("us-gov-west-1"));
        assert!(!is_aws_region_name("us-east"));
        assert!(!is_aws_region_name("US-east-1"));
        assert!(is_log_group_name("/aws/lambda/checkout"));
        assert!(!is_log_group_name("/aws/lambda/check out"));
        assert!(is_hidden_property("taskDefinition.Environment.DB"));
        assert!(!is_hidden_property("instanceType"));
        assert_eq!(quota_service_codes("autoscaling"), vec!["ec2"]);
        assert_eq!(quota_service_codes("ecs"), vec!["ecs", "fargate"]);
        assert_eq!(quota_service_codes("dynamodb"), vec!["dynamodb"]);
        assert_eq!(
            last_segment("arn:aws:ecs:us-east-1:1:task-definition/web:42"),
            "web:42"
        );
    }

    #[test]
    fn a_not_found_answer_is_said_with_its_code() {
        let recognise = not_found_in("ECS cluster prod in us-east-1".to_string());
        let gone = CloudError {
            message: "x".to_string(),
            kind: FailureKind::Other,
            status: Some(400),
            body: r#"{"__type":"ClusterNotFoundException","message":"Cluster not found."}"#
                .to_string(),
        };
        assert_eq!(
            recognise(&gone).as_deref(),
            Some("AWS has no ECS cluster prod in us-east-1 (ClusterNotFoundException): it may have been deleted or renamed since OneUptime listed it.")
        );
        let throttled = CloudError {
            body: r#"{"__type":"ThrottlingException"}"#.to_string(),
            ..gone
        };
        assert_eq!(recognise(&throttled), None);
    }

    #[test]
    fn the_newest_events_are_kept_once_each_newest_first() {
        let event = |time_ms: f64, id: &str, message: &str| AwsLogEvent {
            time_ms,
            group: "g".to_string(),
            stream: "s".to_string(),
            message: message.to_string(),
            id: id.to_string(),
        };
        let kept = AwsLiveRead::newest(
            vec![
                event(1.0, "a", "one"),
                event(3.0, "c", "three"),
                event(3.0, "c", "three again"),
                event(2.0, "", "two"),
                event(2.0, "", "two"),
            ],
            3,
        );
        let said: Vec<&str> = kept.iter().map(|event| event.message.as_str()).collect();
        assert_eq!(said, vec!["three", "two", "one"]);
        let weights = json!({"10": 0.1, "2": 0.25, "x": 0.5});
        let empty = Map::new();
        let keys: Vec<&str> = js_keys(weights.as_object().unwrap_or(&empty))
            .into_iter()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, vec!["2", "10", "x"]);
    }
}
