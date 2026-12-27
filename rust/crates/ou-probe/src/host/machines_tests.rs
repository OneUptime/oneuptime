//! What the probe reads of machines that answer as these tests write down: a machine with a shell,
//! which the probe's own script runs on, and a Windows server.

use super::ssh::{build_ssh_read_only_command, parse_ssh_probe_output, ParsedSshHostTelemetry};
use super::tls::{HostHttpClient, HostHttpRequest, HostHttpResponse, HostTransportError};
use super::types::{
    HostCollectionCredentials, HostCollectionErrorCode, HostCollectionJob, HostCollectionOptions,
    HostCollectionProtocol, HostCollectionReport, HostCollectionSummary, HostConnectionTestJob,
    HostConnectionTestReport, HostCredentialAuthMethod,
};
use super::unread::{self, Part};
use super::winrm::{collect_winrm_host, test_winrm_host};
use async_trait::async_trait;
use chrono::Utc;
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const NOW_MS: i64 = 1_800_000_000_000;

/// A machine with a shell: each command it knows, with its words, and what that prints. The same
/// program with other words fails without a word.
struct Machine<'a> {
    answers: &'a [(&'a str, &'a str)],
}

impl Machine<'_> {
    /// The machine's programs, as functions the shell finds before the programs of this one.
    fn programs(&self) -> String {
        let mut programs: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
        for &(command, answer) in self.answers {
            let (program, words) = command.split_once(' ').unwrap_or((command, ""));
            programs.entry(program).or_default().push((words, answer));
        }
        let mut text = String::new();
        for (program, answers) in programs {
            text.push_str(&format!("{program}() {{\ncase \"$*\" in\n"));
            for (words, answer) in answers {
                text.push_str(&format!(
                    "'{words}') command cat <<'THE_ANSWER'\n{answer}\nTHE_ANSWER\n;;\n"
                ));
            }
            text.push_str("*) return 1 ;;\nesac\n}\n");
        }
        text
    }

    /// What the probe reads of it over SSH.
    fn read(
        &self,
        options: &HostCollectionOptions,
        is_test: bool,
    ) -> TestResult<ParsedSshHostTelemetry> {
        let script = build_ssh_read_only_command(options, is_test);
        let ran = Command::new("sh")
            .arg("-c")
            .arg(format!("{}{script}", self.programs()))
            .output()?;
        let said = String::from_utf8(ran.stdout)?;
        Ok(parse_ssh_probe_output(
            &said,
            "10.0.1.10",
            NOW_MS,
            None,
            None,
            options,
        ))
    }
}

/// The columns of one row, each with its value.
type Columns<'a> = &'a [(&'a str, &'a str)];

/// An answer of Windows that is no rows: its status and what is in its fault.
type Fault<'a> = (u16, &'a str);

/// A Windows server: the rows it gives of each class, and the classes it has a fault for.
struct WindowsServer<'a> {
    classes: &'a [(&'a str, &'a [Columns<'a>])],
    faults: &'a [(&'a str, Fault<'a>)],
}

impl WindowsServer<'_> {
    /// The client of a server that answers a query with the columns it names, as Windows does.
    fn client(&self) -> Arc<dyn HostHttpClient> {
        let classes = self
            .classes
            .iter()
            .map(|(class, rows)| {
                let rows = rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|(column, value)| ((*column).to_string(), (*value).to_string()))
                            .collect()
                    })
                    .collect();
                ((*class).to_string(), rows)
            })
            .collect();
        let faults = self
            .faults
            .iter()
            .map(|(class, (status, fault))| ((*class).to_string(), (*status, (*fault).to_string())))
            .collect();
        Arc::new(WindowsClient { classes, faults })
    }

    /// What a probe reports that collects it.
    async fn collect(&self, options: HostCollectionOptions) -> HostCollectionReport {
        let test = windows_test_job();
        let job = HostCollectionJob {
            host_id: "host-1".to_string(),
            host_identifier: "web-frankfurt-prod-01".to_string(),
            host_name: "web-frankfurt-prod-01".to_string(),
            raw_protocol: test.raw_protocol,
            protocol: test.protocol,
            address: test.address,
            port: test.port,
            use_tls: test.use_tls,
            credentials: test.credentials,
            trusted_identity_fingerprint: None,
            collection_interval_in_minutes: 1,
            options,
            settings_version: 1,
        };
        let client = self.client();
        collect_winrm_host(&job, &Utc::now, |_, _, _, _| async move { Ok(client) }).await
    }

    /// What a probe reports of its connection test.
    async fn test(&self) -> HostConnectionTestReport {
        let client = self.client();
        test_winrm_host(&windows_test_job(), &Utc::now, |_, _, _, _| async move {
            Ok(client)
        })
        .await
    }
}

