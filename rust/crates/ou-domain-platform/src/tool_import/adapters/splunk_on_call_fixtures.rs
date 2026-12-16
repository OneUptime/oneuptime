//! A Splunk On-Call (VictorOps) organisation as its public API answers
//! (Node's `SplunkOnCallFixtures`), in the shapes its API documentation
//! (portal.victorops.com/public/api-docs, victorops-api-v1.yaml) gives:
//! people named by username; the team list a bare array of teams with their
//! slugs; a team's members and rotation ids under it; a team's rotations
//! with their shifts - members, start, `duration` in days, the days and
//! hours each is on call (`mask`, `mask2`, `mast3`), its time zone and who
//! is on call in it now; escalation policies listed with their team, each
//! read on its own for its steps.
//!
//! The organisation:
//!
//! - four people: alice, bob, carol, and dave without an email address;
//! - two teams: Platform (alice, bob) and Payments (bob, carol);
//! - Platform's rotation Primary: business hours on weekdays and after
//!   hours (weekday nights and the weekend), which never overlap; and its
//!   rotation Follow the sun: an Americas shift and a Sydney shift;
//! - Payments' rotation Payments 24/7: a two-weekly shift, and a shadow
//!   shift on call at the same time;
//! - two policies: Platform's (the rotation, then people and an email
//!   address, a webhook in the same step, then another policy and whoever
//!   is next) and Payments' (waits five minutes before its first step).

use super::fixture_api::{json, FixtureApi};
use serde_json::{json as value, Value};
use std::sync::Arc;

/// The API ID the tests read with.
pub const SPLUNK_API_ID: &str = "8f2a6c1e";
/// The API key the tests read with.
pub const SPLUNK_KEY: &str = "c4b8e1d2-7a3f-4e5b-9c6d-0f1a2b3c4d5e";

/// Platform's slug.
pub const PLATFORM_TEAM_SLUG: &str = "team-Plat4m0000000000";
/// Payments' slug.
pub const PAYMENTS_TEAM_SLUG: &str = "team-Paym3nts0000000";

/// Platform's rotation Primary.
pub const PRIMARY_ROTATION_SLUG: &str = "rtg-Pr1mary000000000";
/// Platform's rotation Follow the sun.
pub const SUN_ROTATION_SLUG: &str = "rtg-Sun000000000000F";
/// Payments' rotation Payments 24/7.
pub const PAYMENTS_ROTATION_SLUG: &str = "rtg-Paym3nts0000000R";

/// Platform's escalation policy.
pub const PLATFORM_POLICY_SLUG: &str = "pol-Plat4mP0licy0000";
/// Payments' escalation policy.
pub const PAYMENTS_POLICY_SLUG: &str = "pol-Paym3ntsP0licy00";

fn user(username: &str, first_name: &str, last_name: &str, email: &str) -> Value {
    value!({
        "firstName": first_name,
        "lastName": last_name,
        "username": username,
        "email": email,
        "createdAt": "2024-03-01T10:15:00Z",
        "passwordLastUpdated": "2024-03-01T10:20:00Z",
        "verified": false,
        "_selfUrl": format!("/api-public/v1/user/{username}"),
    })
}

/// The people (`SPLUNK_USERS`), as `/api-public/v2/user` lists them.
pub fn splunk_users() -> Vec<Value> {
    vec![
        user("alice", "Alice", "Wong", "alice@example.com"),
        user("bob", "Bob", "Marley", "Bob@Example.com"),
        user("carol", "Carol", "Jones", "carol@example.com"),
        user("dave", "", "", ""),
    ]
}

fn team(slug: &str, name: &str, count: u32) -> Value {
    value!({
        "_selfUrl": format!("/api-public/v1/team/{slug}"),
        "_membersUrl": format!("/api-public/v1/team/{slug}/members"),
        "_policiesUrl": format!("/api-public/v1/team/{slug}/policies"),
        "_adminsUrl": format!("/api-public/v1/team/{slug}/admins"),
        "name": name,
        "slug": slug,
        "memberCount": count,
        "version": 3,
        "isDefaultTeam": false,
        "description": format!("{name} engineers"),
    })
}

