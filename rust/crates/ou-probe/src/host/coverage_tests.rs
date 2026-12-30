use super::*;
use crate::host::redfish::{
    build_redfish_host_snapshot, map_redfish_health_code, map_redfish_power_state,
    RedfishCollectedData,
};
use crate::host::snmp::{
    classify_snmp_error, infer_os_from_sys_descr, LiveSnmpHostClient, SnmpHostClient,
};
use crate::host::ssh::{
    build_ssh_read_only_command, compute_cpu_utilization_from_counters,
    extract_ssh_host_key_identity, parse_proc_stat, parse_ssh_probe_output, split_sections,
    LiveSshCommandExecutor, RawCpuCounters, SshCommandExecutor, SshExecResult,
};
use crate::host::tls::{
    presented_identity_from_vmware_cert, resolve_pinned_addresses, HostHttpClient, HostHttpRequest,
    HostHttpResponse, HostTransportError, LiveHostHttpClient,
};
use crate::host::winrm::{decode_xml_entities, parse_wmi_datetime_to_ms, parse_wsman_xml_response};
use crate::monitors::snmp::{SnmpValue, SnmpVarbind};
use crate::pinned_tls::PresentedCertificate;
use crate::test_support::self_signed_localhost_leaf;
use crate::trusted_ca::TrustedCas;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use parking_lot::Mutex;
use rustls_pki_types::CertificateDer;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

impl HostCollectorRouter {
    /// Collects one host using production dependencies.
    async fn collect(
        job: &HostCollectionJob,
        state: &HostCollectorState,
        trusted_cas: TrustedCas,
    ) -> HostCollectionReport {
        let deps = HostCollectorDeps::production(trusted_cas);
        Self::collect_with_deps(job, state, &deps).await
    }

    /// Tests one host connection using production dependencies.
    async fn test(
        job: &HostConnectionTestJob,
        trusted_cas: TrustedCas,
    ) -> HostConnectionTestReport {
        let deps = HostCollectorDeps::production(trusted_cas);
        Self::test_with_deps(job, &deps).await
    }
}

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;
type HttpFn =
    Arc<dyn Fn(&HostHttpRequest) -> Result<HostHttpResponse, HostTransportError> + Send + Sync>;

struct MockHostHttp {
    handler: HttpFn,
}

impl std::fmt::Debug for MockHostHttp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockHostHttp").finish()
    }
}

#[async_trait]
impl HostHttpClient for MockHostHttp {
    async fn request(&self, req: HostHttpRequest) -> Result<HostHttpResponse, HostTransportError> {
        (self.handler)(&req)
    }
}

fn base_creds(method: HostCredentialAuthMethod) -> HostCollectionCredentials {
    let protocol = match method {
        HostCredentialAuthMethod::SshKey | HostCredentialAuthMethod::SshPassword => {
            HostCollectionProtocol::Ssh
        }
        HostCredentialAuthMethod::WinRmNtlm | HostCredentialAuthMethod::WinRmBasic => {
            HostCollectionProtocol::WinRm
        }
        HostCredentialAuthMethod::SnmpV2c | HostCredentialAuthMethod::SnmpV3 => {
            HostCollectionProtocol::Snmp
        }
        HostCredentialAuthMethod::RedfishBasic => HostCollectionProtocol::Redfish,
    };
    HostCollectionCredentials {
        protocol,
        auth_method: method,
        username: Some("monitor".to_string()),
        password: Some("secret".to_string()),
        ssh_private_key: None,
        ssh_passphrase: None,
        win_rm_domain: Some("CORP".to_string()),
        snmp_community: Some("public".to_string()),
        snmp_v3_security_level: None,
        snmp_v3_auth_protocol: None,
        snmp_v3_auth_key: None,
        snmp_v3_priv_protocol: None,
        snmp_v3_priv_key: None,
    }
}

fn build_ntlm_type2_b64() -> String {
    // Minimal valid MS-NLMP Type 2 Challenge message (56+ bytes)
    let mut buf = vec![0u8; 56];
    buf[0..8].copy_from_slice(b"NTLMSSP\0");
    buf[8..12].copy_from_slice(&2u32.to_le_bytes()); // Type 2
    buf[20..24].copy_from_slice(&0x0008_8205u32.to_le_bytes()); // flags
    buf[24..32].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]); // server challenge
    format!("NTLM {}", STANDARD.encode(buf))
}

// ---------------------------------------------------------------------------
// 1. WinRM: NTLM handshake, re-auth, Pull pagination, Basic, WMI classes & errors
// ---------------------------------------------------------------------------

