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
//!   are read - never its request, which can carry anything - and the calls that are machinery
//!   are left out as the account's change feed leaves them out
//!   ([`crate::cloud_reads::aws_changes::is_aws_change_noise`]).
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

pub(super) use super::aws_xml::{parse_aws_xml, xml_find, xml_list, xml_text, AwsXmlElement};
pub(super) use super::format::{
    format_number, js_number, live_entries, live_header, live_text, live_time, live_time_of_millis,
    live_usage, slice_whole, utf16_len, LiveReadText, LIVE_READ_MAX_LOG_LINE_LENGTH,
};
pub(super) use super::{called, LiveReadFailure, LiveReadTarget, NotFoundRecogniser};
pub(super) use crate::cloud_costs::aws::{read_rest, send_json, JsonCall};
pub(super) use crate::cloud_costs::records::ReadBudget;
pub(super) use crate::cloud_reads::aws_changes::{aws_operation_of, is_aws_change_noise};
pub(super) use crate::cloud_reads::aws_cloudwatch::{CloudWatch, Dimension, MetricQuery};
pub(super) use crate::cloud_savings::aws::{error_code, read_query, AwsKeys};
pub(super) use crate::cloud_savings::cloud::{CloudError, FailureKind};
pub(super) use crate::cloud_savings::clouds::Clouds;
pub(super) use crate::cloud_shared::{number_of as read_number, read_text};
pub(super) use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
pub(super) use ou_resource_policy::cloud_catalog::{
    get_cloud_integer_flag, get_cloud_resource_kind, CloudParamValue, CloudProvider,
    CLOUD_DEFAULT_EVENT_HOURS, CLOUD_DEFAULT_LOG_MINUTES, CLOUD_DEFAULT_ROW_LIMIT,
};
pub(super) use serde_json::{json, Map, Value};
pub(super) use std::cmp::Ordering;
pub(super) use std::collections::HashSet;
pub(super) use std::sync::LazyLock;

mod describe_compute;
mod describe_services;
mod events_logs_quotas;
#[cfg(test)]
mod tests;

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
}

/// Operation metadata for an AWS JSON protocol call.
pub(super) struct AwsJsonOp<'a> {
    pub(super) service: &'a str,
    pub(super) region: &'a str,
    pub(super) target: &'a str,
    pub(super) json_version: &'a str,
    pub(super) permission: &'a str,
}

/// Operation metadata for an AWS REST GET call.
pub(super) struct AwsRestOp<'a> {
    pub(super) service: &'a str,
    pub(super) region: &'a str,
    pub(super) path: &'a str,
    pub(super) permission: &'a str,
    pub(super) step: &'a str,
}

impl<'a> AwsLiveRead<'a> {
    /// A JSON protocol call (ECS, SQS, CloudTrail, Service Quotas, CloudWatch Logs).
    pub(super) async fn json(
        &self,
        op: &AwsJsonOp<'_>,
        body: &Value,
        not_found: NotFoundRecogniser<'_>,
    ) -> Result<Value, LiveReadFailure> {
        let action = op
            .target
            .rsplit('.')
            .next()
            .filter(|action| !action.is_empty())
            .unwrap_or(op.target);
        let step = format!("{action} request in {}", op.region);
        let result = send_json(
            self.clouds,
            self.keys,
            JsonCall {
                service: op.service,
                region: op.region,
                target: op.target,
                step: &step,
                json_version: op.json_version,
                provider_title: PROVIDER_TITLE,
            },
            body,
            self.budget,
        )
        .await;
        called(op.permission, not_found, result)
    }

    /// A REST call (Lambda): a GET, signed with the same Signature Version 4 signer, the query in
    /// the signature, asked again when throttled.
    pub(super) async fn rest_get(
        &self,
        op: &AwsRestOp<'_>,
        query: &[(&str, String)],
        not_found: NotFoundRecogniser<'_>,
    ) -> Result<Value, LiveReadFailure> {
        let result = read_rest(
            self.clouds,
            self.keys,
            op.service,
            op.region,
            op.path,
            query,
            op.step,
            PROVIDER_TITLE,
            self.budget,
        )
        .await;
        called(op.permission, not_found, result)
    }
}

impl<'a> AwsLiveRead<'a> {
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
}

#[cfg(test)]
mod helper_coverage_push_tests {
    use super::*;