#[derive(Debug)]
struct WindowsClient {
    classes: BTreeMap<String, Vec<Vec<(String, String)>>>,
    faults: BTreeMap<String, (u16, String)>,
}

#[async_trait]
impl HostHttpClient for WindowsClient {
    async fn request(
        &self,
        request: HostHttpRequest,
    ) -> Result<HostHttpResponse, HostTransportError> {
        let body = request.body.unwrap_or_default();
        let asked = body.split_once("SELECT ").map_or("", |(_, rest)| rest);
        let (columns, from) = asked.split_once(" FROM ").unwrap_or_default();
        let columns: Vec<&str> = columns.split(", ").collect();
        let class: String = from
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if let Some((status_code, fault)) = self.faults.get(&class) {
            return Ok(HostHttpResponse {
                status_code: *status_code,
                headers: BTreeMap::new(),
                body: format!(
                    "<s:Envelope><s:Body><s:Fault>{fault}</s:Fault></s:Body></s:Envelope>"
                ),
            });
        }
        let mut rows = String::new();
        for row in self.classes.get(&class).into_iter().flatten() {
            rows.push_str("<p:Row>");
            for (column, value) in row {
                if columns.contains(&column.as_str()) {
                    rows.push_str(&format!("<p:{column}>{value}</p:{column}>"));
                }
            }
            rows.push_str("</p:Row>");
        }
        Ok(HostHttpResponse {
            status_code: 200,
            headers: BTreeMap::new(),
            body: format!("<s:Envelope><s:Body><n:EnumerateResponse><w:Items>{rows}</w:Items><n:EndOfSequence/></n:EnumerateResponse></s:Body></s:Envelope>"),
        })
    }
}

