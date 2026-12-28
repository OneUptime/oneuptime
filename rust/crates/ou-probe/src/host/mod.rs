//! Native Rust agentless host collector covering SSH (Linux, FreeBSD, OpenBSD), WinRM/WMI
//! (Windows over NTLMv2 or Basic), SNMP (v2c/v3 HOST-RESOURCES-MIB + UCD-SNMP-MIB +
//! IF-MIB), and Redfish (bare-metal BMCs), matching `packages/Probe/Jobs/Host/FetchHostWork.ts`
//! and `packages/Probe/Utils/Host/*` at `9d77202ce4e`.

mod bsd;
pub mod ntlm;
pub mod otlp;
pub mod redfish;
pub mod snmp;
pub mod ssh;
pub mod tls;
pub mod types;
mod unread;
pub mod winrm;

#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod machines_tests;
#[cfg(test)]
mod shell_tests;

pub use types::{
    parse_collection_job, parse_connection_test_job, HostCollectionCredentials,
    HostCollectionErrorCode, HostCollectionJob, HostCollectionOptions, HostCollectionProtocol,
    HostCollectionReport, HostCollectionSummary, HostConnectionTestJob, HostConnectionTestReport,
    HostCredentialAuthMethod, HostIdentityFingerprint, HostPresentedIdentity,
    HostPresentedIdentityKind, HOST_COLLECTION_MAX_PAYLOAD_BYTES,
    HOST_PROBE_COLLECTION_CONCURRENCY, HOST_PROBE_TEST_BATCH_SIZE,
    HOST_PROBE_WORK_POLL_INTERVAL_IN_SECONDS,
};

use crate::host::redfish::{collect_redfish_host, test_redfish_host};
use crate::host::snmp::{
    collect_snmp_host, test_snmp_host, LiveSnmpHostClient, SnmpHostCache, SnmpHostClient,
};
use crate::host::ssh::{
    collect_ssh_host, test_ssh_host, LiveSshCommandExecutor, SshCommandExecutor, SshHostCache,
};
use crate::host::tls::{
    resolve_pinned_addresses, HostHttpClient, HostTransportError, LiveHostHttpClient,
};
use crate::host::winrm::{collect_winrm_host, test_winrm_host};
use crate::trusted_ca::TrustedCas;
use chrono::{DateTime, SecondsFormat, Utc};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// Async HTTP client factory future for WinRM / Redfish.
pub type HostHttpClientFuture =
    Pin<Box<dyn Future<Output = Result<Arc<dyn HostHttpClient>, HostTransportError>> + Send>>;

/// HTTP client factory closure for WinRM / Redfish.
pub type HostHttpClientFactory =
    Arc<dyn Fn(&str, u16, bool, Option<&str>) -> HostHttpClientFuture + Send + Sync>;

/// Async SNMP client factory future.
pub type SnmpHostClientFuture =
    Pin<Box<dyn Future<Output = Result<Arc<dyn SnmpHostClient>, (String, bool)>> + Send>>;

/// SNMP client factory closure.
pub type SnmpHostClientFactory =
    Arc<dyn Fn(&str, u16, &HostCollectionCredentials) -> SnmpHostClientFuture + Send + Sync>;

/// Shared in-memory delta caches across polls of the same probe process.
#[derive(Debug, Default, Clone)]
pub struct HostCollectorState {
    /// Bounded SSH CPU/counter sample cache.
    pub ssh_cache: SshHostCache,
    /// Bounded SNMP CPU/counter sample cache.
    pub snmp_cache: SnmpHostCache,
}

impl HostCollectorState {
    /// Clears all cached SSH and SNMP host samples.
    pub fn reset(&self) {
        self.ssh_cache.clear();
        self.snmp_cache.clear();
    }
}

/// Injectable protocol transport dependencies for [`HostCollectorRouter`].
pub struct HostCollectorDeps {
    /// Factory for WinRM and Redfish HTTP/HTTPS keep-alive clients.
    pub create_http_client: HostHttpClientFactory,
    /// SSH read-only command executor.
    pub ssh_executor: Arc<dyn SshCommandExecutor>,
    /// Factory for SNMPv2c/v3 host clients.
    pub create_snmp_client: SnmpHostClientFactory,
    /// Wall-clock source.
    pub now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    /// Maximum uncompressed JSON bytes for `resourceMetrics`.
    pub max_payload_bytes: usize,
}

impl std::fmt::Debug for HostCollectorDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostCollectorDeps")
            .field("ssh_executor", &self.ssh_executor)
            .field("max_payload_bytes", &self.max_payload_bytes)
            .finish()
    }
}

impl HostCollectorDeps {
    /// Production dependencies using real SSRF-checked TLS, `russh`, and native SNMP.
    pub fn production(trusted_cas: TrustedCas) -> Self {
        Self {
            create_http_client: Arc::new(move |address, port, use_tls, trusted_fp| {
                let addr = address.to_string();
                let fp = trusted_fp.map(ToString::to_string);
                let cas = trusted_cas.clone();
                Box::pin(async move {
                    let pinned = resolve_pinned_addresses(&addr, port).await?;
                    Ok(Arc::new(LiveHostHttpClient::new(
                        addr, port, use_tls, pinned, fp, cas,
                    )) as Arc<dyn HostHttpClient>)
                })
            }),
            ssh_executor: Arc::new(LiveSshCommandExecutor::new()),
            create_snmp_client: Arc::new(|address, port, creds| {
                let addr = address.to_string();
                let creds = creds.clone();
                Box::pin(async move {
                    let client = LiveSnmpHostClient::connect(&addr, port, &creds).await?;
                    Ok(Arc::new(client) as Arc<dyn SnmpHostClient>)
                })
            }),
            now: Arc::new(Utc::now),
            max_payload_bytes: HOST_COLLECTION_MAX_PAYLOAD_BYTES,
        }
    }
}

