//! What an AWS metric stream's CloudFormation stack carries, as its template says with every
//! delivery (`X-Amz-Firehose-Common-Attributes`), and what a connection's reads leave to the
//! stream (Node's `Types/CloudConnection/CloudStreamStack.ts`).
//!
//! Shared between the AWS Firehose ingest (`ou-ingest`), AWS connection reads (`ou-domain-core`),
//! and unreported key metric explanations (`ou-domain-core`).

use crate::aws_catalog::{
    is_key_metric_in_template, is_key_metric_streamable, AwsKeyMetric,
    AWS_STREAM_TEMPLATE_UNVERSIONED, AWS_STREAM_TEMPLATE_VERSION,
};
use crate::cloud_stream_summary::{
    CLOUD_STREAM_MAX_NAMESPACES_PER_SOURCE, CLOUD_STREAM_MAX_NAME_LENGTH, CLOUD_STREAM_MAX_SOURCES,
};
use chrono::{DateTime, Utc};
use ou_model_hooks::js;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// How long after its last delivery a stream is taken to deliver still
/// (`CLOUD_STREAM_ACTIVE_WINDOW_MS`): a stream quiet longer is read again.
pub const CLOUD_STREAM_ACTIVE_WINDOW_MS: i64 = 15 * 60 * 1000;

/// Common attribute carrying the stack's template version (`CLOUD_STREAM_TEMPLATE_ATTRIBUTE`).
pub const CLOUD_STREAM_TEMPLATE_ATTRIBUTE: &str = "oneuptime-stream-template";

/// Common attribute carrying whether the stack streams every metric
/// (`CLOUD_STREAM_METRICS_ATTRIBUTE`).
pub const CLOUD_STREAM_METRICS_ATTRIBUTE: &str = "oneuptime-stream-metrics";

/// Value of [`CLOUD_STREAM_METRICS_ATTRIBUTE`] for a stack streaming every metric.
pub const CLOUD_STREAM_METRICS_ALL: &str = "all";

/// Longest `X-Amz-Firehose-Common-Attributes` header read before ignoring it
/// (`CLOUD_STREAM_MAX_COMMON_ATTRIBUTES_LENGTH`).
pub const CLOUD_STREAM_MAX_COMMON_ATTRIBUTES_LENGTH: usize = 16 * 1024;

/// Highest trusted template version (`CLOUD_STREAM_MAX_TEMPLATE_VERSION`).
pub const CLOUD_STREAM_MAX_TEMPLATE_VERSION: i64 = 1000;

/// What an AWS stream's CloudFormation stack streams (`AwsStreamStack`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AwsStreamStack {
    /// The template version (`1..=1000`).
    pub template_version: i64,
    /// Whether the stack streams every metric in the account (`oneuptime-stream-metrics: "all"`).
    pub every_metric: bool,
}

/// What a stack that says nothing of itself is held to (`UNVERSIONED_AWS_STREAM_STACK`):
/// template 1, key metrics only — never more, so nothing it may not carry is left to it.
pub const UNVERSIONED_AWS_STREAM_STACK: AwsStreamStack = AwsStreamStack {
    template_version: AWS_STREAM_TEMPLATE_UNVERSIONED,
    every_metric: false,
};

/// One active AWS stream source in [`AwsStreamCoverage`]: the namespaces it delivered lately
/// (lower case) and what its stack carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsStreamedSource {
    /// Lowercase CloudWatch namespaces delivered by this source in the active window.
    pub namespaces: HashSet<String>,
    /// What the source's stack carries.
    pub stack: AwsStreamStack,
}

/// Active AWS stream coverage keyed by `"{account_id}|{region}"` in lower case
/// (`AwsStreamCoverage`).
pub type AwsStreamCoverage = HashMap<String, AwsStreamedSource>;

