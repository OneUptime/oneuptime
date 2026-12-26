//! What the probe reads of machines that answer as these tests write down: a machine with a shell,
//! which the probe's own script runs on, and a Windows server.

use super::ssh::{build_ssh_read_only_command, parse_ssh_probe_output, ParsedSshHostTelemetry};
use super::tls::{HostHttpClient, HostHttpRequest, HostHttpResponse, HostTransportError};
use super::types::{
    HostCollectionCredentials, HostCollectionOptions, HostCollectionProtocol,
    HostConnectionTestJob, HostCredentialAuthMethod,
};
use super::winrm::test_winrm_host;
use async_trait::async_trait;
use chrono::Utc;
use std::collections::BTreeMap;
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

/// A Windows server: the rows it gives of each class.
struct WindowsServer<'a> {
    classes: &'a [(&'a str, &'a [Columns<'a>])],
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
        Arc::new(WindowsClient { classes })
    }
}

#[derive(Debug)]
struct WindowsClient {
    classes: BTreeMap<String, Vec<Vec<(String, String)>>>,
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
    };
    let client = server.client();
    let report = test_winrm_host(&windows_test_job(), &Utc::now, |_, _, _, _| async move {
        Ok(client)
    })
    .await;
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
