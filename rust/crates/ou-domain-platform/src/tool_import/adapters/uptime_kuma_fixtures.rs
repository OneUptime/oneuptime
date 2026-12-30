//! Uptime Kuma's two files, as Uptime Kuma writes them (Node's
//! `UptimeKumaFixtures.ts`): the JSON backup of 1.x (Settings > Backup >
//! Export: `version`, `notificationList`, `proxyList` and `monitorList`, each
//! monitor with every setting) and the Prometheus metrics page (/metrics).
//! Every monitor type the import knows, the ones it does not, a group, an
//! upside down monitor, a paused one, and the secrets a backup holds - which
//! must never come out the other side.

use serde_json::{json, Value};

/// The secrets the backup holds (`KUMA_SECRETS`).
pub const KUMA_SECRETS: [&str; 5] = [
    "kuma-basic-password",
    "orders-secret-token",
    "push-token-0123456789",
    "smtp-password-in-notification",
    "proxy-password",
];

/// Each monitor's id in the backup, by what it is (`KUMA_IDS`).
const KUMA_IDS: [(&str, u64); 15] = [
    ("home", 1),
    ("orders", 2),
    ("checkout", 3),
    ("errorFree", 4),
    ("health", 5),
    ("database", 6),
    ("gateway", 7),
    ("mail", 8),
    ("backup", 9),
    ("support", 10),
    ("container", 11),
    ("group", 12),
    ("inverted", 13),
    ("paused", 14),
    ("admin", 15),
];

fn id_number(name: &str) -> u64 {
    KUMA_IDS
        .iter()
        .find(|(key, _)| *key == name)
        .map_or(0, |(_, id)| *id)
}

/// The id of the monitor `name` stands for, as the snapshot writes it.
pub fn kuma_id(name: &str) -> String {
    id_number(name).to_string()
}

/// `fields` laid over `base`: each of its fields replaces the base's.
pub fn with_fields(mut base: Value, fields: Value) -> Value {
    if let (Some(record), Value::Object(fields)) = (base.as_object_mut(), fields) {
        record.extend(fields);
    }
    base
}

/// One monitor as the backup writes it: every setting, `fields` laid over
/// Uptime Kuma's defaults.
fn monitor(id: u64, fields: Value) -> Value {
    with_fields(
        json!({
            "id": id,
            "name": format!("Monitor {id}"),
            "description": null,
            "active": true,
            "interval": 60,
            "retryInterval": 60,
            "maxretries": 0,
            "timeout": 48,
            "upsideDown": false,
            "expiryNotification": false,
            "maxredirects": 10,
            "accepted_statuscodes": ["200-299"],
            "method": "GET",
            "headers": null,
            "body": null,
            "keyword": null,
            "invertKeyword": false,
            "basic_auth_user": null,
            "basic_auth_pass": null,
            "authMethod": null,
            "parent": null,
            "tags": [],
            "notificationIDList": {}
        }),
        fields,
    )
}

/// The backup's monitors (`KUMA_MONITORS`): every type, a group, the same id
/// twice, records with no id or no type, and things that are not monitors.
pub fn kuma_monitors() -> Vec<Value> {
    vec![
        monitor(
            id_number("home"),
            json!({
                "name": "Home page",
                "description": "The front page",
                "type": "http",
                "url": "https://example.com",
                "interval": 30,
                "accepted_statuscodes": ["200-299", "301"],
                "maxredirects": 0,
                "expiryNotification": true
            }),
        ),
        monitor(
            id_number("orders"),
            json!({
                "name": "Orders API",
                "type": "http",
                "url": "https://api.example.com/orders",
                "method": "POST",
                "body": "{\"ping\": true}",
                "headers": "{\"X-Team\":\"shop\",\"Authorization\":\"Bearer orders-secret-token\"}",
                "timeout": 90,
                "interval": 120
            }),
        ),
        monitor(
            id_number("checkout"),
            json!({
                "name": "Checkout",
                "type": "keyword",
                "url": "https://shop.example.com",
                "keyword": "Pay now",
                "interval": 300
            }),
        ),
        monitor(
            id_number("errorFree"),
            json!({
                "name": "Error free",
                "type": "keyword",
                "url": "https://example.com/health",
                "keyword": "Exception",
                "invertKeyword": true,
                "interval": 300
            }),
        ),
        monitor(
            id_number("health"),
            json!({
                "name": "Health JSON",
                "type": "json-query",
                "url": "https://api.example.com/health",
                "jsonPath": "$.status",
                "expectedValue": "ok",
                "interval": 300
            }),
        ),
        monitor(
            id_number("database"),
            json!({
                "name": "Database",
                "type": "port",
                "hostname": "db.example.com",
                "port": 5432,
                "timeout": 10,
                "interval": 300
            }),
        ),
        monitor(
            id_number("gateway"),
            json!({ "name": "Gateway", "type": "ping", "hostname": "10.0.0.1", "interval": 60 }),
        ),
        monitor(
            id_number("mail"),
            json!({
                "name": "Mail records",
                "type": "dns",
                "hostname": "example.com",
                "dns_resolve_type": "MX",
                "dns_resolve_server": "1.1.1.1",
                "interval": 3600
            }),
        ),
        monitor(
            id_number("backup"),
            json!({
                "name": "Nightly backup",
                "type": "push",
                "pushToken": "push-token-0123456789",
                "interval": 86400,
                "maxretries": 2,
                "retryInterval": 600
            }),
        ),
        monitor(
            id_number("support"),
            json!({ "name": "Support desk", "type": "manual", "interval": 60 }),
        ),
        monitor(
            id_number("container"),
            json!({
                "name": "Worker container",
                "type": "docker",
                "docker_container": "worker",
                "docker_host": 1
            }),
        ),
        monitor(
            id_number("group"),
            json!({ "name": "Production", "type": "group" }),
        ),
        monitor(
            id_number("inverted"),
            json!({
                "name": "Old site must be down",
                "type": "http",
                "url": "https://old.example.com",
                "upsideDown": true
            }),
        ),
        monitor(
            id_number("paused"),
            json!({
                "name": "Staging",
                "type": "ping",
                "hostname": "staging.example.com",
                "active": false,
                "interval": 300
            }),
        ),
        monitor(
            id_number("admin"),
            json!({
                "name": "Admin panel",
                "type": "http",
                "url": "https://admin.example.com",
                "authMethod": "basic",
                "basic_auth_user": "admin",
                "basic_auth_pass": "kuma-basic-password",
                "interval": 300
            }),
        ),
        // The same id again: read once.
        monitor(
            id_number("home"),
            json!({ "name": "Home page again", "type": "http", "url": "https://example.com" }),
        ),
        // No id, no type, and things that are not monitors at all.
        monitor(0, json!({ "id": null, "name": "No id", "type": "http" })),
        monitor(99, json!({ "name": "No type", "type": "" })),
        Value::Null,
        json!(5),
        json!("monitor"),
        json!([]),
    ]
}

