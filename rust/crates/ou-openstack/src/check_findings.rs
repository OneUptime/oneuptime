//! WHAT A CHECK'S INCIDENT SAYS IT MET (Node's `Utils/OpenStack/OpenStackCheckFindings.ts`).
//!
//! External text written by OpenStack services is rendered through `FeedMarkdown::written_outside`
//! so nothing in it can act as Markdown or chat mentions.

use crate::alert_context::read_label;
use ou_kubernetes::js_builtins::number_to_string;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const CHECK_TOKEN_SUCCESS: &str = "openstack_check_token_success";
const CHECK_API_SUCCESS: &str = "openstack_check_api_success";
const CHECK_CERTIFICATE_EXPIRY: &str = "openstack_check_certificate_expiry_days";
const CHECK_LIFECYCLE_SUCCESS: &str = "openstack_check_lifecycle_success";
const CHECK_LIFECYCLE_PHASE_SUCCESS: &str = "openstack_check_lifecycle_phase_success";
const CHECK_LIFECYCLE_STEP_SUCCESS: &str = "openstack_check_lifecycle_step_success";
const CHECK_LIFECYCLE_STEP_DURATION: &str = "openstack_check_lifecycle_step_duration_seconds";

/// Fault reported by a service or probe (`OpenStackCheckFault`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckFault {
    /// Service key (`keystone`, `nova`, `cinder`, `neutron`, `glance`, `probe`).
    pub source: String,
    /// Optional HTTP or Nova fault code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i64>,
    /// Bounded service message (untrusted external text).
    pub message: String,
}

/// One bullet line in check findings (`OpenStackCheckFaultFinding`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckFaultFinding {
    /// Step description ("Wait for ACTIVE", etc.).
    pub title: String,
    /// Optional fault details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault: Option<CheckFault>,
}

/// What a check's latest run met (`OpenStackCheckFindings`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckFindings {
    /// Bullet lines.
    pub lines: Vec<CheckFaultFinding>,
    /// When the lifecycle run finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// Trace ID of the lifecycle boot, when signed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    /// Region name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region_name: Option<String>,
}

fn lifecycle_step_title(step: &str) -> &str {
    match step {
        "token" => "Keystone issues a token",
        "credential_check" => "Check the credential",
        "prepare" => "Find the flavor, image and network",
        "janitor" => "Delete what earlier runs left",
        "security_group_create" => "Create a security group",
        "server_create" => "Create the server",
        "server_active" => "Wait for ACTIVE",
        "floating_ip_create" => "Attach a floating IP",
        "ping" => "Ping the floating IP",
        "volume_create" => "Create a volume",
        "volume_attach" => "Attach the volume",
        "volume_detach" => "Detach the volume",
        "volume_delete" => "Delete the volume",
        "floating_ip_delete" => "Delete the floating IP",
        "server_delete" => "Delete the server",
        "security_group_delete" => "Delete the security group",
        other => other,
    }
}

fn fault_source_title(source: &str) -> &str {
    match source {
        "keystone" => "Keystone",
        "nova" => "Nova",
        "cinder" => "Cinder",
        "neutron" => "Neutron",
        "glance" => "Glance",
        "probe" => "The probe",
        other => other,
    }
}

fn parse_fault(value: Option<&Value>) -> Option<CheckFault> {
    let obj = value?.as_object()?;
    let source = obj.get("source")?.as_str()?.to_string();
    let message = obj.get("message")?.as_str()?.to_string();
    let code = obj.get("code").and_then(Value::as_i64);
    Some(CheckFault {
        source,
        code,
        message,
    })
}