/// Parses a template version: whole integer in `1..=1000` (`readTemplateVersion`).
pub fn read_template_version(value: Option<&Value>) -> Option<i64> {
    let number = match value? {
        Value::Number(n) => n.as_f64()?,
        Value::String(text) => {
            let trimmed = js::trim(text);
            if trimmed.is_empty() {
                return None;
            }
            trimmed.parse::<f64>().ok()?
        }
        _ => return None,
    };
    if !number.is_finite() || number.fract() != 0.0 {
        return None;
    }
    let version = number as i64;
    (1..=CLOUD_STREAM_MAX_TEMPLATE_VERSION)
        .contains(&version)
        .then_some(version)
}

/// Reads the stack description from Firehose's `X-Amz-Firehose-Common-Attributes` header
/// (`readAwsStreamStack`): JSON `{ "commonAttributes": { ... } }`. Anything missing, too long,
/// malformed, or without a valid template version is held to [`UNVERSIONED_AWS_STREAM_STACK`].
pub fn read_aws_stream_stack(header: Option<&str>) -> AwsStreamStack {
    let Some(raw) = header else {
        return UNVERSIONED_AWS_STREAM_STACK;
    };
    if raw.is_empty() || raw.encode_utf16().count() > CLOUD_STREAM_MAX_COMMON_ATTRIBUTES_LENGTH {
        return UNVERSIONED_AWS_STREAM_STACK;
    }
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(raw) else {
        return UNVERSIONED_AWS_STREAM_STACK;
    };
    let Some(Value::Object(attributes)) = root.get("commonAttributes") else {
        return UNVERSIONED_AWS_STREAM_STACK;
    };
    let Some(template_version) =
        read_template_version(attributes.get(CLOUD_STREAM_TEMPLATE_ATTRIBUTE))
    else {
        return UNVERSIONED_AWS_STREAM_STACK;
    };
    let every_metric = attributes
        .get(CLOUD_STREAM_METRICS_ATTRIBUTE)
        .and_then(Value::as_str)
        .is_some_and(|value| js::trim(value).to_lowercase() == CLOUD_STREAM_METRICS_ALL);
    AwsStreamStack {
        template_version,
        every_metric,
    }
}

/// What a source entry of `streamSummary` says its stack carries (`getAwsStreamStackOfSource`).
pub fn aws_stream_stack_of_source(
    template_version: Option<&Value>,
    every_metric: Option<&Value>,
) -> AwsStreamStack {
    match read_template_version(template_version) {
        Some(template_version) => AwsStreamStack {
            template_version,
            every_metric: every_metric.and_then(Value::as_bool) == Some(true),
        },
        None => UNVERSIONED_AWS_STREAM_STACK,
    }
}

/// Whether `stack` carries `metric` (`doesAwsStreamStackCarry`): no stack carries a daily or
/// hourly metric (`streamed_since == None`), a stack of every metric carries every streamable
/// key metric, and a key-metric stack carries those included up to its template version.
pub fn does_aws_stream_stack_carry(stack: AwsStreamStack, metric: &AwsKeyMetric) -> bool {
    is_key_metric_streamable(metric)
        && (stack.every_metric || is_key_metric_in_template(metric, stack.template_version))
}

/// Whether a key-metric stack is older than the current template (`isAwsStreamStackOlder`).
pub fn is_aws_stream_stack_older(stack: AwsStreamStack) -> bool {
    !stack.every_metric && stack.template_version < AWS_STREAM_TEMPLATE_VERSION
}

/// Canonical lowercase `"{account_id}|{region}"` lookup key for [`AwsStreamCoverage`].
pub fn aws_stream_place_key(account_id: &str, region: &str) -> String {
    format!(
        "{}|{}",
        js::trim(account_id).to_lowercase(),
        js::trim(region).to_lowercase()
    )
}

fn read_stream_name(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|name| {
            js::trim(name)
                .chars()
                .take(CLOUD_STREAM_MAX_NAME_LENGTH)
                .collect()
        })
        .unwrap_or_default()
}

