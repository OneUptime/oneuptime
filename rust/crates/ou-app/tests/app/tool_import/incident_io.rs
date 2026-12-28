//! Moving over from incident.io (#14473), end to end.
//!
//! An organisation's recorded export - four people over two pages (one
//! deactivated), a team, a rotation with two people on call at once and a
//! change scheduled for later, a rotation in business hours, escalation paths
//! with a delay, a branch and a repeat (and one built from a template, and
//! one that only tells a channel), severities, statuses, roles, custom fields
//! and the catalog's services - is answered by a local server standing in for
//! api.incident.io, read by the real adapter, planned, and imported in a
//! fresh project as its owner. The test checks what was made and matched, and
//! what the run said of it.

use super::*;
use ou_domain_platform::tool_import::catalog::INCIDENT_IO_HOST;

/// The key the organisation is read with, and the header incident.io is sent.
const KEY: &str = "inc_test_7Hq2Vb9Xs4Lm1Pz8Rt6Yw3";
const AUTHORIZATION: &str = "Bearer inc_test_7Hq2Vb9Xs4Lm1Pz8Rt6Yw3";

const LISA: &str = "01FCNDV6P870EA6S7TK1DSYDG0";
const MARTHA: &str = "01HPFH8T92MPGSQS5C1SPAF4V0";
const RORY: &str = "01HPFH8T92MPGSQS5C1SPAF4V1";
const DAN: &str = "01HPFH8T92MPGSQS5C1SPAF4V2";
const PLATFORM: &str = "01JPQA75EPNEES4479P16P4XAB";
const PRIMARY: &str = "01G0J1EXE7AXZ2C93K61WBPYEH";
const SUPPORT: &str = "01G0J1EXE7AXZ2C93K61WBPYEJ";
const PRIMARY_ROTA: &str = "01G0J1EXE7AXZ2C93K61WBPYR1";
const SUPPORT_ROTA: &str = "01G0J1EXE7AXZ2C93K61WBPYR2";
const URGENT: &str = "01FCNDV6P870EA6S7TK1DSYDP1";
const TEMPLATED: &str = "01FCNDV6P870EA6S7TK1DSYDP2";
const CHANNEL_ONLY: &str = "01FCNDV6P870EA6S7TK1DSYDP3";
const SEV_MINOR: &str = "01FCNDV6P870EA6S7TK1DSYSE1";
const SEV_MAJOR: &str = "01FCNDV6P870EA6S7TK1DSYSE2";
const SEV_CRITICAL: &str = "01FCNDV6P870EA6S7TK1DSYSE3";
const SEV_CATASTROPHIC: &str = "01FCNDV6P870EA6S7TK1DSYSE4";
const TRIAGE: &str = "01FCNDV6P870EA6S7TK1DSYS01";
const INVESTIGATING: &str = "01FCNDV6P870EA6S7TK1DSYS02";
const FIXING: &str = "01FCNDV6P870EA6S7TK1DSYS03";
const POST_INCIDENT: &str = "01FCNDV6P870EA6S7TK1DSYS04";
const CLOSED: &str = "01FCNDV6P870EA6S7TK1DSYS05";
const DECLINED: &str = "01FCNDV6P870EA6S7TK1DSYS06";
const LEAD: &str = "01FCNDV6P870EA6S7TK1DSYRL1";
const REPORTER: &str = "01FCNDV6P870EA6S7TK1DSYRL2";
const COMMS: &str = "01FCNDV6P870EA6S7TK1DSYRL3";
const AFFECTED_AREA: &str = "01H2FW182TAH0NHEVBY34SCAK1";
const CUSTOMERS: &str = "01H2FW182TAH0NHEVBY34SCAK2";
const TICKET: &str = "01H2FW182TAH0NHEVBY34SCAK3";
const IMPACT: &str = "01H2FW182TAH0NHEVBY34SCAK4";
const TEAM_FIELD: &str = "01H2FW182TAH0NHEVBY34SCAK5";
const SERVICE_TYPE: &str = "01FCNDV6P870EA6S7TK1DSYCT1";
const TEAM_TYPE: &str = "01FCNDV6P870EA6S7TK1DSYCT2";
const API_SERVICE: &str = "01FCNDV6P870EA6S7TK1DSYCE1";
const WEB_APP_SERVICE: &str = "01FCNDV6P870EA6S7TK1DSYCE2";
const LEGACY_SERVICE: &str = "01FCNDV6P870EA6S7TK1DSYCE3";

// ---------------------------------------------------------------------------
// incident.io's public API, as the organisation answers it.
// ---------------------------------------------------------------------------

/// A page of a list named `field`: the last when there is no `after`.
fn page(
    query: &HashMap<String, String>,
    field: &str,
    records: Value,
    after: Option<&str>,
) -> Value {
    let page_size: u64 = query
        .get("page_size")
        .and_then(|size| size.parse().ok())
        .unwrap_or(25);
    let mut meta = serde_json::Map::new();
    meta.insert("page_size".into(), json!(page_size));
    if let Some(after) = after {
        meta.insert("after".into(), json!(after));
    }
    let mut body = serde_json::Map::new();
    body.insert(field.to_string(), records);
    body.insert("pagination_meta".into(), Value::Object(meta));
    Value::Object(body)
}

