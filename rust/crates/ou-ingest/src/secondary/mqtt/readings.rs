//! What an MQTT publish says: the device that its topic names, and the readings in its payload.
//! What cannot be read is dropped for a reason that the log gives, as MQTT 3.1.1 has no answer
//! that says no to a publish.

use crate::otlp_bridge::{datetime_to_unix_nano, kv_str};
use crate::otlp_fields::{name_of, stated_unix_nano};
use chrono::{DateTime, Utc};
use ou_config::{js, js_json};
use ou_telemetry::otlp_codec::{
    InstrumentationScope, KeyValue, NumberDataPoint, NumberValue, OtlpMetric, OtlpMetricData,
    OtlpMetricsRequest, OtlpResource, ResourceMetrics, ScopeMetrics,
};
use serde_json::{Map, Value};

pub(super) const MAX_PAYLOAD_BYTES: usize = 128 * 1024;
const MAX_METRICS: usize = 100;
const MAX_METRIC_NAME_LENGTH: usize = 255;
const MAX_ATTRIBUTES: usize = 20;
/// How long the name and the value of an attribute can be.
const MAX_ATTRIBUTE_LENGTH: usize = 256;
/// How long the names of a fleet and of a device can be, as they are stored.
const MAX_NAME_LENGTH: usize = 100;
/// The metric that says whether a device is up.
const DEVICE_UP_METRIC: &str = "iot_device_up";

const UNSUPPORTED_TOPIC: &str = "Unsupported topic. Expected oneuptime/<fleet>/<device>/telemetry, oneuptime/<fleet>/<device>/metrics/<metricName>, or oneuptime/<fleet>/<device>/status.";
const NO_OBJECT: &str = "Telemetry payload must be a JSON object.";
const NO_METRICS: &str = r#"Telemetry payload carries no numeric metric values. Expected { "metrics": { "<name>": <number> } } or numeric top-level fields."#;
const NO_STATUS: &str = r#"Status payload must be "online" or "offline" (also accepted: 1/0, true/false, up/down, or { "status": "..." })."#;

/// The device that a topic names.
#[derive(Debug, Clone, Copy)]
pub(super) struct Device<'a> {
    pub(super) fleet: &'a str,
    pub(super) id: &'a str,
}

/// What a device publishes under `oneuptime/<fleet>/<device>/`.
enum About<'a> {
    /// To `telemetry`: readings, by their names.
    Readings,
    /// To `metrics/<name>`: one reading.
    Reading(&'a str),
    /// To `status`: whether it is up.
    Status,
}

/// The readings of one publish.
#[derive(Debug)]
pub(super) struct Published<'a> {
    pub(super) device: Device<'a>,
    time_unix_nano: u64,
    attributes: Vec<KeyValue>,
    metrics: Vec<(String, f64)>,
}

/// Reads what is published to `topic`, or says why it is dropped.
pub(super) fn read_publish<'a>(
    topic: &'a str,
    payload: &[u8],
    now: DateTime<Utc>,
) -> Result<Published<'a>, String> {
    if payload.len() > MAX_PAYLOAD_BYTES {
        let bytes = payload.len();
        return Err(format!(
            "Payload is {bytes} bytes; the maximum is {MAX_PAYLOAD_BYTES}."
        ));
    }
    let (device, about) = read_topic(topic).ok_or(UNSUPPORTED_TOPIC)?;
    let text = String::from_utf8_lossy(payload);
    let fields = match js_json::from_str(&text) {
        Ok(Value::Object(fields)) => Some(fields),
        _ => None,
    };
    let field = |name: &str| fields.as_ref().and_then(|fields| fields.get(name));
    let metrics = match about {
        About::Readings => read_metrics(fields.as_ref().ok_or(NO_OBJECT)?)?,
        About::Reading(name) => {
            let value = match &fields {
                Some(_) => field("value").and_then(reading),
                None => bare_number(&text),
            };
            let value = value.ok_or_else(|| {
                format!(
                    r#"Metric payload for "{name}" must be a bare number or {{ "value": <number> }}."#
                )
            })?;
            vec![(name.to_string(), value)]
        }
        About::Status => {
            let status = match (&fields, field("status")) {
                (None, _) => text.to_string(),
                (_, Some(Value::Bool(is_up))) => is_up.to_string(),
                (_, status) => status.and_then(name_of).unwrap_or_default(),
            };
            let is_up = read_status(&status).ok_or(NO_STATUS)?;
            vec![(DEVICE_UP_METRIC.to_string(), f64::from(is_up))]
        }
    };
    let stated = field("timestamp").and_then(stated_unix_nano);
    Ok(Published {
        device,
        time_unix_nano: stated.unwrap_or_else(|| datetime_to_unix_nano(now)),
        attributes: fields.as_ref().map(read_attributes).unwrap_or_default(),
        metrics,
    })
}

