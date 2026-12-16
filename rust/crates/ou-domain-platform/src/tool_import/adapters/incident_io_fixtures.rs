//! An incident.io organisation as its public API answers it (`IncidentIoFixtures`).
//!
//! The answers are in the shapes of incident.io's OpenAPI definition
//! (<https://api.incident.io/v1/openapiV3.json>): lists wrap their records in
//! a named field (`users`, `schedules`, `escalation_paths`) beside
//! `pagination_meta` (`after`, `page_size`), and a page with no `after` is
//! the last. Ids are incident.io's ULIDs. Only the adapter's tests read it.
//!
//! The organisation: four people (one deactivated), one team, two schedules
//! (Primary, a rotation of two concurrent layers with a later version
//! scheduled; Support, business hours only), three escalation paths (one
//! built from a template), the default severities, statuses and roles, and
//! custom fields of every type.

use super::fixture_api::{json, FixtureApi};
use serde_json::{json as value, Map, Value};
use std::sync::Arc;

/// The key the organisation is read with.
pub const INCIDENT_IO_KEY: &str = "inc_live_7Hq2Vb9Xs4Lm1Pz8Rt6Yw3Nd5Kc0Ja";

/// Lisa.
pub const LISA_ID: &str = "01FCNDV6P870EA6S7TK1DSYDG0";
/// Martha, whose email incident.io gives in capitals.
pub const MARTHA_ID: &str = "01HPFH8T92MPGSQS5C1SPAF4V0";
/// Rory.
pub const RORY_ID: &str = "01HPFH8T92MPGSQS5C1SPAF4V1";
/// Dan, deactivated.
pub const DAN_ID: &str = "01HPFH8T92MPGSQS5C1SPAF4V2";

/// The Platform team.
pub const PLATFORM_TEAM_ID: &str = "01JPQA75EPNEES4479P16P4XAB";

/// The Primary On-call schedule.
pub const PRIMARY_SCHEDULE_ID: &str = "01G0J1EXE7AXZ2C93K61WBPYEH";
/// The Support schedule.
pub const SUPPORT_SCHEDULE_ID: &str = "01G0J1EXE7AXZ2C93K61WBPYEJ";
/// Primary's rotation (two versions).
pub const PRIMARY_ROTATION_ID: &str = "01G0J1EXE7AXZ2C93K61WBPYR1";
/// Support's rotation.
pub const SUPPORT_ROTATION_ID: &str = "01G0J1EXE7AXZ2C93K61WBPYR2";

/// Urgent Support: a level, a delay, a channel, a branch and a repeat.
pub const URGENT_PATH_ID: &str = "01FCNDV6P870EA6S7TK1DSYDP1";
/// A path built from a template.
pub const TEMPLATED_PATH_ID: &str = "01FCNDV6P870EA6S7TK1DSYDP2";
/// A path that only tells a channel.
pub const CHANNEL_ONLY_PATH_ID: &str = "01FCNDV6P870EA6S7TK1DSYDP3";

/// The catalog's Service type.
pub const SERVICE_TYPE_ID: &str = "01FCNDV6P870EA6S7TK1DSYCT1";
/// The catalog's Team type.
pub const TEAM_TYPE_ID: &str = "01FCNDV6P870EA6S7TK1DSYCT2";

/// Affected Area, a single select.
pub const AFFECTED_AREA_FIELD_ID: &str = "01H2FW182TAH0NHEVBY34SCAK1";
/// Customers Affected, a multi select.
pub const CUSTOMERS_FIELD_ID: &str = "01H2FW182TAH0NHEVBY34SCAK2";
/// Ticket, a link.
pub const TICKET_FIELD_ID: &str = "01H2FW182TAH0NHEVBY34SCAK3";
/// Users Impacted, a number.
pub const IMPACT_FIELD_ID: &str = "01H2FW182TAH0NHEVBY34SCAK4";
/// Affected Team, a single select whose choices are the catalog's teams.
pub const TEAM_FIELD_ID: &str = "01H2FW182TAH0NHEVBY34SCAK5";

