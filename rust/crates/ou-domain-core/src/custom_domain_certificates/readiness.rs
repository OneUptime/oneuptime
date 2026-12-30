//! Whether this self-hosted server can serve a custom domain at all, checked before anybody
//! changes their DNS (Node's `CustomDomainServerReadiness`).
//!
//! The Custom Domains page shows what is missing and where it is set: the address CNAME records
//! point to ([`ReadinessCheckId::TargetSet`]), that it resolves, that a request to it on port 80
//! reaches this OneUptime, that it takes connections on port 443, and whether this server
//! issues free certificates (a warning, not a failure: without them, a custom domain's HTTPS is
//! the operator's own proxy's).
//!
//! Port 80 is checked with a request only this installation answers (the readiness address of
//! the status page API, sent a proof this installation signed), so a proxy that answers the
//! target itself is told apart from this OneUptime. The answer is kept for a few minutes: the
//! page asks whenever it opens, and each answer costs requests out of the server.

use super::reach::{is_success, DnsLookup, DomainReach};
use crate::custom_domains::normalize_dns_name;
use crate::state::CustomDomainKind;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_http_kit::connect_to_one_of;
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long an answer is kept (`CACHE_IN_MS`).
pub const KEPT_FOR: Duration = Duration::from_secs(5 * 60);
/// How long a connection to port 443 may take (`CONNECT_TIMEOUT_IN_MS`).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How many targets' answers are kept: one per kind of custom domain (`MAX_CACHED_TARGETS`).
const MAX_KEPT: usize = 8;
/// The path, after the host, that answers a proof (`PROOF_PATH`).
pub const PROOF_PATH: &str = "/status-page-api/custom-domain-readiness/";
/// How many of the target's addresses the answer names.
const MAX_ADDRESSES: usize = 4;

/// What is checked (`CustomDomainReadinessCheckId`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ReadinessCheckId {
    /// The address CNAME records point to is set.
    TargetSet,
    /// That address resolves in DNS.
    TargetResolves,
    /// A request to it on port 80 reaches this OneUptime.
    Port80,
    /// It accepts connections on port 443.
    Port443,
    /// This server issues free certificates.
    FreeCertificates,
}

/// How a check ended (`CustomDomainReadinessOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ReadinessOutcome {
    /// Nothing to do.
    Pass,
    /// Custom domains cannot work until it is fixed.
    Fail,
    /// They work, with something the operator should know.
    Warn,
}

/// Why a check failed, where it can fail in more than one way (`CustomDomainReadinessReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ReadinessReason {
    /// Nothing answered on port 80.
    NoAnswer,
    /// Something answered that is not this OneUptime.
    NotThisServer,
}

/// One check's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReadinessCheck {
    /// What was checked.
    pub id: ReadinessCheckId,
    /// How it ended.
    pub outcome: ReadinessOutcome,
    /// What its sentence names: the target, a variable, addresses, a status.
    pub values: BTreeMap<&'static str, String>,
    /// Why it failed, where that can differ.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<ReadinessReason>,
}