/// Dispatches agentless host collection and connection-test jobs to SSH, WinRM,
/// SNMP, or Redfish collectors (`HostCollectorRouter`).
#[derive(Debug, Clone, Copy)]
pub struct HostCollectorRouter;

impl HostCollectorRouter {
    /// Collects one host using production dependencies.
    pub async fn collect(
        job: &HostCollectionJob,
        state: &HostCollectorState,
        trusted_cas: TrustedCas,
    ) -> HostCollectionReport {
        let deps = HostCollectorDeps::production(trusted_cas);
        Self::collect_with_deps(job, state, &deps).await
    }

    /// Collects one host using explicit injectable dependencies, enforcing
    /// `HOST_COLLECTION_MAX_PAYLOAD_BYTES` on the serialized `resourceMetrics`.
    pub async fn collect_with_deps(
        job: &HostCollectionJob,
        state: &HostCollectorState,
        deps: &HostCollectorDeps,
    ) -> HostCollectionReport {
        let now_fn = deps.now.as_ref();
        let report = match job.protocol {
            Some(HostCollectionProtocol::Ssh) => {
                collect_ssh_host(job, &state.ssh_cache, now_fn, deps.ssh_executor.as_ref()).await
            }
            Some(HostCollectionProtocol::WinRm) => {
                let factory = Arc::clone(&deps.create_http_client);
                collect_winrm_host(job, now_fn, |addr, port, use_tls, fp| {
                    (factory)(addr, port, use_tls, fp)
                })
                .await
            }
            Some(HostCollectionProtocol::Snmp) => {
                let factory = Arc::clone(&deps.create_snmp_client);
                collect_snmp_host(job, &state.snmp_cache, now_fn, |addr, port, creds| {
                    (factory)(addr, port, creds)
                })
                .await
            }
            Some(HostCollectionProtocol::Redfish) => {
                let factory = Arc::clone(&deps.create_http_client);
                collect_redfish_host(job, now_fn, |addr, port, use_tls, fp| {
                    (factory)(addr, port, use_tls, fp)
                })
                .await
            }
            None => HostCollectionReport {
                host_id: job.host_id.clone(),
                settings_version: job.settings_version,
                succeeded: false,
                collected_at: now_fn().to_rfc3339_opts(SecondsFormat::Millis, true),
                duration_ms: 0,
                resource_metrics: None,
                summary: None,
                error_code: Some(HostCollectionErrorCode::ProtocolError),
                error_message: Some(format!(
                    "This probe does not support the {} host collection protocol yet. Upgrade the probe to the latest version.",
                    job.raw_protocol
                )),
                presented_identity: None,
            },
        };

        enforce_payload_limit(report, deps.max_payload_bytes)
    }

    /// Tests one host connection using production dependencies.
    pub async fn test(
        job: &HostConnectionTestJob,
        trusted_cas: TrustedCas,
    ) -> HostConnectionTestReport {
        let deps = HostCollectorDeps::production(trusted_cas);
        Self::test_with_deps(job, &deps).await
    }

    /// Tests one host connection using explicit injectable dependencies.
    pub async fn test_with_deps(
        job: &HostConnectionTestJob,
        deps: &HostCollectorDeps,
    ) -> HostConnectionTestReport {
        let now_fn = deps.now.as_ref();
        match job.protocol {
            Some(HostCollectionProtocol::Ssh) => {
                test_ssh_host(job, now_fn, deps.ssh_executor.as_ref()).await
            }
            Some(HostCollectionProtocol::WinRm) => {
                let factory = Arc::clone(&deps.create_http_client);
                test_winrm_host(job, now_fn, |addr, port, use_tls, fp| {
                    (factory)(addr, port, use_tls, fp)
                })
                .await
            }
            Some(HostCollectionProtocol::Snmp) => {
                let factory = Arc::clone(&deps.create_snmp_client);
                test_snmp_host(job, now_fn, |addr, port, creds| {
                    (factory)(addr, port, creds)
                })
                .await
            }
            Some(HostCollectionProtocol::Redfish) => {
                let factory = Arc::clone(&deps.create_http_client);
                test_redfish_host(job, now_fn, |addr, port, use_tls, fp| {
                    (factory)(addr, port, use_tls, fp)
                })
                .await
            }
            None => HostConnectionTestReport {
                host_connection_test_id: job.host_connection_test_id.clone(),
                succeeded: false,
                duration_ms: 0,
                summary: None,
                error_code: Some(HostCollectionErrorCode::ProtocolError),
                error_message: Some(format!(
                    "This probe does not support the {} host collection protocol yet. Upgrade the probe to the latest version.",
                    job.raw_protocol
                )),
                presented_identity: None,
            },
        }
    }
}

