//! `IoTDevice` and the fleet's counts, from a gateway's or a collector's series.

use crate::harness::{
    harness, minutes_ago, resource_metrics, says, text, Harness, Reading, TestResult,
};
use chrono::{DateTime, Duration, Utc};
use futures::future::join_all;
use serde_json::{json, Value};
use std::time::Instant;

const FLEET: [(&str, &str); 1] = [("iot.fleet.name", "Warehouse Sensors")];
const SENSOR: (&str, &str) = ("device.id", "sensor-001");

/// What a device's status message and its Last Will say: one word, and nothing of its kind.
const ONLINE: [Reading<'static>; 1] = [("iot_device_up", 1.0, &[SENSOR])];
const OFFLINE: [Reading<'static>; 1] = [("iot_device_up", 0.0, &[SENSOR])];

/// The only device of the project.
const DEVICE: &str = r#"SELECT "_id" AS "id", "kind", "deviceType", "firmwareVersion", "isUp",
    "latestBatteryPercent"::float8 AS "battery", "latestTemperatureCelsius"::float8 AS "celsius"
    FROM "IoTDevice" WHERE "projectId" = $1"#;

/// How many devices All Fleets says the fleet has.
async fn devices_online(h: &Harness) -> Result<String, Box<dyn std::error::Error>> {
    let sql = r#"SELECT "onlineDeviceCount" AS "online", "deviceCount" AS "all"
                 FROM "IoTFleet" WHERE "projectId" = $1"#;
    let fleet = h.row(sql).await?;
    Ok(format!("{}/{} online", fleet["online"], fleet["all"]))
}

#[tokio::test]
async fn a_fleet_s_devices_are_listed_and_counted() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let sensor = ("device.id", "sensor-1");
    let now = Utc::now();
    h.metrics(vec![
        resource_metrics(
            &FLEET,
            &[
                (
                    "iot_device_up",
                    1.0,
                    &[sensor, ("iot.device.type", "thermometer")],
                ),
                ("iot_device_info", 1.0, &[sensor, ("name", "Dock 4")]),
                ("iot_battery_percent", 81.5, &[sensor]),
                ("iot_signal_strength_dbm", -67.0, &[sensor]),
                ("iot_device_up", 0.0, &[("device.id", "sensor-2")]),
            ],
            now,
        ),
        // Its clock is an hour ahead: it is not seen in an hour.
        resource_metrics(
            &FLEET,
            &[(
                "iot_temperature_celsius",
                4.25,
                &[("device.id", "sensor-3")],
            )],
            now + Duration::hours(1),
        ),
    ])
    .await?;

    says(
        &h.row(
            r#"SELECT "name", "otelCollectorStatus", "deviceCount", "onlineDeviceCount"
               FROM "IoTFleet" WHERE "projectId" = $1"#,
        )
        .await?,
        &json!({
            "name": "Warehouse Sensors", "otelCollectorStatus": "connected",
            "deviceCount": 3, "onlineDeviceCount": 1,
        }),
    );
    let devices = h
        .rows(
            r#"SELECT "kind", "externalId", "name", "deviceType", "isUp",
                      "latestBatteryPercent"::float8, "latestSignalStrengthDbm"::float8,
                      "latestTemperatureCelsius"::float8,
                      "lastSeenAt" <= now() + interval '5 minutes' AS "seenInTime"
               FROM "IoTDevice" WHERE "projectId" = $1 ORDER BY "externalId""#,
        )
        .await?;
    assert_eq!(
        devices
            .iter()
            .map(|row| text(row, "externalId"))
            .collect::<Vec<_>>(),
        ["sensor-1", "sensor-2", "sensor-3"]
    );
    says(
        &devices[0],
        &json!({
            "kind": "Device", "name": "Dock 4", "deviceType": "thermometer", "isUp": true,
            "latestBatteryPercent": 81.5, "latestSignalStrengthDbm": -67,
        }),
    );
    says(&devices[1], &json!({"isUp": false}));
    says(
        &devices[2],
        &json!({"latestTemperatureCelsius": 4.25, "seenInTime": true}),
    );
    Ok(())
}

/// The guide's set-up of a device that sends by an OpenTelemetry SDK names the device in its
/// resource, as a phone's does.
#[tokio::test]
async fn a_device_that_sends_by_itself_is_its_fleet_s_and_no_mobile_app() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let device = [
        ("iot.fleet.name", "building-a-sensors"),
        ("device.id", "sensor-001"),
        ("device.manufacturer", "Acme"),
        ("service.name", "iot/building-a-sensors"),
        ("telemetry.sdk.language", "python"),
    ];
    let labels = [("device.id", "sensor-001")];
    h.scrape(
        &device,
        &[
            ("iot_device_up", 1.0, &labels[..]),
            ("iot_battery_percent", 87.0, &labels[..]),
        ],
    )
    .await?;
    says(
        &h.row(
            r#"SELECT f."name", f."deviceCount", f."onlineDeviceCount", d."externalId",
                      d."latestBatteryPercent"::float8
               FROM "IoTFleet" f JOIN "IoTDevice" d ON d."iotFleetId" = f."_id"
               WHERE f."projectId" = $1"#,
        )
        .await?,
        &json!({
            "name": "building-a-sensors", "deviceCount": 1, "onlineDeviceCount": 1,
            "externalId": "sensor-001", "latestBatteryPercent": 87,
        }),
    );
    assert_eq!(h.count("RumApplication").await?, 0);
    let service = h
        .row(r#"SELECT "_id"::text AS "id", "name" FROM "Service" WHERE "projectId" = $1"#)
        .await?;
    says(&service, &json!({"name": "iot/building-a-sensors"}));
    let stored = h.stored("MetricItemV3").await?;
    let owners: Vec<&str> = stored
        .iter()
        .map(|row| text(row, "primaryEntityId"))
        .collect();
    assert_eq!(owners, [text(&service, "id"); 2]);
    Ok(())
}

/// Over MQTT a device names its kind with its readings, and says in one word that it is online. Its
/// Last Will says in one that it is offline.
#[tokio::test]
async fn a_device_is_one_row_whatever_names_its_kind() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.scrape(&FLEET, &ONLINE).await?;
    let device = h.row(DEVICE).await?;
    says(&device, &json!({ "kind": "Device", "isUp": true }));
    let id = device["id"].clone();

    let named = [
        SENSOR,
        ("iot.device.kind", "Sensor"),
        ("iot.device.type", "thermometer"),
        ("iot.device.firmware", "2.1"),
    ];
    let readings = [
        ("iot_device_up", 1.0, &named[..]),
        ("iot_battery_percent", 87.0, &named[..]),
        ("iot_temperature_celsius", 21.5, &named[..]),
    ];
    // Its clock is two minutes ahead. What is said of it after that is no older.
    let ahead = Utc::now() + Duration::minutes(2);
    h.metrics(vec![resource_metrics(&FLEET, &readings, ahead)])
        .await?;
    says(
        &h.row(DEVICE).await?,
        &json!({ "id": id, "kind": "Sensor" }),
    );
    h.scrape(&FLEET, &ONLINE).await?;
    assert_eq!(devices_online(&h).await?, "1/1 online");
    h.scrape(&FLEET, &OFFLINE).await?;
    says(
        &h.row(DEVICE).await?,
        &json!({
            "id": id, "kind": "Sensor", "deviceType": "thermometer", "firmwareVersion": "2.1",
            "isUp": false, "battery": 87, "celsius": 21.5,
        }),
    );
    assert_eq!(devices_online(&h).await?, "0/1 online");

    // Only some of its metrics carry its kind, and one day they call it something else.
    h.scrape(&FLEET, &[("iot_battery_percent", 86.0, &[SENSOR])])
        .await?;
    let device = h.row(DEVICE).await?;
    says(
        &device,
        &json!({ "id": id, "kind": "Sensor", "battery": 86 }),
    );
    let renamed = [SENSOR, ("iot.device.kind", "Gateway")];
    h.scrape(&FLEET, &[("iot_battery_percent", 85.0, &renamed)])
        .await?;
    let device = h.row(DEVICE).await?;
    says(
        &device,
        &json!({ "id": id, "kind": "Gateway", "battery": 85 }),
    );

    // A server of the release before, there until an update is through, gives it a second row.
    // Use millisecond precision like Node's `Date` / `point_time` (`js_date`) so a subsequent
    // `h.scrape` in the same millisecond is never rejected by `>= "lastSeenAt"`.
    let seen = DateTime::<Utc>::from_timestamp_millis(Utc::now().timestamp_millis())
        .unwrap_or_else(Utc::now);
    sqlx::query(
        r#"INSERT INTO "IoTDevice" ("projectId", "iotFleetId", "kind", "externalId", "isUp",
               "lastSeenAt", "version", "createdByActorType")
           SELECT "projectId", "iotFleetId", 'Device', "externalId", FALSE, $1, 0, 'System'
           FROM "IoTDevice""#,
    )
    .bind(seen)
    .execute(&h.pool)
    .await?;
    h.scrape(&FLEET, &ONLINE).await?;
    says(
        &h.row(DEVICE).await?,
        &json!({ "id": id, "kind": "Gateway", "isUp": true, "battery": 85 }),
    );
    assert_eq!(devices_online(&h).await?, "1/1 online");
    Ok(())
}