impl ReadinessCheck {
    fn new<const N: usize>(
        id: ReadinessCheckId,
        outcome: ReadinessOutcome,
        values: [(&'static str, &str); N],
    ) -> Self {
        Self {
            id,
            outcome,
            values: values
                .into_iter()
                .map(|(name, value)| (name, value.to_string()))
                .collect(),
            reason: None,
        }
    }
}

/// What the `server-readiness` route answers (`CustomDomainServerReadinessResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerReadiness {
    /// The address CNAME records point to; empty when it is not set.
    pub target: String,
    /// What was checked: nothing on OneUptime Cloud, where there is nothing for a customer to
    /// set.
    pub checks: Vec<ReadinessCheck>,
    /// When, as an ISO date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<String>,
}

impl ServerReadiness {
    /// The answer on OneUptime Cloud.
    pub fn unchecked(target: &str) -> Self {
        Self {
            target: target.to_string(),
            checks: Vec::new(),
            checked_at: None,
        }
    }
}

/// Whether a host accepts a TCP connection on a port.
#[async_trait]
pub trait PortCheck: Send + Sync + fmt::Debug {
    /// Whether it does, within [`CONNECT_TIMEOUT`].
    async fn can_connect(&self, host: &str, port: u16) -> bool;
}

/// The server's own connections.
#[derive(Debug, Clone, Copy, Default)]
pub struct LivePorts;

#[async_trait]
impl PortCheck for LivePorts {
    async fn can_connect(&self, host: &str, port: u16) -> bool {
        let connecting = async {
            let found = tokio::net::lookup_host((host, port)).await?;
            connect_to_one_of(&found.collect::<Vec<_>>()).await
        };
        matches!(
            tokio::time::timeout(CONNECT_TIMEOUT, connecting).await,
            Ok(Ok(_))
        )
    }
}

/// Makes a proof only this installation answers, at a moment.
pub type CreateProof = Arc<dyn Fn(DateTime<Utc>) -> String + Send + Sync>;

/// An answer, and when it was read.
#[derive(Debug)]
struct Kept {
    read_at: Instant,
    answer: ServerReadiness,
}

/// The check, and the answers it keeps.
pub struct CustomDomainServerReadiness {
    reach: Arc<dyn DomainReach>,
    dns: Arc<dyn DnsLookup>,
    ports: Arc<dyn PortCheck>,
    create_proof: CreateProof,
    issues_free_certificates: bool,
    /// By target, and the variable that sets it.
    kept: Mutex<HashMap<(String, &'static str), Kept>>,
}

impl fmt::Debug for CustomDomainServerReadiness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomDomainServerReadiness")
            .field("reach", &self.reach)
            .field("issues_free_certificates", &self.issues_free_certificates)
            .finish_non_exhaustive()
    }
}

impl CustomDomainServerReadiness {
    /// The check, over the server's requests, DNS and connections, with the proofs
    /// `create_proof` makes; `issues_free_certificates` as the installation is set up.
    pub fn new(
        reach: Arc<dyn DomainReach>,
        dns: Arc<dyn DnsLookup>,
        ports: Arc<dyn PortCheck>,
        create_proof: CreateProof,
        issues_free_certificates: bool,
    ) -> Self {
        Self {
            reach,
            dns,
            ports,
            create_proof,
            issues_free_certificates,
            kept: Mutex::new(HashMap::new()),
        }
    }