/// What the connection's AWS streams delivered in the last [`CLOUD_STREAM_ACTIVE_WINDOW_MS`]
/// (`getAwsStreamCoverage` over `readCloudStreamSummary`).
pub fn aws_stream_coverage(summary: Option<&Value>, now: DateTime<Utc>) -> AwsStreamCoverage {
    let mut coverage = AwsStreamCoverage::new();
    let since = now.timestamp_millis() - CLOUD_STREAM_ACTIVE_WINDOW_MS;
    let sources = summary
        .and_then(|summary| summary.get("metricSources"))
        .and_then(Value::as_array);
    let mut read = 0usize;
    for source in sources.into_iter().flatten() {
        let Some(source) = source.as_object() else {
            continue;
        };
        let last_at = source
            .get("lastAt")
            .and_then(Value::as_str)
            .filter(|last_at| !last_at.is_empty())
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let account_id = read_stream_name(source.get("accountId"));
        let (Some(last_at), false) = (last_at, account_id.is_empty()) else {
            continue;
        };
        if read >= CLOUD_STREAM_MAX_SOURCES {
            break;
        }
        read += 1;
        if last_at.timestamp_millis() < since {
            continue;
        }
        let region = read_stream_name(source.get("region"));
        let mut unique_namespaces: Vec<String> = Vec::new();
        for item in source
            .get("namespaces")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let ns = read_stream_name(Some(item));
            if !ns.is_empty() && !unique_namespaces.contains(&ns) {
                unique_namespaces.push(ns);
            }
            if unique_namespaces.len() >= CLOUD_STREAM_MAX_NAMESPACES_PER_SOURCE {
                break;
            }
        }
        let stack =
            aws_stream_stack_of_source(source.get("templateVersion"), source.get("everyMetric"));
        coverage.insert(
            aws_stream_place_key(&account_id, &region),
            AwsStreamedSource {
                namespaces: unique_namespaces
                    .into_iter()
                    .map(|ns| js::trim(&ns).to_lowercase())
                    .collect(),
                stack,
            },
        );
    }
    coverage
}

/// Whether `metric` in `(account_id, region, namespace)` is left to an active AWS stream
/// (`isAwsKeyMetricLeftToStream`).
pub fn is_aws_key_metric_left_to_stream(
    coverage: &AwsStreamCoverage,
    account_id: &str,
    region: &str,
    namespace: &str,
    metric: &AwsKeyMetric,
) -> bool {
    let Some(source) = coverage.get(&aws_stream_place_key(account_id, region)) else {
        return false;
    };
    source
        .namespaces
        .contains(&js::trim(namespace).to_lowercase())
        && does_aws_stream_stack_carry(source.stack, metric)
}

