//! Where a monitor checks, as its owner notifications name it (Node's
//! `MonitorService.getMonitorDestinationInfo` and `HostAddressUtil.formatHostAndPort`): the
//! first step's destination - with its port for a port check, an NTP check off port 123 and a
//! network device - the name a DNS check asks for and the server it asks, the page an external
//! status page check reads, the server and database of a SQL query or database check - and an
//! API check's request type.

use std::net::Ipv6Addr;

use serde_json::Value;

/// `DEFAULT_NTP_PORT`: the port an NTP check names no port for.
const DEFAULT_NTP_PORT: &str = "123";

/// The SNMP port a network device check uses when it names none.
const DEFAULT_SNMP_PORT: i64 = 161;

/// `MonitorDestinationInfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MonitorDestinationInfo {
    /// `monitorDestination`: where the monitor checks; empty when it says nowhere.
    pub monitor_destination: String,
    /// `requestType`: an API check's HTTP method; empty for every other check.
    pub request_type: String,
    /// `monitorType`: the monitor's type; empty when it has none.
    pub monitor_type: String,
}

/// `getMonitorDestinationInfo(monitor)`, of the monitor's `monitorType` and `monitorSteps` as
/// stored (`{"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": [...]}}`).
pub fn monitor_destination_info(
    monitor_type: Option<&str>,
    monitor_steps: Option<&Value>,
) -> MonitorDestinationInfo {
    let monitor_type = monitor_type.unwrap_or_default();
    let mut info = MonitorDestinationInfo {
        monitor_type: monitor_type.to_string(),
        ..MonitorDestinationInfo::default()
    };
    let Some(step) = monitor_steps.and_then(first_step) else {
        return info;
    };
    if let Some(destination) = step.get("monitorDestination").and_then(wrapped_text) {
        info.monitor_destination = destination;
    }
    if monitor_type == "API" {
        if let Some(request_type) = step.get("requestType").and_then(wrapped_text) {
            info.request_type = request_type;
        }
    }
    let port = step.get("monitorDestinationPort").and_then(wrapped_text);
    match monitor_type {
        "Port" => {
            if let Some(port) = port.filter(|_| !info.monitor_destination.is_empty()) {
                info.monitor_destination =
                    format_host_and_port(&info.monitor_destination, Some(&port));
            }
        }
        "NTP" => {
            if let Some(port) =
                port.filter(|port| port != DEFAULT_NTP_PORT && !info.monitor_destination.is_empty())
            {
                info.monitor_destination =
                    format_host_and_port(&info.monitor_destination, Some(&port));
            }
        }
        "Network Device" => {
            if let Some(snmp) = step.get("snmpMonitor").filter(|snmp| is_truthy(snmp)) {
                let host = text_of(snmp.get("hostname"));
                let port = snmp
                    .get("port")
                    .and_then(Value::as_i64)
                    .filter(|port| *port != 0)
                    .unwrap_or(DEFAULT_SNMP_PORT);
                info.monitor_destination = if host.is_empty() {
                    host
                } else {
                    format_host_and_port(&host, Some(&port.to_string()))
                };
            }
        }
        "DNS" => {
            if let Some(dns) = step.get("dnsMonitor").filter(|dns| is_truthy(dns)) {
                let query_name = text_of(dns.get("queryName"));
                let hostname = text_of(dns.get("hostname"));
                info.monitor_destination = if hostname.is_empty() {
                    query_name
                } else {
                    format!("{query_name} @{hostname}")
                };
            }
        }
        "External Status Page" => {
            if let Some(page) = step
                .get("externalStatusPageMonitor")
                .filter(|page| is_truthy(page))
            {
                info.monitor_destination = text_of(page.get("statusPageUrl"));
            }
        }
        "SQL Query" | "Database" => {
            let key = if monitor_type == "Database" {
                "databaseMonitor"
            } else {
                "sqlMonitor"
            };
            if let Some(database) = step.get(key).filter(|database| is_truthy(database)) {
                let host = text_of(database.get("host"));
                if !host.is_empty() {
                    let port = database.get("port").and_then(wrapped_text);
                    info.monitor_destination = format!(
                        "{}/{}",
                        format_host_and_port(&host, port.as_deref()),
                        text_of(database.get("databaseName"))
                    );
                }
            }
        }
        _ => {}
    }
    info
}

/// `HostAddressUtil.formatHostAndPort`: `host:port`, an IPv6 address in brackets
/// (`[2001:db8::1]:443`); the host alone when there is no port.
pub fn format_host_and_port(host: &str, port: Option<&str>) -> String {
    let bare = strip_brackets(host);
    match port.filter(|port| !port.is_empty()) {
        None => bare,
        Some(port) if bare.parse::<Ipv6Addr>().is_ok() => format!("[{bare}]:{port}"),
        Some(port) => format!("{bare}:{port}"),
    }
}

/// `HostAddressUtil.stripBrackets`: an IPv6 address written in brackets, without them; any
/// other host trimmed.
fn strip_brackets(host: &str) -> String {
    let trimmed = host.trim();
    match trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        Some(inner) if inner.parse::<Ipv6Addr>().is_ok() => inner.to_string(),
        _ => trimmed.to_string(),
    }
}

/// The first step of the monitor's steps, unwrapped.
fn first_step(monitor_steps: &Value) -> Option<&Value> {
    let steps = unwrap_value(monitor_steps);
    let first = steps
        .get("monitorStepsInstanceArray")?
        .as_array()?
        .first()?;
    Some(unwrap_value(first))
}

