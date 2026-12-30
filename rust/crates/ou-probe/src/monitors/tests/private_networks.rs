//! What a check of a private address gives, for every monitor type on every kind of probe
//! (issue #16960). A probe that comes with OneUptime watches the switches, servers and databases
//! of the network it is installed in, with its settings left as they are.

use super::*;
use crate::monitors::snmp::{
    decode_snmp_message, encode_snmp_v1_v2c_message, SnmpValue, SnmpVarbind, PDU_GET_REQUEST,
    PDU_GET_RESPONSE,
};
use crate::test_support::{own_address, BoxError};
use ou_http_kit::{classify_ip, AddressTier};
use tokio::net::TcpStream;

/// `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS`, off unless it is set.
const SETTING_ON: (&str, &str) = ("PROBE_ALLOW_PRIVATE_NETWORK_MONITORS", "true");

/// The monitor types `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` is about
/// (`self-hosted/private-network-access.md`, "Probes and monitors").
const HTTP_CHECKS: [&str; 5] = [
    "Website",
    "API",
    "External Status Page",
    "Custom JavaScript Code",
    "Synthetic Monitor",
];

/// Every other type whose target the monitor names. (A Domain check asks registries only.)
const OTHER_CHECKS: [&str; 11] = [
    "Port",
    "Ping",
    "IP",
    "SSL Certificate",
    "DNS",
    "DNSSEC",
    "NTP",
    "SQL Query",
    "Database",
    "SNMP",
    "Network Device",
];

/// A kind of probe, and whether its checks reach a private address.
struct KindOfProbe {
    name: &'static str,
    settings: &'static [(&'static str, &'static str)],
    http_checks_reach_it: bool,
    other_checks_reach_it: bool,
}

/// What the TS probe did, but for the last two: there only the HTTP checks were refused. What
/// is behind a probe OneUptime hosts belongs to none of the projects that share it.
const KINDS_OF_PROBE: [KindOfProbe; 6] = [
    KindOfProbe {
        name: "bundled",
        settings: &[BUNDLED],
        http_checks_reach_it: false,
        other_checks_reach_it: true,
    },
    KindOfProbe {
        name: "custom",
        settings: &[],
        http_checks_reach_it: false,
        other_checks_reach_it: true,
    },
    KindOfProbe {
        name: "bundled, with the setting on",
        settings: &[BUNDLED, SETTING_ON],
        http_checks_reach_it: true,
        other_checks_reach_it: true,
    },
    KindOfProbe {
        name: "custom, with the setting on",
        settings: &[SETTING_ON],
        http_checks_reach_it: true,
        other_checks_reach_it: true,
    },
    KindOfProbe {
        name: "hosted by OneUptime",
        settings: &HOSTED,
        http_checks_reach_it: false,
        other_checks_reach_it: false,
    },
    KindOfProbe {
        name: "hosted by OneUptime, with the setting on",
        settings: &[HOSTED[0], HOSTED[1], SETTING_ON],
        http_checks_reach_it: false,
        other_checks_reach_it: false,
    },
];

/// Opens the TCP service at `service`, a fake on loopback, at this machine's address `ip`.
async fn open_tcp_at(ip: IpAddr, service: SocketAddr) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind((ip, 0)).await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut server = TcpStream::connect(service).await?;
                tokio::io::copy_bidirectional(&mut client, &mut server).await
            });
        }
    });
    Ok(address)
}

/// Answers DNS queries at this machine's address `ip`: every name has the address 10.0.0.1.
async fn answer_dns_at(ip: IpAddr) -> std::io::Result<SocketAddr> {
    let socket = UdpSocket::bind((ip, 0)).await?;
    let address = socket.local_addr()?;
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok((n, client)) = socket.recv_from(&mut buf).await {
            if let Some(reply) = answer_with_an_address(&buf[..n]) {
                let _ = socket.send_to(&reply, client).await;
            }
        }
    });
    Ok(address)
}