#[tokio::test]
async fn winrm_covers_ntlm_basic_pagination_all_wmi_classes_and_errors() -> TestResult {
    let ntlm_authed = Arc::new(AtomicBool::new(false));
    let force_reauth_once = Arc::new(AtomicBool::new(true));
    let mode = Arc::new(Mutex::new("ok".to_string()));
    let svc_page_seen = Arc::new(AtomicBool::new(false));

    let na_c = Arc::clone(&ntlm_authed);
    let re_c = Arc::clone(&force_reauth_once);
    let m_c = Arc::clone(&mode);
    let sp_c = Arc::clone(&svc_page_seen);

    let wsman_page = |items_xml: &str, ctx: Option<&str>| -> String {
        let tail = match ctx {
            Some(c) => format!("<n:EnumerationContext>{c}</n:EnumerationContext>"),
            None => "<w:EndOfSequence/>".to_string(),
        };
        format!(
            r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:n="http://schemas.xmlsoap.org/ws/2004/09/enumeration" xmlns:w="http://schemas.dmtf.org/wbem/wsman/1/wsman.xsd"><s:Body><n:EnumerateResponse>{tail}<w:Items>{items_xml}</w:Items></n:EnumerateResponse></s:Body></s:Envelope>"#
        )
    };

    let handler: HttpFn = Arc::new(move |req| {
        let cur_mode = m_c.lock().clone();
        let auth = req
            .headers
            .get("Authorization")
            .map(String::as_str)
            .unwrap_or("");
        if cur_mode == "401" {
            return Ok(HostHttpResponse {
                status_code: 401,
                headers: BTreeMap::new(),
                body: String::new(),
            });
        }
        if cur_mode == "403" {
            return Ok(HostHttpResponse {
                status_code: 403,
                headers: BTreeMap::new(),
                body: String::new(),
            });
        }
        if cur_mode == "500_denied" {
            return Ok(HostHttpResponse {
                status_code: 500,
                headers: BTreeMap::new(),
                body: "<s:Envelope><s:Body><s:Fault><s:Reason><s:Text>Access is denied 0x80070005</s:Text></s:Reason></s:Fault></s:Body></s:Envelope>".to_string(),
            });
        }
        if cur_mode == "500_proto" {
            return Ok(HostHttpResponse {
                status_code: 500,
                headers: BTreeMap::new(),
                body: "plain error".to_string(),
            });
        }
        if cur_mode == "200_fault" {
            return Ok(HostHttpResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body: "<s:Envelope><s:Body><s:Fault><s:Reason><s:Text>Invalid WQL</s:Text></s:Reason></s:Fault></s:Body></s:Envelope>".to_string(),
            });
        }
        if cur_mode == "200_fault_denied" {
            return Ok(HostHttpResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body: "<s:Envelope><s:Body><s:Fault><s:Reason><s:Text>Access is denied</s:Text></s:Reason></s:Fault></s:Body></s:Envelope>".to_string(),
            });
        }
        if cur_mode == "ntlm_no_challenge" {
            return Ok(HostHttpResponse {
                status_code: 401,
                headers: BTreeMap::new(),
                body: String::new(),
            });
        }

        // NTLM handshake & mid-session 401 re-negotiation!
        if !auth.starts_with("Basic ") {
            if req.body.as_deref() == Some("") && auth.starts_with("NTLM ") {
                let mut h = BTreeMap::new();
                h.insert("www-authenticate".to_string(), vec![build_ntlm_type2_b64()]);
                return Ok(HostHttpResponse {
                    status_code: 401,
                    headers: h,
                    body: String::new(),
                });
            }
            if auth.starts_with("NTLM ") {
                na_c.store(true, Ordering::SeqCst);
            } else if !na_c.load(Ordering::SeqCst) || re_c.swap(false, Ordering::SeqCst) {
                na_c.store(false, Ordering::SeqCst);
                return Ok(HostHttpResponse {
                    status_code: 401,
                    headers: BTreeMap::new(),
                    body: String::new(),
                });
            }
        }

        let body = req.body.as_deref().unwrap_or("");
        if body.contains("Win32_OperatingSystem") {
            return Ok(HostHttpResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body: wsman_page(
                    r#"<p:Win32_OperatingSystem><p:Caption>Windows Server 2022 &amp; Datacenter</p:Caption><p:Version>10.0.20348</p:Version><p:TotalVisibleMemorySize>16777216</p:TotalVisibleMemorySize><p:FreePhysicalMemory>4194304</p:FreePhysicalMemory><p:TotalVirtualMemorySize>20971520</p:TotalVirtualMemorySize><p:FreeVirtualMemory>6291456</p:FreeVirtualMemory><p:LastBootUpTime>20260101000000.000000+000</p:LastBootUpTime><p:LocalDateTime>20260101010000.000000+000</p:LocalDateTime><p:NumberOfProcesses>95</p:NumberOfProcesses><p:OSArchitecture>64-bit</p:OSArchitecture><p:CSName>WIN-PROD-01</p:CSName></p:Win32_OperatingSystem>"#,
                    None,
                ),
            });
        }
        if body.contains("Win32_ComputerSystem") {
            return Ok(HostHttpResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body: wsman_page(
                    r#"<p:Win32_ComputerSystem><p:Name>WIN-PROD-01</p:Name><p:Domain>corp.local</p:Domain><p:NumberOfLogicalProcessors>8</p:NumberOfLogicalProcessors><p:TotalPhysicalMemory>17179869184</p:TotalPhysicalMemory></p:Win32_ComputerSystem>"#,
                    None,
                ),
            });
        }
        if body.contains("Win32_PerfFormattedData_PerfOS_Processor") {
            return Ok(HostHttpResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body: wsman_page(
                    r#"<p:Row><p:Name>_Total</p:Name><p:PercentProcessorTime>35</p:PercentProcessorTime><p:PercentUserTime>25</p:PercentUserTime><p:PercentPrivilegedTime>10</p:PercentPrivilegedTime><p:PercentIdleTime>65</p:PercentIdleTime><p:PercentInterruptTime>1</p:PercentInterruptTime></p:Row>"#,
                    None,
                ),
            });
        }
        if body.contains("Win32_LogicalDisk") {
            return Ok(HostHttpResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body: wsman_page(
                    r#"<p:Disk><p:DeviceID>C:</p:DeviceID><p:VolumeName>OS</p:VolumeName><p:FileSystem>NTFS</p:FileSystem><p:Size>107374182400</p:Size><p:FreeSpace>53687091200</p:FreeSpace><p:DriveType>3</p:DriveType></p:Disk>"#,
                    None,
                ),
            });
        }
        if body.contains("Win32_PerfRawData_Tcpip_NetworkInterface") {
            return Ok(HostHttpResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body: wsman_page(
                    r#"<p:Net><p:Name>Ethernet0</p:Name><p:BytesReceivedPersec>100000</p:BytesReceivedPersec><p:BytesSentPersec>200000</p:BytesSentPersec></p:Net>"#,
                    None,
                ),
            });
        }
        if body.contains("Win32_PerfRawData_PerfDisk_LogicalDisk") {
            return Ok(HostHttpResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body: wsman_page(
                    r#"<p:DiskIo><p:Name>_Total</p:Name><p:DiskReadBytesPersec>999</p:DiskReadBytesPersec><p:DiskWriteBytesPersec>999</p:DiskWriteBytesPersec></p:DiskIo><p:DiskIo><p:Name>C:</p:Name><p:DiskReadBytesPersec>50000</p:DiskReadBytesPersec><p:DiskWriteBytesPersec>25000</p:DiskWriteBytesPersec></p:DiskIo>"#,
                    None,
                ),
            });
        }
        if body.contains("Win32_Service") {
            // Page 1 returns EnumerationContext -> triggers Pull!
            sp_c.store(true, Ordering::SeqCst);
            return Ok(HostHttpResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body: wsman_page(
                    r#"<p:Svc><p:Name>WinRM</p:Name><p:State>Running</p:State><p:StartMode>Auto</p:StartMode></p:Svc><p:Svc><p:Name>Spooler</p:Name><p:State>Stopped</p:State><p:StartMode>Manual</p:StartMode></p:Svc>"#,
                    Some("svc-ctx-2"),
                ),
            });
        }
        if body.contains("svc-ctx-2") {
            return Ok(HostHttpResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body: wsman_page(
                    r#"<p:Svc><p:Name>W32Time</p:Name><p:State>Paused</p:State><p:StartMode>Disabled</p:StartMode></p:Svc><p:Svc><p:Name>Other</p:Name><p:State>Start Pending</p:State><p:StartMode>Boot</p:StartMode></p:Svc>"#,
                    None,
                ),
            });
        }
        if body.contains("Win32_PerfFormattedData_PerfProc_Process") {
            return Ok(HostHttpResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body: wsman_page(
                    r#"<p:Proc><p:IDProcess>0</p:IDProcess><p:Name>_Total</p:Name><p:PercentProcessorTime>100</p:PercentProcessorTime></p:Proc><p:Proc><p:IDProcess>420</p:IDProcess><p:Name>sqlservr</p:Name><p:PercentProcessorTime>80</p:PercentProcessorTime><p:WorkingSetPrivate>524288000</p:WorkingSetPrivate></p:Proc>"#,
                    None,
                ),
            });
        }
        Ok(HostHttpResponse {
            status_code: 200,
            headers: BTreeMap::new(),
            body: wsman_page("", None),
        })
    });

    let make_client = {
        let h = Arc::clone(&handler);
        move |_addr: &str, _port: u16, _tls: bool, _fp: Option<&str>| {
            let hc = Arc::clone(&h);
            async move { Ok(Arc::new(MockHostHttp { handler: hc }) as Arc<dyn HostHttpClient>) }
        }
    };

    let job = HostCollectionJob {
        host_id: "h-win-1".to_string(),
        host_name: "Win Prod 01".to_string(),
        host_identifier: "win-prod-01".to_string(),
        collection_interval_in_minutes: 5,
        protocol: Some(HostCollectionProtocol::WinRm),
        raw_protocol: "WinRM".to_string(),
        address: "10.0.1.50".to_string(),
        port: 5986,
        use_tls: true,
        trusted_identity_fingerprint: None,
        credentials: base_creds(HostCredentialAuthMethod::WinRmNtlm),
        options: HostCollectionOptions {
            collect_processes: Some(true),
            collect_services: Some(true),
            max_processes: Some(5),
            ..HostCollectionOptions::default()
        },
        settings_version: 1,
    };
    let rep = collect_winrm_host(&job, &Utc::now, make_client.clone()).await;
    assert!(rep.succeeded, "err={:?}", rep.error_message);
    assert!(svc_page_seen.load(Ordering::SeqCst));
    assert_eq!(rep.summary.as_ref().and_then(|s| s.service_count), Some(4));

    // Basic auth collection + test
    let basic_job = HostCollectionJob {
        credentials: base_creds(HostCredentialAuthMethod::WinRmBasic),
        options: HostCollectionOptions {
            collect_processes: Some(false),
            collect_services: Some(false),
            ..HostCollectionOptions::default()
        },
        ..job.clone()
    };
    assert!(
        collect_winrm_host(&basic_job, &Utc::now, make_client.clone())
            .await
            .succeeded
    );
    let tjob = HostConnectionTestJob {
        host_connection_test_id: "t-win-1".to_string(),
        protocol: Some(HostCollectionProtocol::WinRm),
        raw_protocol: "WinRM".to_string(),
        address: "10.0.1.50".to_string(),
        port: 5986,
        use_tls: true,
        trusted_identity_fingerprint: None,
        credentials: base_creds(HostCredentialAuthMethod::WinRmBasic),
    };
    assert!(
        test_winrm_host(&tjob, &Utc::now, make_client.clone())
            .await
            .succeeded
    );

    // Error paths
    for (m, expected) in [
        ("401", HostCollectionErrorCode::AuthenticationFailed),
        ("403", HostCollectionErrorCode::PermissionDenied),
        ("500_denied", HostCollectionErrorCode::PermissionDenied),
        ("500_proto", HostCollectionErrorCode::ProtocolError),
        ("200_fault", HostCollectionErrorCode::ProtocolError),
        (
            "200_fault_denied",
            HostCollectionErrorCode::PermissionDenied,
        ),
    ] {
        *mode.lock() = m.to_string();
        assert_eq!(
            collect_winrm_host(&basic_job, &Utc::now, make_client.clone())
                .await
                .error_code,
            Some(expected),
            "winrm mode={m}"
        );
    }
    *mode.lock() = "ntlm_no_challenge".to_string();
    assert_eq!(
        collect_winrm_host(&job, &Utc::now, make_client.clone())
            .await
            .error_code,
        Some(HostCollectionErrorCode::AuthenticationFailed)
    );
    *mode.lock() = "ok".to_string();

    // Missing credentials & unsupported auth method
    let empty_creds_job = HostCollectionJob {
        credentials: HostCollectionCredentials {
            username: None,
            ..base_creds(HostCredentialAuthMethod::WinRmBasic)
        },
        ..job.clone()
    };
    assert_eq!(
        collect_winrm_host(&empty_creds_job, &Utc::now, make_client.clone())
            .await
            .error_code,
        Some(HostCollectionErrorCode::AuthenticationFailed)
    );
    let bad_auth_job = HostCollectionJob {
        credentials: base_creds(HostCredentialAuthMethod::SshKey),
        ..job.clone()
    };
    assert_eq!(
        collect_winrm_host(&bad_auth_job, &Utc::now, make_client.clone())
            .await
            .error_code,
        Some(HostCollectionErrorCode::AuthenticationFailed)
    );
    assert_eq!(
        test_winrm_host(
            &HostConnectionTestJob {
                credentials: HostCollectionCredentials {
                    password: None,
                    ..base_creds(HostCredentialAuthMethod::WinRmBasic)
                },
                ..tjob
            },
            &Utc::now,
            make_client,
        )
        .await
        .error_code,
        Some(HostCollectionErrorCode::AuthenticationFailed)
    );

    // XML entity decoder + WMI datetime edge cases
    assert_eq!(
        decode_xml_entities("&lt;&gt;&quot;&apos;&amp;&#x41;&#66;&unknown;&no_semi"),
        "<>\"'&AB&unknown;&no_semi"
    );
    assert!(parse_wmi_datetime_to_ms(Some("20260101010000.000000-300")).is_some());
    assert!(parse_wmi_datetime_to_ms(Some("bad-date")).is_none());
    let empty_fault =
        parse_wsman_xml_response("<s:Envelope><s:Body><s:Fault/></s:Body></s:Envelope>");
    assert!(empty_fault.fault_reason.is_some());
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. SNMP Host: UCD + HOST-RESOURCES fallback + IF-MIB + deltas + v2c/v3 + errors
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct MockSnmpHost {
    ucd_enabled: bool,
    empty_metrics: bool,
    tick: AtomicUsize,
}

