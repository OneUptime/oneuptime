//! A monitor whose steps no check could judge, or whose criteria names what its project does
//! not have, is refused with the reason, when it is created and when it is changed (#17033):
//! it was saved, looked healthy for ever, or opened incidents that paged nobody.

use crate::server::{allow, Caller, Server, TestResult};
use http::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

/// A record of `project`, as Node writes one.
async fn record(server: &Server, project: &str, table: &str) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    let (columns, values) = match table {
        "MonitorStatus" => (
            r#", "color", "priority", "isOperationalState""#,
            ", '#2ab57d', 1, true",
        ),
        "IncidentSeverity" | "AlertSeverity" => (r#", "color", "order""#, ", '#fd625e', 1"),
        "Label" | "IncidentRole" => (r#", "color""#, ", '#fd625e'"),
        _ => ("", ""),
    };
    let insert = format!(
        r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug"{columns})
           VALUES ($1::uuid, 1, $2::uuid, $1, $1{values})"#
    );
    sqlx::query(sqlx::AssertSqlSafe(insert))
        .bind(&id)
        .bind(project)
        .execute(&server.pool)
        .await?;
    Ok(id)
}

async fn set(server: &Server, id: &str, table: &str, sets: &str) -> TestResult {
    let update = format!(r#"UPDATE "{table}" SET {sets} WHERE "_id" = $1::uuid"#);
    sqlx::query(sqlx::AssertSqlSafe(update))
        .bind(id)
        .execute(&server.pool)
        .await?;
    Ok(())
}

/// One step of one criteria, "c", with parts of each written otherwise.
fn steps_of(step: &Value, criteria: &Value) -> Value {
    let mut healthy = json!({
        "name": "c",
        "filterCondition": "All",
        "filters": [{ "checkOn": "Response Status Code", "filterType": "Equal To", "value": 500 }],
    });
    let mut written =
        json!({ "monitorDestination": { "_type": "URL", "value": "https://example.com" } });
    for (into, changes) in [(&mut healthy, criteria), (&mut written, step)] {
        for (key, value) in changes.as_object().into_iter().flatten() {
            into[key] = value.clone();
        }
    }
    written["monitorCriteria"] = json!({
        "_type": "MonitorCriteria",
        "value": { "monitorCriteriaInstanceArray": [
            { "_type": "MonitorCriteriaInstance", "value": healthy },
        ] },
    });
    json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "_type": "MonitorStep", "value": written },
    ] } })
}

fn steps(criteria: Value) -> Value {
    steps_of(&json!({}), &criteria)
}

fn filter(changes: Value) -> Value {
    let mut filter = json!({
        "checkOn": "Response Time (in ms)", "filterType": "Greater Than", "value": 500,
    });
    for (key, value) in changes.as_object().into_iter().flatten() {
        filter[key] = value.clone();
    }
    json!({ "filters": [filter] })
}

/// A server, somebody who may write its project's monitors, and the status they start in.
async fn start() -> TestResult<Option<(Server, Caller)>> {
    let Some(server) = Server::start().await? else {
        return Ok(None);
    };
    let members = server.team(&[allow("ProjectMember", &[])]).await?;
    let member = server.member_of(&members).await?;
    record(&server, &server.project, "MonitorStatus").await?;
    Ok(Some((server, member)))
}

async fn create(
    server: &Server,
    caller: &Caller,
    kind: &str,
    steps: Value,
) -> TestResult<(StatusCode, Value)> {
    let data = json!({
        "name": Uuid::new_v4().to_string(), "monitorType": kind, "monitorSteps": steps,
    });
    server
        .ask(caller, Method::POST, "/monitor", json!({ "data": data }))
        .await
}

async fn change(
    server: &Server,
    caller: &Caller,
    monitor: &str,
    data: Value,
) -> TestResult<(StatusCode, Value)> {
    let path = format!("/monitor/{monitor}");
    server
        .ask(caller, Method::PUT, &path, json!({ "data": data }))
        .await
}