/// Answers SNMP requests at this machine's address `ip` with a switch's description.
async fn answer_snmp_at(ip: IpAddr) -> std::io::Result<SocketAddr> {
    let socket = UdpSocket::bind((ip, 0)).await?;
    let address = socket.local_addr()?;
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok((n, client)) = socket.recv_from(&mut buf).await {
            let Ok(request) = decode_snmp_message(&buf[..n]) else {
                continue;
            };
            let asked = request.varbinds.first().map_or("", |var| var.oid.as_str());
            let description = SnmpVarbind {
                oid: "1.3.6.1.2.1.1.1.0".to_string(),
                value: SnmpValue::OctetString(b"Core switch".to_vec()),
            };
            // A walk ends after the first value.
            let answer = if asked == description.oid && request.pdu_tag != PDU_GET_REQUEST {
                SnmpVarbind {
                    oid: asked.to_string(),
                    value: SnmpValue::EndOfMibView,
                }
            } else {
                description
            };
            if let Ok(reply) = encode_snmp_v1_v2c_message(
                request.version,
                request.community.as_deref().unwrap_or("public"),
                PDU_GET_RESPONSE,
                request.request_id,
                0,
                0,
                &[answer],
            ) {
                let _ = socket.send_to(&reply, client).await;
            }
        }
    });
    Ok(address)
}

/// Serves a page, which is a status page of a service that is up as well, at `ip`.
async fn serve_page_at(ip: IpAddr) -> std::io::Result<SocketAddr> {
    let page = json!({ "status": { "indicator": "none" }, "components": [], "incidents": [] });
    let app = Router::new().fallback(move || {
        let page = page.clone();
        async move { Json(page) }
    });
    open_tcp_at(ip, serve(app).await?).await
}

/// A browser runner that goes to a private address only if the check may, as the real one.
async fn start_browser_runner() -> std::io::Result<String> {
    let app = Router::new().route(
        "/run",
        post(|Json(job): Json<Value>| async move {
            Json(if job["allowPrivateNetworks"] == true {
                json!({ "result": "ok", "executionTimeInMS": 5.0 })
            } else {
                json!({ "scriptError": "The address is not allowed.", "executionTimeInMS": 5.0 })
            })
        }),
    );
    Ok(format!("http://{}", serve(app).await?))
}

/// A service that a check finds up, for as long as this is kept.
struct Service {
    /// The step that checks it.
    step: Value,
    _database: Option<sql::fakes::FakeServer>,
}

/// Starts a service that a check of `monitor_type` finds up at this machine's address `ip`,
/// checked at `host`: that address, or a name for it.
async fn start_service(monitor_type: &str, ip: IpAddr, host: &str) -> Result<Service, BoxError> {
    let mut database = None;
    let mut step = match monitor_type {
        "Port" => {
            let listener = TcpListener::bind((ip, 0)).await?;
            let port = listener.local_addr()?.port();
            tokio::spawn(async move { while listener.accept().await.is_ok() {} });
            json!({ "monitorDestination": host, "monitorDestinationPort": port })
        }
        "Ping" | "IP" => {
            json!({ "monitorDestination": { "_type": "Hostname", "value": host } })
        }
        "SSL Certificate" => {
            let (service, _) = start_self_signed_tls().await?;
            let port = open_tcp_at(ip, service).await?.port();
            json!({ "monitorDestination": format!("https://{host}:{port}") })
        }
        "DNS" => {
            let port = answer_dns_at(ip).await?.port();
            json!({ "dnsMonitor": { "queryName": "example.com", "hostname": host, "port": port } })
        }
        "DNSSEC" => {
            let port = answer_dns_at(ip).await?.port();
            json!({ "dnssecMonitor": {
                "domainName": "example.com",
                "resolvers": [format!("{host}:{port}")],
                "checkNameserverConsistency": false
            } })
        }
        "NTP" => {
            let socket = UdpSocket::bind((ip, 0)).await?;
            let port = socket.local_addr()?.port();
            tokio::spawn(answer_ntp(socket));
            json!({ "monitorDestination": host, "monitorDestinationPort": port })
        }
        "SQL Query" | "Database" => {
            let server = sql::fakes::postgres(sql::fakes::script(Vec::new())).await?;
            let port = open_tcp_at(ip, server.addr).await?.port();
            database = Some(server);
            let connection = json!({
                "databaseType": "PostgreSQL",
                "host": host,
                "port": port,
                "databaseName": "app",
                "username": "monitor",
                "password": "secret",
                "query": "SELECT 1 WHERE false",
                "enabledMetricGroups": ["Storage"]
            });
            json!({ "sqlMonitor": connection.clone(), "databaseMonitor": connection })
        }
        "SNMP" | "Network Device" => {
            let port = answer_snmp_at(ip).await?.port();
            json!({ "snmpMonitor": {
                "snmpVersion": "2c",
                "hostname": host,
                "port": port,
                "communityString": "public",
                "oids": [{ "oid": "1.3.6.1.2.1.1.1.0", "name": "sysDescr" }]
            } })
        }
        "Website" | "API" => {
            let port = serve_page_at(ip).await?.port();
            json!({ "monitorDestination": format!("http://{host}:{port}/"), "requestType": "GET" })
        }
        "External Status Page" => {
            let port = serve_page_at(ip).await?.port();
            let url = format!("http://{host}:{port}/summary.json");
            json!({ "externalStatusPageMonitor": { "statusPageUrl": url } })
        }
        "Custom JavaScript Code" => {
            let port = serve_page_at(ip).await?.port();
            json!({ "customCode": format!("await axios.get('http://{host}:{port}/');") })
        }
        "Synthetic Monitor" => json!({
            "customCode": format!("await page.goto('http://{host}/');"),
            "browserTypes": ["Chromium"],
            "screenSizeTypes": ["Desktop"]
        }),
        other => return Err(format!("no service for {other}").into()),
    };
    step["requestTimeoutInMs"] = json!(2000);
    Ok(Service {
        step,
        _database: database,
    })
}