/// A stored object's `value`, when it is written as `{"_type": ..., "value": ...}`.
fn unwrap_value(value: &Value) -> &Value {
    match value.get("_type") {
        Some(_) => value.get("value").unwrap_or(value),
        None => value,
    }
}

/// What a stored URL, hostname, IP or port says (`.toString()`), or a plain string or number;
/// none when it is empty.
fn wrapped_text(value: &Value) -> Option<String> {
    let text = match unwrap_value(value) {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    Some(text).filter(|text| !text.is_empty())
}

/// A string field's text; empty when it is none.
fn text_of(value: Option<&Value>) -> String {
    value.and_then(wrapped_text).unwrap_or_default()
}

/// JavaScript's truthiness of an object field: present and not null.
fn is_truthy(value: &Value) -> bool {
    !value.is_null()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn steps(step: Value) -> Value {
        json!({"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": [
            {"_type": "MonitorStep", "value": step}
        ]}})
    }

    #[test]
    fn an_api_check_names_its_url_and_method() {
        let info = monitor_destination_info(
            Some("API"),
            Some(&steps(json!({
                "monitorDestination": {"_type": "URL", "value": "https://api.acme.com/health"},
                "requestType": "POST"
            }))),
        );
        assert_eq!(info.monitor_destination, "https://api.acme.com/health");
        assert_eq!(info.request_type, "POST");
        assert_eq!(info.monitor_type, "API");
        let website = monitor_destination_info(
            Some("Website"),
            Some(&steps(json!({
                "monitorDestination": {"_type": "URL", "value": "https://acme.com"},
                "requestType": "GET"
            }))),
        );
        assert_eq!(
            website.request_type, "",
            "only an API check says its method"
        );
    }

    #[test]
    fn ports_are_named_as_node_named_them() {
        let port = monitor_destination_info(
            Some("Port"),
            Some(&steps(json!({
                "monitorDestination": {"_type": "IP", "value": "2001:db8::1"},
                "monitorDestinationPort": {"_type": "Port", "value": 5432}
            }))),
        );
        assert_eq!(port.monitor_destination, "[2001:db8::1]:5432");
        let ntp = monitor_destination_info(
            Some("NTP"),
            Some(&steps(json!({
                "monitorDestination": {"_type": "Hostname", "value": "time.acme.com"},
                "monitorDestinationPort": {"_type": "Port", "value": 123}
            }))),
        );
        assert_eq!(ntp.monitor_destination, "time.acme.com");
        let snmp = monitor_destination_info(
            Some("Network Device"),
            Some(&steps(json!({"snmpMonitor": {"hostname": "10.0.0.1"}}))),
        );
        assert_eq!(snmp.monitor_destination, "10.0.0.1:161");
        assert_eq!(format_host_and_port("[::1]", None), "::1");
    }

    #[test]
    fn dns_status_page_and_database_checks_name_what_they_ask() {
        let dns = monitor_destination_info(
            Some("DNS"),
            Some(&steps(
                json!({"dnsMonitor": {"queryName": "acme.com", "hostname": "8.8.8.8"}}),
            )),
        );
        assert_eq!(dns.monitor_destination, "acme.com @8.8.8.8");
        let page = monitor_destination_info(
            Some("External Status Page"),
            Some(&steps(
                json!({"externalStatusPageMonitor": {"statusPageUrl": "https://status.x.com"}}),
            )),
        );
        assert_eq!(page.monitor_destination, "https://status.x.com");
        let sql = monitor_destination_info(
            Some("SQL Query"),
            Some(&steps(
                json!({"sqlMonitor": {"host": "db.acme.com", "port": 5432, "databaseName": "app"}}),
            )),
        );
        assert_eq!(sql.monitor_destination, "db.acme.com:5432/app");
        let none = monitor_destination_info(None, None);
        assert_eq!(none, MonitorDestinationInfo::default());

        // Non-default NTP port, empty SNMP host, DNS without hostname, Database type, raw/non-wrapped values
        let ntp_alt = monitor_destination_info(
            Some("NTP"),
            Some(&steps(json!({
                "monitorDestination": "ntp.internal",
                "monitorDestinationPort": 1123
            }))),
        );
        assert_eq!(ntp_alt.monitor_destination, "ntp.internal:1123");

        let snmp_empty = monitor_destination_info(
            Some("Network Device"),
            Some(&steps(
                json!({"snmpMonitor": {"hostname": "", "port": 1161}}),
            )),
        );
        assert_eq!(snmp_empty.monitor_destination, "");

        let dns_no_host = monitor_destination_info(
            Some("DNS"),
            Some(&steps(json!({"dnsMonitor": {"queryName": "acme.com"}}))),
        );
        assert_eq!(dns_no_host.monitor_destination, "acme.com");

        let db = monitor_destination_info(
            Some("Database"),
            Some(&steps(json!({
                "databaseMonitor": {"host": "pg.internal", "databaseName": "main"}
            }))),
        );
        assert_eq!(db.monitor_destination, "pg.internal/main");

        let non_scalar = monitor_destination_info(
            Some("API"),
            Some(&json!({"monitorStepsInstanceArray": [{"monitorDestination": true}]})),
        );
        assert_eq!(non_scalar.monitor_destination, "");
    }
}
