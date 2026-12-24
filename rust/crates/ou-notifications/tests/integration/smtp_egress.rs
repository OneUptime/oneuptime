//! Which SMTP servers a project's email may reach, against what Node's
//! `DataSourceEgressGuard` decides (`fixtures/node_smtp_egress`, written by running
//! Node's own `EgressGuard.ts` with ts-node, its host names resolved as the fixture
//! says).

use async_trait::async_trait;
use ou_notifications::smtp_egress::{
    allowed_addresses, check_address, ip_literal, EgressPolicy, HostResolver, SystemResolver,
    SMTP_SERVER_LABEL,
};
use serde_json::Value;
use std::net::IpAddr;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const READINGS: &str = include_str!("../fixtures/node_smtp_egress/readings.json");

/// The fixture's host names, resolved as Node's run had them.
#[derive(Debug)]
struct FixtureResolver;

#[async_trait]
impl HostResolver for FixtureResolver {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        let addresses: &[&str] = match host {
            "mail.example.com" => &["93.184.216.34", "2606:2800:220:1:248:1893:25c8:1946"],
            "inside.example.com" => &["93.184.216.34", "10.1.2.3"],
            "loop.example.com" => &["127.0.0.1"],
            "meta.example.com" => &["169.254.169.254"],
            "v6.example.com" => &["fd00::5"],
            "broken.example.com" => {
                return Err("getaddrinfo ENOTFOUND broken.example.com".to_string())
            }
            _ => &[],
        };
        addresses
            .iter()
            .map(|address| address.parse().map_err(|_| address.to_string()))
            .collect()
    }
}

#[test]
fn addresses_are_judged_as_nodes_egress_guard_judges_them() -> TestResult {
    let readings: Value = serde_json::from_str(READINGS)?;
    let verdicts = readings["verdicts"].as_array().ok_or("no verdicts")?;
    assert_eq!(verdicts.len(), 200);
    for verdict in verdicts {
        let address = verdict[0].as_str().ok_or("no address")?;
        let block = verdict[1].as_bool().ok_or("no block")?;
        let ours = match ip_literal(address) {
            Some(ip) => check_address(ip, block)
                .map(|blocked| (blocked.reason.to_string(), blocked.is_private_network)),
            // What net.isIP refuses, Node judges no valid IP address.
            None => Some(("not a valid IP address".to_string(), false)),
        };
        let node = verdict[2]
            .as_str()
            .map(|reason| (reason.to_string(), verdict[3].as_bool().unwrap_or(false)));
        assert_eq!(ours, node, "{verdict}");
    }
    Ok(())
}

#[tokio::test]
async fn smtp_hosts_are_checked_as_nodes_egress_guard_checks_them() -> TestResult {
    let readings: Value = serde_json::from_str(READINGS)?;
    let checks = readings["checks"].as_array().ok_or("no checks")?;
    assert_eq!(checks.len(), 72);
    for check in checks {
        let host = check[0].as_str().ok_or("no host")?;
        let policy = EgressPolicy {
            block_private_addresses: check[1].as_bool().ok_or("no block")?,
            include_resolution_detail: check[2].as_bool().ok_or("no detail")?,
        };
        let ours = allowed_addresses(host, SMTP_SERVER_LABEL, policy, &FixtureResolver)
            .await
            .map(|found| found.iter().map(IpAddr::to_string).collect::<Vec<_>>())
            .map_err(String::from);
        let node = match check[3].as_array() {
            Some(found) => Ok(found
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()),
            None => {
                // Every refusal is an EgressGuardException, a BadDataException.
                assert_eq!(check[4][0], "EgressGuardException", "{check}");
                Err(check[4][1].as_str().ok_or("no message")?.to_string())
            }
        };
        assert_eq!(ours, node, "{check}");
    }
    Ok(())
}

#[tokio::test]
async fn the_systems_resolver_finds_a_host_or_says_why_not() -> TestResult {
    // localhost resolves, to loopback, which no project's email reaches.
    let found = SystemResolver.resolve("localhost").await?;
    assert!(!found.is_empty());
    let refused = allowed_addresses(
        "localhost",
        SMTP_SERVER_LABEL,
        EgressPolicy::new(false),
        &SystemResolver,
    )
    .await;
    let refused = refused.err().ok_or("localhost was allowed")?;
    assert!(!refused.may_pass);
    let message = refused.words;
    assert!(
        message.starts_with("SMTP server host localhost resolves to "),
        "{message}"
    );
    assert!(message.ends_with(", which is not allowed: loopback address."));
    // A name no resolver knows says so where detail is given, and no more elsewhere.
    let unknown = "no-such-host.invalid";
    let detailed = allowed_addresses(
        unknown,
        SMTP_SERVER_LABEL,
        EgressPolicy::new(false),
        &SystemResolver,
    )
    .await;
    let refused = detailed.err().ok_or("an unknown host was allowed")?;
    // It may be known another time.
    assert!(refused.may_pass);
    let message = refused.words;
    assert!(
        message.starts_with("Could not resolve smtp server host no-such-host.invalid: "),
        "{message}"
    );
    let plain = allowed_addresses(
        unknown,
        SMTP_SERVER_LABEL,
        EgressPolicy::new(true),
        &SystemResolver,
    )
    .await;
    assert_eq!(
        plain.map_err(String::from),
        Err("SMTP server host no-such-host.invalid could not be reached.".to_string())
    );
    assert!(format!("{SystemResolver:?} {:?}", EgressPolicy::new(true)).contains("SystemResolver"));
    Ok(())
}