/// The device that a topic names, and what is said of it there. `None` for a topic that is not
/// one of the three.
fn read_topic(topic: &str) -> Option<(Device<'_>, About<'_>)> {
    let parts: Vec<&str> = topic.split('/').collect();
    let (fleet, id, about) = match parts[..] {
        ["oneuptime", fleet, id, "telemetry"] => (fleet, id, About::Readings),
        ["oneuptime", fleet, id, "status"] => (fleet, id, About::Status),
        ["oneuptime", fleet, id, "metrics", name] => {
            (fleet, id, About::Reading(metric_name(name)?))
        }
        _ => return None,
    };
    let is_name = |name: &str| {
        !name.is_empty()
            && js::utf16_len(name) <= MAX_NAME_LENGTH
            && !name.contains(['+', '#'])
            && !name.starts_with('$')
    };
    (is_name(fleet) && is_name(id)).then_some((Device { fleet, id }, about))
}

/// The numbers that `fields` holds under `metrics`, or else those that it holds itself. What is
/// no number, or has no name for a metric, is left out.
fn read_metrics(fields: &Map<String, Value>) -> Result<Vec<(String, f64)>, String> {
    let named = fields.get("metrics").and_then(Value::as_object);
    let given: Vec<(&String, &Value)> = match named {
        Some(named) => named.iter().collect(),
        None => fields
            .iter()
            .filter(|(name, _)| !matches!(name.as_str(), "metrics" | "attributes" | "timestamp"))
            .collect(),
    };
    if given.len() > MAX_METRICS {
        return Err(format!(
            "Telemetry payload carries {} metrics; the maximum per publish is {MAX_METRICS}.",
            given.len()
        ));
    }
    let metrics: Vec<(String, f64)> = given
        .into_iter()
        .filter_map(|(name, value)| Some((metric_name(name)?.to_string(), reading(value)?)))
        .collect();
    if metrics.is_empty() {
        return Err(NO_METRICS.to_string());
    }
    Ok(metrics)
}

/// The name of a metric without the white space around it, when it can be one.
fn metric_name(name: &str) -> Option<&str> {
    let name = js::trim(name);
    let is_name = !name.is_empty()
        && js::utf16_len(name) <= MAX_METRIC_NAME_LENGTH
        && !name.contains(|letter: char| letter.is_ascii_control());
    is_name.then_some(name)
}

/// A number, or a yes or a no as 1 or 0.
fn reading(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64().filter(|number| number.is_finite()),
        Value::Bool(flag) => Some(f64::from(*flag)),
        _ => None,
    }
}

/// The number that a whole payload is.
fn bare_number(text: &str) -> Option<f64> {
    let is_blank = js::trim(text).is_empty();
    Some(js::number(text)).filter(|number| !is_blank && number.is_finite())
}

/// Whether a status says that its device is up.
fn read_status(status: &str) -> Option<bool> {
    match js::trim(status).to_lowercase().as_str() {
        "online" | "1" | "true" | "up" | "connected" => Some(true),
        "offline" | "0" | "false" | "down" | "disconnected" => Some(false),
        _ => None,
    }
}