/// `{ ...base, ...extra }`.
fn with(mut base: Value, extra: Value) -> Value {
    if let (Value::Object(map), Value::Object(more)) = (&mut base, extra) {
        map.extend(more);
    }
    base
}

/// `incidentIoUser`: someone as `GET /v2/users` lists them.
fn incident_io_user(id: &str, name: &str, email: &str, is_active: bool) -> Value {
    value!({
        "id": id,
        "name": name,
        "email": email,
        "is_active": is_active,
        "role": "responder",
        "base_role": {
            "id": "01FCNDV6P870EA6S7TK1DSYDG9",
            "name": "Responder",
            "slug": "responder",
            "description": "Can respond to incidents"
        },
        "custom_roles": [],
        "seats": { "on_call": "full_access", "response": "full_access" },
        "slack_user_id": "U02AYNF2XJM"
    })
}

/// `INCIDENT_IO_USERS`: the organisation's people.
pub fn incident_io_users() -> Vec<Value> {
    vec![
        incident_io_user(LISA_ID, "Lisa Karlin Curtis", "lisa@incident.io", true),
        incident_io_user(MARTHA_ID, "Martha Lambert", "MARTHA@incident.io", true),
        incident_io_user(RORY_ID, "Rory Bain", "rory@incident.io", true),
        incident_io_user(DAN_ID, "Dan Gone", "dan@incident.io", false),
    ]
}

fn rota_user(id: &str, name: &str, email: &str) -> Value {
    value!({ "id": id, "name": name, "email": email, "role": "responder" })
}

/// Primary's rotation as it is now: Lisa, Martha and Rory, two of them on
/// call at once, a week each.
fn primary_rotation_now() -> Value {
    value!({
        "id": PRIMARY_ROTATION_ID,
        "name": "Primary rota",
        "handover_start_at": "2024-05-06T09:00:00Z",
        "handovers": [{ "interval": 1, "interval_type": "weekly" }],
        "layers": [
            { "id": "primary", "name": "Primary" },
            { "id": "secondary", "name": "Secondary" }
        ],
        "users": [
            rota_user(LISA_ID, "Lisa Karlin Curtis", "lisa@incident.io"),
            rota_user(MARTHA_ID, "Martha Lambert", "martha@incident.io"),
            rota_user(RORY_ID, "Rory Bain", "rory@incident.io")
        ],
        "working_intervals": []
    })
}

/// Primary's rotation from 2099 on: Lisa alone, two weeks at a time.
fn primary_rotation_later() -> Value {
    value!({
        "id": PRIMARY_ROTATION_ID,
        "name": "Primary rota",
        "effective_from": "2099-01-01T09:00:00Z",
        "handover_start_at": "2024-05-06T09:00:00Z",
        "handovers": [{ "interval": 2, "interval_type": "weekly" }],
        "layers": [{ "id": "primary", "name": "Primary" }],
        "users": [rota_user(LISA_ID, "Lisa Karlin Curtis", "lisa@incident.io")],
        "working_intervals": []
    })
}

/// Support's rotation: Martha and Dan, in business hours on weekdays.
fn support_rotation() -> Value {
    let working_intervals: Vec<Value> = ["monday", "tuesday", "wednesday", "thursday", "friday"]
        .iter()
        .map(|weekday| value!({ "weekday": weekday, "start_time": "09:00", "end_time": "17:00" }))
        .collect();
    value!({
        "id": SUPPORT_ROTATION_ID,
        "name": "Business hours",
        "handover_start_at": "2024-05-06T14:00:00Z",
        "handovers": [
            { "interval": 1, "interval_type": "daily" },
            { "interval": 3, "interval_type": "daily" }
        ],
        "layers": [{ "id": "only", "name": "Layer 1" }],
        "users": [
            rota_user(MARTHA_ID, "Martha Lambert", "martha@incident.io"),
            rota_user(DAN_ID, "Dan Gone", "dan@incident.io")
        ],
        "working_intervals": working_intervals
    })
}