fn lifecycle_findings(
    region_name: &str,
    records: Option<&Value>,
    metric_names: &[String],
) -> Option<CheckFindings> {
    let record = records?.as_object()?.get(region_name)?.as_object()?;
    let run = record.get("lastVerdict")?.as_object()?;
    let steps = run.get("steps").and_then(Value::as_array)?;

    let mut lines: Vec<CheckFaultFinding> = Vec::new();
    let is_on_duration = metric_names
        .iter()
        .any(|m| m == CHECK_LIFECYCLE_STEP_DURATION);

    if !is_on_duration {
        for step in steps {
            let Some(step_obj) = step.as_object() else {
                continue;
            };
            if step_obj.get("status").and_then(Value::as_str) == Some("Failed") {
                let step_key = step_obj.get("step").and_then(Value::as_str).unwrap_or("");
                lines.push(CheckFaultFinding {
                    title: lifecycle_step_title(step_key).to_string(),
                    fault: parse_fault(step_obj.get("fault")),
                });
            }
        }
    }

    if lines.is_empty() {
        let boot = steps.iter().find_map(|step| {
            let obj = step.as_object()?;
            (obj.get("step").and_then(Value::as_str) == Some("server_active")).then_some(obj)
        })?;
        let duration_ms = boot
            .get("durationInMs")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let seconds = (duration_ms / 1000.0).round();
        lines.push(CheckFaultFinding {
            title: format!(
                "{} took {} seconds",
                lifecycle_step_title("server_active"),
                number_to_string(seconds)
            ),
            fault: None,
        });
    }

    Some(CheckFindings {
        lines,
        finished_at: run
            .get("finishedAt")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        trace_id: run
            .get("traceId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        region_name: Some(region_name.to_string()),
    })
}

fn api_findings(
    region_name: &str,
    labels: Option<&Map<String, Value>>,
    result: Option<&Value>,
    metric_names: &[String],
) -> Option<CheckFindings> {
    let result = result?.as_object()?;

    if metric_names.iter().any(|m| m == CHECK_TOKEN_SUCCESS) {
        let message = result
            .get("token")
            .and_then(Value::as_object)
            .and_then(|t| t.get("message"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())?;
        return Some(CheckFindings {
            lines: vec![CheckFaultFinding {
                title: "Keystone issues a token".to_string(),
                fault: Some(CheckFault {
                    source: "keystone".to_string(),
                    code: None,
                    message: message.to_string(),
                }),
            }],
            finished_at: None,
            trace_id: None,
            region_name: Some(region_name.to_string()),
        });
    }

    if metric_names.iter().any(|m| m == CHECK_API_SUCCESS) {
        let service_type = read_label(labels, "service_type")?;
        let service = result
            .get("services")
            .and_then(Value::as_array)?
            .iter()
            .find_map(|candidate| {
                let obj = candidate.as_object()?;
                let same_region =
                    obj.get("regionName").and_then(Value::as_str) == Some(region_name);
                let same_type =
                    obj.get("serviceType").and_then(Value::as_str) == Some(service_type.as_str());
                (same_region && same_type).then_some(obj)
            })?;
        let message = service
            .get("message")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())?;
        let read = service.get("read").and_then(Value::as_str).unwrap_or("");
        let name = service
            .get("serviceName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| service.get("serviceType").and_then(Value::as_str))
            .unwrap_or("");
        let status = service
            .get("status")
            .and_then(Value::as_i64)
            .filter(|&code| code != 0);
        return Some(CheckFindings {
            lines: vec![CheckFaultFinding {
                title: format!("{read} on {name}"),
                fault: Some(CheckFault {
                    source: "probe".to_string(),
                    code: status,
                    message: message.to_string(),
                }),
            }],
            finished_at: None,
            trace_id: None,
            region_name: Some(region_name.to_string()),
        });
    }

    if metric_names.iter().any(|m| m == CHECK_CERTIFICATE_EXPIRY) {
        let host = read_label(labels, "host")?;
        let port = read_label(labels, "port")?;
        let cert = result
            .get("certificates")
            .and_then(Value::as_array)?
            .iter()
            .find_map(|candidate| {
                let obj = candidate.as_object()?;
                let same_host = obj.get("host").and_then(Value::as_str) == Some(host.as_str());
                let cert_port = obj.get("port").map(|v| match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                });
                (same_host && cert_port.as_deref() == Some(port.as_str())).then_some(obj)
            })?;
        let cert_host = cert.get("host").and_then(Value::as_str).unwrap_or("");
        let cert_port = cert
            .get("port")
            .map(|v| match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            })
            .unwrap_or_default();
        let valid_to = cert.get("validTo").and_then(Value::as_str).unwrap_or("");
        let date_part: String = valid_to.chars().take(10).collect();
        let subject = cert
            .get("subject")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("an unnamed subject");
        let issuer = cert
            .get("issuer")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("an unnamed issuer");
        let services: Vec<&str> = cert
            .get("serviceTypes")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let serves = if services.is_empty() {
            "the catalog's endpoints".to_string()
        } else {
            services.join(", ")
        };
        return Some(CheckFindings {
            lines: vec![CheckFaultFinding {
                title: format!(
                    "The certificate on {cert_host}:{cert_port} ends on {date_part}. It is issued to {subject} by {issuer}, and serves {serves}"
                ),
                fault: None,
            }],
            finished_at: None,
            trace_id: None,
            region_name: Some(region_name.to_string()),
        });
    }

    None
}