fn user(id: &str, name: &str, email: &str, is_active: bool) -> Value {
    json!({
        "id": id, "name": name, "email": email, "is_active": is_active, "role": "responder",
        "base_role": { "id": "01FCNDV6P870EA6S7TK1DSYDG9", "name": "Responder", "slug": "responder" },
        "custom_roles": [],
        "slack_user_id": "U02AYNF2XJM"
    })
}

fn rota_user(id: &str, email: &str) -> Value {
    json!({ "id": id, "email": email, "role": "responder" })
}

/// Primary On-call: Lisa, Martha and Rory, two of them on call at once, a
/// week each - and from 2099 on, Lisa alone; Support: Martha and Dan, in
/// business hours on weekdays.
fn schedules() -> Value {
    let primary_now = json!({
        "id": PRIMARY_ROTA, "name": "Primary rota",
        "handover_start_at": "2024-05-06T09:00:00Z",
        "handovers": [{ "interval": 1, "interval_type": "weekly" }],
        "layers": [{ "id": "primary", "name": "Primary" }, { "id": "secondary", "name": "Secondary" }],
        "users": [
            rota_user(LISA, "lisa@incident.io"),
            rota_user(MARTHA, "martha@incident.io"),
            rota_user(RORY, "rory@incident.io")
        ],
        "working_intervals": []
    });
    let primary_later = json!({
        "id": PRIMARY_ROTA, "name": "Primary rota",
        "effective_from": "2099-01-01T09:00:00Z",
        "handover_start_at": "2024-05-06T09:00:00Z",
        "handovers": [{ "interval": 2, "interval_type": "weekly" }],
        "layers": [{ "id": "primary", "name": "Primary" }],
        "users": [rota_user(LISA, "lisa@incident.io")],
        "working_intervals": []
    });
    let weekdays: Vec<Value> = ["monday", "tuesday", "wednesday", "thursday", "friday"]
        .iter()
        .map(|weekday| json!({ "weekday": weekday, "start_time": "09:00", "end_time": "17:00" }))
        .collect();
    let business_hours = json!({
        "id": SUPPORT_ROTA, "name": "Business hours",
        "handover_start_at": "2024-05-06T14:00:00Z",
        "handovers": [{ "interval": 1, "interval_type": "daily" }, { "interval": 3, "interval_type": "daily" }],
        "layers": [{ "id": "only", "name": "Layer 1" }],
        "users": [rota_user(MARTHA, "martha@incident.io"), rota_user(DAN, "dan@incident.io")],
        "working_intervals": weekdays
    });
    json!([
        {
            "id": PRIMARY, "name": "Primary On-call", "timezone": "Europe/London", "team_ids": [PLATFORM],
            "config": { "rotations": [primary_now, primary_later] },
            "current_shifts": [], "next_shifts": []
        },
        {
            "id": SUPPORT, "name": "Support", "timezone": "America/New_York", "team_ids": [],
            "config": { "rotations": [business_hours] },
            "current_shifts": [], "next_shifts": []
        }
    ])
}

/// Urgent Support: whoever is on call in Primary for five minutes and a
/// two-minute delay, a channel, then - on the alert's priority - Rory and
/// everyone in Support, three times over; one built from a template; one
/// that only tells a channel.
fn escalation_paths() -> Value {
    let first_level = json!({
        "id": "node-level-1", "type": "level",
        "level": {
            "ack_mode": "all", "time_to_ack_seconds": 300,
            "targets": [{ "id": PRIMARY, "type": "schedule", "schedule_mode": "currently_on_call", "urgency": "high" }]
        }
    });
    let then_level = json!({
        "id": "node-level-2", "type": "level",
        "level": {
            "ack_mode": "all", "time_to_ack_seconds": 900,
            "round_robin_config": { "enabled": true, "rotate_after_seconds": 60 },
            "targets": [
                { "id": RORY, "type": "user", "urgency": "high" },
                { "id": SUPPORT, "type": "schedule", "schedule_mode": "all_users", "urgency": "low" }
            ]
        }
    });
    let else_level = json!({
        "id": "node-level-else", "type": "level",
        "level": { "ack_mode": "all", "time_to_ack_seconds": 900, "targets": [{ "id": MARTHA, "type": "user", "urgency": "low" }] }
    });
    let branch = json!({
        "id": "node-branch", "type": "if_else",
        "if_else": {
            "conditions": [{
                "operation": { "label": "is one of", "value": "one_of" },
                "param_bindings": [],
                "subject": { "label": "Alert priority", "reference": "alert.priority" }
            }],
            "then_path": [then_level],
            "else_path": [else_level]
        }
    });
    let urgent_path = json!([
        first_level,
        { "id": "node-delay", "type": "delay", "delay": { "delay_seconds": 120 } },
        {
            "id": "node-channel", "type": "notify_channel",
            "notify_channel": { "targets": [{ "id": "C0123", "type": "slack_channel", "urgency": "high" }], "time_to_ack_seconds": 60 }
        },
        branch,
        { "id": "node-repeat", "type": "repeat", "repeat": { "repeat_times": 3, "to_node": "node-level-1" } }
    ]);
    json!([
        {
            "id": URGENT, "name": "Urgent Support", "kind": "standalone", "team_ids": [PLATFORM],
            "path": urgent_path,
            "repeat_config": { "repeat_after_seconds": 1800, "delay_repeat_on_activity": false },
            "working_hours": []
        },
        {
            "id": TEMPLATED, "name": "From a template", "kind": "templated", "team_ids": [],
            "template_id": "01FCNDV6P870EA6S7TK1DSYTPL", "param_bindings": {}, "path": []
        },
        {
            "id": CHANNEL_ONLY, "name": "Tell the channel", "kind": "standalone", "team_ids": [],
            "path": [{
                "id": "only-channel", "type": "notify_channel",
                "notify_channel": { "targets": [{ "id": "C0999", "type": "slack_channel", "urgency": "low" }] }
            }]
        }
    ])
}

