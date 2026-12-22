//! Moving over from Uptime Kuma (#14473), which is read from a file: the
//! person uploads Uptime Kuma's JSON backup, and it is read at once into a
//! preview, with no key and no job, nothing of the file kept but what the
//! preview needs. The monitors they tick are made in a fresh database as the
//! project's owner: each kind the backup holds checked the way Uptime Kuma
//! checked it, a paused one paused, every checked one from the project's
//! probe, and what OneUptime has no monitor for skipped with why. An upload
//! for a tool that is none or is read with its key, of no file, of a file over
//! 10 MB or of one that is not Uptime Kuma's is refused in Node's words, and
//! no run is made of it.

use super::*;
use ou_db_pg::DbError;
use ou_domain_platform::tool_import::types::TOOL_IMPORT_MAX_UPLOAD_BYTES;

/// The secrets the backup holds, none of which may be kept.
const SECRETS: [&str; 5] = [
    "orders-secret-token",
    "kuma-basic-password",
    "push-token-0123456789",
    "smtp-password-in-notification",
    "proxy-password",
];

/// What the import makes: every monitor but the Docker container, the group
/// and the upside down one, and a certificate monitor for the home page.
const IMPORTED: [&str; 13] = [
    "Monitor:1",
    "Monitor:1:certificate",
    "Monitor:2",
    "Monitor:3",
    "Monitor:4",
    "Monitor:5",
    "Monitor:6",
    "Monitor:7",
    "Monitor:8",
    "Monitor:9",
    "Monitor:13",
    "Monitor:14",
    "Monitor:15",
];

/// Every setting of a monitor, as Uptime Kuma 1.23's export writes a new one.
const MONITOR_DEFAULTS: &str = r#"{
    "description": null, "pathName": "", "parent": null, "childrenIDs": [],
    "url": "https://", "method": "GET", "hostname": null, "port": null,
    "maxretries": 0, "weight": 2000, "active": true, "forceInactive": false,
    "type": "http", "timeout": 48, "interval": 60, "retryInterval": 60, "resendInterval": 0,
    "keyword": null, "invertKeyword": false, "expiryNotification": false, "ignoreTls": false,
    "upsideDown": false, "packetSize": 56, "maxredirects": 10, "accepted_statuscodes": ["200-299"],
    "dns_resolve_type": "A", "dns_resolve_server": "1.1.1.1", "dns_last_result": null,
    "docker_container": "", "docker_host": null, "proxyId": null,
    "notificationIDList": { "1": true }, "tags": [], "maintenance": false,
    "mqttTopic": "", "mqttSuccessMessage": "", "databaseQuery": null, "authMethod": null,
    "grpcUrl": null, "grpcProtobuf": null, "grpcMethod": null, "grpcServiceName": null,
    "grpcEnableTls": false, "radiusCalledStationId": null, "radiusCallingStationId": null,
    "game": null, "gamedigGivenPortOnly": true, "httpBodyEncoding": "json", "jsonPath": null,
    "expectedValue": null, "kafkaProducerTopic": null, "kafkaProducerBrokers": [],
    "kafkaProducerSsl": false, "kafkaProducerAllowAutoTopicCreation": false,
    "kafkaProducerMessage": null, "screenshot": null, "headers": null, "body": null,
    "grpcBody": null, "grpcMetadata": null, "basic_auth_user": null, "basic_auth_pass": null,
    "oauth_client_id": null, "oauth_client_secret": null, "oauth_token_url": null,
    "oauth_scopes": null, "oauth_auth_method": "client_secret_basic", "pushToken": null,
    "databaseConnectionString": null, "radiusUsername": null, "radiusPassword": null,
    "radiusSecret": null, "mqttUsername": "", "mqttPassword": "", "authWorkstation": null,
    "authDomain": null, "tlsCa": null, "tlsCert": null, "tlsKey": null,
    "kafkaProducerSaslOptions": { "mechanism": "None" }, "includeSensitiveData": true
}"#;