/// Whether a check found its service up; `false` when it was not allowed to connect to it, and
/// an error for a check that failed in any other way.
fn reached(result: &ProbeMonitorResponse) -> Result<bool, BoxError> {
    match result.is_online {
        Some(true) => Ok(true),
        _ if result.failure_cause.contains("not allowed") => Ok(false),
        _ => Err(result.failure_cause.clone().into()),
    }
}

#[tokio::test]
async fn a_private_address_is_checked_as_the_kind_of_probe_and_the_monitor_type_say() -> TestResult
{
    let ip = own_address();
    let host = ip.to_string();
    let pings = tempfile::tempdir()?;
    fake_ping(pings.path(), "ping", PING_ANSWERED, 0)?;
    let browser_runner = start_browser_runner().await?;

    for probe in KINDS_OF_PROBE {
        let mut settings = probe.settings.to_vec();
        settings.push(("PROBE_BROWSER_RUNNER_URL", browser_runner.as_str()));
        let exec = probe_started_with(&settings, SystemResolver)?
            .with_ping_program(PingProgram::in_dir(pings.path(), Duration::from_secs(2)));
        // Loopback, which stands in on a machine without a network, no setting opens to an
        // HTTP check.
        let reach_it = probe.http_checks_reach_it && classify_ip(ip) == AddressTier::Private;
        let http_checks = HTTP_CHECKS.map(|monitor_type| (monitor_type, reach_it));
        let other_checks =
            OTHER_CHECKS.map(|monitor_type| (monitor_type, probe.other_checks_reach_it));
        for (monitor_type, expected) in http_checks.into_iter().chain(other_checks) {
            let service = start_service(monitor_type, ip, &host).await?;
            let result = run_step(&exec, monitor_type, service.step.clone()).await?;
            let reached = reached(&result)
                .map_err(|error| format!("{monitor_type}, {} probe: {error}", probe.name))?;
            assert_eq!(
                reached, expected,
                "{monitor_type}, {} probe: {}",
                probe.name, result.failure_cause
            );
        }
    }
    Ok(())
}

/// Gives `answer` for the first lookup, and from then on an address where nothing listens.
#[derive(Debug)]
struct ChangingItsAnswer {
    answer: IpAddr,
    lookups: Arc<AtomicUsize>,
}

#[async_trait]
impl HostResolver for ChangingItsAnswer {
    async fn lookup(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        let is_first = self.lookups.fetch_add(1, Ordering::SeqCst) == 0;
        let elsewhere = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 99));
        let ip = if is_first { self.answer } else { elsewhere };
        Ok(vec![SocketAddr::new(ip, port)])
    }
}