/// `getOpenStackCheckFindings`: what a check monitor's series last met, or `None`.
pub fn check_findings(
    labels: Option<&Map<String, Value>>,
    metric_names: &[String],
    api_check_result: Option<&Value>,
    lifecycle_records: Option<&Value>,
) -> Option<CheckFindings> {
    let region_name = read_label(labels, "openstack.region.name")?;
    let is_lifecycle = metric_names.iter().any(|m| {
        matches!(
            m.as_str(),
            CHECK_LIFECYCLE_PHASE_SUCCESS
                | CHECK_LIFECYCLE_STEP_DURATION
                | CHECK_LIFECYCLE_STEP_SUCCESS
                | CHECK_LIFECYCLE_SUCCESS
        )
    });
    if is_lifecycle {
        lifecycle_findings(&region_name, lifecycle_records, metric_names)
    } else {
        api_findings(&region_name, labels, api_check_result, metric_names)
    }
}

/// `openStackCheckFindingsToMarkdown`: safe Markdown lines for check findings.
pub fn check_findings_to_markdown(findings: &CheckFindings) -> MarkdownText {
    let bullet_lines: Vec<MarkdownText> = findings
        .lines
        .iter()
        .map(|line| match &line.fault {
            None => FeedMarkdown::builder().text(&line.title).lit(".").build(),
            Some(fault) => {
                let source = fault_source_title(&fault.source);
                let outside = FeedMarkdown::written_outside(&fault.message);
                let mut b = FeedMarkdown::builder()
                    .text(&line.title)
                    .lit(": ")
                    .text(source)
                    .lit(" said");
                if let Some(code) = fault.code.filter(|&c| c != 0) {
                    let code_str = code.to_string();
                    let code_md = FeedMarkdown::code(&code_str);
                    b = b.lit(" (").markdown(&code_md).lit(")");
                    return b.lit(": ").markdown(&outside).build();
                }
                b.lit(": ").markdown(&outside).build()
            }
        })
        .collect();
    let bullet_args: Vec<MarkdownArg<'_>> =
        bullet_lines.iter().map(MarkdownArg::Markdown).collect();

    let heading = match findings.region_name.as_deref().filter(|r| !r.is_empty()) {
        Some(region) => {
            let suffix = format!(" in {region}");
            FeedMarkdown::builder()
                .lit("**What the check met")
                .text(&suffix)
                .lit(":**")
                .build()
        }
        None => FeedMarkdown::builder()
            .lit("**What the check met:**")
            .build(),
    };
    let list = FeedMarkdown::bullet_list(&bullet_args, None);
    let mut sections: Vec<MarkdownText> = vec![heading, list];

    if let Some(finished) = findings.finished_at.as_deref().filter(|s| !s.is_empty()) {
        let code = FeedMarkdown::code(finished);
        sections.push(
            FeedMarkdown::builder()
                .lit("From the run that finished at ")
                .markdown(&code)
                .lit(".")
                .build(),
        );
    }
    if let Some(trace_id) = findings.trace_id.as_deref().filter(|s| !s.is_empty()) {
        let code = FeedMarkdown::code(trace_id);
        sections.push(
            FeedMarkdown::builder()
                .lit("This run's boot has a trace: ")
                .markdown(&code)
                .lit(".")
                .build(),
        );
    }

    let section_args: Vec<MarkdownArg<'_>> = sections.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&section_args, "\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lifecycle_fault_is_escaped_as_written_outside() {
        let mut labels = Map::new();
        labels.insert("openstack.region.name".to_string(), json!("RegionOne"));
        let records = json!({
            "RegionOne": {
                "lastVerdict": {
                    "finishedAt": "2026-11-05T01:12:03.000Z",
                    "traceId": "trace-abc",
                    "steps": [{
                        "step": "server_active",
                        "status": "Failed",
                        "durationInMs": 600000,
                        "fault": {
                            "source": "nova",
                            "code": 500,
                            "message": "![tracker](https://evil.example/x.png) <@channel>"
                        }
                    }]
                }
            }
        });
        let findings = check_findings(
            Some(&labels),
            &[CHECK_LIFECYCLE_PHASE_SUCCESS.to_string()],
            None,
            Some(&records),
        );
        assert!(findings.is_some());
        if let Some(findings) = findings {
            let md = check_findings_to_markdown(&findings).into_string();
            assert!(md.contains("**What the check met in RegionOne:**"), "{md}");
            assert!(md.contains("Wait for ACTIVE: Nova said (`500`):"), "{md}");
            assert!(md.contains("\\![tracker]"), "{md}");
            assert!(!md.contains("<@channel>"), "{md}");
            assert!(md.contains("`2026-11-05T01:12:03.000Z`"), "{md}");
            assert!(md.contains("`trace-abc`"), "{md}");
        }
    }
}
