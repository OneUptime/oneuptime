//! A Grafana OnCall organisation as its HTTP API answers (Node's
//! `GrafanaOnCallFixtures`), in the shapes its API reference
//! (grafana.com/docs/oncall/latest/oncall-api-reference) and its public API
//! serializers document. Every list is page-numbered (`count`, `next`,
//! `previous`, `results`, `current_page_number`, `page_size`,
//! `total_pages`); a user lists the ids of their teams; a schedule is of type
//! web, calendar or ical and lists the ids of its rotations; a rotation (an
//! on-call shift) gives its times without a zone (in UTC for a web
//! schedule's, in the schedule's zone for a calendar schedule's) with its
//! recurrence, its groups of people (`rolling_users`) and its layer priority
//! (`level`); an escalation chain's steps are listed together, by position.
//!
//! The organisation, at Grafana Cloud's address
//! `https://oncall-prod-us-central-0.grafana.net/oncall`, has three people
//! (alice and bob on Platform, bob on Payments too, carol on no team).
//! Platform primary is a web schedule shown in Berlin: office hours on
//! weekdays (layer 2) over a weekly 24/7 rotation edited in March (layer 1)
//! over a pair of people on call together (layer 0), plus a one-off shift and
//! an override. Payments API is a calendar schedule in New York: a daily
//! 9-to-5 rotation that started from its second group and ends next year,
//! and a rotation that ended. Legacy calendar is an iCal schedule. Two
//! escalation chains hold every kind of step.

use crate::tool_import::adapters::fixture_api::{json, FixtureApi};
use serde_json::{json as value, Value};
use std::sync::Arc;

/// The OnCall API URL Grafana Cloud shows next to the token.
pub const GRAFANA_API_URL: &str = "https://oncall-prod-us-central-0.grafana.net/oncall";
/// Its host.
pub const GRAFANA_HOST: &str = "oncall-prod-us-central-0.grafana.net";
/// The OnCall API token.
pub const GRAFANA_TOKEN: &str = "4f7c2a9e1b8d3f6a0c5e7b9d2f4a6c8e";

/// alice, on Platform.
pub const ALICE_ID: &str = "U1ALICE00000A";
/// bob, on Platform and Payments.
pub const BOB_ID: &str = "U2BOB0000000B";
/// carol, on no team.
pub const CAROL_ID: &str = "U3CAROL00000C";

/// The Platform team.
pub const PLATFORM_TEAM_ID: &str = "TPLATFORM0001";
/// The Payments team.
pub const PAYMENTS_TEAM_ID: &str = "TPAYMENTS0002";

/// Platform primary, a web schedule.
pub const WEB_SCHEDULE_ID: &str = "SWEBPRIMARY01";
/// Payments API, a calendar schedule.
pub const CALENDAR_SCHEDULE_ID: &str = "SCALPAYMENTS2";
/// Legacy calendar, an iCal schedule.
pub const ICAL_SCHEDULE_ID: &str = "SICALLEGACY03";

/// Platform critical, an escalation chain.
pub const CRITICAL_CHAIN_ID: &str = "FCHAINCRIT001";
/// Low urgency, an escalation chain.
pub const LOW_CHAIN_ID: &str = "FCHAINLOW0002";

/// Page `current` of `total` of the list at `list`, holding `results`, as
/// Grafana OnCall answers it (`page` with its `page` and `totalPages`).
pub fn page_of(list: &str, results: Vec<Value>, current: usize, total: usize) -> Value {
    let base = format!("{GRAFANA_API_URL}/api/v1");
    let count = results.len();
    let next = if current < total {
        Value::String(format!("{base}/{list}/?page={}", current + 1))
    } else {
        Value::Null
    };
    let previous = if current > 1 {
        Value::String(format!("{base}/{list}/?page={}", current - 1))
    } else {
        Value::Null
    };
    value!({
        "count": count,
        "next": next,
        "previous": previous,
        "results": results,
        "page_size": 100,
        "current_page_number": current,
        "total_pages": total,
    })
}