/// One monitor of the backup: `fields` over Uptime Kuma's defaults.
fn kuma_monitor(id: u64, name: &str, fields: Value) -> TestResult<Value> {
    let mut monitor: Value = serde_json::from_str(MONITOR_DEFAULTS)?;
    if let (Some(record), Value::Object(fields)) = (monitor.as_object_mut(), fields) {
        record.insert("id".to_string(), json!(id));
        record.insert("name".to_string(), json!(name));
        record.insert("pathName".to_string(), json!(name));
        record.extend(fields);
    }
    Ok(monitor)
}

/// A shop's Uptime Kuma 1.23 backup (Settings > Backup > Export): its home
/// page (warned before its certificate expires), an API it posts to with a
/// token, a form, a keyword check, a JSON query, its database's port, its
/// gateway's ping, a nightly job's push, a manual status, a Docker container,
/// a group, an upside down check, a paused ping, an admin panel behind a
/// password and its mail's DNS records - with its notifications and proxies.
fn kuma_backup() -> TestResult<Value> {
    let monitors = vec![
        kuma_monitor(
            1,
            "Home page",
            json!({
                "description": "The front page",
                "url": "https://example.com",
                "maxredirects": 0,
                "accepted_statuscodes": ["200-299", "301"],
                "expiryNotification": true
            }),
        )?,
        kuma_monitor(
            2,
            "Orders API",
            json!({
                "url": "https://api.example.com/orders",
                "method": "POST",
                "body": "{\"ping\": true}",
                "headers": "{\"X-Team\":\"shop\",\"Authorization\":\"Bearer orders-secret-token\"}",
                "timeout": 90,
                "interval": 120
            }),
        )?,
        kuma_monitor(
            3,
            "Sign-up form",
            json!({
                "url": "https://example.com/signup",
                "method": "POST",
                "body": "user=ops&remember=1",
                "httpBodyEncoding": "form",
                "interval": 300
            }),
        )?,
        kuma_monitor(
            4,
            "Checkout",
            json!({
                "type": "keyword",
                "url": "https://shop.example.com",
                "keyword": "Pay now",
                "interval": 300
            }),
        )?,
        kuma_monitor(
            5,
            "Health JSON",
            json!({
                "type": "json-query",
                "url": "https://api.example.com/health",
                "jsonPath": "$.status",
                "expectedValue": "ok",
                "interval": 300
            }),
        )?,
        kuma_monitor(
            6,
            "Database",
            json!({
                "type": "port",
                "hostname": "db.example.com",
                "port": 5432,
                "timeout": 10,
                "interval": 300
            }),
        )?,
        kuma_monitor(
            7,
            "Gateway",
            json!({ "type": "ping", "hostname": "10.0.0.1", "interval": 60 }),
        )?,
        kuma_monitor(
            8,
            "Nightly backup",
            json!({
                "type": "push",
                "pushToken": "push-token-0123456789",
                "interval": 86400,
                "maxretries": 2,
                "retryInterval": 600
            }),
        )?,
        kuma_monitor(9, "Support desk", json!({ "type": "manual" }))?,
        kuma_monitor(
            10,
            "Worker container",
            json!({ "type": "docker", "docker_container": "worker", "docker_host": 1 }),
        )?,
        kuma_monitor(11, "Production", json!({ "type": "group" }))?,
        kuma_monitor(
            12,
            "Old site must be down",
            json!({ "url": "https://old.example.com", "upsideDown": true }),
        )?,
        kuma_monitor(
            13,
            "Staging",
            json!({
                "type": "ping",
                "hostname": "staging.example.com",
                "active": false,
                "interval": 300
            }),
        )?,
        kuma_monitor(
            14,
            "Admin panel",
            json!({
                "url": "https://admin.example.com",
                "authMethod": "basic",
                "basic_auth_user": "admin",
                "basic_auth_pass": "kuma-basic-password",
                "interval": 300
            }),
        )?,
        kuma_monitor(
            15,
            "Mail records",
            json!({
                "type": "dns",
                "hostname": "example.com",
                "dns_resolve_type": "MX",
                "dns_resolve_server": "1.1.1.1",
                "interval": 3600
            }),
        )?,
    ];
    Ok(json!({
        "version": "1.23.16",
        "notificationList": [{
            "id": 1,
            "name": "Email",
            "active": true,
            "isDefault": true,
            "userId": 1,
            "config": "{\"type\":\"smtp\",\"smtpHost\":\"smtp.example.com\",\"smtpPassword\":\"smtp-password-in-notification\"}"
        }],
        "proxyList": [{
            "id": 1,
            "protocol": "http",
            "host": "proxy.example.com",
            "port": 3128,
            "auth": true,
            "username": "proxy",
            "password": "proxy-password",
            "active": true,
            "default": false
        }],
        "monitorList": monitors
    }))
}