fn schedule(
    id: &str,
    name: &str,
    timezone: &str,
    team_ids: &[&str],
    rotations: Vec<Value>,
) -> Value {
    let permalink = format!("https://app.incident.io/acme/on-call/schedules/{id}");
    value!({
        "id": id,
        "name": name,
        "timezone": timezone,
        "team_ids": team_ids,
        "annotations": {},
        "created_at": "2024-08-17T13:28:57.801578Z",
        "updated_at": "2024-08-17T13:28:57.801578Z",
        "permalink": permalink,
        "config": { "rotations": rotations },
        "current_shifts": [],
        "next_shifts": []
    })
}

/// `INCIDENT_IO_SCHEDULES`: Primary On-call and Support.
pub fn incident_io_schedules() -> Vec<Value> {
    vec![
        schedule(
            PRIMARY_SCHEDULE_ID,
            "Primary On-call",
            "Europe/London",
            &[PLATFORM_TEAM_ID],
            vec![primary_rotation_now(), primary_rotation_later()],
        ),
        schedule(
            SUPPORT_SCHEDULE_ID,
            "Support",
            "America/New_York",
            &[],
            vec![support_rotation()],
        ),
    ]
}

/// `level`: a level node's level.
fn level(targets: Value, time_to_ack_seconds: u64, extra: Value) -> Value {
    with(
        value!({
            "ack_mode": "all",
            "targets": targets,
            "time_to_ack_seconds": time_to_ack_seconds
        }),
        extra,
    )
}

/// Urgent Support's branch: on the alert's priority, Rory and everyone in
/// Support, taking turns; else Martha.
fn urgent_branch() -> Value {
    let then_level = level(
        value!([
            { "id": RORY_ID, "type": "user", "urgency": "high" },
            {
                "id": SUPPORT_SCHEDULE_ID,
                "type": "schedule",
                "schedule_mode": "all_users",
                "urgency": "low"
            }
        ]),
        900,
        value!({ "round_robin_config": { "enabled": true, "rotate_after_seconds": 60 } }),
    );
    let else_level = level(
        value!([{ "id": MARTHA_ID, "type": "user", "urgency": "low" }]),
        900,
        value!({}),
    );
    value!({
        "id": "node-branch",
        "type": "if_else",
        "if_else": {
            "conditions": [{
                "operation": { "label": "is one of", "value": "one_of" },
                "param_bindings": [],
                "subject": { "label": "Alert priority", "reference": "alert.priority" }
            }],
            "then_path": [{ "id": "node-level-2", "type": "level", "level": then_level }],
            "else_path": [{ "id": "node-level-else", "type": "level", "level": else_level }]
        }
    })
}

/// Urgent Support's nodes: whoever is on call in Primary, a two-minute
/// delay, a channel, the branch, and three repeats from the start.
fn urgent_path() -> Vec<Value> {
    let first_level = level(
        value!([{
            "id": PRIMARY_SCHEDULE_ID,
            "type": "schedule",
            "schedule_mode": "currently_on_call",
            "urgency": "high"
        }]),
        300,
        value!({}),
    );
    vec![
        value!({ "id": "node-level-1", "type": "level", "level": first_level }),
        value!({ "id": "node-delay", "type": "delay", "delay": { "delay_seconds": 120 } }),
        value!({
            "id": "node-channel",
            "type": "notify_channel",
            "notify_channel": {
                "targets": [{ "id": "C0123", "type": "slack_channel", "urgency": "high" }],
                "time_to_ack_seconds": 60
            }
        }),
        urgent_branch(),
        value!({
            "id": "node-repeat",
            "type": "repeat",
            "repeat": { "repeat_times": 3, "to_node": "node-level-1" }
        }),
    ]
}

