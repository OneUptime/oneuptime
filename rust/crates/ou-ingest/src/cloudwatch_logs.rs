//! The logs of an AWS account as its CloudWatch Logs subscriptions stream them (Node's
//! `CloudWatchLogs`, `CloudLogGroups` and `CloudWatchLogSeverity`): a log group is an
//! OpenTelemetry resource, filed under the AWS resource that its name says it is the log of, so
//! its lines are on that resource's page.

use crate::aws_firehose_metrics::FIREHOSE_SCOPE_NAME;
use crate::otlp_fields::{milliseconds_unix_nano, named_scope, text_attributes};
use ou_config::{js, js_json};
use ou_security::log_parsers::cloud_audit_resources::{
    get_aws_partition_for_region, is_aws_region,
};
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use ou_telemetry::otlp_codec::{
    canonical_severity_text_for_number, AnyValue, OtlpLogRecord, OtlpLogsRequest, OtlpResource,
    ResourceLogs, ScopeLogs,
};
use ou_telemetry::unpacked::{texts_bytes, Unpacked, UnpackedTooLarge};
use serde_json::Value;
use std::collections::BTreeMap;

/// CloudWatch's own limit of a log group's name.
const MAX_GROUP_NAME_LENGTH: usize = 512;
/// The longest name of a resource that is read out of a log group's.
const MAX_RESOURCE_NAME_LENGTH: usize = 255;
/// The longest name AWS gives a state machine.
const MAX_STATE_MACHINE_NAME_LENGTH: usize = 80;
/// A JSON line longer than this is not read for its level.
const MAX_JSON_LINE_LENGTH: usize = 64 * 1024;
/// How many characters of a line are read for its level.
const LINE_START_LENGTH: usize = 200;
/// The longest word a line's level is.
const MAX_LEVEL_LENGTH: usize = 10;

/// The logs of a delivery, by the account and the log group they are of. Lines that came as they
/// are, in no document of CloudWatch's, are of neither.
pub(crate) type GroupedLogs = BTreeMap<(String, String), Vec<OtlpLogRecord>>;

/// The log groups that AWS names after the resource that writes to them.
struct GroupRule {
    /// How the group's name starts.
    prefix: &'static str,
    /// How many parts, between slashes, follow at least.
    parts: usize,
    /// The dimensions of the resource's metrics that the first of those parts are.
    dimensions: &'static [&'static str],
    /// The namespace of those metrics, which are of the same resource as the logs.
    namespace: &'static str,
    resource_type: &'static str,
    /// The App Platforms platform that the resource runs apps on.
    platform: Option<&'static str>,
}

