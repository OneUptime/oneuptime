//! Moving over from Splunk On-Call (#14473): a recorded organisation - four
//! people (one without an email address), two teams, three rotations (one
//! whose day and night shifts take turns, two whose shifts are on call at
//! the same time) and two escalation policies - is answered by a local
//! server standing in for api.victorops.com, which checks the API ID and
//! the key in their two headers as Splunk On-Call does. The real reader
//! reads it on a worker, the preview is checked, what it ticks is imported
//! as the project's owner, and what was made is checked in the database:
//! people invited, teams with their members, each rotation as schedules
//! with their layers and the people on them in Splunk On-Call's order, each
//! policy's escalation rules and whom each pages - and what the run said of
//! what it left out.

use super::*;
use crate::support::TestResult;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::Utc;
use ou_domain_platform::tool_import::catalog::SPLUNK_ON_CALL_HOST;
use ou_domain_platform::tool_import::http::LocalTransport;
use ou_domain_platform::tool_import::runs::{self, ExecuteOutcome};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// The API ID the organisation is read with.
const API_ID: &str = "8f2a6c1e";
/// The API key it is read with.
const API_KEY: &str = "c4b8e1d2-7a3f-4e5b-9c6d-0f1a2b3c4d5e";

const PLATFORM: &str = "team-Plat4m0000000000";
const PAYMENTS: &str = "team-Paym3nts0000000";
const PRIMARY: &str = "rtg-Pr1mary000000000";
const SUN: &str = "rtg-Sun000000000000F";
const PAYMENTS_ROUND_THE_CLOCK: &str = "rtg-Paym3nts0000000R";
const PLATFORM_POLICY: &str = "pol-Plat4mP0licy0000";
const PAYMENTS_POLICY: &str = "pol-Paym3ntsP0licy00";

const REFUSED: &str = "Splunk On-Call did not accept the API ID and API key.";

// ---------------------------------------------------------------------------
// Splunk On-Call's public API, as the organisation answers it.
// ---------------------------------------------------------------------------

fn splunk_user(username: &str, first_name: &str, last_name: &str, email: &str) -> Value {
    json!({
        "firstName": first_name, "lastName": last_name, "username": username, "email": email,
        "createdAt": "2024-03-01T10:15:00Z", "passwordLastUpdated": "2024-03-01T10:20:00Z",
        "verified": false, "_selfUrl": format!("/api-public/v1/user/{username}")
    })
}

fn splunk_team(slug: &str, name: &str) -> Value {
    json!({
        "_selfUrl": format!("/api-public/v1/team/{slug}"),
        "_membersUrl": format!("/api-public/v1/team/{slug}/members"),
        "_policiesUrl": format!("/api-public/v1/team/{slug}/policies"),
        "_adminsUrl": format!("/api-public/v1/team/{slug}/admins"),
        "name": name, "slug": slug, "memberCount": 2, "version": 3, "isDefaultTeam": false,
        "description": format!("{name} engineers")
    })
}

fn team_members(slug: &str, usernames: &[&str]) -> Value {
    let members: Vec<Value> = usernames
        .iter()
        .map(|username| {
            json!({ "username": username, "firstName": username, "lastName": "", "version": 1, "verified": "true" })
        })
        .collect();
    json!({
        "_selfUrl": format!("/api-public/v1/team/{slug}/members"),
        "_teamUrl": format!("/api-public/v1/team/{slug}"),
        "members": members
    })
}

fn weekdays() -> Value {
    json!({ "su": false, "m": true, "t": true, "w": true, "th": true, "f": true, "sa": false })
}

fn every_day() -> Value {
    json!({ "su": true, "m": true, "t": true, "w": true, "th": true, "f": true, "sa": true })
}

fn hours(start: u32, end: u32) -> Value {
    json!({ "start": { "hour": start, "minute": 0 }, "end": { "hour": end, "minute": 0 } })
}

fn shift_members(usernames: &[&str]) -> Value {
    Value::Array(
        usernames
            .iter()
            .enumerate()
            .map(|(index, username)| json!({ "slug": format!("rtm-{username}{index}"), "username": username }))
            .collect(),
    )
}

