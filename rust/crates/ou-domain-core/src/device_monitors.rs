//! The monitors made for network devices from a monitor template
//! (`DeviceMonitorTemplateUtil`), by an import, an auto import rule or an alert policy: what
//! one is made with, and the monitors a device has already, so none is made twice
//! (`DeviceMonitorDuplicates`, `DeviceMonitorDuplicateCheck`).

use crate::monitor_lifecycle::{
    is_device_target_monitor_type, is_device_url_monitor_type, read_device_url_parts,
    read_step_port, read_step_url_text, rebind_network_device_monitor_steps,
    retarget_device_monitor_steps, steps_of,
};
use crate::network_rules::DEVICE_MONITOR_TEMPLATE_TYPE_REFUSAL;
use ou_db_pg::PgRow;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The monitor type that reads a device's polls.
pub const NETWORK_DEVICE_MONITOR_TYPE: &str = "Network Device";

/// The longest name a monitor made for a device takes
/// (`MAX_PROVISIONED_MONITOR_NAME_LENGTH`).
pub const MAX_PROVISIONED_MONITOR_NAME_LENGTH: usize = 88;

/// `NTP_DEFAULT_PORT`.
const NTP_DEFAULT_PORT: i64 = 123;

/// Whether a template of this kind can check a device (`isDeviceMonitorTemplateType`).
pub fn is_device_template_type(monitor_type: &str) -> bool {
    monitor_type == NETWORK_DEVICE_MONITOR_TYPE || is_device_target_monitor_type(monitor_type)
}

/// The name of a device's monitor from a template (`buildDeviceIdentifiableName`): the device,
/// then the template's monitor name, cut at [`MAX_PROVISIONED_MONITOR_NAME_LENGTH`] UTF-16 units
/// without splitting a pair.
pub fn device_monitor_name(
    device_id: Uuid,
    device_name: Option<&str>,
    hostname: Option<&str>,
    template_monitor_name: Option<&str>,
) -> String {
    let identity = device_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .or_else(|| hostname.map(str::trim).filter(|host| !host.is_empty()))
        .map(str::to_string)
        .unwrap_or_else(|| format!("Network Device {device_id}"));
    let template_name = template_monitor_name.map(str::trim).unwrap_or("");
    let composed = if template_name.is_empty() {
        identity.clone()
    } else {
        format!("{identity} - {template_name}")
    };
    let units: Vec<u16> = composed.encode_utf16().collect();
    let truncated = if units.len() <= MAX_PROVISIONED_MONITOR_NAME_LENGTH {
        composed
    } else {
        let mut cut = &units[..MAX_PROVISIONED_MONITOR_NAME_LENGTH];
        if cut
            .last()
            .is_some_and(|unit| (0xd800..=0xdbff).contains(unit))
        {
            cut = &cut[..cut.len() - 1];
        }
        String::from_utf16_lossy(cut)
    };
    let identity_len = identity.encode_utf16().count();
    let truncated_len = truncated.encode_utf16().count();
    if truncated_len > identity_len && truncated_len <= identity_len + 3 {
        return identity;
    }
    truncated
}

/// A monitor template devices get monitors from, with the labels of its project it carries.
#[derive(Debug, Clone, Default)]
pub struct DeviceTemplate {
    /// The template.
    pub id: Uuid,
    /// What it is called.
    pub template_name: Option<String>,
    /// What its monitors are called, after their device.
    pub monitor_name: Option<String>,
    /// How they are described.
    pub monitor_description: Option<String>,
    /// What kind they are.
    pub monitor_type: String,
    /// What they check.
    pub monitor_steps: Option<Value>,
    /// How often.
    pub monitoring_interval: Option<String>,
    /// How many probes must agree.
    pub minimum_probe_agreement: Option<i32>,
    /// Their custom fields.
    pub custom_fields: Option<Value>,
    /// Their labels.
    pub label_ids: Vec<Uuid>,
}