#[async_trait]
impl SnmpHostClient for MockSnmpHost {
    async fn get_scalars(
        &self,
        oids: &[String],
    ) -> Result<BTreeMap<String, SnmpVarbind>, (String, bool)> {
        let mut out = BTreeMap::new();
        if self.empty_metrics {
            return Ok(out);
        }
        let step = self.tick.fetch_add(1, Ordering::SeqCst) as u32;
        for oid in oids {
            let val = match oid.as_str() {
                "1.3.6.1.2.1.1.1.0" => {
                    Some(SnmpValue::OctetString(b"Linux srv-01 6.8 x86_64".to_vec()))
                }
                "1.3.6.1.2.1.1.3.0" => Some(SnmpValue::TimeTicks(100_000)),
                "1.3.6.1.2.1.1.5.0" => Some(SnmpValue::OctetString(b"srv-01.lab".to_vec())),
                "1.3.6.1.2.1.25.1.1.0" => Some(SnmpValue::TimeTicks(200_000)),
                "1.3.6.1.2.1.25.1.6.0" => Some(SnmpValue::Gauge32(140)),
                "1.3.6.1.4.1.2021.4.3.0" if self.ucd_enabled => Some(SnmpValue::Integer(2_000_000)),
                "1.3.6.1.4.1.2021.4.4.0" if self.ucd_enabled => Some(SnmpValue::Integer(1_500_000)),
                "1.3.6.1.4.1.2021.4.5.0" if self.ucd_enabled => Some(SnmpValue::Integer(8_000_000)),
                "1.3.6.1.4.1.2021.4.6.0" if self.ucd_enabled => Some(SnmpValue::Integer(2_000_000)),
                "1.3.6.1.4.1.2021.4.14.0" if self.ucd_enabled => Some(SnmpValue::Integer(500_000)),
                "1.3.6.1.4.1.2021.4.15.0" if self.ucd_enabled => {
                    Some(SnmpValue::Integer(1_500_000))
                }
                "1.3.6.1.4.1.2021.10.1.3.1" if self.ucd_enabled => {
                    Some(SnmpValue::OctetString(b"0.85".to_vec()))
                }
                "1.3.6.1.4.1.2021.10.1.3.2" if self.ucd_enabled => {
                    Some(SnmpValue::OctetString(b"0.70".to_vec()))
                }
                "1.3.6.1.4.1.2021.10.1.3.3" if self.ucd_enabled => {
                    Some(SnmpValue::OctetString(b"0.55".to_vec()))
                }
                "1.3.6.1.4.1.2021.11.50.0" if self.ucd_enabled => {
                    Some(SnmpValue::Counter32(1000 + step * 100))
                }
                "1.3.6.1.4.1.2021.11.52.0" if self.ucd_enabled => {
                    Some(SnmpValue::Counter32(500 + step * 50))
                }
                "1.3.6.1.4.1.2021.11.53.0" if self.ucd_enabled => {
                    Some(SnmpValue::Counter32(5000 + step * 250))
                }
                _ => None,
            };
            if let Some(v) = val {
                out.insert(
                    oid.clone(),
                    SnmpVarbind {
                        oid: oid.clone(),
                        value: v,
                    },
                );
            }
        }
        Ok(out)
    }