/// Platform's rotations: Primary (business hours, and after hours on
/// weekday nights and the weekend - never at once), and Follow the sun (an
/// Americas shift, and a Sydney one kept in Sydney's time zone whose hours
/// meet the Americas' in the evening).
fn platform_rotations() -> Value {
    json!({ "rotations": [
        {
            "groupId": 101, "label": "Primary", "totalMembersInRotation": 3,
            "shifts": [
                {
                    "shiftId": 1, "label": "Business hours", "duration": 7, "shifttype": "pho",
                    "start": "2026-01-05T09:00:00-07:00", "timezone": "America/Denver",
                    "shiftMembers": shift_members(&["alice", "bob"]), "periods": [],
                    // Splunk On-Call has alice on call this week (someone set her current).
                    "current": {
                        "start": "2026-10-05T09:00:00-06:00", "end": "2026-10-09T17:00:00-06:00",
                        "username": "alice"
                    },
                    "mask": { "day": weekdays(), "time": [hours(9, 17)] }
                },
                {
                    "shiftId": 2, "label": "After hours", "duration": 7, "shifttype": "cstm",
                    "start": "2026-01-05T17:00:00-07:00", "timezone": "America/Denver",
                    "shiftMembers": shift_members(&["carol", "alice"]), "periods": [],
                    "mask": { "day": weekdays(), "time": [hours(17, 9)] },
                    "mask2": {
                        "day": { "su": true, "m": false, "t": false, "w": false, "th": false, "f": false, "sa": true },
                        "time": [hours(0, 0)]
                    }
                }
            ]
        },
        {
            "groupId": 103, "label": "Follow the sun", "totalMembersInRotation": 2,
            "shifts": [
                {
                    "shiftId": 31, "label": "Americas", "duration": 1, "shifttype": "fts",
                    "start": "2026-01-05T08:00:00-05:00", "timezone": "America/New_York",
                    "shiftMembers": shift_members(&["alice"]), "periods": [],
                    "mask": { "day": every_day(), "time": [hours(8, 20)] }
                },
                {
                    "shiftId": 32, "label": "Sydney", "duration": 1, "shifttype": "fts",
                    "start": "2026-01-05T08:00:00+11:00", "timezone": "Australia/Sydney",
                    "shiftMembers": shift_members(&["bob"]), "periods": [],
                    "mask": { "day": every_day(), "time": [hours(8, 20)] }
                }
            ]
        }
    ] })
}

/// Payments' rotation Payments 24/7: everyone round the clock, two weeks
/// each, and alice shadowing them at the same time.
fn payments_rotations() -> Value {
    json!({ "rotations": [{
        "groupId": 202, "label": "Payments 24/7", "totalMembersInRotation": 3,
        "shifts": [
            {
                "shiftId": 21, "label": "Everyone", "duration": 14, "shifttype": "std",
                "start": "2026-03-02T10:00:00Z", "timezone": "Europe/London",
                "shiftMembers": shift_members(&["bob", "carol"]), "periods": [],
                "mask": { "day": every_day(), "time": [hours(0, 0)] }
            },
            {
                "shiftId": 22, "label": "Shadow", "duration": 7, "shifttype": "std",
                "start": "2026-03-02T10:00:00Z", "timezone": "Europe/London",
                "shiftMembers": shift_members(&["alice"]), "periods": []
            }
        ]
    }] })
}

fn policy_summary(slug: &str, name: &str, team_slug: &str, team_name: &str) -> Value {
    json!({
        "policy": { "name": name, "slug": slug, "_selfUrl": format!("/api-public/v1/policies/{slug}") },
        "team": { "name": team_name, "slug": team_slug }
    })
}

/// Platform's policy: the rotation; then bob, alice by her email address
/// and an address that is nobody's, with a webhook as a step of its own
/// that waits for nothing; then another policy and whoever is next.
fn platform_policy() -> Value {
    json!({
        "name": "Platform escalation", "slug": PLATFORM_POLICY, "ignoreCustomPagingPolicies": false,
        "steps": [
            { "timeout": 0, "entries": [
                { "executionType": "rotation_group", "rotationGroup": { "slug": PRIMARY, "label": "Primary" } }
            ] },
            { "timeout": 15, "entries": [
                { "executionType": "user", "user": { "username": "bob", "firstName": "Bob", "lastName": "Marley" } },
                { "executionType": "email", "email": { "address": "Alice@Example.com" } },
                { "executionType": "email", "email": { "address": "noc-pager@acme.example" } }
            ] },
            { "timeout": 0, "entries": [
                { "executionType": "webhook", "webhook": { "slug": "wh-Ab12Cd34Ef56Gh78", "label": "Status bot" } }
            ] },
            { "timeout": 10, "entries": [
                { "executionType": "policy_routing", "targetPolicy": { "policySlug": PAYMENTS_POLICY } },
                { "executionType": "rotation_group_next", "rotationGroup": { "slug": PRIMARY, "label": "Primary" } }
            ] }
        ]
    })
}

