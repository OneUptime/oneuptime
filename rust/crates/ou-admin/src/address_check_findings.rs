//! What the address check found, as findings (#12976, #15383): the Node
//! release's `AddressCheckFindings` and `ProxyFixes`.
//!
//! Each step that failed ([`crate::address_check`]) is a finding of OneUptime
//! Health's catalogue - its title, its guide - in words for what the check saw,
//! with the fix of the proxy its answers named, in the standalone quickstart's
//! own words on it. The server builds them, and everyone says them as built:
//! `npm run doctor` and diagnose.sh print them under the ids they carry, and
//! Admin > Health > Network & domains shows each under its step. OTLP over gRPC
//! that does not get through is said, never as something to fix: only whoever
//! sends it there needs it.
//!
//! The words are the catalogue's (`health_catalogue.json`, written from
//! `Common/Types/InstallationHealth`): `addressCheck.<case>` for what a step saw
//! that its finding's words do not say, `proxyFix.<kind>.<proxy>` and
//! `proxyFixOnQuickstart.<kind>.<proxy>` for each fix, `any` where the answers
//! named no proxy.

use ou_config::setup::InstallKind;

use crate::address_check::{
    AddressCheckOutcome, AddressCheckProxy, AddressCheckReason, AddressCheckResult,
    AddressCheckStep, AddressCheckStepResult, ADDRESS_CHECK_FIX_BODY_BYTES,
    ADDRESS_CHECK_INGRESS_OWN_NAMES,
};
use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The catalogue's findings of the address check.
pub const PROXY_REWRITES_HOST: &str = "proxy-rewrites-host";
pub const PROXY_DROPS_FORWARDED_PROTO: &str = "proxy-drops-forwarded-proto";
pub const PROXY_BLOCKS_WEBSOCKET: &str = "proxy-blocks-websocket";
pub const PROXY_LIMITS_REQUEST_SIZE: &str = "proxy-limits-request-size";
pub const PROXY_BLOCKS_GRPC: &str = "proxy-blocks-grpc";

/// Live updates' path, as the WebSocket finding names it (`REALTIME_PATH`).
pub const REALTIME_PATH: &str = "/realtime/";

/// What is fixed in the proxy (`ProxyFixKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyFixKind {
    Host,
    ForwardedProto,
    WebSocket,
    RequestSize,
    Grpc,
}

impl ProxyFixKind {
    /// As the catalogue's words name it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::ForwardedProto => "forwarded-proto",
            Self::WebSocket => "websocket",
            Self::RequestSize => "request-size",
            Self::Grpc => "grpc",
        }
    }
}

/// The finding each step that failed is, and what its fix is about
/// (`ADDRESS_CHECK_STEP_FINDINGS`, `STEP_FIXES`).
fn finding_of_step(step: AddressCheckStep) -> Option<(&'static str, ProxyFixKind)> {
    match step {
        AddressCheckStep::Host => Some((PROXY_REWRITES_HOST, ProxyFixKind::Host)),
        AddressCheckStep::ForwardedProto => {
            Some((PROXY_DROPS_FORWARDED_PROTO, ProxyFixKind::ForwardedProto))
        }
        AddressCheckStep::WebSocket => Some((PROXY_BLOCKS_WEBSOCKET, ProxyFixKind::WebSocket)),
        AddressCheckStep::RequestSize => {
            Some((PROXY_LIMITS_REQUEST_SIZE, ProxyFixKind::RequestSize))
        }
        AddressCheckStep::Grpc => Some((PROXY_BLOCKS_GRPC, ProxyFixKind::Grpc)),
        AddressCheckStep::Dns | AddressCheckStep::Reach | AddressCheckStep::Hsts => None,
    }
}

/// The fix for this kind, for the proxy the answers named, or for any proxy;
/// on the standalone quickstart, its own words where it has them (`getProxyFix`).
pub fn proxy_fix(
    kind: ProxyFixKind,
    proxy: Option<AddressCheckProxy>,
    install_kind: InstallKind,
) -> String {
    let catalogue = catalogue();
    let word = |group: &str, key: &str| catalogue.word(&format!("{group}.{}.{key}", kind.as_str()));
    let named = |group: &str| {
        proxy
            .map(|proxy| word(group, proxy.as_str()))
            .filter(|words| !words.is_empty())
    };
    let quickstart_any = word("proxyFixOnQuickstart", "any");
    if install_kind == InstallKind::DockerComposeQuickstart && !quickstart_any.is_empty() {
        return named("proxyFixOnQuickstart")
            .or_else(|| named("proxyFix"))
            .unwrap_or(quickstart_any)
            .to_string();
    }
    named("proxyFix")
        .unwrap_or_else(|| word("proxyFix", "any"))
        .to_string()
}