fn member(username: &str) -> Value {
    value!({
        "username": username,
        "firstName": username,
        "lastName": "",
        "version": 1,
        "verified": "true",
    })
}

/// The teams (`SPLUNK_TEAMS`), as `/api-public/v1/team` lists them: a bare array.
fn splunk_teams() -> Vec<Value> {
    vec![
        team(PLATFORM_TEAM_SLUG, "Platform", 2),
        team(PAYMENTS_TEAM_SLUG, "Payments", 2),
    ]
}

fn weekdays() -> Value {
    value!({ "su": false, "m": true, "t": true, "w": true, "th": true, "f": true, "sa": false })
}

fn every_day() -> Value {
    value!({ "su": true, "m": true, "t": true, "w": true, "th": true, "f": true, "sa": true })
}

fn time(start_hour: u32, start_minute: u32, end_hour: u32, end_minute: u32) -> Value {
    value!({
        "start": { "hour": start_hour, "minute": start_minute },
        "end": { "hour": end_hour, "minute": end_minute },
    })
}

/// What a shift of a rotation is made of (the argument of Node's `shift`).
#[derive(Debug, Clone, Default)]
pub struct Shift<'a> {
    /// Its id.
    pub shift_id: u32,
    /// Its name.
    pub label: &'a str,
    /// The days a turn lasts.
    pub duration: u32,
    /// When it starts (ISO).
    pub start: &'a str,
    /// The time zone its hours are kept in.
    pub timezone: &'a str,
    /// Splunk On-Call's kind of shift ("std" when none is given).
    pub shifttype: Option<&'a str>,
    /// Who takes turns, by username, in order.
    pub members: &'a [&'a str],
    /// Who is on call in it now (`{ start, end, username }`), when someone is.
    pub current: Option<Value>,
    /// The days and hours it is on call.
    pub mask: Option<Value>,
    /// More days and hours.
    pub mask2: Option<Value>,
    /// More still, as the API spells the third.
    pub mast3: Option<Value>,
}

/// `shift`: a shift as `/api-public/v2/team/{team}/rotations` answers it.
pub fn shift(data: Shift<'_>) -> Value {
    let shift_members: Vec<Value> = data
        .members
        .iter()
        .enumerate()
        .map(|(index, username)| {
            value!({ "slug": format!("rtm-{username}{index}"), "username": username })
        })
        .collect();
    let mut record = value!({
        "shiftId": data.shift_id,
        "label": data.label,
        "duration": data.duration,
        "shifttype": data.shifttype.unwrap_or("std"),
        "start": data.start,
        "timezone": data.timezone,
        "shiftMembers": shift_members,
        "periods": [],
    });
    let optional = [
        ("current", data.current),
        ("mask", data.mask),
        ("mask2", data.mask2),
        ("mast3", data.mast3),
    ];
    if let Some(fields) = record.as_object_mut() {
        fields.extend(
            optional
                .into_iter()
                .filter_map(|(key, part)| part.map(|part| (key.to_string(), part))),
        );
    }
    record
}