/// Payments' policy: waits five minutes, then pages its rotation.
fn payments_policy() -> Value {
    json!({
        "name": "Payments escalation", "slug": PAYMENTS_POLICY, "ignoreCustomPagingPolicies": true,
        "steps": [{ "timeout": 5, "entries": [
            { "executionType": "rotation_group",
              "rotationGroup": { "slug": PAYMENTS_ROUND_THE_CLOCK, "label": "Payments 24/7" } }
        ] }]
    })
}

fn not_found() -> Answer {
    (404, json!({ "message": "Not found" }))
}

fn splunk_on_call(path: &str, _query: &HashMap<String, String>) -> Answer {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        ["api-public", "v2", "user"] => (
            200,
            json!({
                "users": [
                    splunk_user("alice", "Alice", "Wong", "alice@example.com"),
                    splunk_user("bob", "Bob", "Marley", "Bob@Example.com"),
                    splunk_user("carol", "Carol", "Jones", "carol@example.com"),
                    splunk_user("dave", "", "", "")
                ],
                "_selfUrl": "/api-public/v2/user"
            }),
        ),
        // A bare array of teams.
        ["api-public", "v1", "team"] => (
            200,
            json!([
                splunk_team(PLATFORM, "Platform"),
                splunk_team(PAYMENTS, "Payments")
            ]),
        ),
        ["api-public", "v1", "team", team, "members"] => match *team {
            PLATFORM => (200, team_members(PLATFORM, &["alice", "bob"])),
            PAYMENTS => (200, team_members(PAYMENTS, &["bob", "carol"])),
            _ => not_found(),
        },
        ["api-public", "v1", "teams", team, "rotations"] => match *team {
            PLATFORM => (
                200,
                json!({ "rotationGroups": [
                    { "teamSlug": PLATFORM, "slug": PRIMARY, "label": "Primary", "groupId": "101" },
                    { "teamSlug": PLATFORM, "slug": SUN, "label": "Follow the sun", "groupId": "103" }
                ] }),
            ),
            PAYMENTS => (
                200,
                json!({ "rotationGroups": [
                    { "teamSlug": PAYMENTS, "slug": PAYMENTS_ROUND_THE_CLOCK, "label": "Payments 24/7", "groupId": "202" }
                ] }),
            ),
            _ => not_found(),
        },
        ["api-public", "v2", "team", team, "rotations"] => match *team {
            PLATFORM => (200, platform_rotations()),
            PAYMENTS => (200, payments_rotations()),
            _ => not_found(),
        },
        ["api-public", "v1", "policies"] => (
            200,
            json!({ "policies": [
                policy_summary(PLATFORM_POLICY, "Platform escalation", PLATFORM, "Platform"),
                policy_summary(PAYMENTS_POLICY, "Payments escalation", PAYMENTS, "Payments")
            ] }),
        ),
        ["api-public", "v1", "policies", slug] => match *slug {
            PLATFORM_POLICY => (200, platform_policy()),
            PAYMENTS_POLICY => (200, payments_policy()),
            _ => not_found(),
        },
        _ => not_found(),
    }
}

// ---------------------------------------------------------------------------
// The stand-in for api.victorops.com.
// ---------------------------------------------------------------------------

/// The requests the stand-in was sent, each as its path and query.
type Seen = Arc<Mutex<Vec<String>>>;

#[derive(Clone)]
struct FakeSplunkOnCall {
    seen: Seen,
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

/// Answers as Splunk On-Call does: a request with the API ID and the key in
/// their two headers (and no `Authorization`) gets the organisation's
/// answer; any other the 403 Splunk On-Call answers a key it does not know
/// with.
async fn answer_splunk_on_call(
    State(tool): State<FakeSplunkOnCall>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Ok(mut seen) = tool.seen.lock() {
        seen.push(uri.to_string());
    }
    let query: HashMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    let is_the_key = header(&headers, "x-vo-api-id") == API_ID
        && header(&headers, "x-vo-api-key") == API_KEY
        && headers.get("authorization").is_none();
    let (status, body) = if is_the_key {
        splunk_on_call(uri.path(), &query)
    } else {
        (403, json!({ "message": "Forbidden" }))
    };
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(body),
    )
        .into_response()
}