fn windows_test_job() -> HostConnectionTestJob {
    HostConnectionTestJob {
        host_connection_test_id: "test-1".to_string(),
        raw_protocol: "WinRM".to_string(),
        protocol: Some(HostCollectionProtocol::WinRm),
        address: "10.0.2.20".to_string(),
        port: 5986,
        use_tls: true,
        credentials: HostCollectionCredentials {
            protocol: HostCollectionProtocol::WinRm,
            auth_method: HostCredentialAuthMethod::WinRmBasic,
            username: Some("monitor".to_string()),
            password: Some("secret".to_string()),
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
    }
}

/// A host is added under the name that a collector on it would send, so that it stays one host
/// when a collector takes over: what the machine calls itself, not its full name.
#[test]
fn a_test_over_ssh_names_the_host_as_its_collector_would() -> TestResult {
    let machine = Machine {
        answers: &[
            ("uname -n", "web-prod-01"),
            ("hostname -f", "web-prod-01.example.com"),
            ("hostname", "web-prod-01"),
        ],
    };
    let read = machine.read(&HostCollectionOptions::default(), true)?;
    assert_eq!(read.summary.hostname.as_deref(), Some("web-prod-01"));
    Ok(())
}

/// Windows keeps a name of 15 characters beside the whole one, which is what its collector sends.
#[tokio::test]
async fn a_test_of_a_windows_server_names_it_as_its_collector_would() -> TestResult {
    let server = WindowsServer {
        classes: &[
            (
                "Win32_OperatingSystem",
                &[&[
                    ("Caption", "Windows Server 2025"),
                    ("CSName", "WEB-FRANKFURT-P"),
                ]],
            ),
            (
                "Win32_ComputerSystem",
                &[&[
                    ("Name", "WEB-FRANKFURT-P"),
                    ("DNSHostName", "web-frankfurt-prod-01"),
                ]],
            ),
        ],
        faults: &[],
    };
    let report = server.test().await;
    assert!(report.succeeded, "{report:?}");
    assert_eq!(
        report
            .summary
            .and_then(|summary| summary.hostname)
            .as_deref(),
        Some("web-frankfurt-prod-01")
    );
    Ok(())
}

/// A server that gives everything it is asked for.
const WINDOWS_ROWS: &[(&str, &[Columns])] = &[
    (
        "Win32_OperatingSystem",
        &[&[
            ("Caption", "Windows Server 2025"),
            ("TotalVisibleMemorySize", "16777216"),
            ("FreePhysicalMemory", "4194304"),
            ("CSName", "WEB-FRANKFURT-P"),
        ]],
    ),
    (
        "Win32_ComputerSystem",
        &[&[
            ("DNSHostName", "web-frankfurt-prod-01"),
            ("NumberOfLogicalProcessors", "8"),
        ]],
    ),
    (
        "Win32_PerfFormattedData_PerfOS_Processor",
        &[&[("Name", "_Total"), ("PercentProcessorTime", "35")]],
    ),
    (
        "Win32_LogicalDisk",
        &[&[
            ("DeviceID", "C:"),
            ("FileSystem", "NTFS"),
            ("Size", "107374182400"),
            ("FreeSpace", "53687091200"),
            ("DriveType", "3"),
        ]],
    ),
    (
        "Win32_PerfRawData_Tcpip_NetworkInterface",
        &[&[
            ("Name", "Ethernet0"),
            ("BytesReceivedPersec", "100000"),
            ("BytesSentPersec", "200000"),
        ]],
    ),
    (
        "Win32_PerfRawData_PerfDisk_LogicalDisk",
        &[&[
            ("Name", "C:"),
            ("DiskReadBytesPersec", "50000"),
            ("DiskWriteBytesPersec", "25000"),
        ]],
    ),
    (
        "Win32_Service",
        &[
            &[
                ("Name", "WinRM"),
                ("State", "Running"),
                ("StartMode", "Auto"),
            ],
            &[
                ("Name", "Spooler"),
                ("State", "Stopped"),
                ("StartMode", "Manual"),
            ],
        ],
    ),
];

/// Every way in which Windows refuses an account what it asks of WMI. Its words are those of the
/// server's language.
const REFUSALS: &[Fault] = &[
    (
        500,
        r#"<s:Code><s:Value>s:Sender</s:Value><s:Subcode><s:Value>w:AccessDenied</s:Value></s:Subcode></s:Code><s:Reason><s:Text xml:lang="en-US">Access is denied. </s:Text></s:Reason><s:Detail><f:WSManFault Code="5"><f:Message>Access is denied. </f:Message></f:WSManFault></s:Detail>"#,
    ),
    (
        500,
        "<s:Reason><s:Text>The WS-Management service cannot process the request. The WMI service returned an 'access denied' error. </s:Text></s:Reason>",
    ),
    (
        500,
        "<s:Reason><s:Text>The WS-Management service cannot process the request. The WMI provider returned an &apos;access denied&apos; error. </s:Text></s:Reason>",
    ),
    (
        500,
        r#"<s:Code><s:Value>s:Sender</s:Value><s:Subcode><s:Value>w:AccessDenied</s:Value></s:Subcode></s:Code><s:Reason><s:Text xml:lang="de-DE">Zugriff verweigert</s:Text></s:Reason>"#,
    ),
    (
        500,
        r#"<s:Reason><s:Text xml:lang="de-DE">Zugriff verweigert</s:Text></s:Reason><s:Detail><f:WSManFault Code="5"/></s:Detail>"#,
    ),
    (
        500,
        r#"<s:Reason><s:Text xml:lang="de-DE">Zugriff verweigert</s:Text></s:Reason><s:Detail><f:WSManFault Code="2150859012"/></s:Detail>"#,
    ),
    (
        500,
        "<s:Reason><s:Text>unknown error: HRESULT 0x80041003</s:Text></s:Reason>",
    ),
    (
        200,
        "<s:Reason><s:Text>Access is denied</s:Text></s:Reason>",
    ),
];

const COUNTERS: [&str; 3] = [
    "Win32_PerfFormattedData_PerfOS_Processor",
    "Win32_PerfRawData_Tcpip_NetworkInterface",
    "Win32_PerfRawData_PerfDisk_LogicalDisk",
];

/// The metrics of a report, by name.
fn metrics_of(report: &HostCollectionReport) -> BTreeSet<&str> {
    report
        .resource_metrics
        .iter()
        .flatten()
        .filter_map(|resource| resource.get("scopeMetrics")?.as_array())
        .flatten()
        .filter_map(|scope| scope.get("metrics")?.as_array())
        .flatten()
        .filter_map(|metric| metric.get("name")?.as_str())
        .collect()
}

/// What a summary says was not read.
fn left_out(summary: Option<&HostCollectionSummary>) -> Vec<&str> {
    summary
        .and_then(|summary| summary.warnings.as_ref())
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect()
}

/// The server with other rows of one class.
fn windows_with<'a>(class: &str, rows: &'a [Columns<'a>]) -> Vec<(&'a str, &'a [Columns<'a>])> {
    WINDOWS_ROWS
        .iter()
        .map(|&(name, given)| (name, if name == class { rows } else { given }))
        .collect()
}