/// A machine of a private network is mostly watched by its name there.
#[tokio::test]
async fn a_name_of_a_private_network_is_looked_up_once_for_a_check() -> TestResult {
    let ip = own_address();
    let pings = tempfile::tempdir()?;
    fake_ping(pings.path(), "ping", PING_ANSWERED, 0)?;
    for settings in [&[BUNDLED][..], &[]] {
        for monitor_type in OTHER_CHECKS {
            // A DNSSEC check asks a server it has the name of on port 53, which a test cannot
            // listen on.
            if monitor_type == "DNSSEC" {
                continue;
            }
            let lookups = Arc::new(AtomicUsize::new(0));
            let resolver = ChangingItsAnswer {
                answer: ip,
                lookups: Arc::clone(&lookups),
            };
            let exec = probe_started_with(settings, resolver)?
                .with_ping_program(PingProgram::in_dir(pings.path(), Duration::from_secs(2)));
            let service = start_service(monitor_type, ip, "app.corp.local").await?;
            let result = run_step(&exec, monitor_type, service.step.clone()).await?;
            assert_eq!(
                result.is_online,
                Some(true),
                "{monitor_type}: {}",
                result.failure_cause
            );
            assert_eq!(lookups.load(Ordering::SeqCst), 1, "{monitor_type}");
        }
    }
    let pinged = std::fs::read_to_string(pings.path().join("ping.args"))?;
    assert_eq!(pinged.lines().count(), 4);
    for line in pinged.lines() {
        assert!(line.contains(&format!(" {ip} ")), "{line}");
    }
    Ok(())
}

/// The TS probe refused no address here: a database that listens on the probe's own machine
/// only, and the time and DNS servers clouds have at link-local addresses, are checked like any
/// other.
#[tokio::test]
async fn only_a_hosted_probe_refuses_loopback_and_link_local_addresses() -> TestResult {
    let name = "db.corp.example";
    for ip in [
        "127.0.0.1",
        "::1",
        "169.254.169.123",
        "169.254.169.254",
        "fd00:ec2::123",
        "fe80::1",
        "192.168.1.1",
        "100.64.0.1",
        "fd12:3456::1",
        "192.0.2.1",
    ] {
        let ip: IpAddr = ip.parse()?;
        for (settings, is_hosted) in [(&[BUNDLED][..], false), (&[], false), (&HOSTED, true)] {
            let exec = probe_started_with(settings, FakeResolver::answering(&[ip]))?;
            for host in [ip.to_string(), format!("[{ip}]"), name.to_string()] {
                let addresses = exec
                    .resolve_monitor_target_host(&host, 5432, Duration::from_secs(1), 0)
                    .await;
                if is_hosted {
                    let refusal = addresses.err().ok_or(format!("{host} is not refused"))?;
                    let expected = if host == name {
                        OPAQUE_TARGET_FAILURE
                    } else {
                        " is not allowed: "
                    };
                    let cause = &refusal.failure_cause;
                    assert!(cause.contains(expected), "{host}: {cause}");
                    assert!(exec.filter_approved_ips(&[ip]).is_empty());
                } else {
                    assert_eq!(addresses, Ok(vec![ip]), "{host}");
                    assert_eq!(exec.filter_approved_ips(&[ip]), [ip]);
                }
            }
        }
    }
    Ok(())
}

/// Names that a Website or API check would refuse for what they are called.
#[tokio::test]
async fn a_private_name_is_looked_up_like_any_other() -> TestResult {
    let ip: IpAddr = [10, 0, 0, 5].into();
    for host in ["localhost", "db", "printer.local", "db.default.svc"] {
        let own = probe_started_with(&[BUNDLED], FakeResolver::answering(&[ip]))?;
        let addresses = own
            .resolve_monitor_target_host(host, 5432, Duration::from_secs(1), 0)
            .await;
        assert_eq!(addresses, Ok(vec![ip]), "{host}");

        let hosted = probe_started_with(&HOSTED, FakeResolver::answering(&[ip]))?;
        let addresses = hosted
            .resolve_monitor_target_host(host, 5432, Duration::from_secs(1), 0)
            .await;
        assert!(addresses.is_err(), "{host}");
    }
    Ok(())
}