/// Serves the organisation on a local port, as Splunk On-Call's API.
async fn serve_splunk_on_call() -> TestResult<(LocalTransport, Seen)> {
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let router = Router::new()
        .fallback(answer_splunk_on_call)
        .with_state(FakeSplunkOnCall {
            seen: Arc::clone(&seen),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let mut targets = HashMap::new();
    targets.insert(SPLUNK_ON_CALL_HOST.to_string(), format!("http://{address}"));
    Ok((LocalTransport::new(targets), seen))
}

// ---------------------------------------------------------------------------
// What the import made.
// ---------------------------------------------------------------------------

/// A layer of a schedule: its name, the people on it in their turns, how
/// its turns go and when it is on call.
#[derive(Debug)]
struct Layer {
    id: String,
    name: String,
    users: Vec<String>,
    rotation: Value,
    restriction: Value,
}

/// An escalation rule: how long it waits, and whom it pages.
#[derive(Debug, PartialEq, Eq)]
struct Rule {
    minutes: Option<i32>,
    users: Vec<String>,
    teams: i64,
    schedules: Vec<String>,
}

fn sorted(mut values: Vec<String>) -> Vec<String> {
    values.sort();
    values
}

/// The layers of the schedule `schedule_id`, in their order.
async fn layers_of(project: &Project, schedule_id: &str) -> TestResult<Vec<Layer>> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS id, "name", "rotation", "restrictionTimes" FROM "OnCallDutyPolicyScheduleLayer"
            WHERE "onCallDutyPolicyScheduleId" = $1::uuid ORDER BY "order""#,
    )
    .bind(schedule_id)
    .fetch_all(&project.pool)
    .await?;
    let mut layers = Vec::new();
    for row in rows {
        let id: String = row.try_get("id")?;
        let users: Vec<String> = sqlx::query_scalar(
            r#"SELECT "userId"::text FROM "OnCallDutyPolicyScheduleLayerUser"
                WHERE "onCallDutyPolicyScheduleLayerId" = $1::uuid ORDER BY "order""#,
        )
        .bind(&id)
        .fetch_all(&project.pool)
        .await?;
        layers.push(Layer {
            name: row.try_get("name")?,
            rotation: row.try_get("rotation")?,
            restriction: row.try_get("restrictionTimes")?,
            users,
            id,
        });
    }
    Ok(layers)
}

/// Each layer's name and the people on it, in their turns.
fn names_and_users(layers: &[Layer]) -> Vec<(String, Vec<String>)> {
    layers
        .iter()
        .map(|layer| (layer.name.clone(), layer.users.clone()))
        .collect()
}

/// The escalation rules of the policy `policy_id`, in their order.
async fn rules_of(project: &Project, policy_id: &str) -> TestResult<Vec<Rule>> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS id, "escalateAfterInMinutes" FROM "OnCallDutyPolicyEscalationRule"
            WHERE "onCallDutyPolicyId" = $1::uuid ORDER BY "order""#,
    )
    .bind(policy_id)
    .fetch_all(&project.pool)
    .await?;
    let mut rules = Vec::new();
    for row in rows {
        let id: String = row.try_get("id")?;
        let users: Vec<String> = sqlx::query_scalar(
            r#"SELECT "userId"::text FROM "OnCallDutyPolicyEscalationRuleUser"
                WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid"#,
        )
        .bind(&id)
        .fetch_all(&project.pool)
        .await?;
        let schedules: Vec<String> = sqlx::query_scalar(
            r#"SELECT "onCallDutyPolicyScheduleId"::text FROM "OnCallDutyPolicyEscalationRuleSchedule"
                WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid"#,
        )
        .bind(&id)
        .fetch_all(&project.pool)
        .await?;
        let teams: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleTeam"
                WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid"#,
        )
        .bind(id)
        .fetch_one(&project.pool)
        .await?;
        rules.push(Rule {
            minutes: row.try_get("escalateAfterInMinutes")?,
            users: sorted(users),
            teams,
            schedules: sorted(schedules),
        });
    }
    Ok(rules)
}

async fn is_on_team(project: &Project, team_id: &str, user_id: &str) -> TestResult<bool> {
    Ok(project
        .count(
            r#"SELECT COUNT(*) FROM "TeamMember" WHERE "teamId" = $1::uuid AND "userId" = $2::uuid"#,
            &[team_id, user_id],
        )
        .await?
        == 1)
}

async fn timezone_of(project: &Project, schedule_id: &str) -> TestResult<Option<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "timezone" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1::uuid"#,
    )
    .bind(schedule_id)
    .fetch_one(&project.pool)
    .await?)
}