/// The only page of the list at `list` (`page(list, results)`).
pub fn page(list: &str, results: Vec<Value>) -> Value {
    page_of(list, results, 1, 1)
}

fn user(id: &str, username: &str, email: &str, teams: &[&str]) -> Value {
    value!({
        "id": id,
        "grafana_id": 100 + id.len(),
        "email": email,
        "slack": [],
        "username": username,
        "role": "user",
        "is_phone_number_verified": true,
        "timezone": "Europe/Berlin",
        "teams": teams,
    })
}

/// The people the API lists (`GRAFANA_USERS`).
pub fn grafana_users() -> Vec<Value> {
    vec![
        user(ALICE_ID, "alice", "alice@example.com", &[PLATFORM_TEAM_ID]),
        user(
            BOB_ID,
            "bob",
            "Bob@Example.com",
            &[PLATFORM_TEAM_ID, PAYMENTS_TEAM_ID],
        ),
        user(CAROL_ID, "carol", "carol@example.com", &[]),
    ]
}

fn grafana_teams() -> Vec<Value> {
    vec![
        value!({
            "id": PLATFORM_TEAM_ID,
            "grafana_id": 11,
            "name": "Platform",
            "email": "",
            "avatar_url": "/avatar/3f49c15916554246daa714b9bd0ee398",
        }),
        value!({
            "id": PAYMENTS_TEAM_ID,
            "grafana_id": 12,
            "name": "Payments",
            "email": "payments@example.com",
            "avatar_url": "/avatar/1a2b3c",
        }),
    ]
}

fn grafana_schedules() -> Vec<Value> {
    let slack = value!({ "channel_id": null, "user_group_id": null });
    vec![
        value!({
            "id": WEB_SCHEDULE_ID,
            "team_id": PLATFORM_TEAM_ID,
            "name": "Platform primary",
            "type": "web",
            "time_zone": "Europe/Berlin",
            "slack": slack,
            "on_call_now": [ALICE_ID],
            "shifts": ["OOFFICE00001", "ONIGHTS00002", "OPAIR0000003", "OONEOFF00004"],
        }),
        value!({
            "id": CALENDAR_SCHEDULE_ID,
            "team_id": PAYMENTS_TEAM_ID,
            "name": "Payments API",
            "type": "calendar",
            "time_zone": "America/New_York",
            "slack": slack,
            "on_call_now": [CAROL_ID],
            "shifts": ["OCALDAILY005", "OCALOLD00006"],
            "ical_url_overrides": null,
            "enable_web_overrides": false,
        }),
        value!({
            "id": ICAL_SCHEDULE_ID,
            "team_id": null,
            "name": "Legacy calendar",
            "type": "ical",
            "ical_url_primary": "https://calendar.example.com/oncall.ics",
            "ical_url_overrides": null,
            "slack": slack,
            "on_call_now": [],
        }),
    ]
}

/// A rotation as the API lists one: `data` over the fields every rotation has.
fn rotation(data: Value) -> Value {
    let mut shift = value!({
        "team_id": null,
        "schedule": null,
        "time_zone": null,
        "level": 0,
        "duration": 86400,
    });
    if let (Some(fields), Value::Object(given)) = (shift.as_object_mut(), data) {
        for (key, item) in given {
            fields.insert(key, item);
        }
    }
    shift
}