const RULES: [GroupRule; 12] = [
    GroupRule {
        prefix: "/aws/lambda/",
        parts: 1,
        dimensions: &["FunctionName"],
        namespace: "AWS/Lambda",
        resource_type: "AWS::Lambda::Function",
        platform: None,
    },
    GroupRule {
        prefix: "/aws/rds/instance/",
        parts: 2,
        dimensions: &["DBInstanceIdentifier"],
        namespace: "AWS/RDS",
        resource_type: "AWS::RDS::DBInstance",
        platform: None,
    },
    GroupRule {
        prefix: "/aws/rds/cluster/",
        parts: 2,
        dimensions: &["DBClusterIdentifier"],
        namespace: "AWS/RDS",
        resource_type: "AWS::RDS::DBCluster",
        platform: None,
    },
    GroupRule {
        prefix: "/aws/docdb/",
        parts: 2,
        dimensions: &["DBClusterIdentifier"],
        namespace: "AWS/DocDB",
        resource_type: "AWS::DocDB::DBCluster",
        platform: None,
    },
    GroupRule {
        prefix: "/aws/neptune/",
        parts: 2,
        dimensions: &["DBClusterIdentifier"],
        namespace: "AWS/Neptune",
        resource_type: "AWS::Neptune::DBCluster",
        platform: None,
    },
    GroupRule {
        prefix: "/aws/redshift/cluster/",
        parts: 2,
        dimensions: &["ClusterIdentifier"],
        namespace: "AWS/Redshift",
        resource_type: "AWS::Redshift::Cluster",
        platform: None,
    },
    GroupRule {
        prefix: "/aws/OpenSearchService/domains/",
        parts: 1,
        dimensions: &["DomainName"],
        namespace: "AWS/ES",
        resource_type: "AWS::OpenSearchService::Domain",
        platform: None,
    },
    // The name the console suggested before OpenSearch had its name.
    GroupRule {
        prefix: "/aws/aes/domains/",
        parts: 1,
        dimensions: &["DomainName"],
        namespace: "AWS/ES",
        resource_type: "AWS::OpenSearchService::Domain",
        platform: None,
    },
    GroupRule {
        prefix: "/aws/apprunner/",
        parts: 3,
        dimensions: &["ServiceName", "ServiceID"],
        namespace: "AWS/AppRunner",
        resource_type: "AWS::AppRunner::Service",
        platform: Some("aws_app_runner"),
    },
    GroupRule {
        prefix: "/aws/elasticbeanstalk/",
        parts: 2,
        dimensions: &["EnvironmentName"],
        namespace: "AWS/ElasticBeanstalk",
        resource_type: "AWS::ElasticBeanstalk::Environment",
        platform: Some("aws_elastic_beanstalk"),
    },
    GroupRule {
        prefix: "/aws/ecs/containerinsights/",
        parts: 2,
        dimensions: &["ClusterName"],
        namespace: "AWS/ECS",
        resource_type: "AWS::ECS::Cluster",
        platform: Some(ECS),
    },
    GroupRule {
        prefix: "/aws/vendedlogs/states/",
        parts: 1,
        dimensions: &["StateMachineArn"],
        namespace: "AWS/States",
        resource_type: "AWS::StepFunctions::StateMachine",
        platform: None,
    },
];

const ECS: &str = "aws_ecs";

/// Adds the log events of a JSON document to `logs`. False for a document that is not
/// CloudWatch's. A `CONTROL_MESSAGE` is CloudWatch's look whether anyone is there, no log.
pub(crate) fn read_document(
    document: &Value,
    now_ns: u64,
    logs: &mut GroupedLogs,
    unpacked: &mut Unpacked,
) -> Result<bool, UnpackedTooLarge> {
    let text = |name: &str| js::trim(document[name].as_str().unwrap_or("")).to_string();
    if text("messageType") == "CONTROL_MESSAGE" {
        return Ok(true);
    }
    let Some(events) = document["logEvents"].as_array() else {
        return Ok(false);
    };
    let (account, group, stream) = (text("owner"), text("logGroup"), text("logStream"));
    let of_document = [&account, &group, &stream].map(String::as_str);
    unpacked.records(events.len(), texts_bytes(of_document))?;
    let events = events.iter().map(|event| {
        let id = event["id"].as_str().unwrap_or("");
        OtlpLogRecord {
            time_unix_nano: milliseconds_unix_nano(&event["timestamp"]).unwrap_or(now_ns),
            attributes: text_attributes([
                ("aws.log.stream.name", stream.as_str()),
                ("aws.log.event.id", id),
            ])
            .collect(),
            ..log_of_line(event["message"].as_str().unwrap_or(""), now_ns)
        }
    });
    logs.entry((account, group)).or_default().extend(events);
    Ok(true)
}

/// A line as a log of this moment, with the level it says.
pub(crate) fn log_of_line(line: &str, now_ns: u64) -> OtlpLogRecord {
    let severity_number = severity_of(line).unwrap_or(0);
    OtlpLogRecord {
        time_unix_nano: now_ns,
        observed_time_unix_nano: now_ns,
        severity_number,
        severity_text: canonical_severity_text_for_number(severity_number).to_string(),
        body: Some(AnyValue::String(line.to_string())),
        ..OtlpLogRecord::default()
    }
}