/// The attributes that a payload gives its readings. Which device and which fleet a reading is of
/// is said by its topic alone, so what the payload says of that is left out.
fn read_attributes(fields: &Map<String, Value>) -> Vec<KeyValue> {
    let says_whose = |name: &str| {
        name == "device.id" || name.starts_with("resource.") || name.starts_with("scope.")
    };
    let given = fields.get("attributes").and_then(Value::as_object);
    given
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
            let name = js::trim(name);
            if name.is_empty() || js::utf16_len(name) > MAX_ATTRIBUTE_LENGTH || says_whose(name) {
                return None;
            }
            let value = match value {
                Value::Bool(flag) => flag.to_string(),
                _ => name_of(value)?,
            };
            Some(kv_str(name, js::utf16_prefix(&value, MAX_ATTRIBUTE_LENGTH)))
        })
        .take(MAX_ATTRIBUTES)
        .collect()
}

impl Device<'_> {
    /// Whether it is the device `id` of `fleet`. A fleet is the same however its letters' case is
    /// written, a device is not.
    pub(super) fn is(&self, fleet: &str, id: &str) -> bool {
        self.fleet.to_lowercase() == fleet.to_lowercase() && self.id == id
    }
}

impl Published<'_> {
    /// What it says itself of whether its device is up.
    fn says_up(&self) -> Option<f64> {
        let mut metrics = self.metrics.iter();
        let says = metrics.find(|(name, _)| name.eq_ignore_ascii_case(DEVICE_UP_METRIC));
        says.map(|(_, value)| *value)
    }

    /// Whether it says that its device is offline.
    pub(super) fn says_offline(&self) -> bool {
        self.says_up().is_some_and(|value| value < 1.0)
    }

    /// The same, sent by a device that is there. One that sends a reading is up: one that said it
    /// was online when it connected, and sends readings since, would otherwise be missed as
    /// silent. What it says of that itself goes first.
    pub(super) fn into_sign_of_life(mut self) -> Self {
        if self.says_up().is_none() {
            self.metrics.push((DEVICE_UP_METRIC.to_string(), 1.0));
        }
        self
    }

    /// Its readings as OTLP metrics, of the fleet as `stored_fleet` writes its name, or else as
    /// the topic does.
    pub(super) fn into_metrics(self, stored_fleet: Option<&str>) -> OtlpMetricsRequest {
        let Self {
            device,
            time_unix_nano,
            mut attributes,
            metrics,
        } = self;
        let fleet = stored_fleet.unwrap_or(device.fleet);
        attributes.push(kv_str("device.id", device.id));
        let metrics = metrics.into_iter().map(|(name, value)| OtlpMetric {
            name,
            description: String::new(),
            unit: String::new(),
            data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                attributes: attributes.clone(),
                start_time_unix_nano: 0,
                time_unix_nano,
                value: Some(NumberValue::Double(value)),
                exemplars: Vec::new(),
                flags: 0,
            }]),
        });
        let scope_metrics = ScopeMetrics {
            scope: Some(InstrumentationScope {
                name: "oneuptime-mqtt-ingest".to_string(),
                ..InstrumentationScope::default()
            }),
            metrics: metrics.collect(),
            schema_url: String::new(),
        };
        OtlpMetricsRequest {
            resource_metrics: vec![ResourceMetrics {
                resource: Some(OtlpResource {
                    attributes: vec![
                        kv_str("iot.fleet.name", fleet),
                        kv_str("service.name", format!("iot/{fleet}")),
                    ],
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![scope_metrics],
                schema_url: String::new(),
            }],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    /// The metrics of a device's publish by their names, or why it is dropped.
    fn read(topic: &str, payload: &str) -> Result<HashMap<String, f64>, String> {
        let published = read_publish(topic, payload.as_bytes(), Utc::now())?.into_sign_of_life();
        let count = published.metrics.len();
        let metrics: HashMap<String, f64> = published.metrics.into_iter().collect();
        assert_eq!(metrics.len(), count, "a metric is there twice");
        Ok(metrics)
    }

    fn named(metrics: &[(&str, f64)]) -> Result<HashMap<String, f64>, String> {
        let owned = |(name, value): &(&str, f64)| (name.to_string(), *value);
        Ok(metrics.iter().map(owned).collect())
    }

    #[test]
    fn only_the_documented_topics_are_read() {
        let long = "n".repeat(101);
        let status = |fleet: &str, device: &str| format!("oneuptime/{fleet}/{device}/status");
        for topic in [
            "oneuptime/plant/pump-1".to_string(),
            "oneuptime/plant/pump-1/temp".to_string(),
            "oneuptime/plant/pump-1/metrics".to_string(),
            "oneuptime/plant/pump-1/metrics/temp/inside".to_string(),
            "oneuptime/plant/pump-1/status/now".to_string(),
            "/oneuptime/plant/pump-1/status".to_string(),
            "Oneuptime/plant/pump-1/status".to_string(),
            "zigbee2mqtt/bridge/state".to_string(),
            "$SYS/broker/connection/gateway/state".to_string(),
            "oneuptime/plant/pump-1/metrics/ ".to_string(),
            "oneuptime/plant/pump-1/metrics/a\nb".to_string(),
            format!("oneuptime/plant/pump-1/metrics/{}", "n".repeat(256)),
            status("", "pump-1"),
            status("plant", ""),
            status("+", "pump-1"),
            status("plant", "#"),
            status("$plant", "pump-1"),
            status(&long, "pump-1"),
            status("plant", &long),
            String::new(),
        ] {
            assert_eq!(read(&topic, "1"), Err(UNSUPPORTED_TOPIC.into()), "{topic}");
        }
        let up = named(&[("iot_device_up", 1.0)]);
        assert_eq!(read(&status(&long[1..], &long[1..]), "1"), up);
    }

    #[test]
    fn a_payload_is_read_as_its_topic_says() {
        let up = ("iot_device_up", 1.0);
        let telemetry = |payload: &str| read("oneuptime/plant/pump-1/telemetry", payload);
        let fields = r#"{"temp": 21.5, "open": true, "timestamp": 1750000000, "firmware": "7",
            " wet ": false, "": 1, "inside": {"temp": 1}, "all": [1], "none": null}"#;
        let read_fields = named(&[("temp", 21.5), ("open", 1.0), ("wet", 0.0), up]);
        assert_eq!(telemetry(fields), read_fields);
        assert_eq!(
            telemetry(r#"{"metrics": {"timestamp": 5}, "temp": 21.5}"#),
            named(&[("timestamp", 5.0), up])
        );
        let down = r#"{"temp": 21.5, "IOT_device_up": 0}"#;
        assert_eq!(
            telemetry(down),
            named(&[("temp", 21.5), ("IOT_device_up", 0.0)])
        );
        for payload in ["", "21.5", "[21.5]", r#""on""#, "{", "true"] {
            assert_eq!(telemetry(payload), Err(NO_OBJECT.into()), "{payload}");
        }
        for payload in [
            "{}",
            r#"{"temp": "21.5"}"#,
            r#"{"metrics": {"temp": null}, "wet": 1}"#,
        ] {
            assert_eq!(telemetry(payload), Err(NO_METRICS.into()), "{payload}");
        }

        let temp = |payload: &str| read("oneuptime/plant/pump-1/metrics/ temp ", payload);
        for (payload, value) in [
            ("21.5", 21.5),
            (" -3\n", -3.0),
            ("1e3", 1000.0),
            (r#"{"value": 21.5}"#, 21.5),
            (r#"{"value": true}"#, 1.0),
        ] {
            assert_eq!(temp(payload), named(&[("temp", value), up]), "{payload}");
        }
        let refused =
            r#"Metric payload for "temp" must be a bare number or { "value": <number> }."#;
        for payload in [
            "",
            " ",
            "NaN",
            "Infinity",
            "21,5",
            r#"{"value": "21.5"}"#,
            "{}",
        ] {
            assert_eq!(temp(payload), Err(refused.into()), "{payload}");
        }

        let status = |payload: &str| read("oneuptime/plant/pump-1/status", payload);
        for (payload, is_up) in [
            ("online", 1.0),
            (" Offline\n", 0.0),
            ("1", 1.0),
            ("false", 0.0),
            ("UP", 1.0),
            ("disconnected", 0.0),
            (r#"{"status": "down"}"#, 0.0),
            (r#"{"status": true}"#, 1.0),
            (r#"{"status": 0}"#, 0.0),
        ] {
            let read = named(&[("iot_device_up", is_up)]);
            assert_eq!(status(payload), read, "{payload}");
        }
        for payload in ["", "maybe", "2", "{}", r#"{"status": 200}"#, r#"{"up": 1}"#] {
            assert_eq!(status(payload), Err(NO_STATUS.into()), "{payload}");
        }
    }

    #[test]
    fn a_publish_with_too_much_in_it_is_dropped_whole() {
        let topic = "oneuptime/plant/pump-1/telemetry";
        let of = |count: usize| {
            let metrics: Map<String, Value> = (0..count)
                .map(|number| (format!("metric_{number}"), json!(number)))
                .collect();
            [json!({ "metrics": metrics }), Value::Object(metrics)]
        };
        for payload in of(100) {
            let read = read(topic, &payload.to_string()).map(|metrics| metrics.len());
            assert_eq!(read, Ok(101), "they, and that the device is up");
        }
        for payload in of(101) {
            assert_eq!(
                read(topic, &payload.to_string()),
                Err(
                    "Telemetry payload carries 101 metrics; the maximum per publish is 100.".into()
                )
            );
        }
        let reading = r#"{"temp": 21.5}"#;
        let padded = |bytes: usize| reading.to_string() + &" ".repeat(bytes - reading.len());
        assert!(read(topic, &padded(128 * 1024)).is_ok());
        assert_eq!(
            read(topic, &padded(128 * 1024 + 1)),
            Err("Payload is 131073 bytes; the maximum is 131072.".into())
        );
    }

    #[test]
    fn a_reading_has_the_time_it_states() {
        let now = DateTime::from_timestamp_nanos(1_800_000_000_000_000_000);
        let time_of = |timestamp: Value| {
            let payload = json!({ "temp": 21.5, "timestamp": timestamp }).to_string();
            let topic = "oneuptime/plant/pump-1/telemetry";
            read_publish(topic, payload.as_bytes(), now).map(|published| published.time_unix_nano)
        };
        for timestamp in [
            json!("2025-06-15T15:06:40Z"),
            json!("2025-06-15T15:06:40"),
            json!("2025-06-15T15:06:40.000"),
            json!("2025-06-15 15:06:40"),
            json!("2025-06-15T17:06:40+0200"),
            json!("2025-06-15T15:06:40+0000"),
            json!("2025-06-15T17:06:40+02:00"),
            json!(1_750_000_000),
            json!(1_750_000_000_000_i64),
            json!(1_750_000_000_000_000_i64),
            json!("1750000000"),
        ] {
            let read = time_of(timestamp.clone());
            assert_eq!(read, Ok(1_750_000_000_000_000_000), "{timestamp}");
        }
        for timestamp in [json!("yesterday"), json!(""), json!(0), json!(null)] {
            let read = time_of(timestamp.clone());
            assert_eq!(read, Ok(1_800_000_000_000_000_000), "{timestamp}");
        }
    }

    #[test]
    fn a_device_s_credential_is_held_to_its_fleet_and_its_device() -> Result<(), String> {
        let read = |topic| read_publish(topic, b"1", Utc::now());
        let device = read("oneuptime/ÖSTLICHE werke/pump-1/status")?.device;
        assert!(device.is("Östliche Werke", "pump-1"));
        assert!(!device.is("Östliche Werke", "Pump-1"));
        assert!(!device.is("Werke", "pump-1"));

        let resource_of = |request: OtlpMetricsRequest| {
            let resource = request.resource_metrics.into_iter().next();
            resource
                .and_then(|metrics| metrics.resource)
                .map(|resource| resource.attributes)
        };
        for (stored, fleet) in [
            (Some("Östliche Werke"), "Östliche Werke"),
            (None, "ÖSTLICHE werke"),
        ] {
            let request = read("oneuptime/ÖSTLICHE werke/pump-1/status")?.into_metrics(stored);
            let expected = vec![
                kv_str("iot.fleet.name", fleet),
                kv_str("service.name", format!("iot/{fleet}")),
            ];
            assert_eq!(resource_of(request), Some(expected));
        }
        Ok(())
    }
}