/// Services need more rights than the rest. Without them the rest is collected, and the host and
/// its connection test say what is missing, however Windows words its refusal.
#[tokio::test]
async fn services_that_windows_refuses_never_end_the_rest() {
    for &fault in REFUSALS {
        let server = WindowsServer {
            classes: WINDOWS_ROWS,
            faults: &[("Win32_Service", fault)],
        };
        let report = server.collect(HostCollectionOptions::default()).await;
        assert!(report.succeeded, "{fault:?}: {report:?}");
        let metrics = metrics_of(&report);
        for metric in [
            "system.cpu.utilization",
            "system.memory.usage",
            "system.filesystem.usage",
            "system.network.io",
            "system.disk.io",
        ] {
            assert!(metrics.contains(metric), "{fault:?}: {metrics:?}");
        }
        assert!(!metrics.contains("windows.service.status"), "{fault:?}");
        assert_eq!(
            left_out(report.summary.as_ref()),
            [unread::WINDOWS_SERVICES],
            "{fault:?}"
        );

        let test = server.test().await;
        assert!(test.succeeded, "{fault:?}: {test:?}");
        assert_eq!(
            left_out(test.summary.as_ref()),
            [unread::WINDOWS_SERVICES],
            "{fault:?}"
        );
    }
}

/// Windows leaves the services an account may not see out of its list without a word.
#[tokio::test]
async fn services_that_windows_does_not_show_are_said_to_be_missing() {
    let one: &[Columns] = &[&[("Name", "Spooler"), ("State", "Running")]];
    for (shown, said) in [
        (&[] as &[Columns], unread::WINDOWS_SERVICES),
        (one, unread::SOME_WINDOWS_SERVICES),
    ] {
        let server = WindowsServer {
            classes: &windows_with("Win32_Service", shown),
            faults: &[],
        };
        let report = server.collect(HostCollectionOptions::default()).await;
        assert_eq!(left_out(report.summary.as_ref()), [said]);
        assert_eq!(
            metrics_of(&report).contains("windows.service.status"),
            !shown.is_empty()
        );
        assert_eq!(left_out(server.test().await.summary.as_ref()), [said]);
    }
}