    async fn walk_subtree(&self, root_oid: &str) -> Result<Vec<SnmpVarbind>, (String, bool)> {
        if self.empty_metrics {
            return Ok(vec![]);
        }
        let vb = |oid: &str, value: SnmpValue| SnmpVarbind {
            oid: oid.to_string(),
            value,
        };
        Ok(match root_oid {
            "1.3.6.1.2.1.25.3.3.1.2" => vec![
                vb("1.3.6.1.2.1.25.3.3.1.2.1", SnmpValue::Integer(25)),
                vb("1.3.6.1.2.1.25.3.3.1.2.2", SnmpValue::Integer(35)),
            ],
            "1.3.6.1.2.1.25.2.3.1" => vec![
                // RAM
                vb(
                    "1.3.6.1.2.1.25.2.3.1.2.1",
                    SnmpValue::ObjectIdentifier("1.3.6.1.2.1.25.2.1.2".into()),
                ),
                vb(
                    "1.3.6.1.2.1.25.2.3.1.3.1",
                    SnmpValue::OctetString(b"Physical memory".to_vec()),
                ),
                vb("1.3.6.1.2.1.25.2.3.1.4.1", SnmpValue::Integer(1024)),
                vb("1.3.6.1.2.1.25.2.3.1.5.1", SnmpValue::Integer(8_000_000)),
                vb("1.3.6.1.2.1.25.2.3.1.6.1", SnmpValue::Integer(3_000_000)),
                // Swap
                vb(
                    "1.3.6.1.2.1.25.2.3.1.2.2",
                    SnmpValue::ObjectIdentifier("1.3.6.1.2.1.25.2.1.3".into()),
                ),
                vb(
                    "1.3.6.1.2.1.25.2.3.1.3.2",
                    SnmpValue::OctetString(b"Swap space".to_vec()),
                ),
                vb("1.3.6.1.2.1.25.2.3.1.4.2", SnmpValue::Integer(1024)),
                vb("1.3.6.1.2.1.25.2.3.1.5.2", SnmpValue::Integer(2_000_000)),
                vb("1.3.6.1.2.1.25.2.3.1.6.2", SnmpValue::Integer(500_000)),
                // Fixed disk /
                vb(
                    "1.3.6.1.2.1.25.2.3.1.2.3",
                    SnmpValue::ObjectIdentifier("1.3.6.1.2.1.25.2.1.4".into()),
                ),
                vb(
                    "1.3.6.1.2.1.25.2.3.1.3.3",
                    SnmpValue::OctetString(b"/".to_vec()),
                ),
                vb("1.3.6.1.2.1.25.2.3.1.4.3", SnmpValue::Integer(4096)),
                vb("1.3.6.1.2.1.25.2.3.1.5.3", SnmpValue::Integer(10_000_000)),
                vb("1.3.6.1.2.1.25.2.3.1.6.3", SnmpValue::Integer(4_000_000)),
                // Pseudo mount filtered out
                vb(
                    "1.3.6.1.2.1.25.2.3.1.2.4",
                    SnmpValue::ObjectIdentifier("1.3.6.1.2.1.25.2.1.4".into()),
                ),
                vb(
                    "1.3.6.1.2.1.25.2.3.1.3.4",
                    SnmpValue::OctetString(b"/proc".to_vec()),
                ),
                vb("1.3.6.1.2.1.25.2.3.1.4.4", SnmpValue::Integer(4096)),
                vb("1.3.6.1.2.1.25.2.3.1.5.4", SnmpValue::Integer(100)),
                vb("1.3.6.1.2.1.25.2.3.1.6.4", SnmpValue::Integer(10)),
            ],
            "1.3.6.1.2.1.2.2.1.2" => vec![
                vb(
                    "1.3.6.1.2.1.2.2.1.2.1",
                    SnmpValue::OctetString(b"lo".to_vec()),
                ),
                vb(
                    "1.3.6.1.2.1.2.2.1.2.2",
                    SnmpValue::OctetString(b"eth0".to_vec()),
                ),
                vb(
                    "1.3.6.1.2.1.2.2.1.2.3",
                    SnmpValue::OctetString(b"eth1".to_vec()),
                ),
            ],
            "1.3.6.1.2.1.2.2.1.3" => vec![
                vb("1.3.6.1.2.1.2.2.1.3.1", SnmpValue::Integer(24)),
                vb("1.3.6.1.2.1.2.2.1.3.2", SnmpValue::Integer(6)),
                vb("1.3.6.1.2.1.2.2.1.3.3", SnmpValue::Integer(6)),
            ],
            "1.3.6.1.2.1.31.1.1.1.1" => vec![vb(
                "1.3.6.1.2.1.31.1.1.1.1.2",
                SnmpValue::OctetString(b"ens3".to_vec()),
            )],
            "1.3.6.1.2.1.31.1.1.1.6" => vec![vb(
                "1.3.6.1.2.1.31.1.1.1.6.2",
                SnmpValue::Counter64(5_000_000),
            )],
            "1.3.6.1.2.1.31.1.1.1.10" => vec![vb(
                "1.3.6.1.2.1.31.1.1.1.10.2",
                SnmpValue::Counter64(7_000_000),
            )],
            "1.3.6.1.2.1.2.2.1.10" => {
                vec![vb("1.3.6.1.2.1.2.2.1.10.3", SnmpValue::Counter32(100_000))]
            }
            "1.3.6.1.2.1.2.2.1.16" => {
                vec![vb("1.3.6.1.2.1.2.2.1.16.3", SnmpValue::Counter32(200_000))]
            }
            _ => vec![],
        })
    }
}

#[test]
fn the_name_of_a_host_does_not_say_why_snmp_failed() {
    use HostCollectionErrorCode::{AuthenticationFailed, Timeout, Unreachable};
    for (message, is_timeout, expected) in [
        (
            "Could not resolve SNMP host 'authentication.example.com': no such name",
            false,
            Unreachable,
        ),
        (
            "Could not resolve SNMP host 'timeout.example.com'",
            false,
            Unreachable,
        ),
        (
            "Timed out resolving SNMP host 'usm.example.com'",
            true,
            Timeout,
        ),
        (
            "SNMPv3 Report PDU: usmStatsWrongDigests",
            false,
            AuthenticationFailed,
        ),
        ("SNMP request to 192.0.2.1:161 timed out", false, Timeout),
    ] {
        let (code, _) = classify_snmp_error(message, is_timeout);
        assert_eq!(code, expected, "{message}");
    }
}