fn grafana_shifts() -> Vec<Value> {
    vec![
        // Layer 2: weekday office hours, 08:00-16:00 UTC, a week each.
        rotation(value!({
            "id": "OOFFICE00001",
            "schedule": WEB_SCHEDULE_ID,
            "name": "Office hours",
            "type": "rolling_users",
            "level": 2,
            "start": "2026-01-05T08:00:00",
            "rotation_start": "2026-01-05T08:00:00",
            "duration": 28800,
            "frequency": "weekly",
            "interval": 1,
            "until": null,
            "week_start": "MO",
            "by_day": ["MO", "TU", "WE", "TH", "FR"],
            "by_month": null,
            "by_monthday": null,
            "rolling_users": [[CAROL_ID], [ALICE_ID]],
            "start_rotation_from_user_index": 0,
        })),
        // Layer 1: a weekly 24/7 rotation whose rotation was edited on March 4.
        rotation(value!({
            "id": "ONIGHTS00002",
            "schedule": WEB_SCHEDULE_ID,
            "name": "Night and weekend",
            "type": "rolling_users",
            "level": 1,
            "start": "2026-01-05T08:00:00",
            "rotation_start": "2026-03-04T12:00:00",
            "duration": 604800,
            "frequency": "weekly",
            "interval": 1,
            "until": null,
            "week_start": "MO",
            "by_day": null,
            "by_month": null,
            "by_monthday": null,
            "rolling_users": [[ALICE_ID], [BOB_ID]],
            "start_rotation_from_user_index": 0,
        })),
        // Layer 0: alice and bob on call together, every day.
        rotation(value!({
            "id": "OPAIR0000003",
            "schedule": WEB_SCHEDULE_ID,
            "name": "Pair support",
            "type": "rolling_users",
            "level": 0,
            "start": "2026-01-05T00:00:00",
            "rotation_start": "2026-01-05T00:00:00",
            "duration": 86400,
            "frequency": "daily",
            "interval": 1,
            "until": null,
            "by_day": null,
            "by_month": null,
            "by_monthday": null,
            "rolling_users": [[ALICE_ID, BOB_ID]],
            "start_rotation_from_user_index": 0,
        })),
        rotation(value!({
            "id": "OONEOFF00004",
            "schedule": WEB_SCHEDULE_ID,
            "name": "Launch day",
            "type": "single_event",
            "level": 3,
            "start": "2026-10-20T06:00:00",
            "rotation_start": "2026-10-20T06:00:00",
            "duration": 43200,
            "users": [BOB_ID],
        })),
        // An override of the web schedule: never brought over.
        rotation(value!({
            "id": "OOVERRIDE007",
            "schedule": WEB_SCHEDULE_ID,
            "name": "Bob covers",
            "type": "override",
            "start": "2026-10-09T00:00:00",
            "rotation_start": "2026-10-09T00:00:00",
            "duration": 86400,
            "users": [BOB_ID],
        })),
        // The calendar schedule's: times in New York.
        rotation(value!({
            "id": "OCALDAILY005",
            "name": "Payments days",
            "type": "rolling_users",
            "team_id": PAYMENTS_TEAM_ID,
            "level": 0,
            "start": "2026-02-02T09:00:00",
            "rotation_start": "2026-02-02T09:00:00",
            "duration": 28800,
            "frequency": "daily",
            "interval": 1,
            "until": "2027-03-01T00:00:00",
            "by_day": null,
            "by_month": null,
            "by_monthday": null,
            "rolling_users": [[BOB_ID], [CAROL_ID]],
            "start_rotation_from_user_index": 1,
        })),
        rotation(value!({
            "id": "OCALOLD00006",
            "name": "Old rota",
            "type": "rolling_users",
            "level": 0,
            "start": "2025-01-06T09:00:00",
            "rotation_start": "2025-01-06T09:00:00",
            "duration": 604800,
            "frequency": "weekly",
            "interval": 1,
            "until": "2026-01-01T00:00:00",
            "week_start": "MO",
            "by_day": null,
            "by_month": null,
            "by_monthday": null,
            "rolling_users": [[BOB_ID]],
            "start_rotation_from_user_index": 0,
        })),
    ]
}

fn grafana_chains() -> Vec<Value> {
    vec![
        value!({ "id": CRITICAL_CHAIN_ID, "name": "Platform critical", "team_id": PLATFORM_TEAM_ID }),
        value!({ "id": LOW_CHAIN_ID, "name": "Low urgency", "team_id": null }),
    ]
}

/// A step of `chain` at `position`: `data` over its id, chain and position.
fn step(chain: &str, position: u32, data: Value) -> Value {
    let tail = chain.get(chain.len().saturating_sub(4)..).unwrap_or(chain);
    let mut record = value!({
        "id": format!("E{tail}{position}"),
        "escalation_chain_id": chain,
        "position": position,
    });
    if let (Some(fields), Value::Object(given)) = (record.as_object_mut(), data) {
        for (key, item) in given {
            fields.insert(key, item);
        }
    }
    record
}