/// A backup of `monitors` (`kumaBackup`), with the notifications and the
/// proxies every backup holds, and their secrets.
pub fn kuma_backup(monitors: Vec<Value>) -> Value {
    json!({
        "version": "1.23.16",
        "notificationList": [{
            "id": 1,
            "name": "Email",
            "config": "{\"type\":\"smtp\",\"smtpPassword\":\"smtp-password-in-notification\"}"
        }],
        "proxyList": [{
            "id": 1,
            "protocol": "http",
            "host": "proxy.example.com",
            "auth": true,
            "username": "proxy",
            "password": "proxy-password"
        }],
        "monitorList": monitors
    })
}

/// The backup's text, as Uptime Kuma writes it (`kumaBackupText`).
pub fn kuma_backup_text(monitors: Vec<Value>) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(&kuma_backup(monitors))
}

/// A metrics page as Uptime Kuma 1.x writes it: labels without an id.
pub const KUMA_METRICS_1: &str = concat!(
    "# HELP monitor_cert_days_remaining The number of days remaining until the certificate expires\n",
    "# TYPE monitor_cert_days_remaining gauge\n",
    r#"monitor_cert_days_remaining{monitor_name="Home page",monitor_type="http",monitor_url="https://example.com",monitor_hostname="null",monitor_port="null"} 54"#,
    "\n",
    "# HELP monitor_status Monitor Status (1 = UP, 0= DOWN, 2= PENDING, 3= MAINTENANCE)\n",
    "# TYPE monitor_status gauge\n",
    r#"monitor_status{monitor_name="Home page",monitor_type="http",monitor_url="https://example.com",monitor_hostname="null",monitor_port="null"} 1"#,
    "\n",
    r#"monitor_status{monitor_name="Database",monitor_type="port",monitor_url="https://",monitor_hostname="db.example.com",monitor_port="5432"} 1"#,
    "\n",
    r#"monitor_status{monitor_name="Gateway",monitor_type="ping",monitor_url="https://",monitor_hostname="10.0.0.1",monitor_port="null"} 1"#,
    "\n",
    r#"monitor_status{monitor_name="Nightly backup",monitor_type="push",monitor_url="https://",monitor_hostname="null",monitor_port="null"} 0"#,
    "\n",
    r#"monitor_status{monitor_name="Production",monitor_type="group",monitor_url="https://",monitor_hostname="null",monitor_port="null"} 1"#,
    "\n",
    // A name with an escaped quote, a comma and a brace in it.
    r#"monitor_status{monitor_name="Shop \"EU\", {main}",monitor_type="keyword",monitor_url="https://shop.example.com",monitor_hostname="null",monitor_port="null"} 1"#,
    "\n",
    r#"monitor_status{monitor_name="Worker container",monitor_type="docker",monitor_url="https://",monitor_hostname="null",monitor_port="null"} 1"#,
    "\n",
    // The same monitor twice: read once.
    r#"monitor_status{monitor_name="Home page",monitor_type="http",monitor_url="https://example.com",monitor_hostname="null",monitor_port="null"} 1"#,
    "\n",
    "# HELP monitor_response_time Monitor Response Time (ms)\n",
    "# TYPE monitor_response_time gauge\n",
    r#"monitor_response_time{monitor_name="Home page",monitor_type="http",monitor_url="https://example.com",monitor_hostname="null",monitor_port="null"} 120"#,
    "\n",
);

/// Uptime Kuma 2.x adds each monitor's id.
pub const KUMA_METRICS_2: &str = concat!(
    "# TYPE monitor_status gauge\n",
    r#"monitor_status{monitor_id="1",monitor_name="Home page",monitor_type="http",monitor_url="https://example.com",monitor_hostname="null",monitor_port="null"} 1"#,
    "\n",
    r#"monitor_status{monitor_id="2",monitor_name="Home page",monitor_type="http",monitor_url="https://example.com/copy",monitor_hostname="null",monitor_port="null"} 1"#,
);
