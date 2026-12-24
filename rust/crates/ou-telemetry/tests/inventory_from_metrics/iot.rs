//! `IoTDevice` and the fleet's counts, from a gateway's or a collector's series.

use crate::harness::{harness, resource_metrics, says, text, TestResult};
use chrono::{Duration, Utc};
use serde_json::json;

const FLEET: [(&str, &str); 1] = [("iot.fleet.name", "Warehouse Sensors")];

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