#[tokio::test]
async fn snmp_host_covers_ucd_hr_fallback_deltas_test_os_inference_and_errors() -> TestResult {
    let cache = SnmpHostCache::default();
    let job = HostCollectionJob {
        host_id: "h-snmp-1".to_string(),
        host_name: "Srv 01".to_string(),
        host_identifier: "srv-01".to_string(),
        collection_interval_in_minutes: 5,
        protocol: Some(HostCollectionProtocol::Snmp),
        raw_protocol: "SNMP".to_string(),
        address: "10.0.2.10".to_string(),
        port: 161,
        use_tls: false,
        trusted_identity_fingerprint: None,
        credentials: base_creds(HostCredentialAuthMethod::SnmpV2c),
        options: HostCollectionOptions::default(),
        settings_version: 1,
    };

    // Poll 1 & Poll 2 (CPU counter delta!) with UCD-SNMP-MIB
    let mock_ucd = Arc::new(MockSnmpHost {
        ucd_enabled: true,
        empty_metrics: false,
        tick: AtomicUsize::new(0),
    });
    for _ in 0..2 {
        let mc = Arc::clone(&mock_ucd);
        let rep = collect_snmp_host(&job, &cache, &Utc::now, move |_, _, _| {
            let m = Arc::clone(&mc);
            async move { Ok(m as Arc<dyn SnmpHostClient>) }
        })
        .await;
        assert!(rep.succeeded);
        assert_eq!(
            rep.summary.as_ref().and_then(|s| s.filesystem_count),
            Some(1)
        );
    }

    // Fallback without UCD-SNMP-MIB (uses hrProcessorLoad + hrStorageRam + hrStorageVirtualMemory)
    let mock_hr = Arc::new(MockSnmpHost {
        ucd_enabled: false,
        empty_metrics: false,
        tick: AtomicUsize::new(0),
    });
    let hr_job = HostCollectionJob {
        host_id: "h-snmp-hr".to_string(),
        ..job.clone()
    };
    let rep_hr = collect_snmp_host(&hr_job, &cache, &Utc::now, move |_, _, _| {
        let m = Arc::clone(&mock_hr);
        async move { Ok(m as Arc<dyn SnmpHostClient>) }
    })
    .await;
    assert!(rep_hr.succeeded);
    assert_eq!(
        rep_hr.summary.as_ref().and_then(|s| s.cpu_percent),
        Some(30.0)
    );

    // Empty agent -> UnsupportedOs
    let mock_empty = Arc::new(MockSnmpHost {
        ucd_enabled: false,
        empty_metrics: true,
        tick: AtomicUsize::new(0),
    });
    let rep_empty = collect_snmp_host(&job, &cache, &Utc::now, move |_, _, _| {
        let m = Arc::clone(&mock_empty);
        async move { Ok(m as Arc<dyn SnmpHostClient>) }
    })
    .await;
    assert_eq!(
        rep_empty.error_code,
        Some(HostCollectionErrorCode::UnsupportedOs)
    );

    // test_snmp_host pass + classified errors (timeout, auth, unreachable, protocol)
    let tjob = HostConnectionTestJob {
        host_connection_test_id: "t-snmp-1".to_string(),
        protocol: Some(HostCollectionProtocol::Snmp),
        raw_protocol: "SNMP".to_string(),
        address: "10.0.2.10".to_string(),
        port: 161,
        use_tls: false,
        trusted_identity_fingerprint: None,
        credentials: base_creds(HostCredentialAuthMethod::SnmpV2c),
    };
    let mc2 = Arc::clone(&mock_ucd);
    assert!(
        test_snmp_host(&tjob, &Utc::now, move |_, _, _| {
            let m = Arc::clone(&mc2);
            async move { Ok(m as Arc<dyn SnmpHostClient>) }
        })
        .await
        .succeeded
    );

    for (msg, is_to, expected) in [
        ("timed out", true, HostCollectionErrorCode::Timeout),
        (
            "Unknown user name USM",
            false,
            HostCollectionErrorCode::AuthenticationFailed,
        ),
        ("ECONNREFUSED", false, HostCollectionErrorCode::Unreachable),
        (
            "malformed ASN.1",
            false,
            HostCollectionErrorCode::ProtocolError,
        ),
    ] {
        let msg_s = msg.to_string();
        assert_eq!(
            test_snmp_host(&tjob, &Utc::now, move |_, _, _| {
                let m = msg_s.clone();
                async move { Err((m, is_to)) }
            })
            .await
            .error_code,
            Some(expected)
        );
    }

    // LiveSnmpHostClient::connect config validation (v2c missing community, v3 missing username, v3 all security levels)
    let mut v2c_bad = base_creds(HostCredentialAuthMethod::SnmpV2c);
    v2c_bad.snmp_community = None;
    assert!(LiveSnmpHostClient::connect("10.0.0.1", 161, &v2c_bad)
        .await
        .is_err());

    let mut v3_bad = base_creds(HostCredentialAuthMethod::SnmpV3);
    v3_bad.username = None;
    assert!(LiveSnmpHostClient::connect("10.0.0.1", 161, &v3_bad)
        .await
        .is_err());

    for (lvl, ap, pp) in [
        ("NoAuthNoPriv", None, None),
        ("AuthNoPriv", Some("SHA256"), None),
        ("AuthPriv", Some("SHA1"), Some("AES128")),
    ] {
        let mut c = base_creds(HostCredentialAuthMethod::SnmpV3);
        c.snmp_v3_security_level = Some(lvl.to_string());
        c.snmp_v3_auth_protocol = ap.map(ToString::to_string);
        c.snmp_v3_auth_key = Some("authpass123".to_string());
        c.snmp_v3_priv_protocol = pp.map(ToString::to_string);
        c.snmp_v3_priv_key = Some("privpass123".to_string());
        assert!(LiveSnmpHostClient::connect("10.0.0.1", 161, &c)
            .await
            .is_ok());
    }

    // infer_os_from_sys_descr all OSes & architectures
    for (descr, os, arch) in [
        ("Windows Hardware x86_64", "windows", Some("x86_64")),
        ("FreeBSD 14 arm64", "freebsd", Some("arm64")),
        ("OpenBSD 7.5 i686", "openbsd", None),
        ("Darwin Kernel Version 23 aarch64", "darwin", Some("arm64")),
        ("SunOS 5.11 sparc", "solaris", None),
        ("AIX 7.3 ppc64le", "aix", None),
        ("Linux amd64", "linux", Some("x86_64")),
    ] {
        let (o, a) = infer_os_from_sys_descr(Some(descr));
        assert_eq!(o, os);
        assert_eq!(a.as_deref(), arch);
    }
    cache.clear();
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. Redfish + SSH + Router + LiveHostHttpClient + Types
// ---------------------------------------------------------------------------

#[tokio::test]
async fn redfish_ssh_router_tls_and_types_cover_remaining_branches() -> TestResult {
    // 1. Redfish full collection (System + Storage/Drives + Chassis/Power/Thermal) + test + errors
    let rf_mode = Arc::new(Mutex::new("ok".to_string()));
    let rfm_c = Arc::clone(&rf_mode);
    let rf_handler: HttpFn = Arc::new(move |req| {
        match rfm_c.lock().as_str() {
            "401" => {
                return Ok(HostHttpResponse {
                    status_code: 401,
                    headers: BTreeMap::new(),
                    body: String::new(),
                })
            }
            "403" => {
                return Ok(HostHttpResponse {
                    status_code: 403,
                    headers: BTreeMap::new(),
                    body: String::new(),
                })
            }
            "500" => {
                return Ok(HostHttpResponse {
                    status_code: 500,
                    headers: BTreeMap::new(),
                    body: String::new(),
                })
            }
            "bad_json" => {
                return Ok(HostHttpResponse {
                    status_code: 200,
                    headers: BTreeMap::new(),
                    body: "not-json".to_string(),
                })
            }
            _ => {}
        }
        let body = match req.path.as_str() {
            "/redfish/v1/Systems" => json!({"Members": [{"@odata.id": "/redfish/v1/Systems/1"}]}),
            "/redfish/v1/Systems/1" => json!({
                "HostName": "bm-node-01",
                "Manufacturer": "Dell Inc.",
                "Model": "PowerEdge R750",
                "SerialNumber": "SRVTAG1",
                "BiosVersion": "2.1.0",
                "PowerState": "On",
                "Status": {"State": "Enabled", "Health": "OK"},
                "ProcessorSummary": {"LogicalProcessorCount": 64},
                "MemorySummary": {"TotalSystemMemoryGiB": 256.0},
                "Storage": {"@odata.id": "/redfish/v1/Systems/1/Storage"}
            }),
            "/redfish/v1/Systems/1/Storage" => {
                json!({"Members": [{"@odata.id": "/redfish/v1/Systems/1/Storage/RAID"}]})
            }
            "/redfish/v1/Systems/1/Storage/RAID" => {
                json!({"Drives": [{"@odata.id": "/redfish/v1/Systems/1/Storage/Drives/0"}]})
            }
            "/redfish/v1/Systems/1/Storage/Drives/0" => json!({
                "Name": "NVMe-0",
                "Model": "MZQL21T9",
                "SerialNumber": "S123",
                "CapacityBytes": 1_920_383_410_176.0,
                "Status": {"State": "Enabled", "Health": "Warning"}
            }),
            "/redfish/v1/Chassis" => json!({"Members": [{"@odata.id": "/redfish/v1/Chassis/1"}]}),
            "/redfish/v1/Chassis/1" => json!({
                "Name": "System.Embedded.1",
                "Power": {"@odata.id": "/redfish/v1/Chassis/1/Power"},
                "Thermal": {"@odata.id": "/redfish/v1/Chassis/1/Thermal"}
            }),
            "/redfish/v1/Chassis/1/Power" => json!({
                "PowerControl": [{"Name": "System Power", "PowerConsumedWatts": 320.0}],
                "PowerSupplies": [{"Name": "PSU1", "Status": {"State": "Enabled", "Health": "OK"}, "PowerOutputWatts": 160.0}]
            }),
            "/redfish/v1/Chassis/1/Thermal" => json!({
                "Temperatures": [{"Name": "Inlet", "ReadingCelsius": 24.0, "Status": {"State": "Enabled", "Health": "OK"}}],
                "Fans": [{"Name": "Fan1", "Reading": 4200.0, "ReadingUnits": "RPM", "Status": {"State": "Enabled", "Health": "Critical"}}]
            }),
            _ => json!({}),
        };
        Ok(HostHttpResponse {
            status_code: 200,
            headers: BTreeMap::new(),
            body: body.to_string(),
        })
    });

    let rf_factory = {
        let h = Arc::clone(&rf_handler);
        move |_a: &str, _p: u16, _t: bool, _f: Option<&str>| {
            let hc = Arc::clone(&h);
            async move { Ok(Arc::new(MockHostHttp { handler: hc }) as Arc<dyn HostHttpClient>) }
        }
    };
    let rf_job = HostCollectionJob {
        host_id: "h-rf-1".to_string(),
        host_name: "BM Node 01".to_string(),
        host_identifier: "bm-node-01".to_string(),
        collection_interval_in_minutes: 5,
        protocol: Some(HostCollectionProtocol::Redfish),
        raw_protocol: "Redfish".to_string(),
        address: "10.0.3.10".to_string(),
        port: 443,
        use_tls: true,
        trusted_identity_fingerprint: None,
        credentials: base_creds(HostCredentialAuthMethod::RedfishBasic),
        options: HostCollectionOptions::default(),
        settings_version: 1,
    };
    let rf_rep = collect_redfish_host(&rf_job, &Utc::now, rf_factory.clone()).await;
    assert!(rf_rep.succeeded);
    assert_eq!(
        rf_rep
            .summary
            .as_ref()
            .and_then(|s| s.manufacturer.as_deref()),
        Some("Dell Inc.")
    );

    let rf_tjob = HostConnectionTestJob {
        host_connection_test_id: "t-rf-1".to_string(),
        protocol: Some(HostCollectionProtocol::Redfish),
        raw_protocol: "Redfish".to_string(),
        address: "10.0.3.10".to_string(),
        port: 443,
        use_tls: true,
        trusted_identity_fingerprint: None,
        credentials: base_creds(HostCredentialAuthMethod::RedfishBasic),
    };
    assert!(
        test_redfish_host(&rf_tjob, &Utc::now, rf_factory.clone())
            .await
            .succeeded
    );

    for (m, expected) in [
        ("401", HostCollectionErrorCode::AuthenticationFailed),
        ("403", HostCollectionErrorCode::PermissionDenied),
        ("500", HostCollectionErrorCode::ProtocolError),
        ("bad_json", HostCollectionErrorCode::ProtocolError),
    ] {
        *rf_mode.lock() = m.to_string();
        assert_eq!(
            collect_redfish_host(&rf_job, &Utc::now, rf_factory.clone())
                .await
                .error_code,
            Some(expected)
        );
    }
    *rf_mode.lock() = "ok".to_string();
    assert_eq!(
        collect_redfish_host(
            &HostCollectionJob {
                credentials: HostCollectionCredentials {
                    username: None,
                    ..base_creds(HostCredentialAuthMethod::RedfishBasic)
                },
                ..rf_job.clone()
            },
            &Utc::now,
            rf_factory.clone()
        )
        .await
        .error_code,
        Some(HostCollectionErrorCode::AuthenticationFailed)
    );
    assert_eq!(
        test_redfish_host(
            &HostConnectionTestJob {
                credentials: HostCollectionCredentials {
                    password: None,
                    ..base_creds(HostCredentialAuthMethod::RedfishBasic)
                },
                ..rf_tjob.clone()
            },
            &Utc::now,
            rf_factory
        )
        .await
        .error_code,
        Some(HostCollectionErrorCode::AuthenticationFailed)
    );
    assert_eq!(
        map_redfish_health_code(Some(&json!({"State": "Absent", "Health": "OK"}))),
        None
    );
    assert_eq!(
        map_redfish_health_code(Some(
            &json!({"State": "Enabled", "HealthRollup": "Critical"})
        )),
        Some(2.0)
    );
    assert_eq!(map_redfish_power_state(Some("PoweringOff")), Some(0.0));
    assert_eq!(map_redfish_power_state(Some("Unknown")), None);
    let _ = build_redfish_host_snapshot(&RedfishCollectedData::default(), "bm-empty", 1000);

    // 2. SSH command builder, parser fallbacks (df -k, mountpoint filters, UnsupportedOs), LiveSshCommandExecutor cred & closed-port checks
    let cmd_all = build_ssh_read_only_command(&HostCollectionOptions {
        collect_processes: Some(true),
        collect_services: Some(false),
        max_processes: Some(10),
        ..Default::default()
    });
    assert!(cmd_all.contains("TOP_PROCESSES") && !cmd_all.contains("SYSTEMD_UNITS"));
    let cmd_test = build_ssh_read_only_command(&HostCollectionOptions::default());
    assert!(cmd_test.contains("PROC_NET_DEV") && !cmd_test.contains("TOP_PROCESSES"));
    assert!(parse_proc_stat("cpu  1 2").is_none());
    let _ = compute_cpu_utilization_from_counters(
        RawCpuCounters {
            user: 10.0,
            nice: 0.0,
            system: 5.0,
            idle: 85.0,
            iowait: 0.0,
            irq: 0.0,
            softirq: 0.0,
            steal: 0.0,
        },
        Some(RawCpuCounters {
            user: 50.0,
            nice: 0.0,
            system: 5.0,
            idle: 85.0,
            iowait: 0.0,
            irq: 0.0,
            softirq: 0.0,
            steal: 0.0,
        }),
    );
    let sections = split_sections("===ONEUPTIME_SECTION:UNAME===\r\nLinux\r\n");
    assert_eq!(sections.get("UNAME").map(|s| s.trim()), Some("Linux"));
    let df_k = "===ONEUPTIME_SECTION:DF_BYTES===\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/vda1 100000 40000 60000 40% /\n/dev/vdb1 200000 50000 150000 25% /data\n";
    let parsed_dfk = parse_ssh_probe_output(
        df_k,
        "h1",
        1000,
        None,
        None,
        &HostCollectionOptions {
            include_mountpoints: Some(vec!["/data".into()]),
            exclude_mountpoints: Some(vec!["/".into()]),
            ..Default::default()
        },
    );
    assert_eq!(parsed_dfk.snapshot.filesystems.len(), 1);
    assert_eq!(parsed_dfk.snapshot.filesystems[0].mountpoint, "/data");

    let mut rfc_key = Vec::new();
    rfc_key.extend_from_slice(&(11u32).to_be_bytes());
    rfc_key.extend_from_slice(b"ssh-ed25519");
    rfc_key.extend_from_slice(&[1, 2, 3, 4]);
    let id = extract_ssh_host_key_identity(&rfc_key);
    assert_eq!(id.key_type.as_deref(), Some("ssh-ed25519"));
    assert!(id.ssh_fingerprint.is_some());

    let live_ssh = LiveSshCommandExecutor::for_local_tests();
    let res_no_key = live_ssh
        .execute(
            "127.0.0.1",
            22,
            &base_creds(HostCredentialAuthMethod::SshKey),
            None,
            "id",
        )
        .await;
    assert_eq!(
        res_no_key.error_code,
        Some(HostCollectionErrorCode::AuthenticationFailed)
    );
    let mut bad_key = base_creds(HostCredentialAuthMethod::SshKey);
    bad_key.ssh_private_key = Some("not-a-pem".to_string());
    assert_eq!(
        live_ssh
            .execute("127.0.0.1", 22, &bad_key, None, "id")
            .await
            .error_code,
        Some(HostCollectionErrorCode::AuthenticationFailed)
    );
    let mut no_pw = base_creds(HostCredentialAuthMethod::SshPassword);
    no_pw.password = None;
    assert_eq!(
        live_ssh
            .execute("127.0.0.1", 22, &no_pw, None, "id")
            .await
            .error_code,
        Some(HostCollectionErrorCode::AuthenticationFailed)
    );
    assert_eq!(
        live_ssh
            .execute(
                "127.0.0.1",
                22,
                &base_creds(HostCredentialAuthMethod::WinRmBasic),
                None,
                "id"
            )
            .await
            .error_code,
        Some(HostCollectionErrorCode::AuthenticationFailed)
    );
    let closed_tcp = TcpListener::bind("127.0.0.1:0").await?;
    let closed_p = closed_tcp.local_addr()?.port();
    drop(closed_tcp);
    assert_eq!(
        live_ssh
            .execute(
                "127.0.0.1",
                closed_p,
                &base_creds(HostCredentialAuthMethod::SshPassword),
                None,
                "id"
            )
            .await
            .error_code,
        Some(HostCollectionErrorCode::Unreachable)
    );
    let prod_ssh = LiveSshCommandExecutor::default();
    assert_eq!(
        prod_ssh
            .execute(
                "127.0.0.1",
                22,
                &base_creds(HostCredentialAuthMethod::SshPassword),
                None,
                "id"
            )
            .await
            .error_code,
        Some(HostCollectionErrorCode::ProtocolError)
    );

    // 3. HostCollectorRouter (unsupported protocol + enforce_payload_limit + HostCollectorState::reset + production deps)
    #[derive(Debug)]
    struct EmptySshExec;
    #[async_trait]
    impl SshCommandExecutor for EmptySshExec {
        async fn execute(
            &self,
            _: &str,
            _: u16,
            _: &HostCollectionCredentials,
            _: Option<&str>,
            _: &str,
        ) -> SshExecResult {
            SshExecResult {
                succeeded: true,
                stdout: Some(String::new()),
                error_code: None,
                error_message: None,
                presented_identity: None,
            }
        }
    }
    let router_deps = HostCollectorDeps {
        create_http_client: Arc::new(move |_, _, _, _| {
            let hc = Arc::clone(&rf_handler);
            Box::pin(async move {
                Ok(Arc::new(MockHostHttp { handler: hc }) as Arc<dyn HostHttpClient>)
            })
        }),
        ssh_executor: Arc::new(EmptySshExec),
        create_snmp_client: Arc::new(|_, _, _| Box::pin(async { Err(("nope".into(), false)) })),
        now: Arc::new(Utc::now),
        max_payload_bytes: 50, // triggers enforce_payload_limit -> PayloadTooLarge!
    };
    let state = HostCollectorState::default();
    let ssh_empty_job = HostCollectionJob {
        protocol: Some(HostCollectionProtocol::Ssh),
        raw_protocol: "SSH".to_string(),
        ..rf_job.clone()
    };
    assert_eq!(
        HostCollectorRouter::collect_with_deps(&ssh_empty_job, &state, &router_deps)
            .await
            .error_code,
        Some(HostCollectionErrorCode::UnsupportedOs)
    );
    assert_eq!(
        HostCollectorRouter::collect_with_deps(&rf_job, &state, &router_deps)
            .await
            .error_code,
        Some(HostCollectionErrorCode::PayloadTooLarge)
    );
    let unsup_job = HostCollectionJob {
        protocol: None,
        raw_protocol: "Telnet".to_string(),
        ..rf_job.clone()
    };
    assert_eq!(
        HostCollectorRouter::collect_with_deps(&unsup_job, &state, &router_deps)
            .await
            .error_code,
        Some(HostCollectionErrorCode::ProtocolError)
    );
    let unsup_test = HostConnectionTestJob {
        protocol: None,
        raw_protocol: "Telnet".to_string(),
        ..rf_tjob
    };
    assert_eq!(
        HostCollectorRouter::test_with_deps(&unsup_test, &router_deps)
            .await
            .error_code,
        Some(HostCollectionErrorCode::ProtocolError)
    );
    state.reset();
    let prod_deps = HostCollectorDeps::production(TrustedCas::default());
    assert!(format!("{prod_deps:?}").contains("HostCollectorDeps"));

    // 4. LiveHostHttpClient over local HTTPS (untrusted -> changed -> pinned OK) & Plain HTTP + HostTransportError::into_mapped
    let (cert_der, key_der) = self_signed_localhost_leaf()?;
    let fp = Sha256::digest(&cert_der)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    let server_cfg = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(cert_der)], key_der)?,
    );
    let acceptor = TlsAcceptor::from(server_cfg);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        for _ in 0..3 {
            if let Ok((stream, _)) = listener.accept().await {
                let acc = acceptor.clone();
                tokio::spawn(async move {
                    if let Ok(mut tls) = acc.accept(stream).await {
                        let mut buf = [0u8; 512];
                        let _ = tls.read(&mut buf).await;
                        let _ = tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await;
                        let _ = tls.shutdown().await;
                    }
                });
            }
        }
    });
    let req = HostHttpRequest {
        method: "GET".into(),
        path: "/".into(),
        headers: BTreeMap::new(),
        body: None,
    };
    let c_untr = LiveHostHttpClient::new(
        "localhost".into(),
        port,
        true,
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        None,
        TrustedCas::default(),
    );
    assert!(matches!(
        c_untr.request(req.clone()).await,
        Err(HostTransportError::CertificateUntrusted { .. })
    ));
    let wrong_fp = vec!["00"; 32].join(":");
    let c_chg = LiveHostHttpClient::new(
        "localhost".into(),
        port,
        true,
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        Some(wrong_fp),
        TrustedCas::default(),
    );
    assert!(matches!(
        c_chg.request(req.clone()).await,
        Err(HostTransportError::CertificateChanged { .. })
    ));
    let c_ok = LiveHostHttpClient::new(
        "localhost".into(),
        port,
        true,
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        Some(fp),
        TrustedCas::default(),
    );
    assert_eq!(
        c_ok.request(req).await.map(|r| r.status_code).ok(),
        Some(200)
    );
    let _ = srv.await;

    let pc = PresentedCertificate {
        fingerprint256: "AA:BB".into(),
        subject: "CN=h".into(),
        issuer: "CN=h".into(),
        valid_from: None,
        valid_to: None,
        subject_alt_name: None,
        is_self_signed: true,
        verification_error: None,
    };
    let pid = Box::new(presented_identity_from_vmware_cert(&pc));
    assert_eq!(
        HostTransportError::CertificateUntrusted {
            message: "u".into(),
            identity: pid.clone()
        }
        .into_mapped()
        .error_code,
        HostCollectionErrorCode::CertificateUntrusted
    );
    assert_eq!(
        HostTransportError::CertificateChanged {
            message: "c".into(),
            identity: pid
        }
        .into_mapped()
        .error_code,
        HostCollectionErrorCode::CertificateChanged
    );
    assert_eq!(
        HostTransportError::Timeout("t".into())
            .into_mapped()
            .error_code,
        HostCollectionErrorCode::Timeout
    );
    assert_eq!(
        HostTransportError::Unreachable {
            code: "E".into(),
            message: "m".into()
        }
        .into_mapped()
        .error_code,
        HostCollectionErrorCode::Unreachable
    );
    assert_eq!(
        HostTransportError::InvalidTarget("i".into())
            .into_mapped()
            .error_code,
        HostCollectionErrorCode::ProtocolError
    );
    assert!(resolve_pinned_addresses("", 22).await.is_err());

    // 5. Types parsers & protocol helpers
    for p in [
        HostCollectionProtocol::Ssh,
        HostCollectionProtocol::WinRm,
        HostCollectionProtocol::Snmp,
        HostCollectionProtocol::Redfish,
    ] {
        assert_eq!(HostCollectionProtocol::parse(p.as_str()), Some(p));
        let _ = p.default_port(Some(false));
        let _ = p.default_port(Some(true));
        let _ = p.default_use_tls();
        let _ = p.default_auth_method();
    }
    let parsed_cj = parse_collection_job(&json!({
        "hostId": "h1", "hostIdentifier": "h1", "protocol": "SSH", "address": "10.0.0.1",
        "credentials": {"authMethod": "SshPassword", "username": "u", "password": "p"}
    }));
    assert!(parsed_cj.is_some());
    let parsed_tj = parse_connection_test_job(&json!({
        "hostConnectionTestId": "t1", "protocol": "WinRM", "address": "10.0.0.2", "useTls": false,
        "credentials": {"authMethod": "WinRmBasic", "username": "u", "password": "p"}
    }));
    assert_eq!(parsed_tj.map(|j| j.port), Some(5985));
    let _ = ChronoDuration::seconds(1);
    let _ = std::mem::size_of::<DateTime<Utc>>();
    let _ = std::mem::size_of::<Value>();
    Ok(())
}