/// incident.io's default severities, not in rank order, and one the
/// organisation added above them.
fn severities() -> Value {
    json!({ "severities": [
        { "id": SEV_MINOR, "name": "Minor", "description": "Issues with **low impact**.", "rank": 1 },
        { "id": SEV_CRITICAL, "name": "Critical", "description": "Issues causing **very high impact**.", "rank": 3 },
        { "id": SEV_MAJOR, "name": "Major", "description": "Issues with **significant impact**.", "rank": 2 },
        { "id": SEV_CATASTROPHIC, "name": "Catastrophic", "description": "Issues that stop the business.", "rank": 4 }
    ] })
}

fn status(id: &str, name: &str, category: &str, rank: u32) -> Value {
    let description = format!("{name} incidents");
    json!({ "id": id, "name": name, "category": category, "rank": rank, "description": description })
}

fn statuses() -> Value {
    json!({ "incident_statuses": [
        status(CLOSED, "Closed", "closed", 5),
        status(TRIAGE, "Triage", "triage", 1),
        status(INVESTIGATING, "Investigating", "live", 2),
        status(FIXING, "Fixing", "live", 3),
        status(POST_INCIDENT, "Post-incident", "learning", 4),
        status(DECLINED, "Declined", "declined", 6)
    ] })
}

fn roles() -> Value {
    json!({ "incident_roles": [
        {
            "id": LEAD, "name": "Incident Lead", "role_type": "lead", "shortform": "lead",
            "description": "The person currently coordinating the incident",
            "instructions": "Take point on the incident"
        },
        {
            "id": REPORTER, "name": "Reporter", "role_type": "reporter", "shortform": "",
            "description": "The person who reported the incident", "instructions": ""
        },
        {
            "id": COMMS, "name": "Communications Lead", "role_type": "custom", "shortform": "comms",
            "description": "", "instructions": "Keep customers informed"
        }
    ] })
}

fn custom_field(id: &str, name: &str, field_type: &str) -> Value {
    let description = format!("{name} of the incident");
    json!({ "id": id, "name": name, "description": description, "field_type": field_type })
}

fn custom_fields() -> Value {
    let mut affected_team = custom_field(TEAM_FIELD, "Affected Team", "single_select");
    if let Some(record) = affected_team.as_object_mut() {
        record.insert("catalog_type_id".into(), json!(TEAM_TYPE));
    }
    json!({ "custom_fields": [
        custom_field(AFFECTED_AREA, "Affected Area", "single_select"),
        custom_field(CUSTOMERS, "Customers Affected", "multi_select"),
        custom_field(TICKET, "Ticket", "link"),
        custom_field(IMPACT, "Users Impacted", "numeric"),
        affected_team
    ] })
}

fn catalog_type(id: &str, name: &str, category: &str) -> Value {
    json!({ "id": id, "name": name, "categories": [category], "is_editable": true, "ranked": false })
}

fn not_found() -> Answer {
    (
        404,
        json!({
            "type": "not_found_error", "status": 404, "request_id": "2T1p0e3j",
            "errors": [{ "code": "not_found", "message": "Not found" }]
        }),
    )
}