/// What a device measured is as old as its own clock says, and what it said of being online as old
/// as it is.
#[tokio::test]
async fn a_device_whose_clock_is_late_has_its_readings() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.scrape(&FLEET, &ONLINE).await?;
    let labels = [SENSOR];
    let readings = [("iot_battery_percent", 40.0, &labels[..])];
    h.metrics(vec![resource_metrics(&FLEET, &readings, minutes_ago(60))])
        .await?;
    says(
        &h.row(DEVICE).await?,
        &json!({ "isUp": true, "battery": 40 }),
    );
    Ok(())
}

/// Beside what is left out for its time, each device has the reading that it sent.
#[tokio::test]
async fn a_reading_beside_one_of_an_older_history_is_its_own_device_s() -> TestResult {
    const POINTS: &str = "/scopeMetrics/0/metrics/0/gauge/dataPoints";
    let h = ou_testkit::or_skip!(harness().await?);
    let taken = |device, percent, days| {
        let labels = [("device.id", device)];
        let readings = [("iot_battery_percent", percent, &labels[..])];
        resource_metrics(&FLEET, &readings, Utc::now() - Duration::days(days))
    };
    let mut readings = taken("sensor-000", 5.0, 500);
    let point = taken("sensor-001", 87.0, 0).pointer(POINTS).cloned();
    let points = readings.pointer_mut(POINTS).and_then(Value::as_array_mut);
    let (points, point) = points.zip(point).ok_or("no points")?;
    points.extend(point.as_array().into_iter().flatten().cloned());
    h.metrics(vec![readings]).await?;
    let sql = r#"SELECT "externalId" AS "device", "latestBatteryPercent"::float8 AS "battery"
                 FROM "IoTDevice" WHERE "projectId" = $1"#;
    let expected = json!({ "device": "sensor-001", "battery": 87 });
    says(&h.row(sql).await?, &expected);
    Ok(())
}