/// The path to a machine that is down leads through the routers of the same network: they are
/// what the trace is read for.
#[tokio::test]
async fn only_a_hosted_probe_leaves_private_hops_out_of_a_path() -> TestResult {
    let dir = tempfile::tempdir()?;
    let traceroute = write_script(
        dir.path(),
        "traceroute",
        "echo 'traceroute to 10.0.9.9 (10.0.9.9), 15 hops max'\necho ' 1  10.96.0.1  0.3 ms'\necho ' 2  172.16.0.1  0.9 ms'",
    )?;
    for (settings, expected) in [
        (&[BUNDLED][..], [Some("10.96.0.1"), Some("172.16.0.1")]),
        (&[], [Some("10.96.0.1"), Some("172.16.0.1")]),
        (&HOSTED, [None, None]),
    ] {
        let exec = probe_started_with(settings, SystemResolver)?
            .with_traceroute_program(traceroute.clone());
        let target: IpAddr = [93, 184, 216, 34].into();
        let trace = exec
            .trace_network_path_pinned("93.184.216.34", Some(&[target]), 20, Duration::from_secs(2))
            .await
            .trace_route
            .ok_or("no trace")?;
        let hops: Vec<Option<&str>> = trace.hops.iter().map(|h| h.address.as_deref()).collect();
        assert_eq!(hops, expected, "{settings:?}");
    }
    Ok(())
}

/// Network devices are polled, and looked at from the dashboard, where the probe is.
#[tokio::test]
async fn devices_on_private_addresses_are_polled_with_the_default_settings() -> TestResult {
    let ip = own_address();
    let dir = tempfile::tempdir()?;
    fake_ping(dir.path(), "ping", PING_ANSWERED, 0)?;
    let traceroute = write_script(
        dir.path(),
        "traceroute",
        &format!("echo ' 1  {ip}  0.3 ms'"),
    )?;
    let port = answer_snmp_at(ip).await?.port();
    let snmp = json!({
        "snmpVersion": "2c",
        "port": port,
        "communityString": "public",
        "timeout": 2000,
        "retries": 0
    });
    for host in [ip.to_string(), "switch.corp.local".to_string()] {
        for (settings, reaches_it) in [(&[BUNDLED][..], true), (&[], true), (&HOSTED, false)] {
            let exec = probe_started_with(settings, FakeResolver::answering(&[ip]))?
                .with_ping_program(PingProgram::in_dir(dir.path(), Duration::from_secs(2)))
                .with_traceroute_program(traceroute.clone());
            let device: DevicePollConfig = serde_json::from_value(json!({
                "networkDeviceId": "device-1",
                "hostname": host,
                "pollMode": "snmp",
                "snmpMonitor": snmp.clone()
            }))?;
            let poll = poll_network_device(&exec, &device).await.ok_or("no poll")?;
            assert_eq!(poll.is_online, reaches_it, "{host}: {poll:?}");
            assert_eq!(poll.ping_response.is_online, reaches_it, "{host}: {poll:?}");
            let snmp_answered = poll
                .snmp_response
                .as_ref()
                .is_some_and(|snmp| snmp.is_online);
            assert_eq!(snmp_answered, reaches_it, "{host}: {poll:?}");

            for diagnostic in ["Ping", "Traceroute", "SNMP Walk"] {
                let job = json!({
                    "id": "diagnostic-1",
                    "diagnosticType": diagnostic,
                    "hostname": host,
                    "timeoutInMs": 2000,
                    "snmpMonitor": snmp.clone(),
                    "snmpWalk": { "rootOid": "1.3.6.1.2.1.1" }
                });
                let answer = run_network_device_diagnostic(&exec, &job)
                    .await
                    .ok_or("no answer")?;
                let expected = if reaches_it { "Completed" } else { "Failed" };
                assert_eq!(
                    answer["status"], expected,
                    "{diagnostic} of {host}: {answer}"
                );
            }
        }
    }
    Ok(())
}