fn incident_io(path: &str, query: &HashMap<String, String>) -> Answer {
    let asked = |name: &str| query.get(name).map(String::as_str);
    match path {
        "/v1/identity" => (
            200,
            json!({ "identity": {
                "name": "OneUptime import",
                "dashboard_url": "https://app.incident.io/acme",
                "roles": ["viewer", "schedules_reader", "on_call_viewer", "catalog_viewer"]
            } }),
        ),
        // Two pages: the first names its last person as the next page's cursor.
        "/v2/users" => match asked("after") {
            None => (
                200,
                page(
                    query,
                    "users",
                    json!([
                        user(LISA, "Lisa Karlin Curtis", "lisa@incident.io", true),
                        user(MARTHA, "Martha Lambert", "MARTHA@incident.io", true)
                    ]),
                    Some(MARTHA),
                ),
            ),
            Some(MARTHA) => (
                200,
                page(
                    query,
                    "users",
                    json!([
                        user(RORY, "Rory Bain", "rory@incident.io", true),
                        user(DAN, "Dan Gone", "dan@incident.io", false)
                    ]),
                    None,
                ),
            ),
            Some(_) => not_found(),
        },
        "/v3/teams" => (
            200,
            page(
                query,
                "teams",
                json!([{
                    "id": PLATFORM, "name": "Platform",
                    "members": [
                        { "id": LISA, "name": "Lisa Karlin Curtis", "email": "lisa@incident.io" },
                        { "id": RORY, "name": "Rory Bain", "email": "rory@incident.io" },
                        { "id": "01UNKNOWNUSER000000000000", "name": "Someone", "email": "x@y.z" }
                    ]
                }]),
                None,
            ),
        ),
        "/v2/schedules" => (200, page(query, "schedules", schedules(), None)),
        "/v2/escalation_paths" => (
            200,
            page(query, "escalation_paths", escalation_paths(), None),
        ),
        "/v1/severities" => (200, severities()),
        "/v1/incident_statuses" => (200, statuses()),
        "/v2/incident_roles" => (200, roles()),
        "/v2/custom_fields" => (200, custom_fields()),
        "/v1/custom_field_options" => match asked("custom_field_id") {
            Some(AFFECTED_AREA) => (
                200,
                page(
                    query,
                    "custom_field_options",
                    json!([
                        { "id": "01OPT00000000000000000000B", "custom_field_id": AFFECTED_AREA, "value": "Billing", "sort_key": 20 },
                        { "id": "01OPT00000000000000000000A", "custom_field_id": AFFECTED_AREA, "value": "Product", "sort_key": 10 }
                    ]),
                    None,
                ),
            ),
            Some(CUSTOMERS) => (
                200,
                page(
                    query,
                    "custom_field_options",
                    json!([{ "id": "01OPT00000000000000000000C", "custom_field_id": CUSTOMERS, "value": "Acme", "sort_key": 1 }]),
                    None,
                ),
            ),
            _ => not_found(),
        },
        "/v3/catalog_types" => (
            200,
            json!({ "catalog_types": [
                catalog_type(SERVICE_TYPE, "Service", "service"),
                catalog_type(TEAM_TYPE, "Team", "team")
            ] }),
        ),
        "/v3/catalog_entries" if asked("catalog_type_id") == Some(SERVICE_TYPE) => (
            200,
            page(
                query,
                "catalog_entries",
                json!([
                    { "id": API_SERVICE, "catalog_type_id": SERVICE_TYPE, "name": "API", "aliases": [] },
                    { "id": WEB_APP_SERVICE, "catalog_type_id": SERVICE_TYPE, "name": "Web app", "aliases": [] },
                    {
                        "id": LEGACY_SERVICE, "catalog_type_id": SERVICE_TYPE, "name": "Legacy", "aliases": [],
                        "archived_at": "2023-01-01T00:00:00Z"
                    }
                ]),
                None,
            ),
        ),
        _ => not_found(),
    }
}