/// Platform's rotations (`PLATFORM_ROTATIONS`): Primary and Follow the sun.
pub fn platform_rotations() -> Vec<Value> {
    let business_hours = shift(Shift {
        shift_id: 1,
        label: "Business hours",
        duration: 7,
        shifttype: Some("pho"),
        start: "2026-01-05T09:00:00-07:00",
        timezone: "America/Denver",
        members: &["alice", "bob"],
        // Splunk On-Call has alice on call this week (someone set her current).
        current: Some(value!({
            "start": "2026-10-05T09:00:00-06:00",
            "end": "2026-10-09T17:00:00-06:00",
            "username": "alice",
        })),
        mask: Some(value!({ "day": weekdays(), "time": [time(9, 0, 17, 0)] })),
        ..Shift::default()
    });
    let after_hours = shift(Shift {
        shift_id: 2,
        label: "After hours",
        duration: 7,
        shifttype: Some("cstm"),
        start: "2026-01-05T17:00:00-07:00",
        timezone: "America/Denver",
        members: &["carol", "alice"],
        mask: Some(value!({ "day": weekdays(), "time": [time(17, 0, 9, 0)] })),
        mask2: Some(value!({
            "day": { "su": true, "m": false, "t": false, "w": false, "th": false, "f": false, "sa": true },
            "time": [time(0, 0, 0, 0)],
        })),
        ..Shift::default()
    });
    let americas = shift(Shift {
        shift_id: 31,
        label: "Americas",
        duration: 1,
        shifttype: Some("fts"),
        start: "2026-01-05T08:00:00-05:00",
        timezone: "America/New_York",
        members: &["alice"],
        mask: Some(value!({ "day": every_day(), "time": [time(8, 0, 20, 0)] })),
        ..Shift::default()
    });
    let sydney = shift(Shift {
        shift_id: 32,
        label: "Sydney",
        duration: 1,
        shifttype: Some("fts"),
        start: "2026-01-05T08:00:00+11:00",
        timezone: "Australia/Sydney",
        members: &["bob"],
        mask: Some(value!({ "day": every_day(), "time": [time(8, 0, 20, 0)] })),
        ..Shift::default()
    });
    vec![
        value!({
            "groupId": 101,
            "label": "Primary",
            "totalMembersInRotation": 3,
            "shifts": [business_hours, after_hours],
        }),
        value!({
            "groupId": 103,
            "label": "Follow the sun",
            "totalMembersInRotation": 2,
            "shifts": [americas, sydney],
        }),
    ]
}

/// Payments' rotations (`PAYMENTS_ROTATIONS`): Payments 24/7.
fn payments_rotations() -> Vec<Value> {
    let everyone = shift(Shift {
        shift_id: 21,
        label: "Everyone",
        duration: 14,
        start: "2026-03-02T10:00:00Z",
        timezone: "Europe/London",
        members: &["bob", "carol"],
        mask: Some(value!({ "day": every_day(), "time": [time(0, 0, 0, 0)] })),
        ..Shift::default()
    });
    let shadow = shift(Shift {
        shift_id: 22,
        label: "Shadow",
        duration: 7,
        start: "2026-03-02T10:00:00Z",
        timezone: "Europe/London",
        members: &["alice"],
        ..Shift::default()
    });
    vec![value!({
        "groupId": 202,
        "label": "Payments 24/7",
        "totalMembersInRotation": 3,
        "shifts": [everyone, shadow],
    })]
}

/// Each team's rotations' ids (`ROTATION_SLUGS`), as
/// `/api-public/v1/teams/{team}/rotations` lists them.
fn rotation_slugs() -> Vec<(&'static str, Vec<Value>)> {
    vec![
        (
            PLATFORM_TEAM_SLUG,
            vec![
                value!({
                    "teamSlug": PLATFORM_TEAM_SLUG,
                    "slug": PRIMARY_ROTATION_SLUG,
                    "label": "Primary",
                    "groupId": "101",
                }),
                value!({
                    "teamSlug": PLATFORM_TEAM_SLUG,
                    "slug": SUN_ROTATION_SLUG,
                    "label": "Follow the sun",
                    "groupId": "103",
                }),
            ],
        ),
        (
            PAYMENTS_TEAM_SLUG,
            vec![value!({
                "teamSlug": PAYMENTS_TEAM_SLUG,
                "slug": PAYMENTS_ROTATION_SLUG,
                "label": "Payments 24/7",
                "groupId": "202",
            })],
        ),
    ]
}

fn policy_summary(slug: &str, name: &str, team_slug: &str, team_name: &str) -> Value {
    value!({
        "policy": {
            "name": name,
            "slug": slug,
            "_selfUrl": format!("/api-public/v1/policies/{slug}"),
        },
        "team": { "name": team_name, "slug": team_slug },
    })
}

/// The policies (`SPLUNK_POLICY_SUMMARIES`), as `/api-public/v1/policies` lists them.
fn splunk_policy_summaries() -> Vec<Value> {
    vec![
        policy_summary(
            PLATFORM_POLICY_SLUG,
            "Platform escalation",
            PLATFORM_TEAM_SLUG,
            "Platform",
        ),
        policy_summary(
            PAYMENTS_POLICY_SLUG,
            "Payments escalation",
            PAYMENTS_TEAM_SLUG,
            "Payments",
        ),
    ]
}