/// Out of order on purpose: steps are read by position.
fn grafana_steps() -> Vec<Value> {
    vec![
        step(
            CRITICAL_CHAIN_ID,
            2,
            value!({ "type": "wait", "duration": 300 }),
        ),
        step(
            CRITICAL_CHAIN_ID,
            0,
            value!({
                "type": "notify_on_call_from_schedule",
                "important": false,
                "notify_on_call_from_schedule": WEB_SCHEDULE_ID,
            }),
        ),
        step(
            CRITICAL_CHAIN_ID,
            1,
            value!({ "type": "notify_persons", "important": true, "persons_to_notify": [BOB_ID] }),
        ),
        step(
            CRITICAL_CHAIN_ID,
            3,
            value!({
                "type": "notify_team_members",
                "important": false,
                "team_to_notify": PLATFORM_TEAM_ID,
            }),
        ),
        step(
            CRITICAL_CHAIN_ID,
            4,
            value!({ "type": "trigger_webhook", "action_to_trigger": "WHSTATUSBOT01" }),
        ),
        step(
            CRITICAL_CHAIN_ID,
            5,
            value!({ "type": "wait", "duration": 600 }),
        ),
        step(
            CRITICAL_CHAIN_ID,
            6,
            value!({
                "type": "notify_person_next_each_time",
                "important": false,
                "persons_to_notify_next_each_time": [ALICE_ID, CAROL_ID],
            }),
        ),
        step(
            CRITICAL_CHAIN_ID,
            7,
            value!({
                "type": "notify_if_time_from_to",
                "notify_if_time_from": "09:00:00Z",
                "notify_if_time_to": "18:00:00Z",
            }),
        ),
        step(
            CRITICAL_CHAIN_ID,
            8,
            value!({ "type": "repeat_escalation" }),
        ),
        // After the repeat: never runs.
        step(
            CRITICAL_CHAIN_ID,
            9,
            value!({ "type": "notify_whole_channel" }),
        ),
        step(LOW_CHAIN_ID, 0, value!({ "type": "wait", "duration": 120 })),
        step(
            LOW_CHAIN_ID,
            1,
            value!({
                "type": "notify_user_group",
                "important": false,
                "group_to_notify": "GSLACKGROUP01",
            }),
        ),
        step(
            LOW_CHAIN_ID,
            2,
            value!({ "type": "notify_persons", "important": false, "persons_to_notify": [CAROL_ID] }),
        ),
        step(LOW_CHAIN_ID, 3, value!({ "type": "resolve" })),
    ]
}

/// Grafana OnCall's refusal, as Django REST framework writes it.
pub fn grafana_error(detail: &str) -> Value {
    value!({ "detail": detail })
}

/// The whole organisation, answered under `base_path` (`grafanaOnCallApi`).
/// A test changes one route with [`FixtureApi::route`], which wins over these.
pub fn grafana_on_call_api(base_path: &str) -> Arc<FixtureApi> {
    let api = FixtureApi::new();
    api.route(
        &format!("{base_path}/api/v1/users/"),
        vec![json(page("users", grafana_users()))],
    )
    .route(
        &format!("{base_path}/api/v1/teams/"),
        vec![json(page("teams", grafana_teams()))],
    )
    .route(
        &format!("{base_path}/api/v1/schedules/"),
        vec![json(page("schedules", grafana_schedules()))],
    )
    .route(
        &format!("{base_path}/api/v1/on_call_shifts/"),
        vec![json(page("on_call_shifts", grafana_shifts()))],
    )
    .route(
        &format!("{base_path}/api/v1/escalation_chains/"),
        vec![json(page("escalation_chains", grafana_chains()))],
    )
    .route(
        &format!("{base_path}/api/v1/escalation_policies/"),
        vec![json(page("escalation_policies", grafana_steps()))],
    );
    api
}
