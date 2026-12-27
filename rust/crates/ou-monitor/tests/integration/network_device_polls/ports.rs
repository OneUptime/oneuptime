//! What polls make of the ports of a device, one after the other: their rows, the mark that a
//! person gave one, and a port that is gone.

use super::*;

impl Network {
    /// `columns` of the ports of `device`, by their numbers.
    pub(super) async fn ports(
        &self,
        device: Uuid,
        columns: &[&str],
    ) -> Result<Vec<Value>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT (SELECT jsonb_agg(to_jsonb(port) -> "column" ORDER BY "at")
                       FROM unnest($2::text[]) WITH ORDINALITY AS wanted("column", "at"))
               FROM "NetworkInterface" AS port
               WHERE "networkDeviceId" = $1 AND "deletedAt" IS NULL
               ORDER BY "interfaceIndex""#,
        )
        .bind(device)
        .bind(columns)
        .fetch_all(&self.pool)
        .await
    }

    pub(super) async fn mute(&self, device: Uuid, port: &str) -> TestResult {
        let muted = sqlx::query(
            r#"UPDATE "NetworkInterface" SET "isMonitored" = FALSE
               WHERE "networkDeviceId" = $1 AND "name" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(device)
        .bind(port)
        .execute(&self.pool)
        .await?;
        assert_eq!(muted.rows_affected(), 1, "{port}");
        Ok(())
    }
}

/// A quarter of an hour that began about `hours` ago: ports are written again when a new one
/// begins, each a minute earlier than the one before it.
fn quarter(hours: i64) -> Result<DateTime<Utc>, TestError> {
    let quarter = 15 * 60;
    let seconds = (Utc::now().timestamp() - hours * 3600).div_euclid(quarter) * quarter;
    Ok(DateTime::from_timestamp(seconds, 0).ok_or("no such time")?)
}

/// Issue #20642: the ports of a device are counted as long as they are walked. A walk that fails
/// leaves the last count; once nobody asks for the walk any more there is none, and the next walk
/// counts them again.
#[tokio::test]
async fn ports_are_counted_as_long_as_they_are_walked() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    let start = quarter(1)?;
    let ports = [(1, true), (2, false), (3, false)]
        .map(|(index, is_up)| port(index, &format!("Gi1/0/{index}"), is_up, json!({})));
    let walked = listing(&network, &ports);
    let not_walked = network.node["polls"]["SNMP and ping answer"].clone();
    let failed = network.node["polls"]["SNMP does not answer, ping does"].clone();
    let counted = [Some(3), Some(1), Some(2)];
    for (minute, walks_ports, poll, expected) in [
        (0, true, &walked, counted),
        (1, true, &failed, counted),
        (2, false, &not_walked, [None; 3]),
        // The probe was asked to walk them before that was turned off.
        (3, false, &walked, [None; 3]),
        (4, true, &not_walked, [None; 3]),
        (5, true, &walked, counted),
    ] {
        sqlx::query(r#"UPDATE "NetworkDevice" SET "walkInterfaces" = $2 WHERE "_id" = $1"#)
            .bind(device)
            .bind(walks_ports)
            .execute(&network.pool)
            .await?;
        let at = start + ChronoDuration::minutes(minute);
        network.reported(device, poll.clone(), at).await?;
        let counts: Vec<Option<i32>> = sqlx::query_scalar(
            r#"SELECT unnest(ARRAY["interfacesTotal", "interfacesUp", "interfacesDown"])
               FROM "NetworkDevice" WHERE "_id" = $1"#,
        )
        .bind(device)
        .fetch_all(&network.pool)
        .await?;
        assert_eq!(counts, expected, "after {minute} minutes");
    }
    Ok(())
}

/// Issue #17758: a port of which nothing changed is written once in a quarter of an hour, and
/// one that changed at once. Issue #17756: a Fibre Channel port that is down says why, and what
/// it was while it was up.
#[tokio::test]
async fn a_port_is_written_when_it_changed_and_says_why_it_port_is_down() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    let start = quarter(2)?;
    let fibre = |port_type: &str, reason: Value| json!({ "interfaceType": 56, "fibreChannel": { "portType": port_type, "downReason": reason } });
    let up = port(1, "fc1/1", true, fibre("E-Port", Value::Null));
    let down = port(1, "fc1/1", false, fibre("G-Port", json!("Link failure")));
    let half_read = port(1, "fc1/1", false, json!({ "interfaceType": 56 }));
    let other = port(2, "mgmt0", true, json!({}));
    let columns = [
        "isOperationallyUp",
        "fibreChannelPortType",
        "downReason",
        "version",
    ];
    for (minute, port, row, other_version) in [
        (0, &up, json!([true, "E-Port", null, 1]), 1),
        (1, &up, json!([true, "E-Port", null, 1]), 1),
        (2, &down, json!([false, "E-Port", "Link failure", 2]), 1),
        (
            3,
            &half_read,
            json!([false, "E-Port", "Link failure", 2]),
            1,
        ),
        (4, &up, json!([true, "E-Port", null, 3]), 1),
        (16, &up, json!([true, "E-Port", null, 4]), 2),
    ] {
        let report = listing(&network, &[port.clone(), other.clone()]);
        let at = start + ChronoDuration::minutes(minute);
        network.reported(device, report, at).await?;
        let rows = network.ports(device, &columns).await?;
        let other = json!([true, null, null, other_version]);
        assert_eq!(rows, [row, other], "after {minute} minutes");
    }
    Ok(())
}

