//! A device that reports over MQTT to a whole server: from what it publishes to its readings, its
//! place in the inventory and the monitor that says it is offline.

use std::sync::Arc;
use std::time::Instant;

use chrono::{TimeDelta, Utc};
use futures::{SinkExt as _, StreamExt as _};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_ingest::secondary::{MqttPacket, MQTT_CONNACK_ACCEPTED};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use uuid::Uuid;

use crate::alerting_monitors::AlertingMonitors;
use crate::data_observability_agent::serve;
use crate::support::{
    compose, composition, image, mounted, on_a_stack_of_its_own, rows_once, Services, TestResult,
    LIMIT,
};

const ENCRYPTION_SECRET: &str = concat!("iot-devices-", "encryption-0123456789");
const CLUSTER_KEY: &str = concat!("iot-devices-", "cluster-0123456789");

/// The device pump-1 of the fleet Plant signs in with the credential it has of its own.
struct Pump {
    credential: Uuid,
    secret: Uuid,
}

impl Pump {
    /// Its CONNECT, with a Last Will, and then a reading.
    fn says(&self) -> [Vec<u8>; 2] {
        let topic = |about: &str| format!("oneuptime/plant/pump-1/{about}");
        let connect = MqttPacket::Connect {
            client_id: "pump-1".to_string(),
            username: Some(self.credential.to_string()),
            password: Some(self.secret.to_string().into_bytes()),
            will: Some((topic("status"), b"offline".to_vec())),
            keep_alive: 60,
        };
        let reading = MqttPacket::Publish {
            topic: topic("telemetry"),
            qos: 1,
            packet_id: Some(1),
            payload: br#"{"metrics": {"iot_battery_percent": 80}, "attributes": {"iot.device.kind": "Pump"}}"#
                .to_vec(),
        };
        [connect.encode(), reading.encode()]
    }

    /// What the server answers both with.
    fn hears() -> [Vec<u8>; 2] {
        let accepted = MqttPacket::ConnAck {
            session_present: false,
            return_code: MQTT_CONNACK_ACCEPTED,
        };
        [accepted, MqttPacket::PubAck { packet_id: 1 }].map(|answer| answer.encode())
    }

    /// Says it over WebSocket, and leaves the connection open.
    async fn reports_to(
        &self,
        url: &str,
    ) -> TestResult<WebSocketStream<MaybeTlsStream<TcpStream>>> {
        let mut request = url.into_client_request()?;
        let headers = request.headers_mut();
        headers.insert("sec-websocket-protocol", "mqtt".parse()?);
        let (mut socket, _) = tokio_tungstenite::connect_async(request).await?;
        for (said, heard) in self.says().into_iter().zip(Self::hears()) {
            socket.send(Message::Binary(said.into())).await?;
            let answer = socket.next().await.ok_or("an answer")??;
            assert_eq!(answer.into_data(), heard);
        }
        Ok(socket)
    }
}

/// Where a device reaches a server over WebSocket.
fn mqtt_at(url: &str) -> String {
    url.replacen("http", "ws", 1) + "/mqtt"
}