#[tokio::test]
async fn host_d5_covers_live_ssh_executor_connect_banner_key_and_error_paths() -> TestResult {
    let exec = LiveSshCommandExecutor::for_local_tests();

    // 1. Missing / empty address & refused port -> Unreachable
    let empty_addr = exec
        .execute(
            "",
            22,
            &base_creds(HostCredentialAuthMethod::SshPassword),
            None,
            "id",
        )
        .await;
    assert_eq!(
        empty_addr.error_code,
        Some(HostCollectionErrorCode::ProtocolError)
    );

    let closed_l = TcpListener::bind("127.0.0.1:0").await?;
    let closed_p = closed_l.local_addr()?.port();
    drop(closed_l);
    let refused = exec
        .execute(
            "127.0.0.1",
            closed_p,
            &base_creds(HostCredentialAuthMethod::SshPassword),
            None,
            "id",
        )
        .await;
    assert_eq!(
        refused.error_code,
        Some(HostCollectionErrorCode::Unreachable)
    );

    // 2. TCP server that sends invalid SSH banner -> ProtocolError/Unreachable
    let bad_l = TcpListener::bind("127.0.0.1:0").await?;
    let bad_p = bad_l.local_addr()?.port();
    let bad_srv = tokio::spawn(async move {
        for _ in 0..2 {
            if let Ok((mut s, _)) = bad_l.accept().await {
                let _ = s.write_all(b"NOT-SSH-AT-ALL\r\n").await;
                let _ = s.shutdown().await;
            }
        }
    });
    let bad_banner = exec
        .execute(
            "127.0.0.1",
            bad_p,
            &base_creds(HostCredentialAuthMethod::SshPassword),
            None,
            "id",
        )
        .await;
    assert!(!bad_banner.succeeded);

    // 3. Invalid PEM private key on SshKey auth method -> AuthenticationFailed before network/auth
    let mut bad_key_creds = base_creds(HostCredentialAuthMethod::SshKey);
    bad_key_creds.ssh_private_key = Some(
        "-----BEGIN OPENSSH PRIVATE KEY-----\ngarbage\n-----END OPENSSH PRIVATE KEY-----".into(),
    );
    let bad_key_res = exec
        .execute("127.0.0.1", bad_p, &bad_key_creds, None, "id")
        .await;
    assert!(!bad_key_res.succeeded);

    // 4. Empty username / missing password / missing private key
    let mut no_user = base_creds(HostCredentialAuthMethod::SshPassword);
    no_user.username = None;
    assert!(
        !exec
            .execute("127.0.0.1", closed_p, &no_user, None, "id")
            .await
            .succeeded
    );
    let mut no_pw = base_creds(HostCredentialAuthMethod::SshPassword);
    no_pw.password = None;
    assert!(
        !exec
            .execute("127.0.0.1", closed_p, &no_pw, None, "id")
            .await
            .succeeded
    );

    // 5. Production HostCollectorRouter::collect & ::test dispatch (loopback refused fast across WinRM/SNMP/Redfish/SSH!)
    let state = HostCollectorState::default();
    let cas = TrustedCas::default();
    for (proto, raw, method) in [
        (
            HostCollectionProtocol::Ssh,
            "SSH",
            HostCredentialAuthMethod::SshPassword,
        ),
        (
            HostCollectionProtocol::WinRm,
            "WinRM",
            HostCredentialAuthMethod::WinRmBasic,
        ),
        (
            HostCollectionProtocol::Snmp,
            "SNMP",
            HostCredentialAuthMethod::SnmpV2c,
        ),
        (
            HostCollectionProtocol::Redfish,
            "Redfish",
            HostCredentialAuthMethod::RedfishBasic,
        ),
    ] {
        let mut c = base_creds(method);
        c.protocol = proto;
        let cj = HostCollectionJob {
            host_id: "h-prod".into(),
            host_identifier: "h-prod".into(),
            host_name: "prod".into(),
            protocol: Some(proto),
            raw_protocol: raw.into(),
            address: "127.0.0.1".into(),
            port: closed_p,
            use_tls: false,
            trusted_identity_fingerprint: None,
            credentials: c.clone(),
            options: HostCollectionOptions::default(),
            settings_version: 1,
            collection_interval_in_minutes: 5,
        };
        let crep = HostCollectorRouter::collect(&cj, &state, cas.clone()).await;
        assert!(!crep.succeeded);
        let tj = HostConnectionTestJob {
            host_connection_test_id: "t-prod".into(),
            protocol: Some(proto),
            raw_protocol: raw.into(),
            address: "127.0.0.1".into(),
            port: closed_p,
            use_tls: false,
            trusted_identity_fingerprint: None,
            credentials: c,
        };
        let trep = HostCollectorRouter::test(&tj, cas.clone()).await;
        assert!(!trep.succeeded);
    }

    bad_srv.abort();
    Ok(())
}

#[test]
fn a_hosts_answer_is_read_once_from_start_to_end() {
    assert_eq!(
        decode_xml_entities("&#x10FFFF;&#1114111;&#x0010FFFF; & ;&lt"),
        "\u{10FFFF}\u{10FFFF}&#x0010FFFF; & ;&lt"
    );
    let answer = "&".repeat(8 << 20);
    assert!(decode_xml_entities(&answer) == answer);
}