/// A layer's turn length: its `intervalCount`, as written or as stored.
fn interval_count(rotation: &Value) -> Value {
    let count = &rotation["value"]["intervalCount"];
    if count.is_object() {
        count["value"].clone()
    } else {
        count.clone()
    }
}

#[tokio::test]
async fn a_splunk_on_call_organisation_is_read_and_imported_with_its_rotations_shifts_and_steps(
) -> TestResult {
    let Some(project) = project().await? else {
        return Ok(());
    };
    let (transport, seen) = serve_splunk_on_call().await?;
    let body = json!({ "source": "SplunkOnCall", "apiKeyId": API_ID, "apiKey": API_KEY });
    let (run_id, preview) = project.read(transport.clone(), body.clone()).await?;

    // Every list Splunk On-Call documents, each once and nothing else, with
    // the ID and the key in their two headers (the stand-in refuses any other
    // request) and never in the address.
    let requests = seen.lock().map_err(|_| "the requests")?.clone();
    assert_eq!(
        requests,
        vec![
            "/api-public/v2/user".to_string(),
            "/api-public/v1/team".to_string(),
            format!("/api-public/v1/team/{PLATFORM}/members"),
            format!("/api-public/v1/teams/{PLATFORM}/rotations"),
            format!("/api-public/v1/team/{PAYMENTS}/members"),
            format!("/api-public/v1/teams/{PAYMENTS}/rotations"),
            format!("/api-public/v2/team/{PLATFORM}/rotations"),
            format!("/api-public/v2/team/{PAYMENTS}/rotations"),
            "/api-public/v1/policies".to_string(),
            format!("/api-public/v1/policies/{PLATFORM_POLICY}"),
            format!("/api-public/v1/policies/{PAYMENTS_POLICY}"),
        ]
    );
    // Splunk On-Call has no regions, and no account name to show.
    assert_eq!(preview["run"]["source"], "SplunkOnCall");
    assert!(preview["run"]["region"].is_null(), "{}", preview["run"]);
    assert!(
        preview["run"]["accountName"].is_null(),
        "{}",
        preview["run"]
    );
    assert_eq!(preview["plan"]["notes"], json!([]));

    let items = &preview["plan"]["items"];
    for key in ["Person:alice", "Person:bob", "Person:carol"] {
        assert_eq!(item(items, key)?["action"], "Invite", "{key}");
        assert_eq!(item(items, key)?["isSelectedByDefault"], true, "{key}");
    }
    assert_eq!(
        item(items, "Person:bob")?["summary"]["email"],
        "bob@example.com"
    );
    // dave has no email address: not invited.
    assert_eq!(item(items, "Person:dave")?["action"], "Skip");
    assert_eq!(
        item(items, "Person:dave")?["reason"]["code"],
        "PersonNoEmail"
    );
    for team in [PLATFORM, PAYMENTS] {
        let team_item = item(items, &format!("Team:{team}"))?;
        assert_eq!(team_item["action"], "Create", "{team}");
        assert_eq!(team_item["summary"]["memberCount"], 2, "{team}");
    }
    // Shifts that take turns share a schedule; shifts on call at the same
    // time split, and say so.
    let primary_item = item(items, &format!("OnCallSchedule:{PRIMARY}"))?;
    assert_eq!(primary_item["action"], "Create");
    assert_eq!(primary_item["summary"]["scheduleCount"], 1);
    assert_eq!(primary_item["summary"]["layerCount"], 2);
    assert_eq!(primary_item["summary"]["timezone"], "America/Denver");
    assert_eq!(primary_item["notes"], json!([]));
    for slug in [SUN, PAYMENTS_ROUND_THE_CLOCK] {
        let split = item(items, &format!("OnCallSchedule:{slug}"))?;
        assert_eq!(split["action"], "Create", "{slug}");
        assert_eq!(split["summary"]["scheduleCount"], 2, "{slug}");
        assert_eq!(split["summary"]["layerCount"], 2, "{slug}");
    }
    // Sydney's hours, kept in Sydney's time zone, are moved into New York's,
    // which daylight saving moves: said too.
    assert_eq!(
        item(items, &format!("OnCallSchedule:{SUN}"))?["notes"],
        json!([
            { "code": "RotationTimezoneConverted", "values": { "rotation": "Sydney", "timezone": "Australia/Sydney" } },
            { "code": "ScheduleSplit", "values": { "count": 2 } }
        ])
    );
    assert_eq!(
        item(items, &format!("OnCallSchedule:{PAYMENTS_ROUND_THE_CLOCK}"))?["notes"],
        json!([{ "code": "ScheduleSplit", "values": { "count": 2 } }])
    );
    // A policy's steps are its levels; what they page that OneUptime cannot
    // is said.
    let platform_policy_item = item(items, &format!("OnCallPolicy:{PLATFORM_POLICY}"))?;
    assert_eq!(platform_policy_item["action"], "Create");
    assert_eq!(platform_policy_item["summary"]["levelCount"], 3);
    let left_out = json!([
        { "code": "PolicyEmailAddress" },
        { "code": "PolicyWebhookStep" },
        { "code": "PolicyRunsAnotherPolicy" },
        { "code": "PolicyNextOnCall" }
    ]);
    assert_eq!(platform_policy_item["notes"], left_out);
    let payments_policy_item = item(items, &format!("OnCallPolicy:{PAYMENTS_POLICY}"))?;
    assert_eq!(payments_policy_item["summary"]["levelCount"], 1);
    assert_eq!(
        payments_policy_item["notes"],
        json!([{ "code": "PolicyFirstStepWaits", "values": { "minutes": 5 } }])
    );

    let report = project.import(transport, &run_id, &preview).await?;
    for key in ["Person:alice", "Person:bob", "Person:carol"] {
        assert_eq!(outcome_of(&report, key)?, "Invited", "{key}");
    }
    assert_eq!(outcome_of(&report, "Person:dave")?, "Skipped");
    assert_eq!(
        item(&report["items"], "Person:dave")?["reason"]["code"],
        "PersonNoEmail"
    );
    for key in [
        format!("Team:{PLATFORM}"),
        format!("Team:{PAYMENTS}"),
        format!("OnCallSchedule:{PRIMARY}"),
        format!("OnCallSchedule:{SUN}"),
        format!("OnCallSchedule:{PAYMENTS_ROUND_THE_CLOCK}"),
        format!("OnCallPolicy:{PLATFORM_POLICY}"),
        format!("OnCallPolicy:{PAYMENTS_POLICY}"),
    ] {
        assert_eq!(outcome_of(&report, &key)?, "Created", "{key}: {report}");
    }
    // A rotation whose shifts split is made as two schedules.
    for (slug, made) in [(PRIMARY, 1), (SUN, 2), (PAYMENTS_ROUND_THE_CLOCK, 2)] {
        assert_eq!(
            item(&report["items"], &format!("OnCallSchedule:{slug}"))?["recordIds"]
                .as_array()
                .map(Vec::len),
            Some(made),
            "{slug}"
        );
    }
    // What was left out is said in the report too.
    assert_eq!(
        item(&report["items"], &format!("OnCallPolicy:{PLATFORM_POLICY}"))?["notes"],
        left_out
    );

    // The people, invited to the members team.
    let alice = project.user_id("alice@example.com").await?;
    let bob = project.user_id("bob@example.com").await?;
    let carol = project.user_id("carol@example.com").await?;
    let invite_team = preview["plan"]["defaultInviteTeamId"]
        .as_str()
        .ok_or("an invite team")?
        .to_string();
    for user in [&alice, &bob, &carol] {
        assert!(
            is_on_team(&project, &invite_team, user).await?,
            "invited to the members team"
        );
    }

    // The teams, with their members.
    let platform = project.id_of("Team", "Platform").await?;
    let payments = project.id_of("Team", "Payments").await?;
    let description: Option<String> =
        sqlx::query_scalar(r#"SELECT "description" FROM "Team" WHERE "_id" = $1::uuid"#)
            .bind(&platform)
            .fetch_one(&project.pool)
            .await?;
    assert_eq!(description.as_deref(), Some("Platform engineers"));
    for (team, user, is_member) in [
        (&platform, &alice, true),
        (&platform, &bob, true),
        (&platform, &carol, false),
        (&payments, &bob, true),
        (&payments, &carol, true),
        (&payments, &alice, false),
    ] {
        assert_eq!(
            is_on_team(&project, team, user).await?,
            is_member,
            "{team} {user}"
        );
    }

    // Primary: one schedule, its day and night shifts its two layers, each
    // lined up so whoever Splunk On-Call has on call is on call: this week
    // is bob's turn counted from the shift's start, but alice is on call.
    let primary = project.id_of("OnCallDutyPolicySchedule", "Primary").await?;
    assert_eq!(
        timezone_of(&project, &primary).await?.as_deref(),
        Some("America/Denver")
    );
    let primary_layers = layers_of(&project, &primary).await?;
    assert_eq!(
        names_and_users(&primary_layers),
        vec![
            (
                "Business hours".to_string(),
                vec![bob.clone(), alice.clone()]
            ),
            (
                "After hours".to_string(),
                vec![carol.clone(), alice.clone()]
            ),
        ]
    );
    let business = primary_layers.first().ok_or("the business hours")?;
    assert_eq!(business.rotation["value"]["intervalType"], "Week");
    assert_eq!(interval_count(&business.rotation), json!(1));
    assert_eq!(
        business.restriction["value"]["restrictionType"], "Weekly",
        "{}",
        business.restriction
    );
    assert_eq!(
        business.restriction["value"]["weeklyRestrictionTimes"]
            .as_array()
            .map(Vec::len),
        Some(5),
        "Monday to Friday"
    );
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "OnCallDutyPolicyScheduleLayer"
                    WHERE "_id" = $1::uuid AND "startsAt" = $2::timestamptz"#,
                &[&business.id, "2026-01-05T16:00:00Z"],
            )
            .await?,
        1,
        "turns start when the shift's did"
    );
    let after_hours = primary_layers.get(1).ok_or("the after hours")?;
    assert_eq!(
        after_hours.restriction["value"]["weeklyRestrictionTimes"]
            .as_array()
            .map(Vec::len),
        Some(7),
        "weekday nights and the weekend: {}",
        after_hours.restriction
    );

    // Follow the sun: its shifts, on call together in the evening, are two
    // schedules, the second named for its Sydney shift.
    let sun = project
        .id_of("OnCallDutyPolicySchedule", "Follow the sun")
        .await?;
    let sydney = project
        .id_of("OnCallDutyPolicySchedule", "Follow the sun (Sydney)")
        .await?;
    assert_eq!(
        names_and_users(&layers_of(&project, &sun).await?),
        vec![("Americas".to_string(), vec![alice.clone()])]
    );
    let sydney_layers = layers_of(&project, &sydney).await?;
    assert_eq!(
        names_and_users(&sydney_layers),
        vec![("Sydney".to_string(), vec![bob.clone()])]
    );
    let sydney_layer = sydney_layers.first().ok_or("the Sydney layer")?;
    assert_eq!(sydney_layer.rotation["value"]["intervalType"], "Day");
    assert_eq!(
        sydney_layer.restriction["value"]["restrictionType"], "Daily",
        "{}",
        sydney_layer.restriction
    );
    for schedule in [&sun, &sydney] {
        assert_eq!(
            timezone_of(&project, schedule).await?.as_deref(),
            Some("America/New_York")
        );
    }

    // Payments 24/7: everyone round the clock, two weeks each, and the
    // shadow on call at the same time in a schedule of its own.
    let everyone = project
        .id_of("OnCallDutyPolicySchedule", "Payments 24/7")
        .await?;
    let shadow = project
        .id_of("OnCallDutyPolicySchedule", "Payments 24/7 (Shadow)")
        .await?;
    let everyone_layers = layers_of(&project, &everyone).await?;
    assert_eq!(
        names_and_users(&everyone_layers),
        vec![("Everyone".to_string(), vec![bob.clone(), carol.clone()])]
    );
    let everyone_layer = everyone_layers.first().ok_or("the Everyone layer")?;
    assert_eq!(everyone_layer.rotation["value"]["intervalType"], "Week");
    assert_eq!(interval_count(&everyone_layer.rotation), json!(2));
    assert_eq!(
        everyone_layer.restriction["value"]["restrictionType"], "None",
        "{}",
        everyone_layer.restriction
    );
    assert_eq!(
        names_and_users(&layers_of(&project, &shadow).await?),
        vec![("Shadow".to_string(), vec![alice.clone()])]
    );

    // Each schedule, every part of a split one included, is its team's.
    for (schedule, team) in [
        (&primary, &platform),
        (&sun, &platform),
        (&sydney, &platform),
        (&everyone, &payments),
        (&shadow, &payments),
    ] {
        assert_eq!(
            project
                .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyScheduleOwnerTeam" WHERE "onCallDutyPolicyScheduleId" = $1::uuid AND "teamId" = $2::uuid"#, &[schedule, team])
                .await?,
            1,
            "{schedule} is owned by {team}"
        );
    }

    // Platform escalation: the rotation, for 15 minutes; then bob and alice
    // (named by her email address) for 10 - the webhook's step after them
    // waits for nothing, so it is part of their level, and pages no one -
    // then whoever is on call in the rotation (Splunk On-Call's step pages
    // whoever is next in it: noted, and the address that is nobody's too).
    let platform_policy = project
        .id_of("OnCallDutyPolicy", "Platform escalation")
        .await?;
    assert_eq!(
        rules_of(&project, &platform_policy).await?,
        vec![
            Rule {
                minutes: Some(15),
                users: Vec::new(),
                teams: 0,
                schedules: vec![primary.clone()],
            },
            Rule {
                minutes: Some(10),
                users: sorted(vec![alice.clone(), bob.clone()]),
                teams: 0,
                schedules: Vec::new(),
            },
            Rule {
                minutes: Some(30),
                users: Vec::new(),
                teams: 0,
                schedules: vec![primary.clone()],
            },
        ]
    );
    // A policy that pages a rotation that split pages every part of it.
    let payments_policy = project
        .id_of("OnCallDutyPolicy", "Payments escalation")
        .await?;
    assert_eq!(
        rules_of(&project, &payments_policy).await?,
        vec![Rule {
            minutes: Some(30),
            users: Vec::new(),
            teams: 0,
            schedules: sorted(vec![everyone.clone(), shadow.clone()]),
        }]
    );
    for (policy, team) in [(&platform_policy, &platform), (&payments_policy, &payments)] {
        let repeats: Option<bool> = sqlx::query_scalar(
            r#"SELECT "repeatPolicyIfNoOneAcknowledges" FROM "OnCallDutyPolicy" WHERE "_id" = $1::uuid"#,
        )
        .bind(policy)
        .fetch_one(&project.pool)
        .await?;
        assert_eq!(
            repeats,
            Some(false),
            "Splunk On-Call's policies never repeat"
        );
        assert_eq!(
            project
                .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyOwnerTeam" WHERE "onCallDutyPolicyId" = $1::uuid AND "teamId" = $2::uuid"#, &[policy, team])
                .await?,
            1,
            "{policy} is owned by {team}"
        );
    }

    // Every record made is remembered, finished, against this run: three
    // people, two teams, five schedules and two policies.
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "ToolImportRecord" WHERE "toolImportRunId" = $1::uuid AND "isComplete" = true"#, &[&run_id])
            .await?,
        12
    );

    // Read again, everything is there already: nothing is made twice, the
    // schedules a rotation split into included.
    let (transport, _) = serve_splunk_on_call().await?;
    let (_, again) = project.read(transport, body).await?;
    let again_items = &again["plan"]["items"];
    assert_eq!(item(again_items, "Person:alice")?["action"], "Match");
    for key in [
        format!("Team:{PLATFORM}"),
        format!("OnCallSchedule:{PRIMARY}"),
        format!("OnCallSchedule:{SUN}"),
        format!("OnCallPolicy:{PAYMENTS_POLICY}"),
    ] {
        assert_eq!(
            item(again_items, &key)?["action"],
            "AlreadyImported",
            "{key}"
        );
    }
    assert_eq!(
        item(again_items, &format!("OnCallSchedule:{SUN}"))?["additionalRecordIds"],
        json!([sydney])
    );

    // A key Splunk On-Call refuses fails the read, in words that hold
    // neither the key nor its ID.
    let (transport, _) = serve_splunk_on_call().await?;
    let refused_key = "0a1b2c3d-refused-key";
    let refused_run = runs::start_read(
        &project.pool,
        &project.settings,
        &project.project_id,
        &project.owner_id,
        &json!({ "source": "SplunkOnCall", "apiKeyId": API_ID, "apiKey": refused_key }),
        Utc::now(),
    )
    .await?;
    let outcome = runs::execute_run(&project.executor(transport), &refused_run).await?;
    let ExecuteOutcome::Failed(message) = outcome else {
        return Err(format!("expected the read to fail, got {outcome:?}").into());
    };
    assert!(message.starts_with(REFUSED), "{message}");
    assert!(message.contains("Integrations > API"), "{message}");
    assert!(!message.contains(refused_key), "{message}");
    assert!(!message.contains(API_ID), "{message}");
    let run = project.run(&refused_run).await?;
    assert_eq!(run.try_get::<String, _>("status")?, "Failed");
    assert_eq!(run.try_get::<Option<String>, _>("apiKey")?, None);
    Ok(())
}
