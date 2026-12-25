//! What a check says of a device that does not have one of the objects it is asked for, or cannot
//! answer for it.

use super::*;
use crate::config::DEFAULT_SNMP_GET_CHUNK_SIZE;
use crate::test_support::{Refuses, SnmpAgent};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const CHARGE: &str = "1.3.6.1.4.1.318.1.1.1.2.2.1.0";
const RUNTIME: &str = "1.3.6.1.4.1.318.1.1.1.2.2.3.0";
const LOAD: &str = "1.3.6.1.4.1.318.1.1.1.4.2.3.0";

/// A UPS that says its name, its charge and its load. It does not have its runtime.
async fn ups() -> std::io::Result<SnmpAgent> {
    let text = |text: &str| SnmpValue::OctetString(text.as_bytes().to_vec());
    let holds = [
        ("1.3.6.1.2.1.1.1.0", text("UPS")),
        ("1.3.6.1.2.1.1.5.0", text("ups-rack-a")),
        (CHARGE, SnmpValue::Gauge32(100)),
        (LOAD, SnmpValue::Gauge32(25)),
    ];
    let holds = holds.map(|(oid, value)| SnmpVarbind {
        oid: oid.to_string(),
        value,
    });
    SnmpAgent::holding(holds.to_vec()).await
}

/// One check of these objects, which does not try again when no answer comes.
async fn check(agent: &SnmpAgent, version: &str, oids: &[&str]) -> SnmpMonitorResponse {
    let oids: Vec<Value> = oids.iter().map(|oid| json!({ "oid": oid })).collect();
    let config = SnmpPollConfig::from_json(&json!({
        "snmpVersion": version, "hostname": "127.0.0.1", "port": agent.address.port(),
        "timeout": 200, "retries": 0, "oids": oids,
    }));
    poll_snmp_monitor(&config).await
}

/// The device is online, and says its name, its charge and its load, and of its runtime nothing.
fn assert_says_the_rest(checked: &SnmpMonitorResponse, device: &str) {
    assert!(checked.is_online, "{device}: {}", checked.failure_cause);
    let read = checked.oid_responses.iter();
    let read: Vec<Value> = read.map(|it| json!([it.oid, it.value])).collect();
    let expected = [
        json!([CHARGE, 100]),
        json!([RUNTIME, null]),
        json!([LOAD, 25]),
    ];
    assert_eq!(read, expected, "{device}");
    let info = checked.system_info.as_ref();
    let name = info.and_then(|info| info.sys_name.as_deref());
    assert_eq!(name, Some("ups-rack-a"), "{device}");
}

/// Where a request asks for `oid`, counted from one.
fn place(request: &SnmpMessage, oid: &str) -> Option<i64> {
    let at = request.varbinds.iter().position(|asked| asked.oid == oid)?;
    i64::try_from(at + 1).ok()
}

/// SNMPv1 refuses a whole request because of one object that the device does not have. The device
/// is there all the same, and what it has is read, as over SNMPv2c.
#[tokio::test]
async fn a_device_that_lacks_an_object_is_online_and_says_the_rest() -> TestResult {
    let agent = ups().await?;
    for version in ["1", "2c"] {
        let checked = check(&agent, version, &[CHARGE, RUNTIME, LOAD]).await;
        assert_says_the_rest(&checked, version);
        let checked = check(&agent, version, &[RUNTIME]).await;
        assert!(checked.is_online, "{version}: {}", checked.failure_cause);
        assert_eq!(checked.oid_responses[0].value, Value::Null, "{version}");
    }
    Ok(())
}

#[tokio::test]
async fn what_a_device_cannot_answer_does_not_cost_the_rest() -> TestResult {
    let devices: [(&str, Refuses); 4] = [
        ("one that does not say which object it lacks", |asked| {
            place(asked, RUNTIME).map(|_| (2, 0))
        }),
        (
            "one that answers no more than two objects at once",
            |asked| (asked.varbinds.len() > 2).then_some((1, 0)),
        ),
        ("one that fails to read its runtime", |asked| {
            place(asked, RUNTIME).map(|at| (5, at))
        }),
        ("one that fails, and does not say at what", |asked| {
            place(asked, RUNTIME).map(|_| (5, 0))
        }),
    ];
    for (device, refuses) in devices {
        let agent = ups().await?;
        agent.refuse(refuses);
        for version in ["1", "2c"] {
            let checked = check(&agent, version, &[CHARGE, RUNTIME, LOAD]).await;
            assert_says_the_rest(&checked, &format!("{device}, SNMPv{version}"));
        }
    }
    Ok(())
}

/// A device that denies access is reported with its own words, and is not asked for the rest of a
/// long list.
#[tokio::test]
async fn a_device_that_refuses_every_object_is_not_online() -> TestResult {
    let agent = ups().await?;
    agent.refuse(|_| Some((16, 0)));
    let others = others();
    let mut long = vec![CHARGE, LOAD];
    long.extend(others.iter().map(String::as_str));
    let checked = check(&agent, "2c", &long).await;
    assert!(!checked.is_online);
    let cause = "SNMP agent returned error-status 16 at index 0";
    assert_eq!(checked.failure_cause, cause);
    let asked = agent.asked();
    assert!(!asked.contains(&others[others.len() - 1]), "{asked:?}");
    Ok(())
}

/// As many objects as one request asks for. The device has none of them.
fn others() -> Vec<String> {
    let others = 1..=DEFAULT_SNMP_GET_CHUNK_SIZE;
    others.map(|n| format!("{CHARGE}.{n}")).collect()
}

/// A long list of objects is asked for with several requests. One answer that is lost among them
/// is asked for once more, and does not make the device offline. A device that does not answer a
/// single request is reported as soon as before.
#[tokio::test]
async fn one_lost_answer_among_several_requests_is_asked_for_again() -> TestResult {
    let agent = ups().await?;
    let others = others();
    let mut long: Vec<&str> = others.iter().map(String::as_str).collect();
    long.push(LOAD);
    for (asked, lost, is_online) in [
        (&long[..], 1, true),
        (&long[..], 2, false),
        (&[LOAD][..], 1, false),
    ] {
        agent.lose(LOAD, lost);
        let checked = check(&agent, "2c", asked).await;
        let of = format!("{} objects, {lost} lost", asked.len());
        assert_eq!(checked.is_online, is_online, "{of}");
        assert_eq!(checked.is_timeout, Some(!is_online), "{of}");
        if is_online {
            let load = checked.oid_responses.last().map(|read| &read.value);
            assert_eq!(load, Some(&json!(25)), "{of}");
        }
    }
    Ok(())
}