/// The project's templates among `template_ids` that can check a device.
pub async fn load_device_templates(
    pool: &PgPool,
    project_id: Uuid,
    template_ids: &[Uuid],
) -> Result<Vec<DeviceTemplate>, sqlx::Error> {
    if template_ids.is_empty() {
        return Ok(Vec::new());
    }
    // Only the labels of the project: a label of another one is no label of these monitors.
    let rows = sqlx::query(
        r#"SELECT t."_id", t."templateName", t."monitorName", t."monitorDescription",
                  t."monitorType", t."monitorSteps", t."monitoringInterval",
                  t."minimumProbeAgreement", t."customFields",
                  ARRAY(SELECT l."_id" FROM "MonitorTemplateLabel" tl
                        JOIN "Label" l ON l."_id" = tl."labelId"
                        WHERE tl."monitorTemplateId" = t."_id" AND l."projectId" = $1
                          AND l."deletedAt" IS NULL
                        ORDER BY l."_id") AS "labelIds"
           FROM "MonitorTemplate" t
           WHERE t."projectId" = $1 AND t."_id" = ANY($2) AND t."deletedAt" IS NULL
           ORDER BY t."createdAt" ASC, t."_id" ASC"#,
    )
    .bind(project_id)
    .bind(template_ids)
    .fetch_all(pool)
    .await?;
    let mut templates = Vec::with_capacity(rows.len());
    for row in rows {
        let monitor_type: Option<String> = row.try_get("monitorType")?;
        let Some(monitor_type) = monitor_type.filter(|kind| is_device_template_type(kind)) else {
            continue;
        };
        templates.push(DeviceTemplate {
            id: row.try_get("_id")?,
            template_name: row.try_get("templateName")?,
            monitor_name: row.try_get("monitorName")?,
            monitor_description: row.try_get("monitorDescription")?,
            monitor_type,
            monitor_steps: row.try_get("monitorSteps")?,
            monitoring_interval: row.try_get("monitoringInterval")?,
            minimum_probe_agreement: row.try_get("minimumProbeAgreement")?,
            custom_fields: row.try_get("customFields")?,
            label_ids: row.try_get("labelIds")?,
        });
    }
    Ok(templates)
}

impl DeviceTemplate {
    /// Whether its monitors check the device's address themselves, so a device may have one
    /// that checks the same from elsewhere (`isDeviceTargetMonitorType`).
    pub fn checks_the_address(&self) -> bool {
        is_device_target_monitor_type(&self.monitor_type)
    }

    /// The monitor it makes for a device (`DeviceMonitorTemplateUtil.buildMonitor`), or why it
    /// makes none.
    pub fn monitor_for(
        &self,
        project_id: Uuid,
        device_id: Uuid,
        device_name: Option<&str>,
        hostname: Option<&str>,
    ) -> Result<PgRow, String> {
        let steps = if self.monitor_type == NETWORK_DEVICE_MONITOR_TYPE {
            rebind_network_device_monitor_steps(self.monitor_steps.as_ref(), &device_id.to_string())
        } else if self.checks_the_address() {
            retarget_device_monitor_steps(
                self.monitor_steps.as_ref(),
                &self.monitor_type,
                hostname.unwrap_or_default(),
            )
        } else {
            return Err(DEVICE_MONITOR_TEMPLATE_TYPE_REFUSAL.to_string());
        }
        .map_err(|err| err.to_string())?;
        let mut monitor = PgRow::new();
        let mut put = |column: &str, value: Value| {
            monitor.insert(column.to_string(), value);
        };
        put("projectId", json!(project_id.to_string()));
        put(
            "name",
            json!(device_monitor_name(
                device_id,
                device_name,
                hostname,
                self.monitor_name.as_deref(),
            )),
        );
        put("monitorType", json!(self.monitor_type));
        put("monitorSteps", steps);
        if let Some(description) = &self.monitor_description {
            put("description", json!(description));
        }
        if let Some(interval) = &self.monitoring_interval {
            put("monitoringInterval", json!(interval));
        }
        if let Some(agreement) = self.minimum_probe_agreement {
            put("minimumProbeAgreement", json!(agreement));
        }
        if let Some(fields) = &self.custom_fields {
            put("customFields", fields.clone());
        }
        if !self.label_ids.is_empty() {
            let labels = self
                .label_ids
                .iter()
                .map(|id| json!({ "_id": id.to_string() }))
                .collect();
            put("labels", Value::Array(labels));
        }
        put("monitorTemplateId", json!(self.id.to_string()));
        put(
            "autoProvisionedNetworkDeviceId",
            json!(device_id.to_string()),
        );
        Ok(monitor)
    }

    /// What its monitor of a device would be, as [`find_duplicate`] compares it.
    pub fn as_monitor(&self) -> DeviceMonitor {
        DeviceMonitor {
            id: None,
            monitor_type: self.monitor_type.clone(),
            template_ids: vec![self.id],
            check_keys: check_keys(&self.monitor_type, self.monitor_steps.as_ref()),
        }
    }
}

/// A monitor of a device, as far as it tells whether another would check the same
/// (`DeviceMonitorFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceMonitor {
    /// The monitor; `None` for one not made yet.
    pub id: Option<Uuid>,
    /// Its kind.
    pub monitor_type: String,
    /// The template it follows, and the one it was made from.
    pub template_ids: Vec<Uuid>,
    /// What it checks at the device's address.
    pub check_keys: Vec<String>,
}