/// Enforces `HOST_COLLECTION_MAX_PAYLOAD_BYTES` on serialized `resourceMetrics`
/// (`postHostCollectionReport` in `FetchHostWork.ts`).
pub fn enforce_payload_limit(
    report: HostCollectionReport,
    max_payload_bytes: usize,
) -> HostCollectionReport {
    if report.succeeded {
        if let Some(ref rm) = report.resource_metrics {
            if !rm.is_empty() {
                if let Ok(serialized) = serde_json::to_vec(rm) {
                    if serialized.len() > max_payload_bytes {
                        return HostCollectionReport {
                            host_id: report.host_id,
                            settings_version: report.settings_version,
                            succeeded: false,
                            collected_at: report.collected_at,
                            duration_ms: report.duration_ms,
                            resource_metrics: None,
                            summary: None,
                            error_code: Some(HostCollectionErrorCode::PayloadTooLarge),
                            error_message: Some(format!(
                                "Host metrics payload ({} bytes) exceeded the maximum allowed size ({max_payload_bytes} bytes).",
                                serialized.len()
                            )),
                            presented_identity: None,
                        };
                    }
                }
            }
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::ntlm::parse_ntlm_type2_headers;
    use crate::host::ssh::extract_ssh_host_key_identity;
    use crate::host::tls::{HostHttpRequest, HostHttpResponse};
    use crate::host::types::bytes_to_hex_colon;
    use crate::monitors::snmp::{SnmpValue, SnmpVarbind};
    use crate::test_support::self_signed_localhost_leaf;
    use async_trait::async_trait;
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::{Json, Router};
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use http_body_util::BodyExt;
    use hyper::server::conn::http1;
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use russh::keys::ssh_key::private::Ed25519Keypair;
    use russh::keys::PrivateKey;
    use russh::server::{
        Auth, ChannelOpenHandle, Config as SshServerConfig, Handler, Msg, PublicKeyOffer, Session,
        VerifiedPublicKey,
    };
    use russh::{Channel, ChannelId};
    use rustls_pki_types::CertificateDer;
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::net::TcpListener;
    use tower::ServiceExt;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    const SAMPLE_SSH_OUTPUT: &str = "\
===ONEUPTIME_SECTION:UNAME===
Linux
x86_64
6.6.0
===ONEUPTIME_SECTION:HOSTNAME===
ssh-host-01
===ONEUPTIME_SECTION:IPS===
10.0.5.10
===ONEUPTIME_SECTION:OS_RELEASE===
PRETTY_NAME=\"Debian 12\"
VERSION_ID=\"12\"
===ONEUPTIME_SECTION:NPROC===
2
===ONEUPTIME_SECTION:PROC_STAT===
cpu  100 0 50 350 0 0 0 0
===ONEUPTIME_SECTION:PROC_MEMINFO===
MemTotal:       4000000 kB
MemFree:        1000000 kB
Buffers:         500000 kB
Cached:          500000 kB
===ONEUPTIME_SECTION:PROC_LOADAVG===
0.50 0.40 0.30 1/100 42
===ONEUPTIME_SECTION:PROC_UPTIME===
1234.5 2000.0
===ONEUPTIME_SECTION:DF_BYTES===
Filesystem Type 1B-blocks Used Available Capacity Mounted on
/dev/vda1 ext4 50000000000 10000000000 40000000000 20% /
===ONEUPTIME_SECTION:SYSTEMD_UNITS===
sshd.service loaded active running OpenBSD Secure Shell server
";

    struct FakeSshServerHandler {
        expected_password: String,
        expected_pubkey: russh::keys::PublicKey,
        auth_attempts: Arc<AtomicUsize>,
    }

    impl Handler for FakeSshServerHandler {
        type Error = russh::Error;

        async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
            self.auth_attempts.fetch_add(1, Ordering::SeqCst);
            if user == "monitor" && password == self.expected_password {
                Ok(Auth::Accept)
            } else {
                Ok(Auth::reject())
            }
        }

        async fn auth_publickey_offered(
            &mut self,
            user: &str,
            public_key: PublicKeyOffer<'_>,
        ) -> Result<Auth, Self::Error> {
            if user == "monitor" && public_key.public_key == &self.expected_pubkey {
                Ok(Auth::Accept)
            } else {
                Ok(Auth::reject())
            }
        }

        async fn auth_publickey(
            &mut self,
            user: &str,
            public_key: VerifiedPublicKey<'_>,
        ) -> Result<Auth, Self::Error> {
            self.auth_attempts.fetch_add(1, Ordering::SeqCst);
            if user == "monitor" && public_key.public_key == &self.expected_pubkey {
                Ok(Auth::Accept)
            } else {
                Ok(Auth::reject())
            }
        }

        async fn channel_open_session(
            &mut self,
            _channel: Channel<Msg>,
            reply: ChannelOpenHandle,
            _session: &mut Session,
        ) -> Result<(), Self::Error> {
            reply.accept().await;
            Ok(())
        }

        async fn exec_request(
            &mut self,
            channel: ChannelId,
            _data: &[u8],
            session: &mut Session,
        ) -> Result<(), Self::Error> {
            let _ = session.channel_success(channel);
            let _ = session.data(channel, SAMPLE_SSH_OUTPUT.as_bytes());
            let _ = session.eof(channel);
            let _ = session.exit_status_request(channel, 0);
            let _ = session.close(channel);
            Ok(())
        }
    }

    #[tokio::test]
    async fn real_russh_server_verifies_tofu_host_keys_before_auth_and_collects_otlp_metrics(
    ) -> TestResult {
        let host_key = PrivateKey::from(Ed25519Keypair::from_seed(&[0x11u8; 32]));
        let host_key_bytes = host_key.public_key().to_bytes()?;
        let expected_identity = extract_ssh_host_key_identity(&host_key_bytes);

        let client_key = PrivateKey::from(Ed25519Keypair::from_seed(&[0x22u8; 32]));
        let client_pem = client_key.to_openssh(russh::keys::ssh_key::LineEnding::LF)?;
        let client_pub = client_key.public_key().clone();

        let auth_attempts = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();

        let server_cfg = Arc::new(SshServerConfig {
            keys: vec![host_key],
            ..SshServerConfig::default()
        });
        let auth_c = Arc::clone(&auth_attempts);
        let pub_c = client_pub.clone();
        let server_task = tokio::spawn(async move {
            for _ in 0..5 {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let cfg = Arc::clone(&server_cfg);
                let h = FakeSshServerHandler {
                    expected_password: "ssh-pass-secret".to_string(),
                    expected_pubkey: pub_c.clone(),
                    auth_attempts: Arc::clone(&auth_c),
                };
                tokio::spawn(async move {
                    let _ = russh::server::run_stream(cfg, stream, h).await;
                });
            }
        });

        let state = HostCollectorState::default();
        let deps = HostCollectorDeps {
            create_http_client: HostCollectorDeps::production(TrustedCas::default())
                .create_http_client,
            ssh_executor: Arc::new(LiveSshCommandExecutor::for_local_tests()),
            create_snmp_client: HostCollectorDeps::production(TrustedCas::default())
                .create_snmp_client,
            now: Arc::new(Utc::now),
            max_payload_bytes: HOST_COLLECTION_MAX_PAYLOAD_BYTES,
        };

        // 1. Untrusted host key -> fails with HostKeyUntrusted BEFORE sending any credentials!
        let mut job = HostCollectionJob {
            host_id: "host-ssh-1".to_string(),
            host_identifier: "ssh-host-01".to_string(),
            host_name: "SSH Host 01".to_string(),
            raw_protocol: "SSH".to_string(),
            protocol: Some(HostCollectionProtocol::Ssh),
            address: "127.0.0.1".to_string(),
            port,
            use_tls: false,
            credentials: HostCollectionCredentials {
                protocol: HostCollectionProtocol::Ssh,
                auth_method: HostCredentialAuthMethod::SshPassword,
                username: Some("monitor".to_string()),
                password: Some("ssh-pass-secret".to_string()),
                ssh_private_key: None,
                ssh_passphrase: None,
                win_rm_domain: None,
                snmp_community: None,
                snmp_v3_security_level: None,
                snmp_v3_auth_protocol: None,
                snmp_v3_auth_key: None,
                snmp_v3_priv_protocol: None,
                snmp_v3_priv_key: None,
            },
            trusted_identity_fingerprint: None,
            collection_interval_in_minutes: 1,
            options: HostCollectionOptions::default(),
            settings_version: 1,
        };

        let untrusted = HostCollectorRouter::collect_with_deps(&job, &state, &deps).await;
        assert!(!untrusted.succeeded);
        assert_eq!(
            untrusted.error_code,
            Some(HostCollectionErrorCode::HostKeyUntrusted)
        );
        assert_eq!(
            untrusted
                .presented_identity
                .as_ref()
                .map(|i| i.fingerprint256.as_str()),
            Some(expected_identity.fingerprint256.as_str())
        );
        assert_eq!(auth_attempts.load(Ordering::SeqCst), 0);

        // 2. Changed host key -> fails with HostKeyChanged BEFORE sending any credentials!
        job.trusted_identity_fingerprint = Some("00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF".to_string());
        let changed = HostCollectorRouter::collect_with_deps(&job, &state, &deps).await;
        assert!(!changed.succeeded);
        assert_eq!(
            changed.error_code,
            Some(HostCollectionErrorCode::HostKeyChanged)
        );
        assert_eq!(auth_attempts.load(Ordering::SeqCst), 0);

        // 3. Pinned key with wrong password -> single attempt -> AuthenticationFailed.
        job.trusted_identity_fingerprint = expected_identity.ssh_fingerprint.clone();
        job.credentials.password = Some("wrong-password".to_string());
        let bad_auth = HostCollectorRouter::collect_with_deps(&job, &state, &deps).await;
        assert!(!bad_auth.succeeded);
        assert_eq!(
            bad_auth.error_code,
            Some(HostCollectionErrorCode::AuthenticationFailed)
        );
        assert_eq!(auth_attempts.load(Ordering::SeqCst), 1);

        // 4. Pinned key with valid Ed25519 SSH private key -> succeeds & produces OTLP metrics!
        job.credentials.auth_method = HostCredentialAuthMethod::SshKey;
        job.credentials.password = None;
        job.credentials.ssh_private_key = Some(client_pem.to_string());
        let ok = HostCollectorRouter::collect_with_deps(&job, &state, &deps).await;
        assert!(
            ok.succeeded,
            "expected SSH key collection to succeed: {ok:?}"
        );
        assert!(ok.resource_metrics.as_ref().is_some_and(|m| m.len() >= 2));
        let summary = ok.summary.as_ref().ok_or("missing summary")?;
        assert_eq!(summary.hostname.as_deref(), Some("ssh-host-01"));
        assert_eq!(summary.service_count, Some(1));

        // 5. Connection test over password auth succeeds too.
        let test_job = HostConnectionTestJob {
            host_connection_test_id: "ht-ssh-1".to_string(),
            raw_protocol: "SSH".to_string(),
            protocol: Some(HostCollectionProtocol::Ssh),
            address: "127.0.0.1".to_string(),
            port,
            use_tls: false,
            credentials: HostCollectionCredentials {
                protocol: HostCollectionProtocol::Ssh,
                auth_method: HostCredentialAuthMethod::SshPassword,
                username: Some("monitor".to_string()),
                password: Some("ssh-pass-secret".to_string()),
                ssh_private_key: None,
                ssh_passphrase: None,
                win_rm_domain: None,
                snmp_community: None,
                snmp_v3_security_level: None,
                snmp_v3_auth_protocol: None,
                snmp_v3_auth_key: None,
                snmp_v3_priv_protocol: None,
                snmp_v3_priv_key: None,
            },
            trusted_identity_fingerprint: Some(expected_identity.fingerprint256),
        };
        let test_res = HostCollectorRouter::test_with_deps(&test_job, &deps).await;
        assert!(
            test_res.succeeded,
            "expected SSH test to succeed: {test_res:?}"
        );

        server_task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn winrm_ntlm_handshake_pagination_and_401_no_retry_match_node() -> TestResult {
        #[derive(Debug)]
        struct MockWinRmClient {
            authed: AtomicBool,
            reject_auth: AtomicBool,
            auth_requests: AtomicUsize,
        }

        fn make_type2_header() -> String {
            let mut msg = vec![0u8; 48];
            msg[0..8].copy_from_slice(b"NTLMSSP\0");
            msg[8..12].copy_from_slice(&2u32.to_le_bytes());
            msg[20..24].copy_from_slice(&0x0000_0001u32.to_le_bytes());
            msg[24..32].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
            format!("NTLM {}", STANDARD.encode(msg))
        }

        #[async_trait]
        impl HostHttpClient for MockWinRmClient {
            async fn request(
                &self,
                req: HostHttpRequest,
            ) -> Result<HostHttpResponse, HostTransportError> {
                let auth = req
                    .headers
                    .get("Authorization")
                    .cloned()
                    .unwrap_or_default();
                if !self.authed.load(Ordering::SeqCst) && auth.starts_with("NTLM ") {
                    let raw = STANDARD
                        .decode(auth.trim_start_matches("NTLM ").as_bytes())
                        .unwrap_or_default();
                    let msg_type = if raw.len() >= 12 {
                        u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]])
                    } else {
                        0
                    };
                    if msg_type == 1 {
                        let mut h = BTreeMap::new();
                        h.insert("www-authenticate".to_string(), vec![make_type2_header()]);
                        assert!(parse_ntlm_type2_headers(&h["www-authenticate"]).is_some());
                        return Ok(HostHttpResponse {
                            status_code: 401,
                            headers: h,
                            body: String::new(),
                        });
                    }
                    if msg_type == 3 {
                        self.auth_requests.fetch_add(1, Ordering::SeqCst);
                        if self.reject_auth.load(Ordering::SeqCst) {
                            return Ok(HostHttpResponse {
                                status_code: 401,
                                headers: BTreeMap::new(),
                                body: String::new(),
                            });
                        }
                        self.authed.store(true, Ordering::SeqCst);
                    }
                }
                let body = req.body.as_deref().unwrap_or("");
                if body.contains("Win32_OperatingSystem") {
                    return Ok(HostHttpResponse {
                        status_code: 200,
                        headers: BTreeMap::new(),
                        body: r#"<s:Envelope><s:Body><n:EnumerateResponse><w:Items><p:Win32_OperatingSystem><p:Caption>Windows Server 2022</p:Caption><p:Version>10.0.20348</p:Version><p:TotalVisibleMemorySize>8388608</p:TotalVisibleMemorySize><p:FreePhysicalMemory>4194304</p:FreePhysicalMemory><p:LastBootUpTime>20260101000000.000000+000</p:LastBootUpTime><p:LocalDateTime>20260101010000.000000+000</p:LocalDateTime><p:NumberOfProcesses>95</p:NumberOfProcesses><p:OSArchitecture>64-bit</p:OSArchitecture><p:CSName>WIN-SRV-01</p:CSName></p:Win32_OperatingSystem></w:Items><n:EndOfSequence/></n:EnumerateResponse></s:Body></s:Envelope>"#.to_string(),
                    });
                }
                if body.contains("Win32_Service") {
                    return Ok(HostHttpResponse {
                        status_code: 200,
                        headers: BTreeMap::new(),
                        body: r#"<s:Envelope><s:Body><n:EnumerateResponse><n:EnumerationContext>svc-page-2</n:EnumerationContext><w:Items><p:Win32_Service><p:Name>W32Time</p:Name><p:State>Running</p:State><p:StartMode>Auto</p:StartMode></p:Win32_Service></w:Items></n:EnumerateResponse></s:Body></s:Envelope>"#.to_string(),
                    });
                }
                if body.contains("svc-page-2") {
                    return Ok(HostHttpResponse {
                        status_code: 200,
                        headers: BTreeMap::new(),
                        body: r#"<s:Envelope><s:Body><n:PullResponse><w:Items><p:Win32_Service><p:Name>Spooler</p:Name><p:State>Stopped</p:State><p:StartMode>Disabled</p:StartMode></p:Win32_Service></w:Items><n:EndOfSequence/></n:PullResponse></s:Body></s:Envelope>"#.to_string(),
                    });
                }
                Ok(HostHttpResponse {
                    status_code: 200,
                    headers: BTreeMap::new(),
                    body: r#"<s:Envelope><s:Body><n:EnumerateResponse><w:Items></w:Items><n:EndOfSequence/></n:EnumerateResponse></s:Body></s:Envelope>"#.to_string(),
                })
            }
        }

        let mock = Arc::new(MockWinRmClient {
            authed: AtomicBool::new(false),
            reject_auth: AtomicBool::new(false),
            auth_requests: AtomicUsize::new(0),
        });
        let mock_dyn: Arc<dyn HostHttpClient> = mock.clone();
        let deps = HostCollectorDeps {
            create_http_client: Arc::new(move |_, _, _, _| {
                let c = Arc::clone(&mock_dyn);
                Box::pin(async move { Ok(c) })
            }),
            ssh_executor: Arc::new(LiveSshCommandExecutor::new()),
            create_snmp_client: HostCollectorDeps::production(TrustedCas::default())
                .create_snmp_client,
            now: Arc::new(Utc::now),
            max_payload_bytes: HOST_COLLECTION_MAX_PAYLOAD_BYTES,
        };

        let job = HostCollectionJob {
            host_id: "h-win-1".to_string(),
            host_identifier: "win-srv-01".to_string(),
            host_name: "WIN-SRV-01".to_string(),
            raw_protocol: "WinRM".to_string(),
            protocol: Some(HostCollectionProtocol::WinRm),
            address: "10.0.2.20".to_string(),
            port: 5986,
            use_tls: true,
            credentials: HostCollectionCredentials {
                protocol: HostCollectionProtocol::WinRm,
                auth_method: HostCredentialAuthMethod::WinRmNtlm,
                username: Some("CORP\\mon".to_string()),
                password: Some("WinSecret!".to_string()),
                ssh_private_key: None,
                ssh_passphrase: None,
                win_rm_domain: Some("CORP".to_string()),
                snmp_community: None,
                snmp_v3_security_level: None,
                snmp_v3_auth_protocol: None,
                snmp_v3_auth_key: None,
                snmp_v3_priv_protocol: None,
                snmp_v3_priv_key: None,
            },
            trusted_identity_fingerprint: None,
            collection_interval_in_minutes: 1,
            options: HostCollectionOptions::default(),
            settings_version: 2,
        };

        let state = HostCollectorState::default();
        let ok = HostCollectorRouter::collect_with_deps(&job, &state, &deps).await;
        assert!(ok.succeeded, "expected WinRM collection to succeed: {ok:?}");
        let summary = ok.summary.as_ref().ok_or("missing summary")?;
        assert_eq!(summary.hostname.as_deref(), Some("WIN-SRV-01"));
        assert_eq!(summary.service_count, Some(2)); // paginated Pull collected both services
        assert_eq!(mock.auth_requests.load(Ordering::SeqCst), 1);

        // Now test 401 rejection: single Type 3 attempt, zero retries!
        mock.authed.store(false, Ordering::SeqCst);
        mock.reject_auth.store(true, Ordering::SeqCst);
        mock.auth_requests.store(0, Ordering::SeqCst);
        let fail = HostCollectorRouter::collect_with_deps(&job, &state, &deps).await;
        assert!(!fail.succeeded);
        assert_eq!(
            fail.error_code,
            Some(HostCollectionErrorCode::AuthenticationFailed)
        );
        assert_eq!(mock.auth_requests.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn redfish_real_https_tls_pinning_and_hardware_metrics() -> TestResult {
        let (cert_der, key_der) = self_signed_localhost_leaf()?;
        let fp_hex = bytes_to_hex_colon(&Sha256::digest(&cert_der));

        let http_hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&http_hits);
        let router = Router::new()
            .route(
                "/redfish/v1/Systems",
                get({
                    let hits = Arc::clone(&hits_c);
                    move || {
                        let hits = Arc::clone(&hits);
                        async move {
                            hits.fetch_add(1, Ordering::SeqCst);
                            Json(json!({ "Members": [{ "@odata.id": "/redfish/v1/Systems/1" }] }))
                        }
                    }
                }),
            )
            .route(
                "/redfish/v1/Systems/1",
                get(|| async {
                    Json(json!({
                        "HostName": "bmc-node-1",
                        "Manufacturer": "Dell Inc.",
                        "Model": "PowerEdge R750",
                        "SerialNumber": "SN123",
                        "BiosVersion": "2.1.0",
                        "PowerState": "On",
                        "Status": { "State": "Enabled", "Health": "OK" },
                        "ProcessorSummary": { "LogicalProcessorCount": 64 },
                        "MemorySummary": { "TotalSystemMemoryGiB": 256 }
                    }))
                }),
            )
            .route(
                "/redfish/v1/Chassis",
                get(|| async {
                    Json(json!({ "Members": [{ "@odata.id": "/redfish/v1/Chassis/1" }] }))
                }),
            )
            .route(
                "/redfish/v1/Chassis/1",
                get(|| async {
                    Json(json!({
                        "Power": { "@odata.id": "/redfish/v1/Chassis/1/Power" },
                        "Thermal": { "@odata.id": "/redfish/v1/Chassis/1/Thermal" }
                    }))
                }),
            )
            .route(
                "/redfish/v1/Chassis/1/Power",
                get(|| async {
                    Json(json!({
                        "PowerControl": [{ "Name": "System Power", "PowerConsumedWatts": 320 }],
                        "PowerSupplies": [{ "Name": "PSU1", "Status": { "State": "Enabled", "Health": "OK" }, "PowerOutputWatts": 160 }]
                    }))
                }),
            )
            .route(
                "/redfish/v1/Chassis/1/Thermal",
                get(|| async {
                    Json(json!({
                        "Temperatures": [{ "Name": "Inlet", "ReadingCelsius": 24, "Status": { "State": "Enabled", "Health": "OK" } }],
                        "Fans": [{ "Name": "Fan1", "Reading": 4200, "ReadingUnits": "RPM", "Status": { "State": "Enabled", "Health": "Warning" } }]
                    }))
                }),
            );

        let tls_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(cert_der)], key_der)?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls_cfg));
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
        let port = listener.local_addr()?.port();

        let server_task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                let app = router.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let io = TokioIo::new(tls);
                    let svc = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                        let app = app.clone();
                        async move {
                            let (parts, body) = req.into_parts();
                            let bytes = body
                                .collect()
                                .await
                                .map(|c| c.to_bytes())
                                .unwrap_or_default();
                            let axum_req = axum::http::Request::from_parts(
                                parts,
                                axum::body::Body::from(bytes),
                            );
                            let resp = app.oneshot(axum_req).await.unwrap_or_else(|_| {
                                axum::response::Response::builder()
                                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                                    .body(axum::body::Body::empty())
                                    .unwrap_or_default()
                            });
                            Ok::<_, std::convert::Infallible>(resp)
                        }
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        let deps = HostCollectorDeps {
            create_http_client: Arc::new(move |address, port, use_tls, fp| {
                let addr = address.to_string();
                let fp = fp.map(ToString::to_string);
                Box::pin(async move {
                    Ok(Arc::new(LiveHostHttpClient::new(
                        addr,
                        port,
                        use_tls,
                        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
                        fp,
                        TrustedCas::default(),
                    )) as Arc<dyn HostHttpClient>)
                })
            }),
            ssh_executor: Arc::new(LiveSshCommandExecutor::new()),
            create_snmp_client: HostCollectorDeps::production(TrustedCas::default())
                .create_snmp_client,
            now: Arc::new(Utc::now),
            max_payload_bytes: HOST_COLLECTION_MAX_PAYLOAD_BYTES,
        };

        let mut job = HostCollectionJob {
            host_id: "h-bmc-1".to_string(),
            host_identifier: "bmc-node-1".to_string(),
            host_name: "BMC 1".to_string(),
            raw_protocol: "Redfish".to_string(),
            protocol: Some(HostCollectionProtocol::Redfish),
            address: "localhost".to_string(),
            port,
            use_tls: true,
            credentials: HostCollectionCredentials {
                protocol: HostCollectionProtocol::Redfish,
                auth_method: HostCredentialAuthMethod::RedfishBasic,
                username: Some("readonly".to_string()),
                password: Some("bmc-secret".to_string()),
                ssh_private_key: None,
                ssh_passphrase: None,
                win_rm_domain: None,
                snmp_community: None,
                snmp_v3_security_level: None,
                snmp_v3_auth_protocol: None,
                snmp_v3_auth_key: None,
                snmp_v3_priv_protocol: None,
                snmp_v3_priv_key: None,
            },
            trusted_identity_fingerprint: None,
            collection_interval_in_minutes: 1,
            options: HostCollectionOptions::default(),
            settings_version: 1,
        };

        let state = HostCollectorState::default();
        // 1. Self-signed cert without pin -> CertificateUntrusted BEFORE any HTTP request!
        let untrusted = HostCollectorRouter::collect_with_deps(&job, &state, &deps).await;
        assert!(!untrusted.succeeded);
        assert_eq!(
            untrusted.error_code,
            Some(HostCollectionErrorCode::CertificateUntrusted)
        );
        assert_eq!(
            untrusted
                .presented_identity
                .as_ref()
                .map(|i| i.fingerprint256.as_str()),
            Some(fp_hex.as_str())
        );
        assert_eq!(http_hits.load(Ordering::SeqCst), 0);

        // 2. Pin SHA-256 -> succeeds & emits hardware metrics!
        job.trusted_identity_fingerprint = Some(fp_hex);
        let ok = HostCollectorRouter::collect_with_deps(&job, &state, &deps).await;
        assert!(
            ok.succeeded,
            "expected pinned Redfish collection to succeed: {ok:?}"
        );
        assert_eq!(http_hits.load(Ordering::SeqCst), 1);
        let summary = ok.summary.as_ref().ok_or("missing summary")?;
        assert_eq!(summary.manufacturer.as_deref(), Some("Dell Inc."));
        assert_eq!(summary.model.as_deref(), Some("PowerEdge R750"));
        assert_eq!(summary.cpu_cores, Some(64));

        server_task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn snmp_host_collector_builds_host_resources_ucd_and_if_mib_metrics_with_delta(
    ) -> TestResult {
        #[derive(Debug)]
        struct MockSnmpClient {
            poll: AtomicUsize,
        }

        #[async_trait]
        impl SnmpHostClient for MockSnmpClient {
            async fn get_scalars(
                &self,
                oids: &[String],
            ) -> Result<BTreeMap<String, SnmpVarbind>, (String, bool)> {
                let p = self.poll.load(Ordering::SeqCst);
                let mut map = BTreeMap::new();
                for oid in oids {
                    let val = match oid.as_str() {
                        "1.3.6.1.2.1.1.1.0" => Some(SnmpValue::OctetString(
                            b"Linux nas-01 6.1.0 x86_64".to_vec(),
                        )),
                        "1.3.6.1.2.1.1.5.0" => Some(SnmpValue::OctetString(b"nas-01".to_vec())),
                        "1.3.6.1.2.1.25.1.1.0" => Some(SnmpValue::TimeTicks(360_000)),
                        "1.3.6.1.2.1.25.1.6.0" => Some(SnmpValue::Gauge32(84)),
                        "1.3.6.1.4.1.2021.4.5.0" => Some(SnmpValue::Integer(8_000_000)),
                        "1.3.6.1.4.1.2021.4.6.0" => Some(SnmpValue::Integer(2_000_000)),
                        "1.3.6.1.4.1.2021.4.14.0" => Some(SnmpValue::Integer(500_000)),
                        "1.3.6.1.4.1.2021.4.15.0" => Some(SnmpValue::Integer(1_500_000)),
                        "1.3.6.1.4.1.2021.10.1.3.1" => {
                            Some(SnmpValue::OctetString(b"0.75".to_vec()))
                        }
                        "1.3.6.1.4.1.2021.11.50.0" => {
                            Some(SnmpValue::Counter32(if p == 0 { 100 } else { 150 }))
                        }
                        "1.3.6.1.4.1.2021.11.52.0" => {
                            Some(SnmpValue::Counter32(if p == 0 { 50 } else { 75 }))
                        }
                        "1.3.6.1.4.1.2021.11.53.0" => {
                            Some(SnmpValue::Counter32(if p == 0 { 850 } else { 875 }))
                        }
                        _ => None,
                    };
                    if let Some(v) = val {
                        map.insert(
                            oid.clone(),
                            SnmpVarbind {
                                oid: oid.clone(),
                                value: v,
                            },
                        );
                    }
                }
                Ok(map)
            }

            async fn walk_subtree(
                &self,
                root_oid: &str,
            ) -> Result<Vec<SnmpVarbind>, (String, bool)> {
                let vbs = match root_oid {
                    "1.3.6.1.2.1.25.3.3.1.2" => vec![
                        SnmpVarbind {
                            oid: "1.3.6.1.2.1.25.3.3.1.2.1".to_string(),
                            value: SnmpValue::Integer(20),
                        },
                        SnmpVarbind {
                            oid: "1.3.6.1.2.1.25.3.3.1.2.2".to_string(),
                            value: SnmpValue::Integer(40),
                        },
                    ],
                    "1.3.6.1.2.1.25.2.3.1" => vec![
                        SnmpVarbind {
                            oid: "1.3.6.1.2.1.25.2.3.1.2.1".to_string(),
                            value: SnmpValue::ObjectIdentifier("1.3.6.1.2.1.25.2.1.4".to_string()),
                        },
                        SnmpVarbind {
                            oid: "1.3.6.1.2.1.25.2.3.1.3.1".to_string(),
                            value: SnmpValue::OctetString(b"/data".to_vec()),
                        },
                        SnmpVarbind {
                            oid: "1.3.6.1.2.1.25.2.3.1.4.1".to_string(),
                            value: SnmpValue::Integer(4096),
                        },
                        SnmpVarbind {
                            oid: "1.3.6.1.2.1.25.2.3.1.5.1".to_string(),
                            value: SnmpValue::Integer(1_000_000),
                        },
                        SnmpVarbind {
                            oid: "1.3.6.1.2.1.25.2.3.1.6.1".to_string(),
                            value: SnmpValue::Integer(250_000),
                        },
                    ],
                    "1.3.6.1.2.1.31.1.1.1.1" => vec![SnmpVarbind {
                        oid: "1.3.6.1.2.1.31.1.1.1.1.2".to_string(),
                        value: SnmpValue::OctetString(b"eth0".to_vec()),
                    }],
                    "1.3.6.1.2.1.31.1.1.1.6" => vec![SnmpVarbind {
                        oid: "1.3.6.1.2.1.31.1.1.1.6.2".to_string(),
                        value: SnmpValue::Counter64(1_000_000),
                    }],
                    "1.3.6.1.2.1.31.1.1.1.10" => vec![SnmpVarbind {
                        oid: "1.3.6.1.2.1.31.1.1.1.10.2".to_string(),
                        value: SnmpValue::Counter64(2_000_000),
                    }],
                    _ => Vec::new(),
                };
                Ok(vbs)
            }
        }

        let mock = Arc::new(MockSnmpClient {
            poll: AtomicUsize::new(0),
        });
        let mock_dyn: Arc<dyn SnmpHostClient> = mock.clone();
        let deps = HostCollectorDeps {
            create_http_client: HostCollectorDeps::production(TrustedCas::default())
                .create_http_client,
            ssh_executor: Arc::new(LiveSshCommandExecutor::new()),
            create_snmp_client: Arc::new(move |_, _, _| {
                let c = Arc::clone(&mock_dyn);
                Box::pin(async move { Ok(c) })
            }),
            now: Arc::new(Utc::now),
            max_payload_bytes: HOST_COLLECTION_MAX_PAYLOAD_BYTES,
        };

        let job = HostCollectionJob {
            host_id: "h-snmp-1".to_string(),
            host_identifier: "nas-01".to_string(),
            host_name: "NAS 01".to_string(),
            raw_protocol: "SNMP".to_string(),
            protocol: Some(HostCollectionProtocol::Snmp),
            address: "10.0.3.30".to_string(),
            port: 161,
            use_tls: false,
            credentials: HostCollectionCredentials {
                protocol: HostCollectionProtocol::Snmp,
                auth_method: HostCredentialAuthMethod::SnmpV2c,
                username: None,
                password: None,
                ssh_private_key: None,
                ssh_passphrase: None,
                win_rm_domain: None,
                snmp_community: Some("public".to_string()),
                snmp_v3_security_level: None,
                snmp_v3_auth_protocol: None,
                snmp_v3_auth_key: None,
                snmp_v3_priv_protocol: None,
                snmp_v3_priv_key: None,
            },
            trusted_identity_fingerprint: None,
            collection_interval_in_minutes: 1,
            options: HostCollectionOptions::default(),
            settings_version: 1,
        };

        let state = HostCollectorState::default();
        let r1 = HostCollectorRouter::collect_with_deps(&job, &state, &deps).await;
        assert!(r1.succeeded);
        assert_eq!(r1.summary.as_ref().and_then(|s| s.cpu_percent), Some(15.0));

        // Second poll delta: user +50, system +25, idle +25 => 75% busy!
        mock.poll.store(1, Ordering::SeqCst);
        let r2 = HostCollectorRouter::collect_with_deps(&job, &state, &deps).await;
        assert!(r2.succeeded);
        let summary2 = r2.summary.as_ref().ok_or("missing summary")?;
        assert_eq!(summary2.cpu_percent, Some(75.0));
        assert_eq!(summary2.arch.as_deref(), Some("x86_64"));
        assert_eq!(summary2.filesystem_count, Some(1));
        assert_eq!(summary2.memory_percent, Some(50.0));
        Ok(())
    }
}