fn key(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

/// The one layer of `schedule`: its name, its rotation, its restriction, and
/// the users on it in their turns.
async fn only_layer(
    project: &Project,
    schedule: &str,
) -> TestResult<(String, Value, Value, Vec<String>)> {
    let layer = sqlx::query(
        r#"SELECT "_id"::text AS id, "name", "rotation", "restrictionTimes"
             FROM "OnCallDutyPolicyScheduleLayer"
            WHERE "onCallDutyPolicyScheduleId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(schedule)
    .fetch_one(&project.pool)
    .await?;
    let id: String = layer.try_get("id")?;
    let users: Vec<String> = sqlx::query_scalar(
        r#"SELECT "userId"::text FROM "OnCallDutyPolicyScheduleLayerUser"
            WHERE "onCallDutyPolicyScheduleLayerId" = $1::uuid ORDER BY "order""#,
    )
    .bind(&id)
    .fetch_all(&project.pool)
    .await?;
    let name: String = layer.try_get("name")?;
    let rotation: Value = layer.try_get("rotation")?;
    let restriction: Value = layer.try_get("restrictionTimes")?;
    Ok((name, rotation, restriction, users))
}

#[tokio::test]
async fn an_incident_io_organisation_is_read_page_by_page_and_imported_with_its_rotas_paths_and_incident_settings(
) -> TestResult {
    let Some(project) = project().await? else {
        return Ok(());
    };
    let (transport, seen) = serve(INCIDENT_IO_HOST, AUTHORIZATION, incident_io).await?;
    let (run_id, preview) = project
        .read(
            transport.clone(),
            json!({ "source": "IncidentIo", "apiKey": KEY }),
        )
        .await?;

    // Every page was read, through the cursor the page before gave; the
    // escalation paths 25 at a time, the most the API allows.
    let requests = seen.lock().map_err(|_| "the requests")?.clone();
    for (path, query) in [
        ("/v2/users", format!("after={MARTHA}")),
        ("/v2/escalation_paths", "page_size=25".to_string()),
        (
            "/v3/catalog_entries",
            format!("catalog_type_id={SERVICE_TYPE}"),
        ),
        (
            "/v1/custom_field_options",
            format!("custom_field_id={AFFECTED_AREA}"),
        ),
        (
            "/v1/custom_field_options",
            format!("custom_field_id={CUSTOMERS}"),
        ),
    ] {
        assert!(
            requests
                .iter()
                .any(|uri| uri.starts_with(path) && uri.contains(&query)),
            "{path}?{query}: {requests:?}"
        );
    }

    // The preview.
    assert_eq!(preview["run"]["accountName"], "acme");
    assert_eq!(preview["plan"]["notes"], json!([]), "every list was read");
    let items = &preview["plan"]["items"];
    for person in [LISA, MARTHA, RORY] {
        let person_key = key("Person", person);
        assert_eq!(
            item(items, &person_key)?["action"],
            "Invite",
            "{person_key}"
        );
        assert_eq!(
            item(items, &person_key)?["isSelectedByDefault"],
            true,
            "{person_key}"
        );
    }
    assert_eq!(
        item(items, &key("Person", DAN))?["reason"]["code"],
        "PersonDeactivated"
    );
    assert_eq!(
        item(items, &key("Team", PLATFORM))?["summary"]["memberCount"],
        2
    );
    let primary_item = item(items, &key("OnCallSchedule", PRIMARY))?;
    assert_eq!(primary_item["action"], "Create");
    assert_eq!(primary_item["summary"]["layerCount"], 2);
    // Two people on call at once: two schedules, each paged where the one was.
    assert_eq!(primary_item["summary"]["scheduleCount"], 2);
    assert_eq!(primary_item["summary"]["timezone"], "Europe/London");
    let primary_notes = primary_item["notes"]
        .as_array()
        .ok_or("the schedule's notes")?;
    for expected in [
        json!({ "code": "RotationLayers", "values": { "rotation": "Primary rota", "count": 2 } }),
        json!({ "code": "RotationScheduledChange", "values": { "rotation": "Primary rota", "date": "2099-01-01T09:00:00.000Z" } }),
        json!({ "code": "ScheduleSplit", "values": { "count": 2 } }),
    ] {
        assert!(
            primary_notes.contains(&expected),
            "{expected}: {primary_notes:?}"
        );
    }
    let support_item = item(items, &key("OnCallSchedule", SUPPORT))?;
    assert_eq!(support_item["summary"]["layerCount"], 1);
    assert_eq!(support_item["summary"]["timezone"], "America/New_York");
    let urgent_item = item(items, &key("OnCallPolicy", URGENT))?;
    assert_eq!(urgent_item["action"], "Create");
    assert_eq!(urgent_item["summary"]["levelCount"], 2);
    assert_eq!(urgent_item["summary"]["repeatTimes"], 3);
    assert_eq!(
        urgent_item["notes"],
        json!([
            { "code": "PolicyChannelStep" },
            { "code": "PolicyBranch", "values": { "condition": "Alert priority" } },
            { "code": "PolicyRoundRobin" }
        ])
    );
    assert_eq!(
        item(items, &key("OnCallPolicy", TEMPLATED))?["reason"]["code"],
        "PolicyTemplated"
    );
    assert_eq!(
        item(items, &key("OnCallPolicy", CHANNEL_ONLY))?["reason"]["code"],
        "NothingToPage"
    );
    // incident.io's severities are OneUptime's own by another name; the one
    // the organisation added is made.
    assert_eq!(
        item(items, &key("IncidentSeverity", SEV_CRITICAL))?["reason"],
        json!({ "code": "NameExists", "values": { "name": "Critical Incident" } })
    );
    assert_eq!(
        item(items, &key("IncidentSeverity", SEV_CATASTROPHIC))?["action"],
        "Create"
    );
    // Triage is where OneUptime starts an incident, Closed where it ends one.
    assert_eq!(
        item(items, &key("IncidentState", TRIAGE))?["reason"],
        json!({ "code": "StateMatchedToCreated", "values": { "state": "Identified" } })
    );
    assert_eq!(
        item(items, &key("IncidentState", CLOSED))?["reason"],
        json!({ "code": "StateMatchedToResolved", "values": { "state": "Resolved" } })
    );
    assert_eq!(
        item(items, &key("IncidentState", POST_INCIDENT))?["reason"],
        json!({ "code": "StateNotNeeded", "values": { "category": "learning" } })
    );
    assert_eq!(
        item(items, &key("IncidentRole", LEAD))?["reason"],
        json!({ "code": "RoleMatchedToPrimary", "values": { "role": "Incident Commander" } })
    );
    assert_eq!(
        item(items, &key("IncidentRole", REPORTER))?["reason"]["code"],
        "RoleReporter"
    );
    let affected_item = item(items, &key("IncidentCustomField", AFFECTED_AREA))?;
    assert_eq!(affected_item["summary"]["fieldType"], "Dropdown");
    assert_eq!(affected_item["summary"]["optionCount"], 2);
    assert_eq!(
        item(items, &key("IncidentCustomField", TEAM_FIELD))?["reason"]["code"],
        "CustomFieldFromCatalog"
    );
    assert!(
        item(items, &key("Service", LEGACY_SERVICE)).is_err(),
        "an archived catalog entry is not read"
    );

    // The import, of what the preview ticks, and what each became.
    let report = project.import(transport, &run_id, &preview).await?;
    let outcomes = [
        (key("Person", LISA), "Invited"),
        (key("Person", MARTHA), "Invited"),
        (key("Person", RORY), "Invited"),
        (key("Person", DAN), "Skipped"),
        (key("Team", PLATFORM), "Created"),
        (key("Service", API_SERVICE), "Created"),
        (key("Service", WEB_APP_SERVICE), "Created"),
        (key("IncidentSeverity", SEV_CATASTROPHIC), "Created"),
        (key("IncidentSeverity", SEV_CRITICAL), "Matched"),
        (key("IncidentSeverity", SEV_MAJOR), "Matched"),
        (key("IncidentSeverity", SEV_MINOR), "Matched"),
        (key("IncidentState", TRIAGE), "Matched"),
        (key("IncidentState", INVESTIGATING), "Created"),
        (key("IncidentState", FIXING), "Created"),
        (key("IncidentState", POST_INCIDENT), "Skipped"),
        (key("IncidentState", CLOSED), "Matched"),
        (key("IncidentState", DECLINED), "Skipped"),
        (key("IncidentRole", LEAD), "Matched"),
        (key("IncidentRole", REPORTER), "Skipped"),
        (key("IncidentRole", COMMS), "Created"),
        (key("IncidentCustomField", AFFECTED_AREA), "Created"),
        (key("IncidentCustomField", CUSTOMERS), "Created"),
        (key("IncidentCustomField", TICKET), "Created"),
        (key("IncidentCustomField", IMPACT), "Created"),
        (key("IncidentCustomField", TEAM_FIELD), "Skipped"),
        (key("OnCallSchedule", PRIMARY), "Created"),
        (key("OnCallSchedule", SUPPORT), "Created"),
        (key("OnCallPolicy", URGENT), "Created"),
        (key("OnCallPolicy", TEMPLATED), "Skipped"),
        (key("OnCallPolicy", CHANNEL_ONLY), "Skipped"),
    ];
    for (item_key, outcome) in &outcomes {
        assert_eq!(
            outcome_of(&report, item_key)?,
            *outcome,
            "{item_key}: {report}"
        );
    }

    // People: invited to the members team; someone deactivated is not.
    let lisa = project.user_id("lisa@incident.io").await?;
    let martha = project.user_id("martha@incident.io").await?;
    let rory = project.user_id("rory@incident.io").await?;
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "User" WHERE "email" = $1"#,
                &["dan@incident.io"]
            )
            .await?,
        0,
        "someone deactivated is not invited"
    );
    let invite_team = preview["plan"]["defaultInviteTeamId"]
        .as_str()
        .ok_or("an invite team")?
        .to_string();
    for user in [&lisa, &martha, &rory] {
        assert_eq!(
            project
                .count(r#"SELECT COUNT(*) FROM "TeamMember" WHERE "teamId" = $1::uuid AND "userId" = $2::uuid"#, &[&invite_team, user])
                .await?,
            1,
            "invited to the members team"
        );
    }

    // The team, with its members.
    let team = project.id_of("Team", "Platform").await?;
    for (user, members) in [(&lisa, 1), (&rory, 1), (&martha, 0)] {
        assert_eq!(
            project
                .count(r#"SELECT COUNT(*) FROM "TeamMember" WHERE "teamId" = $1::uuid AND "userId" = $2::uuid"#, &[&team, user])
                .await?,
            members,
            "on the team"
        );
    }

    // Primary On-call became two schedules, a layer each, the people of each
    // in the turns they take; Support is on call in business hours.
    let primary = project
        .id_of("OnCallDutyPolicySchedule", "Primary On-call")
        .await?;
    let secondary = project
        .id_of(
            "OnCallDutyPolicySchedule",
            "Primary On-call (Primary rota (Secondary))",
        )
        .await?;
    let support = project.id_of("OnCallDutyPolicySchedule", "Support").await?;
    assert_eq!(
        item(&report["items"], &key("OnCallSchedule", PRIMARY))?["recordIds"],
        json!([primary, secondary])
    );
    for (schedule, timezone) in [
        (&primary, "Europe/London"),
        (&secondary, "Europe/London"),
        (&support, "America/New_York"),
    ] {
        let stored: Option<String> = sqlx::query_scalar(
            r#"SELECT "timezone" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1::uuid"#,
        )
        .bind(schedule)
        .fetch_one(&project.pool)
        .await?;
        assert_eq!(stored.as_deref(), Some(timezone));
        assert_eq!(
            project
                .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyScheduleLayer" WHERE "onCallDutyPolicyScheduleId" = $1::uuid AND "deletedAt" IS NULL"#, &[schedule])
                .await?,
            1,
            "one layer each"
        );
    }
    let (name, rotation, restriction, users) = only_layer(&project, &primary).await?;
    assert_eq!(name, "Primary rota (Primary)");
    assert_eq!(rotation["value"]["intervalType"], "Week", "{rotation}");
    assert_eq!(
        restriction["value"]["restrictionType"], "None",
        "{restriction}"
    );
    // Turn by turn: Lisa and Martha, Rory and Lisa, Martha and Rory.
    assert_eq!(users, vec![lisa.clone(), rory.clone(), martha.clone()]);
    let (name, rotation, _, users) = only_layer(&project, &secondary).await?;
    assert_eq!(name, "Primary rota (Secondary)");
    assert_eq!(rotation["value"]["intervalType"], "Week", "{rotation}");
    assert_eq!(users, vec![martha.clone(), lisa.clone(), rory.clone()]);
    let (name, rotation, restriction, users) = only_layer(&project, &support).await?;
    assert_eq!(name, "Business hours");
    assert_eq!(rotation["value"]["intervalType"], "Day", "{rotation}");
    assert_eq!(
        restriction["value"]["restrictionType"], "Weekly",
        "{restriction}"
    );
    assert_eq!(
        restriction["value"]["weeklyRestrictionTimes"]
            .as_array()
            .map(Vec::len),
        Some(5),
        "{restriction}"
    );
    assert_eq!(
        users,
        vec![martha.clone()],
        "someone not invited is left out"
    );
    let support_notes = item(&report["items"], &key("OnCallSchedule", SUPPORT))?["notes"].clone();
    assert!(
        support_notes.as_array().is_some_and(|notes| notes.contains(
            &json!({ "code": "PersonLeftOut", "values": { "name": "dan@incident.io" } })
        )),
        "{support_notes}"
    );
    for schedule in [&primary, &secondary] {
        assert_eq!(
            project
                .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyScheduleOwnerTeam" WHERE "onCallDutyPolicyScheduleId" = $1::uuid AND "teamId" = $2::uuid"#, &[schedule, &team])
                .await?,
            1,
            "owned by the team"
        );
    }

    // Urgent Support: its levels as escalation rules, whom each pages, its repeats.
    let policy = project.id_of("OnCallDutyPolicy", "Urgent Support").await?;
    let repeat = sqlx::query(r#"SELECT "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes" FROM "OnCallDutyPolicy" WHERE "_id" = $1::uuid"#)
        .bind(&policy)
        .fetch_one(&project.pool)
        .await?;
    assert_eq!(repeat.try_get::<Option<bool>, _>(0)?, Some(true));
    assert_eq!(repeat.try_get::<Option<i32>, _>(1)?, Some(3));
    let rules = sqlx::query(
        r#"SELECT "_id"::text AS id, "escalateAfterInMinutes" FROM "OnCallDutyPolicyEscalationRule"
            WHERE "onCallDutyPolicyId" = $1::uuid ORDER BY "order""#,
    )
    .bind(&policy)
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(rules.len(), 2);
    // Five minutes to acknowledge, and the two-minute delay after it.
    assert_eq!(
        rules[0].try_get::<Option<i32>, _>("escalateAfterInMinutes")?,
        Some(7)
    );
    assert_eq!(
        rules[1].try_get::<Option<i32>, _>("escalateAfterInMinutes")?,
        Some(15)
    );
    let first_rule: String = rules[0].try_get("id")?;
    let second_rule: String = rules[1].try_get("id")?;
    for schedule in [&primary, &secondary] {
        assert_eq!(
            project
                .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleSchedule" WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid AND "onCallDutyPolicyScheduleId" = $2::uuid"#, &[&first_rule, schedule])
                .await?,
            1,
            "the first rule pages whoever is on call in Primary, in both its schedules"
        );
    }
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleUser" WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid"#, &[&first_rule])
            .await?,
        0
    );
    // The branch's level: Rory, and everyone in Support but Dan, not invited.
    for user in [&rory, &martha] {
        assert_eq!(
            project
                .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleUser" WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid AND "userId" = $2::uuid"#, &[&second_rule, user])
                .await?,
            1,
            "the second rule pages Rory and Martha"
        );
    }
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleUser" WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid"#, &[&second_rule])
            .await?,
        2
    );
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleSchedule" WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid"#, &[&second_rule])
            .await?,
        0,
        "everyone in Support is paged by name"
    );
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyOwnerTeam" WHERE "onCallDutyPolicyId" = $1::uuid AND "teamId" = $2::uuid"#, &[&policy, &team])
            .await?,
        1
    );
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicy" WHERE "projectId" = $1::uuid AND "name" IN ('From a template', 'Tell the channel')"#, &[&project.project_id])
            .await?,
        0,
        "a path that pages nobody is not made"
    );

    // The catalog's services, the archived one left out.
    for name in ["API", "Web app"] {
        project.id_of("Service", name).await?;
    }
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "Service" WHERE "projectId" = $1::uuid AND "name" = 'Legacy'"#, &[&project.project_id])
            .await?,
        0
    );

    // Severities: matched to the project's own, the new one made.
    let critical = project
        .id_of("IncidentSeverity", "Critical Incident")
        .await?;
    assert_eq!(
        item(&report["items"], &key("IncidentSeverity", SEV_CRITICAL))?["recordIds"],
        json!([critical])
    );
    let catastrophic = project
        .row("IncidentSeverity", "name", "Catastrophic")
        .await?;
    assert_eq!(
        catastrophic["description"],
        "Issues that stop the business."
    );
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "IncidentSeverity" WHERE "projectId" = $1::uuid AND "name" IN ('Critical', 'Major', 'Minor')"#, &[&project.project_id])
            .await?,
        0,
        "a severity matched is not made again"
    );

    // States: Triage and Closed are the project's own; the live ones are made.
    let identified = project.id_of("IncidentState", "Identified").await?;
    let resolved = project.id_of("IncidentState", "Resolved").await?;
    assert_eq!(
        item(&report["items"], &key("IncidentState", TRIAGE))?["recordIds"],
        json!([identified])
    );
    assert_eq!(
        item(&report["items"], &key("IncidentState", CLOSED))?["recordIds"],
        json!([resolved])
    );
    for (name, description) in [
        ("Investigating", "Investigating incidents"),
        ("Fixing", "Fixing incidents"),
    ] {
        let state = project.row("IncidentState", "name", name).await?;
        assert_eq!(state["description"], description, "{name}");
        assert_eq!(state["isCreatedState"], false, "{name}");
        assert_eq!(state["isResolvedState"], false, "{name}");
    }
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "IncidentState" WHERE "projectId" = $1::uuid AND "name" IN ('Triage', 'Closed', 'Post-incident', 'Declined')"#, &[&project.project_id])
            .await?,
        0
    );

    // Roles: the lead is the project's primary role; a custom one is made
    // with its instructions as its description; the reporter is not made.
    let commander = project.id_of("IncidentRole", "Incident Commander").await?;
    assert_eq!(
        item(&report["items"], &key("IncidentRole", LEAD))?["recordIds"],
        json!([commander])
    );
    let comms = project
        .row("IncidentRole", "name", "Communications Lead")
        .await?;
    assert_eq!(comms["description"], "Keep customers informed");
    assert_eq!(comms["isPrimaryRole"], false);
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "IncidentRole" WHERE "projectId" = $1::uuid AND "name" IN ('Incident Lead', 'Reporter')"#, &[&project.project_id])
            .await?,
        0
    );

    // Custom fields, with OneUptime's types and a dropdown's options in their order.
    for (name, field_type) in [
        ("Affected Area", "Dropdown"),
        ("Customers Affected", "MultiSelectDropdown"),
        ("Ticket", "Text"),
        ("Users Impacted", "Number"),
    ] {
        let custom_field = project.row("IncidentCustomField", "name", name).await?;
        assert_eq!(custom_field["customFieldType"], field_type, "{name}");
    }
    assert_eq!(
        project
            .row("IncidentCustomField", "name", "Affected Area")
            .await?["dropdownOptions"],
        "Product\nBilling"
    );
    assert_eq!(
        project
            .row("IncidentCustomField", "name", "Customers Affected")
            .await?["dropdownOptions"],
        "Acme"
    );
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "IncidentCustomField" WHERE "projectId" = $1::uuid AND "name" = 'Affected Team'"#, &[&project.project_id])
            .await?,
        0,
        "a field whose choices are the catalog's is not made"
    );

    // Every record made is remembered, finished, against this run: three
    // people, the team, two services, a severity, two states, a role, four
    // fields, the three schedules Primary and Support became, and the policy.
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "ToolImportRecord" WHERE "toolImportRunId" = $1::uuid AND "isComplete" = true"#, &[&run_id])
            .await?,
        18
    );

    // Read again, what was made is there already, Primary as both its schedules.
    let (transport, _) = serve(INCIDENT_IO_HOST, AUTHORIZATION, incident_io).await?;
    let (_, again) = project
        .read(transport, json!({ "source": "IncidentIo", "apiKey": KEY }))
        .await?;
    let again_items = &again["plan"]["items"];
    let again_primary = item(again_items, &key("OnCallSchedule", PRIMARY))?;
    assert_eq!(again_primary["action"], "AlreadyImported");
    assert_eq!(again_primary["existingRecordId"], json!(primary));
    assert_eq!(again_primary["additionalRecordIds"], json!([secondary]));
    for already in [
        key("OnCallPolicy", URGENT),
        key("IncidentSeverity", SEV_CATASTROPHIC),
        key("IncidentCustomField", AFFECTED_AREA),
    ] {
        assert_eq!(
            item(again_items, &already)?["action"],
            "AlreadyImported",
            "{already}"
        );
    }
    assert_eq!(item(again_items, &key("Person", LISA))?["action"], "Match");
    assert_eq!(
        item(again_items, &key("IncidentSeverity", SEV_CRITICAL))?["action"],
        "Match"
    );
    Ok(())
}
