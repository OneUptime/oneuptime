//! What is open about a managed device when its monitor reads no device any more: it resolves once a
//! read of the connection has listed every device without it, and stays while nobody knows.

use crate::anomalies::Project;
use crate::complete_monitoring::steps_of_template;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// A connection of the project to a device manager.
struct Connection<'a> {
    project: &'a Project,
    provider: &'static str,
    id: Uuid,
}

impl<'a> Connection<'a> {
    async fn of(project: &'a Project, provider: &'static str) -> Result<Self, TestError> {
        let id = sqlx::query_scalar(
            r#"INSERT INTO "DeviceManagementConnection"
                 ("projectId", "version", "name", "provider", "secrets")
               VALUES ($1, 1, $2, $2, 'sealed') RETURNING "_id""#,
        )
        .bind(project.seeded.project_id)
        .bind(provider)
        .fetch_one(&project.pool)
        .await?;
        Ok(Self {
            project,
            provider,
            id,
        })
    }

    fn reading(&self, at: DateTime<Utc>, name: &str, value: i64, more: Value) -> Value {
        let mut attributes = json!({
            "oneuptime.managed_device.connection.id": self.id.to_string(),
            "oneuptime.managed_device.provider": self.provider,
        });
        if let (Some(attributes), Value::Object(more)) = (attributes.as_object_mut(), more) {
            attributes.extend(more);
        }
        let gauge = json!({
            "name": name, "metricPointType": "Gauge", "value": value, "attributes": attributes,
        });
        self.project.row(self.id, "time", at, gauge)
    }

    /// The iPad, which has not checked in for three days.
    fn ipad(&self, at: DateTime<Utc>, is_host: &str) -> Value {
        let ipad = json!({
            "oneuptime.managed_device.name": "iPad 7",
            "oneuptime.managed_device.platform": "ipados",
            "oneuptime.managed_device.is_host": is_host,
        });
        let name = "oneuptime.managed_device.check_in.age";
        self.reading(at, name, 3 * 24 * 60, ipad)
    }

    /// A read of the connection that worked, and whether it recorded every device.
    fn read(&self, at: DateTime<Utc>, every_device: &str) -> Value {
        let read = json!({
            "oneuptime.managed_device.connection.read.outcome": "partial",
            "oneuptime.managed_device.connection.read.every_device": every_device,
        });
        self.reading(at, "oneuptime.managed_device.connection.read.age", 0, read)
    }

    /// One that the device manager refused.
    fn refused(&self, at: DateTime<Utc>) -> Value {
        let refused = json!({ "oneuptime.managed_device.connection.read.outcome": "failed" });
        let name = "oneuptime.managed_device.connection.read.age";
        self.reading(at, name, 60, refused)
    }
}

/// Of the monitor, how much a check opened and how much it resolved.
async fn judge(
    project: &Project,
    monitor: Uuid,
    at: DateTime<Utc>,
    readings: &[Value],
) -> Result<(usize, usize), TestError> {
    project.insert("MetricItemV3", readings).await?;
    let judged = project.judge(monitor, at).await?;
    Ok((
        judged.incidents_opened.len() + judged.alerts_opened.len(),
        judged.incidents_resolved.len() + judged.alerts_resolved.len(),
    ))
}

/// The recommended alert of the Apple devices of an Esper connection.
fn apple_devices() -> Result<Value, serde_json::Error> {
    let alerts = include_str!("../fixtures/managed_device_alerts.json");
    let alerts: Value = serde_json::from_str(alerts)?;
    Ok(alerts["esper-apple-device-stopped-checking-in"].clone())
}

const FILTERS: &str =
    "/config/metricViewConfig/queryConfigs/0/metricQueryData/filterData/attributes";

/// The only Apple device of a fleet leaves Esper, or gets the agent.
#[tokio::test]
async fn the_alert_of_the_last_device_resolves_once_every_device_is_read_without_it() -> TestResult
{
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    for gets_the_agent in [false, true] {
        let esper = Connection::of(&project, "esper").await?;
        let mut alert = apple_devices()?;
        let filters = alert.pointer_mut(FILTERS).ok_or("the filters")?;
        filters["oneuptime.managed_device.connection.id"] = json!(esper.id.to_string());
        let steps = steps_of_template(&project.seeded, "metricMonitor", &alert)?;
        let monitor = project
            .monitor_with_steps(monitor_type::METRICS, steps)
            .await?;
        // The monitor reads two hours, so each check reads what is new alone.
        let at = |hours: i64| project.now + ChronoDuration::hours(hours);
        let new = |hours: i64| at(hours) - ChronoDuration::minutes(10);

        let first = [esper.ipad(new(0), "false"), esper.read(new(0), "true")];
        assert_eq!(judge(&project, monitor, at(0), &first).await?, (2, 0));
        // The key is refused; the connection is off; the list of devices is cut short.
        for (hours, readings) in [
            (3, vec![esper.refused(new(3))]),
            (6, Vec::new()),
            (9, vec![esper.read(new(9), "false")]),
        ] {
            let kept = judge(&project, monitor, at(hours), &readings).await?;
            assert_eq!(kept, (0, 0), "after {hours} hours");
        }
        let mut last = vec![esper.read(new(12), "true")];
        if gets_the_agent {
            last.push(esper.ipad(new(12), "true"));
        }
        let over = judge(&project, monitor, at(12), &last).await?;
        assert_eq!(over, (0, 2), "gets the agent: {gets_the_agent}");
    }
    Ok(())
}

/// A monitor of the devices of every connection knows only once each connection that has devices
/// was read.
#[tokio::test]
async fn an_alert_of_any_connection_waits_for_each_that_has_devices() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let esper = Connection::of(&project, "esper").await?;
    let intune = Connection::of(&project, "intune").await?;
    Connection::of(&project, "soti").await?;
    sqlx::query(
        r#"INSERT INTO "ManagedDevice" ("projectId", "connectionId", "version",
             "providerDeviceId", "deviceName")
           VALUES ($1, $2, 1, 'd1', 'iPhone')"#,
    )
    .bind(project.seeded.project_id)
    .bind(intune.id)
    .execute(&project.pool)
    .await?;
    let mut alert = apple_devices()?;
    let filters = alert.pointer_mut(FILTERS).ok_or("the filters")?;
    *filters = json!({ "oneuptime.managed_device.is_host": "false" });
    let steps = steps_of_template(&project.seeded, "metricMonitor", &alert)?;
    let monitor = project
        .monitor_with_steps(monitor_type::METRICS, steps)
        .await?;
    let at = |hours: i64| project.now + ChronoDuration::hours(hours);
    let new = |hours: i64| at(hours) - ChronoDuration::minutes(10);

    let first = [esper.ipad(new(0), "false")];
    assert_eq!(judge(&project, monitor, at(0), &first).await?, (2, 0));
    let of_one = [esper.read(new(3), "true"), intune.refused(new(3))];
    assert_eq!(judge(&project, monitor, at(3), &of_one).await?, (0, 0));
    let of_both = [esper.read(new(6), "true"), intune.read(new(6), "true")];
    assert_eq!(judge(&project, monitor, at(6), &of_both).await?, (0, 2));
    Ok(())
}