/// Waits until the inventory says of pump-1 whether it is up, and its battery. It is one device,
/// though its Last Will does not say, as its readings do, that it is a pump.
async fn inventory_says(pool: &PgPool, is_up: bool) -> TestResult {
    let started = Instant::now();
    loop {
        let found: Vec<(String, Option<bool>, Option<f64>)> = sqlx::query_as(
            r#"SELECT "kind", "isUp", "latestBatteryPercent"::float8
               FROM "IoTDevice" WHERE "externalId" = 'pump-1'"#,
        )
        .fetch_all(pool)
        .await?;
        let expected = [("Pump".to_string(), Some(is_up), Some(80.0))];
        if found == expected || started.elapsed() > LIMIT {
            assert_eq!(found, expected);
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// The stock alert "Device Offline" of the fleet Plant: the step's name, what it reads, and when
/// it is met.
fn device_offline() -> ((&'static str, Value), Value) {
    let step = json!({
        "fleetIdentifier": "Plant",
        "judgeLatestReading": true,
        "resourceFilters": {},
        "rollingTime": "Past 30 Minutes",
        "metricViewConfig": {
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "device_up" },
                "metricQueryData": {
                    "filterData": {
                        "metricName": "iot_device_up", "attributes": {}, "aggegationType": "Min",
                    },
                    "groupByAttributeKeys": ["device.id"],
                },
            }],
            "formulaConfigs": [],
        },
    });
    let filter = json!({
        "checkOn": "Metric Value",
        "filterType": "Less Than",
        "value": 1,
        "metricMonitorOptions": {
            "metricAlias": "device_up",
            "metricAggregationType": "Any Value",
            "onNoDataPolicy": "Treat As Zero",
        },
    });
    (("iotMonitor", step), filter)
}

/// A device that says nothing of itself but its readings is up. One that lost its connection and
/// is back, another way or on another server, stays up (#18221); one whose connection is cut is
/// reported offline (#18031). One whose server stops is not, and what it said last is stored
/// (#18201).
#[test]
fn a_device_is_up_while_it_sends_readings_and_offline_once_it_is_cut_off() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let tables = ["MetricItemV3", "MonitorLogV4"];
        let Some((database, clickhouse)) = fresh_clickhouse_tables(&tables).await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let [project, fleet, credential, secret] = [(); 4].map(|()| Uuid::new_v4());
        let pump = Pump { credential, secret };
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Plant', $1::text)"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IoTFleet" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Plant', $1::text)"#,
        )
        .bind(fleet)
        .bind(project)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IoTDeviceCredential"
                 ("_id", "version", "projectId", "iotFleetId", "name", "externalId", "secretKey", "createdAt")
               VALUES ($1, 1, $2, $3, 'Pump 1', 'pump-1', $4, $5)"#,
        )
        .bind(credential)
        .bind(project)
        .bind(fleet)
        .bind(ou_crypto::encrypt(&secret.to_string(), ENCRYPTION_SECRET))
        .bind(Utc::now() - TimeDelta::days(1))
        .execute(&pool)
        .await?;
        let settings = [
            ("CLICKHOUSE_DATABASE", database.database()),
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
            ("ONEUPTIME_SECRET", CLUSTER_KEY),
        ];
        let files = image()?;
        let server = compose(&services.env(&settings), files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let monitors = AlertingMonitors::of(&pool, project).await?;
        let worker = composition(&services, &settings).await?;
        let (step, filter) = device_offline();
        let monitor = monitors.add("Device offline", "IoT Device", step, filter);
        let monitor = monitor.await?;
        // What is stored of whether the device is up, in the order it was said.
        let ups = async |count: usize| -> TestResult<Vec<Value>> {
            let sql = "SELECT value FROM MetricItemV3 WHERE name = 'iot_device_up' ORDER BY time";
            let rows = rows_once(&clickhouse, sql, count).await?;
            Ok(rows.iter().map(|row| row["value"].clone()).collect())
        };

        let (url, _serving) = serve(server.router.clone()).await?;
        let url = mqtt_at(&url);
        let _over_web = pump.reports_to(&url).await?;
        assert_eq!(ups(1).await?, [1.0]);
        inventory_says(&pool, true).await?;
        assert!(monitors.judge(monitor, &worker).await?.is_empty());

        // The server does not know that the connection is lost when the device is back.
        let broker = server.routes.mqtt_broker().ok_or("a broker")?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let mut over_tcp = TcpStream::connect(listener.local_addr()?).await?;
        let (_running, stopped) = tokio::sync::oneshot::channel();
        tokio::spawn(Arc::clone(&broker).serve_tcp(listener, stopped));
        for (said, heard) in pump.says().into_iter().zip(Pump::hears()) {
            over_tcp.write_all(&said).await?;
            let mut answer = vec![0; heard.len()];
            over_tcp.read_exact(&mut answer).await?;
            assert_eq!(answer, heard);
        }
        assert_eq!(ups(2).await?, [1.0, 1.0]);

        // Then it is back on another server, before this one learns that it is gone from here.
        let own_files = tempfile::tempdir()?;
        let wal = own_files.path().display().to_string();
        let settings = [&settings[..], &[("TELEMETRY_WAL_DIR", wal.as_str())]].concat();
        let other = compose(&services.env(&settings), files.path(), Vec::new()).await?;
        mounted(&other).await?;
        let (other_url, _serving_too) = serve(other.router.clone()).await?;
        let elsewhere = pump.reports_to(&mqtt_at(&other_url)).await?;
        over_tcp.set_zero_linger()?;
        drop(over_tcp);
        let started = Instant::now();
        while broker.active_connections() > 0 && started.elapsed() < LIMIT {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(broker.active_connections(), 0);
        assert_eq!(ups(3).await?, [1.0, 1.0, 1.0]);
        inventory_says(&pool, true).await?;
        assert!(monitors.judge(monitor, &worker).await?.is_empty());

        drop(elsewhere);
        assert_eq!(ups(4).await?, [1.0, 1.0, 1.0, 0.0]);
        inventory_says(&pool, false).await?;
        assert_eq!(
            monitors.judge(monitor, &worker).await?,
            ["Device offline - Device: pump-1"]
        );

        // The server stops while the device is back: what it said is stored, and it stays up.
        let mut over_web = pump.reports_to(&url).await?;
        let limit = std::time::Duration::from_secs(2);
        server.routes.drain_background_tasks(limit).await;
        let ended = tokio::time::timeout(LIMIT, over_web.next()).await?;
        assert!(!matches!(ended, Some(Ok(Message::Binary(_)))), "{ended:?}");
        assert_eq!(ups(5).await?, [1.0, 1.0, 1.0, 0.0, 1.0]);
        Ok(())
    })
}