/// Nothing is missing of a server that gives everything, or of services nobody asked for.
#[tokio::test]
async fn a_server_that_gives_what_it_is_asked_for_lacks_nothing() {
    let server = WindowsServer {
        classes: WINDOWS_ROWS,
        faults: &[],
    };
    let report = server.collect(HostCollectionOptions::default()).await;
    assert!(metrics_of(&report).contains("windows.service.status"));
    assert_eq!(left_out(report.summary.as_ref()), [""; 0]);
    assert_eq!(left_out(server.test().await.summary.as_ref()), [""; 0]);

    let without_services = WindowsServer {
        classes: &windows_with("Win32_Service", &[]),
        faults: &[],
    };
    let options = HostCollectionOptions {
        collect_services: Some(false),
        ..HostCollectionOptions::default()
    };
    let report = without_services.collect(options).await;
    assert_eq!(left_out(report.summary.as_ref()), [""; 0]);
}

/// CPU usage, network traffic and disk activity come from the performance counters, which Windows
/// gives to a group of their own.
#[tokio::test]
async fn counters_that_windows_keeps_are_said_once_and_the_rest_is_there() {
    let refused = COUNTERS.map(|class| (class, REFUSALS[0]));
    let not_shown: Vec<(&str, &[Columns])> = WINDOWS_ROWS
        .iter()
        .filter(|(class, _)| !COUNTERS.contains(class))
        .copied()
        .collect();
    for server in [
        WindowsServer {
            classes: WINDOWS_ROWS,
            faults: &refused,
        },
        WindowsServer {
            classes: &not_shown,
            faults: &[],
        },
    ] {
        let report = server.collect(HostCollectionOptions::default()).await;
        assert!(report.succeeded, "{report:?}");
        let metrics = metrics_of(&report);
        for metric in [
            "system.memory.usage",
            "system.filesystem.usage",
            "windows.service.status",
        ] {
            assert!(metrics.contains(metric), "{metrics:?}");
        }
        assert_eq!(
            left_out(report.summary.as_ref()),
            [unread::WINDOWS_COUNTERS]
        );
        assert_eq!(
            left_out(server.test().await.summary.as_ref()),
            [unread::WINDOWS_COUNTERS]
        );
    }
}

/// What else keeps a part away is said in Windows' own words.
#[tokio::test]
async fn a_part_that_fails_is_said_with_its_reason() {
    let server = WindowsServer {
        classes: WINDOWS_ROWS,
        faults: &[(
            "Win32_LogicalDisk",
            (500, "<s:Reason><s:Text>Invalid class </s:Text></s:Reason>"),
        )],
    };
    let report = server.collect(HostCollectionOptions::default()).await;
    assert!(metrics_of(&report).contains("system.cpu.utilization"));
    assert_eq!(left_out(report.summary.as_ref()), ["Disks: Invalid class"]);
}

/// An account that may read nothing at all is told what it needs, with Windows' words.
#[tokio::test]
async fn an_account_that_may_read_nothing_is_told_what_it_needs() {
    let server = WindowsServer {
        classes: WINDOWS_ROWS,
        faults: &[("Win32_OperatingSystem", REFUSALS[1])],
    };
    let report = server.collect(HostCollectionOptions::default()).await;
    assert_eq!(
        report.error_code,
        Some(HostCollectionErrorCode::PermissionDenied)
    );
    let said = report.error_message.unwrap_or_default();
    assert!(
        said.contains("Remote Management Users")
            && said.contains("returned an 'access denied' error"),
        "{said}"
    );
}

/// The Dashboard shows what is missing in the reader's language, which it finds by these words.
#[test]
fn the_dashboard_knows_what_is_said_to_be_missing() {
    let dashboard = include_str!(
        "../../../../../packages/Common/Types/HostCollection/HostCollectionWarnings.ts"
    );
    let with_a_reason = [
        Part::Computer,
        Part::CpuUsage,
        Part::Disks,
        Part::NetworkTraffic,
        Part::DiskActivity,
        Part::Services,
        Part::Processes,
    ]
    .map(|part| part.missing_because("{{reason}}"));
    let sentences = [
        unread::WINDOWS_SERVICES,
        unread::SOME_WINDOWS_SERVICES,
        unread::WINDOWS_COUNTERS,
    ];
    for sentence in with_a_reason.iter().map(String::as_str).chain(sentences) {
        assert!(dashboard.contains(&format!("\"{sentence}\"")), "{sentence}");
    }
}