/// Whether an active AWS stream delivers every metric of `namespace` in `(account_id, region)`
/// (`isAwsNamespaceStreamedWhole`): an `everyMetric: true` stack that delivered `namespace`
/// lately, so even added metrics in that namespace need not be polled.
pub fn is_aws_namespace_streamed_whole(
    coverage: &AwsStreamCoverage,
    account_id: &str,
    region: &str,
    namespace: &str,
) -> bool {
    let Some(source) = coverage.get(&aws_stream_place_key(account_id, region)) else {
        return false;
    };
    source.stack.every_metric
        && source
            .namespaces
            .contains(&js::trim(namespace).to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aws_catalog::key_metric;
    use serde_json::json;

    fn header(attributes: Value) -> String {
        json!({ "commonAttributes": attributes }).to_string()
    }

    fn dt(iso: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(iso)
            .map(|parsed| parsed.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn reads_aws_stream_stack_from_common_attributes_header() {
        assert_eq!(
            read_aws_stream_stack(Some(&header(json!({
                CLOUD_STREAM_TEMPLATE_ATTRIBUTE: AWS_STREAM_TEMPLATE_VERSION.to_string(),
                CLOUD_STREAM_METRICS_ATTRIBUTE: "key",
            })))),
            AwsStreamStack {
                template_version: AWS_STREAM_TEMPLATE_VERSION,
                every_metric: false,
            }
        );
        assert_eq!(
            read_aws_stream_stack(Some(&header(json!({
                CLOUD_STREAM_TEMPLATE_ATTRIBUTE: "2",
                CLOUD_STREAM_METRICS_ATTRIBUTE: " ALL ",
            })))),
            AwsStreamStack {
                template_version: 2,
                every_metric: true,
            }
        );
        for invalid in [
            None,
            Some(""),
            Some("   "),
            Some("not json"),
            Some("[]"),
            Some("{}"),
            Some(r#"{"commonAttributes":[]}"#),
        ] {
            assert_eq!(read_aws_stream_stack(invalid), UNVERSIONED_AWS_STREAM_STACK);
        }
        // Never every_metric without a valid version, nor invalid/out-of-range versions.
        for attrs in [
            json!({ CLOUD_STREAM_METRICS_ATTRIBUTE: "all" }),
            json!({ CLOUD_STREAM_TEMPLATE_ATTRIBUTE: "" }),
            json!({ CLOUD_STREAM_TEMPLATE_ATTRIBUTE: "two" }),
            json!({ CLOUD_STREAM_TEMPLATE_ATTRIBUTE: "1.5" }),
            json!({ CLOUD_STREAM_TEMPLATE_ATTRIBUTE: "0" }),
            json!({ CLOUD_STREAM_TEMPLATE_ATTRIBUTE: "-2" }),
            json!({ CLOUD_STREAM_TEMPLATE_ATTRIBUTE: (CLOUD_STREAM_MAX_TEMPLATE_VERSION + 1).to_string() }),
        ] {
            assert_eq!(
                read_aws_stream_stack(Some(&header(attrs))),
                UNVERSIONED_AWS_STREAM_STACK
            );
        }
        // Too-long header is ignored.
        let long = header(json!({
            CLOUD_STREAM_TEMPLATE_ATTRIBUTE: "2",
            "padding": "x".repeat(CLOUD_STREAM_MAX_COMMON_ATTRIBUTES_LENGTH),
        }));
        assert_eq!(
            read_aws_stream_stack(Some(&long)),
            UNVERSIONED_AWS_STREAM_STACK
        );
    }

    #[test]
    fn checks_what_each_stack_carries_and_active_coverage() {
        let Some(cpu) = key_metric("AWS/EC2", "CPUUtilization") else {
            return;
        };
        let Some(credits) = key_metric("AWS/EC2", "CPUCreditBalance") else {
            return;
        };
        let Some(s3_size) = key_metric("AWS/S3", "BucketSizeBytes") else {
            return;
        };

        assert!(does_aws_stream_stack_carry(
            UNVERSIONED_AWS_STREAM_STACK,
            cpu
        ));
        assert!(!does_aws_stream_stack_carry(
            UNVERSIONED_AWS_STREAM_STACK,
            credits
        ));
        assert!(does_aws_stream_stack_carry(
            AwsStreamStack {
                template_version: 2,
                every_metric: false
            },
            credits
        ));
        assert!(does_aws_stream_stack_carry(
            AwsStreamStack {
                template_version: 1,
                every_metric: true
            },
            credits
        ));
        assert!(!does_aws_stream_stack_carry(
            AwsStreamStack {
                template_version: 3,
                every_metric: true
            },
            s3_size
        ));

        let now = dt("2026-11-19T12:00:00.000Z");
        let summary = json!({
            "metricSources": [
                {
                    "accountId": "123456789012",
                    "region": "us-east-1",
                    "namespaces": ["AWS/EC2"],
                    "lastAt": "2026-11-19T11:59:00.000Z",
                    "templateVersion": 2,
                    "everyMetric": true
                },
                {
                    "accountId": "123456789012",
                    "region": "eu-west-1",
                    "namespaces": ["AWS/EC2"],
                    "lastAt": "2026-11-19T11:44:59.000Z",
                    "templateVersion": 2,
                    "everyMetric": false
                }
            ]
        });
        let coverage = aws_stream_coverage(Some(&summary), now);
        assert_eq!(coverage.len(), 1);
        assert!(is_aws_key_metric_left_to_stream(
            &coverage,
            "123456789012",
            "us-east-1",
            "aws/ec2",
            credits
        ));
        assert!(is_aws_namespace_streamed_whole(
            &coverage,
            "123456789012",
            "us-east-1",
            "AWS/EC2"
        ));
        assert!(!is_aws_key_metric_left_to_stream(
            &coverage,
            "123456789012",
            "eu-west-1",
            "AWS/EC2",
            cpu
        ));
    }
}
