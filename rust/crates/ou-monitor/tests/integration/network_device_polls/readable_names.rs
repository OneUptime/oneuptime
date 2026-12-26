//! What a device calls its parts in a language of its own (#17787). Probes used to write a name
//! that is not plain ASCII in hex, and such probes still run. A part stays the same part whichever
//! of them reads its name.

use super::*;

/// A name as such a probe wrote it, and as it is read now.
type Name = [&'static str; 2];
const PORT: Name = ["5a:c3:bc:72:69:63:68", "Zürich"];
const PORT_ALIAS: Name = ["42:c3:bc:72:6f:20:32:2e:20:4f:47", "Büro 2. OG"];
const MUTED_PORT: Name = ["4c:c3:bc:66:74:65:72", "Lüfter"];
/// With the null that its device puts at the end.
const FAN: Name = ["4b:c3:bc:68:6c:75:6e:67:00", "Kühlung"];

/// Fans, each named by where it is and by its number.
fn fans() -> Value {
    json!([{
        "key": "fans", "name": "Fans",
        "rowLabelColumnOids": ["1.3.6.1.4.1.99999.2.1.2", "1.3.6.1.4.1.99999.2.1.3"],
        "columns": [
            { "oid": "1.3.6.1.4.1.99999.2.1.4", "name": "Status", "healthyValues": ["up"] },
        ],
    }])
}

fn fan_is_unhealthy(row: &str) -> Value {
    json!({
        "checkOn": "SNMP Table Row Is Unhealthy", "filterType": "True",
        "snmpMonitorOptions": { "tableKey": "fans", "tableRow": row },
    })
}

/// Issue #17787: an incident for a port or a row that a probe named in hex stays open, and is
/// resolved, when the name is read as text, and the other way round. A criteria finds the part by
/// either name, a port that a person muted stays muted, and its traffic is counted on.
#[tokio::test]
async fn a_part_stays_the_same_when_its_name_becomes_readable() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    network.has_tables(device, &fans()).await?;
    let fan_in_hex = format!("{} / Fan 1", FAN[0]);
    let mut monitors = Vec::new();
    for filter in [
        port_is_down("*"),
        port_is_down(PORT_ALIAS[0]),
        port_is_down(PORT[1]),
        fan_is_unhealthy("*"),
        fan_is_unhealthy(&fan_in_hex),
        fan_is_unhealthy("kühlung / fan 1"),
    ] {
        monitors.push(network.watched_for(device, filter).await?);
    }

    let start = Utc::now() - ChronoDuration::hours(2);
    for (minute, writing, is_well) in [(0, 0, false), (3, 1, false), (6, 0, false), (9, 1, true)] {
        let case = format!("after {minute} minutes");
        // 100 Mbit/s.
        let octets = 1_000 + 750_000_000 * minute;
        let port = |index, name: Name, is_up, alias: Option<Name>| {
            let more = json!({
                "alias": alias.map(|alias| alias[writing]),
                "inOctets": octets, "outOctets": octets,
            });
            port(index, name[writing], is_up, more)
        };
        let ports = [
            port(7, PORT, is_well, Some(PORT_ALIAS)),
            port(8, MUTED_PORT, minute == 0, None),
        ];
        let mut report = listing(&network, &ports);
        report["probeCapabilities"] = json!(["snmpTables"]);
        report["snmpResponse"]["tableResults"] = json!([{ "key": "fans", "rows": [
            { "index": "1", "values": {
                "1.3.6.1.4.1.99999.2.1.2": FAN[writing],
                "1.3.6.1.4.1.99999.2.1.3": "Fan 1",
                "1.3.6.1.4.1.99999.2.1.4": if is_well { "up" } else { "down" },
            } },
        ] }]);
        let at = start + ChronoDuration::minutes(minute);
        network.reported(device, report, at).await?;
        if minute == 0 {
            network.mute(device, MUTED_PORT[0]).await?;
        }

        let columns = ["name", "alias", "isMonitored", "inRateMbps"];
        let rate = (minute > 0).then_some(100);
        assert_eq!(
            network.ports(device, &columns).await?,
            [
                json!([PORT[writing], PORT_ALIAS[writing], true, rate]),
                json!([MUTED_PORT[writing], null, false, rate]),
            ],
            "{case}"
        );
        for monitor in &monitors {
            assert_eq!(network.opened(*monitor).await?.len(), 1, "{case}");
        }
        let open = network.open_incidents().await?.len();
        assert_eq!(open, if is_well { 0 } else { monitors.len() }, "{case}");
    }
    Ok(())
}