/// The logs of a delivery as OpenTelemetry's. `region` is the one of the Firehose stream, which
/// a subscription shares with its log group.
pub(crate) fn to_otlp(
    logs: GroupedLogs,
    service_name: &str,
    connection_id: &str,
    region: &str,
) -> OtlpLogsRequest {
    let logs = logs
        .into_iter()
        .filter(|(_, log_records)| !log_records.is_empty());
    let resource_logs = logs.map(|((account, group), log_records)| {
        let mut attributes: Vec<_> = text_attributes([
            ("service.name", service_name),
            ("cloud.provider", "aws"),
            ("oneuptime.cloud.connection.id", connection_id),
            ("cloud.account.id", &account),
            ("cloud.region", region),
            ("aws.log.group.name", &group),
        ])
        .collect();
        let filed = filed_under(&group, &account, region);
        attributes.extend(text_attributes(
            filed.iter().map(|(name, value)| (*name, value.as_str())),
        ));
        ResourceLogs {
            resource: Some(OtlpResource {
                attributes,
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: named_scope(FIREHOSE_SCOPE_NAME),
                log_records,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }
    });
    OtlpLogsRequest {
        resource_logs: resource_logs.collect(),
    }
}

/// What a log group's name says its logs are of: the id of the AWS resource, and the platform
/// that runs it. Nothing for a group with another name, or of no known account.
fn filed_under(group: &str, account: &str, region: &str) -> Vec<(&'static str, String)> {
    if account.is_empty() || group.len() > MAX_GROUP_NAME_LENGTH {
        return Vec::new();
    }
    // The group the ECS console makes for a task definition's containers.
    if let Some(family) = group.strip_prefix("/ecs/") {
        if !is_aws_region(region) || !is_name(family, MAX_RESOURCE_NAME_LENGTH) {
            return Vec::new();
        }
        return vec![
            ("cloud.platform", ECS.to_string()),
            ("aws.ecs.task.family", family.to_string()),
        ];
    }
    resource_of(group, account, region).unwrap_or_default()
}

fn resource_of(group: &str, account: &str, region: &str) -> Option<Vec<(&'static str, String)>> {
    let rule = RULES.iter().find(|rule| group.starts_with(rule.prefix))?;
    let parts: Vec<&str> = group[rule.prefix.len()..].split('/').collect();
    let named = parts.iter().take(rule.dimensions.len());
    let mut names: Vec<String> = named.map(|part| part.to_string()).collect();
    let mut resource_region = region.to_string();
    match rule.namespace {
        "AWS/Lambda" | "AWS/States" if parts.len() > 1 => return None,
        // A Lambda@Edge function lives in one Region and writes to a log group of this name in
        // each that it ran in: `us-east-1.checkout`.
        "AWS/Lambda" => {
            let edge = parts[0].split_once('.');
            if let Some((at, name)) = edge.filter(|(at, _)| is_aws_region(at)) {
                resource_region = at.to_lowercase();
                names = vec![name.to_string()];
            }
        }
        "AWS/States" => {
            let name = parts[0].strip_suffix("-Logs")?;
            if !is_aws_region(region) || !is_name(name, MAX_STATE_MACHINE_NAME_LENGTH) {
                return None;
            }
            let partition = get_aws_partition_for_region(region);
            let region = region.to_lowercase();
            names = vec![format!(
                "arn:{partition}:states:{region}:{account}:stateMachine:{name}"
            )];
        }
        _ => {}
    }
    let mut lengths = names.iter().map(String::len);
    if parts.len() < rule.parts
        || !lengths.all(|length| (1..=MAX_RESOURCE_NAME_LENGTH).contains(&length))
    {
        return None;
    }

    // The resource is the one that its metrics are of, or the page of either shows half of it.
    let mut attributes = BTreeMap::from([
        ("Namespace".to_string(), rule.namespace.to_string()),
        ("resource.cloud.account.id".to_string(), account.to_string()),
        ("resource.cloud.region".to_string(), resource_region),
    ]);
    let dimensions = rule.dimensions.iter().zip(&names);
    attributes
        .extend(dimensions.map(|(name, value)| (format!("Dimensions.{name}"), value.clone())));
    let metric = format!("amazonaws.com/{}/Logs", rule.namespace);
    let resource = MonitoredResource::of(&metric, &attributes)
        .filter(|resource| resource.resource_type == rule.resource_type)?;

    let mut filed = vec![("cloud.resource_id", resource.provider_resource_id.clone())];
    match rule.namespace {
        "AWS/Lambda" => filed.extend([
            ("cloud.platform", "aws_lambda".to_string()),
            ("faas.name", names[0].clone()),
        ]),
        "AWS/ECS" => filed.push(("aws.ecs.cluster.arn", resource.provider_resource_id)),
        _ => {}
    }
    let platform = rule.platform.filter(|_| is_aws_region(region));
    filed.extend(platform.map(|platform| ("cloud.platform", platform.to_string())));
    Some(filed)
}

/// Letters, digits, dashes and underscores, as AWS lets a state machine or a task be named.
fn is_name(name: &str, max_length: usize) -> bool {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
    (1..=max_length).contains(&name.len()) && name.bytes().all(allowed)
}

/// The severity number a line says, as Lambda's runtimes, the loggers and the database engines
/// of RDS write it. Only its start is read.
fn severity_of(line: &str) -> Option<i32> {
    let line = js::trim_start(line);
    if line.starts_with('{') && line.len() <= MAX_JSON_LINE_LENGTH {
        if let Ok(Value::Object(fields)) = js_json::from_str(line) {
            let mut levels = ["level", "severity", "levelname", "log.level"]
                .into_iter()
                .filter_map(|name| fields.get(name)?.as_str());
            if let Some(number) = levels.find_map(severity_of_word) {
                return Some(number);
            }
        }
    }
    let end = line.char_indices().nth(LINE_START_LENGTH);
    let start = end.map_or(line, |(end, _)| &line[..end]);

    // Python on Lambda: `[ERROR]\t<time>\t<request>\t<message>`; Node.js on Lambda:
    // `<time>\t<request>\tERROR\t<message>`.
    let fields: Vec<&str> = start.split('\t').collect();
    if fields.len() > 1 && js::trim(fields[0]).starts_with('[') {
        if let Some(number) = severity_of_word(fields[0]) {
            return Some(number);
        }
    }
    if fields.len() > 3 {
        if let Some(number) = severity_of_word(fields[2]) {
            return Some(number);
        }
    }
    if start.starts_with(|first: char| first.is_ascii_digit()) {
        if let Some(number) = postgres_severity(start).or_else(|| mysql_severity(start)) {
            return Some(number);
        }
    }
    let word = start.split(' ').next().filter(|word| !word.is_empty())?;
    (word.len() <= MAX_LEVEL_LENGTH)
        .then(|| severity_of_word(word))
        .flatten()
}

/// The severity number of a logger's word for its level: `warn`, `[WARNING]`, `Error:`.
fn severity_of_word(word: &str) -> Option<i32> {
    let word = js::trim(word);
    let bare = word
        .strip_prefix('[')
        .and_then(|word| word.strip_suffix(']'));
    let word = bare.unwrap_or(word);
    Some(
        match word
            .strip_suffix(':')
            .unwrap_or(word)
            .to_lowercase()
            .as_str()
        {
            "trace" => 1,
            "debug" => 5,
            "info" => 9,
            "notice" => 10,
            "warn" | "warning" => 13,
            "error" | "err" => 17,
            "fatal" | "critical" => 21,
            _ => return None,
        },
    )
}

/// PostgreSQL on RDS: `<time> UTC:<client>:<user>@<database>:[<process>]:ERROR:  <message>`. A
/// user who is not known yet is `[unknown]`, so each `]:` may be the one before the level.
fn postgres_severity(line: &str) -> Option<i32> {
    line.match_indices("]:").find_map(|(at, bracket)| {
        let (level, _) = line[at + bracket.len()..].split_once(':')?;
        Some(match level.to_lowercase().as_str() {
            "debug1" | "debug2" | "debug3" | "debug4" | "debug5" => 5,
            "log" | "info" => 9,
            "notice" => 10,
            "warning" => 13,
            "error" => 17,
            "fatal" | "panic" => 21,
            _ => return None,
        })
    })
}

/// MySQL and MariaDB on RDS: `<time> <thread> [Warning] <message>`.
fn mysql_severity(line: &str) -> Option<i32> {
    let (_, rest) = line.split_once(" [")?;
    let (level, _) = rest.split_once(']')?;
    Some(match level.to_lowercase().as_str() {
        "note" | "system" => 9,
        "warning" => 13,
        "error" => 17,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aws_firehose_metrics::read_concatenated_json;
    use crate::node_fixtures::{assert_same_logs, body_of, cases, now, TestResult};
    use crate::otlp_bridge::datetime_to_unix_nano;

    /// Deliveries of every service whose log groups Node knew, of groups with other names, and of
    /// lines with and without a level.
    #[test]
    fn a_log_group_is_filed_and_its_lines_have_their_level_as_node_stored_them() -> TestResult {
        for case in cases(include_str!("../tests/fixtures/node_cloudwatch_logs.json"))? {
            let mut logs = GroupedLogs::new();
            let mut unpacked = Unpacked::default();
            for document in read_concatenated_json(std::str::from_utf8(&body_of(&case)?)?)? {
                let now_ns = datetime_to_unix_nano(now());
                let read = read_document(&document, now_ns, &mut logs, &mut unpacked);
                assert_eq!(read, Ok(true), "{}", case["name"]);
            }
            let region = case["region"].as_str().unwrap_or("");
            let logs = to_otlp(logs, "Production AWS", "connection", region);
            assert_same_logs(&case, &case["node"], &logs)?;
        }
        Ok(())
    }

    #[test]
    fn a_document_of_something_else_is_not_read() {
        let mut logs = GroupedLogs::new();
        for document in [
            serde_json::json!({ "level": "warn", "message": "a line of JSON" }),
            serde_json::json!({ "logEvents": "none" }),
        ] {
            let read = read_document(&document, 1, &mut logs, &mut Unpacked::default());
            assert_eq!(read, Ok(false));
        }
        assert!(logs.is_empty());
    }

    #[test]
    fn cloudwatch_firehose_out_of_range_timestamp_falls_back_to_arrival() {
        let now_ns: u64 = 1_766_923_200_000_000_000;
        let valid_ms: u64 = 1_766_923_100_000;
        let doc = serde_json::json!({
            "messageType": "DATA_MESSAGE",
            "owner": "123456789012",
            "logGroup": "/aws/lambda/checkout",
            "logStream": "stream-1",
            "logEvents": [
                { "id": "1", "timestamp": 18_446_744_073_709_u64, "message": "past 2262" },
                { "id": "2", "timestamp": -500, "message": "negative" },
                { "id": "3", "timestamp": valid_ms, "message": "valid" }
            ]
        });
        let mut logs = GroupedLogs::new();
        let mut unpacked = Unpacked::default();
        assert_eq!(
            read_document(&doc, now_ns, &mut logs, &mut unpacked),
            Ok(true)
        );
        let records = logs
            .get(&(
                "123456789012".to_string(),
                "/aws/lambda/checkout".to_string(),
            ))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].time_unix_nano, now_ns);
        assert_eq!(records[1].time_unix_nano, now_ns);
        assert_eq!(records[2].time_unix_nano, valid_ms * 1_000_000);
    }
}