/// What a URL's check is told from another's by (`DeviceUrlTarget.getCheckKey`): a certificate
/// by its port, a page by its scheme, port and path.
fn url_check_key(monitor_type: &str, url: &str) -> Option<String> {
    let parts = read_device_url_parts(url)?;
    let port: u32 = match parts.port.strip_prefix(':') {
        Some(digits)
            if (1..=5).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) =>
        {
            digits.parse().ok().filter(|port| *port > 0)?
        }
        Some(_) => return None,
        None => match parts.scheme.as_str() {
            "http" => 80,
            "https" => 443,
            _ => return None,
        },
    };
    if monitor_type == "SSL Certificate" {
        return Some(format!("tls:{port}"));
    }
    let target = parts.rest.split('#').next().unwrap_or_default();
    let slash = if target.starts_with('/') { "" } else { "/" };
    Some(format!("{}:{port}{slash}{target}", parts.scheme))
}

/// `getDeviceMonitorCheckKeys`.
fn check_keys(monitor_type: &str, monitor_steps: Option<&Value>) -> Vec<String> {
    if matches!(monitor_type, "Ping" | "IP") {
        return vec!["address".to_string()];
    }
    let mut keys: Vec<String> = Vec::new();
    for step in steps_of(monitor_steps) {
        let key = if is_device_url_monitor_type(monitor_type) {
            read_step_url_text(step).and_then(|url| url_check_key(monitor_type, &url))
        } else {
            match monitor_type {
                "Port" => read_step_port(step),
                "NTP" => read_step_port(step).or(Some(NTP_DEFAULT_PORT)),
                _ => None,
            }
            .map(|port| port.to_string())
        };
        if let Some(key) = key.filter(|key| !keys.contains(key)) {
            keys.push(key);
        }
    }
    keys
}

/// The monitors a device has (`readDeviceMonitors`): those made for it, tied to it or watching
/// it, and the one it takes its status from.
pub async fn monitors_of_device(
    pool: &PgPool,
    project_id: Uuid,
    device_id: Uuid,
    bound_monitor_id: Option<Uuid>,
) -> Result<Vec<DeviceMonitor>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT m."_id", m."monitorType", m."monitorTemplateId",
                  m."createdFromMonitorTemplateId", m."monitorSteps"
           FROM "Monitor" m
           WHERE m."projectId" = $1 AND m."deletedAt" IS NULL
             AND (m."autoProvisionedNetworkDeviceId" = $2 OR m."networkDeviceId" = $2
                  OR m."_id" = $3
                  OR m."_id" IN (SELECT w."monitorId" FROM "MonitorNetworkDevice" w
                                 WHERE w."projectId" = $1 AND w."networkDeviceId" = $2
                                   AND w."deletedAt" IS NULL))
           ORDER BY (m."autoProvisionedNetworkDeviceId" IS NOT DISTINCT FROM $2) DESC,
                    (m."networkDeviceId" IS NOT DISTINCT FROM $2) DESC,
                    m."createdAt" ASC, m."_id" ASC"#,
    )
    .bind(project_id)
    .bind(device_id)
    .bind(bound_monitor_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let monitor_type: Option<String> = row.try_get("monitorType")?;
            let monitor_type = monitor_type.unwrap_or_default();
            let steps: Option<Value> = row.try_get("monitorSteps")?;
            let templates: [Option<Uuid>; 2] = [
                row.try_get("monitorTemplateId")?,
                row.try_get("createdFromMonitorTemplateId")?,
            ];
            Ok(DeviceMonitor {
                id: row.try_get("_id")?,
                check_keys: check_keys(&monitor_type, steps.as_ref()),
                monitor_type,
                template_ids: templates.into_iter().flatten().collect(),
            })
        })
        .collect()
}