    #[test]
    fn aws_live_read_helpers_cover_all_formatting_and_validation_branches() {
        assert_eq!(quota_service_codes("ec2"), vec!["ec2"]);
        assert_eq!(quota_service_codes("autoscaling"), vec!["ec2"]);
        assert_eq!(quota_service_codes("ecs"), vec!["ecs", "fargate"]);
        assert_eq!(quota_service_codes("lambda"), vec!["lambda"]);
        assert_eq!(quota_service_codes("rds"), vec!["rds"]);
        assert_eq!(
            quota_service_codes("elasticloadbalancing"),
            vec!["elasticloadbalancing"]
        );
        assert_eq!(quota_service_codes("sqs"), vec!["sqs"]);
        assert_eq!(quota_service_codes("dynamodb"), vec!["dynamodb"]);

        assert!(is_aws_region_name("us-east-1"));
        assert!(is_aws_region_name("us-gov-west-1"));
        assert!(is_aws_region_name("us-iso-east-1"));
        assert!(is_aws_region_name("us-isob-east-1"));
        assert!(!is_aws_region_name("us-fake-east-1"));
        assert!(!is_aws_region_name("invalid"));

        assert_eq!(aws_host("ec2", "us-east-1"), "ec2.us-east-1.amazonaws.com");
        assert_eq!(
            aws_host("ec2", "cn-north-1"),
            "ec2.cn-north-1.amazonaws.com.cn"
        );

        assert!(is_log_group_name("/aws/lambda/my-fn_1.0#v1"));
        assert!(!is_log_group_name(""));
        assert!(!is_log_group_name("/bad space/group"));

        assert!(is_hidden_property("task.Environment.SECRET_KEY"));
        assert!(is_hidden_property("userData"));
        assert!(!is_hidden_property("instanceType"));

        assert_eq!(js_trim("\u{feff}  hi  "), "hi");
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_compare("a", "b"), Ordering::Less);

        let mut map = Map::new();
        map.insert("beta".into(), json!(1));
        map.insert("10".into(), json!(2));
        map.insert("2".into(), json!(3));
        map.insert("0".into(), json!(4));
        map.insert("01".into(), json!(5));
        let keys = js_keys(&map);
        assert_eq!(keys[0], "0");
        assert_eq!(keys[1], "2");
        assert_eq!(keys[2], "10");

        assert!(read_object(None).is_empty());
        assert!(read_array(None).is_empty());
        assert_eq!(read_text(Some(&json!("  ok  "))), "ok");
        assert_eq!(read_text(Some(&json!(1))), "");
        assert_eq!(read_number(Some(&json!(3.5))), Some(3.5));
        assert_eq!(read_number(Some(&json!(" 42 "))), Some(42.0));
        assert_eq!(read_number(Some(&json!(" "))), None);

        assert!(read_aws_timestamp(Some(&json!(1_700_000_000))).is_finite());
        assert!(read_aws_timestamp(Some(&json!("2026-12-18T10:00:00Z"))).is_finite());
        assert!(read_aws_timestamp(None).is_nan());
        assert_eq!(live_time_ms(f64::NAN, false), "");
        assert!(!live_time_ms(1_700_000_000_000.0, true).is_empty());

        assert!(is_not_found_code("QueueDoesNotExist"));
        assert!(is_not_found_code("ClusterNotFoundException"));
        assert!(!is_not_found_code("AccessDenied"));

        let nf = not_found_in("ECS service web".into());
        let err_404 = CloudError::from_status("not found", 404, String::new());
        assert!(nf(&err_404).is_some_and(|m| m.contains("AWS has no ECS service web")));
        let err_code =
            CloudError::from_status("gone", 400, r#"{"__type":"QueueDoesNotExist"}"#.into());
        assert!(nf(&err_code).is_some_and(|m| m.contains("QueueDoesNotExist")));
        let err_other = CloudError::from_status("denied", 403, String::new());
        assert!(nf(&err_other).is_none());

        assert_eq!(last_segment("arn:aws:ecs:us-east-1:1:task/web:4"), "web:4");
        assert_eq!(last_segment("plain"), "plain");

        assert!(parse_json_text(None, 100).is_empty());
        assert!(parse_json_text(Some(&json!("too long text")), 4).is_empty());
        assert!(parse_json_text(Some(&json!("[1,2]")), 100).is_empty());
        assert!(parse_json_text(Some(&json!("{bad}")), 100).is_empty());
        assert_eq!(
            parse_json_text(Some(&json!(r#"{"maxReceiveCount": 3}"#)), 100).get("maxReceiveCount"),
            Some(&json!(3))
        );

        assert_eq!(
            to_aws_filter_pattern("ERR \"quote\" 500"),
            "\"ERR quote 500\""
        );
        assert!(read_xml_answer("<broken", "DescribeInstances").is_err());
    }
}