/// A device that sends for itself is alone in its request, and a gateway may send its devices in
/// several.
#[tokio::test]
async fn a_fleet_has_the_devices_of_every_request() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    for (device, online) in [("a-1", "1/1"), ("a-2", "2/2"), ("a-3", "3/3")] {
        h.scrape(&FLEET, &[("iot_device_up", 1.0, &[("device.id", device)])])
            .await?;
        assert_eq!(devices_online(&h).await?, format!("{online} online"));
    }
    h.scrape(&FLEET, &[("iot_device_up", 0.0, &[("device.id", "a-2")])])
        .await?;
    assert_eq!(devices_online(&h).await?, "2/3 online");
    let parts: [&[Reading<'_>]; 2] = [
        &[
            ("iot_device_up", 1.0, &[("device.id", "b-1")]),
            ("iot_device_up", 1.0, &[("device.id", "b-2")]),
        ],
        &[("iot_battery_percent", 50.0, &[("device.id", "b-3")])],
    ];
    for part in parts {
        h.scrape(&FLEET, part).await?;
    }
    assert_eq!(devices_online(&h).await?, "4/6 online");

    // Many at once, as after a power cut: the last of them is counted soon after, too.
    let devices: Vec<String> = (0..20).map(|number| format!("c-{number}")).collect();
    let h = &h;
    let sent = devices.iter().map(|device| async move {
        let labels = [("device.id", device.as_str())];
        h.scrape(&FLEET, &[("iot_device_up", 1.0, &labels)]).await
    });
    for sent in join_all(sent).await {
        sent?;
    }
    let started = Instant::now();
    while devices_online(h).await? != "24/26 online" && started.elapsed().as_secs() < 20 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(devices_online(h).await?, "24/26 online");
    Ok(())
}