/// The monitor among `monitors` that makes `wanted` one too many
/// (`findDuplicateDeviceMonitor`): one of its template, else one that checks the same thing at
/// the device's address.
pub fn find_duplicate<'a>(
    wanted: &DeviceMonitor,
    monitors: &'a [DeviceMonitor],
) -> Option<&'a DeviceMonitor> {
    let is_of_template = |monitor: &&DeviceMonitor| {
        monitor
            .template_ids
            .iter()
            .any(|id| wanted.template_ids.contains(id))
    };
    let checks_the_same = |monitor: &&DeviceMonitor| {
        is_device_target_monitor_type(&wanted.monitor_type)
            && monitor.monitor_type == wanted.monitor_type
            && wanted
                .check_keys
                .iter()
                .any(|key| monitor.check_keys.contains(key))
    };
    monitors
        .iter()
        .find(is_of_template)
        .or_else(|| monitors.iter().find(checks_the_same))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(step: Value) -> Option<Value> {
        Some(json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }] }
        }))
    }

    fn template(monitor_type: &str, step: Value) -> DeviceTemplate {
        DeviceTemplate {
            id: Uuid::from_u128(9),
            monitor_name: Some("Health".to_string()),
            monitor_type: monitor_type.to_string(),
            monitor_steps: steps(step),
            ..DeviceTemplate::default()
        }
    }

    fn destination(monitor: &PgRow) -> Value {
        monitor["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"]
            ["monitorDestination"]
            .clone()
    }

    #[test]
    fn a_templates_monitor_checks_the_devices_own_address() {
        let (project, device) = (Uuid::from_u128(2), Uuid::from_u128(1));
        let monitor_for = |template: &DeviceTemplate, address: &str| {
            template.monitor_for(project, device, Some("core-1"), Some(address))
        };
        let ping = template("Ping", json!({}));
        let monitor = monitor_for(&ping, "10.0.0.9").unwrap_or_default();
        assert_eq!(monitor["name"], json!("core-1 - Health"));
        assert_eq!(
            monitor["autoProvisionedNetworkDeviceId"],
            json!(device.to_string())
        );
        assert_eq!(
            destination(&monitor),
            json!({ "_type": "IP", "value": "10.0.0.9" })
        );
        let named = monitor_for(&ping, "core-1.example.com").unwrap_or_default();
        assert_eq!(
            destination(&named),
            json!({ "_type": "Hostname", "value": "core-1.example.com" })
        );
        let page = template(
            "Website",
            json!({ "monitorDestination": { "_type": "URL", "value": "https://device:8443/login?a=1" } }),
        );
        let monitor = monitor_for(&page, "10.0.0.9").unwrap_or_default();
        assert_eq!(
            destination(&monitor),
            json!({ "_type": "URL", "value": "https://10.0.0.9:8443/login?a=1" })
        );
        assert!(
            monitor_for(&template("IP", json!({})), "core-1.example.com")
                .is_err_and(|reason| reason.contains("checks an IP address"))
        );
        assert!(monitor_for(&ping, " ").is_err_and(|reason| reason.contains("no address")));
        assert!(monitor_for(&template("Server", json!({})), "10.0.0.9").is_err());
    }

    #[test]
    fn a_device_is_not_checked_twice_for_the_same() {
        let has = |monitor_type: &str, step: Value| DeviceMonitor {
            id: Some(Uuid::from_u128(70)),
            monitor_type: monitor_type.to_string(),
            template_ids: vec![],
            check_keys: check_keys(monitor_type, steps(step).as_ref()),
        };
        let port =
            |port: i64| json!({ "monitorDestinationPort": { "_type": "Port", "value": port } });
        let wants = |monitor_type: &str, step: Value| template(monitor_type, step).as_monitor();
        let monitors = [has("Port", port(22)), has("NTP", json!({}))];
        assert!(find_duplicate(&wants("Port", port(22)), &monitors).is_some());
        assert!(find_duplicate(&wants("Port", port(443)), &monitors).is_none());
        assert!(find_duplicate(&wants("NTP", port(123)), &monitors).is_some());
        // A Network Device monitor is only ever its template's.
        let device = [has("Network Device", json!({}))];
        assert!(find_duplicate(&wants("Network Device", json!({})), &device).is_none());
        let of_template = DeviceMonitor {
            template_ids: vec![Uuid::from_u128(9)],
            ..DeviceMonitor::default()
        };
        assert!(find_duplicate(&wants("Network Device", json!({})), &[of_template]).is_some());
        assert_eq!(
            url_check_key("Website", "https://host/login?x=1#top").as_deref(),
            Some("https:443/login?x=1")
        );
        assert_eq!(
            url_check_key("SSL Certificate", "https://host:8443/").as_deref(),
            Some("tls:8443")
        );
        assert_eq!(
            url_check_key("API", "http://host").as_deref(),
            Some("http:80/")
        );
    }

    #[test]
    fn a_device_monitor_is_named_by_its_device_then_its_template() {
        let id = Uuid::from_u128(7);
        assert_eq!(
            device_monitor_name(id, Some(" core-1 "), Some("10.0.0.1"), Some("Health")),
            "core-1 - Health"
        );
        assert_eq!(
            device_monitor_name(id, None, Some("10.0.0.1"), None),
            "10.0.0.1"
        );
        assert_eq!(
            device_monitor_name(id, None, None, Some(" ")),
            format!("Network Device {id}")
        );
        let long = "d".repeat(86);
        // Cut inside the separator: the device's name alone.
        assert_eq!(
            device_monitor_name(id, Some(&long), None, Some("Health")),
            long
        );
        let longer = "d".repeat(80);
        assert_eq!(
            device_monitor_name(id, Some(&longer), None, Some("Health checks")),
            format!("{longer} - Healt")
        );
    }
}