/// What the page sends for `content` uploaded as the person's
/// `kuma-backup.json` - named as a browser names a file it was given.
fn kuma_file(content: &str) -> Value {
    json!({
        "source": "UptimeKuma",
        "fileName": "C:\\fakepath\\kuma-backup.json",
        "content": content
    })
}

/// Uploads what `body` names, as the person: read, then kept, as the route does.
async fn upload(project: &Project, body: &Value) -> Result<String, DbError> {
    let now = Utc::now();
    let (source, snapshot) = runs::read_upload(body, now)?;
    runs::keep_upload(
        &project.pool,
        &project.project_id,
        &project.owner_id,
        source,
        &snapshot,
        now,
    )
    .await
}

/// The words an upload of what `body` names is refused with, as bad data.
async fn refusal(project: &Project, body: &Value) -> TestResult<String> {
    match upload(project, body).await {
        Ok(run_id) => Err(format!("the file was taken as run {run_id}, not refused").into()),
        Err(DbError::BadData(message)) => Ok(message),
        Err(other) => Err(format!("refused as {other}, not as bad data").into()),
    }
}

#[tokio::test]
async fn an_uptime_kuma_backup_is_read_at_once_and_its_monitors_made_as_uptime_kuma_checked_them(
) -> TestResult {
    let Some(project) = project().await? else {
        return Ok(());
    };
    let backup_text = serde_json::to_string_pretty(&kuma_backup()?)?;

    // An upload that is not one to read is refused in Node's words, before
    // anything is kept: a tool that is none, a tool read with its key, no
    // file, a file over 10 MB, and a file that is not Uptime Kuma's backup.
    assert_eq!(
        refusal(
            &project,
            &json!({ "source": "Nagios", "fileName": "a.json", "content": "{}" })
        )
        .await?,
        "Choose a tool to import from."
    );
    assert_eq!(
        refusal(
            &project,
            &json!({ "source": "UptimeRobot", "fileName": "a.json", "content": "{}" })
        )
        .await?,
        "This tool is read with its API key, not from a file."
    );
    assert_eq!(
        refusal(
            &project,
            &json!({ "source": "UptimeKuma", "fileName": "a.json", "content": { "monitorList": [] } })
        )
        .await?,
        "Choose the file to read."
    );
    assert_eq!(
        refusal(&project, &kuma_file("")).await?,
        "Choose the file to read."
    );
    assert_eq!(
        refusal(&project, &kuma_file("  \n ")).await?,
        "Choose the file to read."
    );
    let too_large = format!("{backup_text}{}", " ".repeat(TOOL_IMPORT_MAX_UPLOAD_BYTES));
    assert_eq!(
        refusal(&project, &kuma_file(&too_large)).await?,
        "This file is larger than 10 MB, which is more than an import reads."
    );
    assert_eq!(
        refusal(&project, &kuma_file("name,url\nHome,https://example.com")).await?,
        "This is not an Uptime Kuma backup or metrics file. Upload the JSON file Settings > Backup > Export gives, or the page /metrics shows."
    );
    assert_eq!(
        refusal(
            &project,
            &kuma_file(r#"{"version":"1.23.16","notificationList":[]}"#)
        )
        .await?,
        "This file is not an Uptime Kuma backup: it has no list of monitors."
    );
    assert_eq!(
        refusal(
            &project,
            &kuma_file(r#"{"version":"1.23.16","monitorList":[]}"#)
        )
        .await?,
        "This Uptime Kuma file has no monitors in it."
    );
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "ToolImportRun" WHERE "projectId" = $1::uuid"#,
                &[project.project_id.as_str()],
            )
            .await?,
        0,
        "a refused file makes no run"
    );

    let probe = project.add_probe().await?;

    // The backup is read at once: the run waits to be reviewed, with no key,
    // the file's name - without the folder the browser put before it - for
    // the account, and nothing of the file but what the preview needs: no
    // secret, no notification, no proxy.
    let run_id = upload(&project, &kuma_file(&backup_text)).await?;
    let run = project.run(&run_id).await?;
    assert_eq!(run.try_get::<String, _>("status")?, "ReadyToReview");
    assert_eq!(
        run.try_get::<Option<String>, _>("accountName")?.as_deref(),
        Some("kuma-backup.json")
    );
    assert_eq!(run.try_get::<Option<String>, _>("apiKey")?, None);
    let stored = run
        .try_get::<Option<Value>, _>("snapshot")?
        .ok_or("what was read is kept for the preview")?
        .to_string();
    for secret in SECRETS {
        assert!(!stored.contains(secret), "{secret} is not kept");
    }
    assert!(!stored.contains("notificationList"), "the file is not kept");
    assert!(
        !stored.contains("proxy.example.com"),
        "the file is not kept"
    );

    // The preview: each monitor that can come over is offered, ticked unless
    // it is paused, with what could not come over as it was said.
    let preview = project.plan(&run_id).await?;
    assert_eq!(preview["run"]["source"], "UptimeKuma");
    assert_eq!(preview["run"]["accountName"], "kuma-backup.json");
    let items = &preview["plan"]["items"];
    for key in IMPORTED {
        assert_eq!(item(items, key)?["action"], "Create", "{key}");
        assert_eq!(
            item(items, key)?["isSelectedByDefault"],
            key != "Monitor:13",
            "{key}"
        );
    }
    assert_eq!(item(items, "Monitor:1")?["summary"]["intervalSeconds"], 60);
    assert_eq!(item(items, "Monitor:1")?["notes"], json!([]));
    assert_eq!(
        item(items, "Monitor:2")?["notes"],
        json!([
            { "code": "MonitorHeaderLeftOut", "values": { "header": "Authorization" } },
            { "code": "MonitorTimeoutShortened", "values": { "timeout": 90 } }
        ])
    );
    assert_eq!(
        item(items, "Monitor:5")?["notes"],
        json!([{ "code": "MonitorAssertionsLeftOut" }])
    );
    assert_eq!(
        item(items, "Monitor:8")?["notes"],
        json!([{ "code": "MonitorNewHeartbeatAddress" }])
    );
    assert_eq!(
        item(items, "Monitor:13")?["notes"],
        json!([{ "code": "MonitorPaused" }])
    );
    assert_eq!(
        item(items, "Monitor:14")?["notes"],
        json!([{ "code": "MonitorSignInLeftOut" }])
    );
    // What OneUptime has no monitor for is named, with why.
    let container = item(items, "Monitor:10")?;
    assert_eq!(container["action"], "Skip");
    assert_eq!(container["isSelectable"], false);
    assert_eq!(
        container["reason"],
        json!({ "code": "MonitorTypeNotSupported", "values": { "type": "Docker" } })
    );
    let inverted = item(items, "Monitor:12")?;
    assert_eq!(inverted["action"], "Skip");
    assert_eq!(inverted["reason"], json!({ "code": "MonitorUpsideDown" }));
    // A group is a folder, not a check: it is not offered at all.
    assert!(item(items, "Monitor:11").is_err());

    // What was ticked, and the paused one too: it comes over paused.
    let mut ticked: Vec<String> = items
        .as_array()
        .ok_or("the plan's items")?
        .iter()
        .filter(|item| item["isSelectedByDefault"] == json!(true))
        .filter_map(|item| item["key"].as_str().map(ToString::to_string))
        .collect();
    ticked.push("Monitor:13".to_string());
    let keys: Vec<&str> = ticked.iter().map(String::as_str).collect();
    let report = project.import_keys(&run_id, &keys, false).await?;
    for key in IMPORTED {
        assert_eq!(outcome_of(&report, key)?, "Created", "{key}: {report}");
    }
    assert_eq!(outcome_of(&report, "Monitor:10")?, "Skipped");
    assert_eq!(
        item(&report["items"], "Monitor:10")?["reason"]["code"],
        "MonitorTypeNotSupported"
    );
    assert_eq!(outcome_of(&report, "Monitor:12")?, "Skipped");
    assert_eq!(
        item(&report["items"], "Monitor:12")?["reason"]["code"],
        "MonitorUpsideDown"
    );
    assert_eq!(
        project
            .run(&run_id)
            .await?
            .try_get::<Option<Value>, _>("snapshot")?,
        None,
        "what was read is dropped"
    );

    // The web page: every 2xx and a 301 are up, redirects are not followed,
    // and its certificate is watched hourly by a monitor of its own.
    let home = project.row("Monitor", "name", "Home page").await?;
    assert_eq!(home["monitorType"], "Website");
    assert_eq!(home["description"], "The front page");
    assert_eq!(home["monitoringInterval"], "* * * * *");
    assert_eq!(home["disableActiveMonitoring"], false);
    let step = step_of(&home);
    assert_eq!(step["monitorDestination"]["value"], "https://example.com/");
    assert_eq!(step["requestType"], "GET");
    assert_eq!(step["doNotFollowRedirects"], true);
    assert!(
        has_filter(
            &home,
            "Response Status Code",
            "Greater Than Or Equal To",
            &json!(301)
        ),
        "{step}"
    );
    let certificate = project
        .row("Monitor", "name", "Home page certificate")
        .await?;
    assert_eq!(certificate["monitorType"], "SSL Certificate");
    assert_eq!(certificate["monitoringInterval"], "0 * * * *");
    assert_eq!(
        step_of(&certificate)["monitorDestination"]["value"],
        "https://example.com/"
    );

    // The API: posted to as Uptime Kuma did, without the header that held its
    // token, and waited on for OneUptime's longest.
    let orders = project.row("Monitor", "name", "Orders API").await?;
    assert_eq!(orders["monitorType"], "API");
    assert_eq!(orders["monitoringInterval"], "*/2 * * * *");
    let step = step_of(&orders);
    assert_eq!(step["requestType"], "POST");
    assert_eq!(step["requestHeaders"], json!({ "X-Team": "shop" }));
    assert_eq!(step["requestBody"], r#"{"ping":true}"#);
    assert_eq!(step["requestTimeoutInMs"], 60000);

    // The form: sent as written, under a form's Content-Type (#10787).
    let form = project.row("Monitor", "name", "Sign-up form").await?;
    assert_eq!(form["monitorType"], "API");
    let step = step_of(&form);
    assert_eq!(step["requestType"], "POST");
    assert_eq!(step["requestBody"], "user=ops&remember=1");
    assert_eq!(step["requestBodyFormat"], "text");
    assert_eq!(
        step["requestHeaders"],
        json!({ "Content-Type": "application/x-www-form-urlencoded" })
    );

    // The keyword is looked for; the JSON query is an API monitor.
    let checkout = project.row("Monitor", "name", "Checkout").await?;
    assert_eq!(checkout["monitorType"], "Website");
    assert!(
        has_filter(&checkout, "Response Body", "Contains", &json!("Pay now")),
        "{checkout}"
    );
    let health = project.row("Monitor", "name", "Health JSON").await?;
    assert_eq!(health["monitorType"], "API");
    assert_eq!(step_of(&health)["requestType"], "GET");

    // The database's port, the gateway's ping, the mail's DNS records.
    let database = project.row("Monitor", "name", "Database").await?;
    assert_eq!(database["monitorType"], "Port");
    assert_eq!(database["monitoringInterval"], "*/5 * * * *");
    let step = step_of(&database);
    assert_eq!(
        step["monitorDestination"],
        json!({ "_type": "Hostname", "value": "db.example.com" })
    );
    assert_eq!(step["monitorDestinationPort"]["value"], 5432);
    assert_eq!(step["requestTimeoutInMs"], 10000);
    let gateway = project.row("Monitor", "name", "Gateway").await?;
    assert_eq!(gateway["monitorType"], "Ping");
    assert_eq!(gateway["monitoringInterval"], "* * * * *");
    assert_eq!(
        step_of(&gateway)["monitorDestination"],
        json!({ "_type": "IP", "value": "10.0.0.1" })
    );
    let mail = project.row("Monitor", "name", "Mail records").await?;
    assert_eq!(mail["monitorType"], "DNS");
    assert_eq!(mail["monitoringInterval"], "0 * * * *");
    let dns = &step_of(&mail)["dnsMonitor"];
    assert_eq!(dns["queryName"], "example.com");
    assert_eq!(dns["recordType"], "MX");
    assert_eq!(dns["hostname"], "1.1.1.1");

    // The nightly job is down once no push has come for a day and its two
    // retries ten minutes apart; the manual status stays manual.
    let nightly = project.row("Monitor", "name", "Nightly backup").await?;
    assert_eq!(nightly["monitorType"], "Incoming Request");
    assert!(
        has_filter(
            &nightly,
            "Incoming Request",
            "Not Recieved In Minutes",
            &json!(1460)
        ),
        "{nightly}"
    );
    assert_eq!(
        project.row("Monitor", "name", "Support desk").await?["monitorType"],
        "Manual"
    );

    // Paused in Uptime Kuma, paused here; the admin panel without its password.
    let staging = project.row("Monitor", "name", "Staging").await?;
    assert_eq!(staging["monitorType"], "Ping");
    assert_eq!(staging["disableActiveMonitoring"], true);
    assert_eq!(
        step_of(&staging)["monitorDestination"]["value"],
        "staging.example.com"
    );
    let admin = project.row("Monitor", "name", "Admin panel").await?;
    assert_eq!(admin["monitorType"], "Website");
    assert_eq!(
        step_of(&admin)["monitorDestination"]["value"],
        "https://admin.example.com/"
    );

    // What OneUptime has no monitor for, and the group, are not made.
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "Monitor" WHERE "projectId" = $1::uuid
                    AND "name" IN ('Worker container', 'Old site must be down', 'Production')"#,
                &[project.project_id.as_str()],
            )
            .await?,
        0
    );

    // Checked from the project's probe, as a monitor made in the form is; a
    // heartbeat and a manual monitor are checked by no probe.
    for (name, probes) in [
        ("Home page", 1),
        ("Home page certificate", 1),
        ("Orders API", 1),
        ("Sign-up form", 1),
        ("Checkout", 1),
        ("Health JSON", 1),
        ("Database", 1),
        ("Gateway", 1),
        ("Mail records", 1),
        ("Staging", 1),
        ("Admin panel", 1),
        ("Nightly backup", 0),
        ("Support desk", 0),
    ] {
        let monitor = project.row("Monitor", "name", name).await?;
        let monitor_id = monitor["_id"].as_str().ok_or("the monitor's id")?;
        let count = project
            .count(
                r#"SELECT COUNT(*) FROM "MonitorProbe"
                    WHERE "monitorId" = $1::uuid AND "probeId" = $2::uuid AND "deletedAt" IS NULL"#,
                &[monitor_id, probe.as_str()],
            )
            .await?;
        assert_eq!(count, probes, "{name}");
    }

    // Each is remembered, whole, against this run: uploaded again, the
    // backup shows them brought over already, never to be made twice.
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "ToolImportRecord" WHERE "toolImportRunId" = $1::uuid AND "isComplete" = true"#,
                &[run_id.as_str()],
            )
            .await?,
        13
    );
    let again = upload(&project, &kuma_file(&backup_text)).await?;
    let again = project.plan(&again).await?;
    for key in IMPORTED {
        assert_eq!(
            item(&again["plan"]["items"], key)?["action"],
            "AlreadyImported",
            "{key}"
        );
    }
    Ok(())
}