/// Issue #17759: a device that gets another module numbers its ports anew. A port that a person
/// muted stays muted, the one that has its number now is watched, and the traffic of one is not
/// counted on from another's.
#[tokio::test]
async fn a_muted_port_stays_muted_when_the_ports_get_other_numbers() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    let every_port = network.watched_for(device, port_is_down("*")).await?;
    let counting = |octets: u64| json!({ "inOctets": octets, "outOctets": octets });
    let before = [
        port(1, "Gi1/0/1", true, counting(1_000)),
        port(2, "Gi1/0/2", true, counting(2_000)),
        port(3, "Gi1/0/3", true, counting(3_000)),
    ];
    let start = quarter(2)?;
    network
        .reported(device, listing(&network, &before), start)
        .await?;
    network.mute(device, "Gi1/0/2").await?;

    let after = |octets: u64| {
        [
            port(1, "Te1/1/1", true, counting(octets)),
            port(2, "Gi1/0/1", true, counting(octets)),
            port(3, "Gi1/0/2", false, counting(octets)),
            port(4, "Gi1/0/3", false, counting(octets)),
        ]
    };
    let columns = ["interfaceIndex", "name", "isMonitored", "inRateMbps"];
    for (minute, octets, rate) in [(1, 7_500_000_000, None), (2, 8_250_000_000, Some(100))] {
        let report = listing(&network, &after(octets));
        let at = start + ChronoDuration::minutes(minute);
        network.reported(device, report, at).await?;
        let rows = network.ports(device, &columns).await?;
        let expected = [
            json!([1, "Te1/1/1", true, rate]),
            json!([2, "Gi1/0/1", true, rate]),
            json!([3, "Gi1/0/2", false, rate]),
            json!([4, "Gi1/0/3", true, rate]),
        ];
        assert_eq!(rows, expected, "after {minute} minutes");
    }
    let opened = network.opened(every_port).await?;
    let [(_, cause)] = opened.as_slice() else {
        return Err(format!("{opened:?}").into());
    };
    assert!(cause.contains("Gi1/0/3"), "{cause}");
    Ok(())
}

/// Issue #17761: a port that a criteria asks for by its name counts as down once two polls in a
/// row did not list it. Its row does not say any more that it is up. A port that nobody asks for
/// is forgotten after 30 days, and a mark that a person made is kept.
#[tokio::test]
async fn a_port_that_the_device_no_longer_lists_is_not_shown_as_up() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let device = network.device().await?;
    let uplink = network.watched_for(device, port_is_down("Gi1/0/2")).await?;
    // Neither a port that is muted nor any port at all is missed.
    let muted = network.watched_for(device, port_is_down("Gi1/0/4")).await?;
    let every_port = network.watched_for(device, port_is_down("*")).await?;
    let all: Vec<Value> = ["Gi1/0/1", "Gi1/0/2", "Gi1/0/3", "Gi1/0/4"]
        .iter()
        .zip(1..)
        .map(|(name, index)| port(index, name, true, json!({})))
        .collect();
    let start = quarter(3)?;
    let columns = ["name", "isOperationallyUp", "isAdministrativelyUp"];
    let is_up = |name: &str| json!([name, true, true]);
    let is_gone = |name: &str| json!([name, null, null]);
    for (minute, ports, uplink_row, opened) in [
        (0, &all[..], is_up("Gi1/0/2"), 0),
        (1, &all[..1], is_up("Gi1/0/2"), 0),
        (2, &all[..1], is_gone("Gi1/0/2"), 1),
        (3, &all[..1], is_gone("Gi1/0/2"), 1),
        (4, &all[..2], is_up("Gi1/0/2"), 0),
        (5, &all[..1], is_up("Gi1/0/2"), 0),
        (6, &all[..1], is_gone("Gi1/0/2"), 1),
    ] {
        if minute == 1 {
            network.mute(device, "Gi1/0/4").await?;
        }
        let at = start + ChronoDuration::minutes(minute);
        network
            .reported(device, listing(&network, ports), at)
            .await?;
        let rows = network.ports(device, &columns).await?;
        assert_eq!(rows[1], uplink_row, "after {minute} minutes");
        assert_eq!(rows[0], is_up("Gi1/0/1"));
        let open = network.open_incidents().await?.len();
        assert_eq!(open, opened, "after {minute} minutes");
    }
    let opened = network.opened(uplink).await?;
    let said = "1 interface(s) down: Gi1/0/2. The device no longer lists it.";
    assert!(
        opened.iter().all(|(_, cause)| cause.contains(said)),
        "{opened:?}"
    );
    for monitor in [muted, every_port] {
        let opened = network.opened(monitor).await?;
        assert!(opened.is_empty(), "{opened:?}");
    }

    // The same when it lists no port at all.
    for (minute, row) in [(7, is_up("Gi1/0/1")), (8, is_gone("Gi1/0/1"))] {
        let at = start + ChronoDuration::minutes(minute);
        network.reported(device, listing(&network, &[]), at).await?;
        let rows = network.ports(device, &columns).await?;
        assert_eq!(rows[0], row, "after {minute} minutes");
        assert_eq!(rows.len(), all.len());
        assert_eq!(network.open_incidents().await?.len(), 1);
    }

    sqlx::query(
        r#"UPDATE "NetworkInterface" SET "lastSeenAt" = "lastSeenAt" - INTERVAL '31 days'
           WHERE "networkDeviceId" = $1"#,
    )
    .bind(device)
    .execute(&network.pool)
    .await?;
    let at = start + ChronoDuration::minutes(9);
    network
        .reported(device, listing(&network, &all[..1]), at)
        .await?;
    let left = network.ports(device, &["name", "isMonitored"]).await?;
    let expected = [
        json!(["Gi1/0/1", true]),
        json!(["Gi1/0/2", true]),
        json!(["Gi1/0/4", false]),
    ];
    assert_eq!(left, expected);
    Ok(())
}