/// `INCIDENT_IO_ESCALATION_PATHS`: Urgent Support, one built from a
/// template, and one that only tells a channel.
pub fn incident_io_escalation_paths() -> Vec<Value> {
    vec![
        value!({
            "id": URGENT_PATH_ID,
            "name": "Urgent Support",
            "kind": "standalone",
            "team_ids": [PLATFORM_TEAM_ID],
            "path": urgent_path(),
            "repeat_config": { "repeat_after_seconds": 1800, "delay_repeat_on_activity": false },
            "working_hours": []
        }),
        value!({
            "id": TEMPLATED_PATH_ID,
            "name": "From a template",
            "kind": "templated",
            "team_ids": [],
            "template_id": "01FCNDV6P870EA6S7TK1DSYTPL",
            "param_bindings": {},
            "path": []
        }),
        value!({
            "id": CHANNEL_ONLY_PATH_ID,
            "name": "Tell the channel",
            "kind": "standalone",
            "team_ids": [],
            "path": [{
                "id": "only-channel",
                "type": "notify_channel",
                "notify_channel": {
                    "targets": [{ "id": "C0999", "type": "slack_channel", "urgency": "low" }]
                }
            }]
        }),
    ]
}

fn severity(id: &str, name: &str, description: &str, rank: u32) -> Value {
    value!({
        "id": id,
        "name": name,
        "description": description,
        "rank": rank,
        "created_at": "2021-08-17T13:28:57.801578Z",
        "updated_at": "2021-08-17T13:28:57.801578Z"
    })
}

/// `INCIDENT_IO_SEVERITIES`: incident.io's defaults, not in rank order.
pub fn incident_io_severities() -> Vec<Value> {
    vec![
        severity(
            "01FCNDV6P870EA6S7TK1DSYSE1",
            "Minor",
            "Issues with **low impact**.",
            1,
        ),
        severity(
            "01FCNDV6P870EA6S7TK1DSYSE3",
            "Critical",
            "Issues causing **very high impact**.",
            3,
        ),
        severity(
            "01FCNDV6P870EA6S7TK1DSYSE2",
            "Major",
            "Issues with **significant impact**.",
            2,
        ),
    ]
}

fn status(id: &str, name: &str, category: &str, rank: u32) -> Value {
    let description = format!("{name} incidents");
    value!({
        "id": id,
        "name": name,
        "category": category,
        "rank": rank,
        "description": description,
        "created_at": "2021-08-17T13:28:57.801578Z",
        "updated_at": "2021-08-17T13:28:57.801578Z"
    })
}

/// `INCIDENT_IO_STATUSES`: incident.io's defaults, not in rank order.
pub fn incident_io_statuses() -> Vec<Value> {
    vec![
        status("01FCNDV6P870EA6S7TK1DSYS05", "Closed", "closed", 5),
        status("01FCNDV6P870EA6S7TK1DSYS01", "Triage", "triage", 1),
        status("01FCNDV6P870EA6S7TK1DSYS02", "Investigating", "live", 2),
        status("01FCNDV6P870EA6S7TK1DSYS03", "Fixing", "live", 3),
        status("01FCNDV6P870EA6S7TK1DSYS04", "Post-incident", "learning", 4),
        status("01FCNDV6P870EA6S7TK1DSYS06", "Declined", "declined", 6),
    ]
}

fn role(
    id: &str,
    name: &str,
    description: &str,
    instructions: &str,
    role_type: &str,
    shortform: &str,
) -> Value {
    value!({
        "id": id,
        "name": name,
        "description": description,
        "instructions": instructions,
        "role_type": role_type,
        "shortform": shortform,
        "created_at": "2021-08-17T13:28:57.801578Z",
        "updated_at": "2021-08-17T13:28:57.801578Z"
    })
}

/// `INCIDENT_IO_ROLES`: the lead, the reporter, and one of the organisation's own.
pub fn incident_io_roles() -> Vec<Value> {
    vec![
        role(
            "01FCNDV6P870EA6S7TK1DSYRL1",
            "Incident Lead",
            "The person currently coordinating the incident",
            "Take point on the incident",
            "lead",
            "lead",
        ),
        role(
            "01FCNDV6P870EA6S7TK1DSYRL2",
            "Reporter",
            "The person who reported the incident",
            "",
            "reporter",
            "",
        ),
        role(
            "01FCNDV6P870EA6S7TK1DSYRL3",
            "Communications Lead",
            "",
            "Keep customers informed",
            "custom",
            "comms",
        ),
    ]
}