/// The steps a monitor has, as text.
async fn stored(server: &Server, monitor: &str) -> TestResult<String> {
    Ok(
        sqlx::query_scalar(r#"SELECT "monitorSteps"::text FROM "Monitor" WHERE "_id" = $1::uuid"#)
            .bind(monitor)
            .fetch_one(&server.pool)
            .await?,
    )
}

/// Asks to create a monitor with these steps, and to change one to them: what each was told.
/// The monitor keeps the steps it had.
async fn refusals(
    server: &Server,
    caller: &Caller,
    kind: &str,
    refused: &Value,
) -> TestResult<[String; 2]> {
    let runs = json!({ "browserTypes": ["Chromium"], "screenSizeTypes": ["Desktop"] });
    let (status, monitor) = create(server, caller, kind, steps_of(&runs, &json!({}))).await?;
    assert_eq!(status, StatusCode::OK, "{monitor}");
    let monitor = monitor["_id"].as_str().ok_or("no monitor")?;
    let before = stored(server, monitor).await?;
    let answers = [
        create(server, caller, kind, refused.clone()).await?,
        change(server, caller, monitor, json!({ "monitorSteps": refused })).await?,
    ];
    assert_eq!(stored(server, monitor).await?, before);
    let mut told = [String::new(), String::new()];
    for (told, (status, answer)) in told.iter_mut().zip(answers) {
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused} {answer}");
        *told = answer["error"].as_str().ok_or("no error")?.to_string();
    }
    Ok(told)
}

#[tokio::test]
async fn steps_no_check_could_judge_are_refused_with_the_reason() -> TestResult {
    let Some((server, member)) = start().await? else {
        return Ok(());
    };
    let over_time = |kind: &str| {
        filter(json!({
            "evaluateOverTime": true, "evaluateOverTimeOptions": { "evaluateOverTimeType": kind },
        }))
    };
    let percentile = |percentile: f64| {
        filter(json!({
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": {
                "evaluateOverTimeType": "Percentile", "percentile": percentile, "timeValueInMinutes": 5,
            },
        }))
    };
    let percentile_refusal = "The percentile of criteria \"c\" on filter type Response Time (in ms) must be a number above 0 and below 100.";
    for (kind, refused, told) in [
        (
            "Website",
            steps(filter(json!({ "filterType": "Is Equal" }))),
            "Criteria \"c\": filters[0].filterType \"Is Equal\" is not a value OneUptime reads there. Use one of \"Equal To\", \"Not Equal To\", ",
        ),
        // OneUptime's own value has a spelling mistake in it.
        (
            "Incoming Request",
            steps(filter(json!({ "checkOn": "Incoming Request", "filterType": "Not Received In Minutes" }))),
            "Criteria \"c\": filters[0].filterType \"Not Received In Minutes\" is not a value OneUptime reads there. Use one of \"Equal To\", ",
        ),
        (
            "Website",
            steps(filter(json!({ "checkOn": "Status Code" }))),
            "Criteria \"c\": filters[0].checkOn \"Status Code\" is not a value OneUptime reads there. Use one of \"Response Time (in ms)\", ",
        ),
        (
            "Website",
            steps(json!({ "filterCondition": "XOR" })),
            "Criteria \"c\": filterCondition \"XOR\" is not a value OneUptime reads there. Use one of \"All\" or \"Any\".",
        ),
        (
            "Website",
            steps(json!({ "filterCondition": null })),
            "json.filterCondition is null",
        ),
        (
            "Website",
            steps(over_time("Mode")),
            "Criteria \"c\": filters[0].evaluateOverTimeOptions.evaluateOverTimeType \"Mode\" is not a value OneUptime reads there. Use one of \"Average\", ",
        ),
        (
            "Website",
            steps(filter(json!({ "evaluateOverTimeOptions": { "onNoDataPolicy": "Page Me" } }))),
            "Criteria \"c\": filters[0].evaluateOverTimeOptions.onNoDataPolicy \"Page Me\" is not a value OneUptime reads there. Use one of \"Ignore\", \"Treat As Zero\" or \"Trigger\".",
        ),
        (
            "Website",
            steps(over_time("Count")),
            "Count of criteria \"c\" on filter type Response Time (in ms) needs a window: how many minutes of checks to count.",
        ),
        (
            "Website",
            steps(over_time("Percentage")),
            "Percentage of criteria \"c\" on filter type Response Time (in ms) needs a window: how many minutes of checks to count.",
        ),
        (
            "Website",
            steps(over_time("Status Changes")),
            "Status Changes of criteria \"c\" on filter type Response Time (in ms) needs a window: how many minutes of checks to count.",
        ),
        (
            "Website",
            steps(over_time("Previous Check")),
            "Previous Check of criteria \"c\" on filter type Response Time (in ms) needs a window: how many minutes ago the previous check may be.",
        ),
        ("Website", steps(percentile(0.0)), percentile_refusal),
        ("Website", steps(percentile(100.0)), percentile_refusal),
        ("Website", steps(percentile(101.0)), percentile_refusal),
        (
            "Website",
            steps(json!({ "activeHours": { "_type": "RestrictionTimes", "value": {} } })),
            "Active hours of criteria \"c\": pick the days and the times the criteria is judged in.",
        ),
        ("Website", json!({}), "Invalid monitor steps"),
        ("Website", json!([]), "Invalid monitor steps"),
        ("Website", json!("steps"), "Invalid monitor steps"),
        (
            "Website",
            steps(json!({ "filters": {} })),
            "json.filters should be an array",
        ),
        (
            "Synthetic Monitor",
            steps_of(&json!({ "screenSizeTypes": ["Desktop"] }), &json!({})),
            "A Synthetic monitor step needs at least one browser in browserTypes (Chromium or Firefox). With none, its script never runs.",
        ),
        (
            "Synthetic Monitor",
            steps_of(&json!({ "browserTypes": ["Chromium"], "screenSizeTypes": [] }), &json!({})),
            "A Synthetic monitor step needs at least one screen size in screenSizeTypes (Mobile, Tablet, Desktop). With none, its script never runs.",
        ),
        (
            "API",
            steps_of(&json!({ "requestBody": "{\"a\": }" }), &json!({})),
            "This API monitor's request body is not valid JSON. ",
        ),
    ] {
        for answer in refusals(&server, &member, kind, &refused).await? {
            assert!(answer.starts_with(told), "{answer}");
        }
    }
    Ok(())
}