/// A size as the finding says it, kept on one line: "5 MB", "50 MB"
/// (`describeAddressCheckBytes`).
pub fn describe_bytes(bytes: Option<u64>) -> String {
    #[allow(clippy::cast_precision_loss)]
    let megabytes = bytes.unwrap_or(0) as f64 / (1000.0 * 1000.0);
    let tenths = (megabytes * 10.0).round() / 10.0;
    format!("{tenths}\u{a0}MB")
}

/// Every step that failed, or is worth knowing of, as a finding (`getFindings`).
pub fn address_check_findings(
    result: Option<&AddressCheckResult>,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let Some(result) = result else {
        return Vec::new();
    };
    result
        .steps
        .iter()
        .filter_map(|step| step_finding(result, step, install_kind))
        .collect()
}

/// One step's finding: `None` for a step that passed, was not checked, or has
/// no finding of its own - the name, reaching OneUptime, HSTS: the doctor and
/// the certificate check say those (`getStepFinding`).
pub fn step_finding(
    result: &AddressCheckResult,
    step: &AddressCheckStepResult,
    install_kind: InstallKind,
) -> Option<HealthFinding> {
    let (id, fix_kind) = finding_of_step(step.step)?;
    let is_grpc_info =
        step.step == AddressCheckStep::Grpc && step.outcome == AddressCheckOutcome::Info;
    if step.outcome != AddressCheckOutcome::Failed && !is_grpc_info {
        return None;
    }
    let catalogue = catalogue();
    let entry = catalogue.finding(id).cloned().unwrap_or_default();
    let mut level = InstallationHealthLevel::Warn;
    let mut words = entry.words.clone();
    let mut values: Vec<(&str, String)> = vec![
        ("address", result.address.clone()),
        ("path", REALTIME_PATH.to_string()),
    ];
    match step.step {
        AddressCheckStep::Host => {
            let seen = step.value.clone().unwrap_or_else(|| "-".to_string());
            let is_the_ingress = ADDRESS_CHECK_INGRESS_OWN_NAMES.contains(&seen.as_str());
            if is_the_ingress {
                words = catalogue.word("addressCheck.hostOfTheIngress").to_string();
            } else {
                level = InstallationHealthLevel::Fix;
            }
            values.push(("seen", seen));
        }
        AddressCheckStep::WebSocket if step.reason != Some(AddressCheckReason::UpgradeDropped) => {
            words = catalogue
                .word("addressCheck.webSocketAnsweredByProxy")
                .to_string();
            values.push((
                "status",
                step.status.map(|s| s.to_string()).unwrap_or_default(),
            ));
        }
        AddressCheckStep::RequestSize => {
            values.push(("size", describe_bytes(step.bytes)));
            values.push((
                "answer",
                match step.status {
                    Some(status) => format!("HTTP {status}"),
                    None => step.error.clone().unwrap_or_else(|| "-".to_string()),
                },
            ));
            level = if step.bytes.unwrap_or(0) <= ADDRESS_CHECK_FIX_BODY_BYTES {
                InstallationHealthLevel::Fix
            } else {
                InstallationHealthLevel::Warn
            };
        }
        AddressCheckStep::Grpc => {
            level = InstallationHealthLevel::Info;
            values.push((
                "status",
                step.status.map(|s| s.to_string()).unwrap_or_default(),
            ));
            if step.reason == Some(AddressCheckReason::NoHttp2) {
                words = catalogue.word("addressCheck.grpcWithoutHttp2").to_string();
            }
        }
        _ => {}
    }
    let mut builder = finding(id, level, install_kind)
        .words(&words)
        .fix(&proxy_fix(fix_kind, result.proxy, install_kind));
    for (key, value) in values {
        builder = builder.value(key, value);
    }
    Some(builder.build())
}