fn custom_field(id: &str, name: &str, field_type: &str, extra: Value) -> Value {
    let description = format!("{name} of the incident");
    with(
        value!({
            "id": id,
            "name": name,
            "description": description,
            "field_type": field_type,
            "created_at": "2021-08-17T13:28:57.801578Z",
            "updated_at": "2021-08-17T13:28:57.801578Z"
        }),
        extra,
    )
}

/// `INCIDENT_IO_CUSTOM_FIELDS`: one of every type, and one whose choices
/// are the catalog's teams.
pub fn incident_io_custom_fields() -> Vec<Value> {
    vec![
        custom_field(
            AFFECTED_AREA_FIELD_ID,
            "Affected Area",
            "single_select",
            value!({}),
        ),
        custom_field(
            CUSTOMERS_FIELD_ID,
            "Customers Affected",
            "multi_select",
            value!({}),
        ),
        custom_field(TICKET_FIELD_ID, "Ticket", "link", value!({})),
        custom_field(IMPACT_FIELD_ID, "Users Impacted", "numeric", value!({})),
        custom_field(
            TEAM_FIELD_ID,
            "Affected Team",
            "single_select",
            value!({ "catalog_type_id": TEAM_TYPE_ID }),
        ),
    ]
}

fn option(id: &str, field_id: &str, option_value: &str, sort_key: u32) -> Value {
    value!({
        "id": id,
        "custom_field_id": field_id,
        "value": option_value,
        "sort_key": sort_key
    })
}

fn catalog_type(id: &str, name: &str, categories: &[&str]) -> Value {
    let compact: String = name.split_whitespace().collect();
    let description = format!("{name} we run");
    let type_name = format!("Custom[\"{compact}\"]");
    let engine_resource_type = format!("CatalogEntry[\"{compact}\"]");
    value!({
        "id": id,
        "name": name,
        "description": description,
        "categories": categories,
        "color": "yellow",
        "icon": "box",
        "is_editable": true,
        "ranked": false,
        "schema": { "attributes": [], "version": 1 },
        "type_name": type_name,
        "engine_resource_type": engine_resource_type,
        "annotations": {},
        "created_at": "2021-08-17T13:28:57.801578Z",
        "updated_at": "2021-08-17T13:28:57.801578Z",
        "use_name_as_identifier": true
    })
}

fn catalog_entry(id: &str, type_id: &str, name: &str, archived_at: Option<&str>) -> Value {
    let entry = value!({
        "id": id,
        "catalog_type_id": type_id,
        "name": name,
        "aliases": [],
        "attribute_values": {},
        "rank": 0,
        "created_at": "2021-08-17T13:28:57.801578Z",
        "updated_at": "2021-08-17T13:28:57.801578Z"
    });
    match archived_at {
        Some(archived_at) => with(entry, value!({ "archived_at": archived_at })),
        None => entry,
    }
}

/// `page`: one page of a list named `field`, the last when there is no `after`.
pub fn page(field: &str, records: Vec<Value>, after: Option<&str>) -> Value {
    let mut meta = Map::new();
    meta.insert("page_size".to_string(), Value::from(25));
    if let Some(after) = after {
        meta.insert("after".to_string(), Value::from(after));
    }
    let mut body = Map::new();
    body.insert(field.to_string(), Value::Array(records));
    body.insert("pagination_meta".to_string(), Value::Object(meta));
    Value::Object(body)
}