/// Each policy with its steps (`SPLUNK_POLICIES`), as
/// `/api-public/v1/policies/{policy}` answers it.
fn splunk_policies() -> Vec<(&'static str, Value)> {
    vec![
        (
            PLATFORM_POLICY_SLUG,
            value!({
                "name": "Platform escalation",
                "slug": PLATFORM_POLICY_SLUG,
                "ignoreCustomPagingPolicies": false,
                "steps": [
                    {
                        "timeout": 0,
                        "entries": [{
                            "executionType": "rotation_group",
                            "rotationGroup": { "slug": PRIMARY_ROTATION_SLUG, "label": "Primary" },
                        }],
                    },
                    {
                        "timeout": 15,
                        "entries": [
                            {
                                "executionType": "user",
                                "user": { "username": "bob", "firstName": "Bob", "lastName": "Marley" },
                            },
                            { "executionType": "email", "email": { "address": "Alice@Example.com" } },
                            { "executionType": "email", "email": { "address": "noc-pager@acme.example" } },
                        ],
                    },
                    {
                        "timeout": 0,
                        "entries": [{
                            "executionType": "webhook",
                            "webhook": { "slug": "wh-Ab12Cd34Ef56Gh78", "label": "Status bot" },
                        }],
                    },
                    {
                        "timeout": 10,
                        "entries": [
                            {
                                "executionType": "policy_routing",
                                "targetPolicy": { "policySlug": PAYMENTS_POLICY_SLUG },
                            },
                            {
                                "executionType": "rotation_group_next",
                                "rotationGroup": { "slug": PRIMARY_ROTATION_SLUG, "label": "Primary" },
                            },
                        ],
                    },
                ],
            }),
        ),
        (
            PAYMENTS_POLICY_SLUG,
            value!({
                "name": "Payments escalation",
                "slug": PAYMENTS_POLICY_SLUG,
                "ignoreCustomPagingPolicies": true,
                "steps": [{
                    "timeout": 5,
                    "entries": [{
                        "executionType": "rotation_group",
                        "rotationGroup": { "slug": PAYMENTS_ROTATION_SLUG, "label": "Payments 24/7" },
                    }],
                }],
            }),
        ),
    ]
}

/// The whole organisation (`splunkOnCallApi`). A test changes one route with
/// [`FixtureApi::route`], which wins over these.
pub fn splunk_on_call_api() -> Arc<FixtureApi> {
    let api = FixtureApi::new();
    api.route(
        "/api-public/v2/user",
        vec![json(value!({
            "users": splunk_users(),
            "_selfUrl": "/api-public/v2/user",
        }))],
    );
    api.route(
        "/api-public/v1/team",
        vec![json(Value::Array(splunk_teams()))],
    );
    for (team_slug, usernames) in [
        (PLATFORM_TEAM_SLUG, ["alice", "bob"]),
        (PAYMENTS_TEAM_SLUG, ["bob", "carol"]),
    ] {
        let members: Vec<Value> = usernames.into_iter().map(member).collect();
        api.route(
            &format!("/api-public/v1/team/{team_slug}/members"),
            vec![json(value!({
                "_selfUrl": format!("/api-public/v1/team/{team_slug}/members"),
                "_teamUrl": format!("/api-public/v1/team/{team_slug}"),
                "members": members,
            }))],
        );
    }
    api.route(
        "/api-public/v1/policies",
        vec![json(value!({ "policies": splunk_policy_summaries() }))],
    );
    for (team_slug, groups) in rotation_slugs() {
        api.route(
            &format!("/api-public/v1/teams/{team_slug}/rotations"),
            vec![json(value!({ "rotationGroups": groups }))],
        );
    }
    api.route(
        &format!("/api-public/v2/team/{PLATFORM_TEAM_SLUG}/rotations"),
        vec![json(value!({ "rotations": platform_rotations() }))],
    );
    api.route(
        &format!("/api-public/v2/team/{PAYMENTS_TEAM_SLUG}/rotations"),
        vec![json(value!({ "rotations": payments_rotations() }))],
    );
    for (slug, policy) in splunk_policies() {
        api.route(
            &format!("/api-public/v1/policies/{slug}"),
            vec![json(policy)],
        );
    }
    api
}