/// A typing mistake in an address took the monitor offline and opened incidents, and the
/// Dashboard could not open the monitor to correct it (#18166).
#[tokio::test]
async fn an_address_or_a_port_that_is_none_is_refused_and_any_other_is_kept() -> TestResult {
    let Some((server, member)) = start().await? else {
        return Ok(());
    };
    let to = |kind: &str, address: &str| json!({ "_type": kind, "value": address });
    let on = |port: Value| json!({ "monitorDestination": to("Hostname", "db.example.com"), "monitorDestinationPort": port });
    for (kind, step, told) in [
        (
            "Ping",
            json!({ "monitorDestination": to("Hostname", "my server") }),
            "Hostname my server is not in valid format.",
        ),
        (
            "Ping",
            json!({ "monitorDestination": to("Hostname", "https://example.com/") }),
            "Hostname https://example.com/ is not in valid format.",
        ),
        (
            "IP",
            json!({ "monitorDestination": to("IP", "10.0.0.300") }),
            "IP is not a valid address",
        ),
        (
            "Port",
            on(json!({ "_type": "Port", "value": 70000 })),
            "Port is not in valid format.",
        ),
        ("Port", on(json!(70000)), "Port is not in valid format."),
    ] {
        for answer in refusals(&server, &member, kind, &steps_of(&step, &json!({}))).await? {
            assert_eq!(answer, told, "{step}");
        }
    }

    let step_of = |steps: &str| -> TestResult<Value> {
        let steps: Value = serde_json::from_str(steps)?;
        Ok(steps["value"]["monitorStepsInstanceArray"][0]["value"].clone())
    };
    for host in [
        "db.example.com:5432",
        "probe@db.example.com",
        "2001:db8::7",
        "[2001:db8::7]",
        "{{monitorSecrets.Host}}",
        "",
    ] {
        let address = to("Hostname", host);
        let written = steps_of(&json!({ "monitorDestination": address }), &json!({}));
        let (status, monitor) = create(&server, &member, "Ping", written).await?;
        assert_eq!(status, StatusCode::OK, "{host} {monitor}");
        let monitor = monitor["_id"].as_str().ok_or("no monitor")?;
        let saved = step_of(&stored(&server, monitor).await?)?;
        assert_eq!(saved["monitorDestination"], address);
    }
    let mut monitor = String::new();
    for port in [json!(5432), json!({ "_type": "Port", "value": "5432" })] {
        let (status, made) =
            create(&server, &member, "Port", steps_of(&on(port), &json!({}))).await?;
        assert_eq!(status, StatusCode::OK, "{made}");
        monitor = made["_id"].as_str().ok_or("no monitor")?.to_string();
        let saved = step_of(&stored(&server, &monitor).await?)?;
        let read = json!({ "_type": "Port", "value": 5432 });
        assert_eq!(saved["monitorDestinationPort"], read);
    }

    // One that was saved before stops no other change, and can be corrected.
    let host = "'{value,monitorStepsInstanceArray,0,value,monitorDestination,value}'";
    let misspell = format!(r#""monitorSteps" = jsonb_set("monitorSteps", {host}, '"my server"')"#);
    set(&server, &monitor, "Monitor", &misspell).await?;
    for (data, host) in [
        (json!({ "name": "Database" }), "my server"),
        (
            json!({ "monitorSteps": steps_of(&on(json!(5432)), &json!({})) }),
            "db.example.com",
        ),
    ] {
        let (status, answer) = change(&server, &member, &monitor, data).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let saved = step_of(&stored(&server, &monitor).await?)?;
        assert_eq!(saved["monitorDestination"], to("Hostname", host));
    }
    Ok(())
}

/// A list stays as it was sent, also when it names a browser twice: Terraform ends with an error
/// when it reads back a shorter one. A secret that somebody wrote into the step is not kept: a
/// probe takes it for the server's.
#[tokio::test]
async fn a_synthetic_step_is_saved_as_it_was_sent_but_without_what_only_a_probe_is_handed(
) -> TestResult {
    let Some((server, member)) = start().await? else {
        return Ok(());
    };
    let written = steps_of(
        &json!({
            "browserTypes": ["Firefox", "Chromium", "Firefox"],
            "screenSizeTypes": ["Mobile", "Mobile"],
            "totpSecrets": { "Mfa": { "secret": "x" } },
            "secretValuesToHide": ["x"],
        }),
        &json!({}),
    );
    let kind = "Synthetic Monitor";
    let (status, monitor) = create(&server, &member, kind, written.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{monitor}");
    let monitor = monitor["_id"].as_str().ok_or("no monitor")?;
    let created = stored(&server, monitor).await?;
    set(&server, monitor, "Monitor", r#""monitorSteps" = NULL"#).await?;
    let written = json!({ "monitorSteps": written });
    let (status, answer) = change(&server, &member, monitor, written).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    for steps in [created, stored(&server, monitor).await?] {
        let steps: Value = serde_json::from_str(&steps)?;
        let step = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
        assert_eq!(
            step["browserTypes"],
            json!(["Firefox", "Chromium", "Firefox"])
        );
        assert_eq!(step["screenSizeTypes"], json!(["Mobile", "Mobile"]));
        for handed in ["totpSecrets", "secretValuesToHide"] {
            assert_eq!(step.get(handed), None, "{step}");
        }
    }
    Ok(())
}

/// The keys a criteria names records under, each with what a refusal calls the record and its
/// place, and the table it is kept in.
const NAMED: [(&str, &str, &str, &str); 10] = [
    (
        "status",
        "Monitor Status",
        "monitor status",
        "MonitorStatus",
    ),
    (
        "incidentSeverityId",
        "Incident Severity",
        "incident severity",
        "IncidentSeverity",
    ),
    (
        "onCallPolicyIds",
        "On-Call Policy",
        "incident on-call policy",
        "OnCallDutyPolicy",
    ),
    ("labelIds", "Label", "incident label", "Label"),
    ("ownerTeamIds", "Team", "incident owner team", "Team"),
    ("ownerUserIds", "User", "incident owner user", "User"),
    (
        "roleId",
        "Incident Role",
        "incident member role",
        "IncidentRole",
    ),
    ("userId", "User", "incident member", "User"),
    (
        "alertSeverityId",
        "Alert Severity",
        "alert severity",
        "AlertSeverity",
    ),
    ("alertLabelIds", "Label", "alert label", "Label"),
];

/// A criteria that names the record `id` under one of the keys above.
fn naming(key: &str, id: &str) -> Value {
    let object_id = json!({ "_type": "ObjectID", "value": id });
    match key {
        "status" => json!({ "changeMonitorStatus": true, "monitorStatusId": id }),
        "incidentSeverityId" => {
            json!({ "createIncidents": true, "incidents": [{ "title": "Down", key: object_id }] })
        }
        "alertSeverityId" => {
            json!({ "createAlerts": true, "alerts": [{ "title": "Down", key: id }] })
        }
        "alertLabelIds" => {
            json!({ "createAlerts": true, "alerts": [{ "title": "Down", "labelIds": [id] }] })
        }
        "roleId" | "userId" => {
            let member = json!([{ key: object_id }]);
            json!({ "createIncidents": true, "incidents": [{ "title": "Down", "incidentMemberRoles": member }] })
        }
        list => {
            json!({ "createIncidents": true, "incidents": [{ "title": "Down", list: [object_id] }] })
        }
    }
}

#[tokio::test]
async fn a_record_of_another_project_or_of_none_is_named_in_the_refusal() -> TestResult {
    let Some((server, member)) = start().await? else {
        return Ok(());
    };
    let other = Uuid::new_v4().to_string();
    server
        .run(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, $1, $1)"#,
            &[&other],
        )
        .await?;
    let stranger = server.person(false).await?;
    for (key, model, place, table) in NAMED {
        let (ours, theirs) = if table == "User" {
            (member.id.clone(), stranger.id.clone())
        } else {
            (
                record(&server, &server.project, table).await?,
                record(&server, &other, table).await?,
            )
        };
        let nobodys = Uuid::new_v4().to_string();
        for id in [&theirs, &nobodys, &"not-an-id".to_string()] {
            for answer in refusals(&server, &member, "Website", &steps(naming(key, id))).await? {
                assert_eq!(
                    answer,
                    format!("This monitor's criteria references records that are not in this project: {model} (criteria \"c\" {place}) \"{id}\". Please pick values from this project and try again."),
                );
            }
        }
        let named = steps(naming(key, &ours));
        let (status, answer) = create(&server, &member, "Website", named).await?;
        assert_eq!(status, StatusCode::OK, "{key} {answer}");
        // A record of nobody's is kept, unused, while the criteria opens and sets nothing.
        let mut unused = naming(key, &nobodys);
        for switch in ["changeMonitorStatus", "createIncidents", "createAlerts"] {
            unused[switch] = json!(false);
        }
        let (status, answer) = create(&server, &member, "Website", steps(unused)).await?;
        let is_told = table == "User";
        assert_eq!(status == StatusCode::BAD_REQUEST, is_told, "{key} {answer}");
    }
    Ok(())
}

/// A record can be deleted, or archived, while a monitor names it: the monitor is still
/// renamed, and its steps, which the form sends whole, are still changed. Another one like it
/// is not picked anew.
#[tokio::test]
async fn what_a_monitor_names_already_does_not_stop_a_change_of_something_else() -> TestResult {
    let Some((server, member)) = start().await? else {
        return Ok(());
    };
    let named = |ids: &[String; 3], value: u32| {
        steps(json!({
            "filters": [{ "checkOn": "Response Status Code", "filterType": "=", "value": value }],
            "createIncidents": true,
            "incidents": [{
                "title": "Down", "incidentSeverityId": ids[0], "onCallPolicyIds": [ids[1]],
                "labelIds": [ids[2]],
            }],
        }))
    };
    let mut groups: Vec<[String; 3]> = Vec::new();
    for _ in 0..2 {
        groups.push([
            record(&server, &server.project, "IncidentSeverity").await?,
            record(&server, &server.project, "OnCallDutyPolicy").await?,
            record(&server, &server.project, "Label").await?,
        ]);
    }
    let [held, anew] = <[[String; 3]; 2]>::try_from(groups).map_err(|_| "two groups")?;
    let (status, monitor) = create(&server, &member, "Website", named(&held, 500)).await?;
    assert_eq!(status, StatusCode::OK, "{monitor}");
    let monitor = monitor["_id"].as_str().ok_or("no monitor")?.to_string();
    for [severity, policy, label] in [&held, &anew] {
        set(
            &server,
            severity,
            "IncidentSeverity",
            r#""isArchived" = true, "name" = 'Old ' || "name""#,
        )
        .await?;
        server
            .run(
                r#"DELETE FROM "OnCallDutyPolicy" WHERE "_id" = $1::uuid"#,
                &[policy],
            )
            .await?;
        set(&server, label, "Label", r#""deletedAt" = now()"#).await?;
    }

    for data in [
        json!({ "name": "Renamed" }),
        json!({ "monitorSteps": named(&held, 503) }),
        // An id is the same in whatever case it is written.
        json!({ "monitorSteps": named(&held.clone().map(|id| id.to_uppercase()), 504) }),
    ] {
        let (status, answer) = change(&server, &member, &monitor, data).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let saved = stored(&server, &monitor).await?;
    assert!(
        saved.contains("504") && saved.contains("Equal To"),
        "{saved}"
    );

    // The deleted ones are named, and then the archived one.
    let (status, answer) = change(
        &server,
        &member,
        &monitor,
        json!({ "monitorSteps": named(&anew, 505) }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer["error"],
        format!("This monitor's criteria references records that are not in this project: On-Call Policy (criteria \"c\" incident on-call policy) \"{}\", Label (criteria \"c\" incident label) \"{}\". Please pick values from this project and try again.", anew[1], anew[2]),
    );
    let mixed = [anew[0].clone(), held[1].clone(), held[2].clone()];
    for answer in [
        change(
            &server,
            &member,
            &monitor,
            json!({ "monitorSteps": named(&mixed, 505) }),
        )
        .await?,
        create(
            &server,
            &member,
            "Website",
            steps(naming("incidentSeverityId", &anew[0])),
        )
        .await?,
    ] {
        assert_eq!(
            answer,
            (
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("\"Old {}\" is an archived incident severity and can't be picked. Choose another, or unarchive it in Incidents > Settings > States & Severities > Incident Severity.", anew[0]) })
            )
        );
    }
    assert_eq!(stored(&server, &monitor).await?, saved);
    Ok(())
}

/// An archived on-call policy pages nobody, so no criteria is given one.
#[tokio::test]
async fn an_archived_on_call_policy_is_not_picked_for_a_criteria() -> TestResult {
    let Some((server, member)) = start().await? else {
        return Ok(());
    };
    let policy = record(&server, &server.project, "OnCallDutyPolicy").await?;
    let archive = r#""isArchived" = true, "name" = 'Payments'"#;
    set(&server, &policy, "OnCallDutyPolicy", archive).await?;
    let paging = steps(naming("onCallPolicyIds", &policy));
    for answer in refusals(&server, &member, "Website", &paging).await? {
        assert_eq!(answer, "\"Payments\" is an archived on-call policy and can't be picked. Choose another, or unarchive it in On-Call > Advanced > Archived Policies.");
    }
    Ok(())
}

/// A Probe Status monitor watches the project's own probes and the global ones, and a Security
/// Events monitor reads the project's watchlists.
#[tokio::test]
async fn probes_and_watchlists_the_project_does_not_have_are_named() -> TestResult {
    let Some((server, member)) = start().await? else {
        return Ok(());
    };
    let other = Uuid::new_v4().to_string();
    server
        .run(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, $1, $1)"#,
            &[&other],
        )
        .await?;
    let probe = |id: &str| json!({ "probeStatusMonitor": { "probeIds": [id] } });
    let mut probes = Vec::new();
    // One that has a project is that project's, whatever it is marked as.
    for (is_global, project) in [
        ("true", None),
        ("false", Some(&server.project)),
        ("true", Some(&server.project)),
        ("false", None),
        ("true", Some(&other)),
    ] {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe")
               VALUES ($1::uuid, 1, $2::uuid, $1, $1, $1, '1.0.0', $3::boolean)"#,
        )
        .bind(&id)
        .bind(project)
        .bind(is_global)
        .execute(&server.pool)
        .await?;
        probes.push(id);
    }
    let (watchable, not_theirs) = probes.split_at(3);
    for watchable in watchable {
        let watched = steps_of(&probe(watchable), &json!({}));
        let (status, answer) = create(&server, &member, "Probe Status", watched).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let nobodys = Uuid::new_v4().to_string();
    for (named, told) in [
        (probe("eu-west"), "\"eu-west\" is not a probe ID. A Probe Status monitor watches probes by their ID.".to_string()),
        (probe(&nobodys), format!("A Probe Status monitor can watch this project's own probes and the global probes. This project has no probe with the ID {nobodys}.")),
        (probe(&not_theirs[0]), format!("A Probe Status monitor can watch this project's own probes and the global probes. This project has no probe with the ID {}.", not_theirs[0])),
        (probe(&not_theirs[1]), format!("A Probe Status monitor can watch this project's own probes and the global probes. This project has no probe with the ID {}.", not_theirs[1])),
        (
            json!({ "securityEventsMonitor": { "watchlistFilters": [{ "watchlist": "vip_users" }] } }),
            "There is no watchlist named vip_users in this project.".to_string(),
        ),
    ] {
        let named = steps_of(&named, &json!({}));
        for answer in refusals(&server, &member, "Website", &named).await? {
            assert!(answer.starts_with(&told), "{answer}");
        }
    }
    Ok(())
}

/// A client reads the hours of a criteria back as it wrote them, whichever key of their type it
/// knows (#18317).
#[tokio::test]
async fn active_hours_are_answered_as_they_were_sent() -> TestResult {
    const HOURS: &str = "/monitorSteps/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray/0/value/activeHours";
    let Some((server, member)) = start().await? else {
        return Ok(());
    };
    let at = |time: &str| json!({ "_type": "DateTime", "value": time });
    let (start, end) = (
        at("2026-01-05T09:00:00.000Z"),
        at("2026-01-05T17:00:00.000Z"),
    );
    for named in [
        json!({ "restrictionType": "Daily" }),
        json!({ "restictionType": "Daily" }),
        json!({ "restrictionType": "Daily", "restictionType": "Daily" }),
    ] {
        let mut hours = json!({ "_type": "RestrictionTimes", "value": named });
        hours["value"]["dayRestrictionTimes"] = json!({ "startTime": start, "endTime": end });
        let zone = "Europe/London";
        let sent = steps(json!({ "activeHours": hours, "activeHoursTimezone": zone }));
        let (status, created) = create(&server, &member, "Website", sent).await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        let monitor = created["_id"].as_str().ok_or("no monitor")?;
        let path = format!("/monitor/{monitor}/get-item");
        let select = json!({ "select": { "monitorSteps": true } });
        let (_, read) = server.ask(&member, Method::POST, &path, select).await?;
        for answered in [&created, &read] {
            assert_eq!(answered.pointer(HOURS), Some(&hours));
        }
    }
    Ok(())
}