/// The finding of a step the check made, by its step: for a page that shows
/// each (`getFindingOf`).
pub fn finding_of(
    result: Option<&AddressCheckResult>,
    step: AddressCheckStep,
    install_kind: InstallKind,
) -> Option<HealthFinding> {
    let result = result?;
    step_finding(result, result.step(step)?, install_kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_check::{parse, AddressCheckStepResult};
    use serde_json::json;

    fn result(proxy: Option<&str>, steps: Vec<serde_json::Value>) -> AddressCheckResult {
        parse(&json!({
            "checkedAt": "2026-12-18T10:00:00.000Z",
            "address": "https://oneuptime.example.com",
            "proxy": proxy,
            "server": "nginx/1.24.0",
            "proxyHeaders": [],
            "forwardedForCount": 2,
            "steps": steps,
        }))
        .unwrap_or_else(|| AddressCheckResult {
            checked_at: String::new(),
            address: String::new(),
            proxy: None,
            server: None,
            proxy_headers: Vec::new(),
            forwarded_for_count: None,
            steps: Vec::new(),
        })
    }

    /// The five findings, each in Node's words, with the fix of the proxy the
    /// answers named; a step that passed, or was not checked, is none.
    #[test]
    fn each_step_that_failed_is_its_finding_with_the_named_proxy_s_fix() {
        let checked = result(
            Some("nginx"),
            vec![
                json!({"step": "dns", "outcome": "ok", "value": "203.0.113.7"}),
                json!({"step": "reach", "outcome": "ok", "status": 200}),
                json!({"step": "host", "outcome": "failed", "value": "internal.example.com"}),
                json!({"step": "forwarded-proto", "outcome": "failed"}),
                json!({"step": "websocket", "outcome": "failed", "reason": "upgrade-dropped", "status": 400}),
                json!({"step": "request-size", "outcome": "failed", "reason": "too-large", "status": 413, "bytes": 5_000_000}),
                json!({"step": "grpc", "outcome": "info", "reason": "no-http2", "value": "http/1.1"}),
                json!({"step": "hsts", "outcome": "info"}),
            ],
        );
        let findings = address_check_findings(Some(&checked), InstallKind::DockerCompose);
        let ids: Vec<&str> = findings.iter().map(|finding| finding.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                PROXY_REWRITES_HOST,
                PROXY_DROPS_FORWARDED_PROTO,
                PROXY_BLOCKS_WEBSOCKET,
                PROXY_LIMITS_REQUEST_SIZE,
                PROXY_BLOCKS_GRPC,
            ]
        );
        let host = &findings[0];
        assert_eq!(host.level, InstallationHealthLevel::Fix);
        assert_eq!(
            host.sentence,
            "A proxy in front of OneUptime changes the host name: a request to https://oneuptime.example.com reached OneUptime as internal.example.com, so people who open https://oneuptime.example.com are told OneUptime is not set up for that address, and signing in fails."
        );
        assert_eq!(
            host.fix_sentence.as_deref(),
            Some("In Nginx, add proxy_set_header Host $host; where it passes requests on to OneUptime, then reload Nginx.")
        );
        assert_eq!(
            findings[2].sentence,
            "A proxy in front of OneUptime does not pass WebSocket connections on: a WebSocket request for /realtime/ at https://oneuptime.example.com reached OneUptime without its Upgrade header. Live updates fall back to long-polling, which is slower and needs each page's requests to reach the same App server."
        );
        assert_eq!(
            findings[3].sentence,
            "A proxy in front of OneUptime refused a request of 5\u{a0}MB to https://oneuptime.example.com (HTTP 413). OneUptime takes requests of up to 50 MB, so larger attachments, probes' screenshots and telemetry batches fail."
        );
        assert_eq!(findings[3].level, InstallationHealthLevel::Fix);
        assert_eq!(
            findings[3].fix_sentence.as_deref(),
            Some("In Nginx, set client_max_body_size 50M; in the server block that passes requests on to OneUptime, then reload Nginx.")
        );
        assert_eq!(findings[4].level, InstallationHealthLevel::Info);
        assert_eq!(
            findings[4].sentence,
            "https://oneuptime.example.com does not speak HTTP/2, so OpenTelemetry exporters cannot send OTLP over gRPC there. OTLP over HTTP at /otlp works."
        );
        assert_eq!(
            findings[0].guide_path.as_deref(),
            Some("/docs/self-hosted/oneuptime-health#the-proxy-in-front-of-oneuptime")
        );
    }

    /// The ingress's own name is a warning, the dashboard still opens; a WebSocket a
    /// proxy answered itself says its status; a body over 5 MB refused is a warning.
    #[test]
    fn what_a_step_saw_changes_its_words_and_how_much_it_asks() {
        let checked = result(
            None,
            vec![
                json!({"step": "host", "outcome": "failed", "value": "ingress"}),
                json!({"step": "websocket", "outcome": "failed", "reason": "not-passed-on", "status": 403}),
                json!({"step": "request-size", "outcome": "failed", "reason": "too-large", "status": 413, "bytes": 50_000_000}),
            ],
        );
        let findings = address_check_findings(Some(&checked), InstallKind::Unknown);
        assert_eq!(findings[0].level, InstallationHealthLevel::Warn);
        assert!(findings[0]
            .sentence
            .contains("reached OneUptime as ingress. The dashboard still opens"));
        assert_eq!(
            findings[1].sentence,
            "A proxy in front of OneUptime does not pass WebSocket connections on: it answered a WebSocket request for /realtime/ at https://oneuptime.example.com with HTTP 403. Live updates fall back to long-polling, which is slower and needs each page's requests to reach the same App server."
        );
        // No proxy named: the fix that names the usual ones.
        assert!(findings[1]
            .fix_sentence
            .as_deref()
            .unwrap_or_default()
            .starts_with(
                "Have the proxy pass on the Upgrade and Connection headers for /realtime/"
            ));
        assert_eq!(findings[2].level, InstallationHealthLevel::Warn);
        assert!(findings[2].sentence.contains("a request of 50\u{a0}MB"));
    }

    /// On the standalone quickstart, OTLP over gRPC's fix opens its port first; a
    /// proxy its words do not name reads the full install's.
    #[test]
    fn the_quickstart_reads_its_own_fix_where_it_has_one() {
        assert!(proxy_fix(
            ProxyFixKind::Grpc,
            None,
            InstallKind::DockerComposeQuickstart
        )
        .starts_with(
            "If exporters send OTLP over gRPC to this address, open OneUptime's port 4317"
        ));
        assert!(proxy_fix(
            ProxyFixKind::Grpc,
            Some(AddressCheckProxy::Caddy),
            InstallKind::DockerComposeQuickstart
        )
        .starts_with("Open OneUptime's port 4317 with ONEUPTIME_OTLP_GRPC_PORT"));
        assert_eq!(
            proxy_fix(
                ProxyFixKind::Grpc,
                Some(AddressCheckProxy::Cloudflare),
                InstallKind::DockerComposeQuickstart
            ),
            "In the Cloudflare dashboard, turn on gRPC under Network for this address's zone."
        );
        // ingress-nginx's request size on the quickstart: the words that name the usual ones.
        assert!(proxy_fix(
            ProxyFixKind::RequestSize,
            Some(AddressCheckProxy::IngressNginx),
            InstallKind::DockerComposeQuickstart
        )
        .starts_with("Raise the proxy's limit on request bodies to 50 MB"));
        assert!(proxy_fix(
            ProxyFixKind::RequestSize,
            Some(AddressCheckProxy::IngressNginx),
            InstallKind::Kubernetes
        )
        .starts_with("Set the annotation nginx.ingress.kubernetes.io/proxy-body-size: 50m"));
    }

    #[test]
    fn a_step_that_passed_or_was_not_checked_is_no_finding() {
        let checked = result(
            Some("nginx"),
            vec![
                json!({"step": "host", "outcome": "ok", "value": "oneuptime.example.com"}),
                json!({"step": "websocket", "outcome": "not-checked", "reason": "timed-out"}),
                json!({"step": "grpc", "outcome": "ok", "status": 200}),
                json!({"step": "hsts", "outcome": "info"}),
            ],
        );
        assert!(address_check_findings(Some(&checked), InstallKind::DockerCompose).is_empty());
        assert!(address_check_findings(None, InstallKind::DockerCompose).is_empty());
        assert!(finding_of(Some(&checked), AddressCheckStep::Host, InstallKind::Unknown).is_none());
        let _ = AddressCheckStepResult::of(AddressCheckStep::Dns, AddressCheckOutcome::Ok);
    }

    #[test]
    fn a_size_is_said_in_megabytes_on_one_line() {
        assert_eq!(describe_bytes(Some(5_000_000)), "5\u{a0}MB");
        assert_eq!(describe_bytes(Some(50_000_000)), "50\u{a0}MB");
        assert_eq!(describe_bytes(Some(1_500_000)), "1.5\u{a0}MB");
        assert_eq!(describe_bytes(None), "0\u{a0}MB");
    }
}