/// `incidentIoApi`: the organisation's API, as `incidentIoRoutes` answers.
pub fn incident_io_api() -> Arc<FixtureApi> {
    let api = FixtureApi::new();
    api.route(
        "/v1/identity",
        vec![json(value!({
            "identity": {
                "name": "OneUptime import",
                "dashboard_url": "https://app.incident.io/acme",
                "roles": ["viewer", "schedules_reader", "on_call_viewer", "catalog_viewer"]
            }
        }))],
    )
    .route(
        "/v2/users",
        vec![json(page("users", incident_io_users(), None))],
    )
    .route(
        "/v3/teams",
        vec![json(page(
            "teams",
            vec![value!({
                "id": PLATFORM_TEAM_ID,
                "name": "Platform",
                "catalog_entry": { "id": "01FCNDV6P870EA6S7TK1DSYCE9", "name": "Platform" },
                "members": [
                    { "id": LISA_ID, "name": "Lisa Karlin Curtis", "email": "lisa@incident.io" },
                    { "id": RORY_ID, "name": "Rory Bain", "email": "rory@incident.io" },
                    { "id": "01UNKNOWNUSER000000000000", "name": "Someone", "email": "x@y.z" }
                ]
            })],
            None,
        ))],
    )
    .route(
        "/v2/schedules",
        vec![json(page("schedules", incident_io_schedules(), None))],
    )
    .route(
        "/v2/escalation_paths",
        vec![json(page(
            "escalation_paths",
            incident_io_escalation_paths(),
            None,
        ))],
    )
    .route(
        "/v1/severities",
        vec![json(value!({ "severities": incident_io_severities() }))],
    )
    .route(
        "/v1/incident_statuses",
        vec![json(
            value!({ "incident_statuses": incident_io_statuses() }),
        )],
    )
    .route(
        "/v2/incident_roles",
        vec![json(value!({ "incident_roles": incident_io_roles() }))],
    )
    .route(
        "/v2/custom_fields",
        vec![json(
            value!({ "custom_fields": incident_io_custom_fields() }),
        )],
    )
    .route_with_query(
        "/v1/custom_field_options",
        &[("custom_field_id", AFFECTED_AREA_FIELD_ID)],
        vec![json(page(
            "custom_field_options",
            vec![
                option(
                    "01OPT00000000000000000000B",
                    AFFECTED_AREA_FIELD_ID,
                    "Billing",
                    20,
                ),
                option(
                    "01OPT00000000000000000000A",
                    AFFECTED_AREA_FIELD_ID,
                    "Product",
                    10,
                ),
            ],
            None,
        ))],
    )
    .route_with_query(
        "/v1/custom_field_options",
        &[("custom_field_id", CUSTOMERS_FIELD_ID)],
        vec![json(page(
            "custom_field_options",
            vec![option(
                "01OPT00000000000000000000C",
                CUSTOMERS_FIELD_ID,
                "Acme",
                1,
            )],
            None,
        ))],
    )
    .route(
        "/v3/catalog_types",
        vec![json(value!({
            "catalog_types": [
                catalog_type(SERVICE_TYPE_ID, "Service", &["service"]),
                catalog_type(TEAM_TYPE_ID, "Team", &["team"])
            ]
        }))],
    )
    .route_with_query(
        "/v3/catalog_entries",
        &[("catalog_type_id", SERVICE_TYPE_ID)],
        vec![json(with(
            page(
                "catalog_entries",
                vec![
                    catalog_entry("01FCNDV6P870EA6S7TK1DSYCE1", SERVICE_TYPE_ID, "API", None),
                    catalog_entry(
                        "01FCNDV6P870EA6S7TK1DSYCE2",
                        SERVICE_TYPE_ID,
                        "Web app",
                        None,
                    ),
                    catalog_entry(
                        "01FCNDV6P870EA6S7TK1DSYCE3",
                        SERVICE_TYPE_ID,
                        "Legacy",
                        Some("2023-01-01T00:00:00Z"),
                    ),
                ],
                None,
            ),
            value!({ "catalog_type": catalog_type(SERVICE_TYPE_ID, "Service", &["service"]) }),
        ))],
    );
    api
}

/// `incidentIoError`: incident.io's error envelope.
pub fn incident_io_error(status: u16, message: &str) -> Value {
    let kind = if status == 401 {
        "authentication_error"
    } else {
        "invalid_request_error"
    };
    value!({
        "type": kind,
        "status": status,
        "request_id": "2T1p0e3j",
        "errors": [{ "code": "invalid", "message": message }]
    })
}