    /// What domains of `kind`, whose CNAME records point at `target`, still need here: the
    /// answer kept for the target, or a new one.
    pub async fn check(&self, kind: CustomDomainKind, target: &str) -> ServerReadiness {
        let target = normalize_dns_name(target);
        let key = (target.clone(), kind.cname_env_var());
        if let Some(kept) = self.kept.lock().get(&key) {
            if kept.read_at.elapsed() < KEPT_FOR {
                return kept.answer.clone();
            }
        }
        let answer = ServerReadiness {
            checks: self.run_checks(kind, &target).await,
            checked_at: Some(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
            target,
        };
        let mut kept = self.kept.lock();
        if kept.len() >= MAX_KEPT {
            kept.clear();
        }
        kept.insert(
            key,
            Kept {
                read_at: Instant::now(),
                answer: answer.clone(),
            },
        );
        answer
    }

    async fn run_checks(&self, kind: CustomDomainKind, target: &str) -> Vec<ReadinessCheck> {
        use ReadinessCheckId as Id;
        use ReadinessOutcome as Outcome;
        let free_certificates = ReadinessCheck::new(
            Id::FreeCertificates,
            if self.issues_free_certificates {
                Outcome::Pass
            } else {
                Outcome::Warn
            },
            [],
        );
        let variable = kind.cname_env_var();
        if target.is_empty() {
            let not_set = ReadinessCheck::new(
                Id::TargetSet,
                Outcome::Fail,
                [
                    ("variable", variable),
                    ("helmValue", kind.cname_helm_value()),
                ],
            );
            return vec![not_set, free_certificates];
        }
        let mut checks = vec![ReadinessCheck::new(
            Id::TargetSet,
            Outcome::Pass,
            [("target", target), ("variable", variable)],
        )];
        let addresses = self.dns.resolve_addresses(target).await.values;
        if addresses.is_empty() {
            checks.push(ReadinessCheck::new(
                Id::TargetResolves,
                Outcome::Fail,
                [("target", target)],
            ));
            checks.push(free_certificates);
            return checks;
        }
        let named: Vec<String> = addresses.into_iter().take(MAX_ADDRESSES).collect();
        checks.push(ReadinessCheck::new(
            Id::TargetResolves,
            Outcome::Pass,
            [("target", target), ("addresses", &named.join(", "))],
        ));
        let proof = (self.create_proof)(Utc::now());
        let url = format!("http://{target}{PROOF_PATH}{proof}");
        let (port_80, port_443) = tokio::join!(
            self.reach.get(&url, "Custom domain readiness"),
            self.ports.can_connect(target, 443)
        );
        checks.push(match port_80 {
            Ok(status) if is_success(status) => {
                ReadinessCheck::new(Id::Port80, Outcome::Pass, [("target", target)])
            }
            Ok(status) if status > 0 => ReadinessCheck {
                reason: Some(ReadinessReason::NotThisServer),
                ..ReadinessCheck::new(
                    Id::Port80,
                    Outcome::Fail,
                    [("target", target), ("status", &status.to_string())],
                )
            },
            answer => {
                if let Err(err) = answer {
                    tracing::debug!(domain = %target, "Custom domain readiness: {target} got no answer: {err}");
                }
                ReadinessCheck {
                    reason: Some(ReadinessReason::NoAnswer),
                    ..ReadinessCheck::new(Id::Port80, Outcome::Fail, [("target", target)])
                }
            }
        });
        checks.push(ReadinessCheck::new(
            Id::Port443,
            if port_443 {
                Outcome::Pass
            } else {
                Outcome::Fail
            },
            [("target", target)],
        ));
        checks.push(free_certificates);
        checks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_domains::DnsLookupAnswer;
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A target at `addresses`, answering its proof as `port_80` says and open on 443 or not.
    #[derive(Debug)]
    struct Target {
        addresses: Vec<String>,
        port_80: Result<u16, String>,
        port_443: bool,
        asked: Mutex<Vec<String>>,
        looked_up: AtomicUsize,
    }

    #[async_trait]
    impl DomainReach for Target {
        async fn get(&self, url: &str, _label: &str) -> Result<u16, String> {
            self.asked.lock().push(url.to_string());
            self.port_80.clone()
        }
    }

    #[async_trait]
    impl DnsLookup for Target {
        async fn resolve_cname(&self, _name: &str) -> DnsLookupAnswer {
            DnsLookupAnswer {
                values: Vec::new(),
                failure: None,
                error_code: None,
            }
        }

        async fn resolve_addresses(&self, _name: &str) -> DnsLookupAnswer {
            self.looked_up.fetch_add(1, Ordering::SeqCst);
            DnsLookupAnswer {
                values: self.addresses.clone(),
                failure: None,
                error_code: None,
            }
        }
    }

    #[async_trait]
    impl PortCheck for Target {
        async fn can_connect(&self, _host: &str, port: u16) -> bool {
            port == 443 && self.port_443
        }
    }

    fn target(addresses: &[&str], port_80: Result<u16, String>, port_443: bool) -> Arc<Target> {
        Arc::new(Target {
            addresses: addresses.iter().map(ToString::to_string).collect(),
            port_80,
            port_443,
            asked: Mutex::new(Vec::new()),
            looked_up: AtomicUsize::new(0),
        })
    }

    fn readiness(of: &Arc<Target>, free: bool) -> CustomDomainServerReadiness {
        CustomDomainServerReadiness::new(
            Arc::clone(of) as Arc<dyn DomainReach>,
            Arc::clone(of) as Arc<dyn DnsLookup>,
            Arc::clone(of) as Arc<dyn PortCheck>,
            Arc::new(|_| "nonce.signature".to_string()),
            free,
        )
    }

    async fn answered(
        of: &Arc<Target>,
        free: bool,
        name: &str,
    ) -> Result<Value, serde_json::Error> {
        let answer = readiness(of, free)
            .check(CustomDomainKind::Dashboard, name)
            .await;
        let mut json = serde_json::to_value(answer)?;
        if let Some(object) = json.as_object_mut() {
            object.remove("checkedAt");
        }
        Ok(json)
    }

    #[tokio::test]
    async fn a_server_ready_for_custom_domains_passes_every_check_and_is_asked_once(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ready = target(&["203.0.113.7", "2001:db8::7"], Ok(200), true);
        let checks = readiness(&ready, true);
        let answer = checks
            .check(CustomDomainKind::Dashboard, "Dashboards.Example.com.")
            .await;
        assert!(answer.checked_at.is_some());
        let mut json = serde_json::to_value(&answer)?;
        json.as_object_mut().ok_or("no object")?.remove("checkedAt");
        let name = "dashboards.example.com";
        assert_eq!(
            json,
            json!({
                "target": name,
                "checks": [
                    { "id": "TargetSet", "outcome": "Pass", "values": { "target": name, "variable": "DASHBOARD_CNAME_RECORD" } },
                    { "id": "TargetResolves", "outcome": "Pass", "values": { "target": name, "addresses": "203.0.113.7, 2001:db8::7" } },
                    { "id": "Port80", "outcome": "Pass", "values": { "target": name } },
                    { "id": "Port443", "outcome": "Pass", "values": { "target": name } },
                    { "id": "FreeCertificates", "outcome": "Pass", "values": {} },
                ],
            })
        );
        // The request only this installation answers.
        assert_eq!(
            *ready.asked.lock(),
            vec!["http://dashboards.example.com/status-page-api/custom-domain-readiness/nonce.signature"]
        );
        // Asked again within five minutes: the answer it keeps.
        assert_eq!(
            checks
                .check(CustomDomainKind::Dashboard, "dashboards.example.com")
                .await,
            answer
        );
        assert_eq!(ready.asked.lock().len(), 1);
        // Another kind's setting is another answer.
        checks
            .check(CustomDomainKind::StatusPage, "dashboards.example.com")
            .await;
        assert_eq!(ready.asked.lock().len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn what_is_missing_is_named_with_where_it_is_set() -> Result<(), serde_json::Error> {
        // Not set: what sets it, and nothing looked up.
        let nothing = target(&[], Err("no answer".to_string()), false);
        assert_eq!(
            answered(&nothing, false, "").await?,
            json!({
                "target": "",
                "checks": [
                    { "id": "TargetSet", "outcome": "Fail", "values": { "variable": "DASHBOARD_CNAME_RECORD", "helmValue": "dashboard.cnameRecord" } },
                    { "id": "FreeCertificates", "outcome": "Warn", "values": {} },
                ],
            })
        );
        assert_eq!(nothing.looked_up.load(Ordering::SeqCst), 0);
        // Set, and in no DNS.
        assert_eq!(
            answered(&nothing, true, "d.example.com").await?["checks"][1],
            json!({ "id": "TargetResolves", "outcome": "Fail", "values": { "target": "d.example.com" } })
        );
        assert!(nothing.asked.lock().is_empty());
        // A proxy that answers for itself, closed on 443.
        let proxied = target(&["203.0.113.7"], Ok(404), false);
        let json = answered(&proxied, true, "d.example.com").await?;
        assert_eq!(
            json["checks"][2],
            json!({ "id": "Port80", "outcome": "Fail", "values": { "target": "d.example.com", "status": "404" }, "reason": "NotThisServer" })
        );
        assert_eq!(
            json["checks"][3],
            json!({ "id": "Port443", "outcome": "Fail", "values": { "target": "d.example.com" } })
        );
        // Nothing on port 80.
        let closed = target(&["203.0.113.7"], Err("refused".to_string()), true);
        assert_eq!(
            answered(&closed, true, "d.example.com").await?["checks"][2],
            json!({ "id": "Port80", "outcome": "Fail", "values": { "target": "d.example.com" }, "reason": "NoAnswer" })
        );
        Ok(())
    }

    #[tokio::test]
    async fn live_ports_checks_real_local_listener_and_closed_port(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let port = ou_runtime::testing::port_of_its_own()?;
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
        assert!(LivePorts.can_connect("127.0.0.1", port).await);
        drop(listener);
        assert!(!LivePorts.can_connect("127.0.0.1", port).await);

        let fake = target(&[], Err("none".to_string()), true);
        let checks = CustomDomainServerReadiness::new(
            Arc::clone(&fake) as Arc<dyn DomainReach>,
            Arc::clone(&fake) as Arc<dyn DnsLookup>,
            Arc::new(LivePorts),
            Arc::new(|_| "proof".to_string()),
            true,
        );
        assert!(format!("{checks:?}").contains("issues_free_certificates: true"));
        Ok(())
    }
}
