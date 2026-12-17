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
            "latestBatteryPercent": 81.5, "latestSignalStrengthDbm": -67.0,
        }),
    );
    says(&devices[1], &json!({"isUp": false}));
    says(
        &devices[2],
        &json!({"latestTemperatureCelsius": 4.25, "seenInTime": true}),
    );
    Ok(())
}
